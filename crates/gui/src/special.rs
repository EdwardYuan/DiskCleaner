use super::*;
use diskcleaner_core::{i18n::t, trf};
use diskcleaner_linux::special::{self, Candidate, Category, Inventory, Prepared, Rule};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

impl Ui {
    pub(super) fn inspect_special(&mut self) {
        if !self.basket.selected.is_empty() {
            self.message(
                t("已有待清理项目", "Cleanup list is not empty"),
                t(
                    "请先处理或清空当前清单，避免刷新时丢失选择。",
                    "Process or clear the current cleanup list first so the selection is not lost when refreshing.",
                ),
            );
            return;
        }
        self.invalidate();
        self.cancel.set_visible(true);
        self.status.set_text(t(
            "正在检查本地缓存与系统工具…",
            "Checking local caches and system tools…",
        ));
        let project = self.view.as_ref().map(|v| v.snap.path(v.q.scope));
        let (tx, ver, stop, protected) = (
            self.tx.clone(),
            self.version,
            self.stop.clone(),
            self.basket.protected.clone(),
        );
        thread::spawn(move || {
            let inventory = special::discover(project.as_deref(), &protected, &stop);
            emit(&tx, Event::Inventory(ver, inventory))
        });
    }
    pub(super) fn show_special(&self, inventory: Inventory) {
        let dialog = gtk::Dialog::builder()
            .transient_for(&self.win)
            .modal(true)
            .title(t("Linux 专项清理", "Linux cleanup"))
            .default_width(820)
            .default_height(640)
            .build();
        let column = gtk::Box::new(Vertical, 12);
        for edge in ["margin-top", "margin-bottom", "margin-start", "margin-end"] {
            column.set_property(edge, 14)
        }
        let title = label(&trf!(
            "{} 个候选 · 执行前均需确认",
            "{} candidates · confirmation required before execution",
            inventory.candidates.len()
        ));
        title.add_css_class("title-2");
        column.append(&title);

        // Group candidates and rule-scoped notes into ordered, per-category tabs.
        let mut candidates: BTreeMap<Category, Vec<Candidate>> = BTreeMap::new();
        for item in inventory.candidates {
            let category = item.rule().category();
            candidates.entry(category).or_default().push(item);
        }
        let mut notes: BTreeMap<Category, Vec<String>> = BTreeMap::new();
        let mut general_notes = Vec::new();
        for note in inventory.notes {
            match note.rule {
                Some(rule) => notes.entry(rule.category()).or_default().push(note.text),
                None => general_notes.push(note.text),
            }
        }
        // Flatpak always keeps its own tab so an empty or unavailable result is
        // visible there instead of disappearing from the dialog.
        let mut categories: BTreeSet<Category> =
            candidates.keys().chain(notes.keys()).copied().collect();
        categories.insert(Category::Flatpak);

        let notebook = gtk::Notebook::builder().vexpand(true).hexpand(true).build();
        for category in categories {
            let tab = gtk::Label::new(Some(category.label()));
            let items = candidates.remove(&category).unwrap_or_default();
            let category_notes = notes.remove(&category).unwrap_or_default();
            let batch = match category {
                Category::GoMod => Some(Batch::GoMod),
                Category::Flatpak => Some(Batch::Flatpak),
                _ => None,
            };
            if let Some(batch) = batch
                && !items.is_empty()
            {
                let page = batch_page(&dialog, self.tx.clone(), self.basket.revision, batch, items);
                for note in category_notes {
                    page.append(&note_label(&note));
                }
                notebook.append_page(&page, Some(&tab));
                continue;
            }
            let page = gtk::Box::new(Vertical, 12);
            for edge in ["margin-top", "margin-bottom", "margin-start", "margin-end"] {
                page.set_property(edge, 12)
            }
            for item in items {
                let line = gtk::Box::new(Horizontal, 12);
                let description = gtk::Label::new(Some(&item.describe()));
                description.set_xalign(0.);
                description.set_hexpand(true);
                description.set_wrap(true);
                description.set_wrap_mode(gtk::pango::WrapMode::Char);
                description.set_selectable(true);
                line.append(&description);
                if item.actionable() {
                    let tx = self.tx.clone();
                    let parent = dialog.downgrade();
                    let revision = self.basket.revision;
                    let b = button(t("预览", "Preview"), move || {
                        let Some(owner) = parent.upgrade() else {
                            return;
                        };
                        let warning = if item.rule() == Rule::Volume {
                            t(
                                "此卷可能含有唯一数据，确认移除这个卷？",
                                "This volume may contain unique data. Remove this volume?",
                            )
                        } else {
                            t("确认处理以下目标？", "Process the following target?")
                        };
                        let confirm = gtk::Dialog::builder()
                            .transient_for(&owner)
                            .modal(true)
                            .title(warning)
                            .default_width(680)
                            .default_height(390)
                            .build();
                        let preview = gtk::TextView::builder()
                            .editable(false)
                            .wrap_mode(gtk::WrapMode::Char)
                            .build();
                        let mut text = trf!(
                            "{}\n\n执行前将重新核对目标。回收不等于立即释放空间；不可恢复的操作无法撤销。\n",
                            "{}\n\nThe target will be revalidated before execution. Recycling does not immediately free space; irreversible operations cannot be undone.\n",
                            item.describe()
                        );
                        for path in item.paths() {
                            let _ = writeln!(text, "{path:?}");
                        }
                        preview.buffer().set_text(&text);
                        confirm.content_area().append(&scroll(&preview));
                        confirm.add_button(t("取消", "Cancel"), gtk::ResponseType::Cancel);
                        confirm
                            .add_button(t("确认处理", "Confirm"), gtk::ResponseType::Accept)
                            .add_css_class("destructive-action");
                        confirm.set_default_response(gtk::ResponseType::Cancel);
                        let tx = tx.clone();
                        let item = item.clone();
                        confirm.connect_response(move |d, r| {
                            d.close();
                            if r == gtk::ResponseType::Accept {
                                owner.close();
                                emit(&tx, Event::SpecialRun(revision, item.clone()))
                            }
                        });
                        confirm.present()
                    });
                    b.set_valign(gtk::Align::Center);
                    line.append(&b);
                }
                page.append(&line);
                page.append(&gtk::Separator::new(Horizontal));
            }
            for note in category_notes {
                page.append(&note_label(&note));
            }
            if category == Category::Flatpak && page.first_child().is_none() {
                page.append(&note_label(t(
                    "没有未使用的 Flatpak 运行时。",
                    "No unused Flatpak runtimes.",
                )));
            }
            notebook.append_page(&scroll(&page), Some(&tab));
        }
        if !general_notes.is_empty() {
            let page = gtk::Box::new(Vertical, 10);
            for edge in ["margin-top", "margin-bottom", "margin-start", "margin-end"] {
                page.set_property(edge, 12)
            }
            for note in general_notes {
                page.append(&note_label(&note));
            }
            let tab = gtk::Label::new(Some(t("其他", "Other")));
            notebook.append_page(&scroll(&page), Some(&tab));
        }
        column.append(&notebook);
        dialog.content_area().append(&column);
        dialog.add_button(t("关闭", "Close"), gtk::ResponseType::Close);
        dialog.connect_response(|d, _| d.close());
        dialog.present();
    }
    pub(super) fn run_gomod(&mut self, items: Vec<Candidate>) {
        self.invalidate();
        self.basket.busy = true;
        self.cancel.set_visible(true);
        self.status.set_text(t(
            "正在核对并删除所选的 Go 模块…",
            "Validating and removing the selected Go modules…",
        ));
        let (tx, stop, protected) = (
            self.tx.clone(),
            self.stop.clone(),
            self.basket.protected.clone(),
        );
        thread::spawn(move || {
            let report = special::execute_gomod(items, &protected, &stop);
            let mut text = String::new();
            for (name, result) in report {
                match result {
                    Ok(()) => {
                        let _ = writeln!(text, "{}", trf!("已删除 {}", "Removed {}", name));
                    }
                    Err(e) => {
                        let _ = writeln!(text, "{}", trf!("失败 {}：{}", "Failed {}: {}", name, e));
                    }
                }
            }
            if text.is_empty() {
                text = t("未选择任何 Go 模块", "No Go modules selected").into();
            }
            emit(&tx, Event::Completed(text, vec![], None))
        });
    }
    pub(super) fn run_flatpak(&mut self, items: Vec<Candidate>) {
        self.invalidate();
        self.basket.busy = true;
        self.cancel.set_visible(true);
        self.status.set_text(t(
            "正在核对并卸载所选的 Flatpak 运行时…",
            "Validating and removing the selected Flatpak runtimes…",
        ));
        let (tx, stop) = (self.tx.clone(), self.stop.clone());
        thread::spawn(move || {
            let report = special::execute_flatpak(items, &stop);
            let mut text = String::new();
            for (name, result) in report {
                let name = flatpak_label(&name);
                match result {
                    Ok(()) => {
                        let _ = writeln!(text, "{}", trf!("已卸载 {}", "Removed {}", name));
                    }
                    Err(e) => {
                        let _ = writeln!(text, "{}", trf!("失败 {}：{}", "Failed {}: {}", name, e));
                    }
                }
            }
            if text.is_empty() {
                text = t("未选择任何 Flatpak 运行时", "No Flatpak runtimes selected").into();
            }
            emit(&tx, Event::Completed(text, vec![], None))
        });
    }
    pub(super) fn run_special(&mut self, item: Candidate) {
        self.invalidate();
        self.basket.busy = true;
        self.cancel.set_visible(true);
        self.status.set_text(t(
            "正在核对专项清单，已启动的系统操作不可撤回",
            "Validating the cleanup plan; started system operations cannot be undone",
        ));
        let (tx, stop, protected) = (
            self.tx.clone(),
            self.stop.clone(),
            self.basket.protected.clone(),
        );
        thread::spawn(move || {
            let result = special::execute(item.clone(), &protected, &stop);
            let text = match result {
                Ok(Prepared::Files(plan)) => {
                    clean::recycle_plan(*plan, stop, tx, Some(item));
                    return;
                }
                Ok(Prepared::External(msg)) => msg,
                Err(e) => trf!("未完成：{}", "Incomplete: {}", e),
            };
            emit(&tx, Event::Completed(text, vec![], None))
        });
    }
}

