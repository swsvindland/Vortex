//! A Bethesda game's INI files in `Documents\My Games`:
//!
//! - Baking (upstream `ini_prep`): `<ini>.base` holds the user's own
//!   settings, and every deploy writes `<ini>.baked` and the live INI from it
//!   with Vortex's settings applied. Changes the user or the game made to the
//!   live INI since the last bake are carried into `.base` first; purging puts
//!   `.base` back. INI tweaks from mods and collections are merged in before
//!   Vortex's settings (`ini_tweaks`).
//! - The settings applied (upstream `apply-settings`): the save folder
//!   (`gamebryo-savegame-management`) and archive invalidation
//!   (`gamebryo-archive-invalidation`), whose other half backdates the
//!   game's own archives so loose files from mods win over them.
//! - Per-profile settings (`local-gamesettings`): a profile with "Game
//!   Settings" has its own copy of the `.base` files, swapped in when it
//!   becomes active; the shared ones wait in a backup meanwhile.
//!
//! Not ported: the Saves page.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

/// A game's settings files (upstream `gameSettingsFiles`, `iniFiles`).
#[derive(Debug, Clone, Copy)]
pub struct SettingsFiles {
    /// The game's folder under `Documents\My Games` (it differs per store).
    pub my_games: &'static str,
    /// The INI files, `true` for those that may be missing (`SkyrimCustom.ini`).
    pub files: &'static [(&'static str, bool)],
    /// The INI the save folder goes into (savegame management's `iniName`);
    /// `None` for games whose saves Vortex leaves alone (Starfield).
    pub saves_ini: Option<&'static str>,
    /// Put before `Saves\` (upstream `profileSavePath`: Enderal's saves are
    /// given as `..\Enderal\Saves\`).
    pub saves_prefix: &'static str,
    /// Archive invalidation, for the games upstream supports it for.
    pub invalidation: Option<Invalidation>,
}

impl SettingsFiles {
    /// The INI files' names.
    pub fn file_names(&self) -> Vec<&'static str> {
        self.files.iter().map(|(name, _)| *name).collect()
    }
}

/// `gamebryo-archive-invalidation`'s entry for a game.
#[derive(Debug, Clone, Copy)]
pub struct Invalidation {
    /// The INI `[Archive] bInvalidateOlderFiles` goes into (upstream `iniName`).
    pub ini: &'static str,
    /// The game's own archives in its data folder (upstream `fileFilter`),
    /// backdated so loose files from mods win over them.
    pub archives: fn(&str) -> bool,
    /// The date they get, local time (upstream `targetAge`).
    pub date: (i32, u32, u32),
}

/// One `[section] key=value` in one INI file, applied by every bake.
pub type Setting = (&'static str, &'static str, &'static str, String);

/// The settings Vortex applies (upstream `applySaveSettings` and
/// archive invalidation's `applyIniSettings`), by file.
pub fn applied_settings(settings: &SettingsFiles, profile_id: &str, local_saves: bool) -> Vec<Setting> {
    let mut out = Vec::new();
    if let Some(ini) = settings.saves_ini {
        out.push((ini, "General", "SLocalSavePath", format!("{}{}", settings.saves_prefix, save_path(profile_id, local_saves))));
    }
    if let Some(inv) = &settings.invalidation {
        out.push((inv.ini, "Archive", "bInvalidateOlderFiles", "1".into()));
        out.push((inv.ini, "Archive", "sResourceDataDirsFinal", String::new()));
    }
    out
}

/// `Documents\My Games`, or `VORTEX_RS_MY_GAMES` (for trying things on a
/// fake game without touching the real settings).
pub fn my_games_root() -> Option<PathBuf> {
    std::env::var_os("VORTEX_RS_MY_GAMES")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::document_dir().map(|d| d.join("My Games")))
}

/// The required files that are missing (upstream `checkGlobalFiles`).
pub fn missing_files(settings: &SettingsFiles, my_games: &Path) -> Vec<PathBuf> {
    settings.files.iter().filter(|(_, optional)| !optional).map(|(name, _)| my_games.join(name)).filter(|p| !p.is_file()).collect()
}

