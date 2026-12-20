use diskcleaner_core::trf;
use diskcleaner_linux::{
    history::{Result, Store},
    schedule,
};
use std::{ffi::OsString, path::Path, process::ExitCode};

pub fn command(args: &[OsString]) -> ExitCode {
    match apply(args) {
        Ok(text) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
fn apply(args: &[OsString]) -> Result<String> {
    let id = |arg: &OsString| arg.to_string_lossy().parse::<i64>();
    match args {
        [cmd] if cmd == "history" => Ok(Store::open()?
            .list()?
            .into_iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
            .join("\n")),
        [cmd, sub, x, y] if cmd == "history" && sub == "diff" => {
            Store::open()?.diff(id(x)?, id(y)?)
        }
        [cmd, sub, x, file] if cmd == "history" && sub == "export" => {
            Store::open()?.export(id(x)?, Path::new(file))?;
            Ok(trf!("已导出 {:?}", "Exported {:?}", file).into())
        }
        [cmd, sub, yes] if cmd == "history" && sub == "clear" && yes == "--confirm" => Ok(trf!(
            "已清除 {} 个快照，保留已导出文件",
            "Cleared {} snapshots, exported files kept",
            Store::open()?.clear()?
        )
        .into()),
        [cmd] if cmd == "scheduled-run" => {
            Ok(trf!("已生成 {:?}", "Generated {:?}", schedule::run()?).into())
        }
        [cmd, sub] if cmd == "schedule" && sub == "status" => schedule::status(),
        [cmd, sub] if cmd == "schedule" && sub == "disable" => {
            schedule::disable()?;
            Ok(diskcleaner_core::i18n::t("已禁用", "Disabled").into())
        }
        [cmd, sub, time, root, opts @ ..]
            if cmd == "schedule"
                && sub == "set"
                && (opts.is_empty() || matches!(opts,[a] if a=="--allow-thumbnails")) =>
        {
            schedule::set(
                &std::env::current_exe()?,
                Path::new(root),
                time.to_str()
                    .ok_or_else(|| trf!("时间无效", "Invalid time"))?,
                !opts.is_empty(),
            )?;
            schedule::status()
        }
        _ => Err(trf!(
            "无效历史或定时参数，请查看 --help",
            "Invalid history or schedule arguments, see --help"
        )
        .into()),
    }
}
