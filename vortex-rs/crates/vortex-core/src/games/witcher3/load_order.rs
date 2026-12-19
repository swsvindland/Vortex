//! The Witcher 3's load order: `Documents\The Witcher 3\mods.settings`,
//! one INI section per mod folder with its `Priority` (lowest wins) and
//! `Enabled` flag (port of `loadOrder.tsx`, `iniParser.ts`,
//! `modSettingsPriority.ts`, `loadOrderSort.ts`, the parts of `util.ts`
//! that list the mods, and the page actions in `iconbarActions.ts` /
//! `views/InfoComponent.tsx`).
//!
//! The order lists every mod folder: those of the enabled mods (a mod's
//! folders are the ones holding a `content` folder) and the folders other
//! tools put into `Mods` and listed in mods.settings ("Not managed by
//! Vortex"). Folders starting with `mod0000_` (script merges, patches) are
//! locked at the top. Upstream writes mods.settings after every deployment;
//! here the deployment's load order sync does it.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};

use super::{LOCKED_PREFIX, MOD_TYPE_MENU_MOD_DOCUMENTS, MOD_TYPE_MOD_LIMIT_PATCHER, UNI_PATCH, documents_dir};
use crate::load_order::{ActionInput, ActionOutcome, LoadOrderAction, LoadOrderContext, LoadOrderEntry, LoadOrderProvider, Locked};

pub const LOAD_ORDER_FILENAME: &str = "mods.settings";

const SORT_ALPHABETICALLY: &str = "sort-alphabetically";
const DISABLE_ALL: &str = "disable-all";
const ENABLE_ALL: &str = "enable-all";

/// One section of mods.settings.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Section {
    pub name: String,
    pub enabled: Option<String>,
    pub priority: Option<f64>,
    /// The Vortex mod id (`VK`), or the folder name for folders Vortex doesn't manage.
    pub vk: Option<String>,
}

/// Parse mods.settings (a WinAPI-style INI file).
pub fn parse(text: &str) -> Vec<Section> {
    let mut out: Vec<Section> = Vec::new();
    for line in text.trim_start_matches('\u{feff}').lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            out.push(Section { name: name.to_string(), ..Default::default() });
            continue;
        }
        let (Some(section), Some((key, value))) = (out.last_mut(), line.split_once('=')) else { continue };
        let value = value.trim().to_string();
        match key.trim().to_ascii_lowercase().as_str() {
            "enabled" => section.enabled = Some(value),
            "priority" => section.priority = value.parse().ok(),
            "vk" => section.vk = Some(value).filter(|v| !v.is_empty()),
            _ => {}
        }
    }
    out
}

/// `readStructure`: the sections, without the `dlc...` ones; `None` when there is no file.
pub fn read(path: &Path) -> Result<Option<Vec<Section>>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(parse(&text).into_iter().filter(|s| !s.name.to_lowercase().starts_with("dlc")).collect())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("Couldn't read {}", path.display())),
    }
}

/// `writeToModSettings`: the sections in priority order, written beside the
/// file and moved over it so the game never reads half a file.
pub fn write(path: &Path, sections: &[(String, bool, usize, String)]) -> Result<()> {
    let mut text = String::new();
    for (name, enabled, priority, vk) in sections {
        text.push_str(&format!("[{name}]\r\nEnabled={}\r\nPriority={priority}\r\nVK={vk}\r\n\r\n", u8::from(*enabled)));
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("Couldn't create {}", dir.display()))?;
    }
    let tmp = path.with_file_name(format!("{LOAD_ORDER_FILENAME}.vortex_tmp"));
    std::fs::write(&tmp, text).with_context(|| format!("Couldn't write {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("Couldn't replace {}", path.display()))
}

/// `isLockedEntry`.
pub fn is_locked_name(name: &str) -> bool {
    name.starts_with(LOCKED_PREFIX)
}

/// A mod folder to list: its name and the mod (`VK`) it belongs to, `None`
/// for folders Vortex doesn't manage.
#[derive(Debug, Clone, PartialEq)]
pub struct ModFolder {
    pub name: String,
    pub mod_id: Option<String>,
}

/// `assignPriorities`: locked folders first in their order, then the ones
/// the order knows in its order, then the rest as gathered; `dlc...`
/// folders dropped (the game mounts them from `DLC`); every folder a
/// distinct priority, from 1.
pub fn assign_priorities<'a>(mods: &'a [ModFolder], locked: &[String], order: &[String]) -> Vec<(&'a ModFolder, usize)> {
    let rank = |name: &str| {
        locked
            .iter()
            .position(|l| l == name)
            .or_else(|| order.iter().position(|o| o == name).map(|i| locked.len() + i))
            .unwrap_or(locked.len() + order.len())
    };
    let mut seen = HashSet::new();
    let mut ranked: Vec<(usize, usize, &ModFolder)> = mods
        .iter()
        .filter(|m| !m.name.to_lowercase().starts_with("dlc"))
        .filter(|m| seen.insert(m.name.clone()))
        .enumerate()
        .map(|(i, m)| (rank(&m.name), i, m))
        .collect();
    ranked.sort_by_key(|(rank, i, _)| (*rank, *i));
    ranked.into_iter().enumerate().map(|(pos, (_, _, m))| (m, pos + 1)).collect()
}

