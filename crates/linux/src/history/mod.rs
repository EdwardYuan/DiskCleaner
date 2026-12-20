//! Append-only scan records. A history row never confers authority to modify a path.
mod report;
use diskcleaner_core::{Analysis, Outcome, ScanRequest, Snapshot, Status, i18n::t, trf};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::{
        ffi::{OsStrExt, OsStringExt},
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    time::Duration,
};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
pub(crate) fn private_dir(path: &Path) -> Result<()> {
    if !path.is_absolute() {
        return Err(t(
            "状态目录必须是绝对路径",
            "State directory must be an absolute path",
        )
        .into());
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)?;
    let m = path.symlink_metadata()?;
    if !m.is_dir() || m.uid() != rustix::process::geteuid().as_raw() || m.mode() & 0o077 != 0 {
        return Err(trf!(
            "目录必须为当前用户独占：{:?}",
            "Directory must be private to the current user: {:?}",
            path
        )
        .into());
    }
    Ok(())
}
pub fn state_dir() -> Result<PathBuf> {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/state")))
        .ok_or(t("未设置 HOME", "HOME is not set"))?;
    let path = base.join("diskcleaner");
    private_dir(&path)?;
    Ok(path)
}
fn hex(path: &Path) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(path.as_os_str().len() * 2);
    for b in path.as_os_str().as_bytes() {
        let _ = write!(out, "{b:02x}");
    }
    out
}
pub(crate) fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

#[derive(Clone, Debug)]
pub struct Context {
    pub timestamp: i64,
    pub complete: bool,
    pub scope: Value,
    pub skipped: Value,
    pub result: String,
    /// Mount id -> filesystem type for the scanned mounts; empty for older records.
    pub filesystems: Value,
}
impl Context {
    /// Canonicalize the same predicate regardless of which frontend supplied it.
    pub fn focus(&mut self, path: Option<&Path>, filter: &str) {
        if let Some(p) = path {
            self.scope["view_hex"] = hex(p).into();
        }
        let mut clauses: Vec<_> = filter
            .split(';')
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .collect();
        clauses.sort_unstable();
        clauses.dedup();
        self.scope["filter"] = clauses.join(";").into();
    }
    pub fn capture(req: &ScanRequest, out: &Outcome) -> Self {
        let paths = |paths: &[PathBuf]| {
            let mut names: Vec<_> = paths
                .iter()
                .map(|p| hex(&p.canonicalize().unwrap_or_else(|_| p.clone())))
                .collect();
            names.sort();
            names.dedup();
            names
        };
        let mut mounts = vec![];
        if let Some(s) = &out.snapshot {
            for (i, n) in s.nodes().iter().enumerate() {
                if n.parent.is_none_or(|p| n.mount != s.nodes()[p].mount) {
                    mounts.push((hex(&s.path(i)), n.mount, n.identity.0, n.identity.1))
                }
            }
        }
        mounts.sort();
        // Include skipped mount boundaries as well as filesystems actually entered.
        let roots: Vec<_> = req
            .roots
            .iter()
            .filter_map(|p| p.canonicalize().ok())
            .collect();
        let boundaries = crate::mounts().ok().map(|table| {
            table
                .into_iter()
                .filter(|m| roots.iter().any(|r| m.path.starts_with(r)))
                .map(|m| (hex(&m.path), m.id, m.device))
                .collect::<Vec<_>>()
        });
        let errors:Vec<_>=out.errors.iter().map(|e|{
            json!({"path_hex":hex(&e.target),"operation":e.operation,"reason":format!("{:?}",e.reason)})
        }).collect();
        let complete =
            out.status == Status::Complete && out.errors.is_empty() && boundaries.is_some();
        let filesystems: BTreeMap<String, String> =
            out.snapshot.as_ref().map_or_else(BTreeMap::new, |s| {
                s.filesystems()
                    .iter()
                    .map(|(id, fs)| (id.to_string(), fs.clone()))
                    .collect()
            });
        Self {
            timestamp: now(),
            complete,
            scope: json!({
                "roots_hex":paths(&req.roots),"exclude_hex":paths(&req.exclude),
                "cross_mounts":req.cross_mounts,"mounts":mounts,"boundaries":boundaries,
                "rules":1,"filter":"","basis":"logical and allocated bytes; directories separate"
            }),
            skipped: json!({"counts":out.skipped,"errors":errors}),
            result: trf!("{:?} · 仅扫描", "{:?} · scan only", out.status),
            filesystems: json!(filesystems),
        }
    }
}
fn has_btrfs(filesystems: &Value) -> bool {
    filesystems
        .as_object()
        .is_some_and(|m| m.values().any(|v| v.as_str() == Some("btrfs")))
}
/// Wording shared by reports and history diffs for btrfs volumes.
pub(crate) fn btrfs_note() -> &'static str {
    t(
        "该快照包含 btrfs 卷：已分配字节为压缩后占用，reflink/快照共享 extent 未去重，总量可能偏大；可用 `btrfs filesystem du` 查看共享占用。",
        "This snapshot includes a btrfs volume: allocated bytes are compressed on-disk usage and reflink/snapshot shared extents are not deduplicated, so totals can be overstated; use `btrfs filesystem du` to inspect sharing.",
    )
}

