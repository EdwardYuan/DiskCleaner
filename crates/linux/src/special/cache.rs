use super::*;
use crate::{Scanner, duplicates::Duplicates};
use diskcleaner_core::{ScanRequest, Snapshot, Status, i18n::t, trf};
use std::{collections::BTreeSet, fs, sync::Arc};

fn idle(browser: &str) -> Result<(), String> {
    let processes = fs::read_dir("/proc").map_err(|e| e.to_string())?;
    for proc in processes.flatten() {
        if proc
            .file_name()
            .as_encoded_bytes()
            .iter()
            .all(u8::is_ascii_digit)
            && let Ok(name) = fs::read_to_string(proc.path().join("comm"))
            && name.trim().to_ascii_lowercase().starts_with(browser)
        {
            return Err(trf!(
                "{} 正在运行，已跳过",
                "{} is running; skipped",
                browser
            ));
        }
    }
    Ok(())
}
fn dirs(base: &Path) -> Vec<PathBuf> {
    fs::read_dir(base)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|d| d.file_type().is_ok_and(|t| t.is_dir()))
        .map(|d| d.path())
        .collect()
}
struct Selection {
    item: Candidate,
    snap: Arc<Snapshot>,
    ids: BTreeSet<usize>,
}
fn select(
    rule: Rule,
    base: &Path,
    browser: Option<&str>,
    time: i64,
    protected: &[PathBuf],
    stop: &AtomicBool,
) -> Result<Option<Selection>, String> {
    if let Some(b) = browser {
        idle(b)?
    }
    if !base.is_absolute() || base.canonicalize().as_deref().ok() != Some(base) {
        return Err(t("缓存目录路径不可信", "Cache directory path is untrusted").into());
    }
    let scan = Scanner::default().scan(
        ScanRequest {
            roots: vec![base.into()],
            ..Default::default()
        },
        stop,
        |_| {},
    );
    if scan.status != Status::Complete {
        return Err(t(
            "扫描不完整，无法安全处理",
            "Scan is incomplete; cannot proceed safely",
        )
        .into());
    }
    let snap = Arc::new(scan.snapshot.ok_or(t("无快照", "No snapshot"))?);
    let mut ids = BTreeSet::new();
    let mut total = 0u128;
    let mut stamps = vec![];
    for (i, n) in snap.nodes().iter().enumerate() {
        if n.directory || n.linked() {
            continue;
        }
        let p = snap.path(i);
        if protected.iter().any(|x| p.starts_with(x)) {
            continue;
        }
        if rule == Thumbnail {
            let stem = p.file_stem().unwrap_or_default().as_encoded_bytes();
            if n.modified > time - 30 * 86400
                || p.extension().is_none_or(|e| e != "png")
                || stem.len() != 32
                || !stem.iter().all(u8::is_ascii_hexdigit)
                || p.parent().and_then(Path::parent) != Some(base)
                || !matches!(
                    p.parent()
                        .and_then(Path::file_name)
                        .and_then(|x| x.to_str()),
                    Some("normal" | "large" | "x-large" | "xx-large" | "fail")
                )
            {
                continue;
            }
        }
        // Directory location alone is not proof that a file is disposable.
        let Some(name) = n.name.to_str() else {
            continue;
        };
        let hex = |text: &str, len: usize| {
            text.len() == len && text.bytes().all(|b| b.is_ascii_hexdigit())
        };
        let recognized = match rule {
            Thumbnail => true,
            Pip => hex(name.strip_suffix(".body").unwrap_or(name), 56),
            Npm => hex(name, 124) || hex(name, 60) || hex(name, 36),
            Firefox => p.parent() == Some(base) && hex(name, 40),
            Chromium => {
                p.parent() == Some(base)
                    && (name.strip_prefix("f_").is_some_and(|id| hex(id, 6))
                        || name.split_once('_').is_some_and(|(id, suffix)| {
                            hex(id, 16) && matches!(suffix, "0" | "1" | "s")
                        }))
            }
            _ => false,
        };
        if !recognized {
            continue;
        }
        ids.insert(i);
        total += u128::from(n.allocated);
        stamps.push((p, n.identity, n.changed, n.logical, n.mount));
    }
    if ids.is_empty() {
        return Ok(None);
    }
    stamps.sort_unstable();
    let mut h = blake3::Hasher::new();
    for stamp in &stamps {
        h.update(format!("{stamp:?}\n").as_bytes());
    }
    let item = Candidate {
        paths: stamps.into_iter().map(|s| s.0).collect(),
        rule,
        target: trf!("{:?} · {} 个文件", "{:?} · {} files", base, ids.len()),
        bytes: Some(total),
        version: h.finalize().to_hex().to_string(),
        action: Action::Files {
            base: base.into(),
            browser: browser.map(str::to_owned),
        },
    };
    Ok(Some(Selection { item, snap, ids }))
}
pub(super) fn discover(
    project: Option<&Path>,
    time: i64,
    protected: &[PathBuf],
    stop: &AtomicBool,
    out: &mut Inventory,
) {
    let Some(home) = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|h| h.is_absolute())
    else {
        out.notes.push(
            t(
                "无法识别用户目录",
                "Cannot identify the user home directory",
            )
            .into(),
        );
        return;
    };
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".cache"));
    let mut roots = vec![
        (Thumbnail, cache.join("thumbnails"), None),
        (Pip, cache.join("pip/http-v2"), None),
        (Pip, cache.join("pip/http"), None),
        (Npm, home.join(".npm/_cacache/content-v2"), None),
    ];
    for profile in dirs(&cache.join("mozilla/firefox")) {
        roots.push((Firefox, profile.join("cache2/entries"), Some("firefox")))
    }
    for (product, process) in [("google-chrome", "chrome"), ("chromium", "chromium")] {
        for p in dirs(&cache.join(product)) {
            roots.push((Chromium, p.join("Cache/Cache_Data"), Some(process)))
        }
    }
    for (rule, base, browser) in roots {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        if !base.is_dir() {
            continue;
        }
        match select(rule, &base, browser, time, protected, stop) {
            Ok(Some(s)) => out.candidates.push(s.item),
            Ok(None) => {}
            Err(e) => out.notes.push(format!("{base:?}: {e}")),
        }
    }
    if let Some(root) = project {
        for (rule, name) in [
            (Dependency, "node_modules"),
            (Build, "target"),
            (Build, "build"),
            (Build, "dist"),
        ] {
            let p = root.join(name);
            if p.is_dir() && !p.is_symlink() && !protected.iter().any(|x| p.starts_with(x)) {
                out.candidates.push(Candidate {
                    paths: Default::default(),
                    rule,
                    target: format!("{p:?}"),
                    bytes: None,
                    version: String::new(),
                    action: Action::Inspect,
                })
            }
        }
    }
}
pub(super) fn prepare(
    item: &Candidate,
    protected: &[PathBuf],
    stop: &AtomicBool,
) -> Result<CleanupPlan, String> {
    let Action::Files { base, browser } = &item.action else {
        return Err(t("无效缓存规则", "Invalid cache rule").into());
    };
    let s = select(item.rule, base, browser.as_deref(), now(), protected, stop)?
        .ok_or(t("目标消失", "Target disappeared"))?;
    if s.item != *item {
        return Err(t(
            "缓存内容已变化，请重新检查",
            "Cache contents changed; please check again",
        )
        .into());
    }
    CleanupPlan::freeze(s.snap, &s.ids, &Duplicates::default(), protected.to_vec())
}
pub fn check_browser(item: &Candidate) -> Result<(), String> {
    if let Action::Files {
        browser: Some(b), ..
    } = &item.action
    {
        idle(b)
    } else {
        Ok(())
    }
}

