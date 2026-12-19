//! Downloaded Go modules under GOMODCACHE. Discovery is read-only; removal is
//! irreversible and always re-verifies the recorded target and fingerprint.
use super::*;
use diskcleaner_core::i18n::t;
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Component, Path, PathBuf},
};

/// GOMODCACHE, else GOPATH/pkg/mod, else ~/go/pkg/mod, canonicalized.
fn root() -> Option<PathBuf> {
    let absolute = |p: PathBuf| p.is_absolute().then_some(p);
    let dir = std::env::var_os("GOMODCACHE")
        .map(PathBuf::from)
        .and_then(&absolute)
        .or_else(|| {
            std::env::var_os("GOPATH")
                .and_then(|paths| std::env::split_paths(&paths).find_map(absolute))
                .map(|p| p.join("pkg/mod"))
        })
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .and_then(&absolute)
                .map(|h| h.join("go/pkg/mod"))
        })?;
    let root = dir.canonicalize().ok()?;
    root.is_dir().then_some(root)
}

/// Module cache names escape uppercase as `!x`; restore it for display only.
fn unescape(name: &str) -> String {
    let mut out = String::new();
    let mut chars = name.chars();
    while let Some(c) = chars.next() {
        if c == '!' {
            match chars.next() {
                Some(next) => out.extend(next.to_uppercase()),
                None => out.push(c),
            }
        } else {
            out.push(c)
        }
    }
    out
}

fn safe_component(name: &str) -> bool {
    !name.is_empty()
        && name.len() < 256
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~+!".contains(&b))
}

fn safe_module(rel: &Path) -> bool {
    let mut count = 0;
    for component in rel.components() {
        count += 1;
        let Component::Normal(part) = component else {
            return false;
        };
        if !part.to_str().is_some_and(safe_component) {
            return false;
        }
    }
    count > 0
}

fn safe_version(version: &str) -> bool {
    let bytes = version.as_bytes();
    safe_component(version) && bytes.len() > 1 && bytes[0] == b'v' && bytes[1].is_ascii_digit()
}

#[derive(Default)]
struct Found {
    /// Escaped module path relative to the cache root, as stored on disk.
    module: String,
    version: String,
    dir: Option<PathBuf>,
    files: Vec<PathBuf>,
}

fn record_dir(
    root: &Path,
    rel: &Path,
    name: &str,
    found: &mut BTreeMap<(String, String), Found>,
) -> bool {
    let Some((base, version)) = name.rsplit_once('@') else {
        return false;
    };
    if !safe_component(base) || !safe_version(version) || !safe_module(rel) {
        return false;
    }
    let module = rel.join(base);
    let Some(module) = module.to_str() else {
        return false;
    };
    let dir = root.join(rel).join(name);
    let m = fs::symlink_metadata(&dir).ok();
    if !m.is_some_and(|m| m.is_dir() && !m.is_symlink()) {
        return false;
    }
    found
        .entry((module.to_owned(), version.to_owned()))
        .or_insert_with(|| Found {
            module: module.to_owned(),
            version: version.to_owned(),
            dir: None,
            files: vec![],
        })
        .dir = Some(dir);
    true
}

fn walk_modules(
    root: &Path,
    dir: &Path,
    rel: &Path,
    found: &mut BTreeMap<(String, String), Found>,
    stop: &AtomicBool,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() || file_type.is_symlink() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if rel.as_os_str().is_empty() && name == "cache" {
            continue;
        }
        if record_dir(root, rel, &name, found) {
            continue;
        }
        if name.contains('@') {
            // Never descend into a name that looks like a module but failed validation.
            continue;
        }
        walk_modules(root, &entry.path(), &rel.join(&name), found, stop);
    }
}

fn walk_download(
    dir: &Path,
    rel: &Path,
    found: &mut BTreeMap<(String, String), Found>,
    stop: &AtomicBool,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() || file_type.is_symlink() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if name != "@v" {
            if !name.contains('@') {
                walk_download(&entry.path(), &rel.join(&name), found, stop)
            }
            continue;
        }
        if !safe_module(rel) {
            continue;
        }
        let Some(module) = rel.to_str() else {
            continue;
        };
        let Ok(files) = fs::read_dir(entry.path()) else {
            continue;
        };
        for file in files.flatten() {
            let Ok(file_type) = file.file_type() else {
                continue;
            };
            if !file_type.is_file() || file_type.is_symlink() {
                continue;
            }
            let Some(file_name) = file.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let Some(version) = file_name.strip_suffix(".zip") else {
                continue;
            };
            if !safe_version(version) {
                continue;
            }
            found
                .entry((module.to_owned(), version.to_owned()))
                .or_insert_with(|| Found {
                    module: module.to_owned(),
                    version: version.to_owned(),
                    dir: None,
                    files: vec![],
                });
        }
    }
}

