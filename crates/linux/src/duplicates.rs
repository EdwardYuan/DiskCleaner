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
    pub groups: Vec<Vec<usize>>,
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

/// Compare independent regular files in a snapshot; no partial groups on cancellation.
pub fn find(s: &Snapshot, c: &AtomicBool) -> Option<Duplicates> {
    let mut sizes = HashMap::<u64, Vec<usize>>::new();
    let mut seen = HashSet::new();
    for (i, n) in s.nodes().iter().enumerate() {
        if c.load(Ordering::Relaxed) {
            return None;
        }
        if !n.directory && (!n.linked || seen.insert(n.identity)) {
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
            report.groups.push(confirmed)
        }
    }
    report.groups.sort_by_cached_key(|g| s.path(g[0]));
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
            linked: false,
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
}