/// Upstream's message when they are.
pub fn missing_message(missing: &[PathBuf]) -> String {
    let list: Vec<String> = missing.iter().map(|p| format!("\"{}\"", p.display())).collect();
    format!(
        "Files are missing or not writeable:\n{}\n\nSome games need to be run at least once before they can be modded.",
        list.join("\n")
    )
}

fn suffixed(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

fn read_text(path: &Path) -> Result<Option<String>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

fn write_if_changed(path: &Path, text: &str) -> Result<()> {
    if read_text(path)?.as_deref() != Some(text) {
        fs::write(path, text).with_context(|| format!("writing {}", path.display()))?;
    }
    Ok(())
}

/// The user's settings for `live`: its `.base`, or the live file before the
/// first bake.
fn base_of(live: &Path) -> PathBuf {
    let base = suffixed(live, ".base");
    if base.is_file() { base } else { live.to_path_buf() }
}

/// Carry changes made to the live INIs since the last bake into `.base`
/// (upstream `discoverSettingsChanges`).
pub fn discover_changes(settings: &SettingsFiles, my_games: &Path) -> Result<()> {
    for (name, _) in settings.files {
        let live = my_games.join(name);
        let (base, baked) = (suffixed(&live, ".base"), suffixed(&live, ".baked"));
        let (Some(now), Some(then), Some(mut text)) = (read_text(&live)?, read_text(&baked)?, read_text(&base)?) else {
            continue;
        };
        let (now, then) = (parse_ini(&now), parse_ini(&then));
        let mut changed = false;
        for (k, (section, key, value)) in &now {
            if then.get(k).map(|(_, _, v)| v) != Some(value) {
                text = set_ini_value(&text, section, key, value);
                changed = true;
            }
        }
        for (k, (section, key, _)) in &then {
            if !now.contains_key(k) {
                text = remove_ini_value(&text, section, key);
                changed = true;
            }
        }
        if changed {
            fs::write(&base, text).with_context(|| format!("writing {}", base.display()))?;
        }
    }
    Ok(())
}

/// Write the live INIs from `.base` with `applied` set in theirs
/// (upstream `bakeSettings` and `apply-settings`). A game that has not
/// written its INIs yet is left alone: the game makes them from its
/// defaults on the first run.
pub fn bake(settings: &SettingsFiles, my_games: &Path, applied: &[Setting]) -> Result<()> {
    bake_with_tweaks(settings, my_games, &BTreeMap::new(), applied)
}

/// [`bake`], merging INI tweaks into the `.base` text first (upstream
/// `bakeSettings`: the tweaks, then `apply-settings`). `tweaks` are tweak
/// files by the INI they edit, lowercased (`ini_tweaks::collect`).
pub fn bake_with_tweaks(
    settings: &SettingsFiles,
    my_games: &Path,
    tweaks: &BTreeMap<String, Vec<PathBuf>>,
    applied: &[Setting],
) -> Result<()> {
    if !missing_files(settings, my_games).is_empty() {
        return Ok(());
    }
    discover_changes(settings, my_games)?;
    for (name, _) in settings.files {
        let live = my_games.join(name);
        let base = suffixed(&live, ".base");
        let mut text = match read_text(&base)? {
            Some(text) => text,
            None => {
                let text = read_text(&live)?.unwrap_or_default();
                fs::write(&base, &text).with_context(|| format!("writing {}", base.display()))?;
                text
            }
        };
        if let Some(files) = tweaks.get(&name.to_lowercase()) {
            text = crate::ini_tweaks::apply(&text, files);
        }
        for (_, section, key, value) in applied.iter().filter(|(file, ..)| name.eq_ignore_ascii_case(file)) {
            text = set_ini_value(&text, section, key, value);
        }
        write_if_changed(&suffixed(&live, ".baked"), &text)?;
        write_if_changed(&live, &text)?;
    }
    Ok(())
}

/// Put the user's own settings back (upstream `purgeChanges`).
pub fn purge(settings: &SettingsFiles, my_games: &Path) -> Result<()> {
    discover_changes(settings, my_games)?;
    for (name, _) in settings.files {
        let live = my_games.join(name);
        if let Some(text) = read_text(&suffixed(&live, ".base"))? {
            write_if_changed(&suffixed(&live, ".baked"), &text)?;
            write_if_changed(&live, &text)?;
        }
    }
    Ok(())
}

/// Copy the user's settings (`.base`) out of My Games.
fn save_files(settings: &SettingsFiles, my_games: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to).with_context(|| format!("creating {}", to.display()))?;
    for (name, _) in settings.files {
        let source = base_of(&my_games.join(name));
        if source.is_file() {
            fs::copy(&source, to.join(name)).with_context(|| format!("copying {}", source.display()))?;
        }
    }
    Ok(())
}

