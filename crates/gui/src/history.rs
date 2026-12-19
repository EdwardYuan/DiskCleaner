use super::*;
use diskcleaner_core::{i18n::t, trf};
use diskcleaner_linux::{
    history::{Result, Store, Summary},
    schedule,
};

fn job(tx: Sender<Event>, work: impl FnOnce() -> Result<Event> + Send + 'static) {
    thread::spawn(move || {
        emit(
            &tx,
            work().unwrap_or_else(|e| {
                Event::Notice(trf!("操作未完成：{}", "Operation incomplete: {}", e))
            }),
        )
    });
}
fn panel(win: &gtk::ApplicationWindow, title: &str) -> (gtk::Dialog, gtk::Box) {
    let d = gtk::Dialog::builder()
        .title(title)
        .transient_for(win)
        .modal(true)
        .default_width(630)
        .build();
    let body = gtk::Box::new(Vertical, 10);
    for name in ["margin-top", "margin-bottom", "margin-start", "margin-end"] {
        body.set_property(name, 16)
    }
    d.content_area().append(&body);
    d.add_button(t("关闭", "Close"), gtk::ResponseType::Close);
    d.connect_response(|d, _| d.close());
    (d, body)
}
impl Ui {
    pub(super) fn save_snapshot(&self) {
        let (Some(view), Some(mut meta)) = (self.view.clone(), self.metadata.clone()) else {
            self.status
                .set_text(t("请先完成扫描", "Please finish a scan first"));
            return;
        };
        if self.cancel.is_visible() {
            self.status.set_text(t(
                "请等待当前统计完成",
                "Please wait for the current summarization to finish",
            ));
            return;
        }
        self.status
            .set_text(t("正在保存当前范围…", "Saving the current scope…"));
        job(self.tx.clone(), move || {
            let q = &view.q;
            let mut visible = vec![false; view.snap.nodes().len()];
            let mut work = vec![q.scope];
            while let Some(i) = work.pop() {
                visible[i] = true;
                work.extend(&view.children[i])
            }
            let mut filter = q.expression.clone();
            if let Some(kind) = &q.kind {
                filter.push_str(&format!(";kind={kind}"))
            }
            if let Some(ext) = &q.ext {
                filter.push_str(&format!(";ext={}", ext.to_string_lossy()))
            }
            if q.empty_only {
                filter = "empty-only".into()
            }
            if q.duplicates.is_some() {
                filter.push_str(";duplicate-only")
            }
            let root = (q.scope != 0).then(|| view.snap.path(q.scope));
            meta.focus(root.as_deref(), &filter);
            let id =
                Store::open()?.save_view(&view.snap, &view.data, &meta, q.scope, |i| visible[i])?;
            Ok(Event::Notice(trf!(
                "已保存快照 #{}，可在「历史与报告」比较或导出。",
                "Saved snapshot #{}, which can be compared or exported in History & reports.",
                id
            )))
        })
    }
    pub(super) fn load_history(&self) {
        job(self.tx.clone(), || {
            Ok(Event::Records(Store::open()?.list()?))
        })
    }
    pub(super) fn history_dialog(&self, records: Vec<Summary>) {
        let (d, body) = panel(&self.win, t("历史与报告", "History & reports"));
        if records.is_empty() {
            body.append(&label(t(
                "没有快照，请先保存当前扫描范围。",
                "No snapshots yet. Save the current scan scope first.",
            )));
            d.present();
            return;
        }
        let old = gtk::ComboBoxText::new();
        let new = gtk::ComboBoxText::new();
        for record in &records {
            let date = glib::DateTime::from_unix_local(record.timestamp)
                .and_then(|v| v.format("%Y-%m-%d %H:%M"))
                .map(|s| s.to_string())
                .unwrap_or_default();
            let caption = format!(
                "#{} · {date} · {} · {} · {}",
                record.id,
                if record.complete {
                    t("完整", "Complete")
                } else {
                    t("部分", "Partial")
                },
                bytes(record.allocated),
                record.root.display()
            );
            for c in [&old, &new] {
                c.append(
                    Some(&record.id.to_string()),
                    &caption.chars().take(80).collect::<String>(),
                )
            }
        }
        old.set_active(Some(u32::from(records.len() > 1)));
        new.set_active(Some(0));
        body.append(&label(t("基准快照", "Baseline snapshot")));
        body.append(&old);
        body.append(&label(t(
            "目标快照（也是导出对象）",
            "Target snapshot (also exported)",
        )));
        body.append(&new);
        let (a, b, tx, weak) = (old.clone(), new.clone(), self.tx.clone(), d.downgrade());
        let compare = button(
            t("比较变化与目录增长", "Compare changes and growth"),
            move || {
                if let (Some(x), Some(y)) = (a.active_id(), b.active_id()) {
                    if let Some(d) = weak.upgrade() {
                        d.close()
                    }
                    job(tx.clone(), move || {
                        Ok(Event::Notice(Store::open()?.diff(x.parse()?, y.parse()?)?))
                    })
                }
            },
        );
        compare.set_sensitive(records.len() > 1);
        body.append(&compare);
        let row = gtk::Box::new(Horizontal, 6);
        for suffix in ["json", "csv", "html"] {
            let (target, tx, owner) = (new.clone(), self.tx.clone(), d.downgrade());
            row.append(&button(
                &trf!("导出 {}", "Export {}", suffix.to_uppercase()),
                move || {
                    let (Some(id), Some(parent)) = (target.active_id(), owner.upgrade()) else {
                        return;
                    };
                    let file = gtk::FileChooserDialog::new(
                        Some(t("导出报告", "Export report")),
                        Some(&parent),
                        gtk::FileChooserAction::Save,
                        &[
                            (t("取消", "Cancel"), gtk::ResponseType::Cancel),
                            (t("保存", "Save"), gtk::ResponseType::Accept),
                        ],
                    );
                    file.set_current_name(&format!("diskcleaner-{id}.{suffix}"));
                    let tx = tx.clone();
                    file.connect_response(move |f, r| {
                        if r == gtk::ResponseType::Accept
                            && let Some(path) = f.file().and_then(|x| x.path())
                        {
                            let id = id.clone();
                            parent.close();
                            job(tx.clone(), move || {
                                Store::open()?.export(id.parse()?, &path)?;
                                Ok(Event::Notice(trf!("已导出 {:?}", "Exported {:?}", path)))
                            })
                        }
                        f.close()
                    });
                    file.present();
                },
            ));
        }
        body.append(&row);
        let (tx, owner) = (self.tx.clone(), d.downgrade());
        let clear = button(
            t("清除全部历史…", "Clear all history…"),
            move || {
                let Some(parent) = owner.upgrade() else {
                    return;
                };
                let ask = gtk::MessageDialog::builder()
                    .modal(true)
                    .transient_for(&parent)
                    .text(t(
                        "清除全部快照？已导出的报告不会删除。",
                        "Clear all snapshots? Exported reports will not be deleted.",
                    ))
                    .build();
                ask.add_button(t("取消", "Cancel"), gtk::ResponseType::Cancel);
                ask.add_button(t("清除", "Clear"), gtk::ResponseType::Accept);
                let tx = tx.clone();
                ask.connect_response(move |a, r| {
                    a.close();
                    if r == gtk::ResponseType::Accept {
                        parent.close();
                        job(tx.clone(), || {
                            Ok(Event::Notice(trf!(
                                "已清除 {} 个快照",
                                "Cleared {} snapshots",
                                Store::open()?.clear()?
                            )))
                        })
                    }
                });
                ask.present()
            },
        );
        body.append(&clear);
        d.present()
    }
    pub(super) fn timer_status(&self) {
        job(self.tx.clone(), || {
            Ok(Event::TimerStatus(schedule::status()?))
        })
    }
    pub(super) fn timer_dialog(&self, status: &str) {
        let (d, body) = panel(&self.win, t("每日定时任务", "Daily schedule"));
        let info = label(status);
        info.set_tooltip_text(Some(status));
        body.append(&info);
        let root = self.view.as_ref().map(|v| v.snap.path(v.q.scope));
        let path = root.as_ref().map_or_else(
            || {
                t(
                    "先扫描并进入要定时扫描的目录",
                    "Scan and enter the directory to schedule first",
                )
                .into()
            },
            |p| {
                trf!(
                    "扫描整个目录（不套用视图筛选）：{:?}",
                    "Scan the entire directory (without the view filter): {:?}",
                    p
                )
            },
        );
        let summary = label(&path);
        summary.set_tooltip_text(Some(&path));
        body.append(&summary);
        let time = gtk::Entry::builder().text("02:00").build();
        body.append(&label(t(
            "每日 UTC 时间 HH:MM（02:00 UTC = 北京时间 10:00）",
            "Daily UTC time HH:MM (02:00 UTC = 10:00 China Standard Time)",
        )));
        body.append(&time);
        let allow = gtk::CheckButton::with_label(t(
            "授权回收该范围内至少 30 天的标准缩略图（默认仅扫描）",
            "Authorize recycling standard thumbnails at least 30 days old in this scope (scan only by default)",
        ));
        body.append(&allow);
        let (tx, owner) = (self.tx.clone(), d.downgrade());
        let enabled = root.is_some();
        let save = button(
            t("创建或替换每日任务", "Create or replace daily task"),
            move || {
                let Some(path) = root.clone() else { return };
                let at = time.text().to_string();
                let clean = allow.is_active();
                if let Some(d) = owner.upgrade() {
                    d.close()
                }
                job(tx.clone(), move || {
                    let cli = std::env::current_exe()?.with_file_name("diskcleaner-cli");
                    schedule::set(&cli, &path, &at, clean)?;
                    Ok(Event::Notice(schedule::status()?))
                })
            },
        );
        save.set_sensitive(enabled);
        body.append(&save);
        let (tx, owner) = (self.tx.clone(), d.downgrade());
        body.append(&button(
            t("撤销授权并禁用", "Revoke authorization and disable"),
            move || {
                if let Some(d) = owner.upgrade() {
                    d.close()
                }
                job(tx.clone(), || {
                    schedule::disable()?;
                    Ok(Event::Notice(
                        t("定时任务已禁用", "Scheduled task disabled").into(),
                    ))
                })
            },
        ));
        d.present()
    }
}
