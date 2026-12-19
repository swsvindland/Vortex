//! The font checks of upstream `gamebryo-test-settings`, run when a game is
//! activated:
//!
//! - "oblivion-fonts": the fonts `Oblivion.ini` names in `[Fonts]` must be
//!   in the game folder; "Fix" puts the game's own font back for each
//!   missing one (or drops the entry).
//! - "skyrim-fonts" (Skyrim, Enderal, Skyrim SE and VR): the fonts
//!   `Data\interface\fontconfig.txt` loads must be the game's own (listed in
//!   `Skyrim - Interface.bsa`) or installed as files.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use parking_lot::Mutex;

use crate::engine::{Engine, Level};
use crate::notifications::Note;
use crate::test_runner::{Check, Event, Severity, TestResult};

pub const OBLIVION_FONTS: Check = Check { id: "oblivion-fonts", events: &[Event::GameActivated], run: oblivion_fonts };
pub const SKYRIM_FONTS: Check = Check { id: "skyrim-fonts", events: &[Event::GameActivated], run: skyrim_fonts };

/// Oblivion's own fonts by `[Fonts]` key (upstream `oblivionDefaultFonts`).
pub const OBLIVION_DEFAULT_FONTS: &[(&str, &str)] = &[
    ("sfontfile_1", "Data\\Fonts\\Kingthings_Regular.fnt"),
    ("sfontfile_2", "Data\\Fonts\\Kingthings_Shadowed.fnt"),
    ("sfontfile_3", "Data\\Fonts\\Tahoma_Bold_Small.fnt"),
    ("sfontfile_4", "Data\\Fonts\\Daedric_Font.fnt"),
    ("sfontfile_5", "Data\\Fonts\\Handwritten.fnt"),
];

/// The games the Skyrim check runs for.
const SKYRIM_GAMES: &[&str] = &["skyrim", "enderal", "skyrimse", "skyrimvr"];
const INTERFACE_BSA: &str = "Skyrim - Interface.bsa";

/// The `key=value` entries of `[section]` (section name without case), in order.
pub fn ini_section(text: &str, section: &str) -> Vec<(String, String)> {
    let mut inside = false;
    let mut out = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            inside = t[1..t.len() - 1].trim().eq_ignore_ascii_case(section);
        } else if inside
            && !t.starts_with(';')
            && let Some((k, v)) = t.split_once('=')
        {
            out.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    out
}

/// The fonts of `[Fonts]` that aren't Oblivion's own and aren't in the game
/// folder (upstream `missingOblivionFont`).
pub fn missing_oblivion_fonts(ini: &str, game_dir: &Path) -> Vec<String> {
    let defaults: BTreeSet<String> = OBLIVION_DEFAULT_FONTS.iter().map(|(_, f)| f.to_lowercase()).collect();
    ini_section(ini, "Fonts")
        .into_iter()
        .map(|(_, font)| font)
        .filter(|font| !defaults.contains(&font.to_lowercase()))
        .filter(|font| !in_folder(game_dir, font).exists())
        .collect()
}

/// `rel` (with `\` or `/`) under `dir`.
fn in_folder(dir: &Path, rel: &str) -> PathBuf {
    rel.split(['\\', '/']).filter(|p| !p.is_empty()).fold(dir.to_path_buf(), |p, part| p.join(part))
}

/// The INI with each missing font put back to the game's own for its key,
/// or its entry dropped (upstream `fixOblivionFonts`).
pub fn fix_oblivion_fonts(ini: &str, missing: &[String]) -> String {
    let mut text = ini.to_string();
    for (key, value) in ini_section(ini, "Fonts") {
        if !missing.contains(&value) {
            continue;
        }
        let default = OBLIVION_DEFAULT_FONTS.iter().find(|(k, _)| k.eq_ignore_ascii_case(&key)).map(|(_, f)| *f);
        text = match default {
            Some(font) => crate::game_settings::set_ini_value(&text, "Fonts", &key, font),
            None => crate::game_settings::remove_ini_value(&text, "Fonts", &key),
        };
    }
    text
}

