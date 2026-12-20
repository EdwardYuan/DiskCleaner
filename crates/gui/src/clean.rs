use super::*;
use diskcleaner_core::{i18n::t, trf};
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
    pub ids: Arc<crate::model::DuplicateMap>,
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
        d.add_button(t("关闭", "Close"), gtk::ResponseType::Close);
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
        self.status.set_text(t(
            "正在对整个扫描范围查重…",
            "Checking the entire scan for duplicates…",
        ));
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
                ids.insert(s.nodes()[i].identity, (g + 1, false));
            }
        }
        for (g, items) in d.shared.iter().enumerate() {
            for &i in items {
                ids.insert(s.nodes()[i].identity, (g + 1, true));
            }
        }
        self.note = Note::Duplicates {
            groups: d.groups.len(),
            shared: d.shared.len(),
            unreadable: d.unreadable,
        };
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
                t(
                    "本次会话没有可确认的回收记录，请查看系统回收站",
                    "No confirmed recycle records in this session; check the system trash",
                )
            } else {
                t("待清理清单为空", "The cleanup list is empty")
            });
            return;
        }
        let d = gtk::Dialog::builder()
            .title(if restore {
                t("恢复到原位置", "Restore to original location")
            } else {
                t("待清理清单", "Cleanup list")
            })
            .modal(true)
            .transient_for(&self.win)
            .default_width(700)
            .default_height(430)
            .build();
        let content = d.content_area();
        content.append(&gtk::Label::new(Some(if restore {
            t(
                "选择一项恢复。遇到同名文件将取消。",
                "Select one item to restore. Restoration is cancelled if the path already exists.",
            )
        } else {
            t(
                "取消勾选可撤回。目录包含全部子项；请核对完整路径。",
                "Unchecking removes an item from this plan. A directory includes all children; verify the full paths.",
            )
        })));
        let labels = gtk::StringList::new(&[]);
        let mut ids = Vec::with_capacity(paths.len());
        for (id, path) in paths {
            let suffix = if restore {
                String::new()
            } else if let Some(view) = &self.view {
                let n = &view.snap.nodes()[id];
                if n.directory {
                    trf!(" · 整个目录", " · entire directory")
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
        d.add_button(t("取消", "Cancel"), gtk::ResponseType::Cancel);
        if !restore {
            d.add_button(t("保存清单", "Save list"), gtk::ResponseType::Apply);
        }
        d.add_button(
            if restore {
                t("恢复选中项", "Restore selected")
            } else {
                t("预览回收", "Preview cleanup")
            },
            gtk::ResponseType::Accept,
        );
        let tx = self.tx.clone();
        let rev = self.basket.revision;
        d.connect_response(move |d, r| {
            if matches!(r, gtk::ResponseType::Accept | gtk::ResponseType::Apply) {
                if restore && picks.borrow().len() != 1 {
                    d.set_title(Some(t(
                        "请只勾选一项再恢复",
                        "Select exactly one item to restore",
                    )));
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
        let uses_btrfs = s.uses_btrfs();
        let plan = match CleanupPlan::freeze(
            s,
            &self.basket.selected,
            &self.basket.groups,
            self.basket.protected.clone(),
        ) {
            Ok(p) => p,
            Err(e) => {
                self.message(t("无法回收", "Cannot recycle"), &e);
                return;
            }
        };
        let est = plan.summary();
        let paths = plan.paths().map(|p| format!("{p:?}")).collect::<Vec<_>>();
        let d = gtk::Dialog::builder()
            .title(t("确认移入系统回收站", "Confirm moving to system trash"))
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
            t(
                "已识别的重复组必须保留独立副本。",
                "Each identified duplicate group must retain an independent copy.",
            )
        } else {
            t(
                "当前快照未查重；如需副本保护，请取消并先查重。",
                "This snapshot has not been checked for duplicates; cancel and run duplicate detection if you need copy protection.",
            )
        };
        let basis = if self.basket.checked {
            t(
                "已分配口径；共享 extent 依据查重时的 extent 比较",
                "allocated basis; shared extents from the duplicate check's extent comparison",
            )
        } else {
            t(
                "已分配口径；未查重，未识别 reflink 与快照共享 extent",
                "allocated basis; not checked for duplicates, reflink and snapshot shared extents are not detected",
            )
        };
        let retained = if est.retained_bytes > 0 {
            trf!(
                "\n清单外仍有硬链接的 {} 个 inode 对应 {} B，清空回收站后仍不会释放。",
                "\n{} inodes still have hard links outside this list; {} B stays allocated even after emptying the trash.",
                est.retained_inodes,
                est.retained_bytes
            )
        } else {
            String::new()
        };
        let shared = if est.shared_bytes > 0 {
            trf!(
                "\n已识别的共享 extent（reflink/快照副本）{} 个 inode 对应 {} B，删除不释放空间，未计入预计释放。",
                "\n{} inodes are known shared-extent copies (reflink/snapshot); their {} B free nothing when deleted and are excluded from the expected release.",
                est.shared_inodes,
                est.shared_bytes
            )
        } else {
            String::new()
        };
        let unknown = if est.unknown_bytes > 0 {
            trf!(
                "\n{} 个 inode 的 extent 无法读取，共享状态未知，按保守口径未计入预计释放。",
                "\n{} inodes have unreadable extent maps; sharing is unknown and they are excluded from the expected release.",
                est.unknown_inodes
            )
        } else {
            String::new()
        };
        let btrfs = if uses_btrfs {
            format!(
                "\n{}",
                t(
                    "该快照包含 btrfs 卷：共享 extent 仅对查重候选文件比较，其余文件未识别，预计释放可能偏大；可用 `btrfs filesystem du` 查看共享占用。",
                    "This snapshot includes btrfs: shared extents are compared only for duplicate candidates, other files are not checked, so the expected release may be overstated; use `btrfs filesystem du` to inspect sharing.",
                )
            )
        } else {
            String::new()
        };
        body.buffer().set_text(&trf!(
            "{}\n合并父子项后共 {} 项，包含 {} 个文件：已分配 {} B（同一 inode 只计一次），逻辑大小 {} B。\n清空回收站后预计释放 {} B（{}）。{}{}{}{}\n目录将整体移入回收站。移入不等于立即释放空间；恢复取决于系统后端。失败不会永久删除。\n\n{}",
            "{}\nAfter merging parent and child entries there are {} items containing {} files: {} B allocated (each inode counted once), {} B logical.\nExpected release after emptying the trash: {} B ({}).{}{}{}{}\nDirectories move to the trash as a whole. Moving does not immediately free space; restoration depends on the system backend. Failures never permanently delete files.\n\n{}",
            guard,
            paths.len(),
            est.files,
            est.allocated,
            est.logical,
            est.release,
            basis,
            retained,
            shared,
            unknown,
            btrfs,
            paths.join("\n")
        ));
        d.content_area().append(&scroll(&body));
        d.add_button(t("取消", "Cancel"), gtk::ResponseType::Cancel);
        d.add_button(
            t("确认移入回收站", "Move to trash"),
            gtk::ResponseType::Accept,
        )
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
        self.status
            .set_text(t("正在复核并回收…", "Validating and recycling…"));
        let (tx, c) = (self.tx.clone(), self.stop.clone());
        thread::spawn(move || recycle_plan(plan, c, tx, None));
    }
    pub(super) fn restore(&mut self, i: usize) {
        let Some(r) = self.basket.receipts.get(i).cloned() else {
            return;
        };
        self.basket.busy = true;
        self.status.set_text(t("正在恢复…", "Restoring…"));
        let tx = self.tx.clone();
        thread::spawn(move || {
            let (text, done) = match r.restore() {
                Ok(()) => (trf!("已恢复 {:?}", "Restored {:?}", r.original), Some(i)),
                Err(e) => (trf!("恢复失败：{}", "Restore failed: {}", e), None),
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
    let est = plan.summary();
    let items = plan.paths().count();
    let mut batch = trash::Batch::start();
    let reports = plan.execute(&c, |p| {
        if let Some(item) = &special {
            diskcleaner_linux::special::check_browser(item)?
        }
        batch.recycle(p)
    });
    let receipts = batch.finish();
    let identified: std::collections::HashSet<_> = receipts.iter().map(|r| &r.original).collect();
    let mut text = trf!(
        "清单共 {} 项、{} 个文件：已分配 {} B（同一 inode 只计一次），逻辑大小 {} B；清空回收站后预计释放 {} B（已分配口径；共享 extent 按可用的 extent 比较，其余未识别）。\n",
        "List: {} items, {} files: {} B allocated (each inode counted once), {} B logical; expected release after emptying the trash: {} B (allocated basis; shared extents from available extent comparison, others unknown).\n",
        items,
        est.files,
        est.allocated,
        est.logical,
        est.release
    );
    for report in reports {
        let state = match report.state {
            State::Recycled => {
                if identified.contains(&report.path) {
                    t("已回收", "Recycled").into()
                } else {
                    t(
                        "已回收，无法自动定位，请从系统回收站恢复",
                        "Recycled; cannot locate automatically, restore from system trash",
                    )
                    .into()
                }
            }
            State::Skipped(e) => trf!("已跳过：{}", "Skipped: {}", e),
            State::Failed(e) => trf!("失败：{}", "Failed: {}", e),
            State::NotRun => t("未执行", "Not run").into(),
        };
        text.push_str(&format!("{:?}  {state}\n", report.path))
    }
    emit(&tx, Event::Completed(text, receipts, None))
}
