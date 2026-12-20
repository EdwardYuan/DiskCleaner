use crate::extents::{self, Extent};
use diskcleaner_core::{Node, Snapshot};
use rustix::fs::OFlags;
use std::{
    collections::{HashMap, HashSet},
    fs::{File, Metadata, OpenOptions},
    io::{self, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

pub(crate) fn same(n: &Node, m: &Metadata) -> bool {
    (m.dev(), m.ino()) == n.identity
        && m.is_dir() == n.directory
        && (m.ctime(), m.ctime_nsec()) == n.changed
        && m.len() == n.logical
}
fn open(path: &Path, n: &Node) -> io::Result<File> {
    let f = OpenOptions::new()
        .read(true)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
        .open(path)?;
    check(&f, n)?;
    Ok(f)
}
fn check(f: &File, n: &Node) -> io::Result<()> {
    let m = f.metadata()?;
    if m.is_file() && same(n, &m) {
        Ok(())
    } else {
        Err(io::ErrorKind::InvalidData.into())
    }
}
const SAMPLE_BYTES: u64 = 4096;

fn hash(s: &Snapshot, i: usize, sample: bool, c: &AtomicBool) -> io::Result<blake3::Hash> {
    let n = &s.nodes()[i];
    let mut f = open(&s.path(i), n)?;
    let mut h = blake3::Hasher::new();
    let mut buf = [0; 65536];
    let mut left = if sample {
        n.logical.min(SAMPLE_BYTES)
    } else {
        n.logical
    };
    while left > 0 {
        if c.load(Ordering::Relaxed) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let len = left.min(buf.len() as u64) as usize;
        f.read_exact(&mut buf[..len])?;
        h.update(&buf[..len]);
        left -= len as u64;
    }
    check(&f, n)?;
    Ok(h.finalize())
}
pub(crate) fn equal(s: &Snapshot, a: usize, b: usize, c: &AtomicBool) -> io::Result<bool> {
    let (x, y) = (&s.nodes()[a], &s.nodes()[b]);
    if x.identity == y.identity || x.logical != y.logical {
        return Ok(false);
    }
    let (mut f, mut g) = (open(&s.path(a), x)?, open(&s.path(b), y)?);
    let (mut buf, mut other) = ([0; 65536], [0; 65536]);
    let mut left = x.logical;
    while left > 0 {
        if c.load(Ordering::Relaxed) {
            return Ok(false);
        }
        let n = left.min(65536) as usize;
        f.read_exact(&mut buf[..n])?;
        g.read_exact(&mut other[..n])?;
        if buf[..n] != other[..n] {
            return Ok(false);
        }
        left -= n as u64;
    }
    check(&f, x)?;
    check(&g, y)?;
    Ok(true)
}

#[derive(Default, Debug)]
pub struct Duplicates {
    /// Independent content copies: one path per distinct extent cluster.
    pub groups: Vec<Vec<usize>>,
    /// Content-equal paths that share physical extents with another path (reflink
    /// or snapshot copies); deleting them frees nothing.
    pub shared: Vec<Vec<usize>>,
    /// Files whose extent map could not be read; sharing is unknown.
    pub unknown: Vec<usize>,
    pub unreadable: usize,
}
/// Keep one prefix per parent rather than allocating a full path for each
/// member of a large group. Preserve PathBuf component ordering.
fn sort_paths(snapshot: &Snapshot, group: &mut [usize]) {
    if group.len() < 4096 {
        group.sort_by_cached_key(|&i| snapshot.path(i));
        return;
    }
    let nodes = snapshot.nodes();
    let mut prefixes = HashMap::new();
    for &index in group.iter() {
        if let Some(parent) = nodes[index].parent {
            prefixes
                .entry(parent)
                .or_insert_with(|| snapshot.path(parent));
        }
    }
    group.sort_unstable_by(|&a, &b| {
        let (left, right) = (&nodes[a], &nodes[b]);
        if left.parent == right.parent {
            return left.name.cmp(&right.name);
        }
        let prefix = |parent: Option<usize>| {
            parent
                .and_then(|index| prefixes.get(&index))
                .map_or(Path::new(""), PathBuf::as_path)
        };
        let (x, y) = (prefix(left.parent), prefix(right.parent));
        x.components()
            .chain([Component::Normal(&left.name)])
            .cmp(y.components().chain([Component::Normal(&right.name)]))
    });
}

/// Result of splitting one content-equal group by physical extent sharing.
#[derive(Debug, Default)]
struct Split {
    groups: Vec<Vec<usize>>,
    shared: Vec<Vec<usize>>,
    unknown: Vec<usize>,
}

/// Partition `group` (in path order) by overlapping physical extents on the same
/// device. Files whose extent map is missing keep their own cluster (the existing
/// grouping) and are reported as unknown.
fn split_by_extents(group: &[usize], maps: &[Option<Vec<Extent>>], devices: &[u64]) -> Split {
    let n = group.len();
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    let mut spans: Vec<(u64, u64, u64, usize)> = vec![];
    for (pos, map) in maps.iter().enumerate() {
        let Some(list) = map else { continue };
        for e in list {
            spans.push((
                devices[pos],
                e.physical,
                e.physical.saturating_add(e.length),
                pos,
            ));
        }
    }
    spans.sort_unstable();
    // Interval sweep per device: each new span overlapping the running component's
    // end is unioned with its representative.
    let mut current: Option<(u64, usize, u64)> = None;
    for (dev, start, end, pos) in spans {
        if let Some((d, rep, max_end)) = current
            && d == dev
            && start < max_end
        {
            let (a, b) = (find(&mut parent, pos), find(&mut parent, rep));
            if a != b {
                parent[a] = b;
            }
            if end > max_end {
                current = Some((dev, rep, end))
            }
        } else {
            current = Some((dev, pos, end))
        }
    }
    let mut clusters: Vec<Vec<usize>> = vec![vec![]; n];
    for pos in 0..n {
        let root = find(&mut parent, pos);
        clusters[root].push(pos)
    }
    let mut split = Split::default();
    let mut independent = vec![];
    for cluster in clusters.into_iter().filter(|c| !c.is_empty()) {
        let flagged = cluster.iter().any(|&pos| {
            maps[pos]
                .as_ref()
                .is_some_and(|l| l.iter().any(|e| e.shared))
        });
        if cluster.len() > 1 || flagged {
            split
                .shared
                .push(cluster.iter().map(|&pos| group[pos]).collect());
        } else {
            independent.push(group[cluster[0]]);
        }
    }
    for (pos, map) in maps.iter().enumerate() {
        if map.is_none() {
            split.unknown.push(group[pos]);
        }
    }
    if independent.len() > 1 {
        split.groups.push(independent);
    }
    split
}

fn classify_extents(
    s: &Snapshot,
    group: Vec<usize>,
    report: &mut Duplicates,
    c: &AtomicBool,
) -> Option<()> {
    if !s.uses_btrfs() {
        report.groups.push(group);
        return Some(());
    }
    let mut maps = Vec::with_capacity(group.len());
    let mut devices = Vec::with_capacity(group.len());
    for &i in &group {
        if c.load(Ordering::Relaxed) {
            return None;
        }
        let n = &s.nodes()[i];
        devices.push(n.identity.0);
        maps.push(open(&s.path(i), n).and_then(|f| extents::map(&f)).ok());
    }
    let split = split_by_extents(&group, &maps, &devices);
    report.groups.extend(split.groups);
    report.shared.extend(split.shared);
    report.unknown.extend(split.unknown);
    Some(())
}

/// Compare independent regular files in a snapshot; no partial groups on cancellation.
pub fn find(s: &Snapshot, c: &AtomicBool) -> Option<Duplicates> {
    let mut sizes = HashMap::<u64, Vec<usize>>::new();
    let mut seen = HashSet::new();
    for (i, n) in s.nodes().iter().enumerate() {
        if c.load(Ordering::Relaxed) {
            return None;
        }
        if !n.directory && (!n.linked() || seen.insert(n.identity)) {
            sizes.entry(n.logical).or_default().push(i)
        }
    }
    let mut report = Duplicates::default();
    let mut groups: Vec<_> = sizes.into_values().filter(|g| g.len() > 1).collect();
    for sample in [true, false] {
        let mut next = vec![];
        for group in groups {
            // These groups have already hashed every byte on the sampling pass.
            if !sample && s.nodes()[group[0]].logical <= SAMPLE_BYTES {
                next.push(group);
                continue;
            }
            let mut by_hash = HashMap::<_, Vec<usize>>::new();
            for i in group {
                if c.load(Ordering::Relaxed) {
                    return None;
                }
                match hash(s, i, sample, c) {
                    Ok(h) => by_hash.entry(h).or_default().push(i),
                    Err(_) => report.unreadable += 1,
                }
            }
            next.extend(by_hash.into_values().filter(|g| g.len() > 1));
        }
        groups = next;
    }
    for mut g in groups {
        sort_paths(s, &mut g);
        let first = g[0];
        let mut confirmed = vec![first];
        for &i in &g[1..] {
            if c.load(Ordering::Relaxed) {
                return None;
            }
            match equal(s, first, i, c) {
                Ok(true) => confirmed.push(i),
                Ok(false) => {}
                Err(_) => report.unreadable += 1,
            }
        }
        if confirmed.len() > 1 {
            classify_extents(s, confirmed, &mut report, c)?;
        }
    }
    report.groups.sort_by_cached_key(|g| s.path(g[0]));
    report.shared.sort_by_cached_key(|g| s.path(g[0]));
    report.unknown.sort_by_cached_key(|&i| s.path(i));
    (!c.load(Ordering::Relaxed)).then_some(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use diskcleaner_core::SnapshotId;

    #[test]
    fn shared_prefix_order_matches_full_raw_paths() {
        let make_node = |name: String, parent, directory| Node {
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
        };
        let mut nodes = vec![
            make_node("/base".into(), None, true),
            make_node("a".into(), Some(0), true),
        ];
        for i in 0..4200 {
            let (name, parent) = if i % 2 == 0 {
                (format!("a.{i:04}"), 0)
            } else {
                (format!("{i:04}"), 1)
            };
            nodes.push(make_node(name, Some(parent), false));
        }
        let snapshot = Snapshot::new(SnapshotId(1), nodes).unwrap();
        let mut indices: Vec<_> = (2..4202).rev().collect();
        let mut expected = indices.clone();
        expected.sort_by_cached_key(|&i| snapshot.path(i));
        sort_paths(&snapshot, &mut indices);
        assert_eq!(indices, expected);
    }

    fn extent(physical: u64, length: u64, shared: bool) -> Extent {
        Extent {
            physical,
            length,
            shared,
        }
    }

    #[test]
    fn btrfs_marked_snapshot_keeps_ordinary_copies_grouped() {
        use crate::Scanner;
        use diskcleaner_core::ScanRequest;
        let dir = std::env::temp_dir().join(format!("dc-dup-btrfs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a"), vec![1u8; 8192]).unwrap();
        std::fs::write(dir.join("b"), vec![1u8; 8192]).unwrap();
        let stop = AtomicBool::new(false);
        let out = Scanner::default().scan(
            ScanRequest {
                roots: vec![dir.clone()],
                ..Default::default()
            },
            &stop,
            |_| {},
        );
        let snap = out.snapshot.unwrap();
        let plain = find(&snap, &stop).unwrap();
        let mount = snap.nodes().iter().find(|n| n.name == "a").unwrap().mount;
        let btrfs = snap.with_filesystems([(mount, "btrfs".to_string())].into());
        let marked = find(&btrfs, &stop).unwrap();
        assert_eq!(marked.groups, plain.groups);
        assert_eq!(marked.groups.len(), 1);
        assert_eq!(marked.groups[0].len(), 2);
        assert!(marked.shared.is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn extent_clusters_split_reflink_copies_from_independent_copies() {
        // Two reflinked copies share extents; two independent files do not.
        let maps = vec![
            Some(vec![extent(4096, 8192, false)]),
            Some(vec![extent(4096, 8192, false)]),
            Some(vec![extent(20480, 8192, false)]),
            Some(vec![extent(28672, 8192, false)]),
        ];
        let split = split_by_extents(&[10, 11, 12, 13], &maps, &[1; 4]);
        assert_eq!(split.groups, vec![vec![12, 13]]);
        assert_eq!(split.shared, vec![vec![10, 11]]);
        assert!(split.unknown.is_empty());
        // Pure reflink copies are not offered as a reclaimable duplicate group.
        let maps = vec![
            Some(vec![extent(4096, 8192, false)]),
            Some(vec![extent(4096, 8192, false)]),
        ];
        let split = split_by_extents(&[10, 11], &maps, &[1, 1]);
        assert!(split.groups.is_empty());
        assert_eq!(split.shared, vec![vec![10, 11]]);
        // Files on different devices cannot share extents by physical address.
        let split = split_by_extents(&[10, 11], &maps, &[1, 2]);
        assert_eq!(split.groups, vec![vec![10, 11]]);
        assert!(split.shared.is_empty());
        // A shared flag marks a file shared with something outside the candidate set.
        let maps = vec![
            Some(vec![extent(4096, 8192, true)]),
            Some(vec![extent(20480, 8192, false)]),
        ];
        let split = split_by_extents(&[10, 11], &maps, &[1, 1]);
        assert!(split.groups.is_empty());
        assert_eq!(split.shared, vec![vec![10]]);
        // Unreadable extent maps keep the existing grouping and report unknown files.
        let maps = vec![None, None];
        let split = split_by_extents(&[10, 11], &maps, &[1, 1]);
        assert_eq!(split.groups, vec![vec![10, 11]]);
        assert!(split.shared.is_empty());
        assert_eq!(split.unknown, vec![10, 11]);
    }
}