/// `modFolderNameFromPath` over a mod's staging folder: the folders that
/// hold a `content` folder (`modFoo/content`, `Mods/modFoo/content`).
pub fn mod_folders(dir: &Path) -> Vec<String> {
    fn walk(dir: &Path, depth: usize, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        let mut subdirs: Vec<PathBuf> = entries.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.is_dir()).collect();
        subdirs.sort();
        for sub in subdirs {
            let name = sub.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            if name.starts_with('.') {
                continue;
            }
            if name.eq_ignore_ascii_case("content") {
                if depth > 0
                    && let Some(parent) = dir.file_name()
                {
                    let parent = parent.to_string_lossy().to_string();
                    if !out.contains(&parent) {
                        out.push(parent);
                    }
                }
                continue;
            }
            walk(&sub, depth + 1, out);
        }
    }
    let mut out = Vec::new();
    walk(dir, 0, &mut out);
    out
}

/// Whether `dir` holds a file with an extension that Vortex didn't deploy.
fn has_own_files(dir: &Path, ctx: &LoadOrderContext) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else { return false };
    entries.filter_map(|e| e.ok()).map(|e| e.path()).any(|p| {
        if p.is_dir() {
            has_own_files(&p, ctx)
        } else {
            p.extension().is_some() && ctx.deployed_by(&p).is_none()
        }
    })
}

/// `getAllMods`: the enabled mods' folders, then the folders other tools
/// added (`getManuallyAddedMods`: listed in mods.settings without a mod of
/// ours, and still in `Mods` with files of their own). Merges from the
/// Script Merger's inventory aren't read; they are `mod0000_` folders, so
/// they come in as added folders and are locked all the same.
fn gather(ctx: &LoadOrderContext, settings: Option<&[Section]>) -> Vec<ModFolder> {
    let mut out: Vec<ModFolder> = Vec::new();
    for m in ctx.enabled_mods() {
        if [MOD_TYPE_MOD_LIMIT_PATCHER, MOD_TYPE_MENU_MOD_DOCUMENTS].contains(&m.mod_type.as_str()) {
            continue;
        }
        for name in mod_folders(&ctx.staging.join(&m.id)) {
            out.push(ModFolder { name, mod_id: Some(m.id.clone()) });
        }
    }
    let mods_dir = ctx.game_dir.join("Mods");
    for section in settings.unwrap_or_default() {
        let manual = match &section.vk {
            None => true,
            Some(vk) => *vk == section.name && !ctx.mods.contains_key(vk),
        };
        if manual && !out.iter().any(|m| m.name == section.name) && has_own_files(&mods_dir.join(&section.name), ctx) {
            out.push(ModFolder { name: section.name.clone(), mod_id: None });
        }
    }
    out
}

fn locked_names(mods: &[ModFolder]) -> Vec<String> {
    mods.iter().filter(|m| is_locked_name(&m.name)).map(|m| m.name.clone()).collect()
}

/// The order mods.settings gives: by priority, locked folders first.
fn settings_order(sections: &[Section]) -> Vec<String> {
    let mut sorted: Vec<&Section> = sections.iter().collect();
    sorted.sort_by(|a, b| a.priority.unwrap_or(f64::MAX).total_cmp(&b.priority.unwrap_or(f64::MAX)));
    let (locked, rest): (Vec<&Section>, Vec<&Section>) = sorted.into_iter().partition(|s| is_locked_name(&s.name));
    locked.into_iter().chain(rest).map(|s| s.name.clone()).collect()
}

/// `sortLoadOrderAlphabetically`: locked entries first as they are, the
/// rest by folder name ignoring case (the game's own order).
pub fn sort_alphabetically(order: &[LoadOrderEntry]) -> Vec<LoadOrderEntry> {
    let (locked, mut rest): (Vec<LoadOrderEntry>, Vec<LoadOrderEntry>) = order.iter().cloned().partition(|e| is_locked_name(&e.id));
    rest.sort_by_key(|e| e.id.to_lowercase());
    locked.into_iter().chain(rest).collect()
}