/// Companion files next to the zip: `<version>.info`, `.mod`, `.ziphash`, `.lock`.
fn collect_files(root: &Path, found: &mut Found) {
    let dir = root.join("cache/download").join(&found.module).join("@v");
    let prefix = format!("{}.", found.version);
    let Ok(entries) = fs::read_dir(&dir) else {
        return;
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let name = name.to_str()?;
            if !name.starts_with(&prefix) {
                return None;
            }
            let file_type = entry.file_type().ok()?;
            (file_type.is_file() && !file_type.is_symlink()).then(|| entry.path())
        })
        .collect();
    files.sort();
    found.files = files;
}

fn allocated(path: &Path, total: &mut u128, stop: &AtomicBool) {
    let Ok(m) = fs::symlink_metadata(path) else {
        return;
    };
    if m.is_symlink() {
        return;
    }
    if m.is_dir() {
        if let Ok(entries) = fs::read_dir(path) {
            for entry in entries.flatten() {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                allocated(&entry.path(), total, stop);
            }
        }
        *total += u128::from(m.blocks()) * 512;
    } else if m.is_file() {
        *total += u128::from(m.blocks()) * 512;
    }
}

fn fingerprint(paths: &[PathBuf]) -> Result<String, String> {
    let mut hasher = blake3::Hasher::new();
    for path in paths {
        let m = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
        hasher.update(
            format!(
                "{path:?}:{}:{}:{}:{}:{}:{}:{}\n",
                m.dev(),
                m.ino(),
                m.size(),
                m.ctime(),
                m.ctime_nsec(),
                m.mode(),
                m.uid()
            )
            .as_bytes(),
        );
    }
    Ok(hasher.finalize().to_hex().to_string())
}

fn protected_overlap(paths: &[PathBuf], protected: &[PathBuf]) -> bool {
    protected
        .iter()
        .any(|p| paths.iter().any(|x| x.starts_with(p) || p.starts_with(x)))
}

pub(super) fn discover_at(
    root: &Path,
    protected: &[PathBuf],
    stop: &AtomicBool,
    out: &mut Inventory,
) {
    let mut found = BTreeMap::new();
    walk_modules(root, root, Path::new(""), &mut found, stop);
    walk_download(
        &root.join("cache/download"),
        Path::new(""),
        &mut found,
        stop,
    );
    for (_, mut item) in found {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        collect_files(root, &mut item);
        let mut paths = Vec::with_capacity(item.files.len() + 1);
        if let Some(dir) = item.dir {
            paths.push(dir);
        }
        paths.extend(item.files);
        if paths.is_empty() || protected_overlap(&paths, protected) {
            continue;
        }
        let Ok(version) = fingerprint(&paths) else {
            continue;
        };
        let mut bytes = 0u128;
        for path in &paths {
            allocated(path, &mut bytes, stop);
        }
        out.candidates.push(Candidate {
            paths: paths.into(),
            rule: GoMod,
            target: unescape(&format!("{}@{}", item.module, item.version)),
            bytes: Some(bytes),
            version,
            action: Action::GoMod {
                root: root.to_path_buf(),
            },
        });
    }
}

pub(super) fn discover(protected: &[PathBuf], stop: &AtomicBool, out: &mut Inventory) {
    let Some(root) = root() else {
        return;
    };
    if let Err(e) = fs::read_dir(&root) {
        out.notes.push(format!("{}: {e}", GoMod.info().0));
        return;
    }
    discover_at(&root, protected, stop, out);
}

fn make_writable(path: &Path) -> Result<(), String> {
    let m = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if m.is_symlink() || !m.is_dir() {
        return Ok(());
    }
    let mode = m.permissions().mode();
    if mode & 0o700 != 0o700 {
        fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o700))
            .map_err(|e| e.to_string())?;
    }
    for entry in fs::read_dir(path).map_err(|e| e.to_string())?.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() && !file_type.is_symlink() {
            make_writable(&entry.path())?;
        }
    }
    Ok(())
}

/// Remove now-empty parent directories, never the cache root itself.
fn prune(mut dir: &Path, root: &Path) {
    while dir != root && dir.starts_with(root) {
        if fs::remove_dir(dir).is_err() {
            break;
        }
        let Some(parent) = dir.parent() else {
            break;
        };
        dir = parent;
    }
}

