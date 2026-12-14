use crate::app::{config_file, write_atomic};
use anyhow::Result;
use std::{collections::HashMap, fs, path::Path, sync::OnceLock};

const EN_JSON: &str = include_str!("../locales/en.json");
const RU_JSON: &str = include_str!("../locales/ru.json");

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LangPreference {
    #[default]
    System,
    En,
    Ru,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    En,
    Ru,
}

struct Catalogs {
    en: HashMap<String, String>,
    ru: HashMap<String, String>,
}

fn catalogs() -> &'static Catalogs {
    static INSTANCE: OnceLock<Catalogs> = OnceLock::new();
    INSTANCE.get_or_init(|| Catalogs {
        en: serde_json::from_str(EN_JSON).unwrap_or_default(),
        ru: serde_json::from_str(RU_JSON).unwrap_or_default(),
    })
}

pub fn detect_system_lang() -> Lang {
    for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(val) = std::env::var(var) {
            if let Some(lang) = lang_from_locale(&val) {
                return lang;
            }
        }
    }
    Lang::En
}

fn lang_from_locale(raw: &str) -> Option<Lang> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("C")
        || trimmed.eq_ignore_ascii_case("POSIX")
    {
        return None;
    }
    let code = trimmed
        .split(['_', '-', '.'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    match code.as_str() {
        "ru" => Some(Lang::Ru),
        _ => Some(Lang::En),
    }
}

impl LangPreference {
    pub fn resolve(self) -> Lang {
        match self {
            Self::System => detect_system_lang(),
            Self::En => Lang::En,
            Self::Ru => Lang::Ru,
        }
    }

    pub fn load_default() -> Self {
        config_file()
            .map(|f| load_from(&f.with_file_name("lang")))
            .unwrap_or(Self::System)
    }

    pub fn save_default(self) -> Result<()> {
        let path = config_file()
            .ok_or_else(|| anyhow::anyhow!(msg("error.config")))?
            .with_file_name("lang");
        save_to(&path, self)
    }
}

fn load_from(path: &Path) -> LangPreference {
    match fs::read_to_string(path).unwrap_or_default().trim() {
        "en" => LangPreference::En,
        "ru" => LangPreference::Ru,
        _ => LangPreference::System,
    }
}

fn save_to(path: &Path, pref: LangPreference) -> Result<()> {
    let key = match pref {
        LangPreference::System => "system",
        LangPreference::En => "en",
        LangPreference::Ru => "ru",
    };
    write_atomic(path, key.as_bytes())
}

// The single application window and its background jobs share the selected language.
static ENGLISH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_message_language(lang: Lang) {
    ENGLISH.store(lang == Lang::En, std::sync::atomic::Ordering::Relaxed);
}

fn message_language() -> Lang {
    if ENGLISH.load(std::sync::atomic::Ordering::Relaxed) {
        Lang::En
    } else {
        Lang::Ru
    }
}

pub fn msg(key: &'static str) -> &'static str {
    tr(message_language(), key)
}

pub fn msg_fmt(key: &str, args: &[(&str, &str)]) -> String {
    tr_fmt(message_language(), key, args)
}

/// Look up a localized string, falling back to English if missing or empty.
pub fn tr(lang: Lang, key: &str) -> &str {
    let cats = catalogs();
    let map = match lang {
        Lang::En => &cats.en,
        Lang::Ru => &cats.ru,
    };
    if let Some(val) = map.get(key).filter(|s| !s.is_empty()) {
        return val.as_str();
    }
    if let Some(val) = cats.en.get(key).filter(|s| !s.is_empty()) {
        return val.as_str();
    }
    key
}

/// Format a localized string with named `{placeholder}` arguments.
pub fn tr_fmt(lang: Lang, key: &str, args: &[(&str, &str)]) -> String {
    // Values such as node names may themselves contain placeholder syntax.
    let mut rest = tr(lang, key);
    let mut out = String::with_capacity(rest.len());
    while let Some(open) = rest.find('{') {
        let Some(close) = rest[open..].find('}').map(|i| i + open) else {
            break;
        };
        out.push_str(&rest[..open]);
        let key = &rest[open + 1..close];
        if let Some((_, value)) = args.iter().find(|(name, _)| *name == key) {
            out.push_str(value);
        } else {
            out.push_str(&rest[open..=close]);
        }
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn extract_placeholders(text: &str) -> BTreeSet<String> {
        let mut set = BTreeSet::new();
        let mut rest = text;
        while let Some(start) = rest.find('{') {
            let after = &rest[start + 1..];
            if let Some(end) = after.find('}') {
                let name = &after[..end];
                if !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                    set.insert(name.to_owned());
                }
                rest = &after[end + 1..];
            } else {
                break;
            }
        }
        set
    }

    #[test]
    fn catalogs_have_matching_keys_and_placeholders() {
        let en: HashMap<String, String> = serde_json::from_str(EN_JSON).unwrap();
        let ru: HashMap<String, String> = serde_json::from_str(RU_JSON).unwrap();
        assert!(!en.is_empty());
        assert_eq!(en.len(), ru.len());
        for (k, en_val) in &en {
            let ru_val = ru.get(k).unwrap_or_else(|| panic!("Missing ru key: {k}"));
            assert!(!en_val.is_empty(), "Empty en value for {k}");
            assert!(!ru_val.is_empty(), "Empty ru value for {k}");
            assert_eq!(
                extract_placeholders(en_val),
                extract_placeholders(ru_val),
                "Placeholder mismatch for key {k}"
            );
        }
    }

    #[test]
    fn locale_detection_fallback_and_roundtrip() -> Result<()> {
        assert_eq!(lang_from_locale("ru_RU.UTF-8"), Some(Lang::Ru));
        assert_eq!(lang_from_locale("en_US.UTF-8"), Some(Lang::En));
        assert_eq!(lang_from_locale("de_DE.UTF-8"), Some(Lang::En));
        assert_eq!(lang_from_locale("C"), None);
        assert_eq!(tr(Lang::Ru, "missing.key"), "missing.key");
        assert_eq!(
            tr_fmt(
                Lang::En,
                "status.updated",
                &[("title", "{diff}"), ("diff", "OK")]
            ),
            "Updated: {diff} — OK"
        );
        assert_eq!(
            tr_fmt(Lang::En, "catalog.materials_count", &[("count", "7")]),
            "Materials · 7"
        );

        let dir = tempfile::tempdir()?;
        let path = dir.path().join("lang");
        assert_eq!(load_from(&path), LangPreference::System);
        for pref in [
            LangPreference::System,
            LangPreference::En,
            LangPreference::Ru,
        ] {
            save_to(&path, pref)?;
            assert_eq!(load_from(&path), pref);
        }
        Ok(())
    }
}
