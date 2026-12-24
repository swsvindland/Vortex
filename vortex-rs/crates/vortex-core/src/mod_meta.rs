//! What the Mods page shows and edits about a mod beyond enabling and
//! removing it: the attributes upstream's table attributes write (name,
//! version, variant, author, source, category, notes, highlight, size,
//! content), endorsing and tracking on Nexus Mods (`nexus_integration`
//! `endorseModImpl`, `refreshEndorsements`, `util/tracking.tsx`), the mod
//! details from Nexus Mods (`retrieveModInfo`) and the content column
//! (`extensions/mod-content`).
//!
//! Attributes keep upstream's names (`customFileName`, `notes`, `color`,
//! `icon`, `endorsed`, `modSize`, `content`, …) in `ModEntry::attributes`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use anyhow::{Result, anyhow};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::engine::{Engine, Level};
use crate::nexus::NexusError;
use crate::state::ModEntry;

/// The Mods table's saved layout (upstream `settings.tables.mods`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TableSettings {
    /// Columns the user changed, by column id.
    pub columns: BTreeMap<String, ColumnSettings>,
    /// The column sorted by (`None`: by name) and whether descending.
    pub sort_by: Option<String>,
    pub sort_desc: bool,
    /// The column grouped by.
    pub group_by: Option<String>,
    /// Group values folded away, by column.
    pub collapsed_groups: BTreeSet<String>,
    /// Category filter: category ids, `"__unassigned"` for "<Unassigned>".
    pub category_filter: BTreeSet<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ColumnSettings {
    /// Shown (`None`: the column's default).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Width in pixels (`None`: the column's default).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<f32>,
}

/// What the Mods page reads about Nexus Mods (in the snapshot).
#[derive(Debug, Clone, Default)]
pub struct MetaView {
    /// Mods the user tracks on Nexus Mods, as `(domain, mod id)`; `None`
    /// until fetched.
    pub tracked: Option<Arc<HashSet<(String, u64)>>>,
    /// Long descriptions fetched from Nexus Mods, by mod id. Kept in memory
    /// only: they are large, and are fetched again when a mod is looked at.
    pub descriptions: HashMap<String, String>,
    /// Mods whose content (the "Content" column) is being worked out.
    pub content_pending: usize,
}

/// Bookkeeping that is not shown.
#[derive(Default)]
pub(crate) struct MetaState {
    /// Mods whose details were asked from Nexus Mods this run.
    info_asked: Mutex<HashSet<String>>,
    /// Mods queued for the content column.
    content_queued: Mutex<HashSet<String>>,
}

/// The name a mod shows: the one the user gave it, else its own
/// (upstream `modName`: `customFileName` first).
pub fn display_name(m: &ModEntry) -> &str {
    m.attributes.get("customFileName").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or(&m.name)
}

/// `author`, and the uploader when it differs, joined with " & " (the
/// "Author" column's value).
pub fn authors(m: &ModEntry) -> String {
    let mut out: Vec<&str> = Vec::new();
    if let Some(a) = m.author.as_deref().filter(|a| !a.is_empty()) {
        out.push(a);
    }
    if let Some(u) = m.attributes.get("uploader").and_then(Value::as_str).filter(|u| !u.is_empty())
        && !out.contains(&u)
    {
        out.push(u);
    }
    out.join(" & ")
}

/// Where a mod came from (`source`): what upstream calls it.
pub fn source_id(m: &ModEntry) -> Option<&str> {
    match m.attributes.get("source").and_then(Value::as_str) {
        Some(s) => Some(s),
        None if m.nexus.is_some() => Some("nexus"),
        None => None,
    }
}

/// The sources a mod can have (upstream `registerModSource`): (id, name).
pub const MOD_SOURCES: [(&str, &str); 4] =
    [("nexus", "Nexus Mods"), ("website", "Website"), ("user-generated", "User-Generated"), ("unsupported", "Other")];

