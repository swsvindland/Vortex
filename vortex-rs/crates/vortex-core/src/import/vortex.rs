//! Import from Vortex: its mods, profiles, load orders, downloads, game
//! folders and tools, per game, so a Vortex user can switch.
//!
//! Vortex's state comes from a copy of its database ([`super::vortex_db`]).
//! What it describes is turned into Vortex RS's own records here, without
//! touching anything of Vortex's:
//!
//! - mods (`persistent.mods.<game>`): attributes, staging folder, type,
//!   rules, file overrides and INI tweaks (kept in the attributes);
//! - collections (mods of type `collection`) with their members;
//! - profiles (`persistent.profiles`): enabled mods, features, and the
//!   profile files Vortex keeps in its profile folders (plugin lists, INIs);
//! - load orders (`persistent.loadOrder`, `persistent.loadOrders`);
//! - downloads (`persistent.downloads.files`), used in place, read-only;
//! - the game folder and tools (`settings.gameMode.discovered`), the primary
//!   and pinned tools, and the deployment method.
//!
//! The staged mod files are hard linked into Vortex RS's staging folder when
//! both are on the same drive, else copied ([`transfer_folder`]), and the
//! files Vortex has deployed can be taken over ([`adopt_deployment`]).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::Result;
use chrono::{DateTime, TimeZone, Utc};
use serde_json::{Map, Value};

use crate::collections::types::CollectionJson;
use crate::deploy::{self, AdoptedManifest, Manifest, ManifestFile};
use crate::fsops::{confined_rel, sanitize_file_name};
use crate::games::{self, GameSupport};
use crate::install::FomodChoices;
use crate::load_order::{DEFAULT_LOAD_ORDER_ID, StoredOrders, entries_from_value};
use crate::state::{
    CollectionEntry, DownloadEntry, DownloadIndex, DownloadOrigin, GameState, ModEntry, ModRule, NexusRef, Profile,
    RuleKind,
};
use crate::tools::{GameTools, OnStart, ToolEntry};

/// Where Vortex keeps its data (upstream `getVortexPath("userData")`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VortexLocation {
    /// `%APPDATA%\Vortex`: `{USERDATA}` in Vortex's folder settings.
    pub userdata: PathBuf,
}

impl VortexLocation {
    /// `VORTEX_RS_VORTEX_DATA` (tests), else `%APPDATA%\Vortex`.
    pub fn default_location() -> Option<Self> {
        std::env::var_os("VORTEX_RS_VORTEX_DATA")
            .map(PathBuf::from)
            .or_else(|| dirs::config_dir().map(|d| d.join("Vortex")))
            .map(|userdata| Self { userdata })
    }

    /// Vortex in shared (multi-user) mode keeps its state under
    /// `%ProgramData%\vortex`.
    pub fn shared() -> Option<Self> {
        std::env::var_os("ProgramData").map(|p| Self { userdata: PathBuf::from(p).join("vortex") })
    }

    pub fn db(&self) -> PathBuf {
        self.userdata.join("state.v2")
    }

    pub fn exists(&self) -> bool {
        self.db().join("CURRENT").is_file()
    }
}

/// Vortex's state, as read from (a copy of) its database.
#[derive(Debug, Clone, Default)]
pub struct VortexData {
    pub userdata: PathBuf,
    pub state: Value,
}

// ----- reading values leniently --------------------------------------------------

fn at<'a>(v: &'a Value, path: &[&str]) -> Option<&'a Value> {
    path.iter().try_fold(v, |cur, p| cur.get(*p))
}

fn entries(v: Option<&Value>) -> impl Iterator<Item = (&String, &Value)> {
    v.and_then(Value::as_object).into_iter().flat_map(|m| m.iter())
}

