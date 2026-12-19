//! INI tweaks: small INI files a mod (or a collection) ships in its
//! `Ini Tweaks` folder, merged into the game's INIs by every bake.
//!
//! - Upstream `ini_prep` `bakeSettings`: for each enabled mod, in deployment
//!   order, the files of its tweaks folder that are enabled (or named exactly
//!   like one of the game's INIs) are merged into the INI they name:
//!   `Bright [Skyrim].ini` edits `Skyrim.ini`.
//! - The mods page's "Ini Tweaks" switches (`useIniTweaks`, `TweakList`):
//!   which tweaks of a mod are on (`enabledINITweaks`, kept in the mod's
//!   attributes here).
//! - `collections/initweaks.ts`: a collection's tweaks are all turned on when
//!   it is installed. The collection is not a mod in Vortex RS, so its tweaks
//!   apply while the active profile has any of its mods enabled.
//! - `InstallManager.processIniEdits`: an installer's INI edits become a
//!   `From Installer [<ini>].ini` tweak of the mod, turned on.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use serde_json::{Map, Value};

use crate::engine::Engine;

/// Upstream `INI_TWEAKS_PATH`. Collections write `INI Tweaks`: the folder is
/// found whatever its case.
pub const TWEAKS_FOLDER: &str = "Ini Tweaks";
/// Upstream `OPTIONAL_TWEAK_PREFIX`, dropped from a collection's tweaks.
pub const OPTIONAL_PREFIX: &str = "(optional).";
/// The mod attribute listing its enabled tweaks (upstream `enabledINITweaks`).
pub const ENABLED_ATTRIBUTE: &str = "enabledINITweaks";

/// An INI setting an installer asks for (upstream instruction `iniedit`).
#[derive(Debug, Clone, PartialEq)]
pub struct IniEdit {
    /// The INI file, e.g. `Skyrim.ini`.
    pub destination: String,
    pub section: String,
    pub key: String,
    pub value: String,
}

/// The tweaks folder of a mod's staging folder.
pub fn tweaks_dir(mod_dir: &Path) -> Option<PathBuf> {
    let exact = mod_dir.join(TWEAKS_FOLDER);
    if exact.is_dir() {
        return Some(exact);
    }
    fs::read_dir(mod_dir)
        .ok()?
        .flatten()
        .find(|e| e.file_type().is_ok_and(|t| t.is_dir()) && e.file_name().to_string_lossy().eq_ignore_ascii_case(TWEAKS_FOLDER))
        .map(|e| e.path())
}

/// Files in a folder, by name.
fn files_in(dir: &Path) -> Vec<String> {
    let Ok(rd) = fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<String> = rd
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    out.sort_by_key(|n| n.to_lowercase());
    out
}

