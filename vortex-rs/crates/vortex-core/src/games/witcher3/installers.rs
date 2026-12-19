//! The Witcher 3's installers (port of `installers.ts`, `modFolders.ts`,
//! `scriptStyle.ts`), in upstream's priority order.

use std::sync::{Arc, LazyLock};

use anyhow::{Result, bail};
use regex::Regex;
use serde_json::{Value, json};

use super::{CONFIG_MATRIX_REL_PATH, GAME_ID, MOD_TYPE_DLC, MOD_TYPE_MENU_MOD_ROOT, PART_SUFFIX, has_menu_mod_pattern};
use crate::install::{InstallContext, Installer, Instruction, Supported, paths};

/// `MAX_MOD_NAME_LENGTH`: the remaster's 64-byte folder name buffer, less the terminator.
pub const MAX_MOD_NAME_LENGTH: usize = 63;

/// `SCRIPT_STYLE_ATTRIBUTE` and its values (`W3ScriptStyle`).
pub const SCRIPT_STYLE_ATTRIBUTE: &str = "w3ScriptStyle";

pub(super) fn all() -> Vec<Arc<dyn Installer>> {
    vec![
        Arc::new(ScriptMergerDummy),
        Arc::new(MenuModRoot),
        Arc::new(Mixed),
        Arc::new(TopLevel),
        Arc::new(Content),
        Arc::new(DlcMod),
    ]
}

fn files_only(files: &[String]) -> impl Iterator<Item = &String> {
    files.iter().filter(|f| !paths::is_dir(f))
}

fn segments(p: &str) -> Vec<&str> {
    p.trim_end_matches('/').split('/').collect()
}

fn has_extension(p: &str) -> bool {
    !paths::extension_lower(p).is_empty()
}

fn copy(source: &str, destination: String) -> Instruction {
    Instruction::Copy { source: source.to_string(), destination }
}

fn for_game(ctx: &InstallContext, supported: bool) -> Supported {
    if supported && ctx.game_id == GAME_ID { Supported::yes() } else { Supported::no() }
}

/// The install folder's name upstream (`basename(destinationPath, ".installing")`):
/// the archive's name without its extension.
fn install_name(ctx: &InstallContext) -> String {
    std::path::Path::new(ctx.archive_name)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| ctx.mod_name.to_string())
}

/// `makeModFolderName`: `mod` + the name without whitespace; over-long names
/// are cut and given a hash suffix so two can't end up in one folder.
pub fn make_mod_folder_name(archive_name: &str, max_length: usize) -> String {
    let name: String = format!("mod{}", archive_name.chars().filter(|c| !c.is_whitespace()).collect::<String>());
    let units: Vec<u16> = name.encode_utf16().collect();
    if units.len() <= max_length {
        return name;
    }
    let hash = units.iter().fold(0u32, |h, &c| h.wrapping_mul(31).wrapping_add(u32::from(c)));
    let suffix = format!("_{}", base36(hash));
    let keep = max_length.saturating_sub(suffix.len());
    format!("{}{suffix}", String::from_utf16_lossy(&units[..keep]))
}

fn base36(mut n: u32) -> String {
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if n == 0 {
        return "0".into();
    }
    let mut out = Vec::new();
    while n > 0 {
        out.push(DIGITS[(n % 36) as usize]);
        n /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

static ANNOTATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"@(wrapMethod|replaceMethod|addMethod|addField)\b").expect("valid annotation pattern"));

