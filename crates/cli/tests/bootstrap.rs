use std::{
    ffi::OsStr,
    fs,
    os::unix::{ffi::OsStrExt, fs::DirBuilderExt},
    path::{Path, PathBuf},
    process::Command,
    time::UNIX_EPOCH,
};

/// Simulated side effects are recorded only; real writes are limited to new fixture files.
struct Sandbox {
    root: PathBuf,
    now: std::time::SystemTime,
    mounts: Vec<PathBuf>,
    commands: Vec<Vec<String>>,
    trash: Vec<PathBuf>,
}

impl Sandbox {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "diskcleaner-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        Self {
            mounts: vec![root.clone()],
            root,
            now: UNIX_EPOCH,
            commands: vec![],
            trash: vec![],
        }
    }
    fn file(&self, name: &Path) -> std::io::Result<PathBuf> {
        if name.file_name() != Some(name.as_os_str()) {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        let path = self.root.join(name);
        fs::File::create_new(&path)?;
        Ok(path)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn cli() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_diskcleaner-cli"));
    cmd.env_clear();
    cmd
}

#[test]
fn headless_checks() {
    let env = Sandbox::new();
    assert!(cli().arg("--help").output().unwrap().status.success());
    assert!(
        cli()
            .arg("check")
            .arg(&env.root)
            .output()
            .unwrap()
            .status
            .success()
    );
    let missing = cli()
        .arg("check")
        .arg(env.root.join("missing"))
        .output()
        .unwrap();
    assert_eq!(missing.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&missing.stderr).contains("NotFound"));
}

#[test]
fn isolated_effects_and_raw_paths() {
    let mut env = Sandbox::new();
    for name in ["../escape", "/outside", "nested/file"] {
        let err = env.file(Path::new(name)).unwrap_err();
        let failure = diskcleaner_core::Failure::from_io("create", name.into(), err);
        assert_eq!(failure.reason, std::io::ErrorKind::PermissionDenied);
        assert!(!failure.retryable);
    }
    let path = env.file(Path::new(OsStr::from_bytes(b"raw-\xff"))).unwrap();
    let failure = diskcleaner_linux::check_directory(&path).unwrap_err();
    assert_eq!(failure.target, path);
    env.trash.push(path.clone());
    env.commands.push(vec!["probe".into()]);
    assert!(path.exists());
    assert_eq!(env.mounts, [env.root.clone()]);
    assert_eq!(env.now, UNIX_EPOCH);
}

#[test]
fn denied_directory_has_its_own_exit_code() {
    let env = Sandbox::new();
    let denied = env.root.join("denied");
    fs::DirBuilder::new().mode(0o000).create(&denied).unwrap();
    // Privileged test runners can bypass directory permissions.
    if fs::read_dir(&denied).is_err() {
        let output = cli().arg("check").arg(denied).output().unwrap();
        assert_eq!(output.status.code(), Some(4));
        assert!(String::from_utf8_lossy(&output.stderr).contains("PermissionDenied"));
    }
}

use diskcleaner_core::{ScanRequest, Status};
use diskcleaner_linux::Scanner;
use std::sync::atomic::{AtomicBool, Ordering};

#[test]
fn accounting_and_scope() {
    use std::os::unix::fs::MetadataExt;
    let env = Sandbox::new();
    let dir = env.root.join("a");
    fs::create_dir(&dir).unwrap();
    let a = dir.join("a.MP4");
    fs::write(&a, [7; 4096]).unwrap();
    let b = env.root.join("b.txt");
    fs::hard_link(&a, &b).unwrap();
    let c = env.root.join("c.txt");
    fs::copy(&a, &c).unwrap();
    let cancel = AtomicBool::new(false);
    let result = Scanner::default().scan(
        ScanRequest {
            roots: vec![dir, env.root.clone()],
            ..Default::default()
        },
        &cancel,
        |_| {},
    );
    assert_eq!(result.status, Status::Complete);
    let snap = result.snapshot.unwrap();
    let all = snap.analyze(None, |_| true, 10, &cancel).unwrap();
    assert_eq!(all.total.files, 3);
    assert_eq!(all.total.logical, 12288);
    let blocks = |p: &Path| u128::from(fs::metadata(p).unwrap().blocks()) * 512;
    assert_eq!(all.total.allocated, blocks(&a) + blocks(&c));
    assert_eq!(all.categories["视频"].allocated, blocks(&a));
    let filtered = snap
        .analyze(None, |n| n.name == "b.txt", 1, &cancel)
        .unwrap();
    assert_eq!(filtered.total.allocated, blocks(&b));
    assert_eq!(snap.path(filtered.files[0]), b);
}

