//! Cyberpunk's two load orders on the load order API, as the Cyberpunk
//! extension registers them with Vortex 2.10 and later (`index.ts`,
//! `load_order.registration.ts`): "Archives" (`load_order.archive.ts`) and
//! "REDmods" (`load_order.ts`), which adopts the game's older single order.

use std::path::Path;

use anyhow::{Context, Result};
use serde_json::{Value, json};

use super::layouts::{REDMOD_BASEDIR, REDMOD_INFO_FILENAME};
use super::load_order::{
    ARCHIVE_LOAD_ORDER_ID, ARCHIVE_MODLIST_FILENAME, REDMOD_LOAD_ORDER_ID, WINDOWS_LINE_ENDING,
    archive_file_names_in, archive_load_order_from, mod_list_for, now_millis, read_lines, write_file_atomically,
};
use super::paths;
use crate::load_order::{
    ActionInput, ActionOutcome, ConflictWinner, LoadOrderAction, LoadOrderContext, LoadOrderEntry, LoadOrderProvider,
    StoredOrders,
};
use crate::state::ModEntry;

/// `ModAttributeKey.ModType` / `ModType.REDmod` / the REDmod infos the installer records.
const ATTR_MOD_TYPE: &str = "V2077_mod_attr_mod_type";
const MOD_TYPE_REDMOD: &str = "V2077_REDmod";
const ATTR_REDMOD_INFO_ARRAY: &str = "V2077_mod_attr_redmod_info_array";

const SORT_ALPHABETICALLY: &str = "sort-archives-alphabetically";

/// "Archives": the archives deployed to the archive mod folder, in the order
/// `modlist.txt` gives them.
pub struct ArchiveOrder;

fn archive_dir(game_dir: &Path) -> std::path::PathBuf {
    super::mac::archive_dir(game_dir)
}

/// `readArchiveLoadOrder` / `readDefaultArchiveLoadOrder`.
fn read_archive_order(ctx: &LoadOrderContext, use_mod_list: bool) -> Result<Vec<LoadOrderEntry>> {
    let dir = archive_dir(ctx.game_dir);
    let names = archive_file_names_in(&dir)?;
    let mod_list_path = dir.join(ARCHIVE_MODLIST_FILENAME);
    let mod_list = if use_mod_list {
        read_lines(&mod_list_path, true).with_context(|| format!("Couldn't read {}", mod_list_path.display()))?
    } else {
        None
    };
    Ok(archive_load_order_from(&names, mod_list.as_deref())
        .into_iter()
        .map(|name| {
            let mut entry = LoadOrderEntry::new(name.clone(), name.clone());
            entry.mod_id = ctx.deployed_by(&dir.join(&name)).map(String::from);
            entry
        })
        .collect())
}

/// `writeArchiveModList`: the modlist the order needs, or none for the
/// default (ascending) order.
pub(crate) fn write_archive_mod_list(game_dir: &Path, order: &[LoadOrderEntry]) -> Result<()> {
    let path = archive_dir(game_dir).join(ARCHIVE_MODLIST_FILENAME);
    let names: Vec<String> = order.iter().map(|e| e.id.clone()).collect();
    match mod_list_for(&names) {
        None => match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(e).with_context(|| format!("Couldn't remove {}", path.display()))
            }
            _ => Ok(()),
        },
        Some(list) => {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            write_file_atomically(&path, now_millis(), &list.join(WINDOWS_LINE_ENDING))
        }
    }
}

impl LoadOrderProvider for ArchiveOrder {
    fn id(&self) -> &'static str {
        ARCHIVE_LOAD_ORDER_ID
    }
    fn display_name(&self) -> Option<&'static str> {
        Some("Archives")
    }
    fn priority(&self) -> Option<i32> {
        Some(1)
    }
    fn conflict_winner(&self) -> Option<ConflictWinner> {
        Some(ConflictWinner::First)
    }
    fn usage_instructions(&self) -> &'static str {
        "The game loads archive mods alphabetically by file name, and that is what most setups need. You don't have \
         to change anything here unless you know two archives conflict and want a particular one to win.\n\n\
         If you do, drag the archives into the order you want them to load. When two archives change the same file, \
         the one higher in this list wins.\n\n\
         Every archive loads before every REDmod, whatever the order here, so an archive always beats a REDmod that \
         changes the same file.\n\n\
         The order is written to modlist.txt beside the archives once you move something away from the default \
         alphabetical order, and that file is removed again if you go back to it.\n\n\
         Only deployed archives are listed. A newly deployed archive, including one from a mod you enable again, goes \
         in at its alphabetical place, next to the archive it sorts beside."
    }
    fn deserialize(&self, ctx: &LoadOrderContext) -> Result<Vec<LoadOrderEntry>> {
        read_archive_order(ctx, true)
    }
    fn serialize(&self, ctx: &LoadOrderContext, order: &[LoadOrderEntry], _prev: &[LoadOrderEntry]) -> Result<()> {
        write_archive_mod_list(ctx.game_dir, order)
    }
    fn actions(&self) -> Vec<LoadOrderAction> {
        vec![LoadOrderAction {
            id: SORT_ALPHABETICALLY,
            label: "Sort Archives Alphabetically",
            icon: "arrow-down-a-z",
            input: ActionInput::Confirm {
                title: "Sort Archives Alphabetically",
                text: "This puts the archives back in alphabetical order, which is the order the game uses on its own, \
                       and removes modlist.txt beside the archives. The order you set here is lost.",
                ok: "Sort Alphabetically",
            },
        }]
    }
    fn run_action(&self, ctx: &LoadOrderContext, id: &str, _order: &[LoadOrderEntry], _path: Option<&Path>) -> Result<ActionOutcome> {
        anyhow::ensure!(id == SORT_ALPHABETICALLY, "unknown action {id}");
        let order = read_archive_order(ctx, false).context("Failed to sort archives")?;
        Ok(ActionOutcome { order: Some(order), ..Default::default() })
    }
}

