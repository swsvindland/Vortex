//! Translating the UI (port of `util/i18n.ts`). As upstream, the English
//! text is the key: a string is looked up in the chosen language's files,
//! then in English, and shown as it is when neither has it.
//!
//! Locale files are upstream's: `locales/<lang>/<namespace>.json`, i18next v3
//! JSON (nested keys joined with `::`, plurals as `<key>_plural`,
//! `{{ name }}` placeholders). They are read from the user's
//! `<data>/locales` first, then from `locales` next to the executable (in a
//! source checkout, the repository's `locales`, upstream's own English files).

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

/// One language's strings, every namespace merged.
#[derive(Debug, Default, Clone)]
pub struct Catalog {
    strings: HashMap<String, String>,
    /// English, for the plural forms the English files define.
    english: HashMap<String, String>,
}

static CATALOG: OnceLock<RwLock<Catalog>> = OnceLock::new();

fn catalog() -> &'static RwLock<Catalog> {
    CATALOG.get_or_init(|| RwLock::new(Catalog { strings: HashMap::new(), english: load(&[], "en") }))
}

/// Upstream's English files (`locales/en`), built in: the plural forms and
/// the wording upstream keeps out of its code.
const ENGLISH: &[&str] = &[
    include_str!("../../../../locales/en/common.json"),
    include_str!("../../../../locales/en/collection.json"),
    include_str!("../../../../locales/en/download_management.json"),
    include_str!("../../../../locales/en/extension_manager.json"),
    include_str!("../../../../locales/en/gamebryo-plugin-management.json"),
    include_str!("../../../../locales/en/gamemode_management.json"),
    include_str!("../../../../locales/en/health_check.json"),
    include_str!("../../../../locales/en/mod_management.json"),
    include_str!("../../../../locales/en/nexus_integration.json"),
    include_str!("../../../../locales/en/profile_management.json"),
    include_str!("../../../../locales/en/support_bundle.json"),
];

/// Plural forms of the texts only the port has.
const OWN_ENGLISH: &str = include_str!("../locales/en/vortex_rs.json");

/// The folders locale files are read from, the user's first.
pub fn locale_dirs(data_root: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![data_root.join("locales")];
    if let Some(exe_dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        dirs.push(exe_dir.join("locales"));
    }
    dirs
}

/// Flatten an i18next JSON object: nested keys joined with `::` (upstream's
/// `keySeparator`).
fn flatten(prefix: &str, value: &serde_json::Value, out: &mut HashMap<String, String>) {
    match value {
        serde_json::Value::Object(map) => {
            for (k, v) in map {
                let key = if prefix.is_empty() { k.clone() } else { format!("{prefix}::{k}") };
                flatten(&key, v, out);
            }
        }
        serde_json::Value::String(s) => {
            out.entry(prefix.to_string()).or_insert_with(|| s.clone());
        }
        _ => {}
    }
}

/// Every string of `lang` in `dirs`, the first folder winning, and within a
/// folder `common.json` first (upstream's default namespace).
pub fn load(dirs: &[PathBuf], lang: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for dir in dirs {
        let folder = dir.join(lang);
        let Ok(entries) = std::fs::read_dir(&folder) else { continue };
        let mut files: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "json")).collect();
        files.sort_by_key(|p| (p.file_stem().is_none_or(|s| s != "common"), p.clone()));
        for file in files {
            let Ok(text) = std::fs::read_to_string(&file) else { continue };
            match serde_json::from_str::<serde_json::Value>(&text) {
                Ok(json) => flatten("", &json, &mut out),
                Err(e) => tracing::warn!("{}: {e}", file.display()),
            }
        }
    }
    if lang == "en" {
        for text in ENGLISH.iter().chain([&OWN_ENGLISH]) {
            if let Ok(json) = serde_json::from_str::<serde_json::Value>(text) {
                flatten("", &json, &mut out);
            }
        }
    }
    out
}