/// Scripts ship in UTF-8 or UTF-16 LE (with its byte order mark).
fn decode_script(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xff, 0xfe]) {
        let units: Vec<u16> = bytes[2..].as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

/// `scriptStyleAttribute`: how the mod changes scripts. "none" without
/// scripts, "annotation" when every script only uses annotations
/// (`@wrapMethod` & co, which need no merging), else "override".
fn script_style(files: &[String], ctx: &InstallContext) -> Instruction {
    let scripts: Vec<&String> = files_only(files).filter(|f| f.to_lowercase().ends_with(".ws")).collect();
    let style = if scripts.is_empty() {
        "none"
    } else if scripts.iter().all(|s| std::fs::read(ctx.extracted.join(s)).is_ok_and(|b| ANNOTATION.is_match(&decode_script(&b)))) {
        "annotation"
    } else {
        "override"
    };
    Instruction::Attribute { key: SCRIPT_STYLE_ATTRIBUTE.into(), value: Value::String(style.into()) }
}

fn mod_components(names: Vec<String>) -> Instruction {
    Instruction::Attribute { key: "modComponents".into(), value: json!(names) }
}

/// `scriptmergerdummy` (15): the Script Merger is a tool, not a mod.
struct ScriptMergerDummy;

impl Installer for ScriptMergerDummy {
    fn id(&self) -> &str {
        "scriptmergerdummy"
    }
    fn priority(&self) -> i32 {
        15
    }
    fn test(&self, files: &[String], ctx: &InstallContext) -> Result<Supported> {
        Ok(for_game(ctx, files.iter().any(|f| f == "WitcherScriptMerger.exe")))
    }
    fn install(&self, _files: &[String], _ctx: &InstallContext) -> Result<Vec<Instruction>> {
        bail!(
            "The Witcher 3 Script Merger is a tool, not a mod — it can't be installed this way.\n\
             Install it on its own and add it on the Tools page (\"W3 Script Merger\")."
        )
    }
}

/// `witcher3menumodroot` (20): menu mods. Config matrix XMLs go to the
/// game's config matrix folder, everything else keeps its place below the
/// archive's mod folder; loose `content` and settings fragments get a
/// `Mods\<mod>` folder.
struct MenuModRoot;

impl Installer for MenuModRoot {
    fn id(&self) -> &str {
        MOD_TYPE_MENU_MOD_ROOT
    }
    fn priority(&self) -> i32 {
        20
    }
    fn test(&self, files: &[String], ctx: &InstallContext) -> Result<Supported> {
        Ok(for_game(ctx, files.iter().any(|f| has_menu_mod_pattern(f))))
    }
    fn install(&self, files: &[String], ctx: &InstallContext) -> Result<Vec<Instruction>> {
        let filtered: Vec<&String> = files_only(files).filter(|f| has_extension(f)).collect();
        let is_input = |f: &str| f.to_lowercase().contains(CONFIG_MATRIX_REL_PATH);
        let input_files: Vec<&String> = filtered.iter().copied().filter(|f| is_input(f)).collect();
        // A config file found twice is probably the mod plus a backup of the
        // vanilla one: take the copy outside a "backup" folder.
        let mut unique_input: Vec<&String> = Vec::new();
        for file in &input_files {
            let name = paths::file_name(file);
            if unique_input.iter().any(|u| paths::file_name(u) == name) {
                continue;
            }
            let instances = input_files.iter().filter(|f| paths::file_name(f) == name).count();
            if instances == 1 || !file.to_lowercase().contains("backup") {
                unique_input.push(file);
            }
        }
        let mut other: Vec<&String> = filtered.iter().copied().filter(|f| !is_input(f)).collect();

        let bin_idx = unique_input.first().and_then(|f| f.to_lowercase().split('/').position(|s| s == "bin"));
        let in_mods = |f: &str| f.to_lowercase().split('/').any(|s| s == "mods");
        let mod_files: Vec<&String> = other.iter().copied().filter(|f| in_mods(f)).collect();
        let mods_idx = mod_files.first().and_then(|f| f.to_lowercase().split('/').position(|s| s == "mods"));
        let mut mod_names: Vec<String> = Vec::new();
        if let Some(idx) = mods_idx {
            for file in &mod_files {
                let name = segments(file).get(idx + 1).map(|s| s.to_string()).unwrap_or_default();
                if !mod_names.contains(&name) {
                    mod_names.push(name);
                }
            }
        }
        other.retain(|f| !mod_files.contains(f));

        let mod_name = match bin_idx {
            Some(i) if i > 0 => segments(input_files[0]).get(i - 1).map(|s| s.to_string()).unwrap_or_default(),
            _ => format!("mod{}", install_name(ctx)).chars().filter(|c| !c.is_whitespace()).collect(),
        };

        let mut out: Vec<Instruction> = unique_input
            .iter()
            .map(|f| copy(f, format!("{CONFIG_MATRIX_REL_PATH}/{}", paths::file_name(f))))
            .collect();
        for file in other {
            let all = segments(file);
            let mut rel: Vec<&str> = match bin_idx {
                Some(i) if i < all.len() => all[i..].to_vec(),
                _ => all,
            };
            let first = rel[0].to_lowercase();
            if first == "content" || first.ends_with(PART_SUFFIX) {
                let mut prefixed = vec!["Mods", mod_name.as_str()];
                prefixed.append(&mut rel);
                rel = prefixed;
            }
            out.push(copy(file, rel.join("/")));
        }
        out.extend(mod_files.iter().map(|f| copy(f, f.to_string())));
        if !mod_names.is_empty() {
            out.push(mod_components(mod_names));
        }
        Ok(out)
    }
}

/// `hasPrefix`: the folder above the first `content` folder contains `prefix`.
fn has_prefix(prefix: &str, file: &str) -> bool {
    let lower = file.to_lowercase();
    let segs = segments(&lower);
    match segs.iter().position(|s| *s == "content") {
        None | Some(0) => false,
        Some(i) => segs[i - 1].contains(prefix),
    }
}

/// `witcher3mixed` (25): an archive with both `dlc...` and `mod...` folders.
struct Mixed;

impl Installer for Mixed {
    fn id(&self) -> &str {
        "witcher3mixed"
    }
    fn priority(&self) -> i32 {
        25
    }
    fn test(&self, files: &[String], ctx: &InstallContext) -> Result<Supported> {
        let supported = files.iter().any(|f| has_prefix("dlc", f)) && files.iter().any(|f| has_prefix("mod", f));
        Ok(for_game(ctx, supported))
    }
    fn install(&self, files: &[String], ctx: &InstallContext) -> Result<Vec<Instruction>> {
        let mut names: Vec<String> = Vec::new();
        let mut out = Vec::new();
        for file in files_only(files) {
            let mut segs = segments(file);
            if !has_extension(segs.last().copied().unwrap_or_default()) {
                continue;
            }
            let root_dir = matches!(segs[0].to_lowercase().as_str(), "mods" | "dlc");
            let content_idx = segs.iter().position(|s| s.eq_ignore_ascii_case("content"));
            if root_dir {
                segs.remove(0);
            } else if let Some(i) = content_idx.filter(|i| *i > 1) {
                // Drop what comes before the mod's folder. (Upstream's splice
                // drops the folder and what follows instead, which puts every
                // file in one place.)
                segs.drain(..i - 1);
            }
            let destination = if has_prefix("dlc", file) {
                format!("dlc/{}", segs.join("/"))
            } else if has_prefix("mod", file) {
                format!("mods/{}", segs.join("/"))
            } else {
                file.to_string()
            };
            if let Some(first) = segs.first() {
                names.push(first.to_string());
            }
            out.push(copy(file, destination));
        }
        let mut unique: Vec<String> = Vec::new();
        for n in names {
            if !unique.contains(&n) {
                unique.push(n);
            }
        }
        out.push(mod_components(unique));
        out.push(Instruction::SetModType(MOD_TYPE_MENU_MOD_ROOT.into()));
        out.push(script_style(files, ctx));
        Ok(out)
    }
}

/// `witcher3tl` (30): archives with a `Mods` folder, installed from the
/// folder that holds it.
struct TopLevel;

impl Installer for TopLevel {
    fn id(&self) -> &str {
        "witcher3tl"
    }
    fn priority(&self) -> i32 {
        30
    }
    fn test(&self, files: &[String], ctx: &InstallContext) -> Result<Supported> {
        Ok(for_game(ctx, files.iter().any(|f| f.to_lowercase().split('/').any(|s| s == "mods"))))
    }
    /// Upstream means to strip what's above the shallowest `Mods` folder
    /// but its reduce never leaves the empty prefix it starts with, so it
    /// copies the archive as it is; the port strips the wrapper.
    fn install(&self, files: &[String], _ctx: &InstallContext) -> Result<Vec<Instruction>> {
        let prefix = files
            .iter()
            .filter_map(|f| f.to_lowercase().split('/').position(|s| s == "mods").map(|i| (i, f)))
            .min_by_key(|(i, _)| *i)
            .filter(|(i, _)| *i > 0)
            .map(|(i, f)| format!("{}/", segments(f)[..i].join("/")))
            .unwrap_or_default();
        Ok(files_only(files)
            .filter(|f| paths::starts_with_ci(f, &prefix))
            .map(|f| copy(f, f[prefix.len()..].to_string()))
            .collect())
    }
}

/// `witcher3content` (50): a bare `content` folder, put into a `mod<archive>` folder.
struct Content;

impl Installer for Content {
    fn id(&self) -> &str {
        "witcher3content"
    }
    fn priority(&self) -> i32 {
        50
    }
    fn test(&self, files: &[String], ctx: &InstallContext) -> Result<Supported> {
        Ok(for_game(ctx, files.iter().any(|f| f.to_lowercase().starts_with("content/"))))
    }
    fn install(&self, files: &[String], ctx: &InstallContext) -> Result<Vec<Instruction>> {
        let mod_name = make_mod_folder_name(&install_name(ctx), MAX_MOD_NAME_LENGTH);
        let mut out: Vec<Instruction> = files_only(files)
            .filter(|f| f.to_lowercase().starts_with("content/"))
            .map(|f| copy(f, format!("{mod_name}/content/{}", &f["content/".len()..])))
            .collect();
        out.push(script_style(files, ctx));
        Ok(out)
    }
}

/// `witcher3dlcmod` (60): archives that are all `dlc...`, deployed to `DLC`.
struct DlcMod;

impl Installer for DlcMod {
    fn id(&self) -> &str {
        "witcher3dlcmod"
    }
    fn priority(&self) -> i32 {
        60
    }
    fn test(&self, files: &[String], ctx: &InstallContext) -> Result<Supported> {
        Ok(for_game(ctx, !files.is_empty() && files.iter().all(|f| f.to_lowercase().starts_with("dlc"))))
    }
    fn install(&self, files: &[String], _ctx: &InstallContext) -> Result<Vec<Instruction>> {
        let mut out = vec![Instruction::SetModType(MOD_TYPE_DLC.into())];
        let mut names = Vec::new();
        for file in files_only(files).filter(|f| has_extension(f)) {
            let segs = segments(file);
            let proper = segs.len() > 2 && segs[0].eq_ignore_ascii_case("dlc") && segs[2].eq_ignore_ascii_case("content");
            names.push(if proper { segs[1] } else { segs[0] }.to_string());
            let destination = if proper { segs[1..].join("/") } else { segs.join("/") };
            out.push(copy(file, destination));
        }
        out.push(mod_components(names));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;

    fn ctx<'a>(dir: &'a Path, game_id: &'a str) -> InstallContext<'a> {
        InstallContext {
            game_id,
            game_dir: dir,
            extracted: dir,
            archive_name: "My Mod-123-1-0.zip",
            mod_name: "My Mod",
            choices: None,
            unattended: true,
            prompt: None,
        }
    }

    fn strings(files: &[&str]) -> Vec<String> {
        files.iter().map(|s| s.to_string()).collect()
    }

    /// The installer that takes `files` (lowest priority first) and its instructions.
    fn install(files: &[&str], dir: &Path) -> Option<(String, Vec<Instruction>)> {
        let files = strings(files);
        let c = ctx(dir, GAME_ID);
        let mut list = all();
        list.sort_by_key(|i| i.priority());
        let installer = list.into_iter().find(|i| i.test(&files, &c).unwrap().supported)?;
        let out = installer.install(&files, &c).ok()?;
        Some((installer.id().to_string(), out))
    }

    fn dests(out: &[Instruction]) -> Vec<&str> {
        out.iter()
            .filter_map(|i| match i {
                Instruction::Copy { destination, .. } => Some(destination.as_str()),
                _ => None,
            })
            .collect()
    }

    fn attr<'a>(out: &'a [Instruction], key: &str) -> Option<&'a Value> {
        out.iter().find_map(|i| match i {
            Instruction::Attribute { key: k, value } if k == key => Some(value),
            _ => None,
        })
    }

    #[test]
    fn folder_names_are_prefixed_and_capped() {
        assert_eq!(make_mod_folder_name("My Mod 1", 63), "modMyMod1");
        let long = "x".repeat(80);
        let name = make_mod_folder_name(&long, 63);
        assert_eq!(name.len(), 63);
        assert!(name.starts_with("modxxx"));
        assert_ne!(name, make_mod_folder_name(&"y".repeat(80), 63));
        assert_eq!(base36(35), "z");
        assert_eq!(base36(36), "10");
    }

    #[test]
    fn content_goes_into_a_mod_folder_with_its_script_style() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("content/scripts")).unwrap();
        std::fs::write(tmp.path().join("content/scripts/a.ws"), "@wrapMethod(CR4Player) function f() {}").unwrap();
        let (id, out) = install(&["content/", "content/scripts/a.ws", "readme.txt"], tmp.path()).unwrap();
        assert_eq!(id, "witcher3content");
        assert_eq!(dests(&out), ["modMyMod-123-1-0/content/scripts/a.ws"]);
        assert_eq!(attr(&out, SCRIPT_STYLE_ATTRIBUTE), Some(&json!("annotation")));

        // A whole-file script (UTF-16 here) needs the merger.
        let utf16: Vec<u8> = [0xff, 0xfe].into_iter().chain("class X {}".encode_utf16().flat_map(u16::to_le_bytes)).collect();
        std::fs::write(tmp.path().join("content/scripts/a.ws"), utf16).unwrap();
        let (_, out) = install(&["content/scripts/a.ws"], tmp.path()).unwrap();
        assert_eq!(attr(&out, SCRIPT_STYLE_ATTRIBUTE), Some(&json!("override")));
    }

    #[test]
    fn top_level_mods_lose_their_wrapper() {
        let dir = PathBuf::from("C:/nowhere");
        let (id, out) = install(&["Wrap/Mods/modA/content/x.bundle", "Wrap/bin/config/a.ini", "Wrap/"], &dir).unwrap();
        assert_eq!(id, "witcher3tl");
        assert_eq!(dests(&out), ["Mods/modA/content/x.bundle", "bin/config/a.ini"]);
        let (_, out) = install(&["Mods/modA/content/x.bundle"], &dir).unwrap();
        assert_eq!(dests(&out), ["Mods/modA/content/x.bundle"]);
    }

    #[test]
    fn dlc_mods_deploy_to_dlc() {
        let dir = PathBuf::from("C:/nowhere");
        let (id, out) = install(&["dlc/dlcA/content/x.bundle", "dlc/dlcA/content/"], &dir).unwrap();
        assert_eq!(id, "witcher3dlcmod");
        assert_eq!(dests(&out), ["dlcA/content/x.bundle"]);
        assert!(matches!(&out[0], Instruction::SetModType(t) if t == MOD_TYPE_DLC));
        assert_eq!(attr(&out, "modComponents"), Some(&json!(["dlcA"])));
    }

    #[test]
    fn mixed_archives_split_into_mods_and_dlc() {
        let dir = PathBuf::from("C:/nowhere");
        let (id, out) = install(&["Pack/modA/content/a.ws", "Pack/dlcA/content/b.bundle"], &dir).unwrap();
        assert_eq!(id, "witcher3mixed");
        assert_eq!(dests(&out), ["mods/modA/content/a.ws", "dlc/dlcA/content/b.bundle"]);
        assert_eq!(attr(&out, "modComponents"), Some(&json!(["modA", "dlcA"])));
        assert!(out.iter().any(|i| matches!(i, Instruction::SetModType(t) if t == MOD_TYPE_MENU_MOD_ROOT)));
    }

    #[test]
    fn menu_mods_put_config_files_in_the_config_matrix() {
        let dir = PathBuf::from("C:/nowhere");
        let files = [
            "MyMenu/bin/config/r4game/user_config_matrix/pc/menu.xml",
            "MyMenu/backup/bin/config/r4game/user_config_matrix/pc/menu.xml",
            "MyMenu/content/scripts/a.ws",
            "MyMenu/user.settings.part.txt",
        ];
        let (id, out) = install(&files, &dir).unwrap();
        assert_eq!(id, MOD_TYPE_MENU_MOD_ROOT);
        assert_eq!(
            dests(&out),
            [
                "bin/config/r4game/user_config_matrix/pc/menu.xml",
                "Mods/MyMenu/content/scripts/a.ws",
                "Mods/MyMenu/user.settings.part.txt",
            ]
        );
    }

    #[test]
    fn the_script_merger_is_refused_and_other_games_are_ignored() {
        let dir = PathBuf::from("C:/nowhere");
        let c = ctx(&dir, GAME_ID);
        let files = strings(&["WitcherScriptMerger.exe"]);
        assert!(ScriptMergerDummy.test(&files, &c).unwrap().supported);
        assert!(ScriptMergerDummy.install(&files, &c).is_err());
        let other = ctx(&dir, "skyrimse");
        assert!(!Content.test(&strings(&["content/a.ws"]), &other).unwrap().supported);
    }
}
