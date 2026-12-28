//! Minimal i18n helper for OverloadCore (EN/RU).
//!
//! Catalogs live in `locales/<code>.toml` (embedded at compile time). Resolution
//! chain: player_lang -> config.locale -> "en" -> key. Placeholders `{name}` are
//! substituted from a small map; unknown keys return the key itself.

use std::collections::HashMap;
use std::sync::OnceLock;

const EN_TOML: &str = include_str!("../locales/en.toml");
const RU_TOML: &str = include_str!("../locales/ru.toml");

#[derive(Clone, Debug, Default)]
pub struct Catalog {
    pub entries: HashMap<String, String>,
}

static EN: OnceLock<Catalog> = OnceLock::new();
static RU: OnceLock<Catalog> = OnceLock::new();

fn parse_catalog(src: &str) -> Catalog {
    // Flat dotted keys: section.key = "value". Minimal parser (no nested tables beyond one level).
    let mut entries = HashMap::new();
    let mut section = String::new();
    for raw in src.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_owned();
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim();
            let mut val = v.trim();
            if val.starts_with('"') && val.ends_with('"') && val.len() >= 2 {
                val = &val[1..val.len() - 1];
            }
            let full = if section.is_empty() {
                key.to_owned()
            } else {
                format!("{section}.{key}")
            };
            // Unescape common sequences.
            let val = val.replace("\\n", "\n").replace("\\\"", "\"");
            entries.insert(full, val);
        }
    }
    Catalog { entries }
}

fn en() -> &'static Catalog {
    EN.get_or_init(|| parse_catalog(EN_TOML))
}
fn ru() -> &'static Catalog {
    RU.get_or_init(|| parse_catalog(RU_TOML))
}

pub fn catalog(code: &str) -> &'static Catalog {
    match code {
        "ru" => ru(),
        _ => en(),
    }
}

/// Resolve the effective locale code from a player preference and the server default.
pub fn resolve_code(player_lang: Option<&str>, config_locale: &str) -> &'static str {
    for candidate in [player_lang, Some(config_locale), Some("en")] {
        if let Some(c) = candidate {
            let c = c.trim().to_ascii_lowercase();
            if c == "en" || c == "ru" {
                // return a static str
                return if c == "ru" { "ru" } else { "en" };
            }
        }
    }
    "en"
}

/// Translate `key` using the catalog for `code`, with fallback chain.
/// Substitutes `{name}` placeholders from `params`.
pub fn t(code: &str, key: &str, params: &[(&str, &str)]) -> String {
    let mut value = catalog(code)
        .entries
        .get(key)
        .cloned()
        .or_else(|| en().entries.get(key).cloned())
        .unwrap_or_else(|| key.to_owned());
    for (k, v) in params {
        value = value.replace(&format!("{{{k}}}"), v);
    }
    value
}

/// Compare two dotted version strings. Returns -1/0/1.
pub fn cmp_versions(a: &str, b: &str) -> i32 {
    let parse = |s: &str| -> Vec<u64> {
        s.trim_start_matches('v')
            .split('.')
            .filter_map(|p| p.split('-').next().unwrap_or(p).parse::<u64>().ok())
            .collect()
    };
    let va = parse(a);
    let vb = parse(b);
    let n = va.len().max(vb.len());
    for i in 0..n {
        let x = *va.get(i).unwrap_or(&0);
        let y = *vb.get(i).unwrap_or(&0);
        if x < y {
            return -1;
        }
        if x > y {
            return 1;
        }
    }
    // prerelease handling: a version with '-' is less than one without
    let a_pre = a.contains('-');
    let b_pre = b.contains('-');
    if a_pre && !b_pre {
        return -1;
    }
    if !a_pre && b_pre {
        return 1;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_to_en_then_key() {
        assert_eq!(t("zz", "common.unknown_command", &[]), t("en", "common.unknown_command", &[]));
        assert_eq!(t("en", "no.such.key", &[]), "no.such.key");
    }

    #[test]
    fn placeholders() {
        let s = t("en", "common.permission_denied", &[("node", "overload.admin.update")]);
        assert!(s.contains("overload.admin.update"));
    }

    #[test]
    fn resolve_code_chain() {
        assert_eq!(resolve_code(Some("ru"), "en"), "ru");
        assert_eq!(resolve_code(Some("fr"), "ru"), "ru");
        assert_eq!(resolve_code(Some("fr"), "zz"), "en");
        assert_eq!(resolve_code(None, "ru"), "ru");
    }

    #[test]
    fn cmp_versions_basic() {
        assert_eq!(cmp_versions("1.0.0", "1.0.1"), -1);
        assert_eq!(cmp_versions("1.0.1", "1.0.0"), 1);
        assert_eq!(cmp_versions("1.0.0", "1.0.0"), 0);
        assert_eq!(cmp_versions("v1.2.3", "1.2.4"), -1);
        assert!(cmp_versions("1.0.0-rc1", "1.0.0") < 0);
    }
}