/// "REDmods": every installed REDmod, enabled or not, in the order kept for
/// the profile; deployed by `redMod.exe` after each deployment.
pub struct RedmodOrder;

/// A REDmod one installed mod holds (`REDmodInfoForVortex`).
struct ModRedmod {
    name: String,
    version: String,
    /// `mods\<dir>`, as upstream records it.
    relative_path: String,
}

impl ModRedmod {
    fn dir_name(&self) -> String {
        paths::basename(&self.relative_path.replace('\\', "/")).trim_end_matches('/').to_string()
    }
}

/// The REDmods `m` installs: from the infos its installer recorded, else
/// from `mods/<dir>/info.json` in its staging folder (older installs).
fn redmods_of(m: &ModEntry, staging: &Path) -> Vec<ModRedmod> {
    let is_redmod = m.attributes.get(ATTR_MOD_TYPE).and_then(|v| v.get("data")).and_then(Value::as_str) == Some(MOD_TYPE_REDMOD);
    if let Some(Value::Array(infos)) = m.attributes.get(ATTR_REDMOD_INFO_ARRAY).and_then(|v| v.get("data")) {
        let found: Vec<ModRedmod> = infos
            .iter()
            .filter_map(|i| {
                Some(ModRedmod {
                    name: i.get("name")?.as_str()?.to_string(),
                    version: i.get("version").and_then(Value::as_str).unwrap_or_default().to_string(),
                    relative_path: i.get("relativePath")?.as_str()?.to_string(),
                })
            })
            .collect();
        if is_redmod || !found.is_empty() {
            return found;
        }
    }
    let Ok(dirs) = std::fs::read_dir(staging.join(&m.id).join(REDMOD_BASEDIR)) else { return Vec::new() };
    let mut found: Vec<ModRedmod> = dirs
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_dir())
        .filter_map(|e| {
            let info_path = std::fs::read_dir(e.path())
                .ok()?
                .filter_map(|f| f.ok())
                .find(|f| f.file_name().to_string_lossy().eq_ignore_ascii_case(REDMOD_INFO_FILENAME))?
                .path();
            let info: Value = serde_json::from_slice(&std::fs::read(info_path).ok()?).ok()?;
            let dir = e.file_name().to_string_lossy().to_string();
            Some(ModRedmod {
                name: info.get("name").and_then(Value::as_str).unwrap_or(&dir).to_string(),
                version: info.get("version").and_then(Value::as_str).unwrap_or_default().to_string(),
                relative_path: format!("{REDMOD_BASEDIR}\\{dir}"),
            })
        })
        .collect();
    found.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
    found
}

/// The folder (under `mods`) a REDmod entry deploys.
pub(crate) fn redmod_dir(entry: &LoadOrderEntry) -> Option<String> {
    let relative = entry.data.as_ref()?.pointer("/redmodInfo/relativePath")?.as_str()?;
    Some(paths::basename(&relative.replace('\\', "/")).to_string())
}

/// `loadOrderToREDdeployModList`: the enabled entries' folders, once each.
pub(crate) fn redmod_deploy_list(order: &[LoadOrderEntry]) -> Vec<String> {
    let mut list: Vec<String> = Vec::new();
    for dir in order.iter().filter(|e| e.enabled).filter_map(redmod_dir) {
        if !list.iter().any(|d| d.eq_ignore_ascii_case(&dir)) {
            list.push(dir);
        }
    }
    list
}