fn text(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// A number, also when Vortex kept it as a string (Nexus ids often are).
fn number(v: Option<&Value>) -> Option<u64> {
    match v? {
        Value::Number(n) => n.as_u64().or_else(|| n.as_f64().filter(|f| *f >= 0.0).map(|f| f as u64)),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn flag(v: Option<&Value>) -> bool {
    v.and_then(Value::as_bool).unwrap_or(false)
}

/// A time as Vortex stores it: an ISO string (a `Date`) or milliseconds.
fn time(v: Option<&Value>) -> Option<DateTime<Utc>> {
    match v? {
        Value::String(s) => DateTime::parse_from_rfc3339(s).ok().map(|t| t.with_timezone(&Utc)),
        Value::Number(n) => n.as_f64().and_then(|ms| Utc.timestamp_millis_opt(ms as i64).single()),
        _ => None,
    }
}

fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array).map(|a| a.iter().filter_map(|s| s.as_str().map(String::from)).collect()).unwrap_or_default()
}

impl VortexData {
    /// Read Vortex's state from a copy of its database made under `scratch`.
    /// A Vortex in shared mode is read from its shared database.
    pub fn load(location: &VortexLocation, scratch: &Path) -> Result<Self> {
        let state = super::vortex_db::read_copy(&location.db(), scratch, super::vortex_db::WANTED)?;
        if flag(at(&state, &["user", "multiUser"]))
            && let Some(shared) = VortexLocation::shared().filter(VortexLocation::exists)
        {
            let state = super::vortex_db::read_copy(&shared.db(), scratch, super::vortex_db::WANTED)?;
            return Ok(Self { userdata: shared.userdata, state });
        }
        Ok(Self { userdata: location.userdata.clone(), state })
    }

    fn get(&self, path: &[&str]) -> Option<&Value> {
        at(&self.state, path)
    }

    /// Games Vortex has mods or profiles for.
    pub fn game_ids(&self) -> Vec<String> {
        let mut ids: BTreeSet<String> = BTreeSet::new();
        for (game, mods) in entries(self.get(&["persistent", "mods"])) {
            if mods.as_object().is_some_and(|m| !m.is_empty()) {
                ids.insert(game.clone());
            }
        }
        for (_, p) in entries(self.get(&["persistent", "profiles"])) {
            if let Some(g) = text(p.get("gameId")) {
                ids.insert(g);
            }
        }
        ids.into_iter().collect()
    }

    /// The game's installed mods (upstream `state: "installed"`).
    pub fn mods(&self, game: &str) -> Vec<(&String, &Value)> {
        entries(self.get(&["persistent", "mods", game]))
            .filter(|(_, m)| m.get("state").and_then(Value::as_str).is_none_or(|s| s == "installed"))
            .collect()
    }

    /// The game's profiles.
    pub fn profiles(&self, game: &str) -> Vec<(&String, &Value)> {
        entries(self.get(&["persistent", "profiles"])).filter(|(_, p)| text(p.get("gameId")).as_deref() == Some(game)).collect()
    }

    /// The game's finished downloads, with the file each is in.
    pub fn downloads(&self, game: &str) -> Vec<(&String, &Value, PathBuf)> {
        let root = self.download_root();
        entries(self.get(&["persistent", "downloads", "files"]))
            .filter(|(_, d)| d.get("state").and_then(Value::as_str) == Some("finished"))
            .filter_map(|(id, d)| {
                let games = match d.get("game") {
                    Some(Value::Array(_)) => strings(d.get("game")),
                    other => text(other).into_iter().collect(),
                };
                if !games.iter().any(|g| g == game) {
                    return None;
                }
                let local = text(d.get("localPath"))?;
                let local = confined_rel(&local).filter(|p| !p.as_os_str().is_empty())?;
                Some((id, d, root.join(&games[0]).join(local)))
            })
            .collect()
    }

    /// Vortex's staging folder for the game (upstream `installPathForGame`).
    pub fn staging(&self, game: &str) -> PathBuf {
        let pattern = text(self.get(&["settings", "mods", "installPath", game]))
            .unwrap_or_else(|| ["{USERDATA}", "{GAME}", "mods"].join(std::path::MAIN_SEPARATOR_STR));
        crate::storage::resolve_pattern(&pattern, Some(game), &self.userdata)
    }

    /// Vortex's download folder (the folder holding one per game).
    pub fn download_root(&self) -> PathBuf {
        let pattern = text(self.get(&["settings", "downloads", "path"]))
            .unwrap_or_else(|| ["{USERDATA}", "downloads"].join(std::path::MAIN_SEPARATOR_STR));
        crate::storage::resolve_pattern(&pattern, None, &self.userdata)
    }

    /// Where Vortex found the game.
    pub fn game_path(&self, game: &str) -> Option<PathBuf> {
        text(self.get(&["settings", "gameMode", "discovered", game, "path"])).map(PathBuf::from)
    }

    /// Vortex's deployment method for the game (`settings.mods.activator`).
    pub fn activator(&self, game: &str) -> Option<String> {
        text(self.get(&["settings", "mods", "activator", game]))
    }

    /// A category's name (`persistent.categories.<game>.<id>.name`).
    pub fn category_name(&self, game: &str, id: &str) -> Option<String> {
        text(self.get(&["persistent", "categories", game, id, "name"]))
    }

    pub fn last_active_profile(&self, game: &str) -> Option<String> {
        text(self.get(&["settings", "profiles", "lastActiveProfile", game]))
    }

    /// A profile's folder (upstream `profilePath`): its plugin list, INIs.
    pub fn profile_dir(&self, game: &str, profile: &str) -> PathBuf {
        self.userdata.join(game).join("profiles").join(profile)
    }
}

// ----- what there is ----------------------------------------------------------------

/// One game in Vortex, for the import dialog.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GameSummary {
    pub id: String,
    pub name: String,
    /// Vortex RS supports the game.
    pub supported: bool,
    pub mods: usize,
    pub collections: usize,
    pub profiles: usize,
    pub downloads: usize,
    pub staging: PathBuf,
    pub game_dir: Option<PathBuf>,
    /// Files Vortex has deployed into the game folder now.
    pub deployed: usize,
    /// Vortex's deployment method id.
    pub method: Option<String>,
    /// Vortex's deployed files can be taken over (links, not moved files).
    pub adoptable: bool,
}

pub fn summarize(data: &VortexData) -> Vec<GameSummary> {
    data.game_ids()
        .into_iter()
        .map(|id| {
            let game = games::by_id(&id);
            let mods = data.mods(&id);
            let collections = mods.iter().filter(|(_, m)| m.get("type").and_then(Value::as_str) == Some("collection")).count();
            let game_dir = data.game_path(&id);
            let manifests = match (&game, &game_dir) {
                (Some(g), Some(dir)) => vortex_manifests(g.as_ref(), dir),
                _ => Vec::new(),
            };
            GameSummary {
                name: game.as_ref().map(|g| g.name().to_string()).unwrap_or_else(|| id.clone()),
                supported: game.is_some(),
                mods: mods.len() - collections,
                collections,
                profiles: data.profiles(&id).len(),
                downloads: data.downloads(&id).iter().filter(|(_, _, p)| p.is_file()).count(),
                staging: data.staging(&id),
                game_dir,
                method: data.activator(&id),
                deployed: deployed_count(&manifests),
                adoptable: adoptable(&manifests).is_some(),
                id,
            }
        })
        .collect()
}

// ----- turning it into Vortex RS's records ------------------------------------------

