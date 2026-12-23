//! Cyberpunk 2077 support: port of the "Cyberpunk 2077 Support for Vortex"
//! extension (v0.13.3, `index.ts` / `index.metadata.ts` for the game itself).
//!
//! - Installing: one installer, the V2077 pipeline (`pipeline.rs`), picks one
//!   of the extension's sub-installers (`installers/`) for each mod.
//! - Deploying: the extension registers no mod types, so everything deploys
//!   into the game folder. Its two load orders, archives and REDmods, are on
//!   the load order API (`load_orders.rs`); after a deployment `redMod.exe`
//!   deploys the REDmod order (`load_order.rs`, `redmod_deploy.rs`).
//! - The native Mac version is ours, not upstream's: `mac.rs`, `mac_scripts.rs`.

mod dialogs;
mod filetree;
mod installers;
mod layouts;
mod load_order;
mod load_orders;
mod mac;
mod mac_scripts;
mod paths;
mod pipeline;
mod redmod_deploy;
mod shared;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};

use crate::games::{DeployContext, GameSupport, ModType, Port, PostDeploy, PurgeContext, ToolDef};
use crate::gamestore::StoreIds;
use crate::install::Installer;

pub use dialogs::FALLBACK_INSTALL_ANYWAYS;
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
    fn is_installed_in(&self, dir: &Path) -> bool {
        crate::gamestore::has_required_files(dir, self.required_files()) || cfg!(target_os = "macos") && mac::is_mac_build(dir)
    }
    fn files_to_search(&self) -> Vec<&'static str> {
        let mac = cfg!(target_os = "macos").then_some(mac::PROGRAM);
        [GAME_EXE_RELATIVE_PATH].into_iter().chain(mac).collect()
    }
    fn executable_in(&self, game_dir: &Path) -> PathBuf {
        if mac::is_mac_build(game_dir) {
            return game_dir.join(mac::PROGRAM);
        }
        crate::spelling::on_disk(game_dir, GAME_EXE_RELATIVE_PATH)
    }
    fn installed_version(&self, game_dir: &Path) -> Option<String> {
        if mac::is_mac_build(game_dir) {
            return mac::version(game_dir);
        }
        crate::games::exe_product_version(&self.executable_in(game_dir))
    }
    fn port(&self, game_dir: &Path) -> Option<&'static dyn Port> {
        mac::is_mac_build(game_dir).then_some(&mac::MacPort as &dyn Port)
    }
    fn executable(&self) -> &'static str {
        GAME_EXE_RELATIVE_PATH
    }
    /// REDmods only load with `-modded` (the extension sets it while
    /// REDmodding is on, which it always is here).
    fn parameters(&self) -> &'static [&'static str] {
        &["-modded"]
    }
    /// The Mac version has no REDmods to turn on.
    fn parameters_in(&self, game_dir: &Path) -> &'static [&'static str] {
        if mac::is_mac_build(game_dir) { &[] } else { self.parameters() }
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

    /// The archive modlist and the REDmod modlist, kept per profile beside
    /// the profile's load orders (redMod.exe compares the modlist it ran
    /// with last to decide whether to rebuild).
    fn profile_files(&self, game_dir: &Path) -> Vec<(String, PathBuf)> {
        if mac::is_mac_build(game_dir) {
            return crate::games::in_game_dir(game_dir, &["archive/Mac/mod/modlist.txt"]);
        }
        crate::games::in_game_dir(game_dir, &["archive/pc/mod/modlist.txt", "V2077/modlist.txt"])
    }

    /// Upstream runs the REDmod deploy on game launch (or from the REDdeploy
    /// tool); without launch hooks it runs here, after every full deployment,
    /// with the REDmod order the deployment synced. Between collection
    /// install phases nothing is synced: the archive modlist is written from
    /// the collection's order and the REDmod deploy (slow) is skipped.
    ///
    /// In the Mac version it compiles the script mods instead.
    fn after_deploy(&self, ctx: &DeployContext) -> Result<PostDeploy> {
        let orders = self.write_load_orders(ctx);
        let post = match ctx.run_tools && mac::is_mac_build(ctx.game_dir) {
            true => mac_scripts::after_deploy(ctx).context("compiling the script mods")?,
            false => PostDeploy::default(),
        };
        orders.map(|()| post)
    }

    fn after_purge(&self, ctx: &PurgeContext) -> Result<PostDeploy> {
        if mac::is_mac_build(ctx.game_dir) {
            mac_scripts::restore(ctx.game_dir)?;
        }
        Ok(PostDeploy::default())
    }

    /// "Archives" and "REDmods", as upstream registers them on Vortex 2.10+.
    fn load_orders(&self) -> Vec<Arc<dyn crate::load_order::LoadOrderProvider>> {
        vec![Arc::new(load_orders::ArchiveOrder), Arc::new(load_orders::RedmodOrder)]
    }
}

