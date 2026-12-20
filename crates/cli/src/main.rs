mod history;
use diskcleaner_core::{
    i18n::{detect_from_env, set_language, t},
    trf,
};
use diskcleaner_linux::check_directory;
use std::{env, io::ErrorKind, path::Path, process::ExitCode};

fn main() -> ExitCode {
    set_language(detect_from_env());
    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.as_slice() {
        [] => help(),
        [cmd, ..] if cmd == "history" || cmd == "schedule" || cmd == "scheduled-run" => {
            history::command(&args)
        }
        [flag] if flag == "-h" || flag == "--help" => help(),
        [cmd, rest @ ..] if cmd == "special" => {
            let files_only = rest.first().is_some_and(|a| a == "--files-only");
            let rest = &rest[usize::from(files_only)..];
            if rest.len() > 1
                || rest
                    .first()
                    .is_some_and(|a| a.as_encoded_bytes().starts_with(b"-"))
            {
                return ExitCode::from(2);
            }

            let stop = Arc::new(AtomicBool::new(false));
            if signal_hook::flag::register(signal_hook::consts::SIGINT, stop.clone()).is_err() {
                return ExitCode::FAILURE;
            }
            let discover = if files_only {
                diskcleaner_linux::special::user_files
            } else {
                diskcleaner_linux::special::discover
            };
            let inventory = discover(rest.first().map(Path::new), &[], &stop);
            if stop.load(std::sync::atomic::Ordering::Acquire) {
                return ExitCode::from(130);
            }
            println!(
                "{}",
                trf!(
                    "专项检查：{} 个候选（只读）",
                    "Special check: {} candidates (read-only)",
                    inventory.candidates.len()
                )
            );
            let mut last_category = None;
            for item in inventory.candidates {
                let category = item.rule().category();
                if last_category != Some(category) {
                    println!("\n== {} ==", category.label());
                    last_category = Some(category);
                }
                println!(
                    "{} {}\n{}",
                    item.rule().info().0,
                    item.fingerprint(),
                    item.describe()
                )
            }
            for note in inventory.notes {
                match note.rule {
                    Some(rule) => eprintln!("{}: {}", rule.info().0, note.text),
                    None => eprintln!("{}", note.text),
                }
            }
            ExitCode::SUCCESS
        }
        [cmd] if cmd == "mounts" => volumes(),
        [cmd, rest @ ..] if cmd == "scan" => scan(rest),
        [cmd, path] if cmd == "check" => match check_directory(Path::new(path)) {
            Ok(()) => {
                println!("{}", trf!("目录可读", "Directory readable"));
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("{} {:?}: {:?}", err.operation, err.target, err.reason);
                ExitCode::from(match err.reason {
                    ErrorKind::NotFound => 3,
                    ErrorKind::PermissionDenied => 4,
                    _ => 1,
                })
            }
        },
        _ => {
            eprintln!(
                "{}",
                trf!("参数错误，请使用 --help", "Invalid arguments, see --help")
            );
            ExitCode::from(2)
        }
    }
}

fn help() -> ExitCode {
    println!(
        "{}",
        trf!(
            "DiskCleaner {}\n用法: diskcleaner-cli check <目录>\n       diskcleaner-cli mounts\n       diskcleaner-cli special [--files-only] [项目目录]\n       diskcleaner-cli scan [--exclude 路径] [--cross-mounts] [--top N] [--filter 条件] [--duplicates] [--save] [--] 目录...\n       diskcleaner-cli history [diff 旧ID 新ID | export ID 文件 | clear --confirm]\n       diskcleaner-cli schedule status | disable | set HH:MM 目录 [--allow-thumbnails]（UTC）\n只读扫描，按已分配字节排行；Ctrl+C 取消。",
            "DiskCleaner {}\nUsage: diskcleaner-cli check <directory>\n       diskcleaner-cli mounts\n       diskcleaner-cli special [--files-only] [project directory]\n       diskcleaner-cli scan [--exclude path] [--cross-mounts] [--top N] [--filter condition] [--duplicates] [--save] [--] directory...\n       diskcleaner-cli history [diff old-id new-id | export id file | clear --confirm]\n       diskcleaner-cli schedule status | disable | set HH:MM directory [--allow-thumbnails] (UTC)\nRead-only scan ranked by allocated bytes; Ctrl+C cancels.",
            env!("CARGO_PKG_VERSION")
        )
    );
    ExitCode::SUCCESS
}