fn oblivion_fonts(engine: &Arc<Engine>) -> Result<Option<TestResult>> {
    let Some(game) = engine.game().filter(|g| g.id() == "oblivion") else { return Ok(None) };
    // Not this check's job to report a game that isn't found.
    let Some(game_dir) = engine.game_dir() else { return Ok(None) };
    let Some((_, my_games, _)) = engine.local_settings(game.as_ref()) else { return Ok(None) };
    let ini_path = my_games.join("Oblivion.ini");
    let ini = match std::fs::read(&ini_path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        // A missing INI is "check-global-files"'s to report.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Ok(Some(TestResult::new(Severity::Error, "Failed to read Oblivion.ini.", format!("{}: {e}", ini_path.display()))));
        }
    };
    let missing = missing_oblivion_fonts(&ini, &game_dir);
    if missing.is_empty() {
        return Ok(None);
    }
    let long = format!("Fonts referenced in oblivion.ini don't seem to be installed:\n{}", missing.join("\n"));
    Ok(Some(TestResult::new(Severity::Error, "Fonts missing.", long).fix(move |_| {
        let text = String::from_utf8_lossy(&std::fs::read(&ini_path).with_context(|| format!("reading {}", ini_path.display()))?).into_owned();
        std::fs::write(&ini_path, fix_oblivion_fonts(&text, &missing)).with_context(|| format!("writing {}", ini_path.display()))
    })))
}

/// The game's own fonts by game, read once a run (upstream `defaultFonts`).
static DEFAULT_FONTS: Mutex<BTreeMap<String, BTreeSet<String>>> = Mutex::new(BTreeMap::new());

/// The fonts in the interface archive's `interface` folder, as
/// `interface\<name>.swf` in lowercase.
pub fn default_skyrim_fonts(interface_bsa: &Path) -> Result<BTreeSet<String>> {
    let index = super::archives::read_index(interface_bsa)?;
    Ok(index
        .read_dir("interface")
        .into_iter()
        .filter(|name| name.to_lowercase().ends_with(".swf"))
        .map(|name| format!("interface\\{}", name.to_lowercase()))
        .collect())
}

/// The fonts `fontconfig.txt` loads that are neither the game's own nor
/// installed, as paths in the data folder (upstream `missingSkyrimFonts`).
/// No `fontconfig.txt` is no problem.
pub fn missing_skyrim_fonts(data: &Path, defaults: &BTreeSet<String>) -> Vec<PathBuf> {
    let Ok(bytes) = std::fs::read(data.join("interface").join("fontconfig.txt")) else { return Vec::new() };
    let text = String::from_utf8_lossy(&bytes);
    text.split('\n')
        .filter(|row| row.starts_with("fontlib "))
        .map(|row| {
            let row = row.trim();
            // `fontlib "Interface\fonts_en.swf"`: the quoted part.
            let quoted = row["fontlib".len()..].trim_start();
            let font = match (quoted.chars().next(), quoted.rfind(['"', '\''])) {
                (Some('"' | '\''), Some(end)) if end > 0 => &quoted[1..end],
                _ => row,
            };
            font.to_lowercase().replace('/', "\\")
        })
        .filter(|font| !defaults.contains(font))
        .map(|font| in_folder(data, &font))
        .filter(|path| !path.exists())
        .collect()
}

