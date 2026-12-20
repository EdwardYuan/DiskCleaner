use super::*;
use diskcleaner_core::{Node, SnapshotId};
use std::time::Instant;
fn sample() -> Arc<Snapshot> {
    let mut nodes = vec![];
    for (name, parent, dir, size) in [
        ("root", None, true, 0),
        ("docs", Some(0), true, 0),
        ("a.TXT", Some(1), false, 90),
        ("b.mp3", Some(0), false, 10),
        ("empty", Some(0), true, 0),
    ] {
        nodes.push(Node {
            name: name.into(),
            parent,
            directory: dir,
            logical: size,
            allocated: size * 2,
            identity: (0, nodes.len() as u64),
            links: 1,
            mount: 1,
            modified: 0,
            accessed: 0,
            changed: (0, 0),
            omitted: false,
            incomplete: false,
        })
    }
    Arc::new(Snapshot::new(SnapshotId(1), nodes).unwrap())
}

#[test]
fn three_geometries_match_the_list() {
    let v = View::build(sample(), Query::default(), &AtomicBool::new(false)).unwrap();
    assert_eq!(v.size(0), 200);
    assert_eq!(v.children[0], [1, 3, 4]);
    for (mode, x, y) in [(0, 20., 10.), (1, 20., 10.), (2, 375., 300.)] {
        let tiles = chart::layout(&v, mode, 600., 600.);
        assert_eq!(
            tiles.iter().rev().find(|t| t.contains(x, y)).unwrap().id,
            Some(1)
        );
        assert!(tiles.iter().any(|t| t.id == Some(2)));
        assert!(tiles.iter().any(|t| t.id == Some(3)));
    }
    let filtered = View::build(
        sample(),
        Query {
            kind: Some("文档".into()),
            ext: Some("txt".into()),
            logical: true,
            ..Default::default()
        },
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(filtered.children[0], [1]);
    assert_eq!(filtered.size(0), 90);
    let zero = View::build(
        sample(),
        Query {
            scope: 4,
            ..Default::default()
        },
        &AtomicBool::new(false),
    )
    .unwrap();
    assert!(zero.info(4).contains('—'));
    assert!(chart::layout(&zero, 0, 800., 600.).is_empty())
}

fn until(ok: impl Fn() -> bool) {
    let start = Instant::now();
    let ctx = glib::MainContext::default();
    while !ok() {
        assert!(start.elapsed() < Duration::from_secs(8));
        ctx.iteration(false);
        thread::sleep(Duration::from_millis(2))
    }
}

#[test]
#[ignore = "requires a display; run scripts/check-p2.sh"]
fn gtk_flow() {
    gtk::init().unwrap();
    let app = gtk::Application::builder()
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(None::<&gio::Cancellable>).unwrap();
    let expected_lang = i18n::detect_from_env();
    let expected_dark = settings::system_prefers_dark();
    let ui = setup(&app);
    let settings = gtk::Settings::default().unwrap();
    assert_eq!(
        settings.is_gtk_application_prefer_dark_theme(),
        expected_dark
    );
    let theme_combo = ui.borrow().theme_combo.clone();
    let add = ui.borrow().add.clone();
    let lang_combo = ui.borrow().lang_combo.clone();
    let kind_combo = ui.borrow().kind.clone();
    assert_eq!(i18n::language(), expected_lang);
    theme_combo.set_active(Some(1));
    assert!(!settings.is_gtk_application_prefer_dark_theme());
    theme_combo.set_active(Some(2));
    assert!(settings.is_gtk_application_prefer_dark_theme());
    theme_combo.set_active(Some(0));
    assert_eq!(
        settings.is_gtk_application_prefer_dark_theme(),
        expected_dark
    );
    lang_combo.set_active(Some(1));
    assert_eq!(i18n::language(), Lang::En);
    assert_eq!(add.label().as_deref(), Some("＋  Add folder"));
    assert_eq!(kind_combo.active_text().as_deref(), Some("All categories"));
    lang_combo.set_active(Some(0));
    assert_eq!(i18n::language(), Lang::Zh);
    assert_eq!(add.label().as_deref(), Some("＋  添加目录"));
    assert_eq!(kind_combo.active_text().as_deref(), Some("全部类别"));
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    ui.borrow_mut().scan(root.clone());
    until(|| !ui.borrow().tiles.is_empty());
    let source = ui.borrow().source.clone().unwrap();
    let expected = source
        .analyze(None, |_| true, 10, &AtomicBool::new(false))
        .unwrap()
        .total;
    println!("GUI: {:?}", expected);
    let v = ui.borrow();
    assert_eq!(v.view.as_ref().unwrap().data.total, expected);
    let dir = source.nodes().iter().position(|n| n.name == "src").unwrap();
    let file = source
        .nodes()
        .iter()
        .position(|n| n.name == "Cargo.toml")
        .unwrap();
    let mode = v.mode.clone();
    let kind = v.kind.clone();
    let metric = v.metric.clone();
    drop(v);
    ui.borrow_mut().select(file);
    for n in [1, 2, 3, 0] {
        mode.set_active(Some(n));
        until(|| {
            let u = ui.borrow();
            if n == 3 {
                !u.canvas.is_visible()
            } else {
                u.canvas.is_visible() && !u.tiles.is_empty()
            }
        });
        assert_eq!(ui.borrow().selected, Some(file));
    }
    ui.borrow_mut().handle(Event::Enter(dir));
    until(|| ui.borrow().view.as_ref().unwrap().q.scope == dir);
    let ver = ui.borrow().version;
    ui.borrow_mut().handle(Event::Enter(0));
    kind.set_active(Some(1));
    kind.set_active(Some(0));
    metric.set_active(Some(1));
    until(|| {
        let u = ui.borrow();
        let v = u.view.as_ref().unwrap();
        v.q.scope == 0 && v.q.logical && v.q.kind.is_none()
    });
    ui.borrow_mut()
        .handle(Event::Done(ver, Err("stale".into()), false, 0, 0));
    assert_eq!(ui.borrow().view.as_ref().unwrap().data.total, expected);
    ui.borrow_mut().scan(root);
    ui.borrow_mut().handle(Event::Cancel);
    assert!(ui.borrow().view.is_none());
    let tmp = std::env::temp_dir().join(format!("diskcleaner-p2-{}", std::process::id()));
    std::fs::create_dir(&tmp).unwrap();
    ui.borrow_mut().scan(tmp.clone());
    until(|| ui.borrow().view.is_some());
    assert!(ui.borrow().detail.text().contains("没有"));
    let long = "文件".repeat(35);
    for n in 0..160 {
        std::fs::write(tmp.join(format!("{long}{n:03}.txt")), b"data").unwrap();
    }
    ui.borrow_mut().scan(tmp.clone());
    until(|| !ui.borrow().tiles.is_empty());
    assert!(ui.borrow().tiles.iter().any(|t| t.id.is_none()));
    ui.borrow_mut().handle(Event::Page(3));
    let id = ui.borrow().row(9).unwrap();
    ui.borrow_mut().select(id);
    assert!(ui.borrow().detail.tooltip_text().unwrap().contains(&long));
    assert!(ui.borrow().row(10).is_none());
    ui.borrow_mut().handle(Event::Find);
    until(|| {
        ui.borrow()
            .view
            .as_ref()
            .is_some_and(|v| v.q.duplicates.is_some())
    });
    assert_eq!(ui.borrow().basket.groups.groups[0].len(), 160);
    let ver = ui.borrow().version;
    ui.borrow_mut()
        .handle(Event::Action(ver, RowAction::AddCleanup, id));
    assert_eq!(ui.borrow().basket.selected.len(), 1);
    ui.borrow().review(false);
    let dialog = |title: &str| {
        gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
            .find(|w| w.title().as_deref() == Some(title))
    };
    until(|| dialog("待清理清单").is_some());
    dialog("待清理清单")
        .unwrap()
        .response(gtk::ResponseType::Accept);
    until(|| dialog("确认移入系统回收站").is_some());
    dialog("确认移入系统回收站")
        .unwrap()
        .response(gtk::ResponseType::Cancel);
    assert_eq!(std::fs::read_dir(&tmp).unwrap().count(), 160);
    ui.borrow().expr.set_text("re=[");
    ui.borrow_mut().query();
    assert!(ui.borrow().view.is_none());
    let inventory = diskcleaner_linux::special::Inventory {
        candidates: vec![],
        notes: vec![diskcleaner_linux::special::Note::general(
            "测试：工具不可用",
        )],
    };
    ui.borrow().show_special(inventory);
    until(|| dialog("Linux 专项清理").is_some());
    dialog("Linux 专项清理")
        .unwrap()
        .response(gtk::ResponseType::Close);
    ui.borrow().timer_dialog("测试 · 未启用");
    until(|| dialog("每日定时任务").is_some());
    dialog("每日定时任务")
        .unwrap()
        .response(gtk::ResponseType::Close);
    ui.borrow()
        .history_dialog(vec![diskcleaner_linux::history::Summary {
            id: 1,
            timestamp: 1234567890,
            complete: true,
            root: tmp.clone(),
            files: 160,
            allocated: 655360,
        }]);
    until(|| dialog("历史与报告").is_some());
    dialog("历史与报告")
        .unwrap()
        .response(gtk::ResponseType::Close);
    std::fs::remove_dir_all(tmp).unwrap();
    ui.borrow().win.close()
}

#[test]
fn volume_titles_flag_btrfs_limitations() {
    let btrfs = VolumeEntry {
        path: "/mnt/data".into(),
        filesystem: "btrfs".into(),
        capacity: Some((1, 2)),
    };
    let title = btrfs.title();
    assert!(
        title.contains("btrfs") && title.contains("extent"),
        "{title}"
    );
    let ext4 = VolumeEntry {
        filesystem: "ext4".into(),
        ..btrfs
    };
    assert!(!ext4.title().contains("extent"), "{}", ext4.title());
}

#[test]
fn filtered_selection_never_includes_parent() {
    let stop = AtomicBool::new(false);
    let view = View::build(
        sample(),
        Query {
            filter: Some(diskcleaner_core::Filter::parse("glob=*.TXT").unwrap()),
            ..Default::default()
        },
        &stop,
    )
    .unwrap();
    assert_eq!(view.selection(1), [2]);
    assert_eq!(view.selection(0), [2]);
    let empty = View::build(
        sample(),
        Query {
            empty_only: true,
            ..Default::default()
        },
        &stop,
    )
    .unwrap();
    assert_eq!(empty.selection(0), [4]);
}

#[test]
#[ignore = "release-mode Cairo draw benchmark"]
fn chart_resize_benchmark() {
    use gtk::cairo::{Context, Format, ImageSurface};

    let mut nodes = Vec::new();
    for (name, parent, directory, logical) in std::iter::once(("root".to_owned(), None, true, 0))
        .chain((0..800).map(|i| (format!("entry-{i:04}.txt"), Some(0), false, 512 + i * 32)))
    {
        nodes.push(Node {
            name: name.into(),
            parent,
            directory,
            logical,
            allocated: logical,
            identity: (0, nodes.len() as u64),
            links: 1,
            mount: 1,
            modified: 0,
            accessed: 0,
            changed: (0, 0),
            omitted: false,
            incomplete: false,
        });
    }
    let snapshot = Arc::new(Snapshot::new(SnapshotId(1), nodes).unwrap());
    let view = View::build(snapshot, Query::default(), &AtomicBool::new(false)).unwrap();
    let surface = ImageSurface::create(Format::ARgb32, 1280, 820).unwrap();
    let context = Context::new(&surface).unwrap();
    for mode in 0..3 {
        for round in 1..=5 {
            let mut samples = Vec::new();
            for step in 0..60 {
                let start = Instant::now();
                let tiles = chart::layout(&view, mode, 1020. + f64::from(step) * 4., 780.);
                chart::draw(&context, &view, &tiles, Some(300));
                surface.flush();
                samples.push(start.elapsed().as_secs_f64() * 1000.);
            }
            samples.sort_by(f64::total_cmp);
            println!(
                "mode={mode} round={round} median_ms={:.3} p95_ms={:.3} max_ms={:.3}",
                samples[30], samples[56], samples[59]
            );
        }
    }
}

#[test]
#[ignore = "needs Xvfb and the disposable million-file fixture"]
fn snapshot_resident_benchmark() {
    fn resident_kib() -> u64 {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        status
            .lines()
            .find_map(|line| line.strip_prefix("VmRSS:"))
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .parse()
            .unwrap()
    }

    let root = std::env::var_os("DISKCLEANER_BENCH_TREE").unwrap().into();
    gtk::init().unwrap();
    let app = gtk::Application::builder()
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(None::<&gio::Cancellable>).unwrap();
    let ui = setup(&app);
    until(|| ui.borrow().win.is_mapped());
    let before = resident_kib();
    let started = Instant::now();
    ui.borrow_mut().scan(root);
    let ctx = glib::MainContext::default();
    while ui.borrow().view.is_none() {
        assert!(
            started.elapsed() < Duration::from_secs(45),
            "view not ready"
        );
        ctx.iteration(false);
        thread::sleep(Duration::from_millis(2));
    }
    let resident = resident_kib();
    let files = ui.borrow().view.as_ref().unwrap().data.total.files;
    assert_eq!(files, 1_000_000);
    println!(
        "gui_snapshot files={files} seconds={:.3} initial_kib={before} resident_kib={resident} delta_kib={}",
        started.elapsed().as_secs_f64(),
        resident.saturating_sub(before),
    );
    ui.borrow().win.close();
}