/// The "Source" column's text.
pub fn source_name(m: &ModEntry) -> &'static str {
    let id = source_id(m);
    MOD_SOURCES.iter().find(|(s, _)| Some(*s) == id).map(|(_, n)| *n).unwrap_or("None")
}

/// The mod's endorsement as upstream stores it: "Endorsed", "Abstained",
/// "Undecided" or "pending"; `None` when it isn't a Nexus Mods mod.
pub fn endorsed(m: &ModEntry) -> Option<&str> {
    if m.nexus.is_none() || m.mod_type == "collection" {
        return None;
    }
    Some(m.attributes.get("endorsed").and_then(Value::as_str).unwrap_or("Undecided"))
}

/// Milliseconds since the epoch of an attribute (`enabledTime`, …).
pub fn time_attr(m: &ModEntry, key: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    let ms = m.attributes.get(key).and_then(Value::as_i64)?;
    chrono::DateTime::from_timestamp_millis(ms)
}

/// The highlight colours (`highlight-1` … `highlight-8`) and their CSS values.
pub const HIGHLIGHT_COLORS: [(&str, u32); 8] = [
    ("highlight-1", 0x6610f2),
    ("highlight-2", 0x9f0dff),
    ("highlight-3", 0xff00ba),
    ("highlight-4", 0xdcff0d),
    ("highlight-5", 0x13c8c4),
    ("highlight-6", 0xff1c38),
    ("highlight-7", 0x26ff41),
    ("highlight-8", 0x262aff),
];
pub const HIGHLIGHT_DEFAULT: &str = "highlight-default";

/// The highlight icons, in upstream's order.
pub const HIGHLIGHT_ICONS: [&str; 13] = [
    "highlight-conflict",
    "highlight-patch",
    "highlight-shield",
    "highlight-map",
    "highlight-lab",
    "highlight-flag",
    "highlight-temple",
    "highlight-home",
    "highlight-person",
    "highlight-visuals",
    "highlight-tool",
    "highlight-ui",
    "highlight",
];

// ----- content ------------------------------------------------------------------

/// Content types in display order with their tooltips (mod-content `typeDescription`).
pub const CONTENT_TYPES: [(&str, &str); 14] = [
    ("plugin", "Game Plugins"),
    ("interface", "Interface"),
    ("texture", "Textures"),
    ("mesh", "Meshes"),
    ("animation", "Animations"),
    ("map", "Game Map"),
    ("music", "Music & Sound"),
    ("shader", "Graphics Shaders"),
    ("archive", "Asset Bundle"),
    ("script", "Scripts"),
    ("extender", "Extends modding capabilities"),
    ("config", "Configuration"),
    ("executable", "Executable (Tools and such)"),
    ("fomod", "Installed using a FOMOD installer"),
];

const EXTENDER_GAMES: [&str; 10] = [
    "oblivion",
    "skyrim",
    "skyrimse",
    "skyrimvr",
    "fallout3",
    "falloutnv",
    "fallout4",
    "fallout4vr",
    "enderal",
    "enderalspecialedition",
];

/// The content type of one file (mod-content `fileTypes`: the first entry
/// whose extension and condition match).
pub fn content_type(game: &str, path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_string_lossy().to_lowercase();
    let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    Some(match ext.as_str() {
        "dds" | "tga" | "ytd" => "texture",
        "exe" | "bat" | "cmd" | "jar" => "executable",
        "py" if game == "thesims4" => "script",
        "py" => "executable",
        "swf" | "gfx" => "interface",
        "xml" | "ini" | "ymt" | "meta" => "config",
        "json" if name == "manifest.json" => return None,
        "json" => "config",
        "wav" | "mp3" | "ogg" | "xwm" | "fuz" | "sfx" | "midi" | "bmu" | "awc" => "music",
        "png" | "jpg" if ["stardewvalley", "darksouls2", "intothebreach"].contains(&game) => "texture",
        "unity3d" | "arc" | "pak" | "bsa" | "ba2" | "package" | "hak" | "rpf" => "archive",
        "tri" | "nif" => "mesh",
        "esp" | "esm" | "esl" | "mod" => "plugin",
        "bpi" | "blueprint" | "trayitem" | "ion" | "householdbinary" | "sgi" | "hhi" | "room" | "rmi" => "plugin",
        "pex" | "ts4script" | "lua" => "script",
        "dll" if EXTENDER_GAMES.contains(&game) => "extender",
        "dll" if game == "stardewvalley" => "plugin",
        "hkx" | "ani" => "animation",
        "asi" => "extender",
        _ => return None,
    })
}

