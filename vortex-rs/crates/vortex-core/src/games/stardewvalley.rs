//! Stardew Valley (port of upstream `extensions/games/game-stardewvalley`):
//! SMAPI as the primary tool, SMAPI's own installer, root-folder mods with a
//! `Content` folder, and SMAPI mods found by their `manifest.json`.
//!
//! The game itself is a row in `generic::table`; this module has its
//! installers, mod types, tool and setup step.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Result, bail};
use serde_json::json;

use super::generic::{Notice, UserDirs, copy, installer, node_extname, parse_relaxed_json, read_text};
use super::{ModType, ToolDef};
use crate::engine::Level;
use crate::install::{InstallContext, Installer, Instruction, paths};

pub const GAME_ID: &str = "stardewvalley";
pub const SMAPI_EXE: &str = "StardewModdingAPI.exe";
/// SMAPI's program for the game's Linux build (upstream `linuxSMAPIPlatform`).
pub const SMAPI_LINUX_EXE: &str = "StardewModdingAPI";
/// The script Steam starts the Linux build with, and the one SMAPI brings to
/// take its place (its own installer does so too): Steam's Play starts SMAPI.
const LINUX_LAUNCHER: &str = "StardewValley";
const SMAPI_LAUNCHER: &str = "unix-launcher.sh";
/// SMAPI's page on Nexus Mods (upstream `SMAPI_URL`).
pub const SMAPI_URL: &str = "https://www.nexusmods.com/stardewvalley/mods/2400";
const MOD_MANIFEST: &str = "manifest.json";
/// SMAPI's bundled mods upstream starts from (`_SMAPI_BUNDLED_MODS`).
pub(crate) const BUNDLED_MODS: &[&str] = &["ErrorHandler", "ConsoleCommands", "SaveBackup"];
/// Where SMAPI's `install.dat` is unpacked, inside the extraction folder.
const SMAPI_DATA_DIR: &str = "__vortex_smapi_install";

/// SMAPI, the mod loader: Play starts it instead of the game.
pub const TOOLS: &[ToolDef] = &[ToolDef {
    relative: true,
    exclusive: true,
    default_primary: true,
    shell: true,
    linux: Some((SMAPI_LINUX_EXE, &["--no-terminal"])),
    ..ToolDef::new("smapi", "SMAPI", &[SMAPI_EXE])
}];

pub fn installers() -> Vec<Arc<dyn Installer>> {
    vec![
        installer("smapi-installer", 30, test_smapi, install_smapi),
        installer("sdvrootfolder", 50, test_root_folder, install_root_folder),
        installer("stardew-valley-installer", 50, test_manifest, install_manifest),
    ]
}

fn game_root(game_dir: &Path) -> PathBuf {
    game_dir.to_path_buf()
}

pub fn mod_types() -> Vec<ModType> {
    vec![
        ModType { id: "SMAPI", priority: 30, target: game_root, test: Some(is_smapi_mod_type) },
        // Stardew Valley's configuration mod; only set explicitly.
        ModType { id: "sdv-configuration-mod", priority: 30, target: |game_dir| game_dir.join("Mods"), test: None },
        ModType { id: "sdvrootfolder", priority: 25, target: game_root, test: Some(is_root_folder_mod_type) },
    ]
}

/// Upstream `setup`: the Mods folder (created by the table) and a warning
/// when SMAPI is missing.
pub fn setup(game_dir: &Path, _dirs: &UserDirs) -> Result<Vec<Notice>> {
    if [SMAPI_EXE, SMAPI_LINUX_EXE].iter().any(|exe| game_dir.join(exe).is_file()) {
        return Ok(Vec::new());
    }
    Ok(vec![(
        Level::Warning,
        format!("SMAPI is not installed. SMAPI is required to mod Stardew Valley. Get it from {SMAPI_URL}"),
    )])
}

/// The game's version: its program's, and the .NET library's for the Linux build.
pub fn version(game_dir: &Path) -> Option<String> {
    ["Stardew Valley.exe", "Stardew Valley.dll"].iter().find_map(|f| super::exe_product_version(&game_dir.join(f)))
}

// ---------------------------------------------------------------------------
// Archive classification (upstream `archiveClassifier.ts`).

/// Some folder entry ends in `/Content/` once prefixed with a fake folder.
fn has_content_folder(files: &[String]) -> bool {
    files.iter().filter(|f| paths::is_dir(f)).any(|f| format!("fakeDir/{f}").ends_with("/Content/"))
}