fn remove(item: &Candidate, protected: &[PathBuf], stop: &AtomicBool) -> Result<(), String> {
    if stop.load(Ordering::Acquire) {
        return Err(t("已取消", "Cancelled").into());
    }
    let Action::GoMod { root } = &item.action else {
        return Err(t("无效 Go 模块规则", "Invalid Go module rule").into());
    };
    if !root.is_absolute()
        || root.canonicalize().ok().as_deref() != Some(root.as_path())
        || !root.is_dir()
    {
        return Err(t("模块缓存路径不可信", "Module cache path is untrusted").into());
    }
    if item.paths.is_empty() || item.paths.iter().any(|p| !p.starts_with(root) || p == root) {
        return Err(t("模块缓存条目无效", "Invalid module cache entry").into());
    }
    if protected_overlap(&item.paths, protected) {
        return Err(t(
            "包含本次会话已保护的路径，请先解除保护",
            "Contains a path protected in this session; unprotect it first",
        )
        .into());
    }
    let uid = rustix::process::geteuid().as_raw();
    let mut dir = None;
    let mut files = Vec::new();
    for path in item.paths.iter() {
        let m = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
        if m.uid() != uid
            || m.is_symlink()
            || path.canonicalize().ok().as_deref() != Some(path.as_path())
        {
            return Err(t(
                "对象已变化、非本人所有或路径不可信",
                "The target changed, is not owned by you, or its path is untrusted",
            )
            .into());
        }
        if m.is_dir() {
            if dir.is_some() {
                return Err(t("模块目录异常", "Unexpected module directory").into());
            }
            dir = Some(path.clone());
        } else if m.is_file() {
            files.push(path.clone());
        } else {
            return Err(t("模块缓存内容异常", "Unexpected module cache entry").into());
        }
    }
    if fingerprint(&item.paths).map_err(|e| e.to_string())? != item.version {
        return Err(t(
            "模块缓存已变化，请重新检查",
            "The module cache changed; please check again",
        )
        .into());
    }
    if stop.load(Ordering::Acquire) {
        return Err(t("已取消", "Cancelled").into());
    }
    if let Some(dir) = dir {
        make_writable(&dir)?;
        fs::remove_dir_all(&dir).map_err(|e| e.to_string())?;
        prune(&dir, root);
    }
    for file in files {
        fs::remove_file(&file).map_err(|e| e.to_string())?;
        if let Some(parent) = file.parent() {
            prune(parent, root);
        }
    }
    Ok(())
}

