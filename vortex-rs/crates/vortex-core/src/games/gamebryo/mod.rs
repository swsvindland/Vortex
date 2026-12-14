//! What Bethesda's Gamebryo / Creation Engine games (Skyrim, Fallout,
//! Oblivion, Starfield…) share. Upstream spreads this over several places:
//!
//! - the "basic" install of `installer_fomod_native` (priority 100), which
//!   uses each game's stop patterns (`installer_fomod_shared/utils/gameSupport.ts`)
//!   to find where the Data folder's content starts in an archive:
//!   [`BasicInstaller`];
//! - `script-extender-installer` (SKSE, F4SE…): [`ScriptExtenderInstaller`];
//! - `modtype-dinput` and `modtype-enb` (files for the game's own folder):
//!   [`DinputInstaller`] and [`mod_types`];
//! - `gamebryo_plugin_management` (plugins.txt and load order): [`plugins`].

pub mod loot;
pub mod plugins;

/// `VORTEX_RS_GAME_LOCAL`: a folder used in place of the game's folder under
/// `%LOCALAPPDATA%` (where plugins.txt lives), for trying things on a fake
/// game folder without touching the real game's plugin list.
pub fn local_override() -> Option<std::path::PathBuf> {
    std::env::var_os("VORTEX_RS_GAME_LOCAL").filter(|v| !v.is_empty()).map(std::path::PathBuf::from)
}

/// How LOOT and libloadorder know a Bethesda game.
#[derive(Debug, Clone, Copy)]
pub struct LootGame {
    pub game_type: libloot::GameType,
    pub load_order_id: loadorder::GameId,
    /// The masterlist's repository, `github.com/loot/<repo>` (upstream
    /// `autosort.ts` maps a few games onto another game's list).
    pub masterlist_repo: &'static str,
    /// The game's main master, loaded as headers only when sorting, as upstream does.
    pub main_master: &'static str,
}

use anyhow::{Context, Result};
use regex::{Regex, RegexBuilder};

use crate::games::ModType;
use crate::install::{InstallContext, Installer, Instruction, Supported, paths};

/// Top-level folders of a Data folder (upstream `gamebryoTopLevel`).
const TOP_LEVEL: &[&str] = &[
    "distantlod",
    "textures",
    "meshes",
    "music",
    "shaders",
    "video",
    "interface",
    "fonts",
    "scripts",
    "facegen",
    "menus",
    "lodsettings",
    "lsdata",
    "sound",
    "strings",
    "trees",
    "asi",
    "tools",
    "calientetools",
];

/// `toWordExp`: a whole path segment.
fn word(input: &str) -> String {
    format!("(^|/){}(/|$)", regex::escape(input))
}

/// Upstream `stopPatterns(game)` for a Gamebryo game: `uniPatterns`,
/// `gamebryoPatterns` and the game's own extra folders (e.g. `skse`).
pub fn stop_patterns(extra: &[&str]) -> Vec<Regex> {
    let mut patterns = vec![word("fomod")];
    patterns.extend(
        [r"[^/]*\.esp$", r"[^/]*\.esm$", r"[^/]*\.esl$", r"[^/]*\.bsa$", r"[^/]*\.ba2$", "fomod/ModuleConfig.xml$"]
            .map(String::from),
    );
    patterns.extend(TOP_LEVEL.iter().chain(extra).map(|w| word(w)));
    patterns
        .iter()
        .map(|p| RegexBuilder::new(p).case_insensitive(true).build().expect("valid stop pattern"))
        .collect()
}

/// The archive folder where the Data folder's content starts (upstream
/// `FindPathPrefix`): the shallowest place a stop pattern matches. `""` when
/// nothing matches or the content is already at the top.
pub fn find_path_prefix(files: &[String], patterns: &[Regex]) -> String {
    let mut best: Option<&str> = None;
    for f in files {
        for re in patterns {
            let Some(m) = re.find(f) else { continue };
            // A match starting at a `/` belongs to the folder after it.
            let end = if f[m.start()..].starts_with('/') { m.start() + 1 } else { m.start() };
            let candidate = &f[..end];
            let depth = |s: &str| s.matches('/').count();
            if best.is_none_or(|b| (depth(candidate), candidate.len()) < (depth(b), b.len())) {
                best = Some(candidate);
            }
        }
    }
    best.unwrap_or("").to_string()
}

/// Upstream's "basic" install for Gamebryo games: everything below the path
/// prefix, so `MyMod v2/Data/textures/x.dds` lands in `textures/x.dds`
/// under the game's Data folder. Files outside the prefix (readmes next to a
/// `Data` folder) are left out, as upstream does.
pub struct BasicInstaller {
    patterns: Vec<Regex>,
}

