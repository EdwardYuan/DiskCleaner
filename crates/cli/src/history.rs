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
            Ok(format!("已导出 {file:?}"))
        }
        [cmd, sub, yes] if cmd == "history" && sub == "clear" && yes == "--confirm" => Ok(format!(
            "已清除 {} 个快照，保留已导出文件",
            Store::open()?.clear()?
        )),
        [cmd] if cmd == "scheduled-run" => Ok(format!("已生成 {:?}", schedule::run()?)),
        [cmd, sub] if cmd == "schedule" && sub == "status" => schedule::status(),
        [cmd, sub] if cmd == "schedule" && sub == "disable" => {
            schedule::disable()?;
            Ok("已禁用".into())
        }
        [cmd, sub, time, root, opts @ ..]
            if cmd == "schedule"
                && sub == "set"
                && (opts.is_empty() || matches!(opts,[a] if a=="--allow-thumbnails")) =>
        {
            schedule::set(
                &std::env::current_exe()?,
                Path::new(root),
                time.to_str().ok_or("时间无效")?,
                !opts.is_empty(),
            )?;
            schedule::status()
        }
        _ => Err("无效历史或定时参数，请查看 --help".into()),
    }
}