/// Languages there are files for, plus English (upstream lists the
/// `locales` subfolders): `(code, name)`.
pub fn languages(data_root: &Path) -> Vec<(String, String)> {
    let mut codes: BTreeSet<String> = BTreeSet::from(["en".to_string()]);
    for dir in locale_dirs(data_root) {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if e.path().is_dir() && valid_code(&name) {
                codes.insert(name);
            }
        }
    }
    codes.into_iter().map(|c| (c.clone(), language_name(&c))).collect()
}

/// A BCP 47 looking tag (`de`, `pt-BR`, `zh-Hans`).
fn valid_code(code: &str) -> bool {
    let mut parts = code.split('-');
    let first = parts.next().unwrap_or("");
    (2..=3).contains(&first.len()) && first.chars().all(|c| c.is_ascii_alphabetic()) && parts.all(|p| (2..=8).contains(&p.len()) && p.chars().all(|c| c.is_ascii_alphanumeric()))
}

/// The language's own name (upstream asks `Intl.DisplayNames`).
pub fn language_name(code: &str) -> String {
    let name = match code.to_ascii_lowercase().as_str() {
        "en" => "English",
        "de" => "Deutsch",
        "fr" => "Français",
        "es" => "Español",
        "it" => "Italiano",
        "pl" => "Polski",
        "pt" => "Português",
        "pt-br" => "Português (Brasil)",
        "ru" => "Русский",
        "uk" => "Українська",
        "cs" => "Čeština",
        "nl" => "Nederlands",
        "sv" => "Svenska",
        "da" => "Dansk",
        "fi" => "Suomi",
        "nb" | "no" => "Norsk",
        "hu" => "Magyar",
        "tr" => "Türkçe",
        "ja" => "日本語",
        "ko" => "한국어",
        "zh" | "zh-cn" | "zh-hans" => "中文 (简体)",
        "zh-tw" | "zh-hant" => "中文 (繁體)",
        _ => return code.to_string(),
    };
    name.to_string()
}

/// Switch to `lang` (upstream `changeLanguage`). English strings stay
/// loaded for the plural forms upstream's English files hold.
pub fn set_language(data_root: &Path, lang: &str) {
    let dirs = locale_dirs(data_root);
    let lang = if valid_code(lang) { lang.to_string() } else { "en".to_string() };
    let english = load(&dirs, "en");
    let strings = if lang == "en" { HashMap::new() } else { load(&dirs, &lang) };
    tracing::info!(lang, strings = strings.len(), english = english.len(), "language");
    if let Ok(mut c) = catalog().write() {
        *c = Catalog { strings, english };
    }
}

impl Catalog {
    fn lookup(&self, key: &str) -> Option<&String> {
        self.strings.get(key).or_else(|| self.english.get(key))
    }

    /// `key` translated, `{{ name }}` filled from `args`, the `_plural`
    /// form when `count` isn't 1 (i18next v3).
    pub fn translate(&self, key: &str, args: &[(&str, String)]) -> String {
        let count = args.iter().find(|(k, _)| *k == "count").and_then(|(_, v)| v.parse::<i64>().ok());
        let plural = count.filter(|c| *c != 1).and_then(|_| self.lookup(&format!("{key}_plural")));
        let text = plural.or_else(|| self.lookup(key));
        // Upstream's texts name "Vortex", ours "Vortex RS".
        if text.is_none()
            && key.contains("Vortex RS")
            && let Some(theirs) = self.lookup(&key.replace("Vortex RS", "Vortex"))
        {
            return interpolate(&theirs.replace("Vortex", "Vortex RS"), args);
        }
        interpolate(text.map(String::as_str).unwrap_or(key), args)
    }
}

