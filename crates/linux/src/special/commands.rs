use super::*;
use diskcleaner_core::{i18n::t, trf};
use std::{
    io::Read,
    os::unix::fs::MetadataExt,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
const DOCKER: &str = "/usr/bin/docker";
const SNAP: &str = "/usr/bin/snap";
const FLATPAK: &str = "/usr/bin/flatpak";
const PYTHON: &str = "/usr/bin/python3";
const PKEXEC: &str = "/usr/bin/pkexec";
// libflatpak, not a guess based on application names, resolves pins, extensions and dependencies.
const UNUSED: &str = r#"import gi
gi.require_version('Flatpak','1.0')
from gi.repository import Flatpak
for flag,install in [('user',Flatpak.Installation.new_user),('system',Flatpak.Installation.new_system)]:
 for ref in install(None).list_unused_refs(None,None):
  if ref.get_kind()==Flatpak.RefKind.RUNTIME:
   print(flag,ref.format_ref(),ref.get_commit())"#;

pub(super) trait Runner {
    fn run(&self, tool: &str, args: &[&str], write: bool) -> Result<String, String>;
}
pub(super) struct Local;
pub(super) fn trusted(tool: &str) -> bool {
    let Ok(real) = Path::new(tool).canonicalize() else {
        return false;
    };
    real.ancestors().all(|p| {
        p.metadata()
            .is_ok_and(|m| m.uid() == 0 && m.mode() & 0o022 == 0)
    })
}
fn read(mut r: impl Read) -> std::io::Result<Vec<u8>> {
    let mut data = vec![];
    let mut buf = [0; 8192];
    loop {
        let n = r.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if data.len() <= 4 * 1024 * 1024 {
            data.extend_from_slice(&buf[..n])
        }
    }
    Ok(data)
}
impl Runner for Local {
    fn run(&self, tool: &str, args: &[&str], write: bool) -> Result<String, String> {
        if !trusted(tool) {
            return Err(trf!(
                "{} 缺失或路径不可信",
                "{} is missing or its path is untrusted",
                tool
            ));
        }
        let mut cmd = Command::new(tool);
        cmd.env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("LC_ALL", "C")
            .current_dir("/");
        if !rustix::process::geteuid().is_root() {
            for key in [
                "HOME",
                "XDG_RUNTIME_DIR",
                "DBUS_SESSION_BUS_ADDRESS",
                "DISPLAY",
                "WAYLAND_DISPLAY",
                "XAUTHORITY",
                "XDG_DATA_HOME",
            ] {
                if let Some(v) = std::env::var_os(key) {
                    cmd.env(key, v);
                }
            }
        }
        if tool == DOCKER {
            cmd.args(["--host", "unix:///var/run/docker.sock"]);
        }
        let mut child = cmd
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or(t("无法读取输出", "Cannot read stdout"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or(t("无法读取错误", "Cannot read stderr"))?;
        let out = thread::spawn(move || read(stdout));
        let err = thread::spawn(move || read(stderr));
        let start = Instant::now();
        let status = loop {
            if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
                break s;
            }
            if start.elapsed() > Duration::from_secs(if write { 120 } else { 8 }) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(t("工具超时；状态未确认，请重新检查，不自动重试", "Tool timed out; status is unconfirmed. Check again; it will not be retried automatically").into());
            }
            thread::sleep(Duration::from_millis(25))
        };
        let output = out
            .join()
            .map_err(|_| t("输出异常", "Output thread failed"))?
            .map_err(|e| e.to_string())?;
        let error = err
            .join()
            .map_err(|_| t("错误输出异常", "Error output thread failed"))?
            .map_err(|e| e.to_string())?;
        if !status.success() {
            return Err(format!(
                "{tool} {status}: {}",
                String::from_utf8_lossy(&error)
                    .chars()
                    .take(350)
                    .collect::<String>()
            ));
        }
        if output.len() > 4 * 1024 * 1024 {
            return Err(t("输出过大，停止解析", "Output too large; stopped parsing").into());
        }
        String::from_utf8(output).map_err(|_| t("无效输出", "Invalid output").into())
    }
}
fn safe(s: &str) -> bool {
    !s.is_empty()
        && s.len() < 256
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}
fn candidate(rule: Rule, target: String, signature: &str) -> Candidate {
    let version = blake3::hash(format!("{rule:?}:{target}:{signature}").as_bytes())
        .to_hex()
        .to_string();
    Candidate {
        paths: Default::default(),
        rule,
        target,
        bytes: None,
        version,
        action: if rule == Snap {
            Action::Admin
        } else {
            Action::Tool
        },
    }
}
fn docker_query(rule: Rule) -> &'static [&'static str] {
    match rule {
        Container => &[
            "container",
            "ls",
            "--all",
            "--no-trunc",
            "--filter",
            "status=exited",
            "--format",
            "{{.ID}}",
        ],
        Image => &[
            "image",
            "ls",
            "--no-trunc",
            "--filter",
            "dangling=true",
            "--quiet",
        ],
        Volume => &[
            "volume",
            "ls",
            "--filter",
            "dangling=true",
            "--filter",
            "driver=local",
            "--quiet",
        ],
        Builder => &[
            "buildx",
            "du",
            "--builder",
            "default",
            "--format",
            "{{.ID}} {{.Reclaimable}}",
        ],
        _ => &[],
    }
}
pub(super) fn list(r: &impl Runner, rule: Rule) -> Result<Vec<Candidate>, String> {
    let mut items = vec![];
    match rule {
        Snap => {
            let text = r.run(SNAP, &["list", "--all"], false)?;
            for line in text.lines().skip(1) {
                let cols: Vec<_> = line.split_whitespace().collect();
                if cols.len() >= 6
                    && safe(cols[0])
                    && cols[2].bytes().all(|b| b.is_ascii_digit())
                    && cols[5].split(',').any(|v| v == "disabled")
                {
                    items.push(candidate(rule, format!("{} {}", cols[0], cols[2]), line))
                }
            }
        }
        Flatpak => {
            r.run(FLATPAK, &["--version"], false)?;
            let text = r.run(PYTHON, &["-I", "-c", UNUSED], false).map_err(|e| {
                trf!(
                    "需要系统 Python GI 与 gir1.2-flatpak-1.0：{}",
                    "Requires system Python GI and gir1.2-flatpak-1.0: {}",
                    e
                )
            })?;
            for line in text.lines() {
                let parts: Vec<_> = line.split_whitespace().collect();
                if let [scope, id, commit] = parts.as_slice()
                    && matches!(*scope, "user" | "system")
                    && id.starts_with("runtime/")
                    && id.split('/').count() == 4
                    && id.split('/').all(safe)
                    && safe(commit)
                {
                    items.push(candidate(rule, format!("{scope} {id}"), commit))
                }
            }
        }
        Container | Image | Volume | Builder => {
            let ids = r.run(DOCKER, docker_query(rule), false)?;
            for line in ids.lines() {
                let mut fields = line.split_whitespace();
                let Some(id) = fields.next() else { continue };
                let mut signature = String::new();
                match rule {
                    Image | Container => {
                        let hex = id.strip_prefix("sha256:").unwrap_or(id);
                        if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                            continue;
                        }
                        if rule == Container {
                            signature = r.run(
                                DOCKER,
                                &[
                                    "container",
                                    "inspect",
                                    "--format",
                                    "{{.State.Status}} {{.State.FinishedAt}}",
                                    id,
                                ],
                                false,
                            )?;
                            if !signature.starts_with("exited ") {
                                continue;
                            }
                        }
                    }
                    Volume if safe(id) => {
                        signature = r.run(
                            DOCKER,
                            &[
                                "volume",
                                "inspect",
                                "--format",
                                "{{.CreatedAt}} {{.Mountpoint}}",
                                id,
                            ],
                            false,
                        )?;
                        if signature.trim().is_empty() {
                            continue;
                        }
                    }
                    Builder if safe(id) && fields.next() == Some("true") => {}
                    _ => continue,
                }
                items.push(candidate(rule, id.into(), &signature))
            }
        }
        _ => return Err(t("未知工具", "Unknown tool").into()),
    }
    Ok(items)
}
pub(super) fn discover(r: &impl Runner, stop: &AtomicBool, sandbox: bool, out: &mut Inventory) {
    for rule in [Snap, Flatpak, Container, Image, Volume, Builder] {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        if let Some(reason) = sandbox_block(rule, sandbox) {
            out.notes.push(format!("{}: {reason}", rule.info().0));
            continue;
        }
        match list(r, rule) {
            Ok(items) => out.candidates.extend(items),
            Err(e) => out.notes.push(format!("{}: {e}", rule.info().0)),
        }
    }
}
pub(super) fn recheck(r: &impl Runner, item: &Candidate, stop: &AtomicBool) -> Result<(), String> {
    if stop.load(Ordering::Relaxed) || !list(r, item.rule)?.contains(item) {
        return Err(t(
            "对象已变化、已被引用或已取消",
            "The object changed, became referenced, or was cancelled",
        )
        .into());
    }
    Ok(())
}
pub(super) fn execute(
    r: &impl Runner,
    item: &Candidate,
    stop: &AtomicBool,
) -> Result<String, String> {
    if let Some(reason) = sandbox_block(item.rule, crate::flatpak_sandbox()) {
        return Err(reason.into());
    }
    recheck(r, item, stop)?;
    if stop.load(Ordering::Acquire) {
        return Err(t("已取消", "Cancelled").into());
    }
    let id = item.target.as_str();
    match item.rule {
        Flatpak => {
            let (scope, reference) = id
                .split_once(' ')
                .ok_or(t("无效运行时", "Invalid runtime"))?;
            r.run(
                FLATPAK,
                &[
                    "uninstall",
                    &format!("--{scope}"),
                    "--runtime",
                    "--no-related",
                    "--noninteractive",
                    "-y",
                    reference,
                ],
                true,
            )?;
        }
        Image => {
            r.run(DOCKER, &["image", "rm", "--no-prune", id], true)?;
        }
        Container => {
            r.run(DOCKER, &["container", "rm", id], true)?;
        }
        Volume => {
            r.run(DOCKER, &["volume", "rm", id], true)?;
        }
        Builder => {
            r.run(
                DOCKER,
                &[
                    "buildx",
                    "prune",
                    "--builder",
                    "default",
                    "--filter",
                    &format!("id={id}"),
                    "--force",
                ],
                true,
            )?;
        }
        _ => return Err(t("不支持此操作", "Unsupported operation").into()),
    }
    if list(r, item.rule)
        .map_err(|e| {
            trf!(
                "操作已提交，结果未确认，请重新检查：{}",
                "Operation submitted but the result is unconfirmed; check again: {}",
                e
            )
        })?
        .iter()
        .any(|x| x.target == item.target)
    {
        return Err(t(
            "工具返回成功但候选仍存在，请重新检查",
            "The tool reported success but the candidate still exists; check again",
        )
        .into());
    }
    Ok(trf!("已处理 {}", "Processed {}", id))
}
pub(super) fn remove_snap(token: &str) -> Result<String, String> {
    snap_action(&Local, token)
}
pub(super) fn snap_action(r: &impl Runner, token: &str) -> Result<String, String> {
    let item = list(r, Snap)?
        .into_iter()
        .find(|x| x.version == token)
        .ok_or(t("修订已变化", "Revision changed"))?;
    let (name, rev) = item
        .target
        .split_once(' ')
        .ok_or(t("无效修订", "Invalid revision"))?;
    r.run(SNAP, &["remove", name, &format!("--revision={rev}")], true)?;
    if list(r, Snap)
        .map_err(|e| {
            trf!(
                "操作已提交，结果未确认，请重新检查：{}",
                "Operation submitted but the result is unconfirmed; check again: {}",
                e
            )
        })?
        .iter()
        .any(|x| x.target == item.target)
    {
        return Err(t("修订仍存在", "Revision still exists").into());
    }
    Ok(trf!("已处理 {}", "Processed {}", item.target))
}
pub(super) fn authorize(item: &Candidate) -> Result<String, String> {
    if crate::flatpak_sandbox() {
        return Err(t(
            "Flatpak 沙箱内不提供提权操作",
            "Privilege elevation is not available inside the Flatpak sandbox",
        )
        .into());
    }
    if !trusted(HELPER) {
        return Err(t(
            "未安装可信的系统助手，无法提权",
            "Trusted system helper is not installed; cannot elevate privileges",
        )
        .into());
    }
    Local.run(PKEXEC, &[HELPER, item.rule.info().0, &item.version], true)
}