use diskcleaner_core::{Filter, ScanRequest, Status, Usage};
use diskcleaner_linux::{Scanner, mounts};
use std::{
    ffi::OsString,
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant},
};

fn volumes() -> ExitCode {
    let table = match mounts() {
        Ok(m) => m,
        Err(e) => {
            eprintln!(
                "{}",
                trf!("无法读取挂载表：{}", "Cannot read mount table: {}", e)
            );
            return ExitCode::FAILURE;
        }
    };
    println!(
        "{}",
        trf!(
            "挂载点\t文件系统\t总量(B)\t已用(B)\t用户可用(B)",
            "Mount point\tFilesystem\tTotal(B)\tUsed(B)\tAvailable(B)"
        )
    );
    for m in table.into_iter().filter(|m| !m.virtual_fs()) {
        match m.capacity() {
            Ok((total, used, avail)) => {
                println!("{:?}\t{}\t{total}\t{used}\t{avail}", m.path, m.filesystem)
            }
            Err(e) => eprintln!("{:?}: {e}", m.path),
        }
    }
    ExitCode::SUCCESS
}

fn parse(args: &[OsString]) -> Option<(ScanRequest, usize, String, bool, bool)> {
    let mut req = ScanRequest::default();
    let mut top = 10;
    let mut expr = String::new();
    let mut duplicates = false;
    let mut save = false;
    let mut iter = args.iter();
    while let Some(a) = iter.next() {
        if a == "--" {
            req.roots.extend(iter.map(Into::into));
            break;
        } else if a == "--filter" {
            expr.push_str(iter.next()?.to_str()?);
            expr.push(';')
        } else if a == "--save" {
            save = true
        } else if a == "--duplicates" {
            duplicates = true
        } else if a == "--exclude" {
            req.exclude.push(iter.next()?.into())
        } else if a == "--cross-mounts" {
            req.cross_mounts = true
        } else if a == "--top" {
            top = iter.next()?.to_str()?.parse().ok()?
        } else if a.as_encoded_bytes().starts_with(b"-") {
            return None;
        } else {
            req.roots.push(a.into())
        }
    }
    (!req.roots.is_empty()).then_some((req, top, expr, duplicates, save))
}
fn summary(u: Usage) -> String {
    trf!(
        "文件={} 逻辑={} 已分配={} 目录开销={}{}",
        "files={} logical={} allocated={} directory={}{}",
        u.files,
        u.logical,
        u.allocated,
        u.directory_bytes,
        if u.incomplete {
            t(" [不完整]", " [incomplete]")
        } else {
            ""
        }
    )
}
fn scan(args: &[OsString]) -> ExitCode {
    let Some((req, limit, expr, duplicates, save)) = parse(args) else {
        eprintln!(
            "{}",
            trf!(
                "请指定目录并检查选项，参见 --help",
                "Specify a directory and check the options, see --help"
            )
        );
        return ExitCode::from(2);
    };
    let filter = match Filter::parse(&expr) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    let cancel = Arc::new(AtomicBool::new(false));
    if let Err(e) = signal_hook::flag::register(signal_hook::consts::SIGINT, cancel.clone()) {
        eprintln!("{e}");
        return ExitCode::FAILURE;
    }
    let start = Instant::now();
    let mut last = start;
    let result = Scanner::default().scan(req.clone(), &cancel, |p| {
        if last.elapsed() >= Duration::from_millis(200) {
            eprintln!("{}", trf!("已访问 {} 项", "Visited {} items", p.visited));
            last = Instant::now()
        }
    });
    for e in result.errors.iter().take(20) {
        eprintln!("{} {:?}: {:?}", e.operation, e.target, e.reason)
    }
    eprintln!(
        "{}",
        trf!(
            "{:?} 错误={} 跳过={:?}",
            "{:?} errors={} skipped={:?}",
            result.status,
            result.errors.len(),
            result.skipped
        )
    );
    let ctx = save.then(|| diskcleaner_linux::history::Context::capture(&req, &result));
    let Some(snapshot) = result.snapshot else {
        return if result.status == Status::Cancelled {
            ExitCode::from(130)
        } else {
            ExitCode::FAILURE
        };
    };
    if snapshot.uses_btrfs() {
        eprintln!(
            "{}",
            trf!(
                "注意：扫描包含 btrfs 卷；已分配为压缩后占用，reflink/快照共享 extent 未去重，总量可能偏大（可用 btrfs filesystem du 查看共享占用）",
                "Note: the scan includes btrfs volumes; allocated bytes are post-compression and shared reflink/snapshot extents are not deduplicated, so totals may be overstated (use btrfs filesystem du to inspect shared usage)"
            )
        );
    }
    let Some(a) = snapshot.analyze(None, |n| filter.matches(n), limit, &cancel) else {
        return ExitCode::from(130);
    };
    if duplicates {
        let Some(d) = diskcleaner_linux::duplicates::find(&snapshot, &cancel) else {
            return ExitCode::from(130);
        };
        for (index, g) in d.groups.iter().enumerate() {
            for &i in g {
                if a.usage[i].files > 0 {
                    println!(
                        "{}",
                        trf!(
                            "重复组 {} {:?}",
                            "Duplicate group {} {:?}",
                            index + 1,
                            snapshot.path(i)
                        )
                    )
                }
            }
        }
        for (index, g) in d.shared.iter().enumerate() {
            for &i in g {
                if a.usage[i].files > 0 {
                    println!(
                        "{}",
                        trf!(
                            "共享副本 {} {:?}",
                            "Shared copy {} {:?}",
                            index + 1,
                            snapshot.path(i)
                        )
                    )
                }
            }
        }
        eprintln!(
            "{}",
            trf!(
                "查重无法核实 {} 项",
                "Duplicate check could not verify {} items",
                d.unreadable
            )
        );
        if !d.shared.is_empty() {
            eprintln!(
                "{}",
                trf!(
                    "共享 extent 副本删除后不释放空间，未列入重复组",
                    "Shared-extent copies do not free space when deleted, so they are excluded from duplicate groups"
                )
            );
        }
        if !d.unknown.is_empty() {
            eprintln!(
                "{}",
                trf!(
                    "共享 extent 未知 {} 项",
                    "Shared extents unknown: {} items",
                    d.unknown.len()
                )
            );
        }
    }
    if let Some(mut ctx) = ctx {
        ctx.focus(None, &expr);
        match diskcleaner_linux::history::Store::open()
            .and_then(|mut db| db.save(&snapshot, &a, &ctx))
        {
            Ok(id) => println!("{}", trf!("快照 #{}", "Snapshot #{}", id)),
            Err(e) => {
                eprintln!(
                    "{}",
                    trf!("历史保存失败：{}", "Failed to save history: {}", e)
                );
                return ExitCode::FAILURE;
            }
        }
    }
    println!(
        "{}",
        trf!("合计（字节） {}", "Total (bytes) {}", summary(a.total))
    );
    for (name, u) in a.categories {
        println!("{}", trf!("类别 {} {}", "Category {} {}", name, summary(u)))
    }
    for (ext, u) in a.extensions {
        println!(
            "{}",
            trf!("扩展名 {:?} {}", "Extension {:?} {}", ext, summary(u))
        )
    }
    for (label, indices) in [
        (t("目录", "Directory"), a.directories),
        (t("文件", "File"), a.files),
    ] {
        for i in indices {
            println!("{label} {:?} {}", snapshot.path(i), summary(a.usage[i]))
        }
    }
    eprintln!(
        "{}",
        trf!(
            "耗时 {:.3}s",
            "Elapsed {:.3}s",
            start.elapsed().as_secs_f64()
        )
    );
    if result.status == Status::Partial {
        ExitCode::from(5)
    } else {
        ExitCode::SUCCESS
    }
}