/// A `manifest.json` outside a `locale` folder.
fn is_valid_manifest(file: &str) -> bool {
    let lower = file.to_lowercase();
    let segments: Vec<&str> = lower.split('/').collect();
    segments.last() == Some(&MOD_MANIFEST) && !segments.contains(&"locale")
}

fn has_manifest(files: &[String]) -> bool {
    files.iter().any(|f| is_valid_manifest(f))
}

// ---------------------------------------------------------------------------
// SMAPI's own archive.

fn test_smapi(files: &[String], ctx: &InstallContext) -> bool {
    ctx.game_id == GAME_ID && files.iter().any(|f| paths::file_name(f).eq_ignore_ascii_case("smapi.installer.dll"))
}

/// SMAPI's archive has an installer for each OS; its files for Windows are
/// a zip named `install.dat` in `internal/windows`, those for Linux one in
/// `internal/linux`. Unpack the one for this copy of the game and install
/// what it holds into the game folder, as upstream does instead of running
/// SMAPI's installer.
fn install_smapi(files: &[String], ctx: &InstallContext) -> Result<Vec<Instruction>> {
    let linux = !ctx.game_dir.join("Stardew Valley.exe").is_file() && ctx.game_dir.join(LINUX_LAUNCHER).is_file();
    let (platform, smapi_exe) = if linux { ("linux", SMAPI_LINUX_EXE) } else { ("windows", SMAPI_EXE) };
    let data_file = files.iter().find(|f| {
        let name = paths::file_name(f).to_ascii_lowercase();
        f.split('/').any(|s| s.eq_ignore_ascii_case(platform)) && (name == format!("{platform}-install.dat") || name == "install.dat")
    });
    let Some(data_file) = data_file else {
        bail!(
            "Failed to find the SMAPI data files - download appears to be corrupted; please re-download SMAPI and try again"
        );
    };
    let deps = match std::fs::read_to_string(ctx.game_dir.join("Stardew Valley.deps.json")) {
        Ok(text) => text,
        Err(e) => {
            tracing::error!(error = %e, "failed to parse SDV dependencies");
            String::new()
        }
    };
    let out = ctx.extracted.join(SMAPI_DATA_DIR);
    crate::archive::extract(&ctx.extracted.join(data_file), &out)?;

    let mut new_files = Vec::new();
    let mut bundled: Vec<String> = BUNDLED_MODS.iter().map(|m| m.to_lowercase()).collect();
    for rel in crate::install::pipeline::list_files(ctx.extracted) {
        if !rel.starts_with(&format!("{SMAPI_DATA_DIR}/")) {
            continue;
        }
        let segments: Vec<String> = rel.split('/').filter(|s| !s.is_empty()).map(|s| s.to_lowercase()).collect();
        if let Some(i) = segments.iter().position(|s| s == "mods")
            && let Some(name) = segments.get(i + 1)
            && !bundled.contains(name)
        {
            bundled.push(name.clone());
        }
        if !paths::is_dir(&rel) {
            new_files.push(rel);
        }
    }
    let Some(exe) = new_files.iter().find(|f| paths::file_name(f).eq_ignore_ascii_case(smapi_exe)) else {
        bail!("Failed to extract {smapi_exe} - download appears to be corrupted; please re-download SMAPI and try again");
    };
    let idx = exe.len() - paths::file_name(exe).len();
    let mut instructions: Vec<Instruction> = new_files
        .iter()
        .filter_map(|f| f.get(idx..).filter(|d| !d.is_empty()).map(|d| copy(f, if d == SMAPI_LAUNCHER { LINUX_LAUNCHER } else { d })))
        .collect();
    instructions.push(Instruction::Attribute { key: "smapiBundledMods".into(), value: json!(bundled) });
    instructions.push(Instruction::GenerateFile { destination: "StardewModdingAPI.deps.json".into(), data: deps.into_bytes() });
    Ok(instructions)
}

/// A mod is SMAPI when it installs `StardewModdingAPI.exe`, or its Linux program.
fn is_smapi_mod_type(instructions: &[Instruction]) -> bool {
    instructions.iter().any(
        |i| matches!(i, Instruction::Copy { source, .. } if [SMAPI_EXE, SMAPI_LINUX_EXE].iter().any(|exe| paths::file_name(source).eq_ignore_ascii_case(exe))),
    )
}

