use crate::{Failure, NodeId, SnapshotId, TaskId};
use std::{
    collections::{BTreeMap, HashMap},
    ffi::OsString,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Default, Clone)]
pub struct ScanRequest {
    pub roots: Vec<PathBuf>,
    pub exclude: Vec<PathBuf>,
    pub cross_mounts: bool,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Status {
    Complete,
    Partial,
    Cancelled,
    Failed,
}
pub struct Outcome {
    pub task: TaskId,
    pub status: Status,
    pub snapshot: Option<Snapshot>,
    pub errors: Vec<Failure>,
    pub skipped: BTreeMap<&'static str, u64>,
}
#[derive(Clone, Copy, Debug)]
pub struct Progress {
    pub task: TaskId,
    pub visited: usize,
}

#[derive(Debug)]
pub struct Node {
    pub name: OsString,
    pub parent: Option<usize>,
    pub directory: bool,
    pub logical: u64,
    pub allocated: u64,
    pub identity: (u64, u64),
    /// Hard-link count (`nlink`) observed at scan time.
    pub links: u32,
    pub mount: u64,
    pub modified: i64,
    pub accessed: i64,
    pub changed: (i64, i64),
    pub omitted: bool,
    /// True if this directory could not be completely enumerated.
    pub incomplete: bool,
}

pub struct Snapshot {
    id: SnapshotId,
    nodes: Vec<Node>,
    filesystems: BTreeMap<u64, String>,
}
impl Node {
    pub fn linked(&self) -> bool {
        self.links > 1
    }
}
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Usage {
    pub files: u64,
    pub logical: u128,
    pub allocated: u128,
    pub directory_bytes: u128,
    pub incomplete: bool,
}
impl Usage {
    fn add(&mut self, other: Self) {
        self.files += other.files;
        self.logical += other.logical;
        self.allocated += other.allocated;
        self.directory_bytes += other.directory_bytes;
        self.incomplete |= other.incomplete;
    }
}

pub struct Analysis {
    pub total: Usage,
    pub usage: Vec<Usage>,
    pub categories: BTreeMap<&'static str, Usage>,
    pub extensions: BTreeMap<OsString, Usage>,
    pub files: Vec<usize>,
    pub directories: Vec<usize>,
}

pub fn category(ext: &std::ffi::OsStr) -> &'static str {
    match ext.as_encoded_bytes() {
        b"mp4" | b"mkv" | b"avi" | b"mov" | b"webm" => "视频",
        b"wav" | b"mp3" | b"ogg" | b"flac" => "音频",
        b"png" | b"jpg" | b"jpeg" | b"gif" | b"webp" => "图片",
        b"pdf" | b"docx" | b"txt" | b"md" | b"csv" => "文档",
        b"zip" | b"gz" | b"xz" | b"tar" | b"7z" => "压缩包",
        _ => "未知",
    }
}
pub fn category_en(ext: &std::ffi::OsStr) -> &'static str {
    match ext.as_encoded_bytes() {
        b"mp4" | b"mkv" | b"avi" | b"mov" | b"webm" => "Video",
        b"wav" | b"mp3" | b"ogg" | b"flac" => "Audio",
        b"png" | b"jpg" | b"jpeg" | b"gif" | b"webp" => "Image",
        b"pdf" | b"docx" | b"txt" | b"md" | b"csv" => "Document",
        b"zip" | b"gz" | b"xz" | b"tar" | b"7z" => "Archive",
        _ => "Unknown",
    }
}
pub fn category_label(ext: &std::ffi::OsStr) -> &'static str {
    if crate::i18n::is_zh() {
        category(ext)
    } else {
        category_en(ext)
    }
}
pub fn category_matches(kind: &str, ext: &std::ffi::OsStr) -> bool {
    kind == category(ext) || kind.eq_ignore_ascii_case(category_en(ext))
}