/// A mod folder's content types in display order, and whether it has no
/// files at all.
pub fn classify_content(game: &str, dir: &Path, fomod_choices: bool) -> (Vec<String>, bool) {
    let mut found = HashSet::new();
    let mut files = 0usize;
    for e in walkdir::WalkDir::new(dir).into_iter().filter_map(|e| e.ok()).filter(|e| e.file_type().is_file()) {
        files += 1;
        if let Some(t) = content_type(game, e.path()) {
            found.insert(t);
        }
    }
    if fomod_choices {
        found.insert("fomod");
    }
    let types = CONTENT_TYPES.iter().filter(|(t, _)| found.contains(t)).map(|(t, _)| t.to_string()).collect();
    (types, files == 0)
}

// ----- engine -------------------------------------------------------------------------

/// The Nexus Mods mod of a mod: (domain, mod id).
fn nexus_mod(m: &ModEntry) -> Option<(String, u64)> {
    m.nexus.as_ref().filter(|_| m.mod_type != "collection").map(|n| (n.domain.clone(), n.mod_id))
}

impl Engine {
    /// Set (or with `None` remove) an attribute of mods, by upstream's name.
    /// `version` and `author` are the mod's own fields; `category` also drops
    /// the category name a collection gave it.
    pub fn set_mod_attribute(&self, ids: &[String], key: &str, value: Option<Value>) {
        let value = value.filter(|v| !v.is_null() && v.as_str().is_none_or(|s| !s.is_empty()));
        self.mutate_persisted(|s| {
            for id in ids {
                let Some(m) = s.game_state.mods.get_mut(id) else { continue };
                match key {
                    "version" => m.version = value.as_ref().and_then(Value::as_str).map(String::from),
                    "author" => m.author = value.as_ref().and_then(Value::as_str).map(String::from),
                    _ => {
                        if key == "category" {
                            m.category = None;
                        }
                        match &value {
                            Some(v) => {
                                m.attributes.insert(key.to_string(), v.clone());
                            }
                            None => {
                                m.attributes.remove(key);
                            }
                        }
                    }
                }
            }
        });
    }

    /// "Calculate" in the "Mod Size" column: the staging folder's size.
    pub fn calculate_mod_size(self: &Arc<Self>, id: &str) {
        let Some(game) = self.game() else { return };
        let dir = self.paths.staging(game.id()).join(id);
        let (this, id) = (self.clone(), id.to_string());
        self.spawn(async move {
            let size = tokio::task::spawn_blocking(move || {
                walkdir::WalkDir::new(dir)
                    .into_iter()
                    .filter_map(|e| e.ok())
                    .filter(|e| e.file_type().is_file())
                    .filter_map(|e| e.metadata().ok())
                    .map(|m| m.len())
                    .sum::<u64>()
            })
            .await?;
            this.set_mod_attribute(&[id], "modSize", Some(json!(size)));
            Ok(())
        });
    }

