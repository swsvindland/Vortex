//! Unreal Engine games that load `.pak` mods from `Content/Paks/~mods`
//! alphabetically: Code Vein, Bloodstained: Ritual of the Night and Spyro
//! Reignited Trilogy. Their upstream extensions are the same code with a
//! different game id, store ids, mods folder and wording (`index.ts`,
//! `loadOrder.ts`, `util.ts`): one `.pak` installer, and a load order that
//! deploys each mod into its own `<prefix>-<mod id>` folder.

use std::path::Path;
use std::sync::Arc;

use anyhow::Result;

use crate::gamestore::{Store, StoreIds};
use crate::install::{InstallContext, Installer, Instruction, Supported, paths};
use crate::load_order::prefix::{PrefixOrder, prefixed_folder};
use crate::load_order::{LoadOrderProvider, StoredOrders};
use crate::state::ModEntry;

use super::{GameSupport, ModType};

/// What tells the games apart.
pub struct PakGameDef {
    pub id: &'static str,
    pub name: &'static str,
    pub store_ids: StoreIds,
    pub executable: &'static str,
    pub required_files: &'static [&'static str],
    /// `modsRelPath()`, `/`-separated.
    pub mods_path: &'static str,
    pub environment: &'static [(&'static str, &'static str)],
    /// The installer's id (`<game>-mod`).
    pub installer_id: &'static str,
    pub instructions: &'static str,
    /// Epic copies start through the Epic launcher (`requiresLauncher`).
    pub epic_launcher: bool,
    /// The version comes from this exe's product version (`getGameVersion`).
    pub version_exe: Option<&'static str>,
}

pub struct PakGame(pub &'static PakGameDef);

/// Prefix letters count in base 25 in these extensions (`makePrefix`).
const PREFIX_BASE: usize = 25;

impl GameSupport for PakGame {
    fn id(&self) -> &'static str {
        self.0.id
    }
    fn name(&self) -> &'static str {
        self.0.name
    }
    fn nexus_domain(&self) -> &'static str {
        self.0.id
    }
    fn store_ids(&self) -> StoreIds {
        self.0.store_ids.clone()
    }
    fn required_files(&self) -> &'static [&'static str] {
        self.0.required_files
    }
    fn executable(&self) -> &'static str {
        self.0.executable
    }
    fn mod_path(&self) -> &'static str {
        self.0.mods_path
    }
    fn environment(&self) -> &'static [(&'static str, &'static str)] {
        self.0.environment
    }
    fn requires_launcher(&self, store: &Store) -> bool {
        self.0.epic_launcher && *store == Store::Epic
    }
    fn installed_version(&self, game_dir: &Path) -> Option<String> {
        crate::games::exe_product_version(&game_dir.join(self.0.version_exe.unwrap_or(self.0.executable)))
    }
    fn installers(&self) -> Vec<Arc<dyn Installer>> {
        vec![Arc::new(PakInstaller { id: self.0.installer_id })]
    }
    fn mod_types(&self) -> Vec<ModType> {
        Vec::new()
    }
    fn load_orders(&self) -> Vec<Arc<dyn LoadOrderProvider>> {
        vec![Arc::new(PrefixOrder { instructions: self.0.instructions, excluded_types: &[] })]
    }
    /// `mergeMods: toLOPrefix`.
    fn mod_folder(&self, m: &ModEntry, orders: &StoredOrders) -> Option<String> {
        Some(prefixed_folder(m, orders, PREFIX_BASE))
    }
}

/// `<game>-mod` (priority 25): archives with a `.pak` that aren't FOMODs;
/// the files next to and below the first pak, from the pak's folder.
struct PakInstaller {
    id: &'static str,
}

fn is_pak(f: &str) -> bool {
    paths::extension_lower(f) == "pak"
}

impl Installer for PakInstaller {
    fn id(&self) -> &str {
        self.id
    }
    fn priority(&self) -> i32 {
        25
    }
    fn test(&self, files: &[String], _ctx: &InstallContext) -> Result<Supported> {
        let fomod = files.iter().any(|f| {
            paths::file_name(f).eq_ignore_ascii_case("moduleconfig.xml")
                && paths::file_name(paths::parent(f)).eq_ignore_ascii_case("fomod")
        });
        Ok(if files.iter().any(|f| is_pak(f)) && !fomod { Supported::yes() } else { Supported::no() })
    }
    fn install(&self, files: &[String], _ctx: &InstallContext) -> Result<Vec<Instruction>> {
        let Some(pak) = files.iter().find(|f| is_pak(f)) else { return Ok(Vec::new()) };
        let root = paths::parent(pak);
        let strip = pak.len() - paths::file_name(pak).len();
        Ok(files
            .iter()
            .filter(|f| !paths::is_dir(f) && paths::starts_with_ci(f, root))
            .map(|f| Instruction::Copy { source: f.clone(), destination: f[strip..].to_string() })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn run(files: &[&str]) -> Option<Vec<String>> {
        let files: Vec<String> = files.iter().map(|s| s.to_string()).collect();
        let dir = PathBuf::from("C:/nowhere");
        let ctx = InstallContext {
            game_id: "codevein",
            game_dir: &dir,
            extracted: &dir,
            archive_name: "x.zip",
            mod_name: "x",
            choices: None,
            unattended: true,
            prompt: None,
        };
        let installer = PakInstaller { id: "codevein-mod" };
        if !installer.test(&files, &ctx).unwrap().supported {
            return None;
        }
        Some(
            installer
                .install(&files, &ctx)
                .unwrap()
                .into_iter()
                .filter_map(|i| match i {
                    Instruction::Copy { destination, .. } => Some(destination),
                    _ => None,
                })
                .collect(),
        )
    }

    #[test]
    fn paks_install_from_their_folder() {
        assert_eq!(run(&["Mod/Paks/", "Mod/Paks/x_P.pak", "Mod/Paks/sub/y.sig", "Mod/readme.txt"]).unwrap(), ["x_P.pak", "sub/y.sig"]);
        assert_eq!(run(&["x_P.pak", "readme.txt"]).unwrap(), ["x_P.pak", "readme.txt"]);
        assert!(run(&["readme.txt"]).is_none());
        assert!(run(&["fomod/ModuleConfig.xml", "a/x.pak"]).is_none(), "FOMODs go to the FOMOD installer");
    }

    #[test]
    fn each_mod_deploys_into_its_prefixed_folder() {
        let game = PakGame(&super::super::codevein::DEF);
        let mut orders = StoredOrders::new();
        orders.insert(
            "default".into(),
            vec![crate::load_order::LoadOrderEntry::new("b", "b"), crate::load_order::LoadOrderEntry::new("a", "a")],
        );
        assert_eq!(game.mod_folder(&ModEntry::new_for_test("a"), &orders).as_deref(), Some("AAB-a"));
        assert_eq!(game.mod_folder(&ModEntry::new_for_test("b"), &orders).as_deref(), Some("AAA-b"));
        assert_eq!(game.mod_folder(&ModEntry::new_for_test("new"), &orders).as_deref(), Some("ZZZZ-new"));
        assert_eq!(super::super::mod_root(&game, Path::new("G")), Path::new("G").join("CodeVein/content/paks/~mods"));
    }
}
