use super::*;
use diskcleaner_linux::{
    cleanup::{CleanupPlan, State},
    duplicates::{self, Duplicates},
};
use std::collections::{BTreeSet, HashMap};

#[derive(Default)]
pub(super) struct Basket {
    pub selected: BTreeSet<usize>,
    pub protected: Vec<PathBuf>,
    pub groups: Duplicates,
    pub ids: Arc<HashMap<(u64, u64), usize>>,
    pub receipts: Vec<trash::Receipt>,
    pub checked: bool,
    pub busy: bool,
    pub revision: u64,
}
impl Ui {
    pub(super) fn message(&self, title: &str, text: &str) {
        let d = gtk::Dialog::builder()
            .title(title)
            .modal(true)
            .transient_for(&self.win)
            .default_width(660)
            .default_height(360)
            .build();
        let body = gtk::TextView::builder()
            .editable(false)
            .wrap_mode(gtk::WrapMode::Char)
            .build();
        body.buffer().set_text(text);
        d.content_area().append(&scroll(&body));
        d.add_button("关闭", gtk::ResponseType::Close);
        d.connect_response(|d, _| d.close());
        d.present()
    }
    pub(super) fn find_duplicates(&mut self) {
        let Some(s) = self.source.clone() else { return };
        if self.basket.checked {
            self.special.set_active(Some(1));
            self.query();
            return;
        }
        self.invalidate();
        self.cancel.set_visible(true);
        self.status.set_text("正在对整个扫描范围查重…");
        let (tx, ver, stop) = (self.tx.clone(), self.version, self.stop.clone());
        thread::spawn(move || {
            if let Some(d) = duplicates::find(&s, &stop) {
                emit(&tx, Event::Found(ver, d))
            }
        });
    }
    pub(super) fn found(&mut self, d: Duplicates) {
        let Some(s) = &self.source else { return };
        let mut ids = HashMap::new();
        for (g, items) in d.groups.iter().enumerate() {
            for &i in items {
                ids.insert(s.nodes()[i].identity, g + 1);
            }
        }
        self.note = format!(
            "{} 组重复文件 · {} 项无法核实",
            d.groups.len(),
            d.unreadable
        );
        self.basket.ids = Arc::new(ids);
        self.basket.groups = d;
        self.basket.checked = true;
        self.basket.revision += 1;
        self.special.set_active(Some(1));
        self.scope = 0;
        self.kind.set_active(Some(0));
        self.ext.set_active(Some(0));
        self.expr.set_text("");
        self.query();
    }
    pub(super) fn review(&self, restore: bool) {
        let paths: Vec<_> = if restore {
            self.basket
                .receipts
                .iter()
                .enumerate()
                .map(|(i, r)| (i, r.original.clone()))
                .collect()
        } else if let Some(v) = &self.view {
            self.basket
                .selected
                .iter()
                .map(|&i| (i, v.snap.path(i)))
                .collect()
        } else {
            vec![]
        };
        if paths.is_empty() {
            self.status.set_text(if restore {
                "本次会话没有可确认的回收记录，请查看系统回收站"
            } else {
                "待清理清单为空"
            });
            return;
        }
        let d = gtk::Dialog::builder()
            .title(if restore {
                "恢复到原位置"
            } else {
                "待清理清单"
            })
            .modal(true)
            .transient_for(&self.win)
            .default_width(700)
            .default_height(430)
            .build();
        let content = d.content_area();
        content.append(&gtk::Label::new(Some(if restore {
            "选择一项恢复。遇到同名文件将取消。"
        } else {
            "取消勾选可撤回。目录包含全部子项；请核对完整路径。"
        })));
        let labels = gtk::StringList::new(&[]);
        let mut ids = Vec::with_capacity(paths.len());
        for (id, path) in paths {
            let suffix = if restore {
                String::new()
            } else if let Some(view) = &self.view {
                let n = &view.snap.nodes()[id];
                if n.directory {
                    " · 整个目录".into()
                } else {
                    format!(" · {}", bytes(n.logical.into()))
                }
            } else {
                String::new()
            };
            labels.append(&format!("{path:?}{suffix}"));
            ids.push(id);
        }
        // Recycle row widgets as the user scrolls, including very large filtered plans.
        let selection = gtk::NoSelection::new(Some(labels));
        let picks = Rc::new(RefCell::new(if restore {
            BTreeSet::new()
        } else {
            ids.iter().copied().collect()
        }));
        let ids = Rc::new(ids);
        let selected = picks.clone();
        let keys = ids.clone();
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(move |_, item| {
            let row = gtk::Box::new(Horizontal, 6);
            let check = gtk::CheckButton::new();
            let item_ref = item.downgrade();
            let selected = selected.clone();
            let keys = keys.clone();
            check.connect_toggled(move |button| {
                if let Some(row) = item_ref.upgrade()
                    && let Some(&id) = keys.get(row.position() as usize)
                {
                    if button.is_active() {
                        selected.borrow_mut().insert(id);
                    } else {
                        selected.borrow_mut().remove(&id);
                    }
                }
            });
            row.append(&check);
            let title = label("");
            title.set_hexpand(true);
            row.append(&title);
            item.set_child(Some(&row));
        });
        let active = picks.clone();
        factory.connect_bind(move |_, item| {
            if let Some(value) = item.item().and_downcast::<gtk::StringObject>()
                && let Some(row) = item.child()
                && let Some(title) = row.last_child().and_downcast::<gtk::Label>()
            {
                if let Some(check) = row.first_child().and_downcast::<gtk::CheckButton>() {
                    let checked = active.borrow().contains(&ids[item.position() as usize]);
                    check.set_active(checked);
                }
                title.set_text(&value.string());
                title.set_tooltip_text(Some(&value.string()));
            }
        });
        let list = gtk::ListView::new(Some(selection.clone()), Some(factory));
        content.append(&scroll(&list));
        d.add_button("取消", gtk::ResponseType::Cancel);
        if !restore {
            d.add_button("保存清单", gtk::ResponseType::Apply);
        }
        d.add_button(
            if restore {
                "恢复选中项"
            } else {
                "预览回收"
            },
            gtk::ResponseType::Accept,
        );
        let tx = self.tx.clone();
        let rev = self.basket.revision;
        d.connect_response(move |d, r| {
            if matches!(r, gtk::ResponseType::Accept | gtk::ResponseType::Apply) {
                if restore && picks.borrow().len() != 1 {
                    d.set_title(Some("请只勾选一项再恢复"));
                    return;
                }
                let selected = std::mem::take(&mut *picks.borrow_mut());
                if restore {
                    if let Some(&id) = selected.first() {
                        emit(&tx, Event::Restore(id))
                    }
                } else {
                    emit(
                        &tx,
                        Event::Review(rev, selected, r == gtk::ResponseType::Accept),
                    )
                }
            }
            d.close()
        });
        d.present()
    }
    pub(super) fn preview(&mut self) {
        let Some(s) = self.source.clone() else { return };
        let plan = match CleanupPlan::freeze(
            s,
            &self.basket.selected,
            &self.basket.groups,
            self.basket.protected.clone(),
        ) {
            Ok(p) => p,
            Err(e) => {
                self.message("无法回收", &e);
                return;
            }
        };
        let (files, logical) = plan.summary();
        let paths = plan.paths().map(|p| format!("{p:?}")).collect::<Vec<_>>();
        let d = gtk::Dialog::builder()
            .title("确认移入系统回收站")
            .modal(true)
            .transient_for(&self.win)
            .default_width(700)
            .default_height(380)
            .build();
        let body = gtk::TextView::builder()
            .editable(false)
            .wrap_mode(gtk::WrapMode::Char)
            .build();
        let guard = if self.basket.checked {
            "已识别的重复组必须保留独立副本。"
        } else {
            "当前快照未查重；如需副本保护，请取消并先查重。"
        };
        body.buffer().set_text(&format!("{guard}\n合并父子项后共 {} 项，包含 {files} 个文件，逻辑大小 {logical} B。目录将整体移入回收站。\n移入不等于释放空间；恢复取决于系统后端。失败不会永久删除。\n\n{}",paths.len(),paths.join("\n")));
        d.content_area().append(&scroll(&body));
        d.add_button("取消", gtk::ResponseType::Cancel);
        d.add_button("确认移入回收站", gtk::ResponseType::Accept)
            .add_css_class("destructive-action");
        d.set_default_response(gtk::ResponseType::Cancel);
        let tx = self.tx.clone();
        let revision = self.basket.revision;
        let plan = RefCell::new(Some(plan));
        d.connect_response(move |d, r| {
            if r == gtk::ResponseType::Accept
                && let Some(p) = plan.take()
            {
                emit(&tx, Event::Execute(revision, Box::new(p)))
            }
            d.close()
        });
        d.present()
    }
    pub(super) fn execute(&mut self, plan: CleanupPlan) {
        self.invalidate();
        self.basket.busy = true;
        self.cancel.set_visible(true);
        self.status.set_text("正在复核并回收…");
        let (tx, c) = (self.tx.clone(), self.stop.clone());
        thread::spawn(move || recycle_plan(plan, c, tx, None));
    }
    pub(super) fn restore(&mut self, i: usize) {
        let Some(r) = self.basket.receipts.get(i).cloned() else {
            return;
        };
        self.basket.busy = true;
        self.status.set_text("正在恢复…");
        let tx = self.tx.clone();
        thread::spawn(move || {
            let (text, done) = match r.restore() {
                Ok(()) => (format!("已恢复 {:?}", r.original), Some(i)),
                Err(e) => (format!("恢复失败：{e}"), None),
            };
            emit(&tx, Event::Completed(text, vec![], done))
        });
    }
}

pub(super) fn recycle_plan(
    plan: CleanupPlan,
    c: Arc<AtomicBool>,
    tx: Sender<Event>,
    special: Option<diskcleaner_linux::special::Candidate>,
) {
    let mut batch = trash::Batch::start();
    let reports = plan.execute(&c, |p| {
        if let Some(item) = &special {
            diskcleaner_linux::special::check_browser(item)?
        }
        batch.recycle(p)
    });
    let receipts = batch.finish();
    let identified: std::collections::HashSet<_> = receipts.iter().map(|r| &r.original).collect();
    let mut text = String::new();
    for report in reports {
        let state = match report.state {
            State::Recycled => {
                if identified.contains(&report.path) {
                    "已回收".into()
                } else {
                    "已回收，无法自动定位，请从系统回收站恢复".into()
                }
            }
            State::Skipped(e) => format!("已跳过：{e}"),
            State::Failed(e) => format!("失败：{e}"),
            State::NotRun => "未执行".into(),
        };
        text.push_str(&format!("{:?}  {state}\n", report.path))
    }
    emit(&tx, Event::Completed(text, receipts, None))
}