/// What a tweak is called: `Bright` for `Bright [Skyrim].ini`; `None` for
/// any other file, such as one named after the game's INI, which is always
/// applied and so is no option (upstream `tweakName`).
pub fn tweak_name(file: &str) -> Option<String> {
    let lower = file.to_ascii_lowercase();
    if !lower.ends_with("].ini") {
        return None;
    }
    let open = file.rfind('[')?;
    let name = file[..open].trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// The INI a tweak file edits, lowercased: `skyrim.ini` for
/// `Bright [Skyrim].ini`, the file itself otherwise (upstream `getBaseFile`).
pub fn base_file(file: &str) -> String {
    let lower = file.to_lowercase();
    if let Some(stem) = lower.strip_suffix("].ini")
        && let Some(open) = stem.rfind('[')
    {
        return format!("{}.ini", &stem[open + 1..]);
    }
    lower
}

/// The tweaks a mod offers as switches, sorted (upstream `listTweaks`).
pub fn list(mod_dir: &Path) -> Vec<String> {
    tweaks_dir(mod_dir).map(|d| files_in(&d)).unwrap_or_default().into_iter().filter(|f| tweak_name(f).is_some()).collect()
}

/// Every file of a collection's tweaks folder, the optional prefix dropped
/// from their names on disk first (upstream `genRefreshTweaks` with
/// `removeOptionalPrefix`, run when the collection is installed).
pub fn refresh(mod_dir: &Path) -> Vec<String> {
    let Some(dir) = tweaks_dir(mod_dir) else { return Vec::new() };
    let mut out = Vec::new();
    for name in files_in(&dir) {
        let Some(at) = name.find(OPTIONAL_PREFIX) else {
            out.push(name);
            continue;
        };
        let trimmed = format!("{}{}", &name[..at], &name[at + OPTIONAL_PREFIX.len()..]);
        let (from, to) = (dir.join(&name), dir.join(&trimmed));
        let _ = fs::remove_file(&to);
        match fs::rename(&from, &to) {
            Ok(()) => out.push(trimmed),
            Err(e) => {
                tracing::error!(error = %e, "failed to remove optional prefix from ini file {}", from.display());
                out.push(name);
            }
        }
    }
    out
}

/// The tweaks a mod has on.
pub fn enabled(attributes: &Map<String, Value>) -> Vec<String> {
    attributes
        .get(ENABLED_ATTRIBUTE)
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default()
}

/// Turn one of a mod's tweaks on or off (upstream `setINITweakEnabled`).
pub fn set_enabled(attributes: &mut Map<String, Value>, tweak: &str, on: bool) {
    let mut list = enabled(attributes);
    list.retain(|t| t != tweak);
    if on {
        list.push(tweak.to_string());
    }
    if list.is_empty() {
        attributes.remove(ENABLED_ATTRIBUTE);
    } else {
        attributes.insert(ENABLED_ATTRIBUTE.into(), Value::from(list));
    }
}

/// Which of a source's tweak files apply.
#[derive(Debug, Clone)]
pub enum Enabled {
    /// A mod's: these (and files named like one of the game's INIs).
    Listed(Vec<String>),
    /// A collection's: all of them.
    All,
}

/// A staging folder that may hold tweaks.
#[derive(Debug, Clone)]
pub struct TweakSource {
    pub dir: PathBuf,
    pub enabled: Enabled,
}

/// The tweak files to apply, by the INI they edit (lowercased), in the
/// sources' order (upstream `bakeSettings`' list of tweaks). `ini_files` are
/// the game's INIs.
pub fn collect(sources: &[TweakSource], ini_files: &[&str]) -> BTreeMap<String, Vec<PathBuf>> {
    let names: Vec<String> = ini_files.iter().map(|n| n.to_lowercase()).collect();
    let mut out: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    for source in sources {
        let Some(dir) = tweaks_dir(&source.dir) else { continue };
        let on: Vec<String> = match &source.enabled {
            Enabled::Listed(list) => list.iter().map(|t| t.to_lowercase()).collect(),
            Enabled::All => Vec::new(),
        };
        for file in files_in(&dir) {
            let lower = file.to_lowercase();
            let wanted = names.contains(&lower) || matches!(source.enabled, Enabled::All) || on.contains(&lower);
            if wanted {
                out.entry(base_file(&file)).or_default().push(dir.join(&file));
            }
        }
    }
    out
}

/// The `[section] key=value` entries of an INI, in order. Keys outside a
/// section are dropped (the Windows INI functions upstream reads with have
/// none either), as are comments.
pub fn entries(text: &str) -> Vec<(String, String, String)> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut section: Option<String> = None;
    let mut out = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with(';') || t.starts_with('#') {
            continue;
        }
        if t.starts_with('[') && t.ends_with(']') {
            section = Some(t[1..t.len() - 1].trim().to_string());
        } else if let (Some(s), Some((key, value))) = (&section, t.split_once('=')) {
            let key = key.trim();
            if !key.is_empty() {
                out.push((s.clone(), key.to_string(), value.trim().to_string()));
            }
        }
    }
    out
}

/// `text` with the settings of these tweak files merged in, in order: later
/// files win (upstream `deepMerge`). A tweak that can't be read is skipped.
pub fn apply(text: &str, tweaks: &[PathBuf]) -> String {
    let mut text = text.to_string();
    for tweak in tweaks {
        let content = match fs::read(tweak) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(e) => {
                tracing::warn!(error = %e, "ini tweak {} not applied", tweak.display());
                continue;
            }
        };
        for (section, key, value) in entries(&content) {
            text = crate::game_settings::set_ini_value(&text, &section, &key, &value);
        }
    }
    text
}

/// One INI's edits, by section in the order first seen.
type Sections<'a> = Vec<(&'a str, Vec<&'a IniEdit>)>;