/// A Vortex profile, as Vortex RS will have it.
#[derive(Debug, Clone)]
pub struct ConvertedProfile {
    pub vortex_id: String,
    pub profile: Profile,
    /// Mods enabled in it (Vortex RS ids).
    pub enabled: BTreeSet<String>,
    pub load_orders: StoredOrders,
    /// Files from Vortex's profile folder: (Vortex's file, name of the profile's copy).
    pub files: Vec<(PathBuf, String)>,
}

/// One game of Vortex's, as Vortex RS's records.
#[derive(Debug, Clone, Default)]
pub struct Converted {
    pub game: String,
    /// New mods, by id (also their staging folder name).
    pub mods: BTreeMap<String, ModEntry>,
    pub collections: BTreeMap<String, CollectionEntry>,
    /// Staging folders to bring over: (Vortex's folder, Vortex RS id).
    pub folders: Vec<(PathBuf, String)>,
    pub profiles: Vec<ConvertedProfile>,
    /// Vortex's active profile for the game.
    pub last_active: Option<String>,
    pub downloads: Vec<DownloadEntry>,
    /// Mods Vortex RS already has (names).
    pub already: Vec<String>,
    /// Mods whose staging folder is gone from Vortex's (names).
    pub missing: Vec<String>,
    /// Vortex mod id → Vortex RS mod id, for every mod known to both.
    pub ids: HashMap<String, String>,
    /// Vortex staging folder name → Vortex RS mod id (what deployment
    /// manifests name).
    pub by_folder: HashMap<String, String>,
    pub game_dir: Option<PathBuf>,
    pub tools: GameTools,
    /// `Some(None)`: the game itself is the primary tool by the user's choice.
    pub primary_tool: Option<Option<String>>,
    pub pinned: Vec<String>,
    pub method: Option<String>,
}

/// Holds a name in the id map while ids are handed out.
pub(crate) fn placeholder(id: &str) -> ModEntry {
    ModEntry {
        id: id.to_string(),
        name: id.to_string(),
        version: None,
        mod_type: String::new(),
        enabled: false,
        installed_at: Utc::now(),
        archive_name: None,
        archive_md5: None,
        archive_size: None,
        nexus: None,
        collection: None,
        tag: None,
        author: None,
        category: None,
        installer: String::new(),
        installer_choices: None,
        patches: None,
        file_list_hash: None,
        file_overrides: Vec::new(),
        rules: Vec::new(),
        attributes: Map::new(),
    }
}

/// Upstream `modNameFromAttributes`.
fn mod_name(attributes: &Value, fallback: &str) -> String {
    ["customFileName", "logicalFileName", "fileName", "name"]
        .iter()
        .find_map(|k| text(attributes.get(*k)))
        .unwrap_or_else(|| fallback.to_string())
}

fn rule_kind(kind: &str) -> Option<RuleKind> {
    Some(match kind {
        "before" => RuleKind::Before,
        "after" => RuleKind::After,
        "requires" => RuleKind::Requires,
        "conflicts" => RuleKind::Conflicts,
        "recommends" => RuleKind::Recommends,
        "provides" => RuleKind::Provides,
        _ => return None,
    })
}

/// The Vortex mod a rule's reference names (upstream `testModReference`,
/// reduced to what identifies a mod that is installed): its id, a hint, the
/// archive's MD5, the logical file name, the Nexus ids, the collection tag.
fn resolve_reference(reference: &Value, mods: &[(&String, &Value)]) -> Option<String> {
    for key in ["id", "idHint"] {
        if let Some(id) = text(reference.get(key))
            && mods.iter().any(|(m, _)| **m == id)
        {
            return Some(id);
        }
    }
    let attr = |m: &Value, k: &str| text(m.get("attributes").and_then(|a| a.get(k)));
    let find = |test: &dyn Fn(&Value) -> bool| mods.iter().find(|(_, m)| test(m)).map(|(id, _)| (*id).clone());
    if let Some(md5) = text(reference.get("fileMD5"))
        && let Some(id) = find(&|m| attr(m, "fileMD5").is_some_and(|x| x.eq_ignore_ascii_case(&md5)))
    {
        return Some(id);
    }
    if let Some(tag) = text(reference.get("tag"))
        && let Some(id) = find(&|m| attr(m, "referenceTag").as_deref() == Some(tag.as_str()))
    {
        return Some(id);
    }
    if let Some(name) = text(reference.get("logicalFileName"))
        && let Some(id) = find(&|m| attr(m, "logicalFileName").as_deref() == Some(name.as_str()))
    {
        return Some(id);
    }
    if let Some(mod_id) = number(at(reference, &["repo", "modId"])) {
        let file_id = number(at(reference, &["repo", "fileId"]));
        let fuzzy = text(reference.get("versionMatch")).is_some_and(|v| v == "*" || v.ends_with("+prefer"));
        let attr_n = |m: &Value, k: &str| number(m.get("attributes").and_then(|a| a.get(k)));
        if let Some(id) =
            find(&|m| attr_n(m, "modId") == Some(mod_id) && (fuzzy || file_id.is_none() || attr_n(m, "fileId") == file_id))
        {
            return Some(id);
        }
    }
    None
}

/// The profile file names Vortex RS keeps for the game (plugin lists,
/// load order files) and its INIs, which Vortex keeps in its profile folders
/// under the same names.
fn profile_file_names(game: &dyn GameSupport, game_dir: Option<&Path>) -> Vec<String> {
    let mut names: Vec<String> = game_dir.map(|d| game.profile_files(d).into_iter().map(|(n, _)| n).collect()).unwrap_or_default();
    if names.is_empty() && game.loot().is_some() {
        names = vec!["plugins.txt".into(), "loadorder.txt".into()];
    }
    if let Some(settings) = game.game_settings(None) {
        names.extend(settings.files.iter().map(|(n, _)| n.to_string()));
    }
    names
}

