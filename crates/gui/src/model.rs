use diskcleaner_core::{Analysis, Snapshot, category_matches, i18n::t, trf};
use std::{
    ffi::OsString,
    path::Path,
    sync::{Arc, atomic::AtomicBool},
};

/// Duplicate group number and whether the path is a shared-extent copy.
pub type DuplicateMap = std::collections::HashMap<(u64, u64), (usize, bool)>;

#[derive(Default, Clone)]
pub struct Query {
    pub scope: usize,
    pub expression: String,
    pub filter: Option<diskcleaner_core::Filter>,
    pub duplicates: Option<Arc<DuplicateMap>>,
    pub empty_only: bool,
    pub kind: Option<String>,
    pub ext: Option<OsString>,
    pub logical: bool,
}
pub struct View {
    pub snap: Arc<Snapshot>,
    pub data: Analysis,
    pub q: Query,
    pub children: Vec<Vec<usize>>,
}
impl View {
    pub fn build(snap: Arc<Snapshot>, q: Query, cancel: &AtomicBool) -> Option<Self> {
        let data = snap.analyze(
            Some(q.scope),
            |n| {
                if q.empty_only
                    || q.filter.as_ref().is_some_and(|f| !f.matches(n))
                    || q.duplicates
                        .as_ref()
                        .is_some_and(|d| !d.contains_key(&n.identity))
                {
                    return false;
                }
                if q.kind.is_none() && q.ext.is_none() {
                    return true;
                }
                let ext = Path::new(&n.name)
                    .extension()
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                q.kind.as_ref().is_none_or(|k| category_matches(k, &ext))
                    && q.ext.as_ref().is_none_or(|e| *e == ext)
            },
            0,
            cancel,
        )?;
        let mut children = vec![vec![]; snap.nodes().len()];
        let filtered = q.filtered();
        let mut empty = vec![true; snap.nodes().len()];
        if q.empty_only {
            for n in snap.nodes() {
                if let Some(p) = n.parent {
                    empty[p] = false
                }
            }
        }
        let mut visible = vec![false; snap.nodes().len()];
        for (i, n) in snap.nodes().iter().enumerate().rev() {
            if let Some(p) = n.parent
                && (data.usage[i].files > 0
                    || (!filtered && n.directory)
                    || (q.empty_only
                        && n.directory
                        && (visible[i] || (empty[i] && !n.incomplete && !n.omitted))))
            {
                visible[p] = true;
                children[p].push(i)
            }
        }
        for group in &mut children {
            if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                return None;
            }
            group.sort_unstable_by_key(|&i| {
                (
                    std::cmp::Reverse(if q.logical {
                        data.usage[i].logical
                    } else {
                        data.usage[i].allocated
                    }),
                    &snap.nodes()[i].name,
                )
            });
        }
        Some(Self {
            snap,
            data,
            q,
            children,
        })
    }
    pub fn size(&self, i: usize) -> u128 {
        let u = self.data.usage[i];
        if self.q.logical {
            u.logical
        } else {
            u.allocated
        }
    }
    pub fn name(&self, i: usize) -> String {
        self.snap.nodes()[i]
            .name
            .to_string_lossy()
            .replace(['\n', '\r', '\t'], " ")
    }
    pub fn info(&self, i: usize) -> String {
        let total = self.size(self.q.scope);
        let percent = if total == 0 {
            "—".into()
        } else {
            format!("{:.2}%", self.size(i) as f64 * 100. / total as f64)
        };
        trf!(
            "{}\n{} · {}{}",
            "{}\n{} · {}{}",
            self.name(i),
            bytes(self.size(i)),
            percent,
            if self.data.usage[i].incomplete {
                t(" · 不完整", " · incomplete")
            } else {
                ""
            }
        )
    }
}
pub fn bytes(n: u128) -> String {
    let mut v = n as f64;
    for unit in ["B", "KiB", "MiB", "GiB", "TiB", "PiB"] {
        if v < 1024. || unit == "PiB" {
            return if unit == "B" {
                format!("{n} B")
            } else {
                format!("{v:.1} {unit}")
            };
        }
        v /= 1024.;
    }
    unreachable!()
}

impl Query {
    pub fn filtered(&self) -> bool {
        self.kind.is_some()
            || self.ext.is_some()
            || self.filter.is_some()
            || self.duplicates.is_some()
            || self.empty_only
    }
}
impl View {
    pub fn selection(&self, root: usize) -> Vec<usize> {
        if !self.q.filtered() {
            return vec![root];
        }
        let mut work = vec![root];
        let mut result = vec![];
        while let Some(i) = work.pop() {
            if !self.snap.nodes()[i].directory {
                if self.data.usage[i].files > 0 {
                    result.push(i)
                }
            } else if self.q.empty_only && self.children[i].is_empty() && i != self.q.scope {
                result.push(i)
            } else {
                work.extend(&self.children[i])
            }
        }
        result
    }
}
