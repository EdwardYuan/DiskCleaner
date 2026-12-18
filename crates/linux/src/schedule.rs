//! One per-user daily timer. Removing its grant disables further file actions immediately.
use crate::{
    Scanner,
    cleanup::State,
    history::{Result, Store, now, state_dir},
    mounts,
    special::{self, Prepared, Rule},
};
use diskcleaner_core::ScanRequest;
use serde_json::{Value, json};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    os::unix::{
        ffi::{OsStrExt, OsStringExt},
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::AtomicBool,
};

const TIMER: &str = "diskcleaner-daily.timer";
const SERVICE: &str = "diskcleaner-daily.service";
const HEADER: &str = "# Managed by DiskCleaner v1\n";
const CONFIG: &str = "daily.json";
fn stamp(path: &Path) -> Result<Value> {
    let m = path.symlink_metadata()?;
    if !m.is_dir() || path.canonicalize()? != path {
        return Err("目标目录已变更".into());
    }
    let table = mounts()?;
    let mount = table
        .iter()
        .filter(|v| path.starts_with(&v.path))
        .max_by_key(|v| v.path.as_os_str().len())
        .ok_or("无挂载信息")?;
    Ok(json!([
        path.as_os_str().as_bytes(),
        m.dev(),
        m.ino(),
        mount.id,
        mount.device
    ]))
}
fn thumbnail_dir() -> Result<PathBuf> {
    let dir = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .ok_or("未知缓存目录")?;
    Ok(dir.join("thumbnails"))
}
fn unit_dir() -> Result<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .ok_or("未知配置目录")?;
    Ok(config.join("systemd/user"))
}
fn clock(s: &str) -> Result<i64> {
    let (h, m) = s.split_once(':').ok_or("请使用 HH:MM UTC")?;
    if h.len() != 2 || m.len() != 2 || !h.bytes().chain(m.bytes()).all(|b| b.is_ascii_digit()) {
        return Err("无效时间".into());
    }
    let (h, m) = (h.parse::<i64>()?, m.parse::<i64>()?);
    if h >= 24 || m >= 60 {
        return Err("无效时间".into());
    }
    Ok(h * 3600 + m * 60)
}
fn write(path: &Path, data: &str) -> Result<()> {
    let temp = path.with_extension(format!("tmp-{}", std::process::id()));
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temp)?;
    f.write_all(data.as_bytes())?;
    f.sync_all()?;
    fs::rename(temp, path)?;
    Ok(())
}
fn systemctl(args: &[&str]) -> Result<()> {
    let out = Command::new("/usr/bin/systemctl")
        .arg("--user")
        .args(args)
        .output()?;
    if !out.status.success() {
        return Err(format!(
            "systemd 用户服务不可用：{}",
            String::from_utf8_lossy(&out.stderr)
        )
        .into());
    }
    Ok(())
}
fn units(cli: &Path, at: &str) -> Result<(String, String)> {
    clock(at)?;
    let path = cli.to_str().ok_or("程序路径需要 UTF-8")?;
    if !cli.is_absolute() || path.contains(['\n', '\r', '"', '\\', '%', '$']) {
        return Err("程序路径含不支持的字符".into());
    }
    Ok((
        format!(
            "{HEADER}[Unit]\nDescription=DiskCleaner daily scan\n[Service]\nType=oneshot\nUMask=0077\nNoNewPrivileges=yes\nExecStart=\"{path}\" scheduled-run\n"
        ),
        format!(
            "{HEADER}[Unit]\nDescription=DiskCleaner daily timer\n[Timer]\nOnCalendar=*-*-* {at}:00 UTC\nPersistent=false\nAccuracySec=1min\n[Install]\nWantedBy=timers.target\n"
        ),
    ))
}
fn check_owned(p: &Path) -> Result<()> {
    if p.is_symlink() || p.try_exists()? && !fs::read_to_string(p)?.starts_with(HEADER) {
        return Err(format!("不覆盖非本应用单元 {p:?}").into());
    }
    Ok(())
}
fn revoke(dir: &Path) -> Result<()> {
    match fs::remove_file(dir.join(CONFIG)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}
fn config(root: &Path, at: &str, allow: bool) -> Result<Value> {
    let root = root.canonicalize()?;

    let grant = if allow {
        let path = thumbnail_dir()?;
        if !path.starts_with(&root) {
            return Err("缩略图目录不在扫描范围内".into());
        }
        let cache = stamp(&path)?;
        if cache[3] != stamp(&root)?[3] {
            return Err("不跨挂载点授权".into());
        }
        json!({"rule":Rule::Thumbnail.info().0,"cache":cache})
    } else {
        Value::Null
    };
    Ok(
        json!({"root":stamp(&root)?,"utc":at,"grant":grant,"version":1,"revision":std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_nanos().to_string()}),
    )
}
pub fn set(cli: &Path, root: &Path, at: &str, allow: bool) -> Result<()> {
    install(cli, root, at, allow, systemctl)
}
fn install(
    cli: &Path,
    root: &Path,
    at: &str,
    allow: bool,
    control: impl Fn(&[&str]) -> Result<()>,
) -> Result<()> {
    let cli = cli.canonicalize()?;
    let m = cli.metadata()?;
    if !m.is_file() || m.mode() & 0o111 == 0 {
        return Err("CLI 不可执行".into());
    }
    let (service, timer) = units(&cli, at)?;
    let cfg = config(root, at, allow)?;
    let dir = state_dir()?;
    if root.canonicalize()?.starts_with(&dir) {
        return Err("不能将历史目录用作定时扫描目标".into());
    }
    let base = unit_dir()?;
    fs::create_dir_all(&base)?;
    for name in [SERVICE, TIMER] {
        check_owned(&base.join(name))?
    }
    revoke(&dir)?;
    write(&base.join(SERVICE), &service)?;
    write(&base.join(TIMER), &timer)?;
    control(&["daemon-reload"])?;
    control(&["enable", TIMER])?;
    control(&["restart", TIMER])?;
    write(&dir.join(CONFIG), &cfg.to_string())
}
pub fn disable() -> Result<()> {
    uninstall(systemctl)
}
fn uninstall(control: impl Fn(&[&str]) -> Result<()>) -> Result<()> {
    revoke(&state_dir()?)?;
    let base = unit_dir()?;
    for name in [SERVICE, TIMER] {
        check_owned(&base.join(name))?
    }
    if base.join(TIMER).exists() {
        control(&["disable", "--now", TIMER])?;
    }
    for name in [TIMER, SERVICE] {
        let p = base.join(name);
        if p.try_exists()? {
            fs::remove_file(p)?;
        }
    }
    control(&["daemon-reload"])
}
fn load(dir: &Path) -> Result<Value> {
    let p = dir.join(CONFIG);
    let m = p.symlink_metadata()?;
    if !m.is_file() || m.mode() & 0o077 != 0 || m.uid() != rustix::process::geteuid().as_raw() {
        return Err("无有效定时授权".into());
    }
    Ok(serde_json::from_slice(&fs::read(p)?)?)
}
fn root(cfg: &Value) -> Result<PathBuf> {
    let raw: Vec<u8> = serde_json::from_value(cfg["root"][0].clone())?;
    Ok(std::ffi::OsString::from_vec(raw).into())
}
pub fn status() -> Result<String> {
    let dir = state_dir()?;
    if !dir.join(CONFIG).try_exists()? {
        return Ok("未授权定时任务".into());
    }
    let cfg = load(&dir)?;
    Ok(format!(
        "每日 {} UTC · {:?} · {}",
        cfg["utc"],
        root(&cfg)?,
        if cfg["grant"].is_null() {
            "仅扫描"
        } else {
            "已配置过期缩略图回收"
        }
    ))
}
fn window(cfg: &Value, t: i64) -> Result<i64> {
    let start = clock(cfg["utc"].as_str().ok_or("无效计划")?)?;
    let t = t - start;
    if !(0..900).contains(&t.rem_euclid(86400)) {
        return Err("已超过 15 分钟执行窗口".into());
    }
    Ok(t.div_euclid(86400))
}
fn validate(dir: &Path, cfg: &Value, t: i64, day: i64) -> Result<()> {
    if load(dir)? != *cfg
        || cfg["version"] != 1
        || window(cfg, t)? != day
        || cfg["root"] != stamp(&root(cfg)?)?
    {
        return Err("授权、挂载或时间窗口发生变化".into());
    }
    Ok(())
}
fn allowed(dir: &Path, cfg: &Value, t: i64, day: i64, cache: &Path) -> Result<()> {
    validate(dir, cfg, t, day)?;
    if cfg["grant"]["rule"] != Rule::Thumbnail.info().0
        || cfg["grant"]["cache"] != stamp(cache)?
        || !cache.starts_with(root(cfg)?)
        || cfg["grant"]["cache"][3] != cfg["root"][3]
    {
        return Err("未授权此版本或此缓存范围".into());
    }
    Ok(())
}
fn claim(dir: &Path, day: i64) -> Result<File> {
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(dir.join("schedule.lock"))?;
    lock.try_lock()?;
    let last = dir.join("last-run");
    if last.try_exists()? && fs::read_to_string(&last)?.parse::<i64>()? >= day {
        return Err("该窗口已触发".into());
    }
    write(&last, &day.to_string())?;
    Ok(lock)
}
fn clean(dir: &Path, cfg: &Value, day: i64, c: &AtomicBool) -> Result<String> {
    let base = thumbnail_dir()?;
    allowed(dir, cfg, now(), day, &base)?;
    let Some(item) = special::scheduled_thumbnails(&base, c).map_err(std::io::Error::other)? else {
        return Ok("无到期缩略图".into());
    };
    let Prepared::Files(plan) = special::execute(item, &[], c).map_err(std::io::Error::other)?
    else {
        return Err("不允许外部工具清理".into());
    };
    let mut revoked = false;
    let reports = plan.execute(c, |path| {
        if revoked || !path.starts_with(&base) || allowed(dir, cfg, now(), day, &base).is_err() {
            revoked = true;
            return Err("授权已失效".into());
        }
        let out = Command::new("/usr/bin/gio")
            .arg("trash")
            .arg("--")
            .arg(path)
            .output()
            .map_err(|e| e.to_string())?;
        if out.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).into_owned())
        }
    });
    let count = reports
        .iter()
        .filter(|r| r.state == State::Recycled)
        .count();
    Ok(format!(
        "缩略图已回收 {count}/{}；未完成项：{:?}",
        reports.len(),
        reports
            .iter()
            .filter(|r| r.state != State::Recycled)
            .take(20)
            .map(|r| (&r.path, &r.state))
            .collect::<Vec<_>>()
    ))
}
pub fn run() -> Result<PathBuf> {
    let dir = state_dir()?;
    let cfg = load(&dir)?;
    let day = window(&cfg, now())?;
    validate(&dir, &cfg, now(), day)?;
    let _lock = claim(&dir, day)?;
    let mut store = Store::open()?;
    let mut req = ScanRequest {
        roots: vec![root(&cfg)?],
        ..Default::default()
    };
    if dir.starts_with(&req.roots[0]) {
        req.exclude.push(dir.clone())
    }
    let stop = AtomicBool::new(false);
    let out = Scanner::default().scan(req.clone(), &stop, |_| {});
    let mut ctx = crate::history::Context::capture(&req, &out);
    let snap = out.snapshot.ok_or("定时扫描失败")?;
    let data = snap.analyze(None, |_| true, 0, &stop).ok_or("统计失败")?;
    if !cfg["grant"].is_null() && ctx.complete {
        ctx.result = clean(&dir, &cfg, day, &stop).unwrap_or_else(|e| format!("未完成清理：{e}"))
    }
    let id = store.save(&snap, &data, &ctx)?;
    let file = dir.join(format!("daily-{}-{id}.json", ctx.timestamp));
    store.export(id, &file)?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn window_scope_and_revocation() {
        let dir = std::env::temp_dir().join(format!("dc-grant-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let mut cfg = config(&dir, "23:58", false).unwrap();
        let trigger = 86400;
        let day = window(&cfg, trigger).unwrap();
        assert_eq!(day, 0);
        assert!(window(&cfg, trigger + 900).is_err());
        write(&dir.join(CONFIG), &cfg.to_string()).unwrap();
        assert!(allowed(&dir, &cfg, trigger, day, &dir).is_err());
        cfg["grant"] = json!({"cache":stamp(&dir).unwrap(),"rule":Rule::Thumbnail.info().0});
        write(&dir.join(CONFIG), &cfg.to_string()).unwrap();
        assert!(allowed(&dir, &cfg, trigger, day, &dir).is_ok());
        let lock = claim(&dir, day).unwrap();
        assert!(claim(&dir, day + 1).is_err());
        drop(lock);
        assert!(claim(&dir, day).is_err());
        let old = cfg.clone();
        cfg["grant"]["rule"] = "thumbnail.old".into();
        write(&dir.join(CONFIG), &cfg.to_string()).unwrap();
        assert!(allowed(&dir, &old, trigger, day, &dir).is_err());
        assert!(allowed(&dir, &cfg, trigger, day, &dir).is_err());
        cfg = old.clone();
        cfg["root"][3] = json!(0);
        write(&dir.join(CONFIG), &cfg.to_string()).unwrap();
        assert!(validate(&dir, &cfg, trigger, day).is_err());
        revoke(&dir).unwrap();
        assert!(allowed(&dir, &old, trigger, day, &dir).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn fixed_service_and_no_catchup() {
        let (s, t) = units(Path::new("/opt/my app/diskcleaner-cli"), "03:00").unwrap();
        assert!(s.contains("ExecStart=\"/opt/my app/diskcleaner-cli\" scheduled-run"));
        assert!(t.contains("Persistent=false"));
        assert!(t.contains("03:00:00 UTC"));
        for bad in ["24:00", "2:00", "12:60", "12:00\nExecStart=/bin/sh"] {
            assert!(clock(bad).is_err())
        }
    }
}

#[cfg(test)]
#[test]
#[ignore = "uses a private test HOME; run scripts/check-p5.py"]
fn daily_fixture() {
    use std::os::unix::fs::DirBuilderExt;
    let base = PathBuf::from(std::env::var_os("DISKCLEANER_TEST_HOME").unwrap());
    assert_eq!(base, std::env::var_os("HOME").unwrap());
    let cli = PathBuf::from(std::env::var_os("DISKCLEANER_TEST_CLI").unwrap());
    let dir = state_dir().unwrap();
    assert!(dir.starts_with(&base) && unit_dir().unwrap().starts_with(&base));
    let root = base.join("cache");
    assert_eq!(thumbnail_dir().unwrap(), root.join("thumbnails"));
    let normal = root.join("thumbnails/normal");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&normal)
        .unwrap();
    let stale = normal.join(format!("{}.png", "a".repeat(32)));
    let fresh = normal.join(format!("{}.png", "b".repeat(32)));
    fs::write(&stale, "stale").unwrap();
    fs::write(&fresh, "fresh").unwrap();
    File::open(&stale)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1000))
        .unwrap();
    let t = now().rem_euclid(86400);
    let at = format!("{:02}:{:02}", t / 3600, t / 60 % 60);
    let log = std::cell::RefCell::new(Vec::new());
    let fake = |args: &[&str]| {
        log.borrow_mut().push(args.join(" "));
        Ok(())
    };
    install(&cli, &root, &at, false, fake).unwrap();
    assert_eq!(log.borrow().len(), 3);
    let report = run().unwrap();
    assert!(report.is_file() && stale.is_file() && fresh.is_file());
    assert!(run().is_err());
    fs::remove_file(dir.join("last-run")).unwrap();
    install(&cli, &root, &at, true, fake).unwrap();
    let path = run().unwrap();
    let data: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert!(
        data["metadata"]["result"].as_str().unwrap().contains("1/1"),
        "{data}"
    );
    assert!(!stale.exists() && fresh.is_file());
    let files = unit_dir().unwrap();
    for name in [SERVICE, TIMER] {
        fs::copy(files.join(name), base.join(name)).unwrap();
    }
    uninstall(fake).unwrap();
    assert!(!files.join(TIMER).exists());
    assert!(run().is_err());
    assert!(install(&cli, &root, &at, true, |_| Err("no manager".into())).is_err());
    assert!(load(&dir).is_err());
}