pub struct Store {
    pub(super) db: Connection,
}
#[derive(Debug)]
pub struct Summary {
    pub id: i64,
    pub timestamp: i64,
    pub complete: bool,
    pub root: PathBuf,
    pub files: u64,
    pub allocated: u128,
}
impl std::fmt::Display for Summary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "#{} · {} UTC seconds · {} · {:?} · {} files / {} B",
            self.id,
            self.timestamp,
            if self.complete {
                t("完整", "complete")
            } else {
                t("部分", "partial")
            },
            self.root,
            self.files,
            self.allocated
        )
    }
}
fn migrate(db: &mut Connection) -> Result<()> {
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let version: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    match version {
        0 => tx.execute_batch(
            "
            CREATE TABLE scans(
                id INTEGER PRIMARY KEY AUTOINCREMENT, stamp INTEGER NOT NULL,
                complete INTEGER NOT NULL, root BLOB NOT NULL, metadata TEXT NOT NULL
            );
            CREATE TABLE nodes(
                scan INTEGER NOT NULL REFERENCES scans ON DELETE CASCADE,
                path BLOB NOT NULL, dir INTEGER NOT NULL,
                logical TEXT NOT NULL, allocated TEXT NOT NULL, overhead TEXT NOT NULL,
                mtime INTEGER NOT NULL, mount INTEGER NOT NULL, unknown INTEGER NOT NULL,
                PRIMARY KEY(scan,path)
            ) WITHOUT ROWID;
            PRAGMA user_version=1;",
        )?,
        1 => {}
        _ => {
            return Err(trf!(
                "不支持的历史格式 {}，未改写数据库",
                "Unsupported history format {}; database was not modified",
                version
            )
            .into());
        }
    }
    tx.commit()?;
    Ok(())
}
impl Store {
    pub fn open() -> Result<Self> {
        Self::at(&state_dir()?.join("history.sqlite3"))
    }
    pub fn at(file: &Path) -> Result<Self> {
        let f = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
            .open(file)?;
        let m = f.metadata()?;
        if !m.is_file()
            || m.nlink() != 1
            || m.mode() & 0o077 != 0
            || m.uid() != rustix::process::geteuid().as_raw()
        {
            return Err(t("历史文件权限不安全", "History file permissions are unsafe").into());
        }
        let mut db = Connection::open(file)?;
        db.busy_timeout(Duration::from_secs(3))?;
        db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA trusted_schema=OFF;")?;
        migrate(&mut db)?;
        Ok(Self { db })
    }
    pub fn save(&mut self, snap: &Snapshot, a: &Analysis, ctx: &Context) -> Result<i64> {
        self.save_view(snap, a, ctx, 0, |_| true)
    }
    pub fn save_view(
        &mut self,
        snap: &Snapshot,
        a: &Analysis,
        ctx: &Context,
        root: usize,
        visible: impl Fn(usize) -> bool,
    ) -> Result<i64> {
        if root >= snap.nodes().len() || a.usage.len() != snap.nodes().len() {
            return Err(t("快照与统计不匹配", "Snapshot and analysis do not match").into());
        }
        let tx = self.db.transaction()?;
        let total = a.total;
        let meta = json!({
            "format":1,"timestamp":ctx.timestamp,"scope":ctx.scope,"complete":ctx.complete,
            "skipped":ctx.skipped,"result":ctx.result,"files":total.files,
            "logical":total.logical.to_string(),"allocated":total.allocated.to_string(),
            "directory_bytes":total.directory_bytes.to_string(),"filesystems":ctx.filesystems
        });
        tx.execute(
            "INSERT INTO scans(stamp,complete,root,metadata) VALUES(?,?,?,?)",
            params![
                ctx.timestamp,
                ctx.complete,
                snap.path(root).as_os_str().as_bytes(),
                meta.to_string()
            ],
        )?;
        let id = tx.last_insert_rowid();
        {
            let mut stmt = tx.prepare("INSERT INTO nodes VALUES(?,?,?,?,?,?,?,?,?)")?;
            for (i, n) in snap.nodes().iter().enumerate() {
                let u = a.usage[i];
                if !visible(i) || (!n.directory && u.files == 0) {
                    continue;
                }
                stmt.execute(params![
                    id,
                    snap.path(i).as_os_str().as_bytes(),
                    n.directory,
                    u.logical.to_string(),
                    u.allocated.to_string(),
                    u.directory_bytes.to_string(),
                    n.modified,
                    n.mount,
                    n.incomplete
                ])?;
            }
        }
        tx.commit()?;
        Ok(id)
    }
    pub fn list(&self) -> Result<Vec<Summary>> {
        let mut q = self
            .db
            .prepare("SELECT id,stamp,complete,root,metadata FROM scans ORDER BY id DESC")?;
        let mut rows = q.query([])?;
        let mut out = vec![];
        while let Some(r) = rows.next()? {
            let meta: Value = serde_json::from_str(&r.get::<_, String>(4)?)?;
            out.push(Summary {
                id: r.get(0)?,
                timestamp: r.get(1)?,
                complete: r.get(2)?,
                root: path(r.get(3)?),
                files: meta["files"]
                    .as_u64()
                    .ok_or(t("计数无效", "Invalid file count"))?,
                allocated: meta["allocated"]
                    .as_str()
                    .ok_or(t("大小无效", "Invalid size"))?
                    .parse()?,
            })
        }
        Ok(out)
    }
    pub fn clear(&mut self) -> Result<usize> {
        Ok(self.db.execute("DELETE FROM scans", [])?)
    }
    fn meta(&self, id: i64) -> Result<Value> {
        let raw: String =
            self.db
                .query_row("SELECT metadata FROM scans WHERE id=?", [id], |r| r.get(0))?;
        Ok(serde_json::from_str(&raw)?)
    }
    fn entries(&self, id: i64) -> Result<BTreeMap<PathBuf, Entry>> {
        let mut map = BTreeMap::new();
        let mut stmt = self.db.prepare(ROWS)?;
        let mut rows = stmt.query([id])?;
        while let Some(r) = rows.next()? {
            map.insert(
                path(r.get(0)?),
                Entry {
                    dir: r.get(1)?,
                    logical: r.get::<_, String>(2)?.parse()?,
                    allocated: r.get::<_, String>(3)?.parse()?,
                    mount: r.get(6)?,
                    unknown: r.get(7)?,
                },
            );
        }
        Ok(map)
    }
    pub fn diff(&mut self, old: i64, new: i64) -> Result<String> {
        let tx = self.db.unchecked_transaction()?;
        let (a, b) = (self.meta(old)?, self.meta(new)?);
        if a["scope"] != b["scope"] || a["complete"] != true || b["complete"] != true {
            return Err(t("不可比较：范围、排除、挂载或规则不同，或存在不完整扫描", "Not comparable: scope, exclusions, mounts, or rules differ, or a scan was incomplete").into());
        }
        let btrfs = has_btrfs(&a["filesystems"]) || has_btrfs(&b["filesystems"]);
        let before = self.entries(old)?;
        let after = self.entries(new)?;
        tx.commit()?;
        let mut changes = vec![];
        let mut growth = vec![];
        let mut gaps = std::collections::HashSet::new();
        for (p, e) in before.iter().chain(after.iter()) {
            if e.unknown
                || before
                    .get(p)
                    .zip(after.get(p))
                    .is_some_and(|(x, y)| x.mount != y.mount)
            {
                gaps.insert(p.as_path());
            }
        }
        let keys = before
            .keys()
            .chain(after.keys().filter(|k| !before.contains_key(*k)));
        for p in keys {
            if gaps.contains(p.as_path()) {
                changes.push(trf!("不可比较 {:?}", "Not comparable: {:?}", p));
                continue;
            }
            let (x, y) = (before.get(p), after.get(p));
            if (x.is_none() || y.is_none()) && p.ancestors().any(|q| gaps.contains(q)) {
                continue;
            }
            match (x, y) {
                (None, Some(y)) => {
                    changes.push(trf!("新增 {:?}", "Added: {:?}", p));
                    if y.dir && y.allocated > 0 {
                        growth.push((std::cmp::Reverse(y.allocated), p));
                    }
                }
                (Some(_), None) => changes.push(trf!("消失 {:?}", "Removed: {:?}", p)),
                (Some(x), Some(y)) if x.dir != y.dir => {
                    changes.push(trf!("类型变化 {:?}", "Type changed: {:?}", p))
                }
                (Some(x), Some(y)) => {
                    let delta = y.allocated - x.allocated;
                    if x.dir && delta > 0 {
                        growth.push((std::cmp::Reverse(delta), p))
                    } else if !x.dir && (delta != 0 || x.logical != y.logical) {
                        changes.push(trf!(
                            "大小变化 {:?} 逻辑 {:+} B · 已分配 {:+} B",
                            "Size changed: {:?} logical {:+} B · allocated {:+} B",
                            p,
                            y.logical - x.logical,
                            delta
                        ))
                    }
                }
                _ => {}
            }
        }
        growth.sort();
        let mut lines = vec![trf!(
            "#{} → #{} · 目录增长（已分配，前 20）",
            "#{} → #{} · largest directory growth (allocated, top 20)",
            old,
            new
        )];
        lines.extend(
            growth
                .iter()
                .take(20)
                .map(|(d, p)| format!("+{} B {p:?}", d.0)),
        );
        lines.push(trf!(
            "路径变化与不可比较项：{}",
            "Path changes and non-comparable items: {}",
            changes.len()
        ));
        lines.extend(changes);
        if btrfs {
            lines.push(btrfs_note().to_string())
        }
        Ok(lines.join("\n"))
    }
}
struct Entry {
    dir: bool,
    logical: i128,
    allocated: i128,
    mount: u64,
    unknown: bool,
}
fn path(raw: Vec<u8>) -> PathBuf {
    std::ffi::OsString::from_vec(raw).into()
}
const ROWS: &str = "SELECT path,dir,logical,allocated,overhead,mtime,mount,unknown FROM nodes WHERE scan=? ORDER BY path";

#[cfg(test)]
mod tests;