impl BasicInstaller {
    pub fn new(extra_stop_folders: &[&str]) -> Self {
        Self { patterns: stop_patterns(extra_stop_folders) }
    }
}

impl Installer for BasicInstaller {
    fn id(&self) -> &str {
        "gamebryo-basic"
    }
    /// Upstream registers it at 100 like the generic fallback; it must win
    /// over that one for these games, so it sorts just before it.
    fn priority(&self) -> i32 {
        99
    }
    fn test(&self, _files: &[String], _ctx: &InstallContext) -> Result<Supported> {
        Ok(Supported::yes())
    }
    fn install(&self, files: &[String], _ctx: &InstallContext) -> Result<Vec<Instruction>> {
        let prefix = find_path_prefix(files, &self.patterns);
        Ok(files
            .iter()
            .filter(|f| !paths::is_dir(f) && paths::starts_with_ci(f, &prefix))
            .map(|f| {
                let rel = &f[prefix.len()..];
                // The mod path is the Data folder already (upstream `pluginPath`).
                let rel = if paths::starts_with_ci(rel, "data/") { &rel[5..] } else { rel };
                Instruction::Copy { source: f.clone(), destination: rel.to_string() }
            })
            .filter(|i| !matches!(i, Instruction::Copy { destination, .. } if destination.is_empty()))
            .collect())
    }
}

/// `script-extender-installer`: an archive with the loader (`skse64_loader.exe`)
/// installs everything from the loader's folder into the game folder.
pub struct ScriptExtenderInstaller {
    pub loader: &'static str,
}

impl ScriptExtenderInstaller {
    fn find<'f>(&self, files: &'f [String]) -> Option<&'f String> {
        files.iter().find(|f| paths::file_name(f).eq_ignore_ascii_case(self.loader))
    }
}

impl Installer for ScriptExtenderInstaller {
    fn id(&self) -> &str {
        "script-extender-installer"
    }
    fn priority(&self) -> i32 {
        10
    }
    fn test(&self, files: &[String], _ctx: &InstallContext) -> Result<Supported> {
        Ok(if self.find(files).is_some() { Supported::yes() } else { Supported::no() })
    }
    fn install(&self, files: &[String], ctx: &InstallContext) -> Result<Vec<Instruction>> {
        let loader = self.find(files).with_context(|| format!("{} not found in the archive", self.loader))?;
        let root = &loader[..loader.len() - paths::file_name(loader).len()];
        let mut out: Vec<Instruction> = files
            .iter()
            .filter(|f| !paths::is_dir(f) && paths::starts_with_ci(f, root))
            .map(|f| Instruction::Copy { source: f.clone(), destination: f[root.len()..].to_string() })
            .collect();
        if let Some(v) = crate::games::exe_product_version(&ctx.extracted.join(loader)) {
            out.push(Instruction::Attribute { key: "version".into(), value: v.into() });
        }
        // Upstream: "TODO: remove this once … re-instated the script-extender modtype".
        out.push(Instruction::SetModType("dinput".into()));
        Ok(out)
    }
}

/// `modtype-dinput`'s installer: a `dinput8.dll` mod goes next to the game's
/// executable, keeping the layout below the dll's folder.
pub struct DinputInstaller {
    /// Folder of the game executable, relative to the game folder (`""` for the root).
    pub exe_dir: &'static str,
}

impl Installer for DinputInstaller {
    fn id(&self) -> &str {
        "dinput"
    }
    fn priority(&self) -> i32 {
        50
    }
    fn test(&self, files: &[String], _ctx: &InstallContext) -> Result<Supported> {
        let found = files.iter().any(|f| paths::file_name(f).eq_ignore_ascii_case("dinput8.dll"));
        Ok(if found { Supported::yes() } else { Supported::no() })
    }
    fn install(&self, files: &[String], _ctx: &InstallContext) -> Result<Vec<Instruction>> {
        let dll = files
            .iter()
            .find(|f| paths::file_name(f).eq_ignore_ascii_case("dinput8.dll"))
            .context("dinput8.dll not found in the archive")?;
        let base = &dll[..dll.len() - paths::file_name(dll).len()];
        Ok(files
            .iter()
            .filter(|f| !paths::is_dir(f) && paths::starts_with_ci(f, base))
            .map(|f| Instruction::Copy { source: f.clone(), destination: paths::join(self.exe_dir, &f[base.len()..]) })
            .collect())
    }
}

