//! Skyrim Special Edition (port of `extensions/games/game-skyrimse`, plus the
//! Gamebryo pieces upstream applies to it, see [`super::gamebryo`]). The
//! other Bethesda games are tables of the same kind, in [`super::bethesda`]
//! and [`super::starfield`].

use std::sync::Arc;

use super::gamebryo::game::{BethesdaGame, SettingsDef, Source};
use super::gamebryo::{self, LootGame};
use crate::game_settings::{Invalidation, extname};
use crate::games::ToolDef;
use crate::install::Installer;

pub const GAME_ID: &str = "skyrimse";

#[allow(non_upper_case_globals)]
pub const SkyrimSE: BethesdaGame = BethesdaGame {
    id: GAME_ID,
    name: "Skyrim Special Edition",
    nexus_domain: "skyrimspecialedition",
    // STEAM_ID, GOG_ID, EPIC_ID, then the registry (upstream `queryArgs`).
    sources: &[
        Source::Steam("489830"),
        Source::Xbox("BethesdaSoftworks.SkyrimSE-PC"),
        Source::Gog("1711230643"),
        Source::Epic("ac82db5035584c7f8a2c548d98c86b2c"),
        Source::bethesda("Software\\Wow6432Node\\Bethesda Softworks\\Skyrim Special Edition"),
    ],
    epic_language_folders: &[],
    required_files: &["SkyrimSE.exe"],
    executable: "SkyrimSE.exe",
    mod_path: "Data",
    installers,
    mod_types: gamebryo::mod_types,
    tools: TOOLS,
    environment: &[
        ("SteamAPPId", "489830"),
        ("GogAPPId", "1711230643"),
        ("XboxAPPId", "BethesdaSoftworks.SkyrimSE-PC"),
        ("EpicAPPId", "ac82db5035584c7f8a2c548d98c86b2c"),
    ],
    // Upstream's `requiresLauncher`: Epic and Xbox copies.
    epic_launcher: true,
    loot: Some(LOOT),
    settings: Some(SETTINGS),
    version_suffix: "",
};

fn installers() -> Vec<Arc<dyn Installer>> {
    gamebryo::installers(Some("skse64_loader.exe"), &["skse"])
}

/// The game's own archives (upstream `fileFilter`).
pub(crate) fn skyrim_archives(name: &str) -> bool {
    name.starts_with("Skyrim - ") && extname(name).eq_ignore_ascii_case(".bsa")
}

const SETTINGS: SettingsDef = SettingsDef {
    my_games: "Skyrim Special Edition",
    my_games_gog: "Skyrim Special Edition GOG",
    my_games_epic: "Skyrim Special Edition EPIC",
    files: &[("Skyrim.ini", false), ("SkyrimPrefs.ini", false), ("SkyrimCustom.ini", true)],
    saves_ini: Some("Skyrim.ini"),
    saves_prefix: "",
    invalidation: Some(Invalidation { ini: "Skyrim.ini", archives: skyrim_archives, date: (2008, 11, 1) }),
};

const BODYSLIDE: &str = "Data/CalienteTools/BodySlide/BodySlide.exe";

/// Upstream's `tools`, in its order.
const TOOLS: &[ToolDef] = &[
    ToolDef::new("SSEEdit", "SSEEdit", &["SSEEdit.exe"]),
    ToolDef::new("WryeBash", "Wrye Bash", &["Wrye Bash.exe"]),
    ToolDef { short_name: Some("FNIS"), relative: true, ..ToolDef::new("FNIS", "Fores New Idles in Skyrim", &["GenerateFNISForUsers.exe"]) },
    ToolDef {
        short_name: Some("SKSE64"),
        relative: true,
        exclusive: true,
        default_primary: true,
        ..ToolDef::new("skse64", "Skyrim Script Extender 64", &["skse64_loader.exe"])
    },
    // The 64-bit BodySlide when it is there (upstream's `executable()`).
    ToolDef {
        required_files: &[BODYSLIDE],
        relative: true,
        ..ToolDef::new("bodyslide", "BodySlide", &["Data/CalienteTools/BodySlide/BodySlide x64.exe", BODYSLIDE])
    },
    ToolDef { relative: true, ..ToolDef::new("creation-kit-64", "Creation Kit", &["CreationKit.exe"]) },
];