/// Tabs that pick several entries at once: Go modules and Flatpak runtimes.
#[derive(Clone, Copy)]
enum Batch {
    GoMod,
    Flatpak,
}

/// Copy and event of a batch tab, so the list and confirmation flow stays in
/// one place instead of being duplicated per rule.
impl Batch {
    fn header(self, items: &[Candidate]) -> String {
        match self {
            Self::GoMod => {
                let root = items
                    .first()
                    .and_then(|item| item.gomod_root())
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                trf!(
                    "Go 模块缓存：{}\n共 {} 个包 · 勾选后点「加入清理项」，再点「清理」",
                    "Go module cache: {}\n{} packages · check items, choose \"Add to cleanup list\", then \"Clean\"",
                    root,
                    items.len()
                )
            }
            Self::Flatpak => trf!(
                "Flatpak 未使用运行时：{} 个\n勾选后点「加入清理项」，再点「清理」；按精确引用卸载，不删除应用数据",
                "Unused Flatpak runtimes: {}\nCheck items, choose \"Add to cleanup list\", then \"Clean\"; uninstalls by exact reference and keeps application data",
                items.len()
            ),
        }
    }
    fn row(self, item: &Candidate) -> String {
        match self {
            Self::GoMod => format!(
                "{} · {}",
                item.target(),
                bytes(item.size().unwrap_or_default())
            ),
            Self::Flatpak => flatpak_label(item.target()),
        }
    }
    fn target(self, item: &Candidate) -> String {
        match self {
            Self::GoMod => item.target().to_owned(),
            Self::Flatpak => flatpak_label(item.target()),
        }
    }
    fn empty_status(self) -> &'static str {
        match self {
            Self::GoMod => t("清理项：0 个包", "Cleanup list: 0 packages"),
            Self::Flatpak => t("清理项：0 个运行时", "Cleanup list: 0 runtimes"),
        }
    }
    fn hint_check(self) -> &'static str {
        match self {
            Self::GoMod => t("请先勾选要清理的包", "Check the packages to clean first"),
            Self::Flatpak => t(
                "请先勾选要清理的运行时",
                "Check the runtimes to clean first",
            ),
        }
    }
    fn hint_duplicate(self) -> &'static str {
        match self {
            Self::GoMod => t(
                "所选包已在清理项中",
                "The selected packages are already in the cleanup list",
            ),
            Self::Flatpak => t(
                "所选运行时已在清理项中",
                "The selected runtimes are already in the cleanup list",
            ),
        }
    }
    fn status(self, count: usize, total: u128, added: usize) -> String {
        match self {
            Self::GoMod => trf!(
                "清理项：{} 个包 · {}（本次加入 {} 个）",
                "Cleanup list: {} packages · {} ({} added now)",
                count,
                bytes(total),
                added
            ),
            Self::Flatpak => trf!(
                "清理项：{} 个运行时（本次加入 {} 个）",
                "Cleanup list: {} runtimes ({} added now)",
                count,
                added
            ),
        }
    }
    fn confirm_title(self) -> &'static str {
        match self {
            Self::GoMod => t("确认清理 Go 模块", "Confirm Go module cleanup"),
            Self::Flatpak => t("确认清理 Flatpak 运行时", "Confirm Flatpak runtime cleanup"),
        }
    }
    fn confirm_text(self, chosen: &[Candidate]) -> String {
        let mut text = match self {
            Self::GoMod => trf!(
                "确认删除以下 {} 个 Go 模块（共 {}）？\n删除不可恢复，之后构建时会按需重新下载。\n\n",
                "Delete the following {} Go modules ({} total)?\nDeletion is irreversible; they will be downloaded again when needed.\n\n",
                chosen.len(),
                bytes(chosen.iter().filter_map(|item| item.size()).sum())
            ),
            Self::Flatpak => trf!(
                "确认卸载以下 {} 个 Flatpak 运行时？\n卸载不可恢复，需要时会重新下载；应用数据不受影响。\n\n",
                "Uninstall the following {} Flatpak runtimes?\nUninstalling is irreversible; they will be downloaded again when needed. Application data is untouched.\n\n",
                chosen.len()
            ),
        };
        for item in chosen {
            let _ = writeln!(text, "{}", self.target(item));
        }
        text
    }
    fn event(self, revision: u64, chosen: Vec<Candidate>) -> Event {
        match self {
            Self::GoMod => Event::SpecialGoMod(revision, chosen),
            Self::Flatpak => Event::SpecialFlatpak(revision, chosen),
        }
    }
}

