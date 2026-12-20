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
//! - `gamebryo_plugin_management` (plugins.txt and load order): [`plugins`];
//! - the game extensions themselves, one table per game: [`game::BethesdaGame`].

pub mod archives;
pub mod bsa_redirection;
pub mod game;
pub mod loot;
pub mod plugins;
pub mod savegame;
pub mod test_settings;

/// `VORTEX_RS_GAME_LOCAL`: a folder used in place of the game's folder under
/// `%LOCALAPPDATA%` (where plugins.txt lives), for trying things on a fake
/// game folder without touching the real game's plugin list.
pub fn local_override() -> Option<std::path::PathBuf> {
    std::env::var_os("VORTEX_RS_GAME_LOCAL").filter(|v| !v.is_empty()).map(std::path::PathBuf::from)
}

/// Where the game keeps its plugin list, when libloadorder has to be told:
/// the folder above, or a Windows game's folder in its Proton folder on
/// Linux. (On Windows libloadorder finds `%LOCALAPPDATA%` itself, and the
/// folders of other stores' copies.)
pub fn local_dir(game: loadorder::GameId, game_dir: &std::path::Path) -> Option<std::path::PathBuf> {
    use loadorder::GameId;
    if let Some(dir) = local_override() {
        return Some(dir);
    }
    if !matches!(crate::runtime::of(game_dir), crate::runtime::Runtime::Windows(w) if w.user_home().is_some()) {
        return None;
    }
    let enderal = crate::spelling::on_disk(game_dir, "Enderal Launcher.exe").is_file();
    let folder = match game {
        GameId::Oblivion => "Oblivion",
        GameId::Skyrim if enderal => "enderal",
        GameId::Skyrim => "Skyrim",
        GameId::SkyrimSE if enderal => "Enderal Special Edition",
        GameId::SkyrimSE => "Skyrim Special Edition",
        GameId::SkyrimVR => "Skyrim VR",
        GameId::Fallout3 => "Fallout3",
        GameId::FalloutNV => "FalloutNV",
        GameId::Fallout4 => "Fallout4",
        GameId::Fallout4VR => "Fallout4VR",
        GameId::Starfield => "Starfield",
        // Morrowind, OpenMW and Oblivion Remastered keep theirs elsewhere.
        _ => return None,
    };
    Some(crate::spelling::on_disk(&super::generic::UserDirs::of(game_dir).local_app_data, folder))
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
    /// Plugins the game loads no matter what that libloadorder doesn't
    /// treat as such (upstream `nativePlugins`, e.g. `Fallout3.esm`): shown
    /// without a toggle and kept enabled.
    pub natives: &'static [&'static str],
    /// LOOT sorts after deploys when "Sort automatically" is on (the games
    /// of upstream's gamebryo plugin management). Off for games whose
    /// plugins upstream keeps in a load order page instead (Morrowind,
    /// Starfield): they sort on "Sort now" only.
    pub autosort: bool,
    /// What happens to plugins seen for the first time.
    pub new_plugins: NewPlugins,
    /// The mod type whose mods hold the plugins (upstream `dataModType`:
    /// the default type, or Starfield's `starfield-data-folder`).
    pub data_mod_type: &'static str,
}

impl LootGame {
    /// A game of upstream's gamebryo plugin management, sorted automatically.
    pub const fn new(
        game_type: libloot::GameType,
        load_order_id: loadorder::GameId,
        masterlist_repo: &'static str,
        main_master: &'static str,
    ) -> Self {
        LootGame {
            game_type,
            load_order_id,
            masterlist_repo,
            main_master,
            natives: &[],
            autosort: true,
            new_plugins: NewPlugins::EnableSingle,
            data_mod_type: "",
        }
    }
}

/// What a deploy does with plugins it sees for the first time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NewPlugins {
    /// A mod's only plugin is enabled; a mod with several gets a notice
    /// (upstream gamebryo plugin management's `onModEnabled`).
    EnableSingle,
    /// Every new plugin is enabled (Starfield's load order adds them enabled).
    EnableAll,
    /// New plugins stay off until the user enables them (Morrowind).
    Leave,
}