const LOOT: LootGame = LootGame::new(libloot::GameType::SkyrimSE, loadorder::GameId::SkyrimSE, "skyrimse", "Skyrim.esm");

#[cfg(test)]
mod tests {
    use super::*;
    use crate::games::{self, GameSupport};

    #[test]
    fn game_definition() {
        let g = SkyrimSE;
        assert!(games::by_id("skyrimse").is_some());
        assert_eq!(games::by_nexus_domain("SkyrimSpecialEdition").unwrap().id(), "skyrimse");
        let dir = std::path::Path::new("G");
        assert_eq!(games::mod_type_target(&g, "", dir), dir.join("Data"));
        assert_eq!(games::mod_type_target(&g, "dinput", dir), dir);
        assert_eq!(games::deployment_roots(&g, dir), [dir.to_path_buf(), dir.join("Data")]);
        // Cyberpunk keeps deploying into the game folder itself.
        let cp = games::cyberpunk2077::Cyberpunk2077;
        assert_eq!(games::mod_type_target(&cp, "", dir), dir);
        // As before the table: the store ids, the launcher, the installers in order.
        let ids = g.store_ids();
        assert_eq!((ids.steam_app_id, ids.gog_id), (Some("489830"), Some("1711230643")));
        assert_eq!(ids.epic_app_name, Some("ac82db5035584c7f8a2c548d98c86b2c"));
        assert!(g.requires_launcher(&crate::gamestore::Store::Epic));
        assert!(!g.requires_launcher(&crate::gamestore::Store::Steam));
        let installers: Vec<String> = g.installers().iter().map(|i| i.id().to_string()).collect();
        assert_eq!(installers, ["script-extender-installer", "dinput", "gamebryo-basic"]);
        let s = g.game_settings(Some(&crate::gamestore::Store::Gog)).unwrap();
        assert_eq!(s.my_games, "Skyrim Special Edition GOG");
        assert_eq!(g.game_settings(None).unwrap().my_games, "Skyrim Special Edition");
        assert!(skyrim_archives("Skyrim - Misc.BSA") && !skyrim_archives("skyrim - misc.bsa"));
    }

    /// A whole mod through the real install pipeline: wrapper folders and
    /// `Data/` are stripped, and the files deploy under `Data`.
    #[test]
    fn installs_and_deploys_into_data() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        for f in ["Cool Mod v1/Data/CoolMod.esp", "Cool Mod v1/Data/meshes/a.nif", "Cool Mod v1/readme.txt"] {
            let p = src.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, f).unwrap();
        }
        let game_dir = tmp.path().join("game");
        std::fs::create_dir_all(game_dir.join("Data")).unwrap();
        let staging = tmp.path().join("staging");
        let req = crate::install::pipeline::InstallRequest {
            archive: &src,
            game: &SkyrimSE,
            game_dir: &game_dir,
            staging_root: &staging,
            folder: "cool",
            mod_name: "Cool Mod",
            choices: None,
            file_list: None,
            unattended: true,
            prompt: None,
            nexus_mod_id: None,
        };
        let out = crate::install::pipeline::install(&req).unwrap();
        assert_eq!(out.installer, "gamebryo-basic");
        assert_eq!(out.mod_type, "");
        assert!(staging.join("cool/CoolMod.esp").is_file());
        assert!(staging.join("cool/meshes/a.nif").is_file());
        assert!(!staging.join("cool/readme.txt").exists());

        let mut m = crate::state::ModEntry::new_for_test("cool");
        m.mod_type = out.mod_type;
        let mods = std::collections::BTreeMap::from([("cool".to_string(), m)]);
        let manifest = tmp.path().join("deployment.json");
        crate::deploy::deploy(&SkyrimSE, &game_dir, &staging, &mods, &manifest).unwrap();
        assert!(game_dir.join("Data/CoolMod.esp").is_file());
        assert!(game_dir.join("Data/meshes/a.nif").is_file());
    }
}
