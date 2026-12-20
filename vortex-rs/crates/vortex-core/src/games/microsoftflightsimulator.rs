//! Microsoft Flight Simulator (port of `game-microsoftflightsimulator`,
//! v1.0.3): packages deploy into the `Community` folder of the packages
//! path (`UserCfg.opt`'s `InstalledPackagesPath`, else `<LocalCache>/Packages`),
//! each into `<prefix>-<mod id>` so the load order page of the older API
//! (`registerLoadOrderPage`) decides which package loads last.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::Result;
use serde_json::json;

use super::conanexiles::StopPatternInstaller;
use super::generic::UserDirs;
use super::{GameSupport, ModType};
use crate::gamestore::StoreIds;
use crate::install::{InstallContext, Installer, Instruction, Supported, paths};
use crate::load_order::prefix::{PrefixOrder, make_prefix};
use crate::load_order::{DEFAULT_LOAD_ORDER_ID, LoadOrderContext, LoadOrderEntry, LoadOrderProvider, StoredOrders};
use crate::state::ModEntry;

pub const GAME_ID: &str = "microsoftflightsimulator";
const MS_APPID: &str = "Microsoft.FlightSimulator";
const PACKAGE_ID: &str = "8wekyb3d8bbwe";
const STEAM_APPID: &str = "1250410";
const EXE_NAME: &str = "FlightSimulator.exe";
pub const MOD_TYPE_PACK: &str = "msfs-pack";

/// The game's `LocalCache` (`findLocalCache`): the Store app's, the
/// dashboard's, or the Steam copy's under `%APPDATA%`; `VORTEX_RS_GAME_LOCAL`
/// stands in for it.
fn local_cache(game_dir: &Path) -> Option<PathBuf> {
    if let Some(dir) = super::gamebryo::local_override() {
        return Some(dir);
    }
    let dirs = UserDirs::of(game_dir);
    let local = &dirs.local_app_data;
    let candidates = [
        local.join("Packages").join(format!("{MS_APPID}_{PACKAGE_ID}")).join("LocalCache"),
        local.join("Packages").join(format!("Microsoft.FlightDashboard_{PACKAGE_ID}")).join("LocalCache"),
        dirs.app_data.join("Microsoft Flight Simulator"),
    ];
    candidates.into_iter().find(|c| c.exists())
}

/// `parseOPTObject`: `name value` lines and `{name ... }` blocks.
fn parse_opt(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut depth = 0usize;
    for line in text.split('\n').map(|l| l.trim_start().trim_end_matches('\r')) {
        if line.is_empty() {
            continue;
        } else if line.starts_with('{') {
            depth += 1;
        } else if line == "}" {
            depth = depth.saturating_sub(1);
        } else if depth == 0 {
            let (name, value) = line.split_once(' ').unwrap_or((line, ""));
            let value = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')).unwrap_or(value);
            out.insert(name.to_string(), value.to_string());
        }
    }
    out
}

/// `getPackagesPath`.
fn packages_path_in(local_cache: &Path, game_dir: &Path) -> PathBuf {
    let roaming = UserDirs::of(game_dir).app_data.join("Microsoft Flight Simulator");
    let cfg = std::fs::read_to_string(local_cache.join("UserCfg.opt"))
        .ok()
        .or_else(|| std::fs::read_to_string(roaming.join("UserCfg.opt")).ok());
    match cfg.map(|c| parse_opt(&c)).and_then(|c| c.get("InstalledPackagesPath").cloned()) {
        Some(p) => crate::runtime::host_path(game_dir, &p),
        None => local_cache.join("Packages"),
    }
}

fn packages_path(game_dir: &Path) -> Option<PathBuf> {
    local_cache(game_dir).map(|c| packages_path_in(&c, game_dir))
}

/// `findModPath`: `<packages>/Community` (the game folder's when the
/// packages path is unknown, so nothing deploys outside a game).
fn community_dir(game_dir: &Path) -> PathBuf {
    packages_path(game_dir).map(|p| p.join("Community")).unwrap_or_else(|| game_dir.join("Community"))
}

pub struct FlightSimulator;