/// Write an installer's INI edits as tweaks of the mod in `mod_dir`, one
/// `From Installer [<ini>].ini` per INI (upstream `processIniEdits`).
/// Returns their file names, to be turned on.
pub fn write_installer_tweaks(mod_dir: &Path, edits: &[IniEdit]) -> Result<Vec<String>> {
    if edits.is_empty() {
        return Ok(Vec::new());
    }
    // By INI, then by section, each in the order first seen.
    let mut by_dest: Vec<(&str, Sections)> = Vec::new();
    for e in edits {
        let i = match by_dest.iter().position(|(d, _)| *d == e.destination) {
            Some(i) => i,
            None => {
                by_dest.push((&e.destination, Vec::new()));
                by_dest.len() - 1
            }
        };
        let sections = &mut by_dest[i].1;
        match sections.iter_mut().find(|(s, _)| *s == e.section) {
            Some((_, list)) => list.push(e),
            None => sections.push((&e.section, vec![e])),
        }
    }
    let dir = tweaks_dir(mod_dir).unwrap_or_else(|| mod_dir.join(TWEAKS_FOLDER));
    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let eol = if cfg!(windows) { "\r\n" } else { "\n" };
    let mut names = Vec::new();
    for (dest, sections) in by_dest {
        let content: Vec<String> = sections
            .iter()
            .map(|(section, list)| {
                std::iter::once(format!("[{section}]"))
                    .chain(list.iter().map(|e| format!("{} = {}", e.key, e.value)))
                    .collect::<Vec<_>>()
                    .join(eol)
            })
            .collect();
        let file = dest.rsplit(['/', '\\']).next().unwrap_or(dest);
        let stem = match file.rfind('.') {
            Some(i) if i > 0 => &file[..i],
            _ => file,
        };
        let name = format!("From Installer [{stem}].ini");
        let path = dir.join(&name);
        fs::write(&path, content.join(eol)).with_context(|| format!("writing {}", path.display()))?;
        names.push(name);
    }
    Ok(names)
}

impl Engine {
    /// What the active profile's bake merges into the game's INIs: the
    /// enabled mods' tweaks in deployment order, then those of collections
    /// with mods enabled in it.
    pub(crate) fn ini_tweaks_for_bake(&self, ini_files: &[&str]) -> BTreeMap<String, Vec<PathBuf>> {
        let Some(game) = self.game() else { return BTreeMap::new() };
        let staging = self.paths.staging(game.id());
        let sources = {
            let s = self.snapshot();
            let gs = &s.game_state;
            let enabled: Vec<&crate::state::ModEntry> =
                gs.mods.values().filter(|m| m.enabled && m.mod_type != "collection").collect();
            let mut warnings = Vec::new();
            let mut sources: Vec<TweakSource> = crate::deploy::deployment_order(&enabled, &mut warnings)
                .into_iter()
                .map(|m| TweakSource { dir: staging.join(&m.id), enabled: Enabled::Listed(self::enabled(&m.attributes)) })
                .collect();
            let mut collections: Vec<&crate::state::CollectionEntry> = gs
                .collections
                .values()
                .filter(|c| gs.mods.values().any(|m| m.enabled && m.collection.as_deref() == Some(c.slug.as_str())))
                .collect();
            collections.sort_by_key(|c| c.installed_at);
            sources.extend(collections.into_iter().map(|c| TweakSource { dir: staging.join(&c.folder), enabled: Enabled::All }));
            sources
        };
        collect(&sources, ini_files)
    }

    /// A mod's tweaks as (file, name, on), for the mods page.
    pub fn mod_ini_tweaks(&self, mod_id: &str) -> Vec<(String, String, bool)> {
        let Some(game) = self.game() else { return Vec::new() };
        let Some(attributes) = self.snapshot().game_state.mods.get(mod_id).map(|m| m.attributes.clone()) else {
            return Vec::new();
        };
        let on = enabled(&attributes);
        list(&self.paths.staging(game.id()).join(mod_id))
            .into_iter()
            .map(|f| {
                let name = tweak_name(&f).unwrap_or_else(|| f.clone());
                let is_on = on.contains(&f);
                (f, name, is_on)
            })
            .collect()
    }