// ---------------------------------------------------------------------------
// Mods that replace the game's own `Content` files.

fn test_root_folder(files: &[String], ctx: &InstallContext) -> bool {
    ctx.game_id == GAME_ID && has_content_folder(files)
}

/// Everything from the folder that holds `Content` goes into the game folder
/// (text files left out).
fn install_root_folder(files: &[String], _ctx: &InstallContext) -> Result<Vec<Instruction>> {
    let Some(content) = files.iter().find(|f| format!("fakeDir/{f}").ends_with("/Content/")) else {
        return Ok(Vec::new());
    };
    let idx = content.find("/Content/").map_or(0, |i| i + 1);
    let root_dir = paths::file_name(content[..idx].trim_end_matches('/'));
    Ok(files
        .iter()
        .filter(|f| !paths::is_dir(f) && f.contains(root_dir) && node_extname(f) != ".txt")
        .filter_map(|f| f.get(idx..).filter(|d| !d.is_empty()).map(|d| copy(f, d)))
        .collect())
}

/// A root-folder mod: it has `Content` files, and with a manifest also `Mods` ones.
fn is_root_folder_mod_type(instructions: &[Instruction]) -> bool {
    let destinations: Vec<&str> = instructions
        .iter()
        .filter_map(|i| match i {
            Instruction::Copy { destination, .. } => Some(destination.as_str()),
            _ => None,
        })
        .collect();
    let has_manifest = destinations.iter().any(|d| d.ends_with(MOD_MANIFEST));
    let has_mods = destinations.iter().any(|d| d.starts_with("Mods/"));
    let has_content = destinations.iter().any(|d| d.starts_with("Content/"));
    if has_manifest { has_content && has_mods } else { has_content }
}

// ---------------------------------------------------------------------------
// SMAPI mods and content packs, found by their manifest.

fn test_manifest(files: &[String], ctx: &InstallContext) -> bool {
    ctx.game_id == GAME_ID && has_manifest(files) && !has_content_folder(files)
}

/// Each manifest is a mod: its folder's files go into a folder named after
/// it (or, for a manifest at the top of the archive, after the mod's
/// `Name`), below `Mods`.
fn install_manifest(files: &[String], ctx: &InstallContext) -> Result<Vec<Instruction>> {
    struct Found {
        manifest: serde_json::Value,
        root: String,
        manifest_index: usize,
        files: Vec<String>,
    }
    let mut mods = Vec::new();
    let mut parse_error = None;
    for manifest_file in files.iter().filter(|f| is_valid_manifest(f)) {
        let root = paths::parent(manifest_file).trim_end_matches('/').to_string();
        let root_lower = root.to_lowercase();
        let root_segments: Vec<&str> = root_lower.split('/').collect();
        let manifest_index = manifest_file.to_lowercase().find(MOD_MANIFEST).unwrap_or(0);
        let in_root = |file: &str| {
            if root.is_empty() {
                return true;
            }
            let lower = file.to_lowercase();
            let segments: Vec<&str> = lower.split('/').collect();
            segments.get(root_segments.len() - 1) == root_segments.last()
        };
        let path = ctx.extracted.join(manifest_file);
        match read_text(&path).as_deref().and_then(parse_relaxed_json) {
            Some(manifest) if manifest.is_object() => {
                let mod_files =
                    files.iter().filter(|f| !paths::is_dir(f) && !node_extname(f).is_empty() && in_root(f)).cloned().collect();
                mods.push(Found { manifest, root, manifest_index, files: mod_files });
            }
            _ => {
                tracing::warn!(manifest = manifest_file, "Failed to parse manifest");
                parse_error = Some(manifest_file.clone());
            }
        }
    }
    if mods.is_empty() {
        let detail = parse_error.map(|f| format!(" ({f})")).unwrap_or_default();
        bail!(
            "The mod manifest is invalid and can't be read{detail}. You can try to install the mod anyway via right-click -> \"Unpack (as-is)\""
        );
    }

    let mut instructions = Vec::new();
    for m in &mods {
        // Upstream names a top-level manifest's mod `.` and so installs
        // nothing; the manifest's `Name` is what it means to use.
        let name = if m.root.is_empty() {
            m.manifest.get("Name").and_then(|n| n.as_str()).map(super::generic::sanitize)
        } else {
            Some(m.root.clone())
        };
        let Some(name) = name else { continue };
        for f in &m.files {
            if let Some(rest) = f.get(m.manifest_index..) {
                instructions.push(copy(f, &paths::join(&name, rest)));
            }
        }
    }
    instructions.extend(manifest_attributes(&mods.iter().map(|m| &m.manifest).collect::<Vec<_>>()));
    Ok(instructions)
}