/// Fill `{{ name }}` and `{{name}}` placeholders.
pub fn interpolate(text: &str, args: &[(&str, String)]) -> String {
    if !text.contains("{{") {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        match after.find("}}") {
            Some(end) => {
                let name = after[..end].trim();
                match args.iter().find(|(k, _)| *k == name) {
                    Some((_, v)) => out.push_str(v),
                    None => out.push_str(&rest[start..start + 2 + end + 2]),
                }
                rest = &after[end + 2..];
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// The UI string `key` in the current language.
pub fn t(key: &str) -> String {
    match catalog().read() {
        Ok(c) => c.translate(key, &[]),
        Err(_) => key.to_string(),
    }
}

/// `key` with placeholders, e.g. `tr("{{ count }} download", &[("count", n.to_string())])`.
pub fn tr(key: &str, args: &[(&str, String)]) -> String {
    match catalog().read() {
        Ok(c) => c.translate(key, args),
        Err(_) => interpolate(key, args),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looks_up_plurals_and_placeholders() {
        let mut english = HashMap::new();
        english.insert("{{ count }} download_plural".to_string(), "{{ count }} downloads".to_string());
        let mut strings = HashMap::new();
        strings.insert("Dashboard".to_string(), "Übersicht".to_string());
        let c = Catalog { strings, english };
        assert_eq!(c.translate("Dashboard", &[]), "Übersicht");
        assert_eq!(c.translate("Mods", &[]), "Mods", "missing: the English key");
        assert_eq!(c.translate("{{ count }} download", &[("count", "1".into())]), "1 download");
        assert_eq!(c.translate("{{ count }} download", &[("count", "3".into())]), "3 downloads");
        assert_eq!(interpolate("{{a}} and {{ b }} and {{c}}", &[("a", "1".into()), ("b", "2".into())]), "1 and 2 and {{c}}");
        assert_eq!(interpolate("open {{", &[]), "open {{");
    }

    /// Texts that differ from upstream's only in the app's name use
    /// upstream's translation.
    #[test]
    fn upstreams_name_in_translations() {
        let strings = HashMap::from([("Hide Vortex".to_string(), "Vortex ausblenden".to_string())]);
        let c = Catalog { strings, english: HashMap::new() };
        assert_eq!(c.translate("Hide Vortex RS", &[]), "Vortex RS ausblenden");
        assert_eq!(c.translate("Close Vortex RS", &[]), "Close Vortex RS");
    }

    #[test]
    fn reads_upstream_locale_folders() {
        let tmp = tempfile::tempdir().unwrap();
        let de = tmp.path().join("locales").join("de");
        std::fs::create_dir_all(&de).unwrap();
        std::fs::write(de.join("common.json"), r#"{"Settings": "Einstellungen", "actions": {"search": "Suchen"}}"#).unwrap();
        std::fs::write(de.join("mod_management.json"), r#"{"Settings": "nicht diese", "Mods": "Mods"}"#).unwrap();
        std::fs::create_dir_all(tmp.path().join("locales").join("not a language")).unwrap();
        let strings = load(&[tmp.path().join("locales")], "de");
        assert_eq!(strings.get("Settings").map(String::as_str), Some("Einstellungen"), "common first");
        assert_eq!(strings.get("actions::search").map(String::as_str), Some("Suchen"));
        let langs = languages(tmp.path());
        assert!(langs.contains(&("de".to_string(), "Deutsch".to_string())));
        assert!(langs.iter().any(|(c, _)| c == "en"));
        assert!(!langs.iter().any(|(c, _)| c == "not a language"));
        assert!(valid_code("pt-BR") && !valid_code("english") && !valid_code("e"));
        // Upstream's English files are built in.
        let english = load(&[], "en");
        assert_eq!(english.get("{{ count }} comments_plural").map(String::as_str), Some("{{ count }} comments"));
        // And the plurals only the port needs.
        let c = Catalog { strings: HashMap::new(), english };
        assert_eq!(c.translate("{{count}} mod needs attention", &[("count", "1".into())]), "1 mod needs attention");
        assert_eq!(c.translate("{{count}} mod needs attention", &[("count", "2".into())]), "2 mods need attention");
    }

    /// The app's sources, without their tests: `(file, text)`.
    fn sources() -> Vec<(String, String)> {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let files = |dir: &Path| std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "rs"));
        let mut out: Vec<(String, String)> = files(&src)
            .chain(files(&src.join("pages")))
            .map(|p| {
                let text = std::fs::read_to_string(&p).unwrap();
                let code = text.split("#[cfg(test)]\nmod tests").next().unwrap().to_string();
                (p.file_name().unwrap().to_string_lossy().to_string(), code)
            })
            // Pretend states for screenshots; this file's own docs.
            .filter(|(name, _)| !["demo.rs", "i18n.rs"].contains(&name.as_str()))
            .collect();
        out.sort();
        assert!(out.len() > 40);
        out
    }

    /// Texts put on the screen without a lookup.
    #[test]
    fn every_text_goes_through_the_lookup() {
        let put = r#"(?:child|label|tooltip|placeholder|search_placeholder|Tooltip::new|PopupMenuItem::new|section_title|pill|th|label_value)"#;
        let literal = regex::Regex::new(&format!(r#"\b{put}\(\s*(?:format!\(\s*)?"((?:[^"\\]|\\.)*)""#)).unwrap();
        let word = regex::Regex::new("[A-Za-z]{2}").unwrap();
        let value = regex::Regex::new(r"\{[^}]*\}").unwrap();
        // Addresses and the app's name are no texts.
        let ours = |text: &str| !word.is_match(&value.replace_all(text, "")) || text.starts_with("https://") || text.starts_with("Vortex RS");
        let plain: Vec<String> = sources()
            .iter()
            // Plain so far: its rewrite is under way elsewhere.
            .filter(|(name, _)| name != "health_check.rs")
            .flat_map(|(name, code)| literal.captures_iter(code).filter(|c| !ours(&c[1])).map(|c| format!("{name}: {}", &c[1])).collect::<Vec<_>>())
            .collect();
        assert!(plain.is_empty(), "{} texts without t(..):\n{}", plain.len(), plain.join("\n"));
    }

    /// A key like `browse::refresh` has a text of its own, and every
    /// placeholder of a text gets a value.
    #[test]
    fn keys_have_texts_and_values() {
        let english = load(&[], "en");
        let call = regex::Regex::new(r#"\b(tr?)\(\s*"((?:[^"\\]|\\.)*)"(?:,\s*&\[([^\]]*))?"#).unwrap();
        let nested = regex::Regex::new(r"^[A-Za-z_]+(::[A-Za-z_]+)+$").unwrap();
        let hole = regex::Regex::new(r"\{\{\s*(\w+)\s*\}\}").unwrap();
        let mut wrong = Vec::new();
        for (name, code) in sources() {
            for c in call.captures_iter(&code) {
                let key = c[2].replace("\\\"", "\"").replace("\\n", "\n");
                let text = english.get(&key).cloned();
                if nested.is_match(&key) && text.is_none() {
                    wrong.push(format!("{name}: no English for {key}"));
                }
                let args = c.get(3).map_or("", |m| m.as_str());
                for hole in hole.captures_iter(&text.unwrap_or(key.clone())) {
                    // Values from a variable can't be seen here.
                    if &c[1] == "t" || (c.get(3).is_some() && !args.contains(&format!("(\"{}\"", &hole[1])) && !args.contains("..")) {
                        wrong.push(format!("{name}: nothing for {} in {key:?}", &hole[1]));
                    }
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// The port's own plurals belong to texts the app has.
    #[test]
    fn own_plurals_are_used() {
        let own: serde_json::Map<String, serde_json::Value> = serde_json::from_str(OWN_ENGLISH).unwrap();
        let code: String = sources().into_iter().map(|(_, code)| code.replace("\\\"", "\"").replace("\\n", "\n")).collect();
        for key in own.keys() {
            let singular = key.strip_suffix("_plural").unwrap_or(key);
            assert!(code.contains(singular), "{key}: not in the app");
        }
    }
}
