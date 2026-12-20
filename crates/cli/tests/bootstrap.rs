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
fn help_and_messages_follow_system_language() {
    let en = cli().arg("--help").output().unwrap();
    assert!(en.status.success());
    assert!(String::from_utf8_lossy(&en.stdout).contains("Usage:"));
    assert!(!String::from_utf8_lossy(&en.stdout).contains("用法"));

    let zh = cli()
        .env("LANG", "zh_CN.UTF-8")
        .arg("--help")
        .output()
        .unwrap();
    assert!(zh.status.success());
    assert!(String::from_utf8_lossy(&zh.stdout).contains("用法:"));
    assert!(!String::from_utf8_lossy(&zh.stdout).contains("Usage:"));

    let zh_error = cli()
        .env("LC_ALL", "zh_CN.UTF-8")
        .arg("--bad")
        .output()
        .unwrap();
    assert_eq!(zh_error.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&zh_error.stderr).contains("参数错误"));

    let en_error = cli()
        .env("LANG", "en_US.UTF-8")
        .arg("--bad")
        .output()
        .unwrap();
    assert_eq!(en_error.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&en_error.stderr).contains("Invalid arguments"));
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
    assert!(String::from_utf8_lossy(&volumes.stdout).contains("Available(B)"));
}

use diskcleaner_core::{Filter, Snapshot};
use diskcleaner_linux::{
    cleanup::{CleanupPlan, State},
    duplicates::{self, Duplicates},
};
use std::sync::Arc;
fn snapshot(env: &Sandbox) -> Arc<Snapshot> {
    Arc::new(
        Scanner::default()
            .scan(
                ScanRequest {
                    roots: vec![env.root.clone()],
                    ..Default::default()
                },
                &AtomicBool::new(false),
                |_| {},
            )
            .snapshot
            .unwrap(),
    )
}
fn index(s: &Snapshot, name: &str) -> usize {
    s.nodes().iter().position(|n| n.name == name).unwrap()
}

#[test]
fn filters_and_frozen_selection() {
    let env = Sandbox::new();
    for (dir, name) in [("A", "video.MP4"), ("B", "music.mp3")] {
        fs::DirBuilder::new()
            .mode(0o700)
            .create(env.root.join(dir))
            .unwrap();
        fs::write(env.root.join(dir).join(name), b"test").unwrap();
    }
    let s = snapshot(&env);
    let v = index(&s, "video.MP4");
    let m = index(&s, "music.mp3");
    let n = &s.nodes()[v];
    let expr = format!(
        "glob=*.MP4;re=^music;size=4..5;mtime={}..;atime=..{};ext=mp4;ext=mp3",
        n.modified,
        n.accessed + 5
    );
    assert!(Filter::parse(&expr).unwrap().matches(n));
    assert!(!Filter::parse("size=..4").unwrap().matches(n));
    assert!(!Filter::parse("kind=音频").unwrap().matches(n));
    for invalid in ["re=[", "size=10..1", "invalid=*"] {
        assert!(Filter::parse(invalid).is_err())
    }
    let plan = CleanupPlan::freeze(s, &[v, m].into(), &Duplicates::default(), vec![]).unwrap();
    fs::write(env.root.join("A/new.mp4"), "later").unwrap();
    fs::rename(env.root.join("B/music.mp3"), env.root.join("old")).unwrap();
    fs::write(env.root.join("B/music.mp3"), b"test").unwrap();
    let mut called = vec![];
    let r = plan.execute(&AtomicBool::new(false), |p| {
        called.push(p.to_owned());
        Ok(())
    });
    assert_eq!(called, [env.root.join("A/video.MP4")]);
    assert!(r.iter().any(|x| matches!(x.state, State::Skipped(_))));
}

#[test]
fn duplicate_guard_includes_directories() {
    let env = Sandbox::new();
    let a = env.root.join("A");
    fs::DirBuilder::new().mode(0o700).create(&a).unwrap();
    let mut data = vec![3; 8192];
    fs::write(a.join("x"), &data).unwrap();
    let b = env.root.join("b");
    fs::write(&b, &data).unwrap();
    fs::hard_link(a.join("x"), a.join("alias")).unwrap();
    data[8191] = 9;
    fs::write(env.root.join("different"), data).unwrap();
    let s = snapshot(&env);
    let c = AtomicBool::new(false);
    let d = duplicates::find(&s, &c).unwrap();
    assert_eq!(d.groups.len(), 1);
    assert_eq!(d.groups[0].len(), 2);
    let dir = index(&s, "A");
    let file = index(&s, "x");
    assert!(CleanupPlan::freeze(s.clone(), &[dir, index(&s, "b")].into(), &d, vec![]).is_err());
    let plan = CleanupPlan::freeze(s, &[dir, file].into(), &d, vec![]).unwrap();
    assert_eq!(plan.paths().count(), 1);
    fs::rename(b, env.root.join("moved")).unwrap();
    assert!(matches!(
        plan.execute(&c, |_| panic!("lost keeper"))[0].state,
        State::Skipped(_)
    ));
}

