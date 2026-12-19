//! Only fixed, root-controlled directories and known generated file names.
use super::*;
use diskcleaner_core::{i18n::t, trf};
use rustix::fs::{FlockOperation, OFlags, fcntl_lock};
use std::{
    fs,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
};

fn directory(rule: Rule) -> Result<PathBuf, String> {
    match rule {
        Apt => Ok("/var/cache/apt/archives".into()),
        Font => Ok("/var/cache/fontconfig".into()),
        Journal => {
            let id = fs::read_to_string("/etc/machine-id").map_err(|e| e.to_string())?;
            let id = id.trim();
            if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(t("无效机器标识", "Invalid machine ID").into());
            }
            Ok(Path::new("/var/log/journal").join(id))
        }
        _ => Err(t("不支持的系统规则", "Unsupported system rule").into()),
    }
}
fn eligible(rule: Rule, name: &str, mtime: i64, time: i64) -> bool {
    let hex = |s: &str, n| s.len() == n && s.bytes().all(|b| b.is_ascii_hexdigit());
    match rule {
        Apt => name.ends_with(".deb") && name.contains('_'),
        Font => name.split_once('-').is_some_and(|(key, arch)| {
            hex(key, 32)
                && matches!(
                    arch,
                    "le64.cache-8" | "le32.cache-8" | "be64.cache-8" | "be32.cache-8"
                )
        }),
        Journal => {
            mtime <= time - 30 * 86400
                && name
                    .strip_prefix("system@")
                    .and_then(|s| s.strip_suffix(".journal"))
                    .is_some_and(|stem| {
                        let parts: Vec<_> = stem.split('-').collect();
                        parts.len() == 3
                            && hex(parts[0], 32)
                            && hex(parts[1], 16)
                            && hex(parts[2], 16)
                    })
        }
        _ => false,
    }
}
fn trusted(p: &Path) -> Result<fs::Metadata, String> {
    let m = fs::symlink_metadata(p).map_err(|e| e.to_string())?;
    if m.uid() != 0 || m.mode() & 0o022 != 0 || m.is_symlink() {
        return Err(trf!(
            "不可信系统路径 {:?}",
            "Untrusted system path: {:?}",
            p
        ));
    }
    Ok(m)
}
fn files(rule: Rule, base: &Path, time: i64) -> Result<Vec<PathBuf>, String> {
    for p in base.ancestors() {
        trusted(p)?;
    }
    let mut paths = vec![];
    for e in fs::read_dir(base).map_err(|e| e.to_string())? {
        let entry = e.map_err(|e| e.to_string())?;
        let path = entry.path();
        let m = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        if m.is_file()
            && m.nlink() == 1
            && entry
                .file_name()
                .to_str()
                .is_some_and(|name| eligible(rule, name, m.mtime(), time))
        {
            trusted(&path)?;
            paths.push(path)
        }
    }
    paths.sort();
    Ok(paths)
}
fn inventory(
    rule: Rule,
    time: i64,
    protected: &[PathBuf],
) -> Result<(Option<Candidate>, Vec<PathBuf>), String> {
    let base = directory(rule)?;
    let paths = files(rule, &base, time)?;
    if paths.is_empty() {
        return Ok((None, paths));
    }
    let mut bytes = 0;
    let mut h = blake3::Hasher::new();
    for p in &paths {
        if protected.iter().any(|x| p.starts_with(x)) {
            return Err(t("范围包含用户保护项", "Scope contains a user-protected item").into());
        }
        let m = trusted(p)?;
        bytes += u128::from(m.blocks()) * 512;
        h.update(
            format!(
                "{p:?}:{}:{}:{}:{}\n",
                m.dev(),
                m.ino(),
                m.ctime(),
                m.ctime_nsec()
            )
            .as_bytes(),
        );
    }
    Ok((
        Some(Candidate {
            paths: paths.clone().into(),
            rule,
            target: trf!("{:?} · {} 项", "{:?} · {} items", base, paths.len()),
            bytes: Some(bytes),
            version: h.finalize().to_hex().to_string(),
            action: Action::Admin,
        }),
        paths,
    ))
}
pub(super) fn inspect(
    rule: Rule,
    time: i64,
    protected: &[PathBuf],
) -> Result<Option<Candidate>, String> {
    inventory(rule, time, protected).map(|x| x.0)
}

/// Privileged entry point: accept only a stable rule code and a fingerprint, never a path or executable.
pub fn helper(args: &[String]) -> Result<String, String> {
    let [code, token] = args else {
        return Err(t("参数错误", "Invalid arguments").into());
    };
    if !rustix::process::geteuid().is_root()
        || token.len() != 64
        || !token.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(t("拒绝执行", "Execution denied").into());
    }
    let rule = [Apt, Journal, Font, Snap]
        .into_iter()
        .find(|r| r.info().0 == code)
        .ok_or(t("规则不在白名单", "Rule is not in the allowlist"))?;
    if rule == Snap {
        return commands::remove_snap(token);
    }
    let _lock = if rule == Apt {
        let path = directory(rule)?.join("lock");
        let file = fs::OpenOptions::new()
            .write(true)
            .custom_flags(OFlags::NOFOLLOW.bits() as i32)
            .open(path)
            .map_err(|e| e.to_string())?;
        fcntl_lock(&file, FlockOperation::NonBlockingLockExclusive)
            .map_err(|_| t("APT 已锁定", "APT is locked"))?;
        Some(file)
    } else {
        None
    };
    let (candidate, paths) = inventory(rule, now(), &[])?;
    if candidate.is_none_or(|c| c.version != *token) {
        return Err(t("清单变化，拒绝执行", "The list changed; execution denied").into());
    }
    for (i, path) in paths.iter().enumerate() {
        fs::remove_file(path).map_err(|e| {
            trf!(
                "已处理 {} 项，停止：{}",
                "Processed {} items, then stopped: {}",
                i,
                e
            )
        })?;
    }
    Ok(trf!(
        "已移除 {} 个已核验的系统缓存或归档文件",
        "Removed {} verified system cache or archive files",
        paths.len()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_archived_logs_and_known_cache_names() {
        let stamp = 10_000_000;
        let archived = format!(
            "system@{}-{}-{}.journal",
            "a".repeat(32),
            "0".repeat(16),
            "b".repeat(16)
        );
        assert!(eligible(Journal, &archived, stamp - 30 * 86400, stamp));
        assert!(!eligible(Journal, &archived, stamp - 30 * 86400 + 1, stamp));
        for name in [
            "system.journal",
            "system@bad.journal",
            "user-1000.journal",
            "system.journal~",
        ] {
            assert!(!eligible(Journal, name, 0, stamp))
        }
        assert!(eligible(Apt, "abc_1.0_amd64.deb", 0, stamp));
        assert!(!eligible(Apt, "lock", 0, stamp));
        assert!(eligible(
            Font,
            &format!("{}-le64.cache-8", "f".repeat(32)),
            0,
            stamp
        ));
        assert!(!eligible(Font, "CACHEDIR.TAG", 0, stamp));
    }
}
