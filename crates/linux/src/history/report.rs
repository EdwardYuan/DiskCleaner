use super::*;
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
        let format = dest
            .extension()
            .and_then(|e| e.to_str())
            .ok_or("请使用 .json、.csv 或 .html")?;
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
                    w.write_all(include_bytes!("report-head.html"))?;
                    let status = if meta["complete"] == true {
                        "完整"
                    } else {
                        "部分完成"
                    };
                    writeln!(w, "<h1>快照 #{id} · {status}</h1><section>")?;
                    for (field, name) in [
                        ("files", "文件数"),
                        ("logical", "逻辑大小 (B)"),
                        ("allocated", "已分配 (B)"),
                        ("directory_bytes", "目录开销 (B)"),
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
                        "</section><p>{}。目录行包含下级汇总，请勿与文件行重复相加。</p>",
                        html(meta["result"].as_str().unwrap_or_default())
                    )?;
                    writeln!(
                        w,
                        "<details><summary>扫描范围、跳过项与完整记录</summary><pre>{}</pre></details>",
                        html(&serde_json::to_string_pretty(&meta)?)
                    )?;
                    writeln!(
                        w,
                        "<main><table><thead><tr><th>路径</th><th>原始字节</th><th>目录</th><th>逻辑 (B)</th><th>已分配 (B)</th><th>目录开销 (B)</th><th>修改时间 (Unix)</th><th>挂载 ID</th><th>不完整</th></tr></thead><tbody>"
                    )?;
                }
                _ => return Err("仅支持 json、csv、html".into()),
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
