use super::*;
use diskcleaner_core::{i18n::t, trf};
use diskcleaner_linux::special::{self, Candidate, Category, Inventory, Prepared, Rule};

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
            .default_width(780)
            .default_height(560)
            .build();
        let column = gtk::Box::new(Vertical, 12);
        for edge in ["margin-top", "margin-bottom", "margin-start", "margin-end"] {
            column.set_property(edge, 14)
        }
        let title = label(&trf!(
            "{} 个候选 · 每次仅处理一个目标",
            "{} candidates · process one target at a time",
            inventory.candidates.len()
        ));
        title.add_css_class("title-2");
        column.append(&title);

        // Group candidates into ordered, per-category tab pages.
        let mut pages: Vec<(Category, Vec<Candidate>)> = Vec::new();
        for item in inventory.candidates {
            let category = item.rule().category();
            match pages.last_mut() {
                Some((last, items)) if *last == category => items.push(item),
                _ => pages.push((category, vec![item])),
            }
        }

        let notebook = gtk::Notebook::builder()
            .vexpand(true)
            .hexpand(true)
            .build();
        for (category, items) in pages {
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
                            use std::fmt::Write;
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
            let tab = gtk::Label::new(Some(category.label()));
            notebook.append_page(&scroll(&page), Some(&tab));
        }
        column.append(&notebook);

        for note in inventory.notes {
            let detail = gtk::Label::new(Some(&note));
            detail.set_xalign(0.);
            detail.set_wrap(true);
            detail.set_wrap_mode(gtk::pango::WrapMode::Char);
            detail.add_css_class("dim-label");
            column.append(&detail);
        }
        dialog.content_area().append(&column);
        dialog.add_button(t("关闭", "Close"), gtk::ResponseType::Close);
        dialog.connect_response(|d, _| d.close());
        dialog.present();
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
                    clean::recycle_plan(plan, stop, tx, Some(item));
                    return;
                }
                Ok(Prepared::External(msg)) => msg,
                Err(e) => trf!("未完成：{}", "Incomplete: {}", e),
            };
            emit(&tx, Event::Completed(text, vec![], None))
        });
    }
}
