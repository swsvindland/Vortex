//! Cyberpunk 2077 support: port of the "Cyberpunk 2077 Support for Vortex"
//! extension (v0.13.3, `index.ts` / `index.metadata.ts` for the game itself).
//!
//! - Installing: one installer, the V2077 pipeline (`pipeline.rs`), picks one
//!   of the extension's sub-installers (`installers/`) for each mod.
//! - Deploying: the extension registers no mod types, so everything deploys
//!   into the game folder. After a deployment the archive `modlist.txt` and
//!   the REDmod load order are written and `redMod.exe` is run
//!   (`load_order.rs`, `redmod_deploy.rs`).

mod filetree;
mod installers;
mod layouts;
mod load_order;
mod paths;
mod pipeline;
mod redmod_deploy;
mod shared;

use std::sync::Arc;

use anyhow::{Context, Result};

use crate::games::{DeployContext, GameSupport, ModType, ToolDef};
use crate::gamestore::StoreIds;
use crate::install::Installer;

use load_order::CollectionOrders;

/// `GAME_ID`.
pub(crate) const GAME_ID: &str = "cyberpunk2077";
/// `GAME_EXE_RELATIVE_PATH`.
const GAME_EXE_RELATIVE_PATH: &str = "bin/x64/Cyberpunk2077.exe";

pub struct Cyberpunk2077;

/// The extension's `supportedTools` (`tools.redmodding.ts`, `tools.external.ts`).
/// "REDmod Deploy Latest Load Order" is left out: the REDmod deploy it starts
/// runs after every deployment here (see `after_deploy`).
const TOOLS: &[ToolDef] = &[
    ToolDef {
        short_name: Some("cp2077.exe -modded"),
        relative: true,
        parameters: &["-modded"],
        ..ToolDef::new("V2077-game-exe-modded", "Launch Game with REDmods Enabled", &[GAME_EXE_RELATIVE_PATH])
    },
    ToolDef {
        short_name: Some("REDLauncher"),
        relative: true,
        parameters: &["-modded"],
        ..ToolDef::new("REDprelauncher.exe", "REDLauncher (GOG/Steam/Epic)", &["REDprelauncher.exe"])
    },
    ToolDef {
        short_name: Some("CyberCAT"),
        required_files: &["CyberCAT/CP2077SaveEditor.exe", "CyberCAT/licenses/CyberCAT.Core.LICENSE.txt"],
        relative: true,
        ..ToolDef::new("CyberCat", "CyberCAT Save Editor", &["CyberCAT/CP2077SaveEditor.exe"])
    },
];

impl GameSupport for Cyberpunk2077 {
    fn id(&self) -> &'static str {
        GAME_ID
    }
    fn name(&self) -> &'static str {
        "Cyberpunk 2077"
    }
    fn nexus_domain(&self) -> &'static str {
        GAME_ID
    }
    fn store_ids(&self) -> StoreIds {
        // STEAMAPP_ID, GOGAPP_ID, EPICAPP_ID
        StoreIds {
            steam_app_id: Some("1091500"),
            gog_id: Some("1423049311"),
            epic_app_name: Some("Ginger"),
        }
    }
    fn required_files(&self) -> &'static [&'static str] {
        &[GAME_EXE_RELATIVE_PATH]
    }
    fn executable(&self) -> &'static str {
        GAME_EXE_RELATIVE_PATH
    }
    /// REDmods only load with `-modded` (the extension sets it while
    /// REDmodding is on, which it always is here).
    fn parameters(&self) -> &'static [&'static str] {
        &["-modded"]
    }
    fn environment(&self) -> &'static [(&'static str, &'static str)] {
        &[("SteamAPPId", "1091500")]
    }
    fn installers(&self) -> Vec<Arc<dyn Installer>> {
        vec![Arc::new(pipeline::PipelineInstaller)]
    }
    fn mod_types(&self) -> Vec<ModType> {
        // Upstream registers none: every mod deploys relative to the game folder.
        Vec::new()
    }
    fn tools(&self) -> &'static [ToolDef] {
        TOOLS
    }

    /// The archive modlist and the REDmod modlist: upstream keeps both load
    /// orders per profile, and the port reads them back from these files.
    fn profile_files(&self, game_dir: &std::path::Path) -> Vec<(String, std::path::PathBuf)> {
        crate::games::in_game_dir(game_dir, &["archive/pc/mod/modlist.txt", "V2077/modlist.txt"])
    }

    /// Upstream writes the archive modlist whenever its load order changes,
    /// and runs the REDmod deploy on game launch (or from the REDdeploy tool).
    /// Without load order state or launch hooks, both happen here, after
    /// every deployment, with a collection's orders taking precedence. The
    /// REDmod deploy (slow) is skipped between collection install phases.
    fn after_deploy(&self, ctx: &DeployContext) -> Result<crate::games::PostDeploy> {
        self.write_load_orders(ctx).map(|()| crate::games::PostDeploy::default())
    }
}

