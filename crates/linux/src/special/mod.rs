//! Offline discovery is separate from single-target, explicitly confirmed actions.
mod cache;
mod commands;
mod gomod;
mod system;
use crate::cleanup::CleanupPlan;
use diskcleaner_core::{i18n::t, trf};
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};
pub use system::helper;

pub const HELPER: &str = "/usr/libexec/diskcleaner-helper";
pub(super) fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rule {
    Thumbnail,
    Firefox,
    Chromium,
    Pip,
    Npm,
    Build,
    Dependency,
    GoMod,
    Font,
    Apt,
    Snap,
    Flatpak,
    Container,
    Image,
    Volume,
    Builder,
    Journal,
}
use Rule::*;
/// Scopes the Flatpak sandbox cannot run: host privileges or host tools are blocked.
fn sandbox_block(rule: Rule, sandbox: bool) -> Option<&'static str> {
    if !sandbox {
        return None;
    }
    match rule {
        Apt | Font | Journal | Snap => Some(t(
            "Flatpak 沙箱内不可用：需要系统助手与提权操作",
            "Unavailable in the Flatpak sandbox: requires the system helper and privilege elevation",
        )),
        Flatpak => Some(t(
            "Flatpak 沙箱内不可用：清理未使用运行时需要宿主的 flatpak 与 Python GI",
            "Unavailable in the Flatpak sandbox: cleaning unused runtimes needs the host flatpak and Python GI",
        )),
        _ => None,
    }
}
impl Rule {
    pub fn info(self) -> (&'static str, &'static str) {
        match self {
            Thumbnail => (
                "thumbnail.v1",
                t(
                    "30 天前的缩略图，可按需重建",
                    "Thumbnails older than 30 days; they can be regenerated as needed",
                ),
            ),
            Firefox => (
                "firefox.v1",
                t(
                    "Firefox 配置中的 cache2/entries，不含历史和凭据",
                    "cache2/entries in Firefox profiles; excludes history and credentials",
                ),
            ),
            Chromium => (
                "chromium.v1",
                t(
                    "Chromium / Chrome 的 Cache_Data，不含个人配置",
                    "Cache_Data in Chromium / Chrome; excludes personal profiles",
                ),
            ),
            Pip => (
                "pip.v1",
                t(
                    "pip 的 HTTP 下载缓存，之后可能重新下载",
                    "pip HTTP download cache; packages may be downloaded again later",
                ),
            ),
            Npm => (
                "npm.v1",
                t(
                    "npm 的内容寻址下载缓存，不含项目依赖",
                    "npm content-addressed download cache; excludes project dependencies",
                ),
            ),
            Build => (
                "build.v1",
                t(
                    "构建输出，可能包含自定义文件，仅供检查",
                    "Build output; may contain custom files and is for inspection only",
                ),
            ),
            Dependency => (
                "dependency.v1",
                t(
                    "项目依赖，可能包含本地修改，仅供检查",
                    "Project dependencies; may contain local modifications and is for inspection only",
                ),
            ),
            GoMod => (
                "gomod.v1",
                t(
                    "Go 模块缓存中已下载的模块，删除后需要时重新下载",
                    "Downloaded Go modules in the module cache; downloaded again when needed",
                ),
            ),
            Font => (
                "font.v1",
                t(
                    "系统生成的字体索引缓存",
                    "System-generated font index cache",
                ),
            ),
            Apt => (
                "apt.v1",
                t(
                    "APT 已下载的 deb 包，不卸载软件",
                    "Downloaded APT .deb packages; does not uninstall software",
                ),
            ),
            Snap => (
                "snap.v1",
                t(
                    "停用的旧修订，移除后无法直接回滚",
                    "Disabled old revisions; removing them prevents direct rollback",
                ),
            ),
            Flatpak => (
                "flatpak.v1",
                t(
                    "Flatpak 判定未使用的运行时，不删除应用数据",
                    "Runtimes reported unused by Flatpak; does not remove application data",
                ),
            ),
            Container => (
                "docker.container.v1",
                t(
                    "已退出容器，可能包含未保存的可写层",
                    "Exited containers; may contain unsaved writable layers",
                ),
            ),
            Image => (
                "docker.image.v1",
                t(
                    "无标签悬空镜像，不清理父镜像",
                    "Untagged dangling images; parent images are not removed",
                ),
            ),
            Volume => (
                "docker.volume.v1",
                t(
                    "未引用的本地卷，可能含数据库，必须单独确认",
                    "Unreferenced local volumes; may contain databases, so confirm each one separately",
                ),
            ),
            Builder => (
                "docker.build.v1",
                t(
                    "默认构建器中可回收的缓存记录",
                    "Reclaimable cache records in the default builder",
                ),
            ),
            Journal => (
                "journal.v1",
                t(
                    "30 天前的归档日志，不含活动日志",
                    "Archived logs older than 30 days; excludes active logs",
                ),
            ),
        }
    }
    /// Human-facing grouping, shown as a section header in the cleanup list.
    pub fn category(self) -> Category {
        match self {
            Thumbnail | Firefox | Chromium | Pip | Npm => Category::ApplicationCache,
            Build | Dependency => Category::ProjectCache,
            GoMod => Category::GoMod,
            Font => Category::SystemCache,
            Apt => Category::AptCache,
            Journal => Category::SystemLog,
            Snap => Category::Snap,
            Flatpak => Category::Flatpak,
            Builder => Category::DockerCache,
            Container | Image | Volume => Category::DockerUnused,
        }
    }
}
/// Groups rules into intuitive sections; variant order is the display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Category {
    ApplicationCache,
    ProjectCache,
    GoMod,
    SystemCache,
    AptCache,
    SystemLog,
    Snap,
    Flatpak,
    DockerCache,
    DockerUnused,
}
impl Category {
    pub fn label(self) -> &'static str {
        match self {
            Self::ApplicationCache => t("应用缓存", "Application cache"),
            Self::ProjectCache => t("项目缓存", "Project cache"),
            Self::GoMod => t("Go mod", "Go mod"),
            Self::SystemCache => t("系统缓存", "System cache"),
            Self::AptCache => t("APT 缓存", "APT cache"),
            Self::SystemLog => t("系统日志", "System logs"),
            Self::Snap => t("Snap 修订", "Snap revisions"),
            Self::Flatpak => t("Flatpak 运行时", "Flatpak runtimes"),
            Self::DockerCache => t("Docker 缓存", "Docker cache"),
            Self::DockerUnused => t("Docker 废弃数据", "Docker unused data"),
        }
    }
}
#[derive(Debug, Clone, Eq, PartialEq)]
enum Action {
    Files {
        base: PathBuf,
        browser: Option<String>,
    },
    Admin,
    Tool,
    /// A downloaded Go module: its extracted directory and cache/download metadata.
    GoMod {
        root: PathBuf,
    },
    Inspect,
}
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct Candidate {
    rule: Rule,
    target: String,
    bytes: Option<u128>,
    version: String,
    paths: std::sync::Arc<[PathBuf]>,
    action: Action,
}
impl Candidate {
    pub fn rule(&self) -> Rule {
        self.rule
    }
    pub fn fingerprint(&self) -> &str {
        &self.version
    }
    pub fn target(&self) -> &str {
        &self.target
    }
    pub fn paths(&self) -> &[PathBuf] {
        &self.paths
    }
    pub fn size(&self) -> Option<u128> {
        self.bytes
    }
    /// Module cache root for Go modules, used to describe and verify the scope.
    pub fn gomod_root(&self) -> Option<&Path> {
        match &self.action {
            Action::GoMod { root } => Some(root),
            _ => None,
        }
    }
    pub fn actionable(&self) -> bool {
        self.action != Action::Inspect
            && (self.action != Action::Admin || commands::trusted(HELPER))
    }
    pub fn describe(&self) -> String {
        let (code, why) = self.rule.info();
        let risk = match self.action {
            Action::Files { .. } if self.rule == Thumbnail => {
                t("低风险 · 系统回收站", "Low risk · system trash")
            }
            Action::Files { .. } => t("手动 · 系统回收站", "Manual · system trash"),
            Action::Admin => t(
                "需管理员授权 · 不可恢复",
                "Admin authorization · irreversible",
            ),
            Action::Tool => t("高风险 · 不可恢复", "High risk · irreversible"),
            Action::GoMod { .. } => t(
                "不可恢复 · 按需重新下载",
                "Irreversible · downloaded again when needed",
            ),
            Action::Inspect => t("只读", "Read-only"),
        };
        let amount = self
            .bytes
            .map(|b| trf!("{} B（已分配）", "{} B (allocated)", b))
            .unwrap_or_else(|| t("大小未知", "Size unknown").into());
        trf!(
            "{} · {} · {}\n{}\n{}",
            "{} · {} · {}\n{}\n{}",
            code,
            risk,
            amount,
            self.target,
            why
        )
    }
}
#[derive(Default)]
pub struct Inventory {
    pub candidates: Vec<Candidate>,
    pub notes: Vec<Note>,
}
/// Diagnostic for discovery. Rule-scoped notes belong to the tab of that rule's
/// category; notes without a rule stay in the general tab.
#[derive(Debug, Clone, Eq, PartialEq, Ord, PartialOrd)]
pub struct Note {
    pub rule: Option<Rule>,
    pub text: String,
}
impl Note {
    pub fn rule(rule: Rule, text: impl Into<String>) -> Self {
        Self {
            rule: Some(rule),
            text: text.into(),
        }
    }
    pub fn general(text: impl Into<String>) -> Self {
        Self {
            rule: None,
            text: text.into(),
        }
    }
}
impl Inventory {
    fn normalize(&mut self) {
        self.candidates.sort_by(|a, b| {
            (a.rule.category(), a.rule, &a.target).cmp(&(b.rule.category(), b.rule, &b.target))
        });
        self.candidates.dedup();
        self.notes.sort();
        self.notes.dedup();
    }
}
pub fn user_files(project: Option<&Path>, protected: &[PathBuf], stop: &AtomicBool) -> Inventory {
    let mut result = Inventory::default();
    cache::discover(project, now(), protected, stop, &mut result);
    gomod::discover(protected, stop, &mut result);
    result.normalize();
    result
}
pub fn discover(project: Option<&Path>, protected: &[PathBuf], stop: &AtomicBool) -> Inventory {
    discover_with(project, protected, stop, crate::flatpak_sandbox())
}
fn discover_with(
    project: Option<&Path>,
    protected: &[PathBuf],
    stop: &AtomicBool,
    sandbox: bool,
) -> Inventory {
    let mut result = Inventory::default();
    let time = now();
    cache::discover(project, time, protected, stop, &mut result);
    gomod::discover(protected, stop, &mut result);
    for rule in [Font, Apt, Journal] {
        if stop.load(Ordering::Relaxed) {
            return Inventory::default();
        }
        if let Some(reason) = sandbox_block(rule, sandbox) {
            result.notes.push(Note::rule(rule, reason));
            continue;
        }
        match system::inspect(rule, time, protected) {
            Ok(Some(item)) => result.candidates.push(item),
            Ok(None) => {}
            Err(e) => result.notes.push(Note::rule(rule, e)),
        }
    }
    commands::discover(&commands::Local, stop, sandbox, &mut result);
    if !sandbox
        && result.candidates.iter().any(|i| i.action == Action::Admin)
        && !commands::trusted(HELPER)
    {
        result.notes.push(Note::general(trf!(
            "管理员操作仅预览：未安装可信助手 {}",
            "Administrator actions are preview only: trusted helper {} is not installed",
            HELPER
        )));
    }
    result.normalize();
    result
}

