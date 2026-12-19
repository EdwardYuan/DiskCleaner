//! Minimal runtime language selection for user-facing messages.
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Lang {
    #[default]
    Zh,
    En,
}
impl Lang {
    pub fn code(self) -> &'static str {
        match self {
            Self::Zh => "zh",
            Self::En => "en",
        }
    }
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "zh" | "zh_cn" | "zh-cn" | "chinese" | "中文" => Some(Self::Zh),
            "en" | "en_us" | "en-us" | "english" => Some(Self::En),
            _ => None,
        }
    }
    pub fn from_locale(locale: &str) -> Self {
        let locale = locale
            .split(['.', '@'])
            .next()
            .unwrap_or("")
            .replace('-', "_")
            .to_ascii_lowercase();
        if locale.starts_with("zh") {
            Self::Zh
        } else {
            Self::En
        }
    }
}

static CURRENT: AtomicU8 = AtomicU8::new(0);
pub fn language() -> Lang {
    match CURRENT.load(Ordering::Relaxed) {
        1 => Lang::En,
        _ => Lang::Zh,
    }
}
pub fn set_language(lang: Lang) {
    CURRENT.store(
        match lang {
            Lang::Zh => 0,
            Lang::En => 1,
        },
        Ordering::Relaxed,
    );
}
pub fn is_zh() -> bool {
    language() == Lang::Zh
}
pub fn t(zh: &'static str, en: &'static str) -> &'static str {
    if is_zh() { zh } else { en }
}

/// Detect the desktop language from the usual POSIX locale variables.
pub fn detect_from_env() -> Lang {
    let base = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|key| {
        std::env::var_os(key)
            .filter(|value| !value.is_empty())
            .map(|value| value.to_string_lossy().into_owned())
    });
    let is_c = base.as_deref().is_some_and(|locale| {
        matches!(locale.split(['.', '@']).next().unwrap_or(""), "C" | "POSIX")
    });
    if !is_c && let Some(value) = std::env::var_os("LANGUAGE") {
        let value = value.to_string_lossy();
        if let Some(first) = value.split(':').find(|part| !part.is_empty()) {
            return Lang::from_locale(first);
        }
    }
    base.map_or(Lang::En, |locale| Lang::from_locale(&locale))
}

#[macro_export]
macro_rules! trf {
    ($zh:expr, $en:expr $(, $arg:expr)* $(,)?) => {
        if $crate::i18n::is_zh() {
            format!($zh $(, $arg)*)
        } else {
            format!($en $(, $arg)*)
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_detection_matches_chinese_or_falls_back_to_english() {
        for locale in ["zh_CN.UTF-8", "zh-TW", "zh_Hans_CN@euro", "ZH_sg"] {
            assert_eq!(Lang::from_locale(locale), Lang::Zh, "{locale}");
        }
        for locale in ["en_US.UTF-8", "de_DE", "C", "POSIX", ""] {
            assert_eq!(Lang::from_locale(locale), Lang::En, "{locale}");
        }
        assert_eq!(Lang::parse("English"), Some(Lang::En));
        assert_eq!(Lang::parse("zh-CN"), Some(Lang::Zh));
    }
}