impl Cyberpunk2077 {
    fn write_load_orders(&self, ctx: &DeployContext) -> Result<()> {
        let game_dir = ctx.game_dir;
        if mac::is_mac_build(game_dir) {
            // Without REDmods, and with the archive order synced by a full deployment.
            if ctx.load_orders.is_some() {
                return Ok(());
            }
            let collection = ctx.collection_load_order.map(CollectionOrders::parse).unwrap_or_default();
            return load_order::write_archive_load_order(game_dir, collection.archives.as_deref())
                .context("Couldn't write the archive load order");
        }
        redmod_deploy::ensure_dirs(game_dir);

        // A full deployment synced both orders through the load order API:
        // the archive modlist is written, the REDmod order is deployed here.
        if let Some(orders) = ctx.load_orders {
            if !ctx.run_tools {
                return Ok(());
            }
            let mod_list = match load_orders::stored_redmod_order(orders) {
                Some(order) => load_orders::redmod_deploy_list(order),
                None => {
                    let previous = load_order::mod_list_on_disk(&redmod_deploy::mod_list_path(game_dir));
                    load_order::redmod_mod_list(&load_order::deployed_redmods(ctx.mods), None, previous.as_deref())
                }
            };
            return redmod_deploy::deploy(game_dir, &mod_list).context("REDmod deployment failed");
        }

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
    fn the_mac_version_has_its_own_paths() {
        let game = mac::tests::mac_game("2.5.1");
        let dir = game.path();
        assert_eq!(Cyberpunk2077.is_installed_in(dir), cfg!(target_os = "macos"));
        assert_eq!(Cyberpunk2077.executable_in(dir), dir.join(mac::PROGRAM));
        assert_eq!(Cyberpunk2077.installed_version(dir).as_deref(), Some("2.5.1.0"));
        assert!(Cyberpunk2077.parameters_in(dir).is_empty(), "-modded is for REDmods");
        assert!(Cyberpunk2077.port(dir).is_some());
        let files: Vec<PathBuf> = Cyberpunk2077.profile_files(dir).into_iter().map(|(_, f)| f).collect();
        assert_eq!(files, [dir.join("archive/Mac/mod/modlist.txt")]);

        let windows = tempfile::tempdir().unwrap();
        assert!(Cyberpunk2077.port(windows.path()).is_none());
        assert_eq!(Cyberpunk2077.parameters_in(windows.path()), ["-modded"]);
    }

    /// The archive order goes where the Mac version reads it, and nothing of
    /// REDmod's is made.
    #[test]
    fn after_deploy_on_the_mac_writes_the_archive_modlist() {
        let game = mac::tests::mac_game("2.5.1");
        let archives = game.path().join("archive/Mac/mod");
        fs::create_dir_all(&archives).unwrap();
        for name in ["a.archive", "b.archive"] {
            fs::write(archives.join(name), "").unwrap();
        }
        let order = json!({ "fbLoadOrders": [{ "id": "cyberpunk2077-archive", "entries": [{ "id": "b.archive" }, { "id": "a.archive" }] }] });
        let ctx = DeployContext { collection_load_order: Some(&order), ..DeployContext::simple(game.path(), &[], game.path()) };
        Cyberpunk2077.after_deploy(&ctx).unwrap();
        assert_eq!(fs::read_to_string(archives.join("modlist.txt")).unwrap(), "b.archive\r\na.archive");
        for dir in ["V2077", "mods", "r6/cache/modded", "archive/pc"] {
            assert!(!game.path().join(dir).exists(), "{dir}");
        }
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

    /// A synced deployment leaves the archive modlist to the load order API.
    #[test]
    fn after_a_synced_deploy_the_archive_modlist_is_left_alone() {
        let game = tempfile::tempdir().unwrap();
        let archive_dir = game.path().join("archive/pc/mod");
        fs::create_dir_all(&archive_dir).unwrap();
        fs::write(archive_dir.join("modlist.txt"), "b.archive\r\na.archive").unwrap();
        let orders = crate::load_order::StoredOrders::new();
        let ctx = DeployContext { load_orders: Some(&orders), ..DeployContext::simple(game.path(), &[], game.path()) };
        Cyberpunk2077.after_deploy(&ctx).unwrap();
        assert_eq!(fs::read_to_string(archive_dir.join("modlist.txt")).unwrap(), "b.archive\r\na.archive");
        assert_eq!(Cyberpunk2077.load_orders().len(), 2);
    }
}
