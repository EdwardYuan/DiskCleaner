use diskcleaner_core::{
    Failure, Node, Outcome, Progress, ScanRequest, Snapshot, SnapshotId, Status, TaskId,
};
use std::{
    collections::{BTreeMap, HashSet},
    ffi::OsString,
    fs, io,
    os::unix::{ffi::OsStringExt, fs::MetadataExt},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};

#[derive(Debug)]
pub struct Mount {
    pub root: PathBuf,
    pub device: Vec<u8>,
    pub id: u64,
    pub path: PathBuf,
    pub filesystem: String,
}
impl Mount {
    pub fn virtual_fs(&self) -> bool {
        matches!(
            self.filesystem.as_str(),
            "proc"
                | "sysfs"
                | "devtmpfs"
                | "devpts"
                | "cgroup"
                | "cgroup2"
                | "debugfs"
                | "tracefs"
                | "securityfs"
                | "mqueue"
                | "pstore"
                | "configfs"
                | "bpf"
                | "autofs"
                | "fusectl"
                | "hugetlbfs"
                | "binfmt_misc"
                | "efivarfs"
        )
    }
    /// Total, used and unprivileged available bytes.
    pub fn capacity(&self) -> io::Result<(u128, u128, u128)> {
        let s = rustix::fs::statvfs(&self.path)?;
        let unit = u128::from(s.f_frsize);
        Ok((
            u128::from(s.f_blocks) * unit,
            u128::from(s.f_blocks.saturating_sub(s.f_bfree)) * unit,
            u128::from(s.f_bavail) * unit,
        ))
    }
}
fn decode(bytes: &[u8]) -> PathBuf {
    let mut buf = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && let Some(oct) = bytes.get(i + 1..i + 4)
            && oct[0] <= b'3'
            && oct.iter().all(|b| matches!(b, b'0'..=b'7'))
        {
            buf.push((oct[0] - 48) * 64 + (oct[1] - 48) * 8 + oct[2] - 48);
            i += 4;
        } else {
            buf.push(bytes[i]);
            i += 1
        }
    }
    OsString::from_vec(buf).into()
}
pub fn mounts() -> io::Result<Vec<Mount>> {
    let mut map = BTreeMap::new();
    for line in fs::read("/proc/self/mountinfo")?
        .split(|b| *b == 10)
        .filter(|s| !s.is_empty())
    {
        let mut fields = line.split(|b| *b == 32);
        let id = fields
            .next()
            .and_then(|b| std::str::from_utf8(b).ok()?.parse().ok())
            .ok_or(io::ErrorKind::InvalidData)?;
        let device = fields.nth(1).ok_or(io::ErrorKind::InvalidData)?.to_vec();
        let root = decode(fields.next().ok_or(io::ErrorKind::InvalidData)?);
        let path = decode(fields.next().ok_or(io::ErrorKind::InvalidData)?);
        fields
            .find(|x| *x == b"-")
            .ok_or(io::ErrorKind::InvalidData)?;
        let filesystem =
            String::from_utf8_lossy(fields.next().ok_or(io::ErrorKind::InvalidData)?).into_owned();
        map.insert(
            path.clone(),
            Mount {
                device,
                root,
                id,
                path,
                filesystem,
            },
        );
    }
    Ok(map.into_values().collect())
}

/// The latest task wins, including when an earlier worker is still unwinding.
#[derive(Default)]
pub struct Scanner {
    generation: std::sync::atomic::AtomicU64,
}
impl Scanner {
    pub fn current(&self, id: TaskId) -> bool {
        self.generation.load(Ordering::Acquire) == id.0
    }
    /// Run on a dedicated worker. Progress is bounded; the return value is the sole terminal event.
    pub fn scan(
        &self,
        req: ScanRequest,
        cancel: &AtomicBool,
        mut progress: impl FnMut(Progress),
    ) -> Outcome {
        let task = TaskId(self.generation.fetch_add(1, Ordering::AcqRel) + 1);
        let (tx, rx) = mpsc::sync_channel(2);
        let stopped = || cancel.load(Ordering::Relaxed) || !self.current(task);
        let mut result = thread::scope(|scope| {
            let worker = scope.spawn(|| walk(task, req, &stopped, tx, mounts()));
            for p in rx {
                if !stopped() {
                    progress(p)
                }
            }
            worker.join().expect("scan worker panicked")
        });
        if stopped() {
            result.status = Status::Cancelled;
            result.snapshot = None
        }
        result
    }
}

