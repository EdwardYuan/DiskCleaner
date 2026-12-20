mod chart;
mod clean;
mod history;
mod model;
mod settings;
mod special;
mod trash;
use diskcleaner_core::{
    ScanRequest, Snapshot, Status,
    i18n::{self, Lang, t},
    trf,
};
use diskcleaner_linux::{Scanner, mounts};
use gtk4::{
    self as gtk,
    Orientation::{Horizontal, Vertical},
    gio, glib,
    prelude::*,
};
use model::{Query, View, bytes};
use settings::{Preferences, Theme};
use std::{
    cell::RefCell,
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Sender},
    },
    thread,
    time::Duration,
};

const PAGE: usize = 50;
const KINDS: [&str; 6] = ["视频", "音频", "图片", "文档", "压缩包", "未知"];
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowAction {
    Open,
    OpenParent,
    CopyPath,
    Properties,
    Protect,
    AddCleanup,
}
impl RowAction {
    fn label(self) -> &'static str {
        match self {
            Self::Open => t("打开", "Open"),
            Self::OpenParent => t("打开所在目录", "Open containing folder"),
            Self::CopyPath => t("复制路径", "Copy path"),
            Self::Properties => t("属性", "Properties"),
            Self::Protect => t("保护此路径", "Protect this path"),
            Self::AddCleanup => t("加入待清理", "Add to cleanup"),
        }
    }
}
#[derive(Clone, Default)]
enum Note {
    #[default]
    Empty,
    Scan {
        partial: bool,
        errors: usize,
        skipped: u64,
    },
    Duplicates {
        groups: usize,
        shared: usize,
        unreadable: usize,
    },
}
impl Note {
    fn text(&self) -> String {
        match self {
            Self::Empty => String::new(),
            Self::Scan {
                partial,
                errors,
                skipped,
            } => trf!(
                "{} · {} 个错误 · 跳过 {} 项",
                "{} · {} errors · {} skipped",
                if *partial {
                    t("部分完成", "Partially complete")
                } else {
                    t("扫描完成", "Scan complete")
                },
                errors,
                skipped
            ),
            Self::Duplicates {
                groups,
                shared,
                unreadable,
            } => {
                let base = trf!(
                    "{} 组重复文件 · {} 项无法核实",
                    "{} duplicate groups · {} unverifiable items",
                    groups,
                    unreadable
                );
                if *shared > 0 {
                    trf!(
                        "{} · {} 组共享 extent（删除不释放空间）",
                        "{} · {} shared-extent groups (deleting frees nothing)",
                        base,
                        shared
                    )
                } else {
                    base
                }
            }
        }
    }
}
#[derive(Clone)]
struct VolumeEntry {
    path: PathBuf,
    filesystem: String,
    capacity: Option<(u128, u128)>,
}
impl VolumeEntry {
    fn title(&self) -> String {
        let capacity = self
            .capacity
            .map(|(available, total)| {
                trf!(
                    "{} 可用 / {}",
                    "{} available / {}",
                    bytes(available),
                    bytes(total)
                )
            })
            .unwrap_or_else(|| t("容量未知", "Capacity unknown").into());
        let note = if self.filesystem == "btrfs" {
            t(
                "\nbtrfs：已分配为压缩后占用；reflink/快照共享 extent 未去重，总量可能偏大",
                "\nbtrfs: allocated is compressed on-disk usage; reflink/snapshot shared extents are not deduplicated, totals may be overstated",
            )
        } else {
            ""
        };
        format!(
            "{}  ·  {}\n{}{}",
            self.path.display(),
            self.filesystem,
            capacity,
            note
        )
    }
}
#[derive(Clone, Default)]
enum SummaryState {
    #[default]
    Initial,
    Path(PathBuf),
    Cancelled,
    Failed,
    FilterError,
}
enum Event {
    SaveSnapshot,
    History,
    Schedule,
    Records(Vec<diskcleaner_linux::history::Summary>),
    Notice(String),
    TimerStatus(String),
    Metadata(u64, Box<diskcleaner_linux::history::Context>),
    InspectSpecial,
    Inventory(u64, diskcleaner_linux::special::Inventory),
    SpecialRun(u64, diskcleaner_linux::special::Candidate),
    SpecialGoMod(u64, Vec<diskcleaner_linux::special::Candidate>),
    SpecialFlatpak(u64, Vec<diskcleaner_linux::special::Candidate>),
    AddMatches,
    Find,
    Found(u64, diskcleaner_linux::duplicates::Duplicates),
    Show(bool),
    Review(u64, std::collections::BTreeSet<usize>, bool),
    Execute(u64, Box<diskcleaner_linux::cleanup::CleanupPlan>),
    Restore(usize),
    Completed(String, Vec<trash::Receipt>, Option<usize>),
    Volume(VolumeEntry),
    Scan(PathBuf),
    Progress(u64, usize),
    Done(u64, Result<Arc<Snapshot>, String>, bool, usize, u64),
    Ready(u64, Box<View>),
    Enter(usize),
    Select(usize),
    Page(usize),
    Filter,
    Mode,
    Cancel,
    Action(u64, RowAction, usize),
}
struct Ui {
    expr: gtk::Entry,
    special: gtk::ComboBoxText,
    basket: clean::Basket,
    volume: Rc<RefCell<Option<PathBuf>>>,
    volumes: Vec<VolumeEntry>,
    win: gtk::ApplicationWindow,
    add: gtk::Button,
    volume_hint: gtk::Label,
    scan_volume: gtk::Button,
    special_button: gtk::Button,
    save_button: gtk::Button,
    history_button: gtk::Button,
    schedule_button: gtk::Button,
    lang_label: gtk::Label,
    lang_combo: gtk::ComboBoxText,
    theme_label: gtk::Label,
    theme_combo: gtk::ComboBoxText,
    prefs: Preferences,
    system_dark: bool,
    side: gtk::Box,
    status: gtk::Label,
    summary: gtk::Label,
    summary_state: SummaryState,
    cancel: gtk::Button,
    crumbs: gtk::Box,
    kind: gtk::ComboBoxText,
    ext: gtk::ComboBoxText,
    metric: gtk::ComboBoxText,
    mode: gtk::ComboBoxText,
    apply: gtk::Button,
    add_matches: gtk::Button,
    find: gtk::Button,
    basket_button: gtk::Button,
    restore_button: gtk::Button,
    canvas: gtk::DrawingArea,
    rows: gtk::ListBox,
    pages: gtk::Box,
    detail: gtk::Label,
    body: gtk::Paned,
    tx: Sender<Event>,
    version: u64,
    stop: Arc<AtomicBool>,
    source: Option<Arc<Snapshot>>,
    view: Option<Arc<View>>,
    metadata: Option<diskcleaner_linux::history::Context>,
    tiles: Vec<chart::Tile>,
    selected: Option<usize>,
    page: usize,
    note: Note,
    scope: usize,
    extensions: Vec<std::ffi::OsString>,
    updating: bool,
}
fn kind_labels() -> Vec<&'static str> {
    vec![
        t("全部类别", "All categories"),
        t("视频", "Video"),
        t("音频", "Audio"),
        t("图片", "Image"),
        t("文档", "Document"),
        t("压缩包", "Archive"),
        t("未知", "Unknown"),
    ]
}
fn metric_labels() -> Vec<&'static str> {
    vec![
        t("已分配空间", "Allocated space"),
        t("逻辑大小", "Logical size"),
    ]
}
fn mode_labels() -> Vec<&'static str> {
    vec![
        t("层级矩形图", "Cushion treemap"),
        t("矩形树图", "Treemap"),
        t("旭日图", "Sunburst"),
        t("仅列表", "List only"),
    ]
}
fn special_labels() -> Vec<&'static str> {
    vec![
        t("所有项目", "All items"),
        t("重复文件", "Duplicates"),
        t("空目录", "Empty directories"),
    ]
}
fn theme_labels() -> Vec<&'static str> {
    vec![
        t("跟随系统", "Follow system"),
        t("浅色", "Light"),
        t("深色", "Dark"),
    ]
}
fn set_combo(c: &gtk::ComboBoxText, names: &[&str]) {
    let active = c.active();
    c.remove_all();
    for n in names {
        c.append_text(n);
    }
    if let Some(index) = active {
        c.set_active(Some(index));
    }
}
fn label(s: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(s));
    l.set_xalign(0.);
    l.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    l
}
fn button(s: &str, f: impl Fn() + 'static) -> gtk::Button {
    let b = gtk::Button::with_label(s);
    b.connect_clicked(move |_| f());
    b
}
fn combo(names: &[&str]) -> gtk::ComboBoxText {
    let c = gtk::ComboBoxText::new();
    for n in names {
        c.append_text(n)
    }
    c.set_active(Some(0));
    c
}
fn clear(b: &gtk::Box) {
    while let Some(w) = b.first_child() {
        b.remove(&w)
    }
}
fn scroll(child: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    gtk::ScrolledWindow::builder()
        .child(child)
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build()
}
fn emit(tx: &Sender<Event>, e: Event) {
    let _ = tx.send(e);
}
impl Ui {
    fn new(app: &gtk::Application, tx: Sender<Event>) -> Self {
        let prefs = settings::load();
        let system_dark = settings::system_prefers_dark();
        i18n::set_language(prefs.language);
        settings::apply_theme(prefs.theme, system_dark);
        let win = gtk::ApplicationWindow::builder()
            .application(app)
            .title("DiskCleaner")
            .default_width(1160)
            .default_height(720)
            .build();
        let outer = gtk::Box::new(Horizontal, 14);
        for (edge, value) in [
            ("margin-top", 14),
            ("margin-bottom", 14),
            ("margin-start", 14),
            ("margin-end", 14),
        ] {
            outer.set_property(edge, value)
        }
        win.set_child(Some(&outer));
        let left = gtk::Box::new(Vertical, 10);
        left.set_width_request(200);
        outer.append(&left);
        let title = label("DiskCleaner");
        title.add_css_class("title-1");
        left.append(&title);
        let sender = tx.clone();
        let weak = win.downgrade();
        let pending = Rc::new(RefCell::new(None::<gtk::FileChooserNative>));
        let add_button = button(t("＋  添加目录", "＋  Add folder"), move || {
            if pending.borrow().is_some() {
                return;
            }
            let Some(win) = weak.upgrade() else { return };
            let dialog = gtk::FileChooserNative::new(
                Some(t("选择扫描目录", "Choose folder to scan")),
                Some(&win),
                gtk::FileChooserAction::SelectFolder,
                Some(t("扫描", "Scan")),
                Some(t("取消", "Cancel")),
            );
            let sender = sender.clone();
            let holder = Rc::downgrade(&pending);
            dialog.connect_response(move |d, r| {
                if let Some(slot) = holder.upgrade() {
                    slot.take();
                }
                if r == gtk::ResponseType::Accept
                    && let Some(p) = d.file().and_then(|f| f.path())
                {
                    emit(&sender, Event::Scan(p))
                }
                d.destroy()
            });
            dialog.show();
            pending.replace(Some(dialog));
        });
        add_button.add_css_class("suggested-action");
        left.append(&add_button);
        let volume_hint = label(t("挂载卷 · 选择后扫描", "Volumes · select then scan"));
        left.append(&volume_hint);
        let side = gtk::Box::new(Vertical, 6);
        left.append(&scroll(&side));
        let sender = tx.clone();
        let volume = Rc::new(RefCell::new(None));
        let chosen = volume.clone();
        let scan_volume = button(t("扫描所选卷", "Scan selected volume"), move || {
            if let Some(p) = chosen.borrow().clone() {
                emit(&sender, Event::Scan(p))
            }
        });
        left.append(&scan_volume);
        let sender = tx.clone();
        let special_button = button(t("Linux 专项清理", "Linux cleanup"), move || {
            emit(&sender, Event::InspectSpecial)
        });
        left.append(&special_button);
        let sender = tx.clone();
        let save_button = button(t("保存当前快照", "Save snapshot"), move || {
            emit(&sender, Event::SaveSnapshot)
        });
        left.append(&save_button);
        let sender = tx.clone();
        let history_button = button(t("历史与报告", "History & reports"), move || {
            emit(&sender, Event::History)
        });
        left.append(&history_button);
        let sender = tx.clone();
        let schedule_button = button(t("定时任务", "Schedule"), move || {
            emit(&sender, Event::Schedule)
        });
        left.append(&schedule_button);
        left.append(&gtk::Separator::new(Horizontal));
        let lang_label = label(t("语言", "Language"));
        let lang_combo = combo(&["中文", "English"]);
        lang_combo.set_active(Some(match prefs.language {
            Lang::Zh => 0,
            Lang::En => 1,
        }));
        let theme_label = label(t("主题", "Theme"));
        let theme_combo = combo(&theme_labels());
        theme_combo.set_active(Some(match prefs.theme {
            Theme::System => 0,
            Theme::Light => 1,
            Theme::Dark => 2,
        }));
        for (name, control) in [(&lang_label, &lang_combo), (&theme_label, &theme_combo)] {
            let row = gtk::Box::new(Horizontal, 6);
            name.set_hexpand(true);
            row.append(name);
            row.append(control);
            left.append(&row);
        }
        outer.append(&gtk::Separator::new(Vertical));
        let main = gtk::Box::new(Vertical, 10);
        main.set_hexpand(true);
        outer.append(&main);
        let top = gtk::Box::new(Horizontal, 8);
        main.append(&top);
        let summary = label(t("选择一个目录或挂载卷", "Select a folder or volume"));
        summary.set_hexpand(true);
        summary.add_css_class("title-2");
        top.append(&summary);
        let sender = tx.clone();
        let cancel = button(t("取消", "Cancel"), move || emit(&sender, Event::Cancel));
        cancel.set_visible(false);
        top.append(&cancel);
        let filters = gtk::Box::new(Horizontal, 8);
        main.append(&filters);
        let kind = combo(&kind_labels());
        let ext = combo(&[t("全部扩展名", "All extensions")]);
        let metric = combo(&metric_labels());
        let mode = combo(&mode_labels());
        for c in [&kind, &ext, &metric, &mode] {
            filters.append(c)
        }
        let tools = gtk::Box::new(Horizontal, 6);
        main.append(&tools);
        let expr = gtk::Entry::builder()
            .hexpand(true)
            .placeholder_text(t(
                "高级筛选：glob=*.mp4;size=1024..",
                "Filter: glob=*.mp4;size=1024..",
            ))
            .build();
        expr.set_tooltip_text(Some(t(
            "name=包含文字；glob=通配符；re=正则；size=字节下限..上限；mtime、atime=Unix 秒区间。用英文分号组合，回车应用。",
            "name=substring; glob=wildcard; re=regex; size=byte min..max; mtime, atime=Unix-second range. Combine with semicolons and press Enter.",
        )));
        let sender = tx.clone();
        expr.connect_activate(move |_| emit(&sender, Event::Filter));
        tools.append(&expr);
        let sender = tx.clone();
        let apply = button(t("应用", "Apply"), move || emit(&sender, Event::Filter));
        tools.append(&apply);
        let special = combo(&special_labels());
        tools.append(&special);
        let sender = tx.clone();
        let add_matches = button(t("加入匹配项", "Add matches"), move || {
            emit(&sender, Event::AddMatches)
        });
        tools.append(&add_matches);
        let sender = tx.clone();
        let find = button(t("查重", "Find duplicates"), move || {
            emit(&sender, Event::Find)
        });
        tools.append(&find);
        let sender = tx.clone();
        let basket_button = button(t("待清理", "Cleanup list"), move || {
            emit(&sender, Event::Show(false))
        });
        tools.append(&basket_button);
        let sender = tx.clone();
        let restore_button = button(t("恢复", "Restore"), move || {
            emit(&sender, Event::Show(true))
        });
        tools.append(&restore_button);
        let crumbs = gtk::Box::new(Horizontal, 3);
        let trail = gtk::ScrolledWindow::builder()
            .child(&crumbs)
            .min_content_height(44)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .build();
        main.append(&trail);
        let body = gtk::Paned::new(Horizontal);
        main.append(&body);
        body.set_vexpand(true);
        body.set_position(510);
        let canvas = gtk::DrawingArea::new();
        canvas.set_hexpand(true);
        canvas.set_has_tooltip(true);
        body.set_start_child(Some(&canvas));
        let list = gtk::Box::new(Vertical, 6);
        body.set_end_child(Some(&list));
        let rows = gtk::ListBox::new();
        rows.add_css_class("boxed-list");
        list.append(&scroll(&rows));
        let pages = gtk::Box::new(Horizontal, 6);
        list.append(&pages);
        let detail = label(t(
            "单击图表进入目录 · 双击列表展开 · 右键查看更多操作",
            "Click chart to enter · double-click list to open · right-click for actions",
        ));
        main.append(&detail);
        let status = label(t("尚未扫描", "Not scanned yet"));
        status.add_css_class("dim-label");
        main.append(&status);
        body.set_visible(false);
        let hint = gtk::Image::from_icon_name("drive-harddisk-symbolic");
        hint.set_pixel_size(76);
        hint.set_vexpand(true);
        hint.add_css_class("dim-label");
        main.append(&hint);
        body.bind_property("visible", &hint, "visible")
            .invert_boolean()
            .sync_create()
            .build();
        Self {
            expr,
            special,
            basket: Default::default(),
            volume,
            volumes: vec![],
            win,
            add: add_button,
            volume_hint,
            scan_volume,
            special_button,
            save_button,
            history_button,
            schedule_button,
            lang_label,
            lang_combo,
            theme_label,
            theme_combo,
            prefs,
            system_dark,
            side,
            status,
            summary,
            summary_state: SummaryState::Initial,
            cancel,
            crumbs,
            kind,
            ext,
            metric,
            mode,
            apply,
            add_matches,
            find,
            basket_button,
            restore_button,
            canvas,
            rows,
            pages,
            detail,
            body,
            tx,
            version: 0,
            stop: Arc::default(),
            source: None,
            view: None,
            metadata: None,
            tiles: vec![],
            selected: None,
            page: 0,
            note: Note::Empty,
            scope: 0,
            extensions: vec![],
            updating: false,
        }
    }
    fn invalidate(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.stop = Arc::default();
        self.version += 1;
    }
    fn append_volume(&self, entry: VolumeEntry) {
        let b = gtk::ToggleButton::new();
        if let Some(first) = self.side.first_child() {
            b.set_group(first.downcast_ref::<gtk::ToggleButton>())
        }
        let title = entry.title();
        let text = label(&title);
        text.set_max_width_chars(20);
        b.set_child(Some(&text));
        b.set_tooltip_text(Some(&title));
        let chosen = self.volume.clone();
        let path = entry.path.clone();
        b.connect_toggled(move |b| {
            if b.is_active() {
                chosen.replace(Some(path.clone()));
            }
        });
        self.side.append(&b);
        let selected = self.volume.borrow().clone();
        if selected.as_ref() == Some(&entry.path) {
            b.set_active(true);
        } else if selected.is_none() && self.side.first_child().as_ref() == Some(b.upcast_ref()) {
            self.volume.replace(Some(entry.path.clone()));
            b.set_active(true);
        }
    }
    fn retranslate(&mut self) {
        self.updating = true;
        self.add.set_label(t("＋  添加目录", "＋  Add folder"));
        self.volume_hint
            .set_text(t("挂载卷 · 选择后扫描", "Volumes · select then scan"));
        self.scan_volume
            .set_label(t("扫描所选卷", "Scan selected volume"));
        self.special_button
            .set_label(t("Linux 专项清理", "Linux cleanup"));
        self.save_button
            .set_label(t("保存当前快照", "Save snapshot"));
        self.history_button
            .set_label(t("历史与报告", "History & reports"));
        self.schedule_button.set_label(t("定时任务", "Schedule"));
        self.lang_label.set_text(t("语言", "Language"));
        self.theme_label.set_text(t("主题", "Theme"));
        self.lang_combo.set_active(Some(match self.prefs.language {
            Lang::Zh => 0,
            Lang::En => 1,
        }));
        set_combo(&self.theme_combo, &theme_labels());
        self.theme_combo.set_active(Some(match self.prefs.theme {
            Theme::System => 0,
            Theme::Light => 1,
            Theme::Dark => 2,
        }));
        self.cancel.set_label(t("取消", "Cancel"));
        set_combo(&self.kind, &kind_labels());
        let ext_active = self.ext.active();
        self.ext.remove_all();
        self.ext.append_text(t("全部扩展名", "All extensions"));
        for e in &self.extensions {
            self.ext.append_text(&if e.is_empty() {
                t("无扩展名", "No extension").to_string()
            } else {
                e.to_string_lossy().into_owned()
            });
        }
        self.ext.set_active(Some(ext_active.unwrap_or(0)));
        set_combo(&self.metric, &metric_labels());
        self.metric.set_tooltip_text(Some(t(
            "已分配 = 磁盘占用；btrfs 压缩文件为压缩后占用；同一 inode 只计一次并按最小路径归并；reflink 与快照共享 extent 尚未去重，总量可能偏大。逻辑大小按路径累加。",
            "Allocated = on-disk usage; for btrfs compressed files it is the compressed size; each inode is counted once under the smallest path; reflink and snapshot shared extents are not deduplicated, so totals may be overstated. Logical size counts every path.",
        )));
        set_combo(&self.mode, &mode_labels());
        self.expr.set_placeholder_text(Some(t(
            "高级筛选：glob=*.mp4;size=1024..",
            "Filter: glob=*.mp4;size=1024..",
        )));
        self.expr.set_tooltip_text(Some(t(
            "name=包含文字；glob=通配符；re=正则；size=字节下限..上限；mtime、atime=Unix 秒区间。用英文分号组合，回车应用。",
            "name=substring; glob=wildcard; re=regex; size=byte min..max; mtime, atime=Unix-second range. Combine with semicolons and press Enter.",
        )));
        self.apply.set_label(t("应用", "Apply"));
        set_combo(&self.special, &special_labels());
        self.add_matches.set_label(t("加入匹配项", "Add matches"));
        self.find.set_label(t("查重", "Find duplicates"));
        self.basket_button.set_label(t("待清理", "Cleanup list"));
        self.restore_button.set_label(t("恢复", "Restore"));
        clear(&self.side);
        for volume in self.volumes.clone() {
            self.append_volume(volume);
        }
        match &self.summary_state {
            SummaryState::Initial => {
                self.summary
                    .set_text(t("选择一个目录或挂载卷", "Select a folder or volume"));
            }
            SummaryState::Path(path) => self.summary.set_text(&path.display().to_string()),
            SummaryState::Cancelled => {
                self.summary.set_text(t("已取消", "Cancelled"));
            }
            SummaryState::Failed => {
                self.summary.set_text(t("扫描失败", "Scan failed"));
            }
            SummaryState::FilterError => {
                self.summary.set_text(t("筛选条件无效", "Invalid filter"));
            }
        }
        if self.view.is_some() {
            self.render();
        } else {
            self.detail.set_text(t(
                "单击图表进入目录 · 双击列表展开 · 右键查看更多操作",
                "Click chart to enter · double-click list to open · right-click for actions",
            ));
            if matches!(self.summary_state, SummaryState::Initial)
                && self.source.is_none()
                && !self.cancel.is_visible()
            {
                self.status.set_text(t("尚未扫描", "Not scanned yet"));
            } else if matches!(self.summary_state, SummaryState::Cancelled) {
                self.status.set_text(t("已取消", "Cancelled"));
            }
        }
        self.updating = false;
    }
    fn change_language(&mut self, active: Option<u32>) {
        let lang = if active == Some(1) {
            Lang::En
        } else {
            Lang::Zh
        };
        if lang == self.prefs.language {
            return;
        }
        self.prefs.language = lang;
        i18n::set_language(lang);
        let saved = self.prefs.save();
        self.retranslate();
        if let Err(e) = saved {
            self.status
                .set_text(&trf!("无法保存设置：{}", "Could not save settings: {}", e));
        }
    }
    fn change_theme(&mut self, active: Option<u32>) {
        let theme = match active {
            Some(1) => Theme::Light,
            Some(2) => Theme::Dark,
            _ => Theme::System,
        };
        if theme == self.prefs.theme {
            return;
        }
        self.prefs.theme = theme;
        settings::apply_theme(theme, self.system_dark);
        if let Err(e) = self.prefs.save() {
            self.status
                .set_text(&trf!("无法保存设置：{}", "Could not save settings: {}", e));
        }
    }
    fn scan(&mut self, path: PathBuf) {
        self.invalidate();
        self.basket.revision += 1;
        self.basket.selected.clear();
        self.basket.groups = Default::default();
        self.basket.checked = false;
        self.basket.ids = Default::default();
        self.expr.set_text("");
        self.expr.set_sensitive(true);
        self.kind.set_sensitive(true);
        self.ext.set_sensitive(true);
        self.special.set_active(Some(0));
        self.source = None;
        self.metadata = None;
        self.view = None;
        self.selected = None;
        self.tiles.clear();
        clear(&self.crumbs);
        self.body.set_visible(false);
        self.cancel.set_visible(true);
        self.summary_state = SummaryState::Path(path.clone());
        self.note = Note::Empty;
        self.summary.set_text(&path.display().to_string());
        self.status.set_tooltip_text(None);
        self.status.set_text(t("正在扫描…", "Scanning…"));
        self.detail.set_text("");
        self.kind.set_active(Some(0));
        self.ext.remove_all();
        self.ext.append_text(t("全部扩展名", "All extensions"));
        self.ext.set_active(Some(0));
        self.extensions.clear();
        let (tx, ver, cancel) = (self.tx.clone(), self.version, self.stop.clone());
        thread::spawn(move || {
            let req = ScanRequest {
                roots: vec![path],
                ..Default::default()
            };
            let result = Scanner::default().scan(req.clone(), &cancel, |p| {
                emit(&tx, Event::Progress(ver, p.visited))
            });
            emit(
                &tx,
                Event::Metadata(
                    ver,
                    Box::new(diskcleaner_linux::history::Context::capture(&req, &result)),
                ),
            );
            let partial = result.status == Status::Partial;
            let errors = result.errors.len();
            let skipped = result.skipped.values().sum::<u64>();
            let data = result.snapshot.map(Arc::new).ok_or_else(|| {
                trf!(
                    "无法扫描：{:?} {:?}",
                    "Scan failed: {:?} {:?}",
                    result.errors.first(),
                    result.skipped
                )
            });
            emit(&tx, Event::Done(ver, data, partial, errors, skipped))
        });
    }
    fn query(&mut self) {
        let Some(snap) = self.source.clone() else {
            return;
        };
        self.invalidate();
        self.cancel.set_visible(true);
        self.status.set_text(t("正在汇总…", "Summarizing…"));
        let empty_only = self.special.active() == Some(2);
        self.expr.set_sensitive(!empty_only);
        self.kind.set_sensitive(!empty_only);
        self.ext.set_sensitive(!empty_only);
        let filter = if self.expr.text().trim().is_empty() || empty_only {
            None
        } else {
            match diskcleaner_core::Filter::parse(&self.expr.text()) {
                Ok(f) => Some(f),
                Err(e) => {
                    self.cancel.set_visible(false);
                    self.body.set_visible(false);
                    self.view = None;
                    self.status.set_text(&e);
                    self.summary_state = SummaryState::FilterError;
                    self.summary.set_text(t("筛选条件无效", "Invalid filter"));
                    return;
                }
            }
        };
        let q = Query {
            expression: self.expr.text().to_string(),
            filter,
            empty_only,
            duplicates: (self.special.active() == Some(1)).then(|| self.basket.ids.clone()),
            scope: self.scope,
            logical: self.metric.active() == Some(1),
            kind: self
                .kind
                .active()
                .and_then(|n| n.checked_sub(1))
                .and_then(|i| KINDS.get(i as usize))
                .map(|kind| (*kind).to_string()),
            ext: self
                .ext
                .active()
                .and_then(|i| i.checked_sub(1))
                .and_then(|i| self.extensions.get(i as usize).cloned()),
        };
        let (tx, ver, stop) = (self.tx.clone(), self.version, self.stop.clone());
        thread::spawn(move || {
            if let Some(v) = View::build(snap, q, &stop) {
                emit(&tx, Event::Ready(ver, Box::new(v)))
            }
        });
    }
    fn render(&mut self) {
        let Some(v) = &self.view else { return };
        let scope = v.q.scope;
        self.summary.set_text(&trf!(
            "{}   ·   {} 个文件",
            "{}   ·   {} files",
            bytes(v.size(scope)),
            v.data.total.files
        ));
        self.summary
            .set_tooltip_text(Some(&format!("{} B", v.size(scope))));
        let btrfs = if v.snap.uses_btrfs() {
            t(
                " · btrfs 卷：压缩占用已计，共享 extent 未去重（总量可能偏大）",
                " · btrfs volume: compressed usage counted, shared extents not deduplicated (totals may be high)",
            )
        } else {
            ""
        };
        self.status.set_text(&trf!(
            "{} · 目录开销 {}（另计）{}",
            "{} · directory overhead {} (separate){}",
            self.note.text(),
            bytes(v.data.total.directory_bytes),
            btrfs
        ));
        self.body.set_visible(true);
        self.canvas.set_visible(self.mode.active() != Some(3));
        self.tiles.clear();
        self.canvas.queue_draw();
        clear(&self.crumbs);
        let mut chain = vec![scope];
        while let Some(p) = v.snap.nodes()[*chain.last().unwrap()].parent {
            chain.push(p)
        }
        for &i in chain.iter().rev() {
            let tx = self.tx.clone();
            let name = v.name(i);
            if i != 0 {
                self.crumbs.append(&label("›"));
            }
            let b = button("", move || emit(&tx, Event::Enter(i)));
            let caption = label(&name);
            caption.set_max_width_chars(32);
            b.set_child(Some(&caption));
            b.set_tooltip_text(Some(&name));
            b.add_css_class("flat");
            self.crumbs.append(&b);
        }
        while let Some(row) = self.rows.first_child() {
            self.rows.remove(&row)
        }
        let items = &v.children[scope];
        let start = self.page * PAGE;
        for &i in items.iter().skip(start).take(PAGE) {
            let line = gtk::Box::new(Horizontal, 8);
            let icon = if v.snap.nodes()[i].directory {
                "folder-symbolic"
            } else {
                "text-x-generic-symbolic"
            };
            line.append(&gtk::Image::from_icon_name(icon));
            let desc =
                if let Some(&(group, shared)) = self.basket.ids.get(&v.snap.nodes()[i].identity) {
                    if shared {
                        trf!("[共享副本 {}] {}", "[shared copy {}] {}", group, v.name(i))
                    } else {
                        trf!(
                            "[重复组 {}] {}",
                            "[duplicate group {}] {}",
                            group,
                            v.name(i)
                        )
                    }
                } else {
                    v.name(i)
                };
            let name = label(&desc);
            name.set_width_chars(8);
            name.set_hexpand(true);
            line.append(&name);
            line.append(&gtk::Label::new(Some(&bytes(v.size(i)))));
            let tx = self.tx.clone();
            let menu = gtk::MenuButton::new();
            menu.set_icon_name("view-more-symbolic");
            menu.set_popover(Some(&actions(tx, self.version, i)));
            line.append(&menu);
            line.set_tooltip_text(Some(&v.info(i)));
            self.rows.append(&line);
        }
        clear(&self.pages);
        let tx = self.tx.clone();
        let page = self.page;
        let prev = button(t("上一页", "Previous"), move || {
            emit(&tx, Event::Page(page.saturating_sub(1)))
        });
        prev.set_sensitive(page > 0);
        self.pages.append(&prev);
        self.pages.append(&gtk::Label::new(Some(&format!(
            "{} / {}",
            page + 1,
            items.len().div_ceil(PAGE).max(1)
        ))));
        let tx = self.tx.clone();
        let next = button(t("下一页", "Next"), move || {
            emit(&tx, Event::Page(page + 1))
        });
        next.set_sensitive(start + PAGE < items.len());
        self.pages.append(&next);
        self.detail.set_text(if items.is_empty() {
            t(
                "当前范围没有可显示的项目",
                "No items to display in this scope",
            )
        } else if v.size(scope) == 0 {
            t(
                "当前口径合计为零，请查看列表或切换大小口径",
                "The total for this metric is zero; check the list or switch the size metric",
            )
        } else {
            t(
                "单击图表进入目录 · 双击列表展开 · 右键查看更多操作",
                "Click chart to enter · double-click list to open · right-click for actions",
            )
        });
        if let Some(i) = self.selected {
            self.select(i)
        }
    }
    fn select(&mut self, i: usize) {
        let Some(v) = &self.view else { return };
        if i >= v.snap.nodes().len() {
            return;
        }
        self.selected = Some(i);
        let info = v.info(i);
        self.detail.set_text(&info.replace('\n', " · "));
        self.detail.set_tooltip_text(Some(&info));
        self.canvas.queue_draw();
        if let Some(pos) = v.children[v.q.scope]
            .iter()
            .skip(self.page * PAGE)
            .take(PAGE)
            .position(|&x| x == i)
        {
            self.rows
                .select_row(self.rows.row_at_index(pos as i32).as_ref())
        }
    }
    fn handle(&mut self, e: Event) {
        if self.basket.busy
            && !matches!(e, Event::Completed(..) | Event::Cancel | Event::Volume(..))
        {
            return;
        }
        match e {
            Event::Metadata(ver, ctx) if ver == self.version => self.metadata = Some(*ctx),
            Event::SaveSnapshot => self.save_snapshot(),
            Event::History => self.load_history(),
            Event::Records(records) => self.history_dialog(records),
            Event::Schedule => {
                if let Some(reason) = diskcleaner_linux::schedule::unavailable_reason() {
                    self.message(t("定时任务不可用", "Schedule unavailable"), reason);
                } else {
                    self.timer_status();
                }
            }
            Event::TimerStatus(status) => self.timer_dialog(&status),
            Event::Notice(text) => {
                if !self.cancel.is_visible() {
                    self.status
                        .set_text(text.lines().next().unwrap_or_default())
                }
                self.message("DiskCleaner", &text)
            }
            Event::AddMatches => {
                if let Some(v) = &self.view
                    && v.q.filtered()
                {
                    self.handle(Event::Action(
                        self.version,
                        RowAction::AddCleanup,
                        v.q.scope,
                    ));
                } else {
                    self.status.set_text(t(
                        "请先应用筛选条件，再加入匹配项",
                        "Apply a filter before adding matches",
                    ))
                }
            }
            Event::InspectSpecial => self.inspect_special(),
            Event::Inventory(ver, inventory) if ver == self.version => {
                self.cancel.set_visible(false);
                self.status
                    .set_text(t("专项检查完成", "Local cleanup scan complete"));
                self.render();
                self.show_special(inventory)
            }
            Event::SpecialRun(rev, item) if rev == self.basket.revision => self.run_special(item),
            Event::SpecialGoMod(rev, items) if rev == self.basket.revision => self.run_gomod(items),
            Event::SpecialFlatpak(rev, items) if rev == self.basket.revision => {
                self.run_flatpak(items)
            }
            Event::Find => self.find_duplicates(),
            Event::Found(ver, d) if ver == self.version => self.found(d),
            Event::Show(restore) => self.review(restore),
            Event::Review(rev, items, preview) if rev == self.basket.revision => {
                self.basket.selected = items;
                self.basket.revision += 1;
                self.status.set_text(&trf!(
                    "清单已保存：{} 项",
                    "Cleanup list saved: {} items",
                    self.basket.selected.len()
                ));
                if preview {
                    self.preview()
                }
            }
            Event::Execute(rev, plan) if rev == self.basket.revision => self.execute(*plan),
            Event::Restore(i) => self.restore(i),
            Event::Completed(text, receipts, restored) => {
                self.basket.busy = false;
                self.cancel.set_visible(false);
                self.basket.receipts.extend(receipts);
                if let Some(i) = restored {
                    self.basket.receipts.remove(i);
                }
                if let Some(s) = &self.source {
                    self.scan(s.path(0))
                }
                self.message(t("操作结果", "Operation result"), &text)
            }
            Event::Volume(entry) => {
                self.volumes.push(entry.clone());
                self.append_volume(entry);
            }
            Event::Scan(p) => self.scan(p),
            Event::Progress(ver, n) if ver == self.version => self.status.set_text(&trf!(
                "扫描中 · 已访问 {} 项",
                "Scanning · {} items visited",
                n
            )),
            Event::Done(ver, r, partial, errors, skipped) if ver == self.version => {
                self.note = Note::Scan {
                    partial,
                    errors,
                    skipped,
                };
                self.scope = 0;
                match r {
                    Ok(s) => {
                        self.source = Some(s);
                        self.query()
                    }
                    Err(err) => {
                        self.cancel.set_visible(false);
                        self.status.set_text(&err);
                        self.status.set_tooltip_text(Some(&err));
                        self.summary_state = SummaryState::Failed;
                        self.summary.set_text(t("扫描失败", "Scan failed"))
                    }
                }
            }
            Event::Ready(ver, v) if ver == self.version => {
                if self.extensions.is_empty() && v.q.kind.is_none() && v.q.ext.is_none() {
                    self.extensions = v.data.extensions.keys().cloned().collect();
                    for e in &self.extensions {
                        self.ext.append_text(
                            if e.is_empty() {
                                t("无扩展名", "No extension").to_string()
                            } else {
                                e.to_string_lossy().into_owned()
                            }
                            .as_ref(),
                        )
                    }
                }
                self.cancel.set_visible(false);
                self.view = Some(Arc::from(v));
                self.page = 0;
                self.selected = None;
                self.render()
            }
            Event::Cancel if self.basket.busy => {
                self.stop.store(true, Ordering::Release);
                self.status.set_text(t(
                    "正在停止，已完成项目不会撤销",
                    "Stopping; completed items will not be undone",
                ));
            }
            Event::Cancel => {
                self.invalidate();
                self.cancel.set_visible(false);
                self.status.set_text(t("已取消", "Cancelled"));
                if let Some(v) = &self.view {
                    self.scope = v.q.scope;
                    self.special.set_active(Some(if v.q.empty_only {
                        2
                    } else {
                        u32::from(v.q.duplicates.is_some())
                    }));
                    self.expr.set_text(&v.q.expression);
                    self.expr.set_sensitive(!v.q.empty_only);
                    self.kind.set_sensitive(!v.q.empty_only);
                    self.ext.set_sensitive(!v.q.empty_only);
                    self.metric.set_active(Some(u32::from(v.q.logical)));
                    self.kind.set_active(Some(
                        v.q.kind
                            .as_ref()
                            .and_then(|k| KINDS.iter().position(|s| s == k))
                            .map_or(0, |i| i as u32 + 1),
                    ));
                    self.ext.set_active(Some(
                        v.q.ext
                            .as_ref()
                            .and_then(|e| self.extensions.iter().position(|x| x == e))
                            .map_or(0, |i| i as u32 + 1),
                    ));
                } else {
                    self.summary_state = SummaryState::Cancelled;
                    self.summary.set_text(t("已取消", "Cancelled"))
                }
                self.render();
            }
            Event::Enter(i) => {
                if let Some(v) = &self.view
                    && let Some(n) = v.snap.nodes().get(i)
                {
                    if n.directory {
                        self.scope = i;
                        self.query()
                    } else {
                        self.select(i)
                    }
                }
            }
            Event::Select(i) => self.select(i),
            Event::Page(p) => {
                if self
                    .view
                    .as_ref()
                    .is_none_or(|v| p >= v.children[v.q.scope].len().div_ceil(PAGE))
                {
                    return;
                }
                self.page = p;
                self.selected = None;
                self.render()
            }
            Event::Filter
                if self.special.active() == Some(1)
                    && !self.basket.checked
                    && self.source.is_some() =>
            {
                self.find_duplicates()
            }
            Event::Filter => self.query(),
            Event::Mode => {
                self.canvas.set_visible(self.mode.active() != Some(3));
                self.tiles.clear();
                self.canvas.queue_draw()
            }
            Event::Action(ver, action, i) if ver == self.version => {
                if let Some(v) = &self.view {
                    let path = v.snap.path(i);
                    let file = gio::File::for_path(&path);
                    match action {
                        RowAction::AddCleanup => {
                            if self.cancel.is_visible()
                                || self.expr.text().as_str() != v.q.expression
                            {
                                self.status.set_text(t(
                                    "请先应用筛选并等待汇总完成",
                                    "Apply the filter and wait for summarization to finish",
                                ));
                                return;
                            }
                            let selected = v.selection(i);
                            self.basket.selected.extend(selected);
                            // A checked directory covers its entire subtree. Never show a
                            // separately removable child while an ancestor remains selected.
                            let all = &self.basket.selected;
                            let redundant: Vec<_> = all
                                .iter()
                                .copied()
                                .filter(|&id| {
                                    let mut p = v.snap.nodes()[id].parent;
                                    while let Some(i) = p {
                                        if all.contains(&i) {
                                            return true;
                                        }
                                        p = v.snap.nodes()[i].parent;
                                    }
                                    false
                                })
                                .collect();
                            for id in redundant {
                                self.basket.selected.remove(&id);
                            }
                            self.basket.revision += 1;
                            self.status.set_text(&trf!(
                                "待清理 {} 项 · 点击待清理核对",
                                "Cleanup list: {} items · click Cleanup list to review",
                                self.basket.selected.len()
                            ))
                        }
                        RowAction::Protect => {
                            self.basket.protected.push(path);
                            self.basket.revision += 1;
                            self.status.set_text(t(
                                "本次会话已保护此路径",
                                "Protected this path for this session",
                            ))
                        }

                        RowAction::CopyPath => {
                            self.win.clipboard().set_text(&path.to_string_lossy())
                        }
                        RowAction::Properties => {
                            let u = v.data.usage[i];
                            let dialog = gtk::MessageDialog::builder()
                                .transient_for(&self.win)
                                .modal(true)
                                .buttons(gtk::ButtonsType::Close)
                                .text(path.to_string_lossy())
                                .secondary_text(trf!(
                                    "逻辑大小 {} B\n已分配 {} B\n目录开销 {} B\n文件数 {}",
                                    "Logical size {} B\nAllocated {} B\nDirectory overhead {} B\nFiles {}",
                                    u.logical,
                                    u.allocated,
                                    u.directory_bytes,
                                    u.files
                                ))
                                .build();
                            dialog.connect_response(|d, _| d.close());
                            dialog.present()
                        }
                        RowAction::Open | RowAction::OpenParent => {
                            let target = if action == RowAction::OpenParent {
                                file.parent().unwrap_or(file)
                            } else {
                                file
                            };
                            let status = self.status.clone();
                            gio::AppInfo::launch_default_for_uri_async(
                                &target.uri(),
                                None::<&gio::AppLaunchContext>,
                                None::<&gio::Cancellable>,
                                move |r| {
                                    if let Err(e) = r {
                                        status.set_text(&e.to_string())
                                    }
                                },
                            );
                        }
                    }
                }
            }
            _ => {}
        }
    }
    fn row(&self, index: i32) -> Option<usize> {
        let v = self.view.as_ref()?;
        v.children[v.q.scope]
            .get(self.page * PAGE + index as usize)
            .copied()
    }
}
fn actions(tx: Sender<Event>, ver: u64, id: usize) -> gtk::Popover {
    let pop = gtk::Popover::new();
    let group = gtk::Box::new(Vertical, 2);
    for action in [
        RowAction::Open,
        RowAction::OpenParent,
        RowAction::CopyPath,
        RowAction::Properties,
        RowAction::Protect,
        RowAction::AddCleanup,
    ] {
        let sender = tx.clone();
        let weak = pop.downgrade();
        group.append(&button(action.label(), move || {
            if let Some(p) = weak.upgrade() {
                p.popdown()
            }
            emit(&sender, Event::Action(ver, action, id))
        }))
    }
    pop.set_child(Some(&group));
    pop
}
fn setup(app: &gtk::Application) -> Rc<RefCell<Ui>> {
    let (tx, rx) = mpsc::channel();
    let ui = Rc::new(RefCell::new(Ui::new(app, tx.clone())));
    let u = ui.borrow();
    let weak = Rc::downgrade(&ui);
    u.canvas.set_draw_func(move |_, c, w, h| {
        if let Some(ui) = weak.upgrade() {
            let mut u = ui.borrow_mut();
            let Some(v) = &u.view else { return };
            let tiles = chart::layout(v, u.mode.active().unwrap_or_default(), w.into(), h.into());
            chart::draw(c, v, &tiles, u.selected);
            u.tiles = tiles
        }
    });
    let weak = Rc::downgrade(&ui);
    u.canvas.connect_query_tooltip(move |_, x, y, _, tip| {
        if let Some(ui) = weak.upgrade()
            && let Ok(u) = ui.try_borrow()
            && let Some(v) = &u.view
            && let Some(t) = u
                .tiles
                .iter()
                .rev()
                .find(|t| t.contains(x.into(), y.into()))
        {
            tip.set_text(Some(&t.tip(v)));
            return true;
        }
        false
    });
    for widget in [
        u.canvas.clone().upcast::<gtk::Widget>(),
        u.rows.clone().upcast(),
    ] {
        let click = gtk::GestureClick::new();
        click.set_button(0);
        let weak = Rc::downgrade(&ui);
        click.connect_pressed(move |g, _, x, y| {
            let Some(ui) = weak.upgrade() else { return };
            let u = ui.borrow();
            let Some(w) = g.widget() else { return };
            let canvas = w == u.canvas;
            let id = if canvas {
                u.tiles
                    .iter()
                    .rev()
                    .find(|t| t.contains(x, y))
                    .and_then(|t| t.id)
            } else {
                u.rows.row_at_y(y as i32).and_then(|r| u.row(r.index()))
            };
            if let Some(i) = id {
                if g.current_button() == 3 {
                    let pop = actions(u.tx.clone(), u.version, i);
                    pop.set_parent(&w);
                    pop.set_pointing_to(Some(&gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
                    pop.connect_closed(|p| p.unparent());
                    pop.popup();
                } else if canvas {
                    emit(&u.tx, Event::Enter(i))
                }
            }
        });
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        widget.add_controller(click);
    }
    let weak = Rc::downgrade(&ui);
    u.rows.connect_row_activated(move |_, r| {
        if let Some(ui) = weak.upgrade()
            && let Ok(u) = ui.try_borrow()
            && let Some(i) = u.row(r.index())
        {
            emit(&u.tx, Event::Enter(i))
        }
    });
    u.rows.set_activate_on_single_click(false);
    let weak = Rc::downgrade(&ui);
    u.rows.connect_row_selected(move |_, r| {
        if let Some(ui) = weak.upgrade()
            && let Ok(u) = ui.try_borrow()
            && let Some(i) = r.and_then(|r| u.row(r.index()))
        {
            emit(&u.tx, Event::Select(i))
        }
    });
    for c in [&u.kind, &u.ext, &u.metric, &u.special] {
        let weak = Rc::downgrade(&ui);
        c.connect_changed(move |_| {
            if let Some(ui) = weak.upgrade()
                && let Ok(u) = ui.try_borrow()
                && !u.updating
            {
                emit(&u.tx, Event::Filter)
            }
        });
    }
    let weak = Rc::downgrade(&ui);
    u.mode.connect_changed(move |_| {
        if let Some(ui) = weak.upgrade()
            && let Ok(u) = ui.try_borrow()
            && !u.updating
        {
            emit(&u.tx, Event::Mode)
        }
    });
    let weak = Rc::downgrade(&ui);
    u.lang_combo.connect_changed(move |c| {
        let active = c.active();
        if let Some(ui) = weak.upgrade()
            && let Ok(mut u) = ui.try_borrow_mut()
            && !u.updating
        {
            u.change_language(active)
        }
    });
    let weak = Rc::downgrade(&ui);
    u.theme_combo.connect_changed(move |c| {
        let active = c.active();
        if let Some(ui) = weak.upgrade()
            && let Ok(mut u) = ui.try_borrow_mut()
            && !u.updating
        {
            u.change_theme(active)
        }
    });
    thread::spawn(move || {
        if let Ok(volumes) = mounts() {
            for m in volumes.into_iter().filter(|m| {
                !m.virtual_fs()
                    && m.path.is_dir()
                    && !matches!(m.filesystem.as_str(), "nsfs" | "squashfs" | "ramfs")
                    && !m.path.starts_with("/run/credentials")
                    && !m.path.starts_with("/dev")
                    && (!m.path.starts_with("/run") || m.path.starts_with("/run/media"))
            }) {
                let capacity = m
                    .capacity()
                    .ok()
                    .map(|(total, _, available)| (available, total));
                emit(
                    &tx,
                    Event::Volume(VolumeEntry {
                        path: m.path,
                        filesystem: m.filesystem,
                        capacity,
                    }),
                )
            }
        }
    });
    u.win.present();
    drop(u);
    let state = ui.clone();
    glib::timeout_add_local(Duration::from_millis(30), move || {
        let mut u = state.borrow_mut();
        if !u.win.is_visible() {
            u.invalidate();
            return glib::ControlFlow::Break;
        }
        for event in rx.try_iter().take(64) {
            u.handle(event)
        }
        glib::ControlFlow::Continue
    });
    ui
}
fn main() -> glib::ExitCode {
    let initial = std::env::args_os()
        .nth(1)
        .filter(|a| !a.as_encoded_bytes().starts_with(b"-"));
    let app = gtk::Application::builder()
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .application_id("io.diskcleaner.DiskCleaner")
        .build();
    app.connect_activate(move |app| {
        if let Some(w) = app.active_window() {
            w.present()
        } else {
            let ui = setup(app);
            if let Some(path) = &initial {
                ui.borrow_mut().scan(path.into())
            }
        }
    });
    app.run_with_args(&["diskcleaner-gui"])
}

#[cfg(test)]
mod tests;