impl GameSupport for FlightSimulator {
    fn id(&self) -> &'static str {
        GAME_ID
    }
    fn name(&self) -> &'static str {
        "Microsoft Flight Simulator"
    }
    fn nexus_domain(&self) -> &'static str {
        GAME_ID
    }
    fn store_ids(&self) -> StoreIds {
        StoreIds { steam_app_id: Some(STEAM_APPID), gog_id: None, epic_app_name: None }
    }
    fn required_files(&self) -> &'static [&'static str] {
        &[EXE_NAME]
    }
    fn executable(&self) -> &'static str {
        EXE_NAME
    }
    fn environment(&self) -> &'static [(&'static str, &'static str)] {
        &[("SteamAPPId", STEAM_APPID)]
    }
    /// Upstream finds `MS_APPID` too and starts Microsoft Store copies
    /// through the Xbox app (their files can't be run directly).
    fn xbox(&self) -> Option<crate::gamestore::XboxId> {
        Some(crate::gamestore::XboxId { app_id: "Microsoft.FlightSimulator", exec_name: "App" })
    }
    fn requires_launcher(&self, store: &crate::gamestore::Store) -> bool {
        *store == crate::gamestore::Store::Xbox
    }
    fn installers(&self) -> Vec<Arc<dyn Installer>> {
        vec![
            Arc::new(PackInstaller),
            Arc::new(ReplacerInstaller),
            Arc::new(StopPatternInstaller::new("msfs-stop-patterns", "manifest.json")),
        ]
    }
    fn mod_types(&self) -> Vec<ModType> {
        vec![
            ModType { id: "", priority: 100, target: community_dir, test: None },
            ModType { id: MOD_TYPE_PACK, priority: 100, target: community_dir, test: None },
        ]
    }
    fn load_orders(&self) -> Vec<Arc<dyn LoadOrderProvider>> {
        vec![Arc::new(PackageOrder)]
    }
    /// `makeModDeployedName`: packages (the default type) deploy into
    /// `<prefix>-<mod id>`, `ZZZ-<mod id>` when not ordered; packs merge.
    fn mod_folder(&self, m: &ModEntry, orders: &StoredOrders) -> Option<String> {
        if !m.mod_type.is_empty() {
            return None;
        }
        let pos = orders.get(DEFAULT_LOAD_ORDER_ID).and_then(|o| o.iter().position(|e| e.id == m.id));
        Some(match pos {
            Some(pos) => format!("{}-{}", make_prefix(pos, 25), m.id),
            None => format!("ZZZ-{}", m.id),
        })
    }
}

fn is_manifest(f: &str) -> bool {
    !paths::is_dir(f) && paths::file_name(f).eq_ignore_ascii_case("manifest.json")
}

/// `msfs-pack` (20): several packages in one archive, deployed as they are.
struct PackInstaller;

impl Installer for PackInstaller {
    fn id(&self) -> &str {
        "msfs-pack"
    }
    fn priority(&self) -> i32 {
        20
    }
    fn test(&self, files: &[String], _ctx: &InstallContext) -> Result<Supported> {
        Ok(if files.iter().filter(|f| is_manifest(f)).count() > 1 { Supported::yes() } else { Supported::no() })
    }
    fn install(&self, files: &[String], _ctx: &InstallContext) -> Result<Vec<Instruction>> {
        let segments = |f: &str| f.split('/').count();
        let depth = files.iter().filter(|f| is_manifest(f)).map(|f| segments(f)).min().unwrap_or(0).saturating_sub(2);
        let mut out = vec![Instruction::SetModType(MOD_TYPE_PACK.into())];
        out.extend(files.iter().filter(|f| !paths::is_dir(f)).map(|f| Instruction::Copy {
            source: f.clone(),
            destination: f.split('/').skip(depth).collect::<Vec<_>>().join("/"),
        }));
        Ok(out)
    }
}

/// Official content by upper-cased file name: `(type, item, path in item)`
/// (upstream builds it in `setup`).
type OfficialFiles = HashMap<String, Vec<(String, String, String)>>;

static OFFICIAL: Mutex<Option<(PathBuf, Arc<OfficialFiles>)>> = Mutex::new(None);

