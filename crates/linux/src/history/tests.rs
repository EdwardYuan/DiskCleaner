use super::*;
use crate::Scanner;
use std::{os::unix::fs::PermissionsExt, sync::atomic::AtomicBool};

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "history-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        fs::DirBuilder::new().mode(0o700).create(&p).unwrap();
        Self(p)
    }
    fn store(&self) -> Store {
        Store::at(&self.0.join("db")).unwrap()
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn record(dir: &Path) -> (Snapshot, Analysis, Context) {
    let cancel = AtomicBool::new(false);
    let r = ScanRequest {
        roots: vec![dir.to_owned()],
        ..Default::default()
    };
    let out = Scanner::default().scan(r.clone(), &cancel, |_| {});
    let ctx = Context::capture(&r, &out);
    let s = out.snapshot.unwrap();
    let a = s.analyze(None, |_| true, 0, &cancel).unwrap();
    (s, a, ctx)
}
#[test]
fn path_changes_and_unknown_scope() {
    let tmp = Temp::new();
    let mut store = tmp.store();
    let root = tmp.0.join("data");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("old"), "a").unwrap();
    fs::write(root.join("changed"), "z").unwrap();
    let (s, a, ctx) = record(&root);
    assert!(
        ctx.filesystems.is_object() && !ctx.filesystems.as_object().unwrap().is_empty(),
        "{:?}",
        ctx.filesystems
    );
    let id = store.save(&s, &a, &ctx).unwrap();
    fs::rename(root.join("old"), root.join("new")).unwrap();
    fs::write(root.join("changed"), vec![1; 65536]).unwrap();
    let (s, a, mut ctx) = record(&root);
    let newer = store.save(&s, &a, &ctx).unwrap();
    let diff = store.diff(id, newer).unwrap();
    for expected in [
        "新增",
        "消失",
        "大小变化",
        "目录增长",
        "changed",
        "old",
        "new",
    ] {
        assert!(diff.contains(expected), "{diff}")
    }
    ctx.scope["exclude_hex"] = json!(["00"]);
    let excluded = store.save(&s, &a, &ctx).unwrap();
    assert!(store.diff(id, excluded).is_err());
    let (s, a, mut ctx) = record(&root);
    ctx.scope["mounts"] = json!([]);
    let moved = store.save(&s, &a, &ctx).unwrap();
    assert!(store.diff(id, moved).is_err());
    let hidden = root.join("secret");
    fs::create_dir(&hidden).unwrap();
    fs::set_permissions(&hidden, fs::Permissions::from_mode(0o000)).unwrap();
    let (s, a, mut ctx) = record(&root);
    if !rustix::process::geteuid().is_root() {
        assert!(!ctx.complete)
    }
    ctx.complete = false;
    let partial = store.save(&s, &a, &ctx).unwrap();
    assert!(store.diff(id, partial).is_err());
    assert!(store.diff(id, newer).is_ok());
}
#[test]
fn disk_full_aborts_transaction() {
    let tmp = Temp::new();
    let mut db = tmp.store();
    let root = tmp.0.join("scan");
    fs::create_dir(&root).unwrap();
    let (s, a, c) = record(&root);
    db.save(&s, &a, &c).unwrap();
    let pages: i64 = db
        .db
        .query_row("PRAGMA page_count", [], |r| r.get(0))
        .unwrap();
    db.db.pragma_update(None, "max_page_count", pages).unwrap();
    for n in 0..300 {
        File::create(root.join(n.to_string())).unwrap();
    }
    let (s, a, c) = record(&root);
    let e = db.save(&s, &a, &c).unwrap_err();
    assert_eq!(
        e.downcast_ref::<rusqlite::Error>()
            .unwrap()
            .sqlite_error_code(),
        Some(rusqlite::ErrorCode::DiskFull)
    );
    assert_eq!(tmp.store().list().unwrap().len(), 1);
}
use std::fs::File;
#[test]
fn btrfs_snapshots_keep_the_limitation_note_in_exports_and_diffs() {
    let tmp = Temp::new();
    let mut store = tmp.store();
    let root = tmp.0.join("data");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("f"), "x").unwrap();
    let (s, a, mut ctx) = record(&root);
    ctx.filesystems = json!({"1": "btrfs"});
    let id = store.save(&s, &a, &ctx).unwrap();
    let (s, a, mut ctx) = record(&root);
    ctx.filesystems = json!({"1": "btrfs"});
    let newer = store.save(&s, &a, &ctx).unwrap();
    let diff = store.diff(id, newer).unwrap();
    assert!(diff.contains("btrfs"), "{diff}");
    let json_path = tmp.0.join("out.json");
    store.export(id, &json_path).unwrap();
    let text = fs::read_to_string(&json_path).unwrap();
    let report: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(report["metadata"]["filesystems"]["1"], "btrfs");
    let html_path = tmp.0.join("out.html");
    store.export(id, &html_path).unwrap();
    let html = fs::read_to_string(&html_path).unwrap();
    assert!(
        html.contains("btrfs") && html.contains("btrfs filesystem du"),
        "{html}"
    );
}

#[test]
fn migration_rollback() {
    let mut db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE nodes(old TEXT); INSERT INTO nodes VALUES('untouched');")
        .unwrap();
    assert!(migrate(&mut db).is_err());
    assert_eq!(
        db.query_row("SELECT old FROM nodes", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "untouched"
    );
    assert!(db.prepare("SELECT 1 FROM scans").is_err());
    db.pragma_update(None, "user_version", 99).unwrap();
    assert!(migrate(&mut db).is_err());
}
#[test]
fn reports_are_private_and_preserve_raw_names() {
    let tmp = Temp::new();
    let mut db = tmp.store();
    let root = tmp.0.join("data");
    fs::create_dir(&root).unwrap();
    let path = root.join(std::ffi::OsString::from_vec(
        b"=1,\n\"<script>\xff".to_vec(),
    ));
    fs::write(&path, "hello").unwrap();
    let (s, a, ctx) = record(&root);
    let id = db.save(&s, &a, &ctx).unwrap();
    for format in ["csv", "json", "html"] {
        let p = tmp.0.join(format!("out.{format}"));
        db.export(id, &p).unwrap();
        assert!(db.export(id, &p).is_err());
        assert_eq!(p.metadata().unwrap().mode() & 0o777, 0o600);
        let text = fs::read_to_string(p).unwrap();
        assert!(text.contains(&hex(&path)));
        match format {
            "json" => {
                let report: Value = serde_json::from_str(&text).unwrap();
                assert_eq!(report["metadata"]["logical"], "5");
                assert_eq!(report["nodes"][1]["path_hex"], hex(&path));
            }
            "html" => {
                assert!(!text.contains("<script>"));
                assert!(text.contains("&lt;script&gt;"));
                assert!(text.contains("<td>5</td>"))
            }
            _ => {
                assert!(text.contains("\"5\""));
                assert!(text.contains("\"\"<script>"))
            }
        }
    }
    assert_eq!(db.clear().unwrap(), 1);
    assert!(db.list().unwrap().is_empty());
}
