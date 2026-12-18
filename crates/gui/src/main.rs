mod chart;
mod clean;
mod history;
mod model;
mod special;
mod trash;
use diskcleaner_core::{ScanRequest, Snapshot, Status};
use diskcleaner_linux::{Scanner, mounts};
use gtk4::{
    self as gtk,
    Orientation::{Horizontal, Vertical},
    gio, glib,
    prelude::*,
};
use model::{Query, View, bytes};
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
    AddMatches,
    Find,
    Found(u64, diskcleaner_linux::duplicates::Duplicates),
    Show(bool),
    Review(u64, std::collections::BTreeSet<usize>, bool),
    Execute(u64, Box<diskcleaner_linux::cleanup::CleanupPlan>),
    Restore(usize),
    Completed(String, Vec<trash::Receipt>, Option<usize>),
    Volume(PathBuf, String),
    Scan(PathBuf),
    Progress(u64, usize),
    Done(u64, Result<Arc<Snapshot>, String>, String),
    Ready(u64, Box<View>),
    Enter(usize),
    Select(usize),
    Page(usize),
    Filter,
    Mode,
    Cancel,
    Action(u64, &'static str, usize),
}
struct Ui {
    expr: gtk::Entry,
    special: gtk::ComboBoxText,
    basket: clean::Basket,
    volume: Rc<RefCell<Option<PathBuf>>>,
    win: gtk::ApplicationWindow,
    side: gtk::Box,
    status: gtk::Label,
    summary: gtk::Label,
    cancel: gtk::Button,
    crumbs: gtk::Box,
    kind: gtk::ComboBoxText,
    ext: gtk::ComboBoxText,
    metric: gtk::ComboBoxText,
    mode: gtk::ComboBoxText,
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
    note: String,
    scope: usize,
    extensions: Vec<std::ffi::OsString>,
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
        let add = button("＋  添加目录", move || {
            if pending.borrow().is_some() {
                return;
            }
            let Some(win) = weak.upgrade() else { return };
            let dialog = gtk::FileChooserNative::new(
                Some("选择扫描目录"),
                Some(&win),
                gtk::FileChooserAction::SelectFolder,
                Some("扫描"),
                Some("取消"),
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
        add.add_css_class("suggested-action");
        left.append(&add);
        left.append(&label("挂载卷 · 选择后扫描"));
        let side = gtk::Box::new(Vertical, 6);
        left.append(&scroll(&side));
        let sender = tx.clone();
        let volume = Rc::new(RefCell::new(None));
        let chosen = volume.clone();
        let scan = button("扫描所选卷", move || {
            if let Some(p) = chosen.borrow().clone() {
                emit(&sender, Event::Scan(p))
            }
        });
        left.append(&scan);
        let sender = tx.clone();
        left.append(&button("Linux 专项清理", move || {
            emit(&sender, Event::InspectSpecial)
        }));
        let sender = tx.clone();
        left.append(&button("保存当前快照", move || {
            emit(&sender, Event::SaveSnapshot)
        }));
        let sender = tx.clone();
        left.append(&button("历史与报告", move || {
            emit(&sender, Event::History)
        }));
        let sender = tx.clone();
        left.append(&button("定时任务", move || {
            emit(&sender, Event::Schedule)
        }));
        outer.append(&gtk::Separator::new(Vertical));
        let main = gtk::Box::new(Vertical, 10);
        main.set_hexpand(true);
        outer.append(&main);
        let top = gtk::Box::new(Horizontal, 8);
        main.append(&top);
        let summary = label("选择一个目录或挂载卷");
        summary.set_hexpand(true);
        summary.add_css_class("title-2");
        top.append(&summary);
        let sender = tx.clone();
        let cancel = button("取消", move || emit(&sender, Event::Cancel));
        cancel.set_visible(false);
        top.append(&cancel);
        let filters = gtk::Box::new(Horizontal, 8);
        main.append(&filters);
        let kind = combo(&["全部类别", "视频", "音频", "图片", "文档", "压缩包", "未知"]);
        let ext = combo(&["全部扩展名"]);
        let metric = combo(&["已分配空间", "逻辑大小"]);
        let mode = combo(&["层级矩形图", "矩形树图", "旭日图", "仅列表"]);
        for c in [&kind, &ext, &metric, &mode] {
            filters.append(c)
        }
        let tools = gtk::Box::new(Horizontal, 6);
        main.append(&tools);
        let expr = gtk::Entry::builder()
            .hexpand(true)
            .placeholder_text("高级筛选：glob=*.mp4;size=1024..")
            .build();
        expr.set_tooltip_text(Some("name=包含文字；glob=通配符；re=正则；size=字节下限..上限；mtime、atime=Unix 秒区间。用英文分号组合，回车应用。"));
        let sender = tx.clone();
        expr.connect_activate(move |_| emit(&sender, Event::Filter));
        tools.append(&expr);
        let sender = tx.clone();
        tools.append(&button("应用", move || emit(&sender, Event::Filter)));
        let special = combo(&["所有项目", "重复文件", "空目录"]);
        tools.append(&special);
        let sender = tx.clone();
        tools.append(&button("加入匹配项", move || {
            emit(&sender, Event::AddMatches)
        }));
        let sender = tx.clone();
        tools.append(&button("查重", move || emit(&sender, Event::Find)));
        let sender = tx.clone();
        tools.append(&button("待清理", move || {
            emit(&sender, Event::Show(false))
        }));
        let sender = tx.clone();
        tools.append(&button("恢复", move || emit(&sender, Event::Show(true))));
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
        let detail = label("单击图表进入目录 · 双击列表展开 · 右键查看更多操作");
        main.append(&detail);
        let status = label("尚未扫描");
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
            win,
            side,
            status,
            summary,
            cancel,
            crumbs,
            kind,
            ext,
            metric,
            mode,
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
            note: String::new(),
            scope: 0,
            extensions: vec![],
        }
    }
    fn invalidate(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.stop = Arc::default();
        self.version += 1;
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
        self.summary.set_text(&path.display().to_string());
        self.status.set_tooltip_text(None);
        self.status.set_text("正在扫描…");
        self.detail.set_text("");
        self.kind.set_active(Some(0));
        self.ext.remove_all();
        self.ext.append_text("全部扩展名");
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
            let note = format!(
                "{} · {} 个错误 · 跳过 {} 项",
                if result.status == Status::Partial {
                    "部分完成"
                } else {
                    "扫描完成"
                },
                result.errors.len(),
                result.skipped.values().sum::<u64>()
            );
            let data = result.snapshot.map(Arc::new).ok_or_else(|| {
                format!("无法扫描：{:?} {:?}", result.errors.first(), result.skipped)
            });
            emit(&tx, Event::Done(ver, data, note))
        });
    }
    fn query(&mut self) {
        let Some(snap) = self.source.clone() else {
            return;
        };
        self.invalidate();
        self.cancel.set_visible(true);
        self.status.set_text("正在汇总…");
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
                    self.summary.set_text("筛选条件无效");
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
                .filter(|&n| n > 0)
                .and_then(|_| self.kind.active_text())
                .map(|x| x.to_string()),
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
        self.summary.set_text(&format!(
            "{}   ·   {} 个文件",
            bytes(v.size(scope)),
            v.data.total.files
        ));
        self.summary
            .set_tooltip_text(Some(&format!("{} B", v.size(scope))));
        self.status.set_text(&format!(
            "{} · 目录开销 {}（另计）",
            self.note,
            bytes(v.data.total.directory_bytes)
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
            let desc = if let Some(group) = self.basket.ids.get(&v.snap.nodes()[i].identity) {
                format!("[重复组 {group}] {}", v.name(i))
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
        let prev = button("上一页", move || {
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
        let next = button("下一页", move || emit(&tx, Event::Page(page + 1)));
        next.set_sensitive(start + PAGE < items.len());
        self.pages.append(&next);
        self.detail.set_text(if items.is_empty() {
            "当前范围没有可显示的项目"
        } else if v.size(scope) == 0 {
            "当前口径合计为零，请查看列表或切换大小口径"
        } else {
            "单击图表进入目录 · 双击列表展开 · 右键查看更多操作"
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
            Event::Schedule => self.timer_status(),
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
                    self.handle(Event::Action(self.version, "加入待清理", v.q.scope));
                } else {
                    self.status.set_text("请先应用筛选条件，再加入匹配项")
                }
            }
            Event::InspectSpecial => self.inspect_special(),
            Event::Inventory(ver, inventory) if ver == self.version => {
                self.cancel.set_visible(false);
                self.status.set_text("专项检查完成");
                self.render();
                self.show_special(inventory)
            }
            Event::SpecialRun(rev, item) if rev == self.basket.revision => self.run_special(item),
            Event::Find => self.find_duplicates(),
            Event::Found(ver, d) if ver == self.version => self.found(d),
            Event::Show(restore) => self.review(restore),
            Event::Review(rev, items, preview) if rev == self.basket.revision => {
                self.basket.selected = items;
                self.basket.revision += 1;
                self.status
                    .set_text(&format!("清单已保存：{} 项", self.basket.selected.len()));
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
                self.message("操作结果", &text)
            }
            Event::Volume(path, title) => {
                let b = gtk::ToggleButton::new();
                if let Some(first) = self.side.first_child() {
                    b.set_group(first.downcast_ref::<gtk::ToggleButton>())
                }
                let text = label(&title);
                text.set_max_width_chars(20);
                b.set_child(Some(&text));
                b.set_tooltip_text(Some(&title));
                let chosen = self.volume.clone();
                b.connect_toggled(move |b| {
                    if b.is_active() {
                        chosen.replace(Some(path.clone()));
                    }
                });
                self.side.append(&b);
                if self.side.first_child().as_ref() == Some(b.upcast_ref()) {
                    b.set_active(true)
                }
            }
            Event::Scan(p) => self.scan(p),
            Event::Progress(ver, n) if ver == self.version => {
                self.status.set_text(&format!("扫描中 · 已访问 {n} 项"))
            }
            Event::Done(ver, r, note) if ver == self.version => {
                self.note = note;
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
                        self.summary.set_text("扫描失败")
                    }
                }
            }
            Event::Ready(ver, v) if ver == self.version => {
                if self.extensions.is_empty() && v.q.kind.is_none() && v.q.ext.is_none() {
                    self.extensions = v.data.extensions.keys().cloned().collect();
                    for e in &self.extensions {
                        self.ext.append_text(
                            if e.is_empty() {
                                "无扩展名".into()
                            } else {
                                e.to_string_lossy()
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
                self.status.set_text("正在停止，已完成项目不会撤销");
            }
            Event::Cancel => {
                self.invalidate();
                self.cancel.set_visible(false);
                self.status.set_text("已取消");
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
                            .and_then(|k| {
                                ["视频", "音频", "图片", "文档", "压缩包", "未知"]
                                    .iter()
                                    .position(|s| s == k)
                            })
                            .map_or(0, |i| i as u32 + 1),
                    ));
                    self.ext.set_active(Some(
                        v.q.ext
                            .as_ref()
                            .and_then(|e| self.extensions.iter().position(|x| x == e))
                            .map_or(0, |i| i as u32 + 1),
                    ));
                } else {
                    self.summary.set_text("已取消")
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
                        "加入待清理" => {
                            if self.cancel.is_visible()
                                || self.expr.text().as_str() != v.q.expression
                            {
                                self.status.set_text("请先应用筛选并等待汇总完成");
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
                            self.status.set_text(&format!(
                                "待清理 {} 项 · 点击待清理核对",
                                self.basket.selected.len()
                            ))
                        }
                        "保护此路径" => {
                            self.basket.protected.push(path);
                            self.basket.revision += 1;
                            self.status.set_text("本次会话已保护此路径")
                        }

                        "复制路径" => self.win.clipboard().set_text(&path.to_string_lossy()),
                        "属性" => {
                            let u = v.data.usage[i];
                            let dialog = gtk::MessageDialog::builder()
                                .transient_for(&self.win)
                                .modal(true)
                                .buttons(gtk::ButtonsType::Close)
                                .text(path.to_string_lossy())
                                .secondary_text(format!(
                                    "逻辑大小 {} B\n已分配 {} B\n目录开销 {} B\n文件数 {}",
                                    u.logical, u.allocated, u.directory_bytes, u.files
                                ))
                                .build();
                            dialog.connect_response(|d, _| d.close());
                            dialog.present()
                        }
                        _ => {
                            let target = if action == "打开所在目录" {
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
        "打开",
        "打开所在目录",
        "复制路径",
        "属性",
        "保护此路径",
        "加入待清理",
    ] {
        let sender = tx.clone();
        let weak = pop.downgrade();
        group.append(&button(action, move || {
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
            {
                emit(&u.tx, Event::Filter)
            }
        });
    }
    let sender = tx.clone();
    u.mode.connect_changed(move |_| emit(&sender, Event::Mode));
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
                let title = format!(
                    "{}  ·  {}\n{}",
                    m.path.display(),
                    m.filesystem,
                    m.capacity()
                        .map(|(t, _, a)| format!("{} 可用 / {}", bytes(a), bytes(t)))
                        .unwrap_or_else(|_| "容量未知".into())
                );
                emit(&tx, Event::Volume(m.path, title))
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