    /// Work out the content of mods that don't have it yet, off the UI
    /// thread (upstream does it when the "Content" column draws a mod).
    pub fn ensure_mod_content(self: &Arc<Self>, ids: Vec<String>) {
        let Some(game) = self.game() else { return };
        let todo: Vec<(String, bool)> = {
            let s = self.snapshot();
            let mut queued = self.mod_meta.content_queued.lock();
            ids.into_iter()
                .filter_map(|id| {
                    let m = s.game_state.mods.get(&id)?;
                    (m.mod_type != "collection" && !m.attributes.contains_key("content") && queued.insert(id.clone()))
                        .then(|| (id, m.installer_choices.is_some()))
                })
                .collect()
        };
        if todo.is_empty() {
            return;
        }
        let staging = self.paths.staging(game.id());
        let game_id = game.id().to_string();
        let this = self.clone();
        self.mutate(|s| s.mod_meta.content_pending += todo.len());
        self.spawn(async move {
            let mut batch: Vec<(String, Vec<String>, bool)> = Vec::new();
            let mut last = std::time::Instant::now();
            let total = todo.len();
            for (i, (id, fomod)) in todo.into_iter().enumerate() {
                let (dir, g) = (staging.join(&id), game_id.clone());
                let (types, empty) = tokio::task::spawn_blocking(move || classify_content(&g, &dir, fomod)).await?;
                batch.push((id, types, empty));
                // Upstream writes them in batches, every 500 ms.
                if last.elapsed() >= std::time::Duration::from_millis(500) || i + 1 == total {
                    let done = std::mem::take(&mut batch);
                    let n = done.len();
                    this.mutate_persisted(|s| {
                        for (id, types, empty) in &done {
                            if let Some(m) = s.game_state.mods.get_mut(id) {
                                m.attributes.insert("content".into(), json!(types));
                                m.attributes.insert("noContent".into(), json!(empty));
                            }
                        }
                        s.mod_meta.content_pending = s.mod_meta.content_pending.saturating_sub(n);
                    });
                    let mut queued = this.mod_meta.content_queued.lock();
                    for (id, _, _) in &done {
                        queued.remove(id);
                    }
                    last = std::time::Instant::now();
                }
            }
            Ok(())
        });
    }

    /// "Refresh Content": work it out again.
    pub fn refresh_mod_content(self: &Arc<Self>, ids: Vec<String>) {
        self.mutate_persisted(|s| {
            for id in &ids {
                if let Some(m) = s.game_state.mods.get_mut(id) {
                    m.attributes.remove("content");
                    m.attributes.remove("noContent");
                }
            }
        });
        self.ensure_mod_content(ids);
    }

    // ----- endorsing and tracking --------------------------------------------------

    /// The endorse button: endorse the mod, or take it back when it is
    /// endorsed (upstream `endorseModImpl`). Only ever on the user's click.
    pub fn endorse_mod(self: &Arc<Self>, id: &str) {
        let Some(m) = self.snapshot().game_state.mods.get(id).cloned() else { return };
        let Some((domain, mod_id)) = nexus_mod(&m) else {
            tracing::warn!(id, "tried to endorse unknown mod");
            return;
        };
        if !self.nexus.has_api_key() {
            self.notify(Level::Error, "An error occurred endorsing a mod: You are not logged in to Nexus Mods!");
            return;
        }
        let version = m
            .version
            .clone()
            .or_else(|| m.attributes.get("modVersion").and_then(Value::as_str).map(String::from))
            .filter(|v| !v.is_empty());
        let Some(version) = version else {
            self.notify(Level::Info, "You can't endorse a mod that has no version set.");
            return;
        };
        let old = endorsed(&m).unwrap_or("Undecided").to_string();
        if old == "pending" {
            return;
        }
        let endorse = !old.eq_ignore_ascii_case("endorsed");
        let ids = [id.to_string()];
        self.set_mod_attribute(&ids, "endorsed", Some(json!("pending")));
        let this = self.clone();
        self.spawn(async move {
            match this.nexus.endorse_mod(&domain, mod_id, &version, endorse).await {
                Ok(status) => this.set_mod_attribute(&ids, "endorsed", Some(json!(status))),
                Err(e) => {
                    let still_pending = this.snapshot().game_state.mods.get(&ids[0]).and_then(endorsed) == Some("pending");
                    if still_pending {
                        this.set_mod_attribute(&ids, "endorsed", Some(json!(old)));
                    }
                    this.report_endorse_error(&e);
                }
            }
            Ok(())
        });
    }

