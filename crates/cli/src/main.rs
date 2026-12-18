use diskcleaner_linux::check_directory;
use std::{env, io::ErrorKind, path::Path, process::ExitCode};

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.as_slice() {
        [] => help(),
        [flag] if flag == "-h" || flag == "--help" => help(),
        [cmd] if cmd == "mounts" => volumes(),
        [cmd, rest @ ..] if cmd == "scan" => scan(rest),
        [cmd, path] if cmd == "check" => match check_directory(Path::new(path)) {
            Ok(()) => {
                println!("目录可读");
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
            eprintln!("参数错误，请使用 --help");
            ExitCode::from(2)
        }
    }
}

fn help() -> ExitCode {
    println!(
        "DiskCleaner {}\n用法: diskcleaner-cli check <目录>\n       diskcleaner-cli mounts\n       diskcleaner-cli scan [--exclude 路径] [--cross-mounts] [--top N] [--filter 条件] [--duplicates] [--] 目录...\n只读扫描，按已分配字节排行；Ctrl+C 取消。",
        env!("CARGO_PKG_VERSION")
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
            eprintln!("无法读取挂载表：{e}");
            return ExitCode::FAILURE;
        }
    };
    println!("挂载点\t文件系统\t总量(B)\t已用(B)\t用户可用(B)");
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

fn parse(args: &[OsString]) -> Option<(ScanRequest, usize, String, bool)> {
    let mut req = ScanRequest::default();
    let mut top = 10;
    let mut expr = String::new();
    let mut duplicates = false;
    let mut iter = args.iter();
    while let Some(a) = iter.next() {
        if a == "--" {
            req.roots.extend(iter.map(Into::into));
            break;
        } else if a == "--filter" {
            expr.push_str(iter.next()?.to_str()?);
            expr.push(';')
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
    (!req.roots.is_empty()).then_some((req, top, expr, duplicates))
}
fn summary(u: Usage) -> String {
    format!(
        "文件={} 逻辑={} 已分配={} 目录开销={}{}",
        u.files,
        u.logical,
        u.allocated,
        u.directory_bytes,
        if u.incomplete { " [不完整]" } else { "" }
    )
}
fn scan(args: &[OsString]) -> ExitCode {
    let Some((req, limit, expr, duplicates)) = parse(args) else {
        eprintln!("请指定目录并检查选项，参见 --help");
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
    let result = Scanner::default().scan(req, &cancel, |p| {
        if last.elapsed() >= Duration::from_millis(200) {
            eprintln!("已访问 {} 项", p.visited);
            last = Instant::now()
        }
    });
    for e in result.errors.iter().take(20) {
        eprintln!("{} {:?}: {:?}", e.operation, e.target, e.reason)
    }
    eprintln!(
        "{:?} 错误={} 跳过={:?}",
        result.status,
        result.errors.len(),
        result.skipped
    );
    let Some(snapshot) = result.snapshot else {
        return if result.status == Status::Cancelled {
            ExitCode::from(130)
        } else {
            ExitCode::FAILURE
        };
    };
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
                    println!("重复组 {} {:?}", index + 1, snapshot.path(i))
                }
            }
        }
        eprintln!("查重无法核实 {} 项", d.unreadable);
    }
    println!("合计（字节） {}", summary(a.total));
    for (name, u) in a.categories {
        println!("类别 {name} {}", summary(u))
    }
    for (ext, u) in a.extensions {
        println!("扩展名 {ext:?} {}", summary(u))
    }
    for (label, indices) in [("目录", a.directories), ("文件", a.files)] {
        for i in indices {
            println!("{label} {:?} {}", snapshot.path(i), summary(a.usage[i]))
        }
    }
    eprintln!("耗时 {:.3}s", start.elapsed().as_secs_f64());
    if result.status == Status::Partial {
        ExitCode::from(5)
    } else {
        ExitCode::SUCCESS
    }
}
