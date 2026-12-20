//! Read-only planning and validation. The caller supplies the recycle-only backend.
use crate::{
    Mount,
    duplicates::{Duplicates, equal, same},
    mounts,
};
use diskcleaner_core::{Snapshot, i18n::t, trf};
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
/// Size estimate for a cleanup plan. `allocated` counts each inode once (hard links
/// share one inode); `release` is what emptying the trash is expected to free, which
/// only includes inodes whose every hard link is in the plan. Reflink and snapshot
/// shared extents are not detected, so `release` can be overstated.
#[derive(Default, Debug, PartialEq, Eq)]
pub struct Estimate {
    pub files: u64,
    pub logical: u128,
    pub allocated: u128,
    pub release: u128,
    /// Inodes with links outside the plan; their `retained_bytes` stay allocated.
    pub retained_inodes: u64,
    pub retained_bytes: u128,
    /// Inodes with extents shared by reflink or snapshot copies; deleting them frees nothing.
    pub shared_inodes: u64,
    pub shared_bytes: u128,
    /// Inodes whose extent map could not be read; sharing is unknown, so they are
    /// excluded from `release` (conservative).
    pub unknown_inodes: u64,
    pub unknown_bytes: u128,
}
pub struct CleanupPlan {
    snap: Arc<Snapshot>,
    items: Vec<usize>,
    members: HashMap<usize, Vec<usize>>,
    keep: HashMap<(u64, u64), Arc<[usize]>>,
    protected: Vec<PathBuf>,
    shared: HashSet<(u64, u64)>,
    unknown: HashSet<(u64, u64)>,
}
fn check_path(s: &Snapshot, i: usize, protected: &[PathBuf]) -> Result<(), String> {
    let path = s.path(i);
    let n = &s.nodes()[i];
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if !path.is_absolute() {
        return Err(t(
            "路径不是绝对路径，无法安全回收",
            "Path is not absolute and cannot be safely recycled",
        )
        .into());
    }
    if let Some((root, uninstall)) = if path.starts_with("/usr") {
        Some((
            "/usr",
            t(
                "请通过软件包管理器卸载对应软件（Debian/Ubuntu 可用 `sudo apt remove <软件包名>`，可先用 `dpkg -S <路径>` 查询软件包）",
                "uninstall the software with your package manager (on Debian/Ubuntu, use `sudo apt remove <package>`; use `dpkg -S <path>` to find the package)",
            ),
        ))
    } else if path.starts_with("/opt") {
        Some((
            "/opt",
            t(
                "请使用该软件自带的卸载程序或软件包管理器卸载，不要直接删除安装目录",
                "use the application's uninstaller or package manager instead of deleting its installation directory",
            ),
        ))
    } else if path.starts_with("/snap") {
        Some((
            "/snap",
            t(
                "请使用 `sudo snap remove <软件名>` 卸载对应 Snap 软件",
                "uninstall the Snap with `sudo snap remove <name>`",
            ),
        ))
    } else {
        None
    } {
        return Err(trf!(
            "位于软件安装目录（{}），由软件包管理器或安装程序管理，不能直接清理。{}。如果只想清理该软件的用户数据或缓存，请改为扫描用户目录，在 ~/.config、~/.cache 或 ~/.local/share 下找到与软件同名的目录（部分软件也会使用 ~/.<软件名>）后单独加入待清理或手动删除。",
            "Located in a software installation directory ({}), which is managed by a package manager or installer and cannot be cleaned directly. Please {}. If you only want to clean this application's user data or cache, scan your home directory instead and look for a matching directory under ~/.config, ~/.cache, or ~/.local/share (some applications also use ~/.<app-name>), then add it to the cleanup list separately or delete it manually.",
            root,
            uninstall
        ));
    }
    if ["/dev", "/proc", "/sys", "/run"]
        .iter()
        .any(|p| path.starts_with(p))
    {
        return Err(t(
            "位于虚拟文件系统或运行时目录，不是可回收的磁盘数据",
            "Located in a virtual filesystem or runtime directory; this is not recyclable disk data",
        )
        .into());
    }
    if let Some(root) = [
        "/bin", "/boot", "/etc", "/lib", "/lib32", "/lib64", "/root", "/sbin", "/var",
    ]
    .iter()
    .find(|p| path.starts_with(p))
    {
        let hint = if *root == "/var" {
            t(
                "系统日志、缓存等请使用对应的系统工具处理，软件请通过软件包管理器卸载",
                "manage system logs and caches with their dedicated system tools, and uninstall software with the package manager",
            )
        } else {
            t(
                "请通过系统工具或软件包管理器管理",
                "manage it through system tools or the package manager",
            )
        };
        return Err(trf!(
            "位于受保护的系统目录（{}），不能直接清理；{}。如果只想清理软件的用户数据或缓存，请改为扫描用户目录，在 ~/.config、~/.cache 或 ~/.local/share 下找到与软件同名的目录后单独加入待清理或手动删除。",
            "Located in a protected system directory ({}), which cannot be cleaned directly; please {}. If you only want to clean an application's user data or cache, scan your home directory instead and find the matching directory under ~/.config, ~/.cache, or ~/.local/share, then add it to the cleanup list separately or delete it manually.",
            root,
            hint
        ));
    }
    if ["/", "/home", "/tmp", "/mnt", "/media"]
        .iter()
        .any(|p| path == Path::new(p))
    {
        return Err(t(
            "系统根目录、挂载点或公共目录不能整体回收，请选择其下的具体目录或文件",
            "The filesystem root, mount point, or shared directory cannot be recycled as a whole; choose a specific directory or file inside it",
        )
        .into());
    }
    if let Some(h) = &home {
        if h.starts_with(&path) {
            return Err(t(
                "不能回收当前用户主目录本身或其上级目录",
                "Cannot recycle the current user's home directory or one of its parents",
            )
            .into());
        }
        for x in [".ssh", ".gnupg", ".local/share/Trash"] {
            let sensitive = h.join(x);
            if path.starts_with(&sensitive) {
                return Err(trf!(
                    "位于受保护的用户敏感目录（~/{}）内，不能清理",
                    "Located inside a protected user-sensitive directory (~/{}); it cannot be cleaned",
                    x
                ));
            }
            if sensitive.starts_with(&path) {
                return Err(trf!(
                    "包含受保护的用户敏感目录（~/{}），不能整体回收；请进入目录选择其他子项",
                    "Contains the protected user-sensitive directory (~/{}), so it cannot be recycled as a whole; enter it and select other items",
                    x
                ));
            }
        }
    }
    if let Some(p) = protected.iter().find(|p| path.starts_with(p)) {
        return Err(trf!(
            "位于本次会话已保护的路径 {:?} 内，请先解除保护",
            "Located inside the path {:?} protected in this session; unprotect it first",
            p
        ));
    }
    if let Some(p) = protected.iter().find(|p| p.starts_with(&path)) {
        return Err(trf!(
            "包含本次会话已保护的路径 {:?}，不能整体回收",
            "Contains the path {:?} protected in this session and cannot be recycled as a whole",
            p
        ));
    }
    if n.parent.is_none() {
        return Err(t(
            "不能回收扫描根目录本身，请选择其下的具体子项",
            "Cannot recycle the scan root itself; choose a specific item inside it",
        )
        .into());
    }
    if n.mount == 0 {
        return Err(t(
            "无法确定该路径所属的挂载点，请重新扫描",
            "Could not determine the mount point for this path; please scan again",
        )
        .into());
    }
    if n.incomplete {
        return Err(t(
            "目录扫描不完整（部分子项不可读或无法枚举），请修复权限后重新扫描",
            "The directory scan is incomplete (some entries are unreadable or could not be enumerated); fix permissions and scan again",
        )
        .into());
    }
    if n.omitted {
        return Err(t(
            "目录含扫描时跳过的子项（符号链接、特殊文件、嵌套挂载或排除项），请进入目录选择具体文件",
            "The directory contains items skipped during scanning (symlinks, special files, nested mounts, or excluded paths); enter the directory and select specific files",
        )
        .into());
    }
    Ok(())
}
/// An ancestor directory is "shared writable" when someone other than the
/// current user can rename or replace its entries, which would let that user
/// redirect the path between validation and the GIO call. A sticky bit makes
/// entry removal owner-only, so sticky directories stay allowed even when
/// world-writable. The group-write bit is only a risk when the directory's
/// group is not the user's own primary group: Ubuntu and Debian default to a
/// private per-user primary group, where group-write grants access to no one
/// else. A shared primary group remains an accepted edge case.
fn writable_by_others(mode: u32, gid: u32, egid: u32) -> bool {
    mode & 0o1000 == 0 && (mode & 0o002 != 0 || mode & 0o020 != 0 && gid != egid)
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
        return Err(t(
            "对象已变化、非本人所有或路径不可信",
            "The target changed, is not owned by you, or its path is untrusted",
        )
        .into());
    }
    let mut parent = n.parent;
    while let Some(j) = parent {
        let d = fs::symlink_metadata(s.path(j)).map_err(|e| e.to_string())?;
        if !d.is_dir()
            || (d.dev(), d.ino()) != s.nodes()[j].identity
            || writable_by_others(d.mode(), d.gid(), rustix::process::getegid().as_raw())
        {
            return Err(t(
                "父目录已变化或可被其他用户写入",
                "The parent directory changed or is writable by other users",
            )
            .into());
        }
        parent = s.nodes()[j].parent;
    }
    Ok(())
}
/// A path is cleaned only on the root filesystem, on a whole-filesystem mount, or
/// on a self-bind mount whose source equals its mount point (for example the
/// `--filesystem=host` bind of `/home` onto `/home` inside a Flatpak sandbox).
/// Bind mounts of arbitrary subtrees and the same subtree exposed twice are refused.
fn mount_allows_cleanup(table: &[Mount], recorded: u64, path: &Path) -> Result<(), String> {
    let mount = table
        .iter()
        .filter(|m| path.starts_with(&m.path))
        .max_by_key(|m| m.path.as_os_str().len())
        .ok_or(t("挂载点消失", "Mount point disappeared"))?;
    let whole_filesystem = mount.root == Path::new("/") || mount.root == mount.path;
    if mount.id != recorded
        || mount.virtual_fs()
        || (mount.path != Path::new("/")
            && (!whole_filesystem
                || table.iter().any(|other| {
                    other.id != mount.id && other.root == mount.root && other.device == mount.device
                })))
        || table.iter().any(|m| m.path.starts_with(path))
    {
        return Err(t(
            "挂载点变化或受保护",
            "The mount point changed or is protected",
        )
        .into());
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
            return Err(t(
                "清单为空或已失效",
                "The cleanup list is empty or no longer valid",
            )
            .into());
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
                    return Err(t("受保护路径的别名", "Alias of a protected path").into());
                }
                check_path(&snap, i, &protected)
                    .map_err(|why| format!("{:?}: {why}", snap.path(i)))?;
                if n.mount != snap.nodes()[root].mount {
                    return Err(t(
                        "目录包含其他挂载点",
                        "The directory contains another mount point",
                    )
                    .into());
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
                return Err(t(
                    "查重结果不属于此快照",
                    "The duplicate-check result does not belong to this snapshot",
                )
                .into());
            }
            let retained: Arc<[usize]> = group
                .iter()
                .copied()
                .filter(|&i| !selected_identities.contains(&snap.nodes()[i].identity))
                .collect();
            for &i in group {
                if selected_identities.contains(&snap.nodes()[i].identity) {
                    if retained.is_empty() {
                        return Err(trf!(
                            "必须保留至少一个独立副本：{:?}",
                            "At least one independent copy must be kept: {:?}",
                            snap.path(i)
                        ));
                    }
                    keep.insert(snap.nodes()[i].identity, retained.clone());
                }
            }
        }
        let mut shared = HashSet::new();
        for group in &groups.shared {
            for &i in group {
                if i >= owners.len() {
                    return Err(t(
                        "查重结果不属于此快照",
                        "The duplicate-check result does not belong to this snapshot",
                    )
                    .into());
                }
                shared.insert(snap.nodes()[i].identity);
            }
        }
        let mut unknown = HashSet::new();
        for &i in &groups.unknown {
            if i >= owners.len() {
                return Err(t(
                    "查重结果不属于此快照",
                    "The duplicate-check result does not belong to this snapshot",
                )
                .into());
            }
            unknown.insert(snap.nodes()[i].identity);
        }
        Ok(Self {
            snap,
            items,
            members,
            keep,
            protected,
            shared,
            unknown,
        })
    }
    pub fn summary(&self) -> Estimate {
        let mut est = Estimate::default();
        // identity -> (links, allocated, links included in the plan)
        let mut inodes = HashMap::<(u64, u64), (u32, u64, u64)>::new();
        for &i in self.members.values().flatten() {
            let n = &self.snap.nodes()[i];
            if n.directory {
                continue;
            }
            est.files += 1;
            est.logical += u128::from(n.logical);
            inodes
                .entry(n.identity)
                .or_insert((n.links, n.allocated, 0))
                .2 += 1;
        }
        for (&identity, &(links, allocated, planned)) in &inodes {
            est.allocated += u128::from(allocated);
            if self.shared.contains(&identity) {
                est.shared_inodes += 1;
                est.shared_bytes += u128::from(allocated);
            } else if self.unknown.contains(&identity) {
                est.unknown_inodes += 1;
                est.unknown_bytes += u128::from(allocated);
            } else if planned == u64::from(links) {
                est.release += u128::from(allocated);
            } else {
                est.retained_inodes += 1;
                est.retained_bytes += u128::from(allocated);
            }
        }
        est
    }
    pub fn paths(&self) -> impl Iterator<Item = PathBuf> + '_ {
        self.items.iter().map(|&i| self.snap.path(i))
    }
    fn validate(&self, root: usize, c: &AtomicBool) -> Result<(), String> {
        let table = mounts().map_err(|e| e.to_string())?;
        mount_allows_cleanup(&table, self.snap.nodes()[root].mount, &self.snap.path(root))?;
        let mut counts = HashMap::<usize, usize>::new();
        for &i in &self.members[&root] {
            if c.load(Ordering::Relaxed) {
                return Err(t("已取消", "Cancelled").into());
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
                return Err(t(
                    "未找到内容一致的保留副本",
                    "No retained copy with identical content was found",
                )
                .into());
            }
        }
        for &i in &self.members[&root] {
            if self.snap.nodes()[i].directory {
                let count = fs::read_dir(self.snap.path(i))
                    .and_then(|mut it| it.try_fold(0usize, |n, e| e.map(|_| n + 1)))
                    .map_err(|e| e.to_string())?;
                if count != counts.get(&i).copied().unwrap_or(0) {
                    return Err(t(
                        "目录内容变化，请重新预览",
                        "Directory contents changed; please preview again",
                    )
                    .into());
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
            links: 1,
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
    fn shared_writable_parent_ignores_the_users_own_primary_group() {
        let egid = 1000;
        // World-writable without sticky is shared regardless of group.
        assert!(writable_by_others(0o777, egid, egid));
        assert!(writable_by_others(0o777, egid + 1, egid));
        // Sticky protects entry ownership even when world-writable.
        assert!(!writable_by_others(0o1777, egid, egid));
        assert!(!writable_by_others(0o1777, egid + 1, egid));
        // The user's own primary group is not "others".
        assert!(!writable_by_others(0o775, egid, egid));
        // Any other group with the group-write bit is shared.
        assert!(writable_by_others(0o775, egid + 1, egid));
        // No group/other write is safe.
        assert!(!writable_by_others(0o755, egid + 1, egid));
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

    fn mount(id: u64, path: &str, root: &str, device: &[u8], filesystem: &str) -> Mount {
        Mount {
            id,
            path: path.into(),
            root: root.into(),
            device: device.to_vec(),
            filesystem: filesystem.into(),
        }
    }

    #[test]
    fn whole_filesystem_and_self_bind_mounts_are_accepted() {
        // Own partition mounted at /home: mount root is "/".
        let table = vec![
            mount(1, "/", "/", b"0:1", "ext4"),
            mount(2, "/home", "/", b"0:2", "ext4"),
        ];
        assert!(mount_allows_cleanup(&table, 2, Path::new("/home/user/a")).is_ok());
        // Flatpak --filesystem=host binds /home onto /home: mount root equals mount point.
        let table = vec![
            mount(1, "/", "/", b"0:1", "ext4"),
            mount(2, "/home", "/home", b"0:1", "ext4"),
        ];
        assert!(mount_allows_cleanup(&table, 2, Path::new("/home/user/a")).is_ok());
    }

    #[test]
    fn subtree_binds_aliases_and_mount_changes_are_refused() {
        // Bind of an arbitrary subtree at another path stays refused.
        let table = vec![
            mount(1, "/", "/", b"0:1", "ext4"),
            mount(2, "/mnt/foo", "/data/foo", b"0:1", "ext4"),
        ];
        assert!(mount_allows_cleanup(&table, 2, Path::new("/mnt/foo/a")).is_err());
        // The same subtree visible at two paths stays refused.
        let table = vec![
            mount(1, "/", "/", b"0:1", "ext4"),
            mount(2, "/home", "/home", b"0:1", "ext4"),
            mount(3, "/run/host/home", "/home", b"0:1", "ext4"),
        ];
        assert!(mount_allows_cleanup(&table, 2, Path::new("/home/user/a")).is_err());
        // The recorded mount id changed since the scan.
        let table = vec![
            mount(1, "/", "/", b"0:1", "ext4"),
            mount(2, "/home", "/home", b"0:1", "ext4"),
        ];
        assert!(mount_allows_cleanup(&table, 9, Path::new("/home/user/a")).is_err());
        // A mount point exists inside the target path.
        let table = vec![
            mount(1, "/", "/", b"0:1", "ext4"),
            mount(2, "/home/user/a/sub", "/", b"0:2", "ext4"),
        ];
        assert!(mount_allows_cleanup(&table, 1, Path::new("/home/user/a")).is_err());
        // Virtual filesystems are never cleaned.
        let table = vec![mount(1, "/", "/", b"0:1", "proc")];
        assert!(mount_allows_cleanup(&table, 1, Path::new("/home/user/a")).is_err());
        // A path with no covering mount is refused.
        let table = vec![mount(1, "/mnt/data", "/", b"0:1", "ext4")];
        assert!(mount_allows_cleanup(&table, 1, Path::new("/home/user/a")).is_err());
    }

    #[test]
    fn summary_uses_allocated_and_releases_only_fully_covered_hard_links() {
        let file = |name: &str, logical: u64, allocated: u64, links: u32, ino: u64| Node {
            name: name.into(),
            parent: Some(0),
            directory: false,
            logical,
            allocated,
            identity: (1, ino),
            links,
            mount: 1,
            modified: 0,
            accessed: 0,
            changed: (0, 0),
            omitted: false,
            incomplete: false,
        };
        let nodes = vec![
            node("/", None, true),
            file("sparse", 1 << 20, 4096, 1, 1),
            file("pair-a", 100, 8192, 2, 2),
            file("pair-b", 100, 8192, 2, 2),
            file("one-of-two", 50, 4096, 2, 3),
        ];
        let snap = Arc::new(Snapshot::new(SnapshotId(1), nodes).unwrap());
        let plan = CleanupPlan::freeze(
            snap.clone(),
            &[1, 2, 3, 4].into(),
            &Duplicates::default(),
            vec![],
        )
        .unwrap();
        let e = plan.summary();
        assert_eq!(e.files, 4);
        assert_eq!(e.logical, (1 << 20) + 100 + 100 + 50);
        assert_eq!(e.allocated, 4096 + 8192 + 4096);
        assert_eq!(e.release, 4096 + 8192);
        assert_eq!((e.retained_inodes, e.retained_bytes), (1, 4096));
        // Selecting one path of a hard-linked pair releases nothing for that inode.
        let plan = CleanupPlan::freeze(snap, &[2].into(), &Duplicates::default(), vec![]).unwrap();
        let e = plan.summary();
        assert_eq!((e.files, e.allocated, e.release), (1, 8192, 0));
        assert_eq!((e.retained_inodes, e.retained_bytes), (1, 8192));
    }

    #[test]
    fn summary_excludes_shared_and_unknown_extents_from_release() {
        let file = |name: &str, allocated: u64, ino: u64| Node {
            name: name.into(),
            parent: Some(0),
            directory: false,
            logical: allocated,
            allocated,
            identity: (1, ino),
            links: 1,
            mount: 1,
            modified: 0,
            accessed: 0,
            changed: (0, 0),
            omitted: false,
            incomplete: false,
        };
        let nodes = vec![
            node("/", None, true),
            file("reflink", 8192, 1),
            file("unknown", 4096, 2),
            file("plain", 2048, 3),
        ];
        let snap = Arc::new(Snapshot::new(SnapshotId(1), nodes).unwrap());
        let duplicates = Duplicates {
            shared: vec![vec![1]],
            unknown: vec![2],
            ..Default::default()
        };
        let plan = CleanupPlan::freeze(snap, &[1, 2, 3].into(), &duplicates, vec![]).unwrap();
        let e = plan.summary();
        assert_eq!(e.allocated, 8192 + 4096 + 2048);
        assert_eq!((e.shared_inodes, e.shared_bytes), (1, 8192));
        assert_eq!((e.unknown_inodes, e.unknown_bytes), (1, 4096));
        assert_eq!(e.release, 2048);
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