    /// Upstream `reportEndorseError`.
    fn report_endorse_error(&self, e: &anyhow::Error) {
        let text = format!("{e:#}");
        let known = [
            ("You must provide a version", "You can't endorse a mod that has no version set."),
            ("NOT_DOWNLOADED_MOD", "You have not downloaded this mod from Nexus Mods yet."),
            ("TOO_SOON_AFTER_DOWNLOAD", "You have to wait 15 minutes after downloading before you can endorse/rate things."),
            ("IS_OWN_MOD", "You can't endorse your own mods."),
            ("IS_OWN_CONTENT", "You can't endorse your own content."),
        ];
        if let Some((_, message)) = known.iter().find(|(code, _)| text.contains(code)) {
            self.notify(Level::Info, *message);
            return;
        }
        match e.downcast_ref::<NexusError>() {
            Some(NexusError::NotLoggedIn) => {
                self.notify(Level::Error, "An error occurred endorsing a mod: You are not logged in to Nexus Mods!")
            }
            Some(NexusError::Http { status, .. }) if *status >= 500 => self.notify(
                Level::Error,
                "An error occurred endorsing a mod: The server reported an internal error. Please try again later.",
            ),
            Some(NexusError::Http { message, .. }) => self.notify(
                Level::Error,
                format!(
                    "An error occurred endorsing a mod: Server couldn't process this request.\nMaybe the locally stored info about the mod is wrong\nor the mod was removed from Nexus.\n{message}"
                ),
            ),
            _ if e.chain().any(|c| c.downcast_ref::<reqwest::Error>().is_some_and(|r| r.is_timeout())) => {
                self.notify(Level::Error, "Timeout: A timeout occurred trying to endorse the mod, please try again later.")
            }
            _ if e.chain().any(|c| c.downcast_ref::<reqwest::Error>().is_some()) => {
                self.notify(Level::Error, format!("Endorsing mod failed, please try again later: {text}"))
            }
            _ => self.notify(Level::Error, format!("An error occurred endorsing a mod: {text}")),
        }
    }

    /// The user's endorsements onto every Nexus Mods mod of the game
    /// (upstream `refreshEndorsements`, run with every update check).
    pub async fn refresh_endorsements(self: &Arc<Self>) -> Result<()> {
        let list = self.nexus.endorsements().await?;
        let map: HashMap<(String, u64), String> =
            list.into_iter().map(|e| ((e.domain_name.to_lowercase(), e.mod_id), crate::nexus::community::capitalize(&e.status))).collect();
        let changes: Vec<(String, String)> = {
            let s = self.snapshot();
            s.game_state
                .mods
                .values()
                .filter_map(|m| {
                    let (domain, mod_id) = nexus_mod(m)?;
                    let new = map.get(&(domain.to_lowercase(), mod_id)).cloned().unwrap_or_else(|| "Undecided".into());
                    (endorsed(m) != Some(new.as_str())).then(|| (m.id.clone(), new))
                })
                .collect()
        };
        if !changes.is_empty() {
            self.mutate_persisted(|s| {
                for (id, status) in &changes {
                    if let Some(m) = s.game_state.mods.get_mut(id) {
                        m.attributes.insert("endorsed".into(), json!(status));
                    }
                }
            });
        }
        Ok(())
    }

    /// The user's tracked mods (upstream fetches them on login).
    pub async fn refresh_tracked(self: &Arc<Self>) -> Result<()> {
        let list = self.nexus.tracked_mods().await?;
        let set: HashSet<(String, u64)> = list.into_iter().map(|t| (t.domain_name.to_lowercase(), t.mod_id)).collect();
        self.mutate(|s| s.mod_meta.tracked = Some(Arc::new(set)));
        Ok(())
    }

