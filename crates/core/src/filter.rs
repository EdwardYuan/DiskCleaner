use crate::{Node, i18n::t, trf};
use regex::bytes::Regex;
use std::path::Path;

#[derive(Default, Clone)]
pub struct Filter {
    names: Vec<Regex>,
    kinds: Vec<String>,
    extensions: Vec<String>,
    size: Vec<std::ops::Range<u128>>,
    modified: Vec<std::ops::Range<i128>>,
    accessed: Vec<std::ops::Range<i128>>,
}
fn range<T: Ord + std::str::FromStr>(
    value: &str,
    min: T,
    max: T,
) -> Result<std::ops::Range<T>, String> {
    let (a, b) = value
        .split_once("..")
        .ok_or(t("区间格式应为 下限..上限", "Range must be min..max"))?;
    let start = if a.is_empty() {
        min
    } else {
        a.parse().map_err(|_| t("无效下限", "Invalid minimum"))?
    };
    let end = if b.is_empty() {
        max
    } else {
        b.parse().map_err(|_| t("无效上限", "Invalid maximum"))?
    };
    if start >= end || (a.is_empty() && b.is_empty()) {
        return Err(t("区间为空", "Range is empty").into());
    }
    Ok(start..end)
}
impl Filter {
    /// Semicolon-separated predicates. Sizes in bytes, times in Unix seconds, upper bounds exclusive.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut f = Self::default();
        for part in text.split(';').map(str::trim).filter(|p| !p.is_empty()) {
            let (k, v) = part
                .split_once('=')
                .ok_or(t("请使用 字段=条件", "Use field=value"))?;
            if v.is_empty() {
                return Err(t("条件不能为空", "Value cannot be empty").into());
            }
            match k {
                "name" | "glob" | "re" => {
                    let expr = match k {
                        "name" => regex::escape(v),
                        "glob" => format!(
                            r"(?s)\A{}\z",
                            regex::escape(v).replace(r"\*", ".*").replace(r"\?", ".")
                        ),
                        _ => v.into(),
                    };
                    f.names.push(Regex::new(&expr).map_err(|e| e.to_string())?)
                }
                "kind" => f.kinds.push(v.into()),
                "ext" => f
                    .extensions
                    .push(v.trim_start_matches('.').to_ascii_lowercase()),
                "size" => f.size.push(range(v, 0, u128::MAX)?),
                "mtime" => f.modified.push(range(v, i128::MIN, i128::MAX)?),
                "atime" => f.accessed.push(range(v, i128::MIN, i128::MAX)?),
                _ => {
                    return Err(trf!("未知字段：{}", "Unknown field: {}", k));
                }
            }
        }
        Ok(f)
    }
    pub fn matches(&self, n: &Node) -> bool {
        if !(self.names.is_empty()
            || self
                .names
                .iter()
                .any(|r| r.is_match(n.name.as_encoded_bytes())))
        {
            return false;
        }
        if !self.kinds.is_empty() || !self.extensions.is_empty() {
            let ext = Path::new(&n.name)
                .extension()
                .unwrap_or_default()
                .to_ascii_lowercase();
            if !self.kinds.is_empty()
                && !self.kinds.iter().any(|k| crate::category_matches(k, &ext))
            {
                return false;
            }
            if !self.extensions.is_empty() && !self.extensions.iter().any(|e| ext == e.as_str()) {
                return false;
            }
        }
        (self.size.is_empty() || self.size.iter().any(|r| r.contains(&u128::from(n.logical))))
            && (self.modified.is_empty()
                || self
                    .modified
                    .iter()
                    .any(|r| r.contains(&i128::from(n.modified))))
            && (self.accessed.is_empty()
                || self
                    .accessed
                    .iter()
                    .any(|r| r.contains(&i128::from(n.accessed))))
    }
}