impl Cyberpunk2077 {
    fn write_load_orders(&self, ctx: &DeployContext) -> Result<()> {
        let game_dir = ctx.game_dir;
        redmod_deploy::ensure_dirs(game_dir);

        let collection = ctx
            .collection_load_order
            .map(CollectionOrders::parse)
            .unwrap_or_default();

        let archives =
            load_order::write_archive_load_order(game_dir, collection.archives.as_deref())
                .context("Couldn't write the archive load order");
        if !ctx.run_tools {
            return archives;
        }

        let redmods = load_order::deployed_redmods(ctx.mods);
        let previous = load_order::mod_list_on_disk(&redmod_deploy::mod_list_path(game_dir));
        let mod_list = load_order::redmod_mod_list(
            &redmods,
            collection.redmods.as_deref(),
            previous.as_deref(),
        );
        let deployed =
            redmod_deploy::deploy(game_dir, &mod_list).context("REDmod deployment failed");

        archives.and(deployed)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::json;

    use super::*;
    use crate::games::DeployedMod;

    /// Profile files are the very files the load order code reads and writes.
    #[test]
    fn profile_files_are_the_load_order_files() {
        let game = std::path::Path::new("G");
        let files: Vec<std::path::PathBuf> = Cyberpunk2077.profile_files(game).into_iter().map(|(_, f)| f).collect();
        assert_eq!(
            files,
            [
                game.join(layouts::ARCHIVE_MOD_CANONICAL_PREFIX).join("modlist.txt"),
                redmod_deploy::mod_list_path(game),
            ]
        );
    }

    #[test]
    fn game_definition() {
        let game = Cyberpunk2077;
        assert_eq!(game.id(), "cyberpunk2077");
        assert_eq!(game.store_ids().epic_app_name, Some("Ginger"));
        assert_eq!(game.required_files(), ["bin/x64/Cyberpunk2077.exe"]);
        assert_eq!(game.installers().len(), 1);
        assert_eq!(game.installers()[0].priority(), 30);
        assert!(game.mod_types().is_empty());
    }

    #[test]
    fn after_deploy_without_redmod_tooling_writes_the_archive_modlist() {
        let game = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir().unwrap();
        let archive_dir = game.path().join("archive/pc/mod");
        fs::create_dir_all(&archive_dir).unwrap();
        for name in ["a.archive", "b.archive"] {
            fs::write(archive_dir.join(name), "").unwrap();
        }
        fs::create_dir_all(staging.path().join("mods/Foo")).unwrap();
        fs::write(staging.path().join("mods/Foo/info.json"), "{}").unwrap();

        let mods = [DeployedMod {
            id: "1",
            name: "Foo",
            mod_type: "",
            staging: staging.path(),
        }];
        let order = json!({ "fbLoadOrders": [{ "id": "cyberpunk2077-archive", "entries": [{ "id": "b.archive" }, { "id": "a.archive" }] }] });
        let ctx = DeployContext { collection_load_order: Some(&order), ..DeployContext::simple(game.path(), &mods, staging.path()) };
        Cyberpunk2077.after_deploy(&ctx).unwrap();

        assert_eq!(
            fs::read_to_string(archive_dir.join("modlist.txt")).unwrap(),
            "b.archive\r\na.archive"
        );
        for dir in ["V2077/Load Order", "mods", "r6/cache/modded"] {
            assert!(game.path().join(dir).is_dir(), "{dir}");
        }
        // No redMod.exe: no REDmod modlist and nothing run.
        assert!(!game.path().join("V2077/modlist.txt").exists());
    }
}