fn official_files(packages: &Path) -> Arc<OfficialFiles> {
    let mut cache = OFFICIAL.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((p, files)) = cache.as_ref()
        && p == packages
    {
        return files.clone();
    }
    let mut map = OfficialFiles::new();
    let official = ["OneStore", "Steam"].map(|s| packages.join("Official").join(s)).into_iter().find(|p| p.is_dir());
    for item in official.and_then(|o| std::fs::read_dir(o).ok()).into_iter().flatten().filter_map(|e| e.ok()) {
        let name = item.file_name().to_string_lossy().to_string();
        let mut parts = name.splitn(3, '-');
        let (Some("asobo"), Some(kind), Some(id)) = (parts.next(), parts.next(), parts.next()) else { continue };
        for f in walkdir::WalkDir::new(item.path()).into_iter().filter_map(|e| e.ok()).filter(|e| e.file_type().is_file()) {
            let rel = f.path().strip_prefix(item.path()).unwrap_or(f.path()).to_string_lossy().replace('\\', "/");
            map.entry(f.file_name().to_string_lossy().to_uppercase()).or_default().push((kind.into(), id.into(), rel));
        }
    }
    let files = Arc::new(map);
    *cache = Some((packages.to_path_buf(), files.clone()));
    files
}

/// `msfs-replacer` (25): archives without a `manifest.json` or
/// `layout.json`, meant to replace official content: each file goes where
/// the official item it matches has it, with a `layout.json`.
struct ReplacerInstaller;

impl Installer for ReplacerInstaller {
    fn id(&self) -> &str {
        "msfs-replacer"
    }
    fn priority(&self) -> i32 {
        25
    }
    fn test(&self, files: &[String], _ctx: &InstallContext) -> Result<Supported> {
        let packaged = files.iter().any(|f| ["manifest.json", "layout.json"].contains(&paths::file_name(f).to_lowercase().as_str()));
        Ok(if packaged { Supported::no() } else { Supported::yes() })
    }
    fn install(&self, files: &[String], ctx: &InstallContext) -> Result<Vec<Instruction>> {
        let official = packages_path(ctx.game_dir).map(|p| official_files(&p)).unwrap_or_default();
        Ok(replace(files, ctx.extracted, &official))
    }
}

fn replace(files: &[String], extracted: &Path, official: &OfficialFiles) -> Vec<Instruction> {
    let files: Vec<&String> = files.iter().filter(|f| !paths::is_dir(f)).collect();
    // The official items every matching file is in.
    let mut targets: Option<Vec<(String, String)>> = None;
    for f in &files {
        let Some(matches) = official.get(&paths::file_name(f).to_uppercase()) else { continue };
        let ids: Vec<(String, String)> = matches.iter().map(|(t, i, _)| (t.clone(), i.clone())).collect();
        targets = Some(match targets {
            None => ids,
            Some(prev) => prev.into_iter().filter(|t| ids.contains(t)).collect(),
        });
    }
    let Some((kind, item)) = targets.and_then(|t| t.into_iter().next()) else {
        let mut out = vec![Instruction::Error {
            message: "Mod structure not recognized, this mod will probably not work correctly. This can happen - for \
                      example - if you try to install livery replacements for an aircraft not included in your edition of the game."
                .into(),
            fatal: false,
        }];
        out.extend(files.iter().map(|f| Instruction::Copy { source: f.to_string(), destination: f.to_string() }));
        return out;
    };
    // Upstream asks which item when several match; the port takes the first.
    let target_of = |f: &str| {
        official
            .get(&paths::file_name(f).to_uppercase())
            .and_then(|m| m.iter().find(|(t, i, _)| *t == kind && *i == item))
            .map_or_else(|| f.to_string(), |(_, _, rel)| rel.clone())
    };
    let mut out = Vec::new();
    let mut layout = Vec::new();
    for f in &files {
        let destination = target_of(f);
        let meta = std::fs::metadata(extracted.join(f.as_str())).ok();
        let mtime = meta.as_ref().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
        let date = mtime.map_or(0, |d| d.as_millis() as u64 * 10_000 + 116_444_736_000_000_000);
        layout.push(json!({ "path": destination, "size": meta.map_or(0, |m| m.len()), "date": date }));
        out.push(Instruction::Copy { source: f.to_string(), destination });
    }
    out.push(Instruction::GenerateFile {
        destination: "layout.json".into(),
        data: serde_json::to_vec_pretty(&json!({ "content": layout })).unwrap_or_default(),
    });
    out
}