impl Snapshot {
    /// Accept only parent-before-child nodes; each index is local to this snapshot.
    pub fn new(id: SnapshotId, nodes: Vec<Node>) -> Option<Self> {
        (u32::try_from(nodes.len()).is_ok()
            && nodes
                .iter()
                .enumerate()
                .all(|(i, n)| n.parent.is_none_or(|p| p < i && nodes[p].directory)))
        .then_some(Self {
            id,
            nodes,
            filesystems: BTreeMap::new(),
        })
    }
    /// Attach the filesystem type of each mount referenced by the snapshot.
    pub fn with_filesystems(mut self, filesystems: BTreeMap<u64, String>) -> Self {
        self.filesystems = filesystems;
        self
    }
    /// Filesystem type recorded for a mount id; absent when no mount table was supplied.
    pub fn filesystem(&self, mount: u64) -> Option<&str> {
        self.filesystems.get(&mount).map(String::as_str)
    }
    pub fn filesystems(&self) -> &BTreeMap<u64, String> {
        &self.filesystems
    }
    /// True when any scanned mount is btrfs: allocated bytes are compressed and
    /// shared extents (reflinks, snapshots) are not deduplicated.
    pub fn uses_btrfs(&self) -> bool {
        self.filesystems.values().any(|fs| fs == "btrfs")
    }
    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }
    pub fn node_id(&self, index: usize) -> Option<NodeId> {
        self.nodes.get(index).map(|_| NodeId {
            snapshot: self.id,
            index: index as u32,
        })
    }
    pub fn get(&self, id: NodeId) -> Option<&Node> {
        if id.snapshot != self.id {
            return None;
        }
        self.nodes.get(id.index as usize)
    }
    /// Reconstruct a raw path for an index in this snapshot.
    pub fn path(&self, index: usize) -> PathBuf {
        let mut parts = vec![];
        let mut cursor = Some(index);
        while let Some(i) = cursor {
            let n = &self.nodes[i];
            parts.push(&n.name);
            cursor = n.parent;
        }
        parts.into_iter().rev().collect()
    }
    /// Aggregate matching files in a subtree. None denotes cancellation or an invalid scope.
    /// Rankings use allocated bytes; directory metadata is reported separately.
    pub fn analyze(
        &self,
        scope: Option<usize>,
        matches: impl Fn(&Node) -> bool,
        limit: usize,
        cancel: &AtomicBool,
    ) -> Option<Analysis> {
        let mut a = Analysis {
            total: Usage::default(),
            usage: vec![Usage::default(); self.nodes.len()],
            categories: BTreeMap::new(),
            extensions: BTreeMap::new(),
            files: vec![],
            directories: vec![],
        };
        let mut inside = vec![false; self.nodes.len()];
        let mut owners = HashMap::new();
        for (i, n) in self.nodes.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            inside[i] = scope.is_none() || scope == Some(i) || n.parent.is_some_and(|p| inside[p]);
            if !inside[i] {
                continue;
            }
            if n.directory {
                a.directories.push(i);
                a.usage[i].directory_bytes = n.allocated.into();
                a.usage[i].incomplete = n.incomplete;
            } else if matches(n) {
                a.files.push(i);
                if n.linked() {
                    let owner = owners.entry(n.identity).or_insert(i);
                    if *owner != i && self.path(i).as_os_str() < self.path(*owner).as_os_str() {
                        *owner = i
                    }
                }
            }
        }
        for &i in &a.files {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let n = &self.nodes[i];
            let count = !n.linked() || owners.get(&n.identity) == Some(&i);
            let u = Usage {
                files: 1,
                logical: n.logical.into(),
                allocated: if count { n.allocated.into() } else { 0 },
                ..Usage::default()
            };
            a.usage[i] = u;
            let ext = Path::new(&n.name)
                .extension()
                .unwrap_or_default()
                .to_ascii_lowercase();
            a.categories.entry(category(&ext)).or_default().add(u);
            a.extensions.entry(ext).or_default().add(u);
        }
        for i in (0..self.nodes.len()).rev() {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            if !inside[i] {
                continue;
            }
            let u = a.usage[i];
            if let Some(p) = self.nodes[i].parent.filter(|&p| inside[p]) {
                a.usage[p].add(u)
            } else {
                a.total.add(u)
            }
        }
        if scope.is_some_and(|s| s >= inside.len()) {
            return None;
        }
        for list in [&mut a.files, &mut a.directories] {
            // Bound sorting work even for a million equal-sized entries.
            let cmp = |&i: &usize, &j: &usize| {
                a.usage[j]
                    .allocated
                    .cmp(&a.usage[i].allocated)
                    .then_with(|| {
                        if self.nodes[i].parent == self.nodes[j].parent {
                            self.nodes[i].name.cmp(&self.nodes[j].name)
                        } else {
                            self.path(i).as_os_str().cmp(self.path(j).as_os_str())
                        }
                    })
            };
            if limit == 0 {
                list.clear();
                continue;
            }
            let mut end = limit.min(list.len());
            while end < list.len() {
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                let size = (list.len() - end).min(limit.max(8192));
                list.copy_within(end..end + size, limit);
                list[..limit + size].select_nth_unstable_by(limit, cmp);
                end += size;
            }
            list.truncate(limit);
            list.sort_unstable_by(cmp);
        }
        (!cancel.load(Ordering::Relaxed)).then_some(a)
    }
}