/// A file in `dir` by name, ignoring case (Vortex lowercases some names).
fn find_ci(dir: &Path, name: &str) -> Option<PathBuf> {
    let exact = dir.join(name);
    if exact.is_file() {
        return Some(exact);
    }
    fs::read_dir(dir).ok()?.flatten().find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(name)).map(|e| e.path())
}

/// A load order with Vortex's mod ids replaced by Vortex RS's.
fn map_order(value: &Value, ids: &HashMap<String, String>) -> Option<Vec<crate::load_order::LoadOrderEntry>> {
    let legacy = value.is_object();
    let mut entries = entries_from_value(value)?;
    for e in &mut entries {
        if let Some(m) = e.mod_id.as_ref().and_then(|m| ids.get(m)) {
            if legacy && e.id == *e.mod_id.as_ref().unwrap() {
                e.id = m.clone();
            }
            e.mod_id = Some(m.clone());
        }
    }
    Some(entries)
}

/// The deployment root a mod's file overrides are relative to.
fn override_rel(game: &dyn GameSupport, mod_type: &str, game_dir: Option<&Path>, path: &str) -> Option<String> {
    let p = Path::new(path);
    if !p.is_absolute() {
        return confined_rel(path).map(|r| r.to_string_lossy().replace('\\', "/"));
    }
    let root = games::mod_type_target(game, mod_type, game_dir?);
    let norm = |p: &Path| p.to_string_lossy().replace('\\', "/").to_lowercase();
    let (full, base) = (norm(p), norm(&root));
    let rest = full.strip_prefix(&base)?.trim_start_matches('/');
    // Keep the original letter case of the part below the root.
    let rel = &path.replace('\\', "/")[path.len() - rest.len()..];
    confined_rel(rel).filter(|r| !r.as_os_str().is_empty()).map(|r| r.to_string_lossy().replace('\\', "/"))
}

