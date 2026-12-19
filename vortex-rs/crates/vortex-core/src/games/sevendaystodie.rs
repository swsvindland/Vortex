//! 7 Days to Die (port of `game-7daystodie`, v1.1.1): modlets (a
//! `ModInfo.xml` each) in `Mods`, each deployed into `<prefix>-<mod id>`
//! because the game loads them alphabetically, and root mods (BepInEx)
//! into the game folder.
//!
//! Not ported: the User Data Folder (UDF). Upstream asks for one when the
//! game is first managed, writes `-UserDataFolder` into
//! `%APPDATA%\7DaysToDie\launchersettings.json` and deploys modlets to
//! `<UDF>/Mods`; here they deploy to the game folder's `Mods`, upstream's
//! path when no UDF is set. The prefix offset actions ("Prefix Offset
//! Assign" / "Prefix Offset Reset") are missing too: the offset is 0.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, anyhow};

use super::{GameSupport, ModType};
use crate::gamestore::{Store, StoreIds};
use crate::install::{InstallContext, Installer, Instruction, Supported, paths};
use crate::load_order::prefix::{PrefixOrder, prefixed_folder};
use crate::load_order::{LoadOrderContext, LoadOrderEntry, LoadOrderProvider, StoredOrders};
use crate::state::ModEntry;

pub const GAME_ID: &str = "7daystodie";
const STEAM_ID: &str = "251570";
const MOD_INFO: &str = "modinfo.xml";
pub const MOD_TYPE_ROOT: &str = "7dtd-root-mod";
const ROOT_MOD_CANDIDATES: &[&str] = &["bepinex"];
/// 7 Days to Die counts prefixes in base 26 (`util.ts` `makePrefix`).
const PREFIX_BASE: usize = 26;

pub struct SevenDaysToDie;

fn game_root(game_dir: &Path) -> PathBuf {
    game_dir.to_path_buf()
}

impl GameSupport for SevenDaysToDie {
    fn id(&self) -> &'static str {
        GAME_ID
    }
    fn name(&self) -> &'static str {
        "7 Days to Die"
    }
    fn nexus_domain(&self) -> &'static str {
        GAME_ID
    }
    fn store_ids(&self) -> StoreIds {
        StoreIds { steam_app_id: Some(STEAM_ID), gog_id: None, epic_app_name: None }
    }
    /// Upstream requires no file; the port wants the executable so a
    /// folder picked by hand is checked.
    fn required_files(&self) -> &'static [&'static str] {
        &["7DaysToDie.exe"]
    }
    fn executable(&self) -> &'static str {
        "7DaysToDie.exe"
    }
    fn mod_path(&self) -> &'static str {
        "Mods"
    }
    fn environment(&self) -> &'static [(&'static str, &'static str)] {
        &[("SteamAPPId", STEAM_ID)]
    }
    /// Upstream starts it through Steam when `steamclient64.dll` is in the
    /// game folder, which is a Steam copy.
    fn requires_launcher(&self, store: &Store) -> bool {
        *store == Store::Steam
    }
    fn installers(&self) -> Vec<Arc<dyn Installer>> {
        vec![Arc::new(RootModInstaller), Arc::new(ModletInstaller)]
    }
    fn mod_types(&self) -> Vec<ModType> {
        vec![ModType { id: MOD_TYPE_ROOT, priority: 20, target: game_root, test: Some(is_root_mod) }]
    }
    fn load_orders(&self) -> Vec<Arc<dyn LoadOrderProvider>> {
        vec![Arc::new(ModletOrder)]
    }
    /// `toLOPrefix`; root mods merge into the game folder.
    fn mod_folder(&self, m: &ModEntry, orders: &StoredOrders) -> Option<String> {
        (m.mod_type != MOD_TYPE_ROOT).then(|| prefixed_folder(m, orders, PREFIX_BASE))
    }
}

/// The index of the first path segment that is a root mod folder.
fn root_segment(f: &str) -> Option<usize> {
    f.split('/').position(|seg| ROOT_MOD_CANDIDATES.contains(&seg.to_lowercase().as_str()))
}

fn is_root_mod(instructions: &[Instruction]) -> bool {
    instructions.iter().any(|i| matches!(i, Instruction::Copy { destination, .. } if root_segment(destination).is_some()))
}

/// `7dtd-root-mod` (20): archives with a `BepInEx` folder, from that folder on.
struct RootModInstaller;

impl Installer for RootModInstaller {
    fn id(&self) -> &str {
        MOD_TYPE_ROOT
    }
    fn priority(&self) -> i32 {
        20
    }
    fn test(&self, files: &[String], _ctx: &InstallContext) -> Result<Supported> {
        Ok(if files.iter().any(|f| root_segment(f).is_some()) { Supported::yes() } else { Supported::no() })
    }
    fn install(&self, files: &[String], _ctx: &InstallContext) -> Result<Vec<Instruction>> {
        let depth = files.iter().find_map(|f| root_segment(f)).unwrap_or(0);
        Ok(files
            .iter()
            .filter(|f| !paths::is_dir(f))
            .map(|f| Instruction::Copy { source: f.clone(), destination: f.split('/').skip(depth).collect::<Vec<_>>().join("/") })
            .collect())
    }
}

/// `getModName`: the name `ModInfo.xml` gives (`DisplayName`, `ModInfo/Name`
/// or `Name`, as a `value` attribute).
fn modlet_name(xml: &str) -> Option<String> {
    let doc = roxmltree::Document::parse(xml.trim_start_matches('\u{feff}')).ok()?;
    let root = doc.root_element();
    let value = |parent: roxmltree::Node, name: &str| {
        parent.children().find(|c| c.has_tag_name(name)).and_then(|c| c.attribute("value")).map(String::from)
    };
    value(root, "DisplayName")
        .or_else(|| root.children().find(|c| c.has_tag_name("ModInfo")).and_then(|m| value(m, "Name")))
        .or_else(|| value(root, "Name"))
}

