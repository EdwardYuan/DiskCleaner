//! Never infer a recycle-bin entry from its display name.
use gtk4::{gio, prelude::*};
use std::os::unix::fs::MetadataExt;
use std::{
    collections::HashSet,
    ffi::OsStr,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};
#[derive(Clone, Debug)]
pub struct Receipt {
    pub original: PathBuf,
    uri: String,
    deleted: String,
    parent_id: Option<(u64, u64)>,
}

fn entries() -> Result<Vec<Receipt>, String> {
    let dir = gio::File::for_uri("trash:///");
    let iter = dir
        .enumerate_children(
            "standard::name,trash::orig-path,trash::deletion-date",
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            gio::Cancellable::NONE,
        )
        .map_err(|e| e.to_string())?;
    let mut list = vec![];
    while let Some(info) = iter
        .next_file(gio::Cancellable::NONE)
        .map_err(|e| e.to_string())?
    {
        if let (Some(path), Some(date)) = (
            info.attribute_byte_string("trash::orig-path"),
            info.attribute_string("trash::deletion-date"),
        ) {
            let original = PathBuf::from(OsStr::from_bytes(path.as_bytes()));
            list.push(Receipt {
                original,
                uri: dir.child(info.name()).uri().into(),
                deleted: date.into(),
                parent_id: None,
            })
        }
    }
    Ok(list)
}

/// Collect before/after identifiers once per batch, never enumerate between
/// validating an item and asking GIO to trash it.
pub struct Batch {
    before: Option<HashSet<String>>,
    moved: std::collections::HashMap<PathBuf, (u64, u64)>,
}
impl Batch {
    pub fn start() -> Self {
        Self {
            before: entries()
                .ok()
                .map(|items| items.into_iter().map(|r| r.uri).collect()),
            moved: Default::default(),
        }
    }
    pub fn recycle(&mut self, path: &Path) -> Result<(), String> {
        let parent = std::fs::symlink_metadata(path.parent().ok_or("无父目录")?)
            .map_err(|e| e.to_string())?;
        if !parent.is_dir() {
            return Err("父目录已经变化".into());
        }
        gio::File::for_path(path)
            .trash(gio::Cancellable::NONE)
            .map_err(|e| e.to_string())?;
        self.moved.insert(path.into(), (parent.dev(), parent.ino()));
        Ok(())
    }
    pub fn finish(self) -> Vec<Receipt> {
        let Some(before) = self.before else {
            return vec![];
        };
        let mut unique = std::collections::HashMap::new();
        for mut r in entries().unwrap_or_default() {
            if let Some(&id) = self.moved.get(&r.original)
                && !before.contains(&r.uri)
            {
                r.parent_id = Some(id);
                unique
                    .entry(r.original.clone())
                    .and_modify(|x| *x = None)
                    .or_insert(Some(r));
            }
        }
        unique.into_values().flatten().collect()
    }
}
impl Receipt {
    pub fn restore(&self) -> Result<(), String> {
        if self.original.try_exists().map_err(|e| e.to_string())? || self.original.is_symlink() {
            return Err("原路径已存在，已取消恢复，不覆盖".into());
        }
        let parent = self.original.parent().ok_or("无父目录")?;
        if parent.canonicalize().ok().as_deref() != Some(parent)
            || std::fs::symlink_metadata(parent)
                .ok()
                .map(|m| (m.dev(), m.ino()))
                != self.parent_id
        {
            return Err("原目录不存在或已重定向".into());
        }
        if !entries()?
            .iter()
            .any(|r| r.original == self.original && r.uri == self.uri && r.deleted == self.deleted)
        {
            return Err("无法确认回收站条目，请手动检查".into());
        }
        gio::File::for_uri(&self.uri)
            .move_(
                &gio::File::for_path(&self.original),
                gio::FileCopyFlags::NOFOLLOW_SYMLINKS | gio::FileCopyFlags::NO_FALLBACK_FOR_MOVE,
                gio::Cancellable::NONE,
                None,
            )
            .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires a disposable HOME and private session bus"]
    fn gio_roundtrip() {
        let home = PathBuf::from(std::env::var_os("DISKCLEANER_TEST_HOME").unwrap());
        assert_eq!(std::env::var_os("HOME").unwrap(), home);
        assert_eq!(
            std::env::var_os("XDG_DATA_HOME").unwrap(),
            home.join("data")
        );
        let p = home.join("样本 #1.txt");
        std::fs::write(&p, b"original").unwrap();
        let mut batch = Batch::start();
        use diskcleaner_linux::{
            Scanner,
            cleanup::{CleanupPlan, State},
        };
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let snapshot = Scanner::default()
            .scan(
                diskcleaner_core::ScanRequest {
                    roots: vec![home.clone()],
                    ..Default::default()
                },
                &cancel,
                |_| {},
            )
            .snapshot
            .unwrap();
        let i = snapshot
            .nodes()
            .iter()
            .position(|n| n.name == "样本 #1.txt")
            .unwrap();
        let plan =
            CleanupPlan::freeze(snapshot.into(), &[i].into(), &Default::default(), vec![]).unwrap();
        let reports = plan.execute(&cancel, |path| batch.recycle(path));
        assert_eq!(reports[0].state, State::Recycled);
        let r = batch.finish().pop().expect("no unique trash entry");
        assert!(!p.exists());
        std::fs::write(&p, b"other").unwrap();
        assert!(r.restore().is_err());
        assert_eq!(std::fs::read(&p).unwrap(), b"other");
        std::fs::rename(&p, home.join("conflict")).unwrap();
        r.restore().unwrap();
        assert_eq!(std::fs::read(p).unwrap(), b"original");
    }
}
