//! Never infer a recycle-bin entry from its display name.
use diskcleaner_core::i18n::t;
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
        let parent =
            std::fs::symlink_metadata(path.parent().ok_or(t("无父目录", "No parent directory"))?)
                .map_err(|e| e.to_string())?;
        if !parent.is_dir() {
            return Err(t("父目录已经变化", "Parent directory changed").into());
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
            return Err(t(
                "原路径已存在，已取消恢复，不覆盖",
                "The original path already exists; restore cancelled without overwriting",
            )
            .into());
        }
        let parent = self
            .original
            .parent()
            .ok_or(t("无父目录", "No parent directory"))?;
        if parent.canonicalize().ok().as_deref() != Some(parent)
            || std::fs::symlink_metadata(parent)
                .ok()
                .map(|m| (m.dev(), m.ino()))
                != self.parent_id
        {
            return Err(t(
                "原目录不存在或已重定向",
                "The original directory does not exist or was redirected",
            )
            .into());
        }
        if !entries()?
            .iter()
            .any(|r| r.original == self.original && r.uri == self.uri && r.deleted == self.deleted)
        {
            return Err(t(
                "无法确认回收站条目，请手动检查",
                "Cannot confirm the trash entry; please check manually",
            )
            .into());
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

        // Exercise the same candidate -> frozen plan -> GIO route as the special dialog.
        use diskcleaner_linux::special::{self, Prepared, Rule};
        use std::os::unix::fs::DirBuilderExt;
        let pip = home.join("cache/pip/http-v2");
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&pip)
            .unwrap();
        let target = pip.join("c".repeat(56));
        std::fs::write(&target, "cached").unwrap();
        std::fs::write(pip.join("source.rs"), "keep").unwrap();
        let candidate = special::user_files(None, &[], &cancel)
            .candidates
            .into_iter()
            .find(|i| i.rule() == Rule::Pip)
            .unwrap();
        let Prepared::Files(plan) = special::execute(candidate, &[], &cancel).unwrap() else {
            panic!("expected cache plan")
        };
        let mut batch = Batch::start();
        let reports = plan.execute(&cancel, |p| batch.recycle(p));
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].state, State::Recycled);
        assert!(!target.exists());
        assert_eq!(std::fs::read(pip.join("source.rs")).unwrap(), b"keep");
        batch.finish().pop().unwrap().restore().unwrap();
        assert_eq!(std::fs::read(target).unwrap(), b"cached");
    }
}