/// The enabled packages (default type) in the order kept for the profile;
/// the game reads no file, the folder names carry the order.
struct PackageOrder;

const INSTRUCTIONS: &str = "If you have multiple mods replacing the same content (e.g. engine settings for a plane, in \
                            contrast to stuff like liveries that you can select in-game) only the one loaded last here will take effect.";

impl LoadOrderProvider for PackageOrder {
    fn toggleable_entries(&self) -> bool {
        false
    }
    fn usage_instructions(&self) -> &'static str {
        INSTRUCTIONS
    }
    /// A change needs a deployment (upstream's callback flags one).
    fn orders_deployment(&self) -> bool {
        true
    }
    fn read_before_deploy(&self) -> bool {
        true
    }
    fn deserialize(&self, ctx: &LoadOrderContext) -> Result<Vec<LoadOrderEntry>> {
        PrefixOrder { instructions: INSTRUCTIONS, excluded_types: &[MOD_TYPE_PACK] }.deserialize(ctx)
    }
    fn serialize(&self, _ctx: &LoadOrderContext, _order: &[LoadOrderEntry], _prev: &[LoadOrderEntry]) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::games::xcom2::tests::{copies, install};

    #[test]
    fn the_packages_path_comes_from_usercfg() {
        let opt = "{Graphics\n\tVersion 1.1\n}\nInstalledPackagesPath \"D:\\MSFS\\Packages\"\n";
        assert_eq!(parse_opt(opt).get("InstalledPackagesPath").map(String::as_str), Some("D:\\MSFS\\Packages"));
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("UserCfg.opt"), "Version 1\n").unwrap();
        assert_eq!(packages_path_in(tmp.path(), tmp.path()), tmp.path().join("Packages"));
    }

    #[test]
    fn packages_install_by_manifest() {
        let dir = Path::new("nowhere");
        let stop = StopPatternInstaller::new("msfs-stop-patterns", "manifest.json");
        let out = install(&stop, GAME_ID, dir, &["Zip/Plane/manifest.json", "Zip/Plane/SimObjects/a.cfg"]).unwrap();
        assert_eq!(copies(&out), ["manifest.json", "SimObjects/a.cfg"]);
        let out = install(&PackInstaller, GAME_ID, dir, &["Zip/A/manifest.json", "Zip/B/manifest.json", "Zip/B/x.cfg"]).unwrap();
        assert_eq!(copies(&out), ["A/manifest.json", "B/manifest.json", "B/x.cfg"]);
        assert_eq!(out[0], Instruction::SetModType(MOD_TYPE_PACK.into()));
        assert!(install(&ReplacerInstaller, GAME_ID, dir, &["Zip/A/manifest.json"]).is_none());
    }

    #[test]
    fn replacers_go_where_the_official_files_are() {
        let mut official = OfficialFiles::new();
        official.insert("TEXTURE.DDS".into(), vec![("aircraft".into(), "c172".into(), "SimObjects/Airplanes/C172/texture/TEXTURE.dds".into())]);
        let files = vec!["texture.dds".to_string()];
        let out = replace(&files, Path::new("nowhere"), &official);
        assert_eq!(copies(&out), ["SimObjects/Airplanes/C172/texture/TEXTURE.dds"]);
        assert!(matches!(&out[1], Instruction::GenerateFile { destination, .. } if destination == "layout.json"));
        let out = replace(&["other.dds".to_string()], Path::new("nowhere"), &official);
        assert!(matches!(out[0], Instruction::Error { fatal: false, .. }));
    }

    #[test]
    fn packages_deploy_into_prefixed_folders() {
        let mut orders = StoredOrders::new();
        orders.insert(DEFAULT_LOAD_ORDER_ID.into(), vec![LoadOrderEntry::new("b", "b"), LoadOrderEntry::new("a", "a")]);
        let a = ModEntry::new_for_test("a");
        assert_eq!(FlightSimulator.mod_folder(&a, &orders).as_deref(), Some("AAB-a"));
        assert_eq!(FlightSimulator.mod_folder(&ModEntry::new_for_test("c"), &orders).as_deref(), Some("ZZZ-c"));
        let mut pack = ModEntry::new_for_test("p");
        pack.mod_type = MOD_TYPE_PACK.into();
        assert_eq!(FlightSimulator.mod_folder(&pack, &orders), None);
    }
}