#[test]
fn special_entries_and_partial_results() {
    use std::os::unix::{fs::symlink, net::UnixListener};
    let env = Sandbox::new();
    let sparse = env.file(Path::new("sparse")).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(sparse)
        .unwrap()
        .set_len(1 << 30)
        .unwrap();
    symlink(&env.root, env.root.join("loop")).unwrap();
    let _listener = UnixListener::bind(env.root.join("socket")).unwrap();
    let excluded = env.file(Path::new("ignored")).unwrap();
    fs::create_dir(env.root.join("empty")).unwrap();
    let denied = env.root.join("denied");
    fs::DirBuilder::new().mode(0o000).create(&denied).unwrap();
    let cancel = AtomicBool::new(false);
    let result = Scanner::default().scan(
        ScanRequest {
            roots: vec![env.root.clone()],
            exclude: vec![excluded],
            ..Default::default()
        },
        &cancel,
        |_| {},
    );
    for key in ["symlink", "special", "excluded"] {
        assert_eq!(result.skipped[key], 1)
    }
    let snap = result.snapshot.unwrap();
    let a = snap.analyze(None, |_| true, 10, &cancel).unwrap();
    assert_eq!(a.total.logical, 1 << 30);
    assert!(a.total.allocated < a.total.logical);
    if fs::read_dir(denied).is_err() {
        assert_eq!(result.status, Status::Partial);
        assert!(a.total.incomplete);
        assert!(
            snap.nodes()
                .iter()
                .any(|n| n.name == "denied" && n.incomplete)
        );
    }
}

#[test]
fn cancel_and_replace() {
    let env = Sandbox::new();
    let scanner = Scanner::default();
    let req = || ScanRequest {
        roots: vec![env.root.clone()],
        ..Default::default()
    };
    let cancel = AtomicBool::new(false);
    let old = scanner.scan(req(), &cancel, |_| cancel.store(true, Ordering::Release));
    assert_eq!(old.status, Status::Cancelled);
    assert!(old.snapshot.is_none());
    cancel.store(false, Ordering::Release);
    let stale = scanner.scan(req(), &cancel, |_| {
        let new = scanner.scan(req(), &cancel, |_| {});
        assert_eq!(new.status, Status::Complete);
        assert!(scanner.current(new.task));
    });
    assert_eq!(stale.status, Status::Cancelled);
    assert!(!scanner.current(stale.task));
}

#[test]
fn cli_reports_partial_and_invalid_requests() {
    let env = Sandbox::new();
    let missing = env.root.join("gone");
    let partial = cli()
        .arg("scan")
        .arg(&env.root)
        .arg(&missing)
        .output()
        .unwrap();
    assert_eq!(partial.status.code(), Some(5));
    assert!(String::from_utf8_lossy(&partial.stderr).contains("Partial"));
    assert_eq!(
        cli()
            .arg("scan")
            .arg(missing)
            .output()
            .unwrap()
            .status
            .code(),
        Some(1)
    );
    assert_eq!(
        cli()
            .args(["scan", "--top", "-1", "."])
            .output()
            .unwrap()
            .status
            .code(),
        Some(2)
    );
    let volumes = cli().arg("mounts").output().unwrap();
    assert!(volumes.status.success());
    assert!(String::from_utf8_lossy(&volumes.stdout).contains("用户可用"));
}
