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
    if !path.is_absolute() {
        return Err("路径不是绝对路径，无法安全回收".into());
    }
    if let Some((root, uninstall)) = if path.starts_with("/usr") {
        Some((
            "/usr",
            "请通过软件包管理器卸载对应软件（Debian/Ubuntu 可用 `sudo apt remove <软件包名>`，可先用 `dpkg -S <路径>` 查询软件包）",
        ))
    } else if path.starts_with("/opt") {
        Some((
            "/opt",
            "请使用该软件自带的卸载程序或软件包管理器卸载，不要直接删除安装目录",
        ))
    } else if path.starts_with("/snap") {
        Some((
            "/snap",
            "请使用 `sudo snap remove <软件名>` 卸载对应 Snap 软件",
        ))
    } else {
        None
    } {
        return Err(format!(
            "位于软件安装目录（{root}），由软件包管理器或安装程序管理，不能直接清理。{uninstall}。如果只想清理该软件的用户数据或缓存，请改为扫描用户目录，在 ~/.config、~/.cache 或 ~/.local/share 下找到与软件同名的目录（部分软件也会使用 ~/.<软件名>）后单独加入待清理或手动删除。"
        ));
    }
    if ["/dev", "/proc", "/sys", "/run"]
        .iter()
        .any(|p| path.starts_with(p))
    {
        return Err("位于虚拟文件系统或运行时目录，不是可回收的磁盘数据".into());
    }
    if let Some(root) = [
        "/bin", "/boot", "/etc", "/lib", "/lib32", "/lib64", "/root", "/sbin", "/var",
    ]
    .iter()
    .find(|p| path.starts_with(p))
    {
        let hint = if *root == "/var" {
            "系统日志、缓存等请使用对应的系统工具处理，软件请通过软件包管理器卸载"
        } else {
            "请通过系统工具或软件包管理器管理"
        };
        return Err(format!(
            "位于受保护的系统目录（{root}），不能直接清理；{hint}。如果只想清理软件的用户数据或缓存，请改为扫描用户目录，在 ~/.config、~/.cache 或 ~/.local/share 下找到与软件同名的目录后单独加入待清理或手动删除。"
        ));
    }
    if ["/", "/home", "/tmp", "/mnt", "/media"]
        .iter()
        .any(|p| path == Path::new(p))
    {
        return Err("系统根目录、挂载点或公共目录不能整体回收，请选择其下的具体目录或文件".into());
    }
    if let Some(h) = &home {
        if h.starts_with(&path) {
            return Err("不能回收当前用户主目录本身或其上级目录".into());
        }
        for x in [".ssh", ".gnupg", ".local/share/Trash"] {
            let sensitive = h.join(x);
            if path.starts_with(&sensitive) {
                return Err(format!("位于受保护的用户敏感目录（~/{x}）内，不能清理"));
            }
            if sensitive.starts_with(&path) {
                return Err(format!(
                    "包含受保护的用户敏感目录（~/{x}），不能整体回收；请进入目录选择其他子项"
                ));
            }
        }
    }
    if let Some(p) = protected.iter().find(|p| path.starts_with(p)) {
        return Err(format!("位于本次会话已保护的路径 {p:?} 内，请先解除保护"));
    }
    if let Some(p) = protected.iter().find(|p| p.starts_with(&path)) {
        return Err(format!("包含本次会话已保护的路径 {p:?}，不能整体回收"));
    }
    if n.parent.is_none() {
        return Err("不能回收扫描根目录本身，请选择其下的具体子项".into());
    }
    if n.mount == 0 {
        return Err("无法确定该路径所属的挂载点，请重新扫描".into());
    }
    if n.incomplete {
        return Err("目录扫描不完整（部分子项不可读或无法枚举），请修复权限后重新扫描".into());
    }
    if n.omitted {
        return Err("目录含扫描时跳过的子项（符号链接、特殊文件、嵌套挂载或排除项），请进入目录选择具体文件".into());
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

#[cfg(test)]
mod tests {
    use super::*;
    use diskcleaner_core::{Node, SnapshotId};

    fn node(name: &str, parent: Option<usize>, directory: bool) -> Node {
        Node {
            name: name.into(),
            parent,
            directory,
            logical: 0,
            allocated: 0,
            identity: (0, 0),
            linked: false,
            mount: 1,
            modified: 0,
            accessed: 0,
            changed: (0, 0),
            omitted: false,
            incomplete: false,
        }
    }

    fn freeze_error(path: &str, protected: Vec<PathBuf>, patch: impl FnOnce(&mut Node)) -> String {
        let mut nodes = vec![node("/", None, true)];
        let mut parent = 0;
        for part in Path::new(path)
            .components()
            .filter_map(|c| c.as_os_str().to_str())
            .filter(|p| *p != "/")
        {
            nodes.push(node(part, Some(parent), true));
            parent = nodes.len() - 1;
        }
        patch(&mut nodes[parent]);
        let snap = Arc::new(Snapshot::new(SnapshotId(1), nodes).unwrap());
        match CleanupPlan::freeze(snap, &[parent].into(), &Duplicates::default(), protected) {
            Ok(_) => panic!("path should be rejected"),
            Err(e) => e,
        }
    }

    #[test]
    fn software_install_paths_explain_uninstall_and_user_data() {
        let e = freeze_error("/usr/share/trae-cn", vec![], |_| {});
        assert!(e.contains("/usr/share/trae-cn"));
        assert!(e.contains("卸载") && e.contains("dpkg -S"));
        assert!(e.contains("~/.config") && e.contains("~/.cache") && e.contains("~/.local/share"));
        let e = freeze_error("/var/lib/app", vec![], |_| {});
        assert!(e.contains("系统目录"), "{e}");
        assert!(!e.contains("扫描不完整"), "{e}");
    }

    #[test]
    fn scan_state_and_protected_paths_have_distinct_reasons() {
        let e = freeze_error("/srv/app", vec![], |n| n.incomplete = true);
        assert!(e.contains("扫描不完整"), "{e}");
        let e = freeze_error("/srv/app", vec![], |n| n.omitted = true);
        assert!(e.contains("跳过的子项"), "{e}");
        let e = freeze_error("/srv/app/file", vec![PathBuf::from("/srv/app")], |_| {});
        assert!(e.contains("已保护的路径") && e.contains("/srv/app"), "{e}");
    }
}
