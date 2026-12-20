use super::*;
use diskcleaner_core::i18n::{is_zh, t};
use std::io::{BufWriter, Write};

fn csv(s: &str) -> String {
    let risk =
        s.trim_start().starts_with(['=', '+', '-', '@']) || s.starts_with(['\t', '\r', '\n']);
    format!(
        "\"{}{}\"",
        if risk { "'" } else { "" },
        s.replace('"', "\"\"")
    )
}
fn html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

impl Store {
    /// Export a consistent read transaction. Publish only complete files, never overwrite.
    pub fn export(&self, id: i64, dest: &Path) -> Result<()> {
        let format = dest.extension().and_then(|e| e.to_str()).ok_or(t(
            "请使用 .json、.csv 或 .html",
            "Use .json, .csv, or .html",
        ))?;
        let tx = self.db.unchecked_transaction()?;
        let meta = self.meta(id)?;
        let temp = dest.with_file_name(format!(".diskcleaner-{}-{id}.tmp", std::process::id()));
        let f = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&temp)?;
        let result = (|| -> Result<()> {
            let mut w = BufWriter::new(f);
            let headers = [
                "path",
                "path_hex",
                "directory",
                "logical",
                "allocated",
                "directory_bytes",
                "modified",
                "mount",
                "incomplete",
            ];
            match format {
                "json" => write!(w, "{{\"metadata\":{meta},\"nodes\":[")?,
                "csv" => writeln!(
                    w,
                    "record,{},metadata_json\r\nsummary,,,,{},{},{},,,,{}",
                    headers.join(","),
                    meta["logical"],
                    meta["allocated"],
                    meta["directory_bytes"],
                    csv(&meta.to_string())
                )?,
                "html" => {
                    let head = include_str!("report-head.html");
                    let head = if is_zh() {
                        head.to_string()
                    } else {
                        head.replace("lang=\"zh-CN\"", "lang=\"en\"")
                            .replace("空间报告", "Space report")
                    };
                    w.write_all(head.as_bytes())?;
                    let status = if meta["complete"] == true {
                        t("完整", "Complete")
                    } else {
                        t("部分完成", "Partially complete")
                    };
                    writeln!(
                        w,
                        "<h1>{} #{id} · {status}</h1><section>",
                        t("快照", "Snapshot")
                    )?;
                    for (field, name) in [
                        ("files", t("文件数", "Files")),
                        ("logical", t("逻辑大小 (B)", "Logical size (B)")),
                        ("allocated", t("已分配 (B)", "Allocated (B)")),
                        (
                            "directory_bytes",
                            t("目录开销 (B)", "Directory overhead (B)"),
                        ),
                    ] {
                        let value = &meta[field];
                        writeln!(
                            w,
                            "<div>{name}<b>{}</b></div>",
                            html(value.as_str().unwrap_or(&value.to_string()))
                        )?;
                    }
                    writeln!(
                        w,
                        "</section><p>{}{}</p>",
                        html(meta["result"].as_str().unwrap_or_default()),
                        t(
                            "。目录行包含下级汇总，请勿与文件行重复相加。",
                            ". Directory rows already include their children; do not add them to file rows again."
                        )
                    )?;
                    if has_btrfs(&meta["filesystems"]) {
                        writeln!(w, "<p>{}</p>", html(btrfs_note()))?;
                    }
                    writeln!(
                        w,
                        "<details><summary>{}</summary><pre>{}</pre></details>",
                        t(
                            "扫描范围、跳过项与完整记录",
                            "Scan scope, skipped items, and full record"
                        ),
                        html(&serde_json::to_string_pretty(&meta)?)
                    )?;
                    writeln!(
                        w,
                        "<main><table><thead><tr><th>{}</th><th>{}</th><th>{}</th><th>{}</th><th>{}</th><th>{}</th><th>{}</th><th>{}</th><th>{}</th></tr></thead><tbody>",
                        t("路径", "Path"),
                        t("原始字节", "Raw bytes"),
                        t("目录", "Directory"),
                        t("逻辑 (B)", "Logical (B)"),
                        t("已分配 (B)", "Allocated (B)"),
                        t("目录开销 (B)", "Directory overhead (B)"),
                        t("修改时间 (Unix)", "Modified (Unix)"),
                        t("挂载 ID", "Mount ID"),
                        t("不完整", "Incomplete")
                    )?;
                }
                _ => {
                    return Err(t(
                        "仅支持 json、csv、html",
                        "Only json, csv, and html are supported",
                    )
                    .into());
                }
            }
            let mut query = self.db.prepare(ROWS)?;
            let mut rows = query.query([id])?;
            let mut first = true;
            while let Some(r) = rows.next()? {
                let p = path(r.get(0)?);
                let fields = [
                    p.to_string_lossy().into_owned(),
                    hex(&p),
                    r.get::<_, bool>(1)?.to_string(),
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get::<_, i64>(5)?.to_string(),
                    r.get::<_, u64>(6)?.to_string(),
                    r.get::<_, bool>(7)?.to_string(),
                ];
                match format {
                    "csv" => writeln!(
                        w,
                        "node,{},\r",
                        fields.iter().map(|v| csv(v)).collect::<Vec<_>>().join(",")
                    )?,
                    "html" => writeln!(
                        w,
                        "<tr><td>{}</td></tr>",
                        fields
                            .iter()
                            .map(|v| html(v))
                            .collect::<Vec<_>>()
                            .join("</td><td>")
                    )?,
                    _ => {
                        if !first {
                            write!(w, ",")?
                        }
                        first = false;
                        let obj: BTreeMap<_, _> = headers.into_iter().zip(fields).collect();
                        serde_json::to_writer(&mut w, &obj)?;
                    }
                }
            }
            match format {
                "json" => writeln!(w, "]}}")?,
                "html" => writeln!(w, "</tbody></table></main></html>")?,
                _ => {}
            }
            w.flush()?;
            w.get_ref().sync_all()?;
            fs::hard_link(&temp, dest)?;
            Ok(())
        })();
        let _ = fs::remove_file(temp);
        result?;
        tx.commit()?;
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn formula_cells() {
        for value in ["=1", "+42", "-cmd", " @cmd", "\ttext"] {
            assert!(super::csv(value).starts_with("\"'"))
        }
    }
}