/// The REDmod order kept for the profile, if the sync read one.
pub(crate) fn stored_redmod_order(orders: &StoredOrders) -> Option<&[LoadOrderEntry]> {
    orders.get(REDMOD_LOAD_ORDER_ID).map(Vec::as_slice)
}

impl LoadOrderProvider for RedmodOrder {
    fn id(&self) -> &'static str {
        REDMOD_LOAD_ORDER_ID
    }
    fn display_name(&self) -> Option<&'static str> {
        Some("REDmods")
    }
    fn priority(&self) -> Option<i32> {
        Some(2)
    }
    fn adopts_legacy_order(&self) -> bool {
        true
    }
    fn conflict_winner(&self) -> Option<ConflictWinner> {
        Some(ConflictWinner::First)
    }
    fn orders_deployment(&self) -> bool {
        true
    }
    /// The Mac version has no REDmods: their archives are in the archive order.
    fn condition(&self, ctx: &LoadOrderContext) -> bool {
        !super::mac::is_mac_build(ctx.game_dir)
    }
    fn usage_instructions(&self) -> &'static str {
        "Drag your mods in the order you want them to load here! They will be deployed whenever the next Vortex \
         deployment is triggered.\n\n\
         You don't have to order everything. It's best to only order mods that require it, or that you otherwise know \
         to conflict with each other.\n\n\
         Only REDmods are orderable. If you don't see something you just installed, click on Refresh.\n\n\
         You can order both enabled and disabled mods, but only the enabled ones will be included in the REDmod \
         deployment. The disabled ones will remember their place in the load order, though, so long as you don't \
         uninstall them!\n\n\
         Every archive mod that isn't a REDmod loads BEFORE all REDmods, in the usual alphabetical order, and the \
         first mod to change a file is the one that wins. So an archive mod always beats a REDmod that touches the \
         same file, whatever you do in this list.\n\n\
         REDmods that you have installed outside Vortex are NOT supported right now.\n\n\
         The load order is saved automatically, and redMod.exe deploys it after each deployment.\n\n\
         REDmod deployment recompiles the game's scripts every time it runs, so the first launch after a change can \
         take a few minutes. :)"
    }

    /// `compileDetesToGenerateLoadOrderUi`: built from the installed mods,
    /// in the stored order, new ones at the back, then by folder.
    fn deserialize(&self, ctx: &LoadOrderContext) -> Result<Vec<LoadOrderEntry>> {
        let stored = ctx.stored.unwrap_or_default();
        let index_of = |id: &str| stored.iter().position(|e| e.id == id);
        let mut entries: Vec<(usize, String, LoadOrderEntry)> = Vec::new();
        for m in ctx.mods.values().filter(|m| m.mod_type != "collection") {
            for (sub, r) in redmods_of(m, ctx.staging).into_iter().enumerate() {
                let suffix = if sub > 0 { format!("-V2077-{sub}") } else { String::new() };
                let id = format!("{}{suffix}", m.id);
                let version = m.version.clone().unwrap_or_else(|| "0.0.0+V2077".into());
                let marker = if m.enabled { "\u{2705}" } else { "\u{1F6AB}" };
                let mut entry = LoadOrderEntry::new(id.clone(), format!("{marker} {} {} (from {} {version})", r.name, r.version, m.name));
                entry.enabled = m.enabled;
                entry.mod_id = Some(m.id.clone());
                entry.data = Some(json!({
                    "ownerVortexProfileId": ctx.profile_id,
                    "vortexId": m.id,
                    "vortexModId": m.nexus.as_ref().map(|n| n.mod_id.to_string()),
                    "vortexModVersion": version,
                    "vortexEnabled": m.enabled,
                    "redmodInfo": { "name": r.name, "version": r.version, "relativePath": r.relative_path },
                }));
                entries.push((index_of(&id).unwrap_or(usize::MAX), r.dir_name().to_lowercase(), entry));
            }
        }
        entries.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
        Ok(entries.into_iter().map(|(_, _, e)| e).collect())
    }

    /// The order is kept by the engine; redMod.exe gets it at the next
    /// deployment (upstream: at game launch).
    fn serialize(&self, _ctx: &LoadOrderContext, _order: &[LoadOrderEntry], _prev: &[LoadOrderEntry]) -> Result<()> {
        Ok(())
    }

    /// A curator's entry names their mod; the REDmod folder is the same.
    fn collection_key(&self, entry: &LoadOrderEntry) -> Option<String> {
        redmod_dir(entry).map(|d| d.to_lowercase())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};
    use std::fs;

    use super::*;
    use crate::load_order::deployed_key;

    fn ids(order: &[LoadOrderEntry]) -> Vec<&str> {
        order.iter().map(|e| e.id.as_str()).collect()
    }

    struct Fixture {
        tmp: tempfile::TempDir,
        mods: BTreeMap<String, ModEntry>,
        deployed: HashMap<String, String>,
    }

    impl Fixture {
        fn new() -> Self {
            Fixture { tmp: tempfile::tempdir().unwrap(), mods: BTreeMap::new(), deployed: HashMap::new() }
        }
        fn game(&self) -> std::path::PathBuf {
            self.tmp.path().join("game")
        }
        fn staging(&self) -> std::path::PathBuf {
            self.tmp.path().join("staging")
        }
        fn ctx<'a>(&'a self, stored: Option<&'a [LoadOrderEntry]>, game: &'a Path, staging: &'a Path) -> LoadOrderContext<'a> {
            LoadOrderContext {
                game_dir: game,
                profile_id: "p",
                profile_dir: staging,
                game_data: staging,
                staging,
                mods: &self.mods,
                stored,
                deployed: &self.deployed,
            }
        }
    }

    #[test]
    fn archives_read_and_write_the_modlist() {
        let mut f = Fixture::new();
        let (game, staging) = (f.game(), f.staging());
        let dir = archive_dir(&game);
        fs::create_dir_all(&dir).unwrap();
        for name in ["a.archive", "b.archive", "c.archive"] {
            fs::write(dir.join(name), "").unwrap();
        }
        fs::write(dir.join("modlist.txt"), "c.archive\r\na.archive\r\nb.archive\r\n").unwrap();
        f.deployed.insert(deployed_key(&dir.join("b.archive")), "mod-b".into());
        let p = ArchiveOrder;
        let order = p.deserialize(&f.ctx(None, &game, &staging)).unwrap();
        assert_eq!(ids(&order), ["c.archive", "a.archive", "b.archive"]);
        assert_eq!(order[2].mod_id.as_deref(), Some("mod-b"));
        let reordered = vec![order[1].clone(), order[0].clone(), order[2].clone()];
        p.serialize(&f.ctx(None, &game, &staging), &reordered, &order).unwrap();
        assert_eq!(fs::read_to_string(dir.join("modlist.txt")).unwrap(), "a.archive\r\nc.archive\r\nb.archive");
        // Sorting alphabetically gives the default order, which needs no modlist.
        let sorted = p.run_action(&f.ctx(None, &game, &staging), SORT_ALPHABETICALLY, &reordered, None).unwrap().order.unwrap();
        assert_eq!(ids(&sorted), ["a.archive", "b.archive", "c.archive"]);
        p.serialize(&f.ctx(None, &game, &staging), &sorted, &reordered).unwrap();
        assert!(!dir.join("modlist.txt").exists());
    }

    fn redmod_mod(f: &mut Fixture, id: &str, dirs: &[&str], enabled: bool) {
        let mut m = ModEntry::new_for_test(id);
        m.name = format!("{id} name");
        m.enabled = enabled;
        for dir in dirs {
            let d = f.staging().join(id).join("mods").join(dir);
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join("info.json"), format!(r#"{{"name":"{dir}","version":"1.0"}}"#)).unwrap();
        }
        f.mods.insert(id.to_string(), m);
    }

    #[test]
    fn redmods_come_from_installed_mods_in_the_stored_order() {
        let mut f = Fixture::new();
        redmod_mod(&mut f, "m1", &["Alpha"], true);
        redmod_mod(&mut f, "m2", &["Beta", "Gamma"], false);
        let mut attributed = ModEntry::new_for_test("m3");
        attributed.attributes.insert(ATTR_MOD_TYPE.into(), json!({ "data": MOD_TYPE_REDMOD }));
        attributed.attributes.insert(
            ATTR_REDMOD_INFO_ARRAY.into(),
            json!({ "data": [{ "name": "Delta", "version": "2", "relativePath": "mods\\Delta" }] }),
        );
        f.mods.insert("m3".into(), attributed);
        f.mods.insert("plain".into(), ModEntry::new_for_test("plain"));
        let (game, staging) = (f.game(), f.staging());
        let p = RedmodOrder;
        let order = p.deserialize(&f.ctx(None, &game, &staging)).unwrap();
        // New entries by folder name.
        assert_eq!(ids(&order), ["m1", "m2", "m3", "m2-V2077-1"]);
        assert!(order[0].name.contains("Alpha 1.0 (from m1 name"));
        assert!(!order[1].enabled);
        // The stored order wins; the deploy list has the enabled folders.
        let stored = vec![order[2].clone(), order[0].clone()];
        let again = p.deserialize(&f.ctx(Some(&stored), &game, &staging)).unwrap();
        assert_eq!(ids(&again), ["m3", "m1", "m2", "m2-V2077-1"]);
        assert_eq!(redmod_deploy_list(&again), ["Delta", "Alpha"]);
        assert_eq!(p.collection_key(&again[0]).as_deref(), Some("delta"));
    }
}
