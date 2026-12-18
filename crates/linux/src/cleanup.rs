//! Read-only planning and validation. The caller supplies the recycle-only backend.
use crate::{
    duplicates::{Duplicates, equal, same},
    mounts,
};
use diskcleaner_core::Snapshot;
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Debug, PartialEq)]
pub enum State {
    Recycled,
    Skipped(String),
    Failed(String),
    NotRun,
}
pub struct Report {
    pub path: PathBuf,
    pub state: State,
}
pub struct CleanupPlan {
    snap: Arc<Snapshot>,
    items: Vec<usize>,
    members: HashMap<usize, Vec<usize>>,
    keep: HashMap<(u64, u64), Arc<[usize]>>,
    protected: Vec<PathBuf>,
}
fn check_path(s: &Snapshot, i: usize, protected: &[PathBuf]) -> Result<(), String> {
    let path = s.path(i);
    let n = &s.nodes()[i];
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if !path.is_absolute()
        || n.parent.is_none()
        || n.incomplete
        || n.omitted
        || n.mount == 0
        || [
            "/bin", "/boot", "/dev", "/etc", "/lib", "/lib32", "/lib64", "/opt", "/proc", "/root",
            "/run", "/sbin", "/sys", "/usr", "/var", "/snap",
        ]
        .iter()
        .any(|p| path.starts_with(p))
        || ["/", "/home", "/tmp", "/mnt", "/media"]
            .iter()
            .any(|p| path == Path::new(p))
        || home.as_ref().is_some_and(|h| {
            h.starts_with(&path)
                || [".ssh", ".gnupg", ".local/share/Trash"]
                    .iter()
                    .any(|x| path.starts_with(h.join(x)) || h.join(x).starts_with(&path))
        })
        || protected
            .iter()
            .any(|p| path.starts_with(p) || p.starts_with(&path))
    {
        return Err("受保护或扫描不完整".into());
    }
    Ok(())
}
fn verify(s: &Snapshot, i: usize) -> Result<(), String> {
    let p = s.path(i);
    let n = &s.nodes()[i];
    let m = fs::symlink_metadata(&p).map_err(|e| e.to_string())?;
    if !same(n, &m)
        || m.uid() != rustix::process::geteuid().as_raw()
        || m.is_symlink()
        || fs::canonicalize(&p).ok().as_ref() != Some(&p)
    {
        return Err("对象已变化、非本人所有或路径不可信".into());
    }
    let mut parent = n.parent;
    while let Some(j) = parent {
        let d = fs::symlink_metadata(s.path(j)).map_err(|e| e.to_string())?;
        if !d.is_dir()
            || (d.dev(), d.ino()) != s.nodes()[j].identity
            || d.mode() & 0o022 != 0 && d.mode() & 0o1000 == 0
        {
            return Err("父目录已变化或可被其他用户写入".into());
        }
        parent = s.nodes()[j].parent;
    }
    Ok(())
}
impl CleanupPlan {
    /// Freeze the entire selection, coalescing children covered by an explicitly chosen directory.
    pub fn freeze(
        snap: Arc<Snapshot>,
        selected: &BTreeSet<usize>,
        groups: &Duplicates,
        protected: Vec<PathBuf>,
    ) -> Result<Self, String> {
        if selected.is_empty() || selected.last().is_some_and(|&i| i >= snap.nodes().len()) {
            return Err("清单为空或已失效".into());
        }
        let protected_ids: HashSet<_> = protected
            .iter()
            .filter_map(|p| {
                std::fs::symlink_metadata(p)
                    .ok()
                    .map(|m| (m.dev(), m.ino()))
            })
            .collect();
        let mut owners = vec![None; snap.nodes().len()];
        let mut members = HashMap::<usize, Vec<usize>>::new();
        let mut items = vec![];
        for (i, n) in snap.nodes().iter().enumerate() {
            let owner = n
                .parent
                .and_then(|p| owners[p])
                .or_else(|| selected.contains(&i).then_some(i));
            if let Some(root) = owner {
                if protected_ids.contains(&n.identity) {
                    return Err("受保护路径的别名".into());
                }
                check_path(&snap, i, &protected)
                    .map_err(|why| format!("{:?}: {why}", snap.path(i)))?;
                if n.mount != snap.nodes()[root].mount {
                    return Err("目录包含其他挂载点".into());
                }
                if i == root {
                    items.push(i)
                }
                owners[i] = owner;
                members.entry(root).or_default().push(i);
            }
        }
        let mut keep = HashMap::new();
        let selected_identities: HashSet<_> = members
            .values()
            .flatten()
            .map(|&i| snap.nodes()[i].identity)
            .collect();
        for group in &groups.groups {
            if group.iter().any(|&i| i >= owners.len()) {
                return Err("查重结果不属于此快照".into());
            }
            let retained: Arc<[usize]> = group
                .iter()
                .copied()
                .filter(|&i| !selected_identities.contains(&snap.nodes()[i].identity))
                .collect();
            for &i in group {
                if selected_identities.contains(&snap.nodes()[i].identity) {
                    if retained.is_empty() {
                        return Err(format!("必须保留至少一个独立副本：{:?}", snap.path(i)));
                    }
                    keep.insert(snap.nodes()[i].identity, retained.clone());
                }
            }
        }
        Ok(Self {
            snap,
            items,
            members,
            keep,
            protected,
        })
    }
    pub fn summary(&self) -> (usize, u128) {
        let mut count = 0;
        let mut bytes = 0;
        for &i in self.members.values().flatten() {
            let n = &self.snap.nodes()[i];
            if !n.directory {
                count += 1;
                bytes += u128::from(n.logical);
            }
        }
        (count, bytes)
    }
    pub fn paths(&self) -> impl Iterator<Item = PathBuf> + '_ {
        self.items.iter().map(|&i| self.snap.path(i))
    }
    fn validate(&self, root: usize, c: &AtomicBool) -> Result<(), String> {
        let table = mounts().map_err(|e| e.to_string())?;
        let path = self.snap.path(root);
        let mount = table
            .iter()
            .filter(|m| path.starts_with(&m.path))
            .max_by_key(|m| m.path.as_os_str().len())
            .ok_or("挂载点消失")?;
        if mount.id != self.snap.nodes()[root].mount
            || mount.virtual_fs()
            || (mount.path != Path::new("/")
                && (mount.root != Path::new("/")
                    || table.iter().any(|other| {
                        other.id != mount.id
                            && other.root == mount.root
                            && other.device == mount.device
                    })))
            || table.iter().any(|m| m.path.starts_with(&path))
        {
            return Err("挂载点变化或受保护".into());
        }
        let mut counts = HashMap::<usize, usize>::new();
        for &i in &self.members[&root] {
            if c.load(Ordering::Relaxed) {
                return Err("已取消".into());
            }
            let n = &self.snap.nodes()[i];
            check_path(&self.snap, i, &self.protected)?;
            verify(&self.snap, i)?;
            if let Some(p) = n.parent {
                *counts.entry(p).or_default() += 1
            }
            if let Some(retained) = self.keep.get(&n.identity)
                && !retained.iter().any(|&other| {
                    verify(&self.snap, other).is_ok()
                        && equal(&self.snap, i, other, c).unwrap_or(false)
                })
            {
                return Err("未找到内容一致的保留副本".into());
            }
        }
        for &i in &self.members[&root] {
            if self.snap.nodes()[i].directory {
                let count = fs::read_dir(self.snap.path(i))
                    .and_then(|mut it| it.try_fold(0usize, |n, e| e.map(|_| n + 1)))
                    .map_err(|e| e.to_string())?;
                if count != counts.get(&i).copied().unwrap_or(0) {
                    return Err("目录内容变化，请重新预览".into());
                }
            }
        }
        verify(&self.snap, root)
    }
    /// Consuming the plan prevents replay. No permanent-delete fallback.
    pub fn execute(
        self,
        c: &AtomicBool,
        mut recycle: impl FnMut(&Path) -> Result<(), String>,
    ) -> Vec<Report> {
        self.items
            .iter()
            .map(|&i| {
                let path = self.snap.path(i);
                let state = if c.load(Ordering::Acquire) {
                    State::NotRun
                } else {
                    let valid = self.validate(i, c);
                    if c.load(Ordering::Acquire) {
                        State::NotRun
                    } else if let Err(e) = valid {
                        State::Skipped(e)
                    } else {
                        match recycle(&path) {
                            Ok(()) => State::Recycled,
                            Err(e) => State::Failed(e),
                        }
                    }
                };
                Report { path, state }
            })
            .collect()
    }
}