/// Turn Vortex's records for `game` into Vortex RS's. `existing` is what
/// Vortex RS has for the game now (its mods are not imported again),
/// `staging` its staging folder.
pub fn convert(
    data: &VortexData,
    game: &dyn GameSupport,
    existing: &GameState,
    downloads: &DownloadIndex,
    our_tools: Option<&GameTools>,
    staging: &Path,
) -> Converted {
    let id = game.id();
    let vortex_staging = data.staging(id);
    let game_dir = data.game_path(id);
    let all = data.mods(id);
    let mut c = Converted {
        game: id.to_string(),
        game_dir: game_dir.clone(),
        method: data.activator(id),
        last_active: data.last_active_profile(id),
        ..Default::default()
    };

    // Ids: the staging folder name, unless Vortex RS has that mod already.
    let mut taken: BTreeMap<String, ModEntry> = existing.mods.clone();
    let mut new_ids: Vec<(&String, &Value, String)> = Vec::new();
    for (vid, m) in &all {
        let folder = text(m.get("installationPath")).unwrap_or_else(|| (*vid).clone());
        let attrs = m.get("attributes").cloned().unwrap_or(Value::Null);
        let name = mod_name(&attrs, &folder);
        if existing.mods.contains_key(&folder) || existing.collections.values().any(|c| c.folder == folder) {
            c.ids.insert((*vid).clone(), folder.clone());
            c.by_folder.insert(folder.clone(), folder);
            c.already.push(name);
            continue;
        }
        let from = match confined_rel(&folder) {
            Some(rel) if rel.components().count() == 1 => vortex_staging.join(rel),
            _ => {
                c.missing.push(name);
                continue;
            }
        };
        if !from.is_dir() {
            c.missing.push(name);
            continue;
        }
        let ours = if sanitize_file_name(&folder) == folder && !taken.contains_key(&folder) && !staging.join(&folder).exists() {
            folder.clone()
        } else {
            crate::state::unique_folder(&taken, staging, &folder)
        };
        taken.insert(ours.clone(), placeholder(&ours));
        c.ids.insert((*vid).clone(), ours.clone());
        c.by_folder.insert(folder.clone(), ours.clone());
        c.folders.push((from, ours.clone()));
        new_ids.push((vid, m, ours));
    }

    for (vid, m, ours) in &new_ids {
        let attrs = m.get("attributes").cloned().unwrap_or(Value::Null);
        let mod_type = text(m.get("type")).unwrap_or_default();
        if mod_type == "collection" {
            if let Some(entry) = convert_collection(game, &attrs, ours, &vortex_staging.join(text(m.get("installationPath")).unwrap_or_else(|| (*vid).clone())))
            {
                c.collections.insert(entry.slug.clone(), entry);
            }
            continue;
        }
        let a = |k: &str| attrs.get(k);
        let nexus = (text(a("source")).as_deref() == Some("nexus"))
            .then(|| {
                let domain = text(a("downloadGame"))
                    .and_then(|g| games::by_id(&g))
                    .map(|g| g.nexus_domain().to_string())
                    .unwrap_or_else(|| game.nexus_domain().to_string());
                Some(NexusRef { domain, mod_id: number(a("modId"))?, file_id: number(a("fileId"))? })
            })
            .flatten();
        let rules = m
            .get("rules")
            .and_then(Value::as_array)
            .map(|rules| {
                rules
                    .iter()
                    .filter_map(|r| {
                        let kind = rule_kind(r.get("type")?.as_str()?)?;
                        let other = resolve_reference(r.get("reference")?, &all)?;
                        let target = c.ids.get(&other)?.clone();
                        (target != *ours).then_some(ModRule { kind, target })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let file_overrides = strings(m.get("fileOverrides"))
            .iter()
            .filter_map(|p| override_rel(game, &mod_type, game_dir.as_deref(), p))
            .collect();
        let mut attributes: Map<String, Value> = attrs.as_object().cloned().unwrap_or_default();
        attributes.insert("importedFrom".into(), Value::String("Vortex".into()));
        if **vid != *ours {
            attributes.insert("vortexModId".into(), Value::String((*vid).clone()));
        }
        if let Some(tweaks) = m.get("enabledINITweaks").filter(|t| t.as_array().is_some_and(|a| !a.is_empty())) {
            attributes.insert("enabledINITweaks".into(), tweaks.clone());
        }
        let choices = a("installerChoices")
            .filter(|v| v.get("type").and_then(Value::as_str) == Some("fomod"))
            .and_then(|v| serde_json::from_value::<FomodChoices>(v.clone()).ok());
        let patches = a("patches").and_then(Value::as_object).map(|p| {
            p.iter().filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string()))).collect::<BTreeMap<_, _>>()
        });
        let entry = ModEntry {
            id: ours.clone(),
            name: mod_name(&attrs, ours),
            version: text(a("version")),
            mod_type,
            enabled: false,
            installed_at: time(a("installTime")).unwrap_or_else(Utc::now),
            archive_name: text(a("fileName")),
            archive_md5: text(a("fileMD5")),
            archive_size: number(a("fileSize")),
            nexus,
            collection: None,
            tag: text(a("referenceTag")),
            author: text(a("author")),
            category: text(a("category")).and_then(|c| data.category_name(id, &c)),
            installer: String::new(),
            installer_choices: choices,
            patches: patches.filter(|p| !p.is_empty()),
            file_list_hash: None,
            file_overrides,
            rules,
            attributes,
        };
        c.mods.insert(ours.clone(), entry);
    }

    // Collection members: the collection mod's requires/recommends rules.
    for (vid, m, _) in &new_ids {
        if m.get("type").and_then(Value::as_str) != Some("collection") {
            continue;
        }
        let Some(slug) = c.collections.values().find(|e| Some(&e.folder) == c.ids.get(*vid)).map(|e| e.slug.clone()) else {
            continue;
        };
        for r in m.get("rules").and_then(Value::as_array).into_iter().flatten() {
            if !matches!(r.get("type").and_then(Value::as_str), Some("requires" | "recommends")) {
                continue;
            }
            let Some(reference) = r.get("reference") else { continue };
            let Some(member) = resolve_reference(reference, &all).and_then(|v| c.ids.get(&v).cloned()) else { continue };
            if let Some(entry) = c.mods.get_mut(&member) {
                entry.collection = Some(slug.clone());
                if entry.tag.is_none() {
                    entry.tag = text(reference.get("tag"));
                }
            }
        }
    }

    // Profiles.
    let file_names = profile_file_names(game, game_dir.as_deref());
    for (pid, p) in data.profiles(id) {
        let mut enabled = BTreeSet::new();
        for (m, state) in entries(p.get("modState")) {
            if flag(state.get("enabled"))
                && let Some(ours) = c.ids.get(m)
            {
                enabled.insert(ours.clone());
            }
        }
        let mut load_orders = StoredOrders::new();
        if let Some(order) = data.get(&["persistent", "loadOrder", pid]).and_then(|v| map_order(v, &c.ids)) {
            load_orders.insert(DEFAULT_LOAD_ORDER_ID.to_string(), order);
        }
        for (lo, order) in entries(data.get(&["persistent", "loadOrders", pid])) {
            if let Some(order) = map_order(order, &c.ids) {
                load_orders.insert(lo.clone(), order);
            }
        }
        let dir = data.profile_dir(id, pid);
        let files = file_names.iter().filter_map(|n| find_ci(&dir, n).map(|f| (f, n.clone()))).collect();
        let last = time(p.get("lastActivated"));
        c.profiles.push(ConvertedProfile {
            vortex_id: pid.clone(),
            profile: Profile {
                id: sanitize_file_name(pid),
                name: text(p.get("name")).unwrap_or_else(|| pid.clone()),
                created_at: last.unwrap_or_else(Utc::now),
                last_activated: last,
                enabled: BTreeSet::new(),
                collection: None,
                pending_plugin_setup: Vec::new(),
                local_game_settings: flag(at(p, &["features", "local_game_settings"])),
                local_saves: flag(at(p, &["features", "local_saves"])),
                local_loot_rules: flag(at(p, &["features", "local_loot_rules"])),
            },
            enabled,
            load_orders,
            files,
        });
    }

    // Downloads, used where they are.
    let known: BTreeSet<String> = downloads.files.values().map(|d| d.path.to_string_lossy().to_lowercase()).collect();
    for (did, d, path) in data.downloads(id) {
        if !path.is_file() || known.contains(&path.to_string_lossy().to_lowercase()) {
            continue;
        }
        let entry_id = format!("vortex:{did}");
        if downloads.files.contains_key(&entry_id) {
            continue;
        }
        let ids = at(d, &["modInfo", "nexus", "ids"]);
        let nexus = ids.and_then(|ids| {
            Some(NexusRef {
                domain: text(ids.get("gameId")).unwrap_or_else(|| game.nexus_domain().to_string()),
                mod_id: number(ids.get("modId"))?,
                file_id: number(ids.get("fileId"))?,
            })
        });
        let size = number(d.get("size")).or_else(|| fs::metadata(&path).ok().map(|m| m.len())).unwrap_or(0);
        c.downloads.push(DownloadEntry {
            id: entry_id,
            file_name: path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
            size,
            md5: text(d.get("fileMD5")),
            nexus,
            origin: DownloadOrigin::Vortex,
            finished_at: time(d.get("fileTime")).unwrap_or_else(Utc::now),
            name: text(at(d, &["modInfo", "nexus", "fileInfo", "name"])).or_else(|| text(at(d, &["modInfo", "name"]))),
            version: text(at(d, &["modInfo", "version"])).or_else(|| text(at(d, &["modInfo", "nexus", "fileInfo", "version"]))),
            path,
        });
    }

    // Tools.
    for (tid, t) in entries(data.get(&["settings", "gameMode", "discovered", id, "tools"])) {
        if our_tools.and_then(|o| o.get(tid)).is_some_and(|e| e.path.is_some() || e.custom) {
            continue;
        }
        let custom = flag(t.get("custom"));
        let path = text(t.get("path")).map(PathBuf::from);
        if path.is_none() && !custom && !flag(t.get("hidden")) {
            continue;
        }
        let environment = entries(t.get("environment")).filter_map(|(k, v)| text(Some(v)).map(|v| (k.clone(), v))).collect();
        let on_start = match t.get("onStart").and_then(Value::as_str) {
            Some("hide") => OnStart::Hide,
            Some("hide_recover") => OnStart::HideRecover,
            Some("close") => OnStart::Close,
            _ => OnStart::Nothing,
        };
        let defined = game.tools().iter().any(|d| d.id == tid.as_str());
        c.tools.insert(
            tid.clone(),
            ToolEntry {
                name: (custom || !defined).then(|| text(t.get("name"))).flatten(),
                path,
                parameters: t.get("parameters").map(|_| strings(t.get("parameters"))).filter(|p| !p.is_empty()),
                working_directory: text(t.get("workingDirectory")).map(PathBuf::from),
                environment,
                hidden: flag(t.get("hidden")),
                custom: custom || !defined,
                manual: false,
                shell: t.get("shell").and_then(Value::as_bool),
                exclusive: t.get("exclusive").and_then(Value::as_bool),
                on_start,
            },
        );
    }
    if let Some(v) = data.get(&["settings", "interface", "primaryTool"]).and_then(|p| p.get(id)) {
        c.primary_tool = Some(text(Some(v)));
    }
    let pinned: BTreeSet<String> = entries(data.get(&["settings", "interface", "tools", "pinned", id]))
        .filter(|(_, v)| v.as_bool() == Some(true))
        .map(|(k, _)| k.clone())
        .collect();
    let order = strings(data.get(&["settings", "interface", "tools", "order", id]));
    c.pinned = order.iter().filter(|t| pinned.contains(*t)).cloned().collect();
    c.pinned.extend(pinned.iter().filter(|t| !order.contains(t)).cloned());
    c
}

/// A Vortex collection mod as Vortex RS's collection record.
fn convert_collection(game: &dyn GameSupport, attrs: &Value, folder: &str, vortex_folder: &Path) -> Option<CollectionEntry> {
    let slug = text(attrs.get("collectionSlug"))?;
    let manifest: Option<CollectionJson> =
        fs::read(vortex_folder.join("collection.json")).ok().and_then(|b| serde_json::from_slice(&b).ok());
    let required = manifest.as_ref().map(|m| m.mods.iter().filter(|x| !x.optional).count()).unwrap_or(0);
    let optional = manifest.as_ref().map(|m| m.mods.len() - required).unwrap_or(0);
    let installed = time(attrs.get("installTime")).unwrap_or_else(Utc::now);
    Some(CollectionEntry {
        name: text(attrs.get("customFileName"))
            .or_else(|| text(attrs.get("name")))
            .or_else(|| manifest.as_ref().map(|m| m.info.name.clone()))
            .unwrap_or_else(|| slug.clone()),
        revision: number(attrs.get("revisionNumber")).unwrap_or(0) as u32,
        author: text(attrs.get("author")).or_else(|| manifest.as_ref().map(|m| m.info.author.clone())),
        summary: text(attrs.get("shortDescription")),
        tile_image: text(attrs.get("pictureUrl")),
        folder: folder.to_string(),
        installed_at: installed,
        completed_at: Some(installed),
        required,
        optional,
        failed: Vec::new(),
        failures: Vec::new(),
        unusable: Vec::new(),
        with_optional: false,
        load_order: manifest.as_ref().and_then(|m| m.load_orders()),
        plugin_setup: game.loot().and(manifest.as_ref()).map(|m| m.plugin_setup()),
        skip_plugin_rules: false,
        slug,
    })
}

// ----- into Vortex RS's state -------------------------------------------------------

/// What [`merge`] did with the profiles: Vortex profile id → Vortex RS's.
#[derive(Debug, Clone, Default)]
pub struct Merged {
    pub profiles: HashMap<String, String>,
    /// Vortex's active profile became the active one.
    pub took_active: bool,
}

/// Is this Vortex RS state still empty (no mods, nothing but the first profile)?
pub fn is_fresh(state: &GameState) -> bool {
    state.mods.is_empty() && state.collections.is_empty() && state.profiles.len() <= 1
}

/// Add the converted mods, collections and profiles to `state`. A game
/// Vortex RS hasn't managed yet takes Vortex's profiles as they are, with
/// Vortex's active one active; otherwise they are added beside the
/// user's, inactive.
pub fn merge(state: &mut GameState, c: &Converted) -> Merged {
    let mut merged = Merged::default();
    let fresh = is_fresh(state) && !c.profiles.is_empty();
    for (id, m) in &c.mods {
        state.mods.entry(id.clone()).or_insert_with(|| m.clone());
    }
    for (slug, e) in &c.collections {
        state.collections.entry(slug.clone()).or_insert_with(|| e.clone());
    }
    if fresh {
        state.profiles.clear();
    }
    for cp in &c.profiles {
        let mut p = cp.profile.clone();
        let mut id = p.id.clone();
        let mut n = 1;
        while state.profiles.contains_key(&id) {
            n += 1;
            id = format!("{}-{n}", p.id);
        }
        p.id = id.clone();
        p.name = state.unique_profile_name(&p.name, None);
        p.enabled = cp.enabled.iter().filter(|m| state.mods.contains_key(*m)).cloned().collect();
        merged.profiles.insert(cp.vortex_id.clone(), id.clone());
        state.profiles.insert(id, p);
    }
    if fresh {
        let active = c
            .last_active
            .as_ref()
            .and_then(|v| merged.profiles.get(v))
            .cloned()
            .or_else(|| state.profiles.values().max_by_key(|p| p.last_activated).map(|p| p.id.clone()))
            .unwrap_or_default();
        let enabled = state.profiles.get(&active).map(|p| p.enabled.clone()).unwrap_or_default();
        for m in state.mods.values_mut() {
            m.enabled = enabled.contains(&m.id);
        }
        if let Some(p) = state.profiles.get_mut(&active) {
            // The mods' own flags are the truth for the active profile.
            p.enabled.clear();
        }
        state.active_profile = active;
        merged.took_active = true;
    }
    state.ensure_profiles();
    merged
}

// ----- staged files ---------------------------------------------------------------

/// Size of everything below `dir`: (files, bytes).
pub fn folder_size(dir: &Path) -> (u64, u64) {
    walkdir::WalkDir::new(dir)
        .min_depth(1)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
        .fold((0, 0), |(n, b), e| (n + 1, b + e.metadata().map(|m| m.len()).unwrap_or(0)))
}

/// How a folder came over.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Transferred {
    pub files: u64,
    pub bytes: u64,
    /// Files copied although linking was asked for (the link failed).
    pub copied: u64,
}