fn walk(
    task: TaskId,
    req: ScanRequest,
    stop: &impl Fn() -> bool,
    tx: mpsc::SyncSender<Progress>,
    table: io::Result<Vec<Mount>>,
) -> Outcome {
    let mut out = Outcome {
        task,
        status: Status::Failed,
        snapshot: None,
        errors: vec![],
        skipped: BTreeMap::new(),
    };
    let table = match table {
        Ok(m) => m,
        Err(e) => {
            out.errors.push(Failure::from_io(
                "mountinfo",
                "/proc/self/mountinfo".into(),
                e,
            ));
            return out;
        }
    };
    let boundaries: HashSet<_> = table.iter().map(|m| m.path.as_path()).collect();
    let virtuals: Vec<_> = table
        .iter()
        .filter(|m| m.virtual_fs())
        .map(|m| &m.path)
        .collect();
    let mut exclude = vec![];
    for p in req.exclude {
        if stop() {
            return out;
        }
        match fs::canonicalize(&p) {
            Ok(x) => exclude.push(x),
            Err(e) => {
                out.errors.push(Failure::from_io("exclude", p, e));
                return out;
            }
        }
    }
    let mut roots = vec![];
    for p in req.roots {
        if stop() {
            return out;
        }
        match fs::symlink_metadata(&p).and_then(|m| {
            if m.is_dir() {
                fs::canonicalize(&p)
            } else {
                Err(io::ErrorKind::NotADirectory.into())
            }
        }) {
            Ok(path) => roots.push(path),
            Err(e) => out.errors.push(Failure::from_io("root", p, e)),
        }
    }
    roots.sort();
    roots.dedup();
    let mut nodes: Vec<Node> = vec![];
    let mut dirs = HashSet::new();
    for root in roots {
        // Keep one iterator per ancestor rather than buffering a wide directory.
        let mut stack: Vec<(usize, PathBuf, fs::ReadDir)> = Vec::new();
        let mut first = Some(root);
        loop {
            let (path, parent) = if let Some(path) = first.take() {
                (path, None)
            } else if let Some((i, dir, entries)) = stack.last_mut() {
                match entries.next() {
                    Some(Ok(entry)) => (entry.path(), Some(*i)),
                    Some(Err(err)) => {
                        nodes[*i].incomplete = true;
                        out.errors.push(Failure::from_io("entry", dir.clone(), err));
                        continue;
                    }
                    None => {
                        stack.pop();
                        continue;
                    }
                }
            } else {
                break;
            };
            if stop() {
                return out;
            }
            let reason = if exclude.iter().any(|p| path.starts_with(p)) {
                Some("excluded")
            } else if parent.is_some() && !req.cross_mounts && boundaries.contains(path.as_path()) {
                Some("mount")
            } else if (parent.is_none() || boundaries.contains(path.as_path()))
                && virtuals.iter().any(|p| path.starts_with(p))
            {
                Some("virtual")
            } else {
                None
            };
            if let Some(r) = reason {
                if let Some(p) = parent {
                    nodes[p].omitted = true;
                }
                *out.skipped.entry(r).or_default() += 1;
                continue;
            }
            let meta = match fs::symlink_metadata(&path) {
                Ok(m) => m,
                Err(e) => {
                    if let Some(i) = parent {
                        let n: &mut Node = &mut nodes[i];
                        n.incomplete = true
                    }
                    out.errors.push(Failure::from_io("stat", path, e));
                    continue;
                }
            };
            if !meta.is_dir() && !meta.is_file() {
                if let Some(p) = parent {
                    nodes[p].omitted = true;
                }
                *out.skipped
                    .entry(if meta.is_symlink() {
                        "symlink"
                    } else {
                        "special"
                    })
                    .or_default() += 1;
                continue;
            }
            let identity = (meta.dev(), meta.ino());
            if meta.is_dir() && !dirs.insert(identity) {
                if let Some(p) = parent {
                    nodes[p].omitted = true;
                }
                *out.skipped.entry("duplicate directory").or_default() += 1;
                continue;
            }
            let index = nodes.len();
            let mount = parent
                .filter(|_| !boundaries.contains(path.as_path()))
                .map(|p| nodes[p].mount)
                .unwrap_or_else(|| {
                    table
                        .iter()
                        .filter(|m| path.starts_with(&m.path))
                        .max_by_key(|m| m.path.as_os_str().len())
                        .map_or(0, |m| m.id)
                });
            nodes.push(Node {
                mount,
                name: if parent.is_none() {
                    path.as_os_str()
                } else {
                    path.file_name().unwrap_or_default()
                }
                .into(),
                parent,
                directory: meta.is_dir(),
                logical: meta.len(),
                allocated: meta.blocks().saturating_mul(512),
                identity,
                links: u32::try_from(meta.nlink()).unwrap_or(u32::MAX),
                modified: meta.mtime(),
                accessed: meta.atime(),
                changed: (meta.ctime(), meta.ctime_nsec()),
                omitted: false,
                incomplete: false,
            });
            if index.is_multiple_of(1024) {
                let _ = tx.try_send(Progress {
                    task,
                    visited: index + 1,
                });
            }
            if !meta.is_dir() {
                continue;
            }
            let entries = match fs::read_dir(&path) {
                Ok(entries) => entries,
                Err(e) => {
                    nodes[index].incomplete = true;
                    out.errors.push(Failure::from_io("read_dir", path, e));
                    continue;
                }
            };
            stack.push((index, path, entries));
        }
    }
    let _ = tx.try_send(Progress {
        task,
        visited: nodes.len(),
    });
    if !nodes.is_empty() {
        // Snapshot IDs must not collide across independent scanner instances.
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let referenced: HashSet<u64> = nodes.iter().map(|n| n.mount).collect();
        let filesystems = table
            .iter()
            .filter(|m| referenced.contains(&m.id))
            .map(|m| (m.id, m.filesystem.clone()))
            .collect();
        out.snapshot = Snapshot::new(SnapshotId(NEXT.fetch_add(1, Ordering::Relaxed)), nodes)
            .map(|s| s.with_filesystems(filesystems));
        if out.snapshot.is_some() {
            out.status = if out.errors.is_empty() {
                Status::Complete
            } else {
                Status::Partial
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mount_boundaries() {
        assert_eq!(
            decode(br"/media/a\040b\134c"),
            PathBuf::from("/media/a b\\c")
        );
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let nested = root.join("src");
        for cross_mounts in [false, true] {
            let (tx, _rx) = mpsc::sync_channel(2);
            let result = walk(
                TaskId(1),
                ScanRequest {
                    roots: vec![root.clone()],
                    cross_mounts,
                    ..Default::default()
                },
                &|| false,
                tx,
                Ok(vec![Mount {
                    device: vec![],
                    root: "/".into(),
                    id: 1,
                    path: nested.clone(),
                    filesystem: "ext4".into(),
                }]),
            );
            let snap = result.snapshot.unwrap();
            let src = snap.nodes().iter().find(|n| n.name == "src");
            if cross_mounts {
                assert_eq!(snap.filesystem(src.unwrap().mount), Some("ext4"));
            } else {
                assert!(src.is_none());
            }
            assert!(!snap.uses_btrfs());
            assert_eq!(
                snap.nodes().iter().any(|n| n.name == "scanner.rs"),
                cross_mounts
            );
        }
    }
}