    /// Whether the user tracks a mod; `None` while unknown.
    pub fn is_tracked(&self, m: &ModEntry) -> Option<bool> {
        let (domain, mod_id) = nexus_mod(m)?;
        let s = self.snapshot();
        let set = s.mod_meta.tracked.as_ref()?;
        Some(set.contains(&(domain.to_lowercase(), mod_id)))
    }

    /// Track or untrack mods on Nexus Mods (the "Tracking" column, "Track" /
    /// "Untrack"). Only ever on the user's click.
    pub fn set_tracked(self: &Arc<Self>, ids: &[String], tracked: bool) {
        if !self.nexus.has_api_key() {
            self.notify(Level::Warning, "You have to be logged in to track mods");
            return;
        }
        let targets: Vec<(String, u64)> = {
            let s = self.snapshot();
            let set = s.mod_meta.tracked.clone();
            ids.iter()
                .filter_map(|id| nexus_mod(s.game_state.mods.get(id)?))
                .filter(|(d, m)| set.as_ref().is_none_or(|set| set.contains(&(d.to_lowercase(), *m)) != tracked))
                .collect::<BTreeMap<_, _>>()
                .into_iter()
                .collect()
        };
        let this = self.clone();
        self.spawn(async move {
            for (domain, mod_id) in targets {
                if let Err(e) = this.nexus.set_tracked(&domain, mod_id, tracked).await {
                    this.notify(Level::Error, format!("Failed to track/untrack mod: {e:#}"));
                    continue;
                }
                this.mutate(|s| {
                    let mut set = s.mod_meta.tracked.as_deref().cloned().unwrap_or_default();
                    if tracked {
                        set.insert((domain.to_lowercase(), mod_id));
                    } else {
                        set.remove(&(domain.to_lowercase(), mod_id));
                    }
                    s.mod_meta.tracked = Some(Arc::new(set));
                });
            }
            Ok(())
        });
    }

    /// After logging in: what upstream fetches once the user is known
    /// (tracked mods, endorsements, the game's categories).
    pub fn after_login(self: &Arc<Self>) {
        self.maybe_fetch_categories();
        let this = self.clone();
        self.spawn(async move {
            if let Err(e) = this.refresh_tracked().await {
                tracing::warn!(error = %format!("{e:#}"), "Failed to get list of tracked mods");
            }
            if let Err(e) = this.refresh_endorsements().await {
                tracing::warn!(error = %format!("{e:#}"), "refreshing endorsements");
            }
            Ok(())
        });
        self.request_health_check(false);
    }

    // ----- mod details from Nexus Mods ----------------------------------------------

    /// A mod's details pane opened: fetch its details from Nexus Mods once per
    /// run, if it is from there and they aren't here yet.
    pub fn want_mod_info(self: &Arc<Self>, id: &str) {
        let wanted = {
            let s = self.snapshot();
            let Some(m) = s.game_state.mods.get(id) else { return };
            nexus_mod(m).is_some()
                && self.nexus.has_api_key()
                && (!m.attributes.contains_key("nexusInfoTime") || !s.mod_meta.descriptions.contains_key(id))
        };
        if wanted && self.mod_meta.info_asked.lock().insert(id.to_string()) {
            let (this, id) = (self.clone(), id.to_string());
            self.spawn(async move {
                if let Err(e) = this.fetch_mod_info(vec![id]).await {
                    tracing::warn!(error = %format!("{e:#}"), "An error occurred looking up a mod");
                }
                Ok(())
            });
        }
    }

