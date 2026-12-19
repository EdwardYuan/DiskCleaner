use diskcleaner_core::i18n::{self, Lang, t};
use gtk4::{self as gtk, gio, glib, prelude::*};
use std::{
    fs,
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}
impl Theme {
    fn code(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
    fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "system" | "auto" => Some(Self::System),
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Preferences {
    pub language: Lang,
    pub theme: Theme,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            language: i18n::detect_from_env(),
            theme: Theme::System,
        }
    }
}
impl Preferences {
    /// Persist only after a manual change; first launch takes the system defaults.
    pub fn save(&self) -> Result<(), String> {
        let path = config_path().ok_or(t(
            "无法确定配置目录",
            "Cannot determine the configuration directory",
        ))?;
        save_to(&path, self)
    }
}
pub fn config_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("diskcleaner").join("settings.ini"))
}
pub fn load() -> Preferences {
    load_from(config_path().as_deref())
}
pub fn load_from(path: Option<&Path>) -> Preferences {
    let mut prefs = Preferences::default();
    let Some(text) = path.and_then(|p| fs::read_to_string(p).ok()) else {
        return prefs;
    };
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "language" => {
                if let Some(lang) = Lang::parse(value) {
                    prefs.language = lang
                }
            }
            "theme" => {
                if let Some(theme) = Theme::parse(value) {
                    prefs.theme = theme
                }
            }
            _ => {}
        }
    }
    prefs
}
pub fn save_to(path: &Path, prefs: &Preferences) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)
            .map_err(|e| e.to_string())?;
    }
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let temp = path.with_extension(format!("tmp-{}-{nonce}", std::process::id()));
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&temp)
        .map_err(|e| e.to_string())?;
    let text = format!(
        "language={}\ntheme={}\n",
        prefs.language.code(),
        prefs.theme.code()
    );
    let result = file
        .write_all(text.as_bytes())
        .and_then(|_| file.sync_all())
        .map_err(|e| e.to_string())
        .and_then(|_| fs::rename(&temp, path).map_err(|e| e.to_string()));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn variant_u32(v: &glib::Variant) -> Option<u32> {
    let mut current = v.clone();
    for _ in 0..3 {
        if let Some(value) = current.get::<u32>() {
            return Some(value);
        }
        match current.as_variant() {
            Some(inner) => current = inner,
            None => break,
        }
    }
    None
}
fn portal_color_scheme() -> Option<bool> {
    let connection = gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>).ok()?;
    let parameters = ("org.freedesktop.appearance", "color-scheme").to_variant();
    let reply = connection
        .call_sync(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            "org.freedesktop.portal.Settings",
            "Read",
            Some(&parameters),
            None,
            gio::DBusCallFlags::NONE,
            500,
            None::<&gio::Cancellable>,
        )
        .ok()?;
    match variant_u32(&reply.child_value(0))? {
        1 => Some(true),
        2 => Some(false),
        _ => None,
    }
}
fn gnome_color_scheme() -> Option<bool> {
    let source = gio::SettingsSchemaSource::default()?;
    let schema = source.lookup("org.gnome.desktop.interface", true)?;
    let settings = gio::Settings::new_full(&schema, None::<&gio::SettingsBackend>, None);
    match settings.string("color-scheme").as_str() {
        "prefer-dark" => Some(true),
        "prefer-light" => Some(false),
        _ => None,
    }
}
/// Detect the desktop's current light/dark preference before applying any override.
pub fn system_prefers_dark() -> bool {
    if let Ok(theme) = std::env::var("GTK_THEME") {
        let theme = theme.to_ascii_lowercase();
        if theme.contains("dark") {
            return true;
        }
        if theme.contains("light") {
            return false;
        }
    }
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some()
        && let Some(dark) = portal_color_scheme()
    {
        return dark;
    }
    if let Some(dark) = gnome_color_scheme() {
        return dark;
    }
    if let Some(settings) = gtk::Settings::default() {
        if settings.is_gtk_application_prefer_dark_theme() {
            return true;
        }
        if let Some(name) = settings.gtk_theme_name() {
            return name.to_ascii_lowercase().contains("dark");
        }
    }
    false
}

/// Apply the selected theme; `system_dark` is the desktop preference captured at startup.
pub fn apply_theme(theme: Theme, system_dark: bool) {
    let Some(settings) = gtk::Settings::default() else {
        return;
    };
    let dark = match theme {
        Theme::System => system_dark,
        Theme::Light => false,
        Theme::Dark => true,
    };
    settings.set_gtk_application_prefer_dark_theme(dark);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_roundtrip_and_defaults() {
        let dir = std::env::temp_dir().join(format!("dc-settings-{}", std::process::id()));
        let path = dir.join("settings.ini");
        let prefs = Preferences {
            language: Lang::En,
            theme: Theme::Dark,
        };
        save_to(&path, &prefs).unwrap();
        assert_eq!(load_from(Some(&path)), prefs);
        let loaded = load_from(Some(&dir.join("missing.ini")));
        assert_eq!(loaded.theme, Theme::System);
        assert_eq!(loaded.language, i18n::detect_from_env());
        fs::write(&path, "language=fr\ntheme=neon\n").unwrap();
        let fallback = load_from(Some(&path));
        assert_eq!(fallback.theme, Theme::System);
        assert_eq!(fallback.language, i18n::detect_from_env());
        let _ = fs::remove_dir_all(dir);
    }
}