/// Bring the folder `from` over to `to`, which must not exist yet: every
/// file hard linked (`link`), or copied. A link that fails is a copy.
/// `progress(bytes)` after each file. On an error what was made is removed.
pub fn transfer_folder(from: &Path, to: &Path, link: bool, progress: &mut dyn FnMut(u64)) -> Result<Transferred> {
    if to.exists() {
        anyhow::bail!("{} exists already", to.display());
    }
    let mut done = Transferred::default();
    let result = (|| -> Result<()> {
        fs::create_dir_all(to)?;
        for e in walkdir::WalkDir::new(from).min_depth(1) {
            let e = e?;
            let rel = e.path().strip_prefix(from)?;
            let dest = to.join(rel);
            if e.file_type().is_dir() {
                fs::create_dir_all(&dest)?;
                continue;
            }
            if !e.file_type().is_file() {
                continue;
            }
            let size = e.metadata().map(|m| m.len()).unwrap_or(0);
            let linked = link && fs::hard_link(e.path(), &dest).is_ok();
            if !linked {
                fs::copy(e.path(), &dest).map_err(|err| anyhow::anyhow!("copying {}: {err}", e.path().display()))?;
                if link {
                    done.copied += 1;
                }
            }
            done.files += 1;
            done.bytes += size;
            progress(size);
        }
        Ok(())
    })();
    if let Err(e) = result {
        let _ = fs::remove_dir_all(to);
        return Err(e);
    }
    Ok(done)
}