/// `7dtd-mod` (25): the folder holding `ModInfo.xml`, whose name must read.
struct ModletInstaller;

impl Installer for ModletInstaller {
    fn id(&self) -> &str {
        "7dtd-mod"
    }
    fn priority(&self) -> i32 {
        25
    }
    fn test(&self, files: &[String], _ctx: &InstallContext) -> Result<Supported> {
        let found = files.iter().any(|f| !paths::is_dir(f) && paths::file_name(f).eq_ignore_ascii_case(MOD_INFO));
        Ok(if found { Supported::yes() } else { Supported::no() })
    }
    fn install(&self, files: &[String], ctx: &InstallContext) -> Result<Vec<Instruction>> {
        let info = files
            .iter()
            .find(|f| !paths::is_dir(f) && paths::file_name(f).eq_ignore_ascii_case(MOD_INFO))
            .ok_or_else(|| anyhow!("no {MOD_INFO}"))?;
        let xml = std::fs::read_to_string(ctx.extracted.join(info)).context("Failed to parse ModInfo.xml file")?;
        modlet_name(&xml).ok_or_else(|| anyhow!("Failed to parse ModInfo.xml file"))?;
        let root = paths::parent(info);
        Ok(files
            .iter()
            .filter(|f| !paths::is_dir(f) && paths::starts_with_ci(f, root))
            .map(|f| Instruction::Copy { source: f.clone(), destination: f[root.len()..].to_string() })
            .collect())
    }
}

/// The enabled modlets in the profile's order (`loadOrder.ts`).
struct ModletOrder;

const INSTRUCTIONS: &str = "Current Prefix Offset: AAA\n\n7 Days to Die loads mods in alphabetic order so Vortex prefixes \
                            the directory names with \"AAA, AAB, AAC, ...\" to ensure they load in the order you set here.";

impl LoadOrderProvider for ModletOrder {
    fn toggleable_entries(&self) -> bool {
        false
    }
    fn usage_instructions(&self) -> &'static str {
        INSTRUCTIONS
    }
    fn orders_deployment(&self) -> bool {
        true
    }
    fn read_before_deploy(&self) -> bool {
        true
    }
    fn deserialize(&self, ctx: &LoadOrderContext) -> Result<Vec<LoadOrderEntry>> {
        PrefixOrder { instructions: INSTRUCTIONS, excluded_types: &[MOD_TYPE_ROOT] }.deserialize(ctx)
    }
    /// Upstream writes `%APPDATA%\7DaysToDie\<profile>_loadOrder.json`, which
    /// the game doesn't read; the port keeps the order in the profile.
    fn serialize(&self, _ctx: &LoadOrderContext, _order: &[LoadOrderEntry], _prev: &[LoadOrderEntry]) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};
    use std::fs;

    use super::*;
    use crate::games::xcom2::tests::{copies, ctx, install};
    use crate::load_order::DEFAULT_LOAD_ORDER_ID;

    #[test]
    fn modlets_and_root_mods_install() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join("Pack/Cool")).unwrap();
        fs::write(tmp.path().join("Pack/Cool/ModInfo.xml"), r#"<xml><ModInfo><Name value="Cool Mod"/></ModInfo></xml>"#).unwrap();
        let out = install(&ModletInstaller, GAME_ID, tmp.path(), &["Pack/", "Pack/Cool/ModInfo.xml", "Pack/Cool/Config/items.xml", "Pack/readme.txt"]).unwrap();
        assert_eq!(copies(&out), ["ModInfo.xml", "Config/items.xml"]);

        let out = install(&RootModInstaller, GAME_ID, tmp.path(), &["Zip/BepInEx/plugins/x.dll", "Zip/winhttp.dll"]).unwrap();
        assert_eq!(copies(&out), ["BepInEx/plugins/x.dll", "winhttp.dll"]);
        assert!(is_root_mod(&out));
        assert!(install(&RootModInstaller, GAME_ID, tmp.path(), &["Cool/ModInfo.xml"]).is_none());

        assert_eq!(modlet_name(r#"<xml><DisplayName value="Shown"/><Name value="N"/></xml>"#).as_deref(), Some("Shown"));
        assert_eq!(modlet_name("<xml><Other/></xml>"), None);
    }

    #[test]
    fn modlets_deploy_into_prefixed_folders_root_mods_merge() {
        let mut mods = BTreeMap::new();
        for (id, kind) in [("a", ""), ("b", ""), ("bep", MOD_TYPE_ROOT)] {
            let mut m = ModEntry::new_for_test(id);
            m.mod_type = kind.into();
            mods.insert(id.to_string(), m);
        }
        let deployed = HashMap::new();
        let stored = vec![LoadOrderEntry::new("b", "b")];
        let order = ModletOrder.deserialize(&ctx(Path::new("nowhere"), &mods, Some(&stored), &deployed)).unwrap();
        assert_eq!(order.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["b", "a"]);
        let orders: StoredOrders = [(DEFAULT_LOAD_ORDER_ID.to_string(), order)].into();
        assert_eq!(SevenDaysToDie.mod_folder(&mods["a"], &orders).as_deref(), Some("AAB-a"));
        assert_eq!(SevenDaysToDie.mod_folder(&mods["bep"], &orders), None);
    }
}