/// Make a saved set the user's settings: `.base`, `.baked` and the live
/// file (the next bake applies Vortex's settings). `false` if `from` holds
/// none; a file it lacks is left as it is (upstream skips it).
fn restore_files(settings: &SettingsFiles, from: &Path, my_games: &Path) -> Result<bool> {
    if !settings.files.iter().any(|(name, optional)| !optional && from.join(name).is_file()) {
        return Ok(false);
    }
    for (name, _) in settings.files {
        let source = from.join(name);
        if source.is_file() {
            let live = my_games.join(name);
            for dest in [suffixed(&live, ".base"), live.clone(), suffixed(&live, ".baked")] {
                fs::copy(&source, &dest).with_context(|| format!("copying {} to {}", source.display(), dest.display()))?;
            }
        }
    }
    Ok(true)
}

/// Leave a profile with its own settings for one with or without them
/// (upstream `updateLocalGameSettings`). `leaving`: the old profile's
/// folder if it has its own settings; `entering`: the new one's. `backup`
/// keeps the shared settings while a profile's own are in place.
pub fn swap_settings(
    settings: &SettingsFiles,
    my_games: &Path,
    backup: &Path,
    leaving: Option<&Path>,
    entering: Option<&Path>,
) -> Result<()> {
    if leaving.is_none() && entering.is_none() {
        return Ok(());
    }
    let missing = missing_files(settings, my_games);
    if !missing.is_empty() {
        bail!("{}", missing_message(&missing));
    }
    discover_changes(settings, my_games)?;
    if let Some(old) = leaving {
        // What the game has now belongs to the old profile, and the shared
        // settings come back (none were kept if the profile got its own
        // settings while active: the current ones stay).
        save_files(settings, my_games, old)?;
        restore_files(settings, backup, my_games)?;
    }
    if let Some(new) = entering {
        save_files(settings, my_games, backup)?;
        // A profile without a copy yet starts from the current settings.
        if !restore_files(settings, new, my_games)? {
            save_files(settings, my_games, new)?;
        }
    }
    Ok(())
}

/// Upstream `profileSavePath`: relative to the My Games folder.
pub fn save_path(profile_id: &str, local_saves: bool) -> String {
    if local_saves { format!("Saves\\{profile_id}\\") } else { "Saves\\".to_string() }
}

/// The game's own archives in `data_dir` newer than the game's target date
/// (1 November 2008 for Skyrim) get that date, so loose files from mods win
/// over them (upstream `testArchivesAge`, on game activation). Returns how
/// many changed.
pub fn backdate_archives(data_dir: &Path, invalidation: &Invalidation) -> Result<usize> {
    use chrono::TimeZone as _;
    let (y, m, d) = invalidation.date;
    let target: std::time::SystemTime =
        chrono::Local.with_ymd_and_hms(y, m, d, 0, 0, 0).earliest().map(Into::into).unwrap_or(std::time::UNIX_EPOCH);
    let mut changed = 0;
    let entries = match fs::read_dir(data_dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e).with_context(|| format!("reading {}", data_dir.display())),
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let matches = entry.file_type().is_ok_and(|t| t.is_file()) && (invalidation.archives)(&name);
        if !matches || entry.metadata().and_then(|m| m.modified()).is_ok_and(|t| t <= target) {
            continue;
        }
        let path = entry.path();
        fs::File::options()
            .write(true)
            .open(&path)
            .and_then(|f| f.set_modified(target))
            .with_context(|| format!("updating the timestamp of {}", path.display()))?;
        changed += 1;
    }
    Ok(changed)
}

/// Node's `path.extname`: the extension with its dot (`.bsa`), `""` when
/// there is none, for porting upstream's archive filters as written.
pub fn extname(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) if i > 0 => &name[i..],
        _ => "",
    }
}