pub struct W3LoadOrder {
    /// `Documents\The Witcher 3` (tests); `None` for the real one.
    pub docs: Option<PathBuf>,
}

impl W3LoadOrder {
    fn settings_path(&self) -> Result<PathBuf> {
        self.docs
            .clone()
            .or_else(documents_dir)
            .map(|d| d.join(LOAD_ORDER_FILENAME))
            .ok_or_else(|| anyhow!("The Documents folder could not be found"))
    }
}

impl LoadOrderProvider for W3LoadOrder {
    fn toggleable_entries(&self) -> bool {
        true
    }

    fn usage_instructions(&self) -> &'static str {
        "You can adjust the load order for The Witcher 3 by dragging and dropping mods up or down on this page.  If you are \
         using several mods that add scripts you may need to use the Witcher 3 Script merger. For more information see: \
         Modding The Witcher 3 with Vortex (https://wiki.nexusmods.com/index.php/Modding_The_Witcher_3_with_Vortex).\n\n\
         Please note:\n\n\
         - For Witcher 3, the mod with the lowest index number (by default, the mod sorted at the top) overrides mods with \
         a higher index number.\n\n\
         - If you cannot see your mod in this load order, you may need to add it manually (see our wiki for details).\n\n\
         - Merges generated by the Witcher 3 Script merger must be loaded first and are locked in the first load order slot."
    }

    /// `deserializeLoadOrder`: every mod folder, in mods.settings' order (or
    /// the profile's when there is no file yet), new folders at the bottom.
    fn deserialize(&self, ctx: &LoadOrderContext) -> Result<Vec<LoadOrderEntry>> {
        let settings = read(&self.settings_path()?)?;
        let stored = ctx.stored.unwrap_or_default();
        let base: Vec<String> = match &settings {
            Some(sections) => settings_order(sections),
            None => stored.iter().map(|e| e.id.clone()).collect(),
        };
        let mods = gather(ctx, settings.as_deref());
        let locked = locked_names(&mods);
        Ok(assign_priorities(&mods, &locked, &base)
            .into_iter()
            .map(|(m, _)| {
                let enabled = match &settings {
                    Some(sections) => sections.iter().find(|s| s.name == m.name).map(|s| s.enabled.as_deref() == Some("1")),
                    None => stored.iter().find(|e| e.id == m.name).map(|e| e.enabled),
                };
                let name = if m.name == UNI_PATCH {
                    "Unification/Community Patch".to_string()
                } else {
                    match m.mod_id.as_ref().and_then(|id| ctx.mods.get(id)) {
                        Some(owner) => format!("{} ({})", owner.name, m.name),
                        None => m.name.clone(),
                    }
                };
                let mut entry = LoadOrderEntry::new(m.name.clone(), name);
                entry.enabled = enabled.unwrap_or(true);
                entry.mod_id = m.mod_id.clone();
                if is_locked_name(&m.name) {
                    entry.locked = Some(Locked::Bool(true));
                }
                entry
            })
            .collect())
    }

    /// `setINIStruct`: mods.settings rewritten with every mod folder, in
    /// this order.
    fn serialize(&self, ctx: &LoadOrderContext, order: &[LoadOrderEntry], _prev: &[LoadOrderEntry]) -> Result<()> {
        let path = self.settings_path()?;
        let settings = read(&path)?;
        let mods = gather(ctx, settings.as_deref());
        let locked = locked_names(&mods);
        let ids: Vec<String> = order.iter().map(|e| e.id.clone()).collect();
        let sections: Vec<(String, bool, usize, String)> = assign_priorities(&mods, &locked, &ids)
            .into_iter()
            .map(|(m, priority)| {
                let enabled = order.iter().find(|e| e.id == m.name).is_none_or(|e| e.enabled);
                (m.name.clone(), enabled, priority, m.mod_id.clone().unwrap_or_else(|| m.name.clone()))
            })
            .collect();
        write(&path, &sections).context("Failed to modify load order file")
    }

    fn actions(&self) -> Vec<LoadOrderAction> {
        vec![
            LoadOrderAction {
                id: SORT_ALPHABETICALLY,
                label: "Sort Alphabetically",
                icon: "arrow-down-a-z",
                input: ActionInput::Confirm {
                    title: "Sort Alphabetically",
                    text: "This action will set priorities by sorting mod folder names alphabetically, which is the order \
                           the game itself uses when no priority is set. Are you sure you wish to proceed ?\n\n\
                           Merged scripts stay locked at the top. Everything else is reordered, including mods added \
                           manually or by other tools.",
                    ok: "Sort Alphabetically",
                },
            },
            LoadOrderAction { id: DISABLE_ALL, label: "Disable All", icon: "toggle-left", input: ActionInput::None },
            LoadOrderAction { id: ENABLE_ALL, label: "Enable All", icon: "toggle-right", input: ActionInput::None },
        ]
    }

    fn run_action(&self, _ctx: &LoadOrderContext, id: &str, order: &[LoadOrderEntry], _path: Option<&Path>) -> Result<ActionOutcome> {
        let order = match id {
            SORT_ALPHABETICALLY => sort_alphabetically(order),
            // `toggleModsState`: locked folders other tools added stay as they are.
            DISABLE_ALL | ENABLE_ALL => order
                .iter()
                .cloned()
                .map(|mut e| {
                    if !(e.is_locked() && e.is_external()) {
                        e.enabled = id == ENABLE_ALL;
                    }
                    e
                })
                .collect(),
            _ => anyhow::bail!("unknown action {id}"),
        };
        Ok(ActionOutcome { order: Some(order), ..Default::default() })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};
    use std::fs;

    use super::*;
    use crate::load_order::deployed_key;
    use crate::state::ModEntry;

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
        fn path(&self, rel: &str) -> PathBuf {
            self.tmp.path().join(rel)
        }
        fn file(&self, rel: &str) {
            let p = self.path(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, "x").unwrap();
        }
        /// A staged mod with these files.
        fn add_mod(&mut self, id: &str, name: &str, files: &[&str]) {
            for f in files {
                self.file(&format!("staging/{id}/{f}"));
            }
            let mut m = ModEntry::new_for_test(id);
            m.name = name.into();
            self.mods.insert(id.into(), m);
        }
        fn provider(&self) -> W3LoadOrder {
            W3LoadOrder { docs: Some(self.path("docs")) }
        }
        fn settings(&self) -> String {
            fs::read_to_string(self.path("docs/mods.settings")).unwrap()
        }
    }

    fn ctx<'a>(f: &'a Fixture, stored: Option<&'a [LoadOrderEntry]>, game: &'a Path, staging: &'a Path) -> LoadOrderContext<'a> {
        LoadOrderContext {
            game_dir: game,
            profile_id: "p",
            profile_dir: staging,
            game_data: staging,
            staging,
            mods: &f.mods,
            stored,
            deployed: &f.deployed,
        }
    }

    #[test]
    fn mods_settings_parse_and_priorities() {
        let sections = parse("\u{feff}[modB]\r\nEnabled=0\r\nPriority=2\r\n\r\n[modA]\nenabled=1\npriority=1\nVK=a\n[dlcX]\nPriority=3\n");
        assert_eq!(sections.len(), 3);
        assert_eq!(sections[1], Section { name: "modA".into(), enabled: Some("1".into()), priority: Some(1.0), vk: Some("a".into()) });
        assert_eq!(settings_order(&sections), ["modA", "modB", "dlcX"]);

        let m = |n: &str| ModFolder { name: n.into(), mod_id: None };
        let mods = [m("modC"), m("mod0000_Merged"), m("modA"), m("dlcSkip"), m("modB"), m("modA")];
        let assigned: Vec<(&str, usize)> =
            assign_priorities(&mods, &["mod0000_Merged".into()], &["modB".into(), "modA".into()]).into_iter().map(|(m, p)| (m.name.as_str(), p)).collect();
        assert_eq!(assigned, [("mod0000_Merged", 1), ("modB", 2), ("modA", 3), ("modC", 4)]);
    }

    #[test]
    fn folders_are_found_below_content() {
        let f = Fixture::new();
        f.file("m/modA/content/a.ws");
        f.file("m/Mods/modB/content/x/b.bundle");
        f.file("m/content/loose.txt");
        f.file("m/dlc/dlcC/content/c.bundle");
        assert_eq!(mod_folders(&f.path("m")), ["modB", "dlcC", "modA"]);
    }

    #[test]
    fn order_round_trips_through_mods_settings() {
        let mut f = Fixture::new();
        f.add_mod("id-a", "Mod A", &["modA/content/a.ws"]);
        f.add_mod("id-b", "Mod B", &["modB/content/b.ws", "modB2/content/c.ws"]);
        f.add_mod("id-off", "Off", &["modOff/content/x.ws"]);
        f.mods.get_mut("id-off").unwrap().enabled = false;
        // A merge made by the Script Merger, and a folder that Vortex deployed.
        f.file("game/Mods/mod0000_MergedFiles/content/scripts/m.ws");
        f.file("game/Mods/modA/content/a.ws");
        f.deployed.insert(deployed_key(&f.path("game/Mods/modA/content/a.ws")), "id-a".into());
        fs::create_dir_all(f.path("docs")).unwrap();
        fs::write(f.path("docs/mods.settings"), "[mod0000_MergedFiles]\r\nEnabled=1\r\nPriority=5\r\n\r\n[modGone]\r\nEnabled=1\r\nPriority=1\r\n")
            .unwrap();
        let (game, staging) = (f.path("game"), f.path("staging"));
        let p = f.provider();

        let order = p.deserialize(&ctx(&f, None, &game, &staging)).unwrap();
        assert_eq!(ids(&order), ["mod0000_MergedFiles", "modA", "modB", "modB2"]);
        assert!(order[0].is_locked() && order[0].is_external());
        assert_eq!(order[1].name, "Mod A (modA)");
        assert_eq!(order[1].mod_id.as_deref(), Some("id-a"));

        // Reorder and switch one off: written with distinct priorities.
        let mut next = vec![order[0].clone(), order[3].clone(), order[1].clone(), order[2].clone()];
        next[2].enabled = false;
        p.serialize(&ctx(&f, None, &game, &staging), &next, &order).unwrap();
        assert_eq!(
            f.settings(),
            "[mod0000_MergedFiles]\r\nEnabled=1\r\nPriority=1\r\nVK=mod0000_MergedFiles\r\n\r\n\
             [modB2]\r\nEnabled=1\r\nPriority=2\r\nVK=id-b\r\n\r\n\
             [modA]\r\nEnabled=0\r\nPriority=3\r\nVK=id-a\r\n\r\n\
             [modB]\r\nEnabled=1\r\nPriority=4\r\nVK=id-b\r\n\r\n"
        );
        let again = p.deserialize(&ctx(&f, None, &game, &staging)).unwrap();
        assert_eq!(ids(&again), ids(&next));
        assert!(!again[2].enabled);

        // A newly enabled mod goes to the bottom.
        f.mods.get_mut("id-off").unwrap().enabled = true;
        let with_new = p.deserialize(&ctx(&f, None, &game, &staging)).unwrap();
        assert_eq!(ids(&with_new), ["mod0000_MergedFiles", "modB2", "modA", "modB", "modOff"]);
    }

    #[test]
    fn without_mods_settings_the_profile_order_counts() {
        let mut f = Fixture::new();
        f.add_mod("id-a", "Mod A", &["modA/content/a.ws"]);
        f.add_mod("id-b", "Mod B", &["modB/content/b.ws"]);
        let (game, staging) = (f.path("game"), f.path("staging"));
        let mut b = LoadOrderEntry::new("modB", "Mod B (modB)");
        b.enabled = false;
        let stored = vec![b, LoadOrderEntry::new("modA", "Mod A (modA)")];
        let order = f.provider().deserialize(&ctx(&f, Some(&stored), &game, &staging)).unwrap();
        assert_eq!(ids(&order), ["modB", "modA"]);
        assert!(!order[0].enabled);
    }

    #[test]
    fn actions_sort_and_toggle() {
        let f = Fixture::new();
        let (game, staging) = (f.path("game"), f.path("staging"));
        let mut merged = LoadOrderEntry::new("mod0000_Merged", "mod0000_Merged");
        merged.locked = Some(Locked::Bool(true));
        let mut b = LoadOrderEntry::new("modb", "b");
        b.mod_id = Some("id-b".into());
        let order = vec![b, merged, LoadOrderEntry::new("mod_A", "a"), LoadOrderEntry::new("mod0x", "0")];
        let p = f.provider();
        let c = ctx(&f, None, &game, &staging);
        let sorted = p.run_action(&c, SORT_ALPHABETICALLY, &order, None).unwrap().order.unwrap();
        assert_eq!(ids(&sorted), ["mod0000_Merged", "mod0x", "mod_A", "modb"]);
        let off = p.run_action(&c, DISABLE_ALL, &sorted, None).unwrap().order.unwrap();
        assert_eq!(off.iter().map(|e| e.enabled).collect::<Vec<_>>(), [true, false, false, false]);
        let on = p.run_action(&c, ENABLE_ALL, &off, None).unwrap().order.unwrap();
        assert!(on.iter().all(|e| e.enabled));
    }
}
