//! Offline discovery is separate from single-target, explicitly confirmed actions.
mod cache;
mod commands;
mod system;
use crate::cleanup::CleanupPlan;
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
impl Rule {
    pub fn info(self) -> (&'static str, &'static str) {
        match self {
            Thumbnail => ("thumbnail.v1", "30 天前的缩略图，可按需重建"),
            Firefox => (
                "firefox.v1",
                "Firefox 配置中的 cache2/entries，不含历史和凭据",
            ),
            Chromium => (
                "chromium.v1",
                "Chromium / Chrome 的 Cache_Data，不含个人配置",
            ),
            Pip => ("pip.v1", "pip 的 HTTP 下载缓存，之后可能重新下载"),
            Npm => ("npm.v1", "npm 的内容寻址下载缓存，不含项目依赖"),
            Build => ("build.v1", "构建输出，可能包含自定义文件，仅供检查"),
            Dependency => ("dependency.v1", "项目依赖，可能包含本地修改，仅供检查"),
            Font => ("font.v1", "系统生成的字体索引缓存"),
            Apt => ("apt.v1", "APT 已下载的 deb 包，不卸载软件"),
            Snap => ("snap.v1", "停用的旧修订，移除后无法直接回滚"),
            Flatpak => ("flatpak.v1", "Flatpak 判定未使用的运行时，不删除应用数据"),
            Container => ("docker.container.v1", "已退出容器，可能包含未保存的可写层"),
            Image => ("docker.image.v1", "无标签悬空镜像，不清理父镜像"),
            Volume => (
                "docker.volume.v1",
                "未引用的本地卷，可能含数据库，必须单独确认",
            ),
            Builder => ("docker.build.v1", "默认构建器中可回收的缓存记录"),
            Journal => ("journal.v1", "30 天前的归档日志，不含活动日志"),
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
    pub fn actionable(&self) -> bool {
        self.action != Action::Inspect
            && (self.action != Action::Admin || commands::trusted(HELPER))
    }
    pub fn describe(&self) -> String {
        let (code, why) = self.rule.info();
        let risk = match self.action {
            Action::Files { .. } if self.rule == Thumbnail => "低风险 · 系统回收站",
            Action::Files { .. } => "手动 · 系统回收站",
            Action::Admin => "需管理员授权 · 不可恢复",
            Action::Tool => "高风险 · 不可恢复",
            Action::Inspect => "只读",
        };
        let amount = self
            .bytes
            .map(|b| format!("{b} B（已分配）"))
            .unwrap_or_else(|| "大小未知".into());
        format!("{code} · {risk} · {amount}\n{}\n{why}", self.target)
    }
}
#[derive(Default)]
pub struct Inventory {
    pub candidates: Vec<Candidate>,
    pub notes: Vec<String>,
}
impl Inventory {
    fn normalize(&mut self) {
        self.candidates
            .sort_by(|a, b| (a.rule, &a.target).cmp(&(b.rule, &b.target)));
        self.candidates.dedup();
        self.notes.sort();
        self.notes.dedup();
    }
}
pub fn user_files(project: Option<&Path>, protected: &[PathBuf], stop: &AtomicBool) -> Inventory {
    let mut result = Inventory::default();
    cache::discover(project, now(), protected, stop, &mut result);
    result.normalize();
    result
}
pub fn discover(project: Option<&Path>, protected: &[PathBuf], stop: &AtomicBool) -> Inventory {
    let mut result = Inventory::default();
    let time = now();
    cache::discover(project, time, protected, stop, &mut result);
    for rule in [Font, Apt, Journal] {
        if stop.load(Ordering::Relaxed) {
            return Inventory::default();
        }
        match system::inspect(rule, time, protected) {
            Ok(Some(item)) => result.candidates.push(item),
            Ok(None) => {}
            Err(e) => result.notes.push(format!("{}: {e}", rule.info().0)),
        }
    }
    commands::discover(&commands::Local, stop, &mut result);
    if result.candidates.iter().any(|i| i.action == Action::Admin) && !commands::trusted(HELPER) {
        result
            .notes
            .push(format!("管理员操作仅预览：未安装可信助手 {HELPER}"));
    }
    result.normalize();
    result
}

pub enum Prepared {
    Files(CleanupPlan),
    External(String),
}
/// Only called for the single row confirmed in the UI. No unattended execution.
pub fn execute(
    item: Candidate,
    protected: &[PathBuf],
    stop: &AtomicBool,
) -> Result<Prepared, String> {
    if stop.load(Ordering::Acquire) {
        return Err("已取消".into());
    }
    match &item.action {
        Action::Inspect => Err("此项只供检查".into()),
        Action::Files { .. } => cache::prepare(&item, protected, stop).map(Prepared::Files),
        Action::Tool => commands::execute(&commands::Local, &item, stop).map(Prepared::External),
        Action::Admin => {
            if matches!(item.rule, Font | Apt | Journal)
                && system::inspect(item.rule, now(), protected)?.as_ref() != Some(&item)
            {
                return Err("预览范围已变化".into());
            }
            if item.rule == Snap {
                commands::recheck(&commands::Local, &item, stop)?
            }
            if stop.load(Ordering::Acquire) {
                return Err("已取消".into());
            }
            commands::authorize(&item).map(Prepared::External)
        }
    }
}
pub use cache::check_browser;
pub(crate) use cache::scheduled_thumbnails;
#[cfg(test)]
mod tests;