fn game_root(game_dir: &std::path::Path) -> std::path::PathBuf {
    game_dir.to_path_buf()
}

/// `modtype-dinput` ("Engine Injector") and `modtype-enb`: both deploy into
/// the game folder. Upstream asks before installing dlls that run with the
/// game (TODO(dialog)); the dinput type is picked when a mod has `dinput8.dll`
/// at its top, the ENB type only when an installer sets it.
pub fn mod_types() -> Vec<ModType> {
    vec![
        ModType {
            id: "dinput",
            priority: 100,
            target: game_root,
            test: Some(|instructions| {
                instructions.iter().any(
                    |i| matches!(i, Instruction::Copy { destination, .. } if destination.eq_ignore_ascii_case("dinput8.dll")),
                )
            }),
        },
        ModType { id: "enb", priority: 100, target: game_root, test: None },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn ctx<'a>(dir: &'a std::path::Path) -> InstallContext<'a> {
        InstallContext {
            game_id: "skyrimse",
            game_dir: dir,
            extracted: dir,
            archive_name: "a.7z",
            mod_name: "A",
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

    #[test]
    fn prefix_finds_the_data_content() {
        let p = stop_patterns(&["skse"]);
        let f = |l: &[&str]| find_path_prefix(&files(l), &p);
        assert_eq!(f(&["MyMod/", "MyMod/Data/", "MyMod/Data/my.esp", "MyMod/Data/textures/a.dds", "MyMod/readme.txt"]), "MyMod/Data/");
        assert_eq!(f(&["textures/a.dds", "my.esp"]), "");
        assert_eq!(f(&["Data/SKSE/Plugins/x.dll"]), "Data/");
        assert_eq!(f(&["Wrapper/Meshes/a.nif", "Wrapper/Meshes/Textures/b.dds"]), "Wrapper/");
        assert_eq!(f(&["docs/readme.txt"]), "");
    }

    #[test]
    fn basic_install_strips_wrappers_and_data() {
        let dir = tempfile::tempdir().unwrap();
        let i = BasicInstaller::new(&["skse"]);
        let list = files(&["MyMod/", "MyMod/Data/", "MyMod/Data/My.esp", "MyMod/Data/Textures/a.dds", "MyMod/readme.txt"]);
        let out = copies(&i.install(&list, &ctx(dir.path())).unwrap());
        assert_eq!(
            out,
            [
                ("MyMod/Data/My.esp".to_string(), "My.esp".to_string()),
                ("MyMod/Data/Textures/a.dds".to_string(), "Textures/a.dds".to_string()),
            ]
        );
        // Nothing recognisable: installed as is, a top `Data/` still removed.
        let out = copies(&i.install(&files(&["Data/odd/x.txt"]), &ctx(dir.path())).unwrap());
        assert_eq!(out, [("Data/odd/x.txt".to_string(), "odd/x.txt".to_string())]);
    }

    #[test]
    fn script_extender_goes_to_the_game_folder() {
        let dir = tempfile::tempdir().unwrap();
        let i = ScriptExtenderInstaller { loader: "skse64_loader.exe" };
        let list = files(&[
            "skse64_2_02_06/",
            "skse64_2_02_06/skse64_loader.exe",
            "skse64_2_02_06/skse64_1_6_1170.dll",
            "skse64_2_02_06/Data/Scripts/Actor.pex",
        ]);
        assert!(i.test(&list, &ctx(dir.path())).unwrap().supported);
        let out = i.install(&list, &ctx(dir.path())).unwrap();
        assert_eq!(
            copies(&out).into_iter().map(|(_, d)| d).collect::<Vec<_>>(),
            ["skse64_loader.exe", "skse64_1_6_1170.dll", "Data/Scripts/Actor.pex"]
        );
        assert!(out.iter().any(|i| matches!(i, Instruction::SetModType(t) if t == "dinput")));
    }

    #[test]
    fn dinput_mods_go_next_to_the_exe() {
        let dir = tempfile::tempdir().unwrap();
        let i = DinputInstaller { exe_dir: "" };
        let list = files(&["ENB/", "ENB/dinput8.dll", "ENB/enbseries/a.fx", "readme.txt"]);
        let out = i.install(&list, &ctx(dir.path())).unwrap();
        assert_eq!(copies(&out).into_iter().map(|(_, d)| d).collect::<Vec<_>>(), ["dinput8.dll", "enbseries/a.fx"]);
        let game = crate::games::skyrimse::SkyrimSE;
        assert_eq!(crate::games::detect_mod_type(&game, &out), "dinput");
    }
}