#[test]
fn directory_drift_protection_and_retry() {
    let env = Sandbox::new();
    let a = env.root.join("A");
    fs::DirBuilder::new().mode(0o700).create(&a).unwrap();
    fs::write(a.join("a"), "a").unwrap();
    for name in ["b", "c", "d"] {
        env.file(Path::new(name)).unwrap();
    }
    let s = snapshot(&env);
    let dir = index(&s, "A");
    let d = Duplicates::default();
    assert!(CleanupPlan::freeze(s.clone(), &[dir].into(), &d, vec![a.join("a")]).is_err());
    let plan = CleanupPlan::freeze(s.clone(), &[dir].into(), &d, vec![]).unwrap();
    fs::write(a.join("new"), "unexpected").unwrap();
    let c = AtomicBool::new(false);
    assert!(matches!(
        plan.execute(&c, |_| panic!("directory grew"))[0].state,
        State::Skipped(_)
    ));
    let ids = ["b", "c", "d"].map(|n| index(&s, n));
    let plan = CleanupPlan::freeze(s.clone(), &ids.into(), &d, vec![]).unwrap();
    let mut count = 0;
    let reports = plan.execute(&c, |_| {
        count += 1;
        if count == 1 {
            Ok(())
        } else {
            c.store(true, Ordering::Release);
            Err("backend unavailable".into())
        }
    });
    assert_eq!(reports[0].state, State::Recycled);
    assert!(matches!(reports[1].state, State::Failed(_)));
    assert_eq!(reports[2].state, State::NotRun);
    let retry = reports
        .iter()
        .filter(|r| r.state != State::Recycled)
        .map(|r| index(&s, r.path.file_name().unwrap().to_str().unwrap()))
        .collect();
    let retry = CleanupPlan::freeze(s, &retry, &d, vec![]).unwrap();
    assert!(!retry.paths().any(|p| p == reports[0].path));
}

#[test]
fn untrusted_parent_and_omitted_children_are_blocked() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let env = Sandbox::new();

    // A directory with a skipped (symlink) child cannot be selected whole.
    let shared = env.root.join("shared");
    fs::create_dir(&shared).unwrap();
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o777)).unwrap();
    fs::write(shared.join("child"), b"keep").unwrap();
    symlink(&env.root, shared.join("alias")).unwrap();

    // Group-writable by the user's own primary group is not "shared writable".
    let own = env.root.join("own");
    fs::create_dir(&own).unwrap();
    fs::set_permissions(&own, fs::Permissions::from_mode(0o770)).unwrap();
    fs::write(own.join("item"), b"keep").unwrap();

    let s = snapshot(&env);
    let groups = Duplicates::default();
    assert!(
        CleanupPlan::freeze(s.clone(), &[index(&s, "shared")].into(), &groups, vec![]).is_err()
    );

    // A file inside a world-writable (non-sticky) parent is skipped: any other
    // user could replace the path between validation and the GIO call.
    let plan =
        CleanupPlan::freeze(s.clone(), &[index(&s, "child")].into(), &groups, vec![]).unwrap();
    assert!(matches!(
        plan.execute(&AtomicBool::new(false), |_| panic!("untrusted"))[0].state,
        State::Skipped(_)
    ));

    // The same selection through a private-group-writable parent reaches the backend.
    let plan =
        CleanupPlan::freeze(s.clone(), &[index(&s, "item")].into(), &groups, vec![]).unwrap();
    assert_eq!(
        plan.execute(&AtomicBool::new(false), |_| Ok(()))[0].state,
        State::Recycled
    );
}

#[test]
fn special_preview_never_writes_user_data() {
    let env = Sandbox::new();
    let pip = env.root.join(".cache/pip/http-v2");
    std::fs::create_dir_all(&pip).unwrap();
    std::fs::create_dir(env.root.join("node_modules")).unwrap();
    std::fs::write(pip.join(format!("{}.body", "c".repeat(56))), "keep").unwrap();
    let result = cli()
        .env("HOME", &env.root)
        .env("XDG_CACHE_HOME", env.root.join(".cache"))
        .arg("special")
        .arg("--files-only")
        .arg(&env.root)
        .output()
        .unwrap();
    let text = String::from_utf8(result.stdout).unwrap();
    assert!(result.status.success());
    assert!(text.contains("pip.v1") && text.contains("dependency.v1"));
    assert_eq!(
        std::fs::read(pip.join(format!("{}.body", "c".repeat(56)))).unwrap(),
        b"keep"
    );
    assert!(env.root.join("node_modules").exists());
}

#[test]
fn history_cli_round_trip() {
    let env = Sandbox::new();
    let input = env.root.join("data");
    fs::create_dir(&input).unwrap();
    fs::write(input.join("note.txt"), "first").unwrap();
    let run = |args: &[&str]| {
        let output = cli()
            .current_dir(&env.root)
            .env("HOME", &env.root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {:?}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    run(&["scan", "data"]);
    assert!(!env.root.join(".local").exists());
    assert!(run(&["scan", "--save", "data"]).contains("Snapshot #1"));
    fs::write(input.join("note.txt"), "more content").unwrap();
    run(&["scan", "--save", "data"]);
    assert!(run(&["history", "diff", "1", "2"]).contains("Size changed"));
    for name in ["out.csv", "out.json", "out.html"] {
        run(&["history", "export", "2", name]);
        assert!(
            fs::read_to_string(env.root.join(name))
                .unwrap()
                .contains("note.txt")
        );
    }
    assert!(run(&["history", "clear", "--confirm"]).contains("Cleared 2 snapshots"));
    assert!(run(&["history"]).trim().is_empty());
    assert!(run(&["schedule", "status"]).contains("No scheduled task is authorized"));
}