pub enum Prepared {
    Files(Box<CleanupPlan>),
    External(String),
}
/// Only called for the single row confirmed in the UI. No unattended execution.
pub fn execute(
    item: Candidate,
    protected: &[PathBuf],
    stop: &AtomicBool,
) -> Result<Prepared, String> {
    if stop.load(Ordering::Acquire) {
        return Err(t("已取消", "Cancelled").into());
    }
    if let Some(reason) = sandbox_block(item.rule, crate::flatpak_sandbox()) {
        return Err(reason.into());
    }
    match &item.action {
        Action::Inspect => Err(t("此项只供检查", "This item is for inspection only").into()),
        Action::Files { .. } => {
            cache::prepare(&item, protected, stop).map(|plan| Prepared::Files(Box::new(plan)))
        }
        Action::Tool => commands::execute(&commands::Local, &item, stop).map(Prepared::External),
        Action::GoMod { .. } => {
            let mut report = gomod::execute(vec![item], protected, stop);
            match report.pop().map(|(_, result)| result) {
                Some(Ok(())) => Ok(Prepared::External(
                    t("已删除 Go 模块", "Go module removed").into(),
                )),
                Some(Err(e)) => Err(e),
                None => Err(t("未处理任何目标", "No target was processed").into()),
            }
        }
        Action::Admin => {
            if matches!(item.rule, Font | Apt | Journal)
                && system::inspect(item.rule, now(), protected)?.as_ref() != Some(&item)
            {
                return Err(t("预览范围已变化", "The previewed scope changed").into());
            }
            if item.rule == Snap {
                commands::recheck(&commands::Local, &item, stop)?
            }
            if stop.load(Ordering::Acquire) {
                return Err(t("已取消", "Cancelled").into());
            }
            commands::authorize(&item).map(Prepared::External)
        }
    }
}
/// Remove the given Go modules after re-verifying every target and the fingerprint
/// captured at discovery. Deletion is irreversible because module directories are
/// read-only and cannot be moved to the system trash on all backends.
pub fn execute_gomod(
    items: Vec<Candidate>,
    protected: &[PathBuf],
    stop: &AtomicBool,
) -> Vec<(String, Result<(), String>)> {
    gomod::execute(items, protected, stop)
}
/// Uninstall the given unused Flatpak runtimes one at a time. Each target is
/// re-verified against libflatpak before its uninstall is issued; other rules
/// are rejected so a mixed cleanup list can never reach this entry point.
pub fn execute_flatpak(
    items: Vec<Candidate>,
    stop: &AtomicBool,
) -> Vec<(String, Result<(), String>)> {
    items
        .into_iter()
        .map(|item| {
            let name = item.target().to_owned();
            let result = if item.rule == Flatpak {
                execute(item, &[], stop).map(|_| ())
            } else {
                Err(t("不支持此操作", "Unsupported operation").into())
            };
            (name, result)
        })
        .collect()
}
pub use cache::check_browser;
pub(crate) use cache::scheduled_thumbnails;
#[cfg(test)]
mod tests;