/// Dim, wrapped label used for diagnostics in category pages.
fn note_label(text: &str) -> gtk::Label {
    let detail = gtk::Label::new(Some(text));
    detail.set_xalign(0.);
    detail.set_wrap(true);
    detail.set_wrap_mode(gtk::pango::WrapMode::Char);
    detail.set_selectable(true);
    detail.add_css_class("dim-label");
    detail
}

/// Runtime reference with its install scope, localized for display.
fn flatpak_label(target: &str) -> String {
    match target.split_once(' ') {
        Some(("user", reference)) => format!("{} · {reference}", t("用户", "User")),
        Some(("system", reference)) => format!("{} · {reference}", t("系统", "System")),
        _ => target.to_owned(),
    }
}

/// Check entries, add them to the cleanup list, then clean the list after one
/// explicit confirmation. Removal happens only after the dialog closes and the
/// background thread re-verifies every entry.
fn batch_page(
    dialog: &gtk::Dialog,
    tx: Sender<Event>,
    revision: u64,
    batch: Batch,
    items: Vec<Candidate>,
) -> gtk::Box {
    let page = gtk::Box::new(Vertical, 10);
    for edge in ["margin-top", "margin-bottom", "margin-start", "margin-end"] {
        page.set_property(edge, 12)
    }
    page.set_vexpand(true);
    page.set_hexpand(true);
    let header = label(&batch.header(&items));
    header.set_wrap(true);
    header.set_wrap_mode(gtk::pango::WrapMode::Char);
    header.set_selectable(true);
    page.append(&header);

    let items = Rc::new(items);
    let base: Rc<Vec<String>> = Rc::new(items.iter().map(|item| batch.row(item)).collect());
    let texts: Vec<&str> = base.iter().map(String::as_str).collect();
    let labels = gtk::StringList::new(&texts);
    let selection = gtk::NoSelection::new(Some(labels.clone()));
    let checked: Rc<RefCell<std::collections::BTreeSet<usize>>> =
        Rc::new(RefCell::new(Default::default()));
    let pending: Rc<RefCell<std::collections::BTreeSet<usize>>> =
        Rc::new(RefCell::new(Default::default()));
    let keys: Rc<Vec<usize>> = Rc::new((0..items.len()).collect());
    let factory = gtk::SignalListItemFactory::new();
    {
        let checked = checked.clone();
        let pending = pending.clone();
        let keys = keys.clone();
        factory.connect_setup(move |_, item| {
            let row = gtk::Box::new(Horizontal, 8);
            let check = gtk::CheckButton::new();
            let item_ref = item.downgrade();
            let checked = checked.clone();
            let pending = pending.clone();
            let keys = keys.clone();
            check.connect_toggled(move |button| {
                if let Some(row) = item_ref.upgrade()
                    && let Some(&index) = keys.get(row.position() as usize)
                    && !pending.borrow().contains(&index)
                {
                    if button.is_active() {
                        checked.borrow_mut().insert(index);
                    } else {
                        checked.borrow_mut().remove(&index);
                    }
                }
            });
            row.append(&check);
            let title = label("");
            title.set_hexpand(true);
            title.set_selectable(true);
            row.append(&title);
            item.set_child(Some(&row));
        });
    }
    {
        let checked = checked.clone();
        let pending = pending.clone();
        let keys = keys.clone();
        factory.connect_bind(move |_, item| {
            if let Some(value) = item.item().and_downcast::<gtk::StringObject>()
                && let Some(row) = item.child()
                && let Some(title) = row.last_child().and_downcast::<gtk::Label>()
            {
                let Some(&index) = keys.get(item.position() as usize) else {
                    return;
                };
                let waiting = pending.borrow().contains(&index);
                if let Some(check) = row.first_child().and_downcast::<gtk::CheckButton>() {
                    let wanted = !waiting && checked.borrow().contains(&index);
                    if check.is_active() != wanted {
                        check.set_active(wanted);
                    }
                    check.set_sensitive(!waiting);
                }
                title.set_text(&value.string());
                title.set_tooltip_text(Some(&value.string()));
            }
        });
    }
    let list = gtk::ListView::new(Some(selection), Some(factory));
    page.append(&scroll(&list));

    let footer = gtk::Box::new(Horizontal, 8);
    let status = label(batch.empty_status());
    status.set_hexpand(true);
    status.add_css_class("dim-label");
    footer.append(&status);
    if matches!(batch, Batch::GoMod) {
        let select_old = gtk::Button::with_label(t("选旧版本", "Select old"));
        {
            let checked = checked.clone();
            let items = items.clone();
            let labels = labels.clone();
            let base = base.clone();
            let keys = keys.clone();
            select_old.connect_clicked(move |_| {
                let mut newest: BTreeMap<String, (usize, String)> = BTreeMap::new();
                for (index, item) in items.iter().enumerate() {
                    let Some((module, version)) = item.target().rsplit_once('@') else {
                        continue;
                    };
                    let entry = newest
                        .entry(module.to_owned())
                        .or_insert((index, version.to_owned()));
                    if go_version_cmp(version, &entry.1).is_gt() {
                        *entry = (index, version.to_owned());
                    }
                }
                let selected: BTreeSet<usize> = items
                    .iter()
                    .enumerate()
                    .filter_map(|(index, item)| {
                        let (module, version) = item.target().rsplit_once('@')?;
                        let latest = newest.get(module)?;
                        (version != latest.1).then_some(index)
                    })
                    .collect();
                *checked.borrow_mut() = selected;
                // Replacing each model value causes recycled list rows to rebind
                // and reflect the updated check state.
                for index in keys.iter().copied() {
                    let text = base[index].clone();
                    labels.splice(index as u32, 1, &[text.as_str()]);
                }
            });
        }
        footer.append(&select_old);
    }
    let clean = gtk::Button::with_label(t("清理", "Clean"));
    clean.set_sensitive(false);
    {
        let parent = dialog.downgrade();
        let tx = tx.clone();
        let items = items.clone();
        let pending = pending.clone();
        clean.connect_clicked(move |_| {
            let chosen: Vec<Candidate> = pending
                .borrow()
                .iter()
                .map(|&index| items[index].clone())
                .collect();
            if chosen.is_empty() {
                return;
            }
            let Some(owner) = parent.upgrade() else {
                return;
            };
            let text = batch.confirm_text(&chosen);
            let confirm = gtk::Dialog::builder()
                .transient_for(&owner)
                .modal(true)
                .title(batch.confirm_title())
                .default_width(680)
                .default_height(390)
                .build();
            let preview = gtk::TextView::builder()
                .editable(false)
                .wrap_mode(gtk::WrapMode::Char)
                .build();
            preview.buffer().set_text(&text);
            confirm.content_area().append(&scroll(&preview));
            confirm.add_button(t("取消", "Cancel"), gtk::ResponseType::Cancel);
            confirm
                .add_button(t("确认清理", "Clean"), gtk::ResponseType::Accept)
                .add_css_class("destructive-action");
            confirm.set_default_response(gtk::ResponseType::Cancel);
            let tx = tx.clone();
            confirm.connect_response(move |d, r| {
                d.close();
                if r == gtk::ResponseType::Accept {
                    owner.close();
                    emit(&tx, batch.event(revision, chosen.clone()))
                }
            });
            confirm.present();
        });
    }
    let add = gtk::Button::with_label(t("加入清理项", "Add to cleanup list"));
    {
        let checked = checked.clone();
        let pending = pending.clone();
        let labels = labels.clone();
        let base = base.clone();
        let items = items.clone();
        let status = status.clone();
        let clean = clean.clone();
        add.connect_clicked(move |_| {
            let picked: Vec<usize> = std::mem::take(&mut *checked.borrow_mut())
                .into_iter()
                .collect();
            if picked.is_empty() {
                status.set_text(batch.hint_check());
                return;
            }
            let mut newly = Vec::new();
            {
                let mut waiting = pending.borrow_mut();
                for index in picked {
                    if waiting.insert(index) {
                        newly.push(index);
                    }
                }
            }
            if newly.is_empty() {
                status.set_text(batch.hint_duplicate());
                return;
            }
            let added = newly.len();
            for index in newly {
                let text = format!(
                    "{} · {}",
                    base[index],
                    t("已加入清理项", "added to cleanup list")
                );
                labels.splice(index as u32, 1, &[text.as_str()]);
            }
            let (count, total) = {
                let waiting = pending.borrow();
                let total: u128 = waiting
                    .iter()
                    .filter_map(|&index| items[index].size())
                    .sum();
                (waiting.len(), total)
            };
            status.set_text(&batch.status(count, total, added));
            clean.set_sensitive(true);
        });
    }
    footer.append(&add);
    footer.append(&clean);
    page.append(&footer);
    page
}