/// `[section] key` (both lowercase) → (section, key, value) as written.
fn parse_ini(text: &str) -> BTreeMap<(String, String), (String, String, String)> {
    let mut out = BTreeMap::new();
    let mut section = String::new();
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            section = t[1..t.len() - 1].trim().to_string();
        } else if !t.starts_with(';')
            && let Some((key, value)) = t.split_once('=')
        {
            let key = key.trim();
            out.entry((section.to_lowercase(), key.to_lowercase()))
                .or_insert_with(|| (section.clone(), key.to_string(), value.trim().to_string()));
        }
    }
    out
}

fn section_name(line: &str) -> Option<String> {
    let t = line.trim();
    (t.starts_with('[') && t.ends_with(']')).then(|| t[1..t.len() - 1].trim().to_string())
}

fn is_key(line: &str, key: &str) -> bool {
    let t = line.trim();
    !t.starts_with(';') && t.split_once('=').is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case(key))
}

fn join_lines(out: Vec<String>, text: &str, newline: &str) -> String {
    let mut result = out.join(newline);
    if text.is_empty() || text.ends_with('\n') {
        result.push_str(newline);
    }
    result
}

fn newline_of(text: &str) -> &'static str {
    if text.contains("\r\n") || text.is_empty() { "\r\n" } else { "\n" }
}

/// `key=value` in `[section]`, replacing the key's line, adding it at the
/// end of the section, or adding the section. Names compare without case;
/// the file's line endings are kept.
pub fn set_ini_value(text: &str, section: &str, key: &str, value: &str) -> String {
    let newline = newline_of(text);
    let entry = format!("{key}={value}");
    let mut out: Vec<String> = Vec::new();
    let mut in_section = false;
    let mut done = false;
    let end_of_section = |out: &Vec<String>| out.iter().rposition(|l| !l.trim().is_empty()).map_or(out.len(), |i| i + 1);
    for line in text.lines() {
        if let Some(name) = section_name(line) {
            if in_section && !done {
                // Add before the next section, after the section's last entry.
                out.insert(end_of_section(&out), entry.clone());
                done = true;
            }
            in_section = name.eq_ignore_ascii_case(section);
        } else if in_section && !done && is_key(line, key) {
            out.push(entry.clone());
            done = true;
            continue;
        }
        out.push(line.to_string());
    }
    if !done {
        if in_section {
            out.insert(end_of_section(&out), entry);
        } else {
            if out.last().is_some_and(|l| !l.trim().is_empty()) {
                out.push(String::new());
            }
            out.push(format!("[{section}]"));
            out.push(entry);
        }
    }
    join_lines(out, text, newline)
}