pub(super) fn execute(
    items: Vec<Candidate>,
    protected: &[PathBuf],
    stop: &AtomicBool,
) -> Vec<(String, Result<(), String>)> {
    items
        .into_iter()
        .map(|item| {
            let name = item.target().to_owned();
            let result = remove(&item, protected, stop);
            (name, result)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{DirBuilderExt, symlink};

    fn fixture() -> PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let base = std::env::temp_dir().join(format!("dc-gomod-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o755)
            .create(base.join("cache/download/github.com/foo/bar/@v"))
            .unwrap();
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o755)
            .create(base.join("github.com/foo/bar@v1.2.3/sub"))
            .unwrap();
        fs::write(base.join("github.com/foo/bar@v1.2.3/sub/a.go"), "package a").unwrap();
        for name in ["v1.2.3.zip", "v1.2.3.mod", "v1.2.3.info", "v1.2.3.ziphash"] {
            fs::write(
                base.join("cache/download/github.com/foo/bar/@v").join(name),
                "data",
            )
            .unwrap();
        }
        fs::write(
            base.join("cache/download/github.com/foo/bar/@v/list"),
            "v1.2.3",
        )
        .unwrap();
        // Uppercase escaped module directory and zip-only module.
        fs::create_dir_all(base.join("example.com/!upper@v0.1.0")).unwrap();
        fs::write(base.join("example.com/!upper@v0.1.0/x.go"), "package x").unwrap();
        fs::create_dir_all(base.join("cache/download/example.com/zip/@v")).unwrap();
        fs::write(
            base.join("cache/download/example.com/zip/@v/v2.0.0.zip"),
            "zipdata",
        )
        .unwrap();
        // Decoys: not valid module names, never listed or removed.
        fs::create_dir_all(base.join("keep@nope/nested")).unwrap();
        fs::write(base.join("keep@nope/nested/keep"), "keep").unwrap();
        fs::create_dir_all(base.join("github.com/evil/notamodule")).unwrap();
        fs::write(base.join("github.com/evil/notamodule/keep"), "keep").unwrap();
        // Read-only extracted module directory like the real Go cache.
        fs::set_permissions(
            base.join("github.com/foo/bar@v1.2.3"),
            fs::Permissions::from_mode(0o555),
        )
        .unwrap();
        base
    }

    fn cleanup(base: PathBuf) {
        let ro = base.join("github.com/foo/bar@v1.2.3");
        if ro.exists() {
            fs::set_permissions(&ro, fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn discovers_and_removes_only_verified_modules() {
        let base = fixture();
        let stop = AtomicBool::new(false);
        let mut out = Inventory::default();
        discover_at(&base, &[], &stop, &mut out);
        out.normalize();
        let targets: Vec<_> = out.candidates.iter().map(|c| c.target()).collect();
        assert_eq!(
            targets,
            [
                "example.com/Upper@v0.1.0",
                "example.com/zip@v2.0.0",
                "github.com/foo/bar@v1.2.3"
            ]
        );
        let bar = out
            .candidates
            .iter()
            .find(|c| c.target() == "github.com/foo/bar@v1.2.3")
            .unwrap()
            .clone();
        assert!(bar.size().is_some_and(|size| size >= 4096));
        assert!(bar.paths().iter().any(|p| p.ends_with("v1.2.3.zip")));
        assert!(!bar.paths().iter().any(|p| p.ends_with("list")));
        // Protected overlap skips the candidate.
        let mut protected_out = Inventory::default();
        discover_at(
            &base,
            &[base.join("github.com/foo/bar@v1.2.3")],
            &stop,
            &mut protected_out,
        );
        assert!(
            !protected_out
                .candidates
                .iter()
                .any(|c| c.target() == "github.com/foo/bar@v1.2.3")
        );
        // A symlinked module directory is ignored.
        let link_root = base.join("links");
        fs::create_dir_all(&link_root).unwrap();
        symlink(base.join("keep@nope"), link_root.join("linked@v1.0.0")).unwrap();
        let mut linked = Inventory::default();
        discover_at(&link_root, &[], &stop, &mut linked);
        assert!(linked.candidates.is_empty());

        let item = bar.clone();
        let report = execute(vec![bar], &[], &stop);
        assert_eq!(report.len(), 1);
        report[0].1.as_ref().unwrap();
        assert!(!base.join("github.com/foo/bar@v1.2.3").exists());
        assert!(
            !base
                .join("cache/download/github.com/foo/bar/@v/v1.2.3.zip")
                .exists()
        );
        assert!(
            base.join("cache/download/github.com/foo/bar/@v/list")
                .exists()
        );
        assert!(base.join("keep@nope/nested/keep").exists());
        assert!(base.join("github.com/evil/notamodule/keep").exists());
        // Replaying the removed item fails instead of touching a replacement.
        assert!(execute(vec![item], &[], &stop)[0].1.is_err());
        cleanup(base);
    }

    #[test]
    fn changed_module_validation_refuses_and_stop_cancels() {
        let base = fixture();
        let stop = AtomicBool::new(false);
        let mut out = Inventory::default();
        discover_at(&base, &[], &stop, &mut out);
        let zip_only = out
            .candidates
            .iter()
            .find(|c| c.target() == "example.com/zip@v2.0.0")
            .unwrap()
            .clone();
        fs::write(
            base.join("cache/download/example.com/zip/@v/v2.0.0.zip"),
            "changed",
        )
        .unwrap();
        assert!(execute(vec![zip_only], &[], &stop)[0].1.is_err());
        assert!(
            base.join("cache/download/example.com/zip/@v/v2.0.0.zip")
                .exists()
        );
        // Cancellation never deletes.
        let mut fresh = Inventory::default();
        discover_at(&base, &[], &stop, &mut fresh);
        let target = fresh.candidates[0].clone();
        let cancelled = AtomicBool::new(true);
        assert!(execute(vec![target.clone()], &[], &cancelled)[0].1.is_err());
        assert!(target.paths().iter().all(|p| p.exists()));
        cleanup(base);
    }

    #[test]
    fn validation_rejects_untrusted_names() {
        assert!(safe_version("v1.2.3"));
        assert!(safe_version("v0.0.0-20231101134539-556fd59b42f6"));
        assert!(safe_version("v2.0.0+incompatible"));
        assert!(!safe_version("1.2.3"));
        assert!(!safe_version("v"));
        assert!(!safe_version("v1/2"));
        assert!(safe_module(Path::new("github.com/!upper/x")));
        assert!(!safe_module(Path::new("../escape")));
        assert!(!safe_module(Path::new("")));
    }
}
