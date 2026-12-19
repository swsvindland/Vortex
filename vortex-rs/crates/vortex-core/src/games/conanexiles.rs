//! Conan Exiles (port of `game-conanexiles`, v1.0.0): `.pak` mods in
//! `ConanSandbox/Mods`, and the load order page of the older API
//! (`registerLoadOrderPage`), whose callback writes `modlist.txt`: the
//! paks of each mod, in order, by their path in the staging folder.

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};
use regex::{Regex, RegexBuilder};

use super::{GameSupport, ModType};
use crate::gamestore::StoreIds;
use crate::install::{InstallContext, Installer, Instruction, Supported, paths};
use crate::load_order::prefix::PrefixOrder;
use crate::load_order::{LoadOrderContext, LoadOrderEntry, LoadOrderProvider};

pub const GAME_ID: &str = "conanexiles";
const STEAMAPP_ID: &str = "440900";
const MODS_PATH: &str = "ConanSandbox/Mods";

pub struct ConanExiles;

impl GameSupport for ConanExiles {
    fn id(&self) -> &'static str {
        GAME_ID
    }
    fn name(&self) -> &'static str {
        "Conan Exiles"
    }
    fn nexus_domain(&self) -> &'static str {
        GAME_ID
    }
    fn store_ids(&self) -> StoreIds {
        StoreIds { steam_app_id: Some(STEAMAPP_ID), gog_id: None, epic_app_name: None }
    }
    fn required_files(&self) -> &'static [&'static str] {
        &["ConanSandbox.exe"]
    }
    fn executable(&self) -> &'static str {
        "ConanSandbox/Binaries/Win64/ConanSandbox.exe"
    }
    fn mod_path(&self) -> &'static str {
        MODS_PATH
    }
    fn environment(&self) -> &'static [(&'static str, &'static str)] {
        &[("SteamAPPId", STEAMAPP_ID)]
    }
    fn installers(&self) -> Vec<Arc<dyn Installer>> {
        vec![Arc::new(StopPatternInstaller::new("conanexiles-stop-patterns", r"[^/]*\.pak$"))]
    }
    fn mod_types(&self) -> Vec<ModType> {
        Vec::new()
    }
    fn load_orders(&self) -> Vec<Arc<dyn LoadOrderProvider>> {
        vec![Arc::new(ModList)]
    }
}

/// The game's `stopPatterns` (`details.stopPattern`): the generic installer
/// takes the archive from the folder a pattern matches in. Runs just
/// before the generic installer, for archives a pattern matches.
pub(crate) struct StopPatternInstaller {
    id: &'static str,
    pattern: Regex,
}

impl StopPatternInstaller {
    /// `pattern` as upstream gives it, wrapped like `toWordExp`.
    pub(crate) fn new(id: &'static str, pattern: &str) -> Self {
        let pattern = RegexBuilder::new(&format!("(^|/){pattern}(/|$)")).case_insensitive(true).build().expect("valid stop pattern");
        StopPatternInstaller { id, pattern }
    }
}

impl Installer for StopPatternInstaller {
    fn id(&self) -> &str {
        self.id
    }
    fn priority(&self) -> i32 {
        99
    }
    fn test(&self, files: &[String], _ctx: &InstallContext) -> Result<Supported> {
        Ok(if files.iter().any(|f| self.pattern.is_match(f)) { Supported::yes() } else { Supported::no() })
    }
    fn install(&self, files: &[String], _ctx: &InstallContext) -> Result<Vec<Instruction>> {
        let prefix = super::gamebryo::find_path_prefix(files, std::slice::from_ref(&self.pattern));
        Ok(files
            .iter()
            .filter(|f| !paths::is_dir(f) && paths::starts_with_ci(f, &prefix))
            .map(|f| Instruction::Copy { source: f.clone(), destination: f[prefix.len()..].to_string() })
            .collect())
    }
}

/// The page lists every enabled mod; the order is kept for the profile.
struct ModList;

const INSTRUCTIONS: &str = "Please refer to mod descriptions from mod authors to determine the right order. \
                            If you can't find any suggestions for a mod, it probably doesn't matter.";

/// `writeLoadOrder`: the paks at the top of each mod's staging folder.
pub(crate) fn mod_list(staging: &Path, order: &[LoadOrderEntry]) -> Vec<String> {
    let mut paths = Vec::new();
    for entry in order {
        let dir = staging.join(&entry.id);
        let Ok(files) = std::fs::read_dir(&dir) else { continue };
        let mut names: Vec<String> = files
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| paths::extension_lower(n) == "pak")
            .collect();
        names.sort();
        paths.extend(names.into_iter().map(|n| dir.join(n).to_string_lossy().to_string()));
    }
    paths
}

impl LoadOrderProvider for ModList {
    fn toggleable_entries(&self) -> bool {
        false
    }
    fn usage_instructions(&self) -> &'static str {
        INSTRUCTIONS
    }
    /// The enabled mods, kept order first, new ones last.
    fn deserialize(&self, ctx: &LoadOrderContext) -> Result<Vec<LoadOrderEntry>> {
        PrefixOrder { instructions: INSTRUCTIONS, excluded_types: &[] }.deserialize(ctx)
    }
    fn serialize(&self, ctx: &LoadOrderContext, order: &[LoadOrderEntry], _prev: &[LoadOrderEntry]) -> Result<()> {
        let path = ctx.game_dir.join(MODS_PATH).join("modlist.txt");
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        super::xcom2::write_file_atomic(&path, mod_list(ctx.staging, order).join("\n").as_bytes()).context("Failed to write mod list")
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};
    use std::fs;

    use super::*;
    use crate::games::xcom2::tests::{copies, ctx, install};
    use crate::state::ModEntry;

    #[test]
    fn paks_install_from_their_folder() {
        let installer = StopPatternInstaller::new("conanexiles-stop-patterns", r"[^/]*\.pak$");
        let dir = Path::new("nowhere");
        let out = install(&installer, GAME_ID, dir, &["Mod/", "Mod/Paks/x.pak", "Mod/Paks/x.txt", "Mod/readme.txt"]).unwrap();
        assert_eq!(copies(&out), ["x.pak", "x.txt"]);
        assert!(install(&installer, GAME_ID, dir, &["readme.txt"]).is_none());
    }

    #[test]
    fn the_mod_list_names_the_staged_paks_in_order() {
        let tmp = tempfile::tempdir().unwrap();
        let (game, staging) = (tmp.path().join("game"), tmp.path().join("staging"));
        let mut mods = BTreeMap::new();
        for id in ["a", "b", "off"] {
            fs::create_dir_all(staging.join(id)).unwrap();
            fs::write(staging.join(id).join(format!("{id}.pak")), "").unwrap();
            let mut m = ModEntry::new_for_test(id);
            m.enabled = id != "off";
            mods.insert(id.to_string(), m);
        }
        let deployed = HashMap::new();
        let stored = vec![LoadOrderEntry::new("b", "b")];
        let mut c = ctx(&game, &mods, Some(&stored), &deployed);
        c.staging = &staging;
        let order = ModList.deserialize(&c).unwrap();
        assert_eq!(order.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["b", "a"]);
        ModList.serialize(&c, &order, &[]).unwrap();
        let list = fs::read_to_string(game.join("ConanSandbox/Mods/modlist.txt")).unwrap();
        let expected = [staging.join("b").join("b.pak"), staging.join("a").join("a.pak")]
            .map(|p| p.to_string_lossy().to_string())
            .join("\n");
        assert_eq!(list, expected);
    }
}