fn skyrim_fonts(engine: &Arc<Engine>) -> Result<Option<TestResult>> {
    let Some(game) = engine.game().filter(|g| SKYRIM_GAMES.contains(&g.id())) else { return Ok(None) };
    let Some(game_dir) = engine.game_dir() else { return Ok(None) };
    let data = game.mod_dir(&game_dir);
    let cached = DEFAULT_FONTS.lock().get(game.id()).cloned();
    let defaults = match cached {
        Some(d) => d,
        None => {
            let bsa = data.join(INTERFACE_BSA);
            match default_skyrim_fonts(&bsa) {
                Ok(d) => {
                    DEFAULT_FONTS.lock().insert(game.id().to_string(), d.clone());
                    d
                }
                Err(e) => {
                    // The default fonts are unknown: no check this time.
                    let note = if bsa.is_file() {
                        Note::new(Level::Error, format!("{}\n{e:#}", bsa.display())).title("Failed to read default fonts")
                    } else {
                        Note::new(Level::Error, format!("{e:#}"))
                            .title(format!("\"{INTERFACE_BSA}\" appears to be missing"))
                            .id("skyrim_interface_bsa_missing")
                    };
                    engine.send_note(note);
                    return Ok(None);
                }
            }
        }
    };
    let missing = missing_skyrim_fonts(&data, &defaults);
    if missing.is_empty() {
        return Ok(None);
    }
    let list: Vec<String> = missing.iter().map(|p| p.display().to_string()).collect();
    let long = format!("Fonts referenced in fontconfig.txt don't seem to be installed:\n{}", list.join("\n"));
    Ok(Some(TestResult::new(Severity::Error, "Fonts missing.", long)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::games::gamebryo::archives::{BSA_SKYRIMSE, tests::bsa_bytes};

    #[test]
    fn oblivion_fonts_and_their_fix() {
        let game = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(game.path().join("Data/Fonts")).unwrap();
        std::fs::write(game.path().join("Data/Fonts/Mine.fnt"), "").unwrap();
        let ini = "[General]\r\nsLanguage=ENGLISH\r\n[Fonts]\r\nSFontFile_1=Data\\Fonts\\Kingthings_Regular.fnt\r\n\
                   SFontFile_2=Data\\Fonts\\Gone.fnt\r\nSFontFile_3=Data\\Fonts\\Mine.fnt\r\nSFontFile_6=Data\\Fonts\\Extra.fnt\r\n";
        let missing = missing_oblivion_fonts(ini, game.path());
        assert_eq!(missing, ["Data\\Fonts\\Gone.fnt", "Data\\Fonts\\Extra.fnt"]);
        let fixed = fix_oblivion_fonts(ini, &missing);
        assert_eq!(
            ini_section(&fixed, "fonts"),
            [
                ("SFontFile_1".to_string(), "Data\\Fonts\\Kingthings_Regular.fnt".to_string()),
                ("SFontFile_2".to_string(), "Data\\Fonts\\Kingthings_Shadowed.fnt".to_string()),
                ("SFontFile_3".to_string(), "Data\\Fonts\\Mine.fnt".to_string()),
            ]
        );
        assert!(fixed.contains("sLanguage=ENGLISH\r\n"), "the rest stays as it was");
        assert!(missing_oblivion_fonts(&fixed, game.path()).is_empty());
    }

    #[test]
    fn skyrim_fonts_come_from_the_interface_archive() {
        let game = tempfile::tempdir().unwrap();
        let data = game.path().join("Data");
        std::fs::create_dir_all(data.join("interface")).unwrap();
        let bsa = bsa_bytes(
            BSA_SKYRIMSE,
            true,
            &[("interface", "fonts_console.swf", b"a"), ("interface", "fonts_en.swf", b"b"), ("interface", "fontconfig.txt", b"c")],
        );
        std::fs::write(data.join(INTERFACE_BSA), bsa).unwrap();
        let defaults = default_skyrim_fonts(&data.join(INTERFACE_BSA)).unwrap();
        assert_eq!(defaults.iter().map(String::as_str).collect::<Vec<_>>(), ["interface\\fonts_console.swf", "interface\\fonts_en.swf"]);
        // No fontconfig.txt: nothing to check.
        assert!(missing_skyrim_fonts(&data, &defaults).is_empty());
        std::fs::write(data.join("interface/mine.swf"), "").unwrap();
        std::fs::write(
            data.join("interface/fontconfig.txt"),
            "fontlib \"Interface\\fonts_console.swf\"\r\nfontlib \"Interface\\Mine.swf\"\r\nfontlib 'Interface/Gone.swf'\r\nmap \"$ConsoleFont\" = \"Arial\" Normal\r\n",
        )
        .unwrap();
        assert_eq!(missing_skyrim_fonts(&data, &defaults), [data.join("interface").join("gone.swf")]);
    }

    #[test]
    fn checks_run_for_their_games_only() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = crate::state::AppPaths { root: tmp.path().to_path_buf() };
        crate::state::Settings { reuse_vortex_downloads: false, ..Default::default() }.save(&paths).unwrap();
        let engine = Engine::with_paths(paths).unwrap();
        // Cyberpunk is managed.
        assert!(oblivion_fonts(&engine).unwrap().is_none());
        assert!(skyrim_fonts(&engine).unwrap().is_none());
    }
}