/// Compare Go module semantic versions (including pseudo-version prereleases).
fn go_version_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    fn parts(v: &str) -> (Vec<u64>, Option<Vec<&str>>) {
        let v = v
            .strip_prefix('v')
            .unwrap_or(v)
            .split('+')
            .next()
            .unwrap_or("");
        let (core, pre) = v.split_once('-').map_or((v, None), |(c, p)| (c, Some(p)));
        let nums = core.split('.').map(|n| n.parse().unwrap_or(0)).collect();
        (nums, pre.map(|p| p.split('.').collect()))
    }
    let (av, ap) = parts(a);
    let (bv, bp) = parts(b);
    for (x, y) in av.iter().zip(&bv) {
        match x.cmp(y) {
            std::cmp::Ordering::Equal => {}
            other => return other,
        }
    }
    match av.len().cmp(&bv.len()) {
        std::cmp::Ordering::Equal => {}
        other => return other,
    }
    match (ap, bp) {
        (None, None) => std::cmp::Ordering::Equal,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (Some(_), None) => std::cmp::Ordering::Less,
        (Some(x), Some(y)) => {
            for (x, y) in x.iter().zip(&y) {
                let ordering = match (x.parse::<u64>(), y.parse::<u64>()) {
                    (Ok(x), Ok(y)) => x.cmp(&y),
                    (Ok(_), Err(_)) => std::cmp::Ordering::Less,
                    (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
                    (Err(_), Err(_)) => x.cmp(y),
                };
                if !ordering.is_eq() {
                    return ordering;
                }
            }
            x.len().cmp(&y.len())
        }
    }
}

#[cfg(test)]
mod go_version_tests {
    use super::go_version_cmp;
    use std::cmp::Ordering;

    #[test]
    fn compares_go_module_versions() {
        assert_eq!(go_version_cmp("v1.10.0", "v1.9.0"), Ordering::Greater);
        assert_eq!(go_version_cmp("v1.2.0", "v1.2.0-rc.1"), Ordering::Greater);
        assert_eq!(
            go_version_cmp("v1.2.0-rc.10", "v1.2.0-rc.2"),
            Ordering::Greater
        );
    }
}