// ----- deployment ---------------------------------------------------------------------

/// One file of a Vortex deployment manifest (`IDeployedFile`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DeployedFile {
    pub rel_path: String,
    /// The mod's staging folder name (`source`).
    pub source: String,
    /// The mod's own folder in the deployment root, for unmerged mods.
    pub target: Option<String>,
    /// Modification time Vortex recorded, ms.
    pub time: Option<f64>,
    pub merged: bool,
}

/// A `vortex.deployment*.json` in one of the game's deployment roots.
#[derive(Debug, Clone, Default)]
pub struct VortexManifest {
    pub path: PathBuf,
    pub dir: PathBuf,
    pub method: Option<String>,
    pub files: Vec<DeployedFile>,
}

/// Vortex's deployment manifests for the game in `game_dir`.
pub fn vortex_manifests(game: &dyn GameSupport, game_dir: &Path) -> Vec<VortexManifest> {
    let mut out = Vec::new();
    for dir in games::deployment_roots(game, game_dir) {
        for path in deploy::vortex_manifest_paths(&dir) {
            let Ok(Some(v)) = crate::fsops::read_json::<Value>(&path) else { continue };
            let files = v
                .get("files")
                .and_then(Value::as_array)
                .map(|files| {
                    files
                        .iter()
                        .filter_map(|f| {
                            Some(DeployedFile {
                                rel_path: text(f.get("relPath"))?,
                                source: text(f.get("source"))?,
                                target: text(f.get("target")),
                                time: f.get("time").and_then(Value::as_f64),
                                merged: f.get("merged").and_then(Value::as_array).is_some_and(|m| !m.is_empty()),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            out.push(VortexManifest { method: text(v.get("deploymentMethod")), path, dir: dir.clone(), files });
        }
    }
    out
}

/// Files Vortex has deployed in all its manifests.
pub fn deployed_count(manifests: &[VortexManifest]) -> usize {
    manifests.iter().map(|m| m.files.len()).sum()
}

/// What taking over a deployment did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Adopted {
    pub files: usize,
    /// Of those, the ones that are links to Vortex RS's staged files.
    pub linked: usize,
    /// Changed since Vortex deployed them (the next deployment asks about them).
    pub changed: usize,
    /// Originals Vortex moved aside (`.vortex_backup`), restored on purge.
    pub backups: usize,
}

/// Mods merged from several (upstream `__merged`) have no staged file: the
/// deployed file is taken over on its own.
pub const MERGED_MOD: &str = "__vortex_merged";

fn mtime_ns(md: &fs::Metadata) -> Option<u64> {
    let since = md.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    u64::try_from(since.as_nanos()).ok()
}

/// Vortex's deployment method by its id: links can be taken over, moved
/// files can't (they are gone from Vortex's staging folder).
pub fn vortex_method(id: Option<&str>) -> Option<deploy::DeployMethod> {
    match id {
        None | Some("hardlink_activator") => Some(deploy::DeployMethod::Hardlink),
        Some(id) if id.starts_with("symlink_activator") => Some(deploy::DeployMethod::Symlink),
        _ => None,
    }
}

/// The method of Vortex's deployment, when every manifest can be taken over
/// with the same one.
pub fn adoptable(manifests: &[VortexManifest]) -> Option<deploy::DeployMethod> {
    let mut methods = manifests.iter().filter(|m| !m.files.is_empty()).map(|m| vortex_method(m.method.as_deref()));
    let first = methods.next().unwrap_or(Some(deploy::DeployMethod::Hardlink))?;
    methods.all(|m| m == Some(first)).then_some(first)
}

/// Take over the files Vortex deployed: they go into Vortex RS's
/// deployment manifest as if Vortex RS had deployed them (`ids`: Vortex
/// mod folder → Vortex RS mod id), so the next deployment keeps, replaces
/// or removes them and purge takes them out.
///
/// Hard links: a file that is the staged file, or still has the time Vortex
/// recorded, is ours; one changed since is recorded as changed, so the next
/// deployment asks about it. Symbolic links are recorded with what they
/// point to (Vortex's staged file): the next deployment points them at
/// Vortex RS's staged file.
///
/// Vortex's manifests are left as they are and recorded as taken over, so
/// Vortex RS deploys again ([`deploy::vortex_deployed_not_adopted`]).
pub fn adopt_deployment(
    manifests: &[VortexManifest],
    game_dir: &Path,
    staging: &Path,
    ids: &HashMap<String, String>,
    manifest_path: &Path,
) -> Result<Adopted> {
    let Some(method) = adoptable(manifests) else {
        anyhow::bail!("Vortex moved its files into the game folder (move deployment): purge them in Vortex first")
    };
    let mut manifest: Manifest = crate::fsops::read_json(manifest_path)?.unwrap_or_default();
    if manifest.files.is_empty() {
        manifest.method = method;
    } else if manifest.method != method {
        anyhow::bail!(
            "Vortex RS has deployed with {} and Vortex with {}: purge in Vortex RS or in Vortex first",
            manifest.method.name(),
            method.name()
        );
    }
    manifest.game_dir = game_dir.to_path_buf();
    manifest.staging = Some(staging.to_path_buf());
    let mut report = Adopted::default();
    for vm in manifests {
        for f in &vm.files {
            let Some(rel) = confined_rel(&f.rel_path).filter(|r| !r.as_os_str().is_empty()) else { continue };
            let sub = f.target.as_deref().and_then(confined_rel).unwrap_or_default();
            let target = vm.dir.join(&sub).join(&rel);
            let Ok(md) = fs::metadata(&target) else { continue };
            if !md.is_file() || manifest.files.contains_key(&target) {
                continue;
            }
            let merged = f.merged || f.source == "__merged";
            let (mod_id, staged) = if merged {
                (MERGED_MOD.to_string(), staging.join(MERGED_MOD).join(&rel))
            } else {
                let id = ids.get(&f.source).cloned().unwrap_or_else(|| f.source.clone());
                let staged = staging.join(&id).join(&rel);
                (id, staged)
            };
            let now = mtime_ns(&md);
            let (source, linked, unchanged) = match method {
                deploy::DeployMethod::Symlink => match fs::read_link(&target) {
                    Ok(to) => (to, true, true),
                    // Not a link any more: replaced by the user.
                    Err(_) => (staged, false, false),
                },
                _ => {
                    let linked = same_file::is_same_file(&target, &staged).unwrap_or(false);
                    let recorded = f.time.map(|ms| (ms * 1_000_000.0) as u64);
                    let unchanged = linked
                        || match (now, recorded) {
                            (Some(n), Some(r)) => n.abs_diff(r) < 2_000_000,
                            _ => fs::metadata(&staged).is_ok_and(|s| s.len() == md.len()),
                        };
                    (staged, linked, unchanged)
                }
            };
            let mtime = if unchanged { now } else { f.time.map(|ms| (ms * 1_000_000.0) as u64).or(Some(0)) };
            manifest.files.insert(target.clone(), ManifestFile { mod_id, source, size: md.len(), mtime, file_id: None });
            report.files += 1;
            report.linked += usize::from(linked);
            report.changed += usize::from(!unchanged);
            let mut backup = target.clone().into_os_string();
            backup.push(deploy::BACKUP_SUFFIX);
            let backup = PathBuf::from(backup);
            if backup.is_file() && !manifest.backups.contains_key(&target) {
                manifest.backups.insert(target.clone(), backup);
                report.backups += 1;
            }
            // Folders below the root: removed on purge once empty.
            let mut parent = target.parent();
            while let Some(p) = parent.filter(|p| p.starts_with(&vm.dir) && *p != vm.dir) {
                manifest.created_dirs.insert(p.to_path_buf());
                parent = p.parent();
            }
        }
        if let Ok(md) = fs::metadata(&vm.path) {
            manifest.adopted.retain(|a| a.path != vm.path);
            manifest.adopted.push(AdoptedManifest { path: vm.path.clone(), size: md.len(), modified: mtime_ns(&md) });
        }
    }
    manifest.deployed_at = Some(Utc::now());
    crate::fsops::write_json_atomic(manifest_path, &manifest)?;
    Ok(report)
}

#[cfg(test)]
mod tests;