/// A Gamebryo game's installers in upstream's priority order: its script
/// extender (when it has one), `dinput8.dll` mods, then the basic install
/// with the game's stop folders.
pub fn installers(script_extender: Option<&'static str>, stop_folders: &[&str]) -> Vec<std::sync::Arc<dyn Installer>> {
    let mut out: Vec<std::sync::Arc<dyn Installer>> = Vec::new();
    if let Some(loader) = script_extender {
        out.push(std::sync::Arc::new(ScriptExtenderInstaller { loader }));
    }
    out.push(std::sync::Arc::new(DinputInstaller { exe_dir: "" }));
    out.push(std::sync::Arc::new(BasicInstaller::new(stop_folders)));
    out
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
    /// Drop a leading `Data/` left after the prefix (the mod path is the
    /// Data folder, upstream `pluginPath`).
    strip_data: bool,
}

impl BasicInstaller {
    pub fn new(extra_stop_folders: &[&str]) -> Self {
        Self { patterns: stop_patterns(extra_stop_folders), strip_data: true }
    }

    /// A game with its own stop patterns whose mod path is the game folder
    /// (Starfield's `details.stopPatterns`): a leading `Data/` stays.
    pub fn with_patterns(patterns: &[&str]) -> Self {
        let patterns = patterns
            .iter()
            .map(|p| RegexBuilder::new(p).case_insensitive(true).build().expect("valid stop pattern"))
            .collect();
        Self { patterns, strip_data: false }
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
        // With `vortex_override_instructions.json` the archive installs as it
        // is laid out (upstream: `uniPatterns` and no `pluginPath`).
        let overridden = crate::install::overrides::has_override_file(files);
        let prefix = match overridden {
            true => find_path_prefix(files, &crate::install::overrides::universal_stop_patterns()),
            false => find_path_prefix(files, &self.patterns),
        };
        let strip_data = self.strip_data && !overridden;
        Ok(files
            .iter()
            .filter(|f| !paths::is_dir(f) && paths::starts_with_ci(f, &prefix))
            .map(|f| {
                let rel = &f[prefix.len()..];
                // The mod path is the Data folder already (upstream `pluginPath`).
                let rel = if strip_data && paths::starts_with_ci(rel, "data/") { &rel[5..] } else { rel };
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

/// The `modtype-dinput` mod type ("Engine Injector").
pub const ENGINE_INJECTOR: &str = "dinput";

/// `modtype-dinput`'s question before a mod with `dinput8.dll` installs
/// (`modtype-enb` has the same one for `d3d11.dll`, but never registers it).
pub fn dll_question() -> crate::install::Question {
    crate::install::Question::new(
        crate::install::QuestionKind::Question,
        "Confirm mod installation",
        "The mod you're about to install contains dll files that will run with the \
         game, have the same access to your system and can thus cause considerable \
         damage or infect your system with a virus if it's malicious.\n\
         Please install this mod only if you received it from a trustworthy source \
         and if you have a virus scanner active right now.",
        &["Cancel", "Continue"],
    )
}

/// Ask [`dll_question`]: anything but Continue cancels the install (upstream `UserCanceled`).
pub fn confirm_dll_mod(prompt: &dyn crate::install::FomodPrompt, mod_name: &str) -> Result<()> {
    match dll_question().ask(prompt, mod_name).as_deref() {
        Some("Continue") => Ok(()),
        _ => Err(crate::install::Cancelled.into()),
    }
}

/// `modtype-dinput` ("Engine Injector") and `modtype-enb`: both deploy into
/// the game folder. The dinput type is picked when a mod has `dinput8.dll`
/// at its top, and the install asks first ([`dll_question`], from
/// `install::pipeline`); the ENB type only when an installer sets it.
pub fn mod_types() -> Vec<ModType> {
    vec![
        ModType {
            id: ENGINE_INJECTOR,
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
