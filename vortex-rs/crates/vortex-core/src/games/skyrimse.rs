//! Skyrim Special Edition (port of `extensions/games/game-skyrimse`, plus the
//! Gamebryo pieces upstream applies to it, see [`super::gamebryo`]).
//!
//! Not ported yet: the Xbox store, the registry lookup, per-profile INIs,
//! archive invalidation and save game management.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;

use super::gamebryo::{self, BasicInstaller, DinputInstaller, LootGame, ScriptExtenderInstaller};
use crate::games::{DeployContext, GameSupport, ModType, PostDeploy, ToolDef};
use crate::gamestore::StoreIds;
use crate::install::Installer;

pub const GAME_ID: &str = "skyrimse";

pub struct SkyrimSE;

impl GameSupport for SkyrimSE {
    fn id(&self) -> &'static str {
        GAME_ID
    }
    fn name(&self) -> &'static str {
        "Skyrim Special Edition"
    }
    fn nexus_domain(&self) -> &'static str {
        "skyrimspecialedition"
    }
    fn store_ids(&self) -> StoreIds {
        // STEAM_ID, GOG_ID, EPIC_ID
        StoreIds {
            steam_app_id: Some("489830"),
            gog_id: Some("1711230643"),
            epic_app_name: Some("ac82db5035584c7f8a2c548d98c86b2c"),
        }
    }
    fn required_files(&self) -> &'static [&'static str] {
        &["SkyrimSE.exe"]
    }
    fn executable(&self) -> &'static str {
        "SkyrimSE.exe"
    }
    fn mod_path(&self) -> &'static str {
        "Data"
    }
    fn installers(&self) -> Vec<Arc<dyn Installer>> {
        vec![
            Arc::new(ScriptExtenderInstaller { loader: "skse64_loader.exe" }),
            Arc::new(DinputInstaller { exe_dir: "" }),
            Arc::new(BasicInstaller::new(&["skse"])),
        ]
    }
    fn mod_types(&self) -> Vec<ModType> {
        gamebryo::mod_types()
    }
    fn after_deploy(&self, ctx: &DeployContext) -> Result<PostDeploy> {
        gamebryo::plugins::after_deploy(&LOOT, ctx)
    }
    fn loot(&self) -> Option<LootGame> {
        Some(LOOT)
    }
    fn tools(&self) -> &'static [ToolDef] {
        TOOLS
    }
    fn environment(&self) -> &'static [(&'static str, &'static str)] {
        &[
            ("SteamAPPId", "489830"),
            ("GogAPPId", "1711230643"),
            ("XboxAPPId", "BethesdaSoftworks.SkyrimSE-PC"),
            ("EpicAPPId", "ac82db5035584c7f8a2c548d98c86b2c"),
        ]
    }
    fn game_settings(&self, store: Option<&crate::gamestore::Store>) -> Option<crate::game_settings::SettingsFiles> {
        use crate::gamestore::Store;
        Some(crate::game_settings::SettingsFiles {
            my_games: match store {
                Some(Store::Gog) => "Skyrim Special Edition GOG",
                Some(Store::Epic) => "Skyrim Special Edition EPIC",
                _ => "Skyrim Special Edition",
            },
            files: &[("Skyrim.ini", false), ("SkyrimPrefs.ini", false), ("SkyrimCustom.ini", true)],
            ini: "Skyrim.ini",
            archives: Some(("Skyrim - ", "bsa")),
        })
    }
    /// Upstream's `requiresLauncher`: Epic (and Xbox, not ported) copies.
    fn requires_launcher(&self, store: &crate::gamestore::Store) -> bool {
        *store == crate::gamestore::Store::Epic
    }
    /// plugins.txt (upstream registers it as a profile file).
    fn profile_files(&self, game_dir: &Path) -> Vec<(String, PathBuf)> {
        gamebryo::plugins::plugin_list_file(LOOT.load_order_id, game_dir)
            .map(|f| vec![("plugins.txt".to_string(), f)])
            .unwrap_or_default()
    }
}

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

const LOOT: LootGame = LootGame {
    game_type: libloot::GameType::SkyrimSE,
    load_order_id: loadorder::GameId::SkyrimSE,
    masterlist_repo: "skyrimse",
    main_master: "Skyrim.esm",
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::games;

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