/// The sole unattended rule. Never enumerate package managers or other caches here.
pub(crate) fn scheduled_thumbnails(
    base: &Path,
    stop: &AtomicBool,
) -> Result<Option<Candidate>, String> {
    select(Thumbnail, base, None, now(), &[], stop).map(|s| s.map(|x| x.item))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{DirBuilderExt, symlink};
    #[test]
    fn protected_stale_and_cancelled_cache() {
        let base = std::env::temp_dir().join(format!("dc-special-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&base).unwrap();
        let c = AtomicBool::new(false);
        let keep = base.join("keep");
        fs::write(&keep, "keep").unwrap();
        fs::write(base.join("History"), "keep").unwrap();
        symlink(&keep, base.join("link")).unwrap();
        for (rule, len) in [(Pip, 56), (Npm, 124), (Firefox, 40), (Chromium, 16)] {
            let suffix = if rule == Chromium { "_0" } else { "" };
            let cache = base.join(format!("{}{suffix}", "a".repeat(len)));
            let keep = base.join(format!("{}{suffix}", "b".repeat(len)));
            fs::write(&cache, "cache").unwrap();
            fs::write(&keep, "keep").unwrap();
            let result = select(rule, &base, None, now(), std::slice::from_ref(&keep), &c)
                .unwrap()
                .unwrap();
            let plan = prepare(&result.item, std::slice::from_ref(&keep), &c).unwrap();
            assert_eq!(
                plan.paths().collect::<Vec<_>>(),
                std::slice::from_ref(&cache)
            );
            assert!(prepare(&result.item, &[], &c).is_err());
            assert!(prepare(&result.item, &[], &AtomicBool::new(true)).is_err());
        }
        let current = fs::read_to_string("/proc/self/comm").unwrap();
        assert!(idle(&current.trim().to_lowercase()).is_err());
        let thumb = base.join("normal");
        fs::create_dir(&thumb).unwrap();
        let p = thumb.join(format!("{}.png", "f".repeat(32)));
        fs::write(&p, "abc").unwrap();
        let t = fs::metadata(&p)
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        assert!(
            select(Thumbnail, &base, None, t + 30 * 86400 - 1, &[], &c)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            select(Thumbnail, &base, None, t + 30 * 86400, &[], &c)
                .unwrap()
                .unwrap()
                .ids
                .len(),
            1
        );
        assert_eq!(fs::read(&keep).unwrap(), b"keep");
        fs::remove_dir_all(base).unwrap();
    }
}