/// Upstream's attribute extractor: the mod's SMAPI ids, the SMAPI version it
/// needs, and its name and version from the first manifest.
fn manifest_attributes(manifests: &[&serde_json::Value]) -> Vec<Instruction> {
    let attr = |key: &str, value: serde_json::Value| Instruction::Attribute { key: key.to_string(), value };
    let ids: Vec<String> = manifests
        .iter()
        .filter_map(|m| m.get("UniqueID").and_then(|v| v.as_str()))
        .map(|s| s.to_lowercase())
        .collect();
    let mut out = vec![attr("additionalLogicalFileNames", json!(ids))];
    let min_smapi = manifests
        .iter()
        .filter_map(|m| m.get("MinimumApiVersion").and_then(|v| v.as_str()))
        .filter_map(|v| parse_semver(v).map(|p| (p, v)))
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, v)| v.to_string());
    if let Some(v) = min_smapi {
        out.push(attr("minSMAPIVersion", json!(v)));
    }
    if let Some(first) = manifests.first() {
        if let Some(name) = first.get("Name").and_then(|v| v.as_str()) {
            out.push(attr("customFileName", json!(name)));
        }
        if let Some(version) = first.get("Version").and_then(|v| v.as_str()) {
            out.push(attr("manifestVersion", json!(version)));
        }
    }
    out
}