/// Drop `key` from `[section]`.
pub fn remove_ini_value(text: &str, section: &str, key: &str) -> String {
    let mut in_section = false;
    let out: Vec<String> = text
        .lines()
        .filter(|line| {
            if let Some(name) = section_name(line) {
                in_section = name.eq_ignore_ascii_case(section);
                true
            } else {
                !(in_section && is_key(line, key))
            }
        })
        .map(str::to_string)
        .collect();
    join_lines(out, text, newline_of(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SKYRIM_ARCHIVES: Invalidation = Invalidation {
        ini: "Skyrim.ini",
        archives: |name| name.starts_with("Skyrim - ") && extname(name).eq_ignore_ascii_case(".bsa"),
        date: (2008, 11, 1),
    };

    const SKYRIM: SettingsFiles = SettingsFiles {
        my_games: "Skyrim Special Edition",
        files: &[("Skyrim.ini", false), ("SkyrimPrefs.ini", false), ("SkyrimCustom.ini", true)],
        saves_ini: Some("Skyrim.ini"),
        saves_prefix: "",
        invalidation: Some(SKYRIM_ARCHIVES),
    };

    fn read(path: &Path) -> String {
        fs::read_to_string(path).unwrap_or_else(|_| "<missing>".into())
    }

    #[test]
    fn sets_values_and_keeps_the_rest() {
        let ini = "[General]\r\nsLanguage=ENGLISH\r\nSLocalSavePath=Saves\\\r\n\r\n[Display]\r\niSize W=1920\r\n";
        assert_eq!(
            set_ini_value(ini, "general", "sLocalSavePath", "Saves\\abc\\"),
            "[General]\r\nsLanguage=ENGLISH\r\nsLocalSavePath=Saves\\abc\\\r\n\r\n[Display]\r\niSize W=1920\r\n"
        );
        // Added to the section, before the blank line and the next section.
        assert_eq!(
            set_ini_value("[General]\nsLanguage=ENGLISH\n\n[Display]\nx=1\n", "General", "SLocalSavePath", "Saves\\"),
            "[General]\nsLanguage=ENGLISH\nSLocalSavePath=Saves\\\n\n[Display]\nx=1\n"
        );
        // Section added; an empty file gets one.
        assert_eq!(set_ini_value("[Display]\nx=1\n", "General", "K", "v"), "[Display]\nx=1\n\n[General]\nK=v\n");
        assert_eq!(set_ini_value("", "General", "K", "v"), "[General]\r\nK=v\r\n");
        // The last section, no newline at the end.
        assert_eq!(set_ini_value("[General]\na=1", "General", "K", "v"), "[General]\na=1\nK=v");
        assert_eq!(remove_ini_value("[A]\nk=1\n[B]\nk=2\n", "b", "K"), "[A]\nk=1\n[B]\n");
        assert_eq!(save_path("p1", true), "Saves\\p1\\");
        assert_eq!(save_path("p1", false), "Saves\\");
    }

    fn fake_my_games(root: &Path) -> PathBuf {
        let my_games = root.join("My Games");
        fs::create_dir_all(&my_games).unwrap();
        fs::write(my_games.join("Skyrim.ini"), "[General]\nsLanguage=ENGLISH\n\n[Display]\nfShadowDistance=3000\n").unwrap();
        fs::write(my_games.join("SkyrimPrefs.ini"), "[Display]\niSize W=1920\n").unwrap();
        my_games
    }

    #[test]
    fn bakes_and_purges_keeping_the_users_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let my_games = fake_my_games(tmp.path());
        let ini = my_games.join("Skyrim.ini");
        bake(&SKYRIM, &my_games, &applied_settings(&SKYRIM, "p1", true)).unwrap();
        assert_eq!(
            read(&ini),
            "[General]\nsLanguage=ENGLISH\nSLocalSavePath=Saves\\p1\\\n\n[Display]\nfShadowDistance=3000\n\n[Archive]\nbInvalidateOlderFiles=1\nsResourceDataDirsFinal=\n"
        );
        assert_eq!(read(&suffixed(&ini, ".baked")), read(&ini));
        assert_eq!(read(&suffixed(&ini, ".base")), "[General]\nsLanguage=ENGLISH\n\n[Display]\nfShadowDistance=3000\n");

        // The game changes a setting and drops one; the next bake keeps that.
        let edited = read(&ini).replace("fShadowDistance=3000", "fShadowDistance=5000").replace("sLanguage=ENGLISH\n", "");
        fs::write(&ini, edited).unwrap();
        bake(&SKYRIM, &my_games, &applied_settings(&SKYRIM, "p1", false)).unwrap();
        assert!(read(&ini).contains("fShadowDistance=5000"));
        assert!(read(&ini).contains("SLocalSavePath=Saves\\\n"));
        assert!(!read(&ini).contains("sLanguage"));

        // Purge: the user's own settings, with their change.
        purge(&SKYRIM, &my_games).unwrap();
        assert_eq!(read(&ini), "[General]\n\n[Display]\nfShadowDistance=5000\n");
    }

    /// INI tweaks go into the baked INIs, before Vortex's own settings, and
    /// never into `.base`: turned off or purged, they are gone.
    #[test]
    fn tweaks_are_baked_in_but_stay_out_of_the_users_settings() {
        let tmp = tempfile::tempdir().unwrap();
        let my_games = fake_my_games(tmp.path());
        let coll = tmp.path().join("collection");
        fs::create_dir_all(coll.join("INI Tweaks")).unwrap();
        fs::write(coll.join("INI Tweaks/GTS Changes [Skyrim].ini"), "[Display]\r\nfShadowDistance=8000\r\n[General]\r\nSLocalSavePath=Elsewhere\\\r\n").unwrap();
        fs::write(coll.join("INI Tweaks/GTS Changes [SkyrimPrefs].ini"), "[Grass]\r\nb=1\r\n").unwrap();
        let sources = [crate::ini_tweaks::TweakSource { dir: coll, enabled: crate::ini_tweaks::Enabled::All }];
        let tweaks = crate::ini_tweaks::collect(&sources, &SKYRIM.file_names());
        let applied = applied_settings(&SKYRIM, "p1", true);
        bake_with_tweaks(&SKYRIM, &my_games, &tweaks, &applied).unwrap();
        let ini = read(&my_games.join("Skyrim.ini"));
        assert!(ini.contains("fShadowDistance=8000"), "{ini}");
        assert!(ini.contains("SLocalSavePath=Saves\\p1\\"), "Vortex's save folder wins: {ini}");
        assert!(read(&my_games.join("SkyrimPrefs.ini")).contains("[Grass]\nb=1"));
        assert!(read(&suffixed(&my_games.join("Skyrim.ini"), ".base")).contains("fShadowDistance=3000"));

        // A deploy without them (the collection's mods disabled): gone again.
        bake_with_tweaks(&SKYRIM, &my_games, &BTreeMap::new(), &applied).unwrap();
        assert!(read(&my_games.join("Skyrim.ini")).contains("fShadowDistance=3000"));
        assert!(!read(&my_games.join("SkyrimPrefs.ini")).contains("Grass"));
        bake_with_tweaks(&SKYRIM, &my_games, &tweaks, &applied).unwrap();
        purge(&SKYRIM, &my_games).unwrap();
        assert!(read(&my_games.join("Skyrim.ini")).contains("fShadowDistance=3000"));
    }

    #[test]
    fn profiles_with_their_own_settings_swap_them() {
        let tmp = tempfile::tempdir().unwrap();
        let my_games = fake_my_games(tmp.path());
        let ini = my_games.join("Skyrim.ini");
        let backup = tmp.path().join("backup");
        let (a, b) = (tmp.path().join("profile-a"), tmp.path().join("profile-b"));
        let shadows = |p: &Path| read(p).lines().find(|l| l.starts_with("fShadowDistance")).unwrap_or("").to_string();
        bake(&SKYRIM, &my_games, &applied_settings(&SKYRIM, "default", false)).unwrap();

        // Into A (own settings): A starts from the shared ones, which are kept.
        swap_settings(&SKYRIM, &my_games, &backup, None, Some(&a)).unwrap();
        bake(&SKYRIM, &my_games, &applied_settings(&SKYRIM, "a", true)).unwrap();
        assert_eq!(shadows(&a.join("Skyrim.ini")), "fShadowDistance=3000");
        assert!(!read(&a.join("Skyrim.ini")).contains("SLocalSavePath"), "profiles keep the user's settings only");

        // The game changes A's settings; A to B (own settings too).
        fs::write(&ini, read(&ini).replace("3000", "1000")).unwrap();
        fs::write(my_games.join("SkyrimCustom.ini"), "[Display]\nfGamma=1.2\n").unwrap();
        swap_settings(&SKYRIM, &my_games, &backup, Some(&a), Some(&b)).unwrap();
        assert_eq!(shadows(&a.join("Skyrim.ini")), "fShadowDistance=1000");
        assert!(read(&a.join("SkyrimCustom.ini")).contains("fGamma=1.2"));
        assert_eq!(shadows(&ini), "fShadowDistance=3000", "B starts from the shared settings");
        assert_eq!(shadows(&b.join("Skyrim.ini")), "fShadowDistance=3000");
        fs::write(suffixed(&ini, ".base"), read(&ini).replace("3000", "2000")).unwrap();

        // B to a profile without its own settings: the shared ones come back.
        swap_settings(&SKYRIM, &my_games, &backup, Some(&b), None).unwrap();
        assert_eq!(shadows(&b.join("Skyrim.ini")), "fShadowDistance=2000");
        assert_eq!(shadows(&ini), "fShadowDistance=3000");
        assert_eq!(shadows(&suffixed(&ini, ".base")), "fShadowDistance=3000");

        // Back to A: its own.
        swap_settings(&SKYRIM, &my_games, &backup, None, Some(&a)).unwrap();
        assert_eq!(shadows(&ini), "fShadowDistance=1000");
    }

    #[test]
    fn a_game_never_run_is_refused_and_not_baked() {
        let tmp = tempfile::tempdir().unwrap();
        let my_games = tmp.path().join("My Games");
        fs::create_dir_all(&my_games).unwrap();
        fs::write(my_games.join("Skyrim.ini"), "x").unwrap();
        let err = swap_settings(&SKYRIM, &my_games, &tmp.path().join("b"), None, Some(&tmp.path().join("p"))).unwrap_err();
        assert!(format!("{err}").contains("SkyrimPrefs.ini"), "{err}");
        assert!(format!("{err}").contains("run at least once"));
        // Nothing to swap: nothing checked.
        swap_settings(&SKYRIM, &my_games, &tmp.path().join("b"), None, None).unwrap();
        bake(&SKYRIM, &my_games, &applied_settings(&SKYRIM, "p", false)).unwrap();
        assert_eq!(read(&my_games.join("Skyrim.ini")), "x");
        assert!(!suffixed(&my_games.join("Skyrim.ini"), ".base").exists());
    }

    #[test]
    fn backdates_the_games_own_archives() {
        let tmp = tempfile::tempdir().unwrap();
        for name in ["Skyrim - Textures0.bsa", "Skyrim - Misc.BSA", "MyMod.bsa", "Skyrim - Notes.txt"] {
            fs::write(tmp.path().join(name), b"x").unwrap();
        }
        assert_eq!(backdate_archives(tmp.path(), &SKYRIM_ARCHIVES).unwrap(), 2);
        let year = |name: &str| {
            let t: chrono::DateTime<chrono::Local> = fs::metadata(tmp.path().join(name)).unwrap().modified().unwrap().into();
            chrono::Datelike::year(&t)
        };
        assert_eq!(year("Skyrim - Textures0.bsa"), 2008);
        assert_eq!(year("Skyrim - Misc.BSA"), 2008);
        assert!(year("MyMod.bsa") > 2008, "mods' archives are left alone");
        assert_eq!(backdate_archives(tmp.path(), &SKYRIM_ARCHIVES).unwrap(), 0, "once is enough");
        assert_eq!(backdate_archives(&tmp.path().join("missing"), &SKYRIM_ARCHIVES).unwrap(), 0);
    }

    /// Fallout 4: saves go into Fallout4Custom.ini (made if missing), archive
    /// invalidation into Fallout4.ini; Enderal's save folder is relative to
    /// the parent folder (upstream `profileSavePath`).
    #[test]
    fn settings_go_into_their_own_files() {
        const FALLOUT4: SettingsFiles = SettingsFiles {
            my_games: "Fallout4",
            files: &[("Fallout4.ini", false), ("Fallout4Prefs.ini", false), ("Fallout4Custom.ini", true)],
            saves_ini: Some("Fallout4Custom.ini"),
            saves_prefix: "",
            invalidation: Some(Invalidation { ini: "Fallout4.ini", archives: |_| false, date: (2008, 11, 1) }),
        };
        let tmp = tempfile::tempdir().unwrap();
        let my_games = tmp.path().join("Fallout4");
        fs::create_dir_all(&my_games).unwrap();
        fs::write(my_games.join("Fallout4.ini"), "[General]\nsLanguage=en\n").unwrap();
        fs::write(my_games.join("Fallout4Prefs.ini"), "[Display]\n").unwrap();
        bake(&FALLOUT4, &my_games, &applied_settings(&FALLOUT4, "p1", true)).unwrap();
        assert_eq!(
            read(&my_games.join("Fallout4.ini")),
            "[General]\nsLanguage=en\n\n[Archive]\nbInvalidateOlderFiles=1\nsResourceDataDirsFinal=\n"
        );
        assert_eq!(read(&my_games.join("Fallout4Custom.ini")), "[General]\r\nSLocalSavePath=Saves\\p1\\\r\n");

        let enderal = SettingsFiles { saves_prefix: "..\\Enderal\\", invalidation: None, ..FALLOUT4 };
        let applied = applied_settings(&enderal, "p1", false);
        assert_eq!(applied, [("Fallout4Custom.ini", "General", "SLocalSavePath", "..\\Enderal\\Saves\\".to_string())]);
        // No saves management: nothing for them.
        let starfield = SettingsFiles { saves_ini: None, ..FALLOUT4 };
        assert!(applied_settings(&starfield, "p1", true).iter().all(|(_, _, key, _)| *key != "SLocalSavePath"));
        assert_eq!(extname("Fallout - Misc.bsa"), ".bsa");
        assert_eq!(extname("README"), "");
    }
}