    /// Fetch the details of mods from Nexus Mods and keep them (upstream
    /// `retrieveModInfo`: summary, description, picture, author, uploader,
    /// and the category when the mod has none).
    pub async fn fetch_mod_info(self: &Arc<Self>, ids: Vec<String>) -> Result<()> {
        let wanted: HashMap<u64, Vec<String>> = {
            let s = self.snapshot();
            let mut out: HashMap<u64, Vec<String>> = HashMap::new();
            for id in &ids {
                if let Some((_, mod_id)) = s.game_state.mods.get(id).and_then(nexus_mod) {
                    out.entry(mod_id).or_default().push(id.clone());
                }
            }
            out
        };
        if wanted.is_empty() {
            return Ok(());
        }
        let game_id = self.nexus_game_id().await?;
        let mut mod_ids: Vec<u64> = wanted.keys().copied().collect();
        mod_ids.sort_unstable();
        let details = self.nexus.mods_details(game_id, &mod_ids).await?;
        self.cache_requirements(game_id, &details);
        let now = chrono::Utc::now().timestamp_millis();
        self.mutate_persisted(|s| {
            let cats = s.categories.clone();
            for d in &details {
                for id in wanted.get(&d.mod_id).map(Vec::as_slice).unwrap_or_default() {
                    if let Some(desc) = &d.description {
                        s.mod_meta.descriptions.insert(id.clone(), desc.clone());
                    }
                    let Some(m) = s.game_state.mods.get_mut(id) else { continue };
                    let a = &mut m.attributes;
                    let mut put = |k: &str, v: Option<Value>| {
                        if let Some(v) = v {
                            a.insert(k.into(), v);
                        }
                    };
                    put("shortDescription", d.summary.clone().map(Value::from));
                    put("pictureUrl", d.picture_url.clone().map(Value::from));
                    put("uploader", d.uploader.as_ref().map(|u| Value::from(u.name.clone())));
                    put("adultContent", d.adult_content.map(Value::from));
                    put("nexusInfoTime", Some(json!(now)));
                    let category = d.category.as_deref().and_then(|name| cats.as_ref().and_then(|c| crate::categories::id_by_name(&c.categories, name)));
                    if !a.contains_key("category")
                        && m.category.is_none()
                        && let Some(c) = category
                    {
                        a.insert("category".into(), json!(c));
                    }
                    if let Some(author) = d.author.clone().filter(|a| !a.is_empty()) {
                        m.author = Some(author);
                    }
                }
            }
        });
        Ok(())
    }

    /// A mod was just installed from Nexus Mods: fetch its details (upstream
    /// does it for every mod added).
    pub fn mod_installed_from_nexus(self: &Arc<Self>, id: &str) {
        if self.nexus.has_api_key() {
            self.mod_meta.info_asked.lock().insert(id.to_string());
            let (this, id) = (self.clone(), id.to_string());
            self.spawn(async move {
                if let Err(e) = this.fetch_mod_info(vec![id]).await {
                    tracing::warn!(error = %format!("{e:#}"), "An error occurred looking up a mod");
                }
                Ok(())
            });
        }
    }

    /// Game changed: what was fetched for the old one goes.
    pub(crate) fn reset_mod_meta(&self) {
        self.mod_meta.info_asked.lock().clear();
        self.mutate(|s| s.mod_meta.descriptions.clear());
    }

    /// Edit a mod's description (upstream "Edit Description": the text up to
    /// the first blank line is the short one).
    pub fn set_mod_description(&self, id: &str, text: &str) {
        let short = text.split("\n\n").next().unwrap_or("").to_string();
        let ids = [id.to_string()];
        self.set_mod_attribute(&ids, "shortDescription", Some(json!(short)));
        self.set_mod_attribute(&ids, "description", Some(json!(text.replace('\n', "<br/>"))));
    }

    /// Which mods' rows to give a category (bulk "Category" field).
    pub fn set_mods_category(&self, ids: &[String], category: Option<String>) -> Result<()> {
        if let Some(c) = &category
            && !self.snapshot().categories.as_ref().is_some_and(|cats| cats.categories.contains_key(c))
        {
            return Err(anyhow!("unknown category {c}"));
        }
        self.set_mod_attribute(ids, "category", category.map(Value::from));
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests;