/// A strict `major.minor.patch[-pre]` version (what `semver.valid`
/// accepts), ordered as semver orders them.
fn parse_semver(v: &str) -> Option<(u64, u64, u64, bool, String)> {
    let v = v.trim().trim_start_matches(['v', '=']);
    let v = v.split('+').next().unwrap_or(v);
    let (core, pre) = match v.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (v, None),
    };
    let parts: Vec<u64> = core.split('.').map(|p| p.parse().ok()).collect::<Option<_>>()?;
    let [major, minor, patch] = parts[..] else { return None };
    // A release sorts after its pre-releases.
    Some((major, minor, patch, pre.is_none(), pre.unwrap_or_default().to_string()))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Write;

    use super::*;
    use crate::games::GameSupport;
    use crate::games::generic::GenericGame;

    fn list(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    fn ctx<'a>(game_dir: &'a Path, extracted: &'a Path) -> InstallContext<'a> {
        InstallContext {
            game_id: GAME_ID,
            game_dir,
            extracted,
            archive_name: "a.zip",
            mod_name: "Some Mod",
            choices: None,
            unattended: true,
            prompt: None,
        }
    }

    fn copies(instructions: &[Instruction]) -> Vec<(String, String)> {
        instructions
            .iter()
            .filter_map(|i| match i {
                Instruction::Copy { source, destination } => Some((source.clone(), destination.clone())),
                _ => None,
            })
            .collect()
    }

    fn game() -> GenericGame {
        GenericGame(crate::games::generic::table::find(GAME_ID).unwrap())
    }

    /// Write `files` (path, content) under `root`.
    fn write_tree(root: &Path, files: &[(&str, &str)]) {
        for (rel, content) in files {
            let p = root.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, content).unwrap();
        }
    }

    /// A SMAPI 4.x download: the installer for each OS with its `install.dat`.
    fn smapi_archive(root: &Path) {
        let windows = root.join("SMAPI 4.5.1 installer/internal/windows");
        fs::create_dir_all(&windows).unwrap();
        fs::write(windows.join("SMAPI.Installer.dll"), "dll").unwrap();
        let f = fs::File::create(windows.join("install.dat")).unwrap();
        let mut w = zip::ZipWriter::new(f);
        let opts: zip::write::SimpleFileOptions = Default::default();
        for (name, data) in [
            ("Mods/ConsoleCommands/ConsoleCommands.dll", "c"),
            ("Mods/SaveBackup/manifest.json", "{}"),
            ("Mods/FancyBundled/manifest.json", "{}"),
            ("smapi-internal/config.json", "{}"),
            ("StardewModdingAPI.dll", "d"),
            ("StardewModdingAPI.exe", "e"),
        ] {
            w.start_file(name, opts).unwrap();
            w.write_all(data.as_bytes()).unwrap();
        }
        w.finish().unwrap();
        let linux = root.join("SMAPI 4.5.1 installer/internal/linux");
        fs::create_dir_all(&linux).unwrap();
        let mut w = zip::ZipWriter::new(fs::File::create(linux.join("install.dat")).unwrap());
        for (name, data) in [("StardewModdingAPI", "\x7fELF"), ("StardewModdingAPI.dll", "d"), ("unix-launcher.sh", "#!/usr/bin/env bash\n")] {
            w.start_file(name, opts).unwrap();
            w.write_all(data.as_bytes()).unwrap();
        }
        w.finish().unwrap();
        fs::write(linux.join("SMAPI.Installer.dll"), "dll").unwrap();
        fs::write(root.join("SMAPI 4.5.1 installer/README.txt"), "readme").unwrap();
    }

    #[test]
    fn smapi_installs_its_windows_files_into_the_game_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let game_dir = tmp.path().join("game");
        fs::create_dir_all(&game_dir).unwrap();
        fs::write(game_dir.join("Stardew Valley.deps.json"), r#"{"deps":1}"#).unwrap();
        let extracted = tmp.path().join("x");
        smapi_archive(&extracted);
        let files = crate::install::pipeline::list_files(&extracted);
        let c = ctx(&game_dir, &extracted);
        assert!(test_smapi(&files, &c));
        assert!(!test_manifest(&files, &c) || test_smapi(&files, &c));
        let out = install_smapi(&files, &c).unwrap();
        let mut dests: Vec<String> = copies(&out).into_iter().map(|(_, d)| d).collect();
        dests.sort();
        assert_eq!(
            dests,
            [
                "Mods/ConsoleCommands/ConsoleCommands.dll",
                "Mods/FancyBundled/manifest.json",
                "Mods/SaveBackup/manifest.json",
                "StardewModdingAPI.dll",
                "StardewModdingAPI.exe",
                "smapi-internal/config.json",
            ]
        );
        assert!(out.iter().any(|i| matches!(i, Instruction::GenerateFile { destination, data }
            if destination == "StardewModdingAPI.deps.json" && data == br#"{"deps":1}"#)));
        let bundled = out.iter().find_map(|i| match i {
            Instruction::Attribute { key, value } if key == "smapiBundledMods" => Some(value.clone()),
            _ => None,
        });
        assert_eq!(bundled.unwrap(), json!(["errorhandler", "consolecommands", "savebackup", "fancybundled"]));
        assert!(is_smapi_mod_type(&out));
    }

    /// The game's Linux build gets SMAPI's Linux files, and SMAPI's launcher
    /// takes the place of the script Steam starts.
    #[test]
    fn smapi_installs_its_linux_files_for_the_linux_build() {
        let tmp = tempfile::tempdir().unwrap();
        let game_dir = tmp.path().join("game");
        fs::create_dir_all(&game_dir).unwrap();
        fs::write(game_dir.join("StardewValley"), "#!/bin/sh\n").unwrap();
        let extracted = tmp.path().join("x");
        smapi_archive(&extracted);
        let files = crate::install::pipeline::list_files(&extracted);
        let out = install_smapi(&files, &ctx(&game_dir, &extracted)).unwrap();
        let mut dests: Vec<String> = copies(&out).into_iter().map(|(_, d)| d).collect();
        dests.sort();
        assert_eq!(dests, ["StardewModdingAPI", "StardewModdingAPI.dll", "StardewValley"]);
        assert!(is_smapi_mod_type(&out));

        // The same folder as a game: found on Linux, started by its script.
        let game = game();
        assert_eq!(game.is_installed_in(&game_dir), cfg!(target_os = "linux"));
        assert_eq!(game.executable_in(&game_dir), game_dir.join("StardewValley"));
        fs::write(game_dir.join("Stardew Valley.exe"), "MZ").unwrap();
        assert!(game.is_installed_in(&game_dir) && game.linux_build(&game_dir).is_none(), "the Windows build");
    }

    #[test]
    fn smapi_without_windows_data_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let files = list(&["SMAPI/internal/linux/install.dat", "SMAPI/internal/linux/SMAPI.Installer.dll"]);
        let err = install_smapi(&files, &ctx(tmp.path(), tmp.path())).unwrap_err().to_string();
        assert!(err.contains("Failed to find the SMAPI data files"), "{err}");
    }

    #[test]
    fn smapi_installs_and_deploys_through_the_pipeline() {
        let tmp = tempfile::tempdir().unwrap();
        let game_dir = tmp.path().join("game");
        fs::create_dir_all(&game_dir).unwrap();
        fs::write(game_dir.join("Stardew Valley.exe"), "exe").unwrap();
        let src = tmp.path().join("src");
        smapi_archive(&src);
        let staging = tmp.path().join("staging");
        let game = game();
        let outcome = crate::install::pipeline::install(&crate::install::pipeline::InstallRequest {
            archive: &src,
            game: &game,
            game_dir: &game_dir,
            staging_root: &staging,
            folder: "smapi",
            mod_name: "SMAPI",
            choices: None,
            file_list: None,
            unattended: true,
            prompt: None,
            nexus_mod_id: None,
        })
        .unwrap();
        assert_eq!(outcome.installer, "smapi-installer");
        assert_eq!(outcome.mod_type, "SMAPI");
        assert!(staging.join("smapi/StardewModdingAPI.exe").is_file());
        assert!(!staging.join("smapi/README.txt").exists());
        let target = crate::games::mod_type_target(&game, &outcome.mod_type, &game_dir);
        assert_eq!(target, game_dir);
    }

    #[test]
    fn root_folder_mods_go_into_the_game_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let files = list(&[
            "Pretty Portraits/",
            "Pretty Portraits/Content/",
            "Pretty Portraits/Content/Portraits/",
            "Pretty Portraits/Content/Portraits/Abigail.xnb",
            "Pretty Portraits/readme.txt",
            "Other/thing.xnb",
        ]);
        let c = ctx(tmp.path(), tmp.path());
        assert!(test_root_folder(&files, &c));
        assert!(!test_manifest(&files, &c));
        let out = install_root_folder(&files, &c).unwrap();
        assert_eq!(copies(&out), [("Pretty Portraits/Content/Portraits/Abigail.xnb".into(), "Content/Portraits/Abigail.xnb".into())]);
        assert!(is_root_folder_mod_type(&out));

        // `Content` at the top of the archive.
        let files = list(&["Content/", "Content/Maps/", "Content/Maps/Farm.xnb", "notes.txt"]);
        let out = install_root_folder(&files, &c).unwrap();
        assert_eq!(copies(&out), [("Content/Maps/Farm.xnb".into(), "Content/Maps/Farm.xnb".into())]);
    }

    #[test]
    fn manifest_mods_get_their_own_folder() {
        let tmp = tempfile::tempdir().unwrap();
        write_tree(
            tmp.path(),
            &[
                (
                    "Pack/[CP] Cute Pets/manifest.json",
                    "\u{feff}{\n // a comment\n \"Name\": \"Cute Pets\", \"UniqueID\": \"Me.CutePets\", \"Version\": \"1.2.0\",\n \"MinimumApiVersion\": \"3.8.0\",\n \"ContentPackFor\": { \"UniqueID\": \"Pathoschild.ContentPatcher\" },\n}",
                ),
                ("Pack/[CP] Cute Pets/content.json", "{}"),
                ("Pack/[CP] Cute Pets/assets/cat.png", "png"),
                ("Pack/[CP] Cute Pets/i18n/locale/manifest.json", "{}"),
                ("Pack/Pets Core/manifest.json", r#"{"Name":"Pets Core","UniqueID":"Me.PetsCore","Version":"2.0.0","MinimumApiVersion":"4.0.0"}"#),
                ("Pack/Pets Core/PetsCore.dll", "dll"),
                ("Pack/Pets Core/.gitignore", "x"),
            ],
        );
        let files = crate::install::pipeline::list_files(tmp.path());
        let c = ctx(tmp.path(), tmp.path());
        assert!(test_manifest(&files, &c));
        assert!(!test_root_folder(&files, &c));
        let out = install_manifest(&files, &c).unwrap();
        let mut dests: Vec<String> = copies(&out).into_iter().map(|(_, d)| d).collect();
        dests.sort();
        assert_eq!(
            dests,
            [
                "Pack/Pets Core/PetsCore.dll",
                "Pack/Pets Core/manifest.json",
                "Pack/[CP] Cute Pets/assets/cat.png",
                "Pack/[CP] Cute Pets/content.json",
                "Pack/[CP] Cute Pets/i18n/locale/manifest.json",
                "Pack/[CP] Cute Pets/manifest.json",
            ]
        );
        let attrs: std::collections::HashMap<String, serde_json::Value> = out
            .iter()
            .filter_map(|i| match i {
                Instruction::Attribute { key, value } => Some((key.clone(), value.clone())),
                _ => None,
            })
            .collect();
        // In archive order (sorted), so the first manifest is Pets Core's.
        assert_eq!(attrs["additionalLogicalFileNames"], json!(["me.petscore", "me.cutepets"]));
        assert_eq!(attrs["minSMAPIVersion"], json!("4.0.0"));
        assert_eq!(attrs["customFileName"], json!("Pets Core"));
        assert_eq!(attrs["manifestVersion"], json!("2.0.0"));
    }

    #[test]
    fn a_manifest_at_the_top_uses_the_mods_name() {
        let tmp = tempfile::tempdir().unwrap();
        write_tree(tmp.path(), &[("manifest.json", r#"{"Name":"Lone Mod"}"#), ("LoneMod.dll", "dll")]);
        let files = crate::install::pipeline::list_files(tmp.path());
        let out = install_manifest(&files, &ctx(tmp.path(), tmp.path())).unwrap();
        let mut dests: Vec<String> = copies(&out).into_iter().map(|(_, d)| d).collect();
        dests.sort();
        assert_eq!(dests, ["Lone Mod/LoneMod.dll", "Lone Mod/manifest.json"]);
    }

    #[test]
    fn unreadable_manifests_fail_the_install() {
        let tmp = tempfile::tempdir().unwrap();
        write_tree(tmp.path(), &[("Broken/manifest.json", "{ this is not json"), ("Broken/a.dll", "x")]);
        let files = crate::install::pipeline::list_files(tmp.path());
        let err = install_manifest(&files, &ctx(tmp.path(), tmp.path())).unwrap_err().to_string();
        assert!(err.contains("The mod manifest is invalid"), "{err}");
    }

    #[test]
    fn manifest_mods_deploy_into_mods() {
        let tmp = tempfile::tempdir().unwrap();
        let game_dir = tmp.path().join("game");
        fs::create_dir_all(&game_dir).unwrap();
        let src = tmp.path().join("src");
        write_tree(&src, &[("Cool/manifest.json", r#"{"Name":"Cool"}"#), ("Cool/Cool.dll", "dll")]);
        let staging = tmp.path().join("staging");
        let game = game();
        let outcome = crate::install::pipeline::install(&crate::install::pipeline::InstallRequest {
            archive: &src,
            game: &game,
            game_dir: &game_dir,
            staging_root: &staging,
            folder: "cool",
            mod_name: "Cool",
            choices: None,
            file_list: None,
            unattended: true,
            prompt: None,
            nexus_mod_id: None,
        })
        .unwrap();
        assert_eq!(outcome.installer, "stardew-valley-installer");
        assert_eq!(outcome.mod_type, "");
        let mut mods = std::collections::BTreeMap::new();
        let mut entry = crate::state::ModEntry::new_for_test("cool");
        entry.enabled = true;
        mods.insert("cool".to_string(), entry);
        let manifest = tmp.path().join("deployment.json");
        crate::deploy::deploy(&game, &game_dir, &staging, &mods, &manifest).unwrap();
        assert!(game_dir.join("Mods/Cool/Cool.dll").is_file());
        assert!(game_dir.join("Mods/Cool/manifest.json").is_file());
    }

    #[test]
    fn setup_warns_without_smapi() {
        let tmp = tempfile::tempdir().unwrap();
        let notes = game().setup(tmp.path()).unwrap();
        assert!(tmp.path().join("Mods").is_dir());
        assert_eq!(notes.len(), 1);
        assert!(notes[0].1.contains("SMAPI is required to mod Stardew Valley"));
        fs::write(tmp.path().join(SMAPI_EXE), "e").unwrap();
        assert!(game().setup(tmp.path()).unwrap().is_empty());
    }

    #[test]
    fn versions_compare_like_semver() {
        assert!(parse_semver("4.0.0") > parse_semver("3.18.2"));
        assert!(parse_semver("4.0.0") > parse_semver("4.0.0-beta"));
        assert_eq!(parse_semver("4.0"), None);
        assert_eq!(parse_semver("x.y.z"), None);
    }

    #[test]
    fn smapi_is_the_primary_tool() {
        let tools = game().tools();
        assert_eq!(tools[0].id, "smapi");
        assert!(tools[0].default_primary && tools[0].relative && tools[0].exclusive);
    }
}