    /// Turn a mod's tweak on or off; it applies with the next deployment.
    pub fn set_ini_tweak_enabled(self: &Arc<Self>, mod_id: &str, tweak: &str, on: bool) {
        self.mutate_persisted(|s| {
            if let Some(m) = s.game_state.mods.get_mut(mod_id) {
                set_enabled(&mut m.attributes, tweak, on);
                s.needs_deploy = true;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_base_files() {
        assert_eq!(tweak_name("GTS Changes [Skyrim].ini").as_deref(), Some("GTS Changes"));
        assert_eq!(tweak_name("Bright[SkyrimPrefs].INI").as_deref(), Some("Bright"));
        assert_eq!(tweak_name("Skyrim.ini"), None);
        assert_eq!(tweak_name("readme.txt"), None);
        assert_eq!(tweak_name(" [Skyrim].ini"), None);
        assert_eq!(base_file("GTS Changes [SkyrimPrefs].ini"), "skyrimprefs.ini");
        assert_eq!(base_file("(optional).Water [Skyrim].ini"), "skyrim.ini");
        assert_eq!(base_file("Skyrim.ini"), "skyrim.ini");
    }

    #[test]
    fn entries_skip_comments_and_keys_without_a_section() {
        let text = "\u{feff}stray=1\r\n; a comment\r\n[Display]\r\n fGamma = 1.2 \r\n\r\n[General]\r\nsLanguage=ENGLISH\r\nnot a key\r\n";
        assert_eq!(
            entries(text),
            [
                ("Display".to_string(), "fGamma".to_string(), "1.2".to_string()),
                ("General".to_string(), "sLanguage".to_string(), "ENGLISH".to_string())
            ]
        );
    }

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// A collection's `INI Tweaks` (any case) all apply, a mod's only those
    /// it has on or those named like the game's INI; later ones win.
    #[test]
    fn collects_and_applies_in_order() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, coll) = (tmp.path().join("a"), tmp.path().join("collection"));
        write(&a.join("Ini Tweaks/Bright [Skyrim].ini"), "[Display]\nfGamma=1.5\n");
        write(&a.join("Ini Tweaks/Dark [Skyrim].ini"), "[Display]\nfGamma=0.5\n");
        write(&a.join("Ini Tweaks/skyrim.ini"), "[General]\nbAlways=1\n");
        write(&coll.join("INI Tweaks/GTS Changes [Skyrim].ini"), "[Display]\r\nfGamma=1.0\r\n[Grass]\r\niMinGrassSize=60\r\n");
        write(&coll.join("INI Tweaks/GTS Changes [SkyrimPrefs].ini"), "[Display]\r\niShadowMapResolution=2048\r\n");
        write(&coll.join("INI Tweaks/Other [Fallout4].ini"), "[X]\ny=1\n");
        let sources = [
            TweakSource { dir: a.clone(), enabled: Enabled::Listed(vec!["bright [skyrim].ini".into()]) },
            TweakSource { dir: coll.clone(), enabled: Enabled::All },
            TweakSource { dir: tmp.path().join("no tweaks"), enabled: Enabled::All },
        ];
        let found = collect(&sources, &["Skyrim.ini", "SkyrimPrefs.ini", "SkyrimCustom.ini"]);
        let names = |ini: &str| -> Vec<String> {
            found.get(ini).map(|v| v.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect()).unwrap_or_default()
        };
        assert_eq!(names("skyrim.ini"), ["Bright [Skyrim].ini", "skyrim.ini", "GTS Changes [Skyrim].ini"]);
        assert_eq!(names("skyrimprefs.ini"), ["GTS Changes [SkyrimPrefs].ini"]);

        let base = "[General]\r\nsLanguage=ENGLISH\r\n\r\n[Display]\r\nfGamma=1.0000\r\n";
        let baked = apply(base, &found["skyrim.ini"]);
        assert_eq!(baked, "[General]\r\nsLanguage=ENGLISH\r\nbAlways=1\r\n\r\n[Display]\r\nfGamma=1.0\r\n\r\n[Grass]\r\niMinGrassSize=60\r\n");
    }

    #[test]
    fn optional_prefix_is_dropped() {
        let tmp = tempfile::tempdir().unwrap();
        write(&tmp.path().join("INI Tweaks/(optional).Water [Skyrim].ini"), "[Water]\nx=1\n");
        write(&tmp.path().join("INI Tweaks/Plain [Skyrim].ini"), "");
        assert_eq!(refresh(tmp.path()), ["Water [Skyrim].ini", "Plain [Skyrim].ini"]);
        assert!(tmp.path().join("INI Tweaks/Water [Skyrim].ini").is_file());
        assert!(!tmp.path().join("INI Tweaks/(optional).Water [Skyrim].ini").exists());
        assert_eq!(list(tmp.path()), ["Plain [Skyrim].ini", "Water [Skyrim].ini"]);
    }

    #[test]
    fn installer_edits_become_an_enabled_tweak_per_ini() {
        let tmp = tempfile::tempdir().unwrap();
        let edit = |d: &str, s: &str, k: &str, v: &str| IniEdit { destination: d.into(), section: s.into(), key: k.into(), value: v.into() };
        let names = write_installer_tweaks(
            tmp.path(),
            &[
                edit("Skyrim.ini", "Display", "fGamma", "1.2"),
                edit("SkyrimPrefs.ini", "Grass", "b", "0"),
                edit("Skyrim.ini", "General", "a", "1"),
                edit("Skyrim.ini", "Display", "c", "2"),
            ],
        )
        .unwrap();
        assert_eq!(names, ["From Installer [Skyrim].ini", "From Installer [SkyrimPrefs].ini"]);
        let text = fs::read_to_string(tmp.path().join("Ini Tweaks/From Installer [Skyrim].ini")).unwrap();
        let eol = if cfg!(windows) { "\r\n" } else { "\n" };
        assert_eq!(text, ["[Display]", "fGamma = 1.2", "c = 2", "[General]", "a = 1"].join(eol));
        assert_eq!(entries(&text).len(), 3);

        let mut attributes = Map::new();
        set_enabled(&mut attributes, &names[0], true);
        set_enabled(&mut attributes, &names[1], true);
        set_enabled(&mut attributes, &names[1], false);
        assert_eq!(enabled(&attributes), [names[0].clone()]);
        set_enabled(&mut attributes, &names[0], false);
        assert!(attributes.is_empty());
    }

    /// Gate To Sovngarde's layout: the collection ships `INI Tweaks/GTS
    /// Changes [Skyrim].ini` (folder in other case); with one of its mods
    /// enabled, both its tweaks are baked after the mods' own.
    #[test]
    fn a_collections_tweaks_are_baked_while_its_mods_are_enabled() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("data");
        let game_dir = tmp.path().join("game");
        fs::create_dir_all(game_dir.join("Data")).unwrap();
        fs::write(game_dir.join("SkyrimSE.exe"), b"").unwrap();
        let paths = crate::state::AppPaths { root: root.clone() };
        let mut settings = crate::state::Settings { active_game: Some("skyrimse".into()), ..Default::default() };
        settings.game_paths.insert("skyrimse".into(), game_dir.clone());
        fs::create_dir_all(&root).unwrap();
        settings.save(&paths).unwrap();
        let engine = Engine::with_paths(paths.clone()).unwrap();
        assert_eq!(engine.game_dir().as_deref(), Some(game_dir.as_path()), "must never touch the real game");

        let staging = paths.staging("skyrimse");
        let collection = staging.join("collection-gts-rev1").join("INI Tweaks");
        fs::create_dir_all(&collection).unwrap();
        fs::write(collection.join("GTS Changes [Skyrim].ini"), "[Display]\nfGamma=1.1\n").unwrap();
        fs::write(collection.join("(optional).GTS Changes [SkyrimPrefs].ini"), "[Display]\niSize W=1920\n").unwrap();
        let mut names = refresh(&staging.join("collection-gts-rev1"));
        names.sort();
        assert_eq!(names, ["GTS Changes [SkyrimPrefs].ini", "GTS Changes [Skyrim].ini"]);
        let mod_dir = staging.join("member");
        fs::create_dir_all(mod_dir.join("Ini Tweaks")).unwrap();
        fs::write(mod_dir.join("Ini Tweaks/Off [Skyrim].ini"), "[Display]\nfGamma=9\n").unwrap();
        fs::write(mod_dir.join("Ini Tweaks/On [Skyrim].ini"), "[Display]\nfGamma=2\n").unwrap();

        let entry: crate::state::CollectionEntry = serde_json::from_value(serde_json::json!({
            "slug": "gts", "name": "Gate To Sovngarde", "revision": 1, "folder": "collection-gts-rev1",
            "installed_at": "2026-12-18T00:00:00Z", "required": 1, "optional": 0
        }))
        .unwrap();
        engine.mutate(|s| {
            let mut m = crate::state::ModEntry::new_for_test("member");
            m.collection = Some("gts".into());
            set_enabled(&mut m.attributes, "On [Skyrim].ini", true);
            s.game_state.mods.insert("member".into(), m);
            s.game_state.collections.insert("gts".into(), entry);
        });
        let tweaks = engine.ini_tweaks_for_bake(&["Skyrim.ini", "SkyrimPrefs.ini"]);
        let names = |f: &str| tweaks.get(f).map(|v| v.iter().map(|p| p.file_name().unwrap().to_string_lossy().to_string()).collect::<Vec<_>>());
        assert_eq!(names("skyrim.ini").unwrap(), ["On [Skyrim].ini", "GTS Changes [Skyrim].ini"]);
        assert_eq!(names("skyrimprefs.ini").unwrap(), ["GTS Changes [SkyrimPrefs].ini"]);

        // The collection's mods all off: its tweaks go too.
        engine.mutate(|s| s.game_state.mods.get_mut("member").unwrap().enabled = false);
        assert!(engine.ini_tweaks_for_bake(&["Skyrim.ini", "SkyrimPrefs.ini"]).is_empty());
    }
}
