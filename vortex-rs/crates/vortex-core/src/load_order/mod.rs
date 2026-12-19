//! The generic load order API (port of `file_based_loadorder`, FBLO, and of
//! the older `mod_load_order` page whose games are ported onto the same API).
//!
//! A game registers one or more [`LoadOrderProvider`]s
//! (`GameSupport::load_orders`, upstream `registerLoadOrder`). Each reads its
//! order from the game (`deserialize`), writes it back (`serialize`) and checks
//! it (`validate`). Vortex RS keeps every profile's orders in the profile's
//! folder (`<data>/<game>/profiles/<id>/loadorder.json`, upstream's
//! `persistent.loadOrder` / `persistent.loadOrders`), reads them back from the
//! game after each deployment and purge, and writes a changed order to the
//! game (`engine.rs` here, upstream `handlers.ts`).

pub mod engine;
pub mod prefix;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::state::ModEntry;

/// The id of a game's primary load order, the one registered without a
/// `loadOrderId` (upstream `DEFAULT_LOAD_ORDER_ID`).
pub const DEFAULT_LOAD_ORDER_ID: &str = "default";

/// The text the page shows when a game gives no usage instructions.
pub const DEFAULT_INSTRUCTIONS: &str =
    "Drag and drop your load order entries around to modify the order in which the game loads your mods.";

/// Upstream `LockedState`: `true | false | "true" | "false" | "always" | "never"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Locked {
    Bool(bool),
    Text(String),
}

impl Locked {
    /// `isEntryLocked`.
    pub fn is_locked(&self) -> bool {
        match self {
            Locked::Bool(b) => *b,
            Locked::Text(s) => s == "true" || s == "always",
        }
    }
}

/// One entry of a load order (upstream `ILoadOrderEntry`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoadOrderEntry {
    /// Unique within the load order; games usually use a file name.
    pub id: String,
    pub name: String,
    pub enabled: bool,
    /// Pinned: the page doesn't let it move.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked: Option<Locked>,
    /// The Vortex RS mod the entry comes from; `None` for files not managed here.
    #[serde(default, rename = "modId", skip_serializing_if = "Option::is_none")]
    pub mod_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    /// Keys a game adds beside the known ones survive a round trip.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl LoadOrderEntry {
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self { id: id.into(), name: name.into(), enabled: true, locked: None, mod_id: None, data: None, extra: Map::new() }
    }

    pub fn is_locked(&self) -> bool {
        self.locked.as_ref().is_some_and(Locked::is_locked)
    }

    /// Entries without a mod are shown as "Not managed by Vortex".
    pub fn is_external(&self) -> bool {
        self.mod_id.is_none()
    }
}

/// An entry that failed validation (upstream `IInvalidResult`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InvalidEntry {
    pub id: String,
    pub reason: String,
}

/// Upstream `IValidationResult`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Validation {
    pub invalid: Vec<InvalidEntry>,
}

impl Validation {
    /// The validation console's text (`InfoPanel.renderErrorBox`).
    pub fn message(&self) -> String {
        let reasons: Vec<String> = self.invalid.iter().map(|i| format!("{} - {}", i.id, i.reason)).collect();
        format!("Invalid Load Order:\n{}", reasons.join("\n"))
    }
}

/// Which end of a load order wins a conflict (upstream `ConflictWinner`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictWinner {
    First,
    Last,
}

impl ConflictWinner {
    /// `CONFLICT_COPY`.
    pub fn text(self) -> &'static str {
        match self {
            ConflictWinner::First => "Entries higher in the list win conflicts.",
            ConflictWinner::Last => "Entries lower in the list win conflicts.",
        }
    }
}

/// What a game's extra page button needs before it runs (the load order
/// page's `fb-load-order-icons` actions).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionInput {
    /// Runs as it is.
    None,
    /// A file to read (an import); the extensions offered.
    OpenFile(&'static [&'static str]),
    /// Where to write (an export): suggested name and extensions.
    SaveFile(&'static str, &'static [&'static str]),
    /// Asks first: a dialog with this title and text, Cancel and `ok`.
    Confirm { title: &'static str, text: &'static str, ok: &'static str },
}

/// A game's extra button on the load order page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoadOrderAction {
    pub id: &'static str,
    pub label: &'static str,
    pub icon: &'static str,
    pub input: ActionInput,
}

/// What an action did.
#[derive(Debug, Default)]
pub struct ActionOutcome {
    /// A new order for the profile (imports).
    pub order: Option<Vec<LoadOrderEntry>>,
    /// A success message.
    pub notice: Option<String>,
    /// Warnings to show.
    pub warnings: Vec<String>,
}

/// Everything a provider may read: the game, the profile and its mods.
pub struct LoadOrderContext<'a> {
    pub game_dir: &'a Path,
    pub profile_id: &'a str,
    /// The profile's own folder.
    pub profile_dir: &'a Path,
    /// Vortex RS's folder for this game (`<data>/<game>`).
    pub game_data: &'a Path,
    /// Where mods are staged (`<data>/<game>/mods`).
    pub staging: &'a Path,
    /// Every installed mod of the game; `enabled` is for this profile.
    pub mods: &'a BTreeMap<String, ModEntry>,
    /// The order stored for this profile, as last written (upstream's load
    /// order state, which games read back in `deserializeLoadOrder`).
    pub stored: Option<&'a [LoadOrderEntry]>,
    /// Deployed files: lower-cased absolute target path → mod id.
    pub deployed: &'a HashMap<String, String>,
}

impl LoadOrderContext<'_> {
    /// The mod that deployed `path`, if any.
    pub fn deployed_by(&self, path: &Path) -> Option<&str> {
        self.deployed.get(&deployed_key(path)).map(String::as_str)
    }

    /// Mods enabled in this profile, not counting collections.
    pub fn enabled_mods(&self) -> impl Iterator<Item = &ModEntry> {
        self.mods.values().filter(|m| m.enabled && m.mod_type != "collection")
    }
}

/// How deployed paths are looked up.
pub fn deployed_key(path: &Path) -> String {
    path.to_string_lossy().replace('/', "\\").to_lowercase()
}

/// A game's load order (upstream `ILoadOrderGameInfo`).
pub trait LoadOrderProvider: Send + Sync {
    /// `loadOrderId`: [`DEFAULT_LOAD_ORDER_ID`] for the game's primary order.
    fn id(&self) -> &'static str {
        DEFAULT_LOAD_ORDER_ID
    }
    /// Tab name when the game has more than one load order (`displayName`).
    fn display_name(&self) -> Option<&'static str> {
        None
    }
    /// Tab position among named orders, lowest first (`priority`).
    fn priority(&self) -> Option<i32> {
        None
    }
    /// The named order that continues the game's primary one (`adoptsLegacyOrder`):
    /// it takes a collection's plain `loadOrder`.
    fn adopts_legacy_order(&self) -> bool {
        false
    }
    fn conflict_winner(&self) -> Option<ConflictWinner> {
        None
    }
    /// Checkboxes that set `enabled` (`toggleableEntries`; the page shows
    /// none unless a game asks for them).
    fn toggleable_entries(&self) -> bool {
        false
    }
    /// The info panel's text (`usageInstructions`).
    fn usage_instructions(&self) -> &'static str {
        DEFAULT_INSTRUCTIONS
    }
    /// Whether the game wants this order managed now (`condition`).
    fn condition(&self, _ctx: &LoadOrderContext) -> bool {
        true
    }
    /// The order as the game has it (`deserializeLoadOrder`).
    fn deserialize(&self, ctx: &LoadOrderContext) -> Result<Vec<LoadOrderEntry>>;
    /// Write `order` to the game (`serializeLoadOrder`).
    fn serialize(&self, ctx: &LoadOrderContext, order: &[LoadOrderEntry], prev: &[LoadOrderEntry]) -> Result<()>;
    /// `validate`: `None` when the order is fine.
    fn validate(&self, _prev: &[LoadOrderEntry], _current: &[LoadOrderEntry]) -> Option<Validation> {
        None
    }
    /// A key matching a collection's entry with one read here when their ids
    /// differ (a curator's mod ids are not ours).
    fn collection_key(&self, _entry: &LoadOrderEntry) -> Option<String> {
        None
    }
    /// A change takes effect at the next deployment (the page flags one).
    fn orders_deployment(&self) -> bool {
        false
    }
    /// Where mods deploy depends on this order (games that prefix mod
    /// folders, `GameSupport::mod_folder`): it is settled before the files.
    fn read_before_deploy(&self) -> bool {
        false
    }
    /// The game's extra page buttons.
    fn actions(&self) -> Vec<LoadOrderAction> {
        Vec::new()
    }
    /// Run one of [`Self::actions`] on `order` (the profile's current order).
    fn run_action(
        &self,
        _ctx: &LoadOrderContext,
        id: &str,
        _order: &[LoadOrderEntry],
        _path: Option<&Path>,
    ) -> Result<ActionOutcome> {
        anyhow::bail!("unknown action {id}")
    }
}

/// The game's load orders as its tabs list them: primary first, then by
/// priority, then in registration order (`entriesForGame`).
pub fn sorted_providers(
    mut providers: Vec<std::sync::Arc<dyn LoadOrderProvider>>,
) -> Vec<std::sync::Arc<dyn LoadOrderProvider>> {
    // A stable sort keeps registration order between equal ranks.
    providers.sort_by_key(|p| if p.id() == DEFAULT_LOAD_ORDER_ID { i64::MIN } else { p.priority().map_or(i64::MAX, i64::from) });
    providers
}

/// A tab's name (`FileBasedLoadOrderPage.tabName`).
pub fn tab_name(provider: &dyn LoadOrderProvider) -> String {
    match provider.display_name() {
        Some(name) => name.to_string(),
        None if provider.id() == DEFAULT_LOAD_ORDER_ID => "Load order".to_string(),
        None => provider.id().to_string(),
    }
}

//
// Stored orders
//

/// The file holding a profile's load orders, keyed by load order id.
pub fn stored_path(profile_dir: &Path) -> PathBuf {
    profile_dir.join("loadorder.json")
}

pub type StoredOrders = BTreeMap<String, Vec<LoadOrderEntry>>;

pub fn read_stored(profile_dir: &Path) -> Result<StoredOrders> {
    Ok(crate::fsops::read_json(&stored_path(profile_dir))?.unwrap_or_default())
}

pub fn write_stored(profile_dir: &Path, orders: &StoredOrders) -> Result<()> {
    crate::fsops::write_json_atomic(&stored_path(profile_dir), orders)
}

//
// Comparing and reconciling
//

/// Same ids in the same places with the same enabled states (the test
/// `handleLoadOrderChange` makes with `diffLoadOrder` before writing).
pub fn same_order(a: &[LoadOrderEntry], b: &[LoadOrderEntry]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.id == y.id && x.enabled == y.enabled)
}

/// `loadOrderToPersist`: a game that reports nothing both when it has nothing
/// ordered and when its read failed, so the stored order wins that tie.
pub fn order_to_persist(stored: &[LoadOrderEntry], from_game: &[LoadOrderEntry]) -> Vec<LoadOrderEntry> {
    if from_game.is_empty() { stored.to_vec() } else { from_game.to_vec() }
}

type ContinuityKey<'a> = Box<dyn Fn(&LoadOrderEntry) -> Option<String> + 'a>;

/// The continuity keys of `reconcile.ts`: the same Vortex mod, the same Nexus
/// file, the same Nexus mod, each paired with the entry's name.
fn continuity_keys(mods: &BTreeMap<String, ModEntry>) -> Vec<ContinuityKey<'_>> {
    let nexus = move |e: &LoadOrderEntry| e.mod_id.as_ref().and_then(|id| mods.get(id)).and_then(|m| m.nexus.as_ref());
    vec![
        Box::new(|e: &LoadOrderEntry| e.mod_id.as_ref().map(|id| format!("vortex-mod\0{id}\0{}", e.name))),
        Box::new(move |e: &LoadOrderEntry| nexus(e).map(|n| format!("nexus-file\0{}\0{}", n.file_id, e.name))),
        Box::new(move |e: &LoadOrderEntry| nexus(e).map(|n| format!("nexus-mod\0{}\0{}", n.mod_id, e.name))),
    ]
}

/// `reconcileLoadOrder`: the game's entries in the stored order where the
/// game reports a stored entry. New entries keep the slot the game gave them,
/// stored entries the game no longer reports drop out, locked entries keep
/// the game's slot. A game that reports nothing gets the stored order back.
///
/// `keep_enabled`: toggleable orders keep the stored entry's checkbox, since
/// another profile may have left its own in the game's files.
pub fn reconcile(
    stored: &[LoadOrderEntry],
    from_game: &[LoadOrderEntry],
    mods: &BTreeMap<String, ModEntry>,
    keep_enabled: bool,
) -> Vec<LoadOrderEntry> {
    if from_game.is_empty() || stored.is_empty() {
        return order_to_persist(stored, from_game);
    }
    let by_id: HashMap<&str, usize> = stored.iter().enumerate().map(|(i, e)| (e.id.as_str(), i)).collect();
    // A key is used only when exactly one stored and one fresh entry share it.
    let key_matches: Vec<HashMap<String, usize>> = continuity_keys(mods)
        .into_iter()
        .map(|key_of| {
            let count = |order: &[LoadOrderEntry]| {
                let mut counts: HashMap<String, usize> = HashMap::new();
                for e in order {
                    if let Some(k) = key_of(e) {
                        *counts.entry(k).or_default() += 1;
                    }
                }
                counts
            };
            let (stored_counts, fresh_counts) = (count(stored), count(from_game));
            stored
                .iter()
                .enumerate()
                .filter_map(|(i, e)| {
                    let k = key_of(e)?;
                    (stored_counts.get(&k) == Some(&1) && fresh_counts.get(&k) == Some(&1)).then_some((k, i))
                })
                .collect()
        })
        .collect();
    let keys = continuity_keys(mods);
    let stored_index = |e: &LoadOrderEntry| -> Option<usize> {
        if let Some(&i) = by_id.get(e.id.as_str()) {
            return Some(i);
        }
        keys.iter().zip(&key_matches).find_map(|(key_of, matches)| key_of(e).and_then(|k| matches.get(&k).copied()))
    };
    // Unlocked entries the game reports that continue a stored one, with the game's slot.
    let continued: Vec<(usize, usize)> = from_game
        .iter()
        .enumerate()
        .filter(|(_, e)| !e.is_locked())
        .filter_map(|(slot, e)| stored_index(e).map(|i| (slot, i)))
        .collect();
    let mut in_stored_order = continued.clone();
    in_stored_order.sort_by_key(|&(_, i)| i);
    let mut out = from_game.to_vec();
    for (rank, &(slot, _)) in continued.iter().enumerate() {
        let (from_slot, stored_i) = in_stored_order[rank];
        let mut entry = from_game[from_slot].clone();
        if keep_enabled {
            entry.enabled = stored[stored_i].enabled;
        }
        out[slot] = entry;
    }
    out
}

/// A collection's order applied to what the game has (upstream's collection
/// `parser` sets the curator's order, the next read reconciles it). The
/// curator's ids may not be ours: an entry is matched by id, then by the
/// game's [`LoadOrderProvider::collection_key`], then by name or the mod's
/// archive name. Matched entries take the curator's place and checkbox;
/// entries the collection doesn't name keep their slot; curator entries
/// nothing matches stay, for a later read to match by id or drop.
pub fn apply_wanted(
    provider: &dyn LoadOrderProvider,
    wanted: &[LoadOrderEntry],
    from_game: &[LoadOrderEntry],
    mods: &BTreeMap<String, ModEntry>,
) -> Vec<LoadOrderEntry> {
    let lower = |s: &str| s.to_lowercase();
    let archive_stem = |e: &LoadOrderEntry| -> Option<String> {
        let m = mods.get(e.mod_id.as_ref()?)?;
        let name = m.archive_name.as_ref()?;
        Some(lower(Path::new(name).file_stem()?.to_str()?))
    };
    let mut taken = vec![false; from_game.len()];
    let mut translated: Vec<LoadOrderEntry> = Vec::new();
    for w in wanted {
        let found = from_game
            .iter()
            .enumerate()
            .filter(|(i, _)| !taken[*i])
            .find(|(_, g)| lower(&g.id) == lower(&w.id))
            .or_else(|| {
                let key = provider.collection_key(w)?;
                from_game
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| !taken[*i])
                    .find(|(_, g)| provider.collection_key(g).is_some_and(|k| lower(&k) == lower(&key)))
            })
            .or_else(|| {
                from_game
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| !taken[*i])
                    .find(|(_, g)| !w.name.is_empty() && lower(&g.name) == lower(&w.name))
            })
            .or_else(|| {
                from_game
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| !taken[*i])
                    .find(|(_, g)| archive_stem(g).is_some_and(|s| s == lower(&w.id)))
            });
        match found {
            Some((i, g)) => {
                taken[i] = true;
                let mut entry = g.clone();
                entry.enabled = w.enabled;
                translated.push(entry);
            }
            None => translated.push(w.clone()),
        }
    }
    // Ids are ours now; the game's other entries keep their slots.
    let mut out = reconcile(&translated, from_game, mods, true);
    // Entries the game doesn't have (yet) stay at the end of the stored order.
    for t in &translated {
        if !out.iter().any(|e| e.id == t.id) {
            out.push(t.clone());
        }
    }
    out
}

/// A collection's load orders: the primary `loadOrder` (an array, or the old
/// page's `{ modId: { pos, enabled, prefix } }`) and the named `fbLoadOrders`.
pub fn collection_orders(value: &Value) -> (Option<Vec<LoadOrderEntry>>, BTreeMap<String, Vec<LoadOrderEntry>>) {
    let mut named = BTreeMap::new();
    let primary = match value {
        Value::Array(_) => entries_from_value(value),
        Value::Object(o) if o.contains_key("loadOrder") || o.contains_key("fbLoadOrders") => {
            if let Some(Value::Array(list)) = o.get("fbLoadOrders") {
                for order in list {
                    if let (Some(id), Some(entries)) =
                        (order.get("id").and_then(Value::as_str), order.get("entries").and_then(entries_from_value))
                    {
                        named.insert(id.to_string(), entries);
                    }
                }
            }
            o.get("loadOrder").and_then(entries_from_value)
        }
        // Load orders keyed by id (the port's older collection state).
        Value::Object(o) if o.values().all(Value::is_array) => {
            for (id, entries) in o {
                if let Some(entries) = entries_from_value(entries) {
                    named.insert(id.clone(), entries);
                }
            }
            None
        }
        Value::Object(_) => entries_from_value(value),
        _ => None,
    };
    (primary, named)
}

/// Entries from a JSON list, or from the old `mod_load_order` map.
pub fn entries_from_value(value: &Value) -> Option<Vec<LoadOrderEntry>> {
    match value {
        Value::Array(list) => Some(
            list.iter()
                .filter_map(|v| {
                    let mut v = v.clone();
                    let o = v.as_object_mut()?;
                    let id = o.get("id")?.as_str()?.to_string();
                    o.entry("name").or_insert_with(|| Value::String(id));
                    o.entry("enabled").or_insert(Value::Bool(true));
                    serde_json::from_value(v).ok()
                })
                .collect(),
        ),
        Value::Object(map) => {
            let mut entries: Vec<(f64, LoadOrderEntry)> = map
                .iter()
                .filter_map(|(id, v)| {
                    let o = v.as_object()?;
                    let pos = o.get("pos").and_then(Value::as_f64).unwrap_or(f64::MAX);
                    let mut e = LoadOrderEntry::new(id.clone(), id.clone());
                    e.enabled = o.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                    e.mod_id = Some(id.clone());
                    if let Some(prefix) = o.get("prefix") {
                        e.data = Some(serde_json::json!({ "prefix": prefix }));
                    }
                    if o.get("locked").and_then(Value::as_bool) == Some(true) {
                        e.locked = Some(Locked::Bool(true));
                    }
                    Some((pos, e))
                })
                .collect();
            entries.sort_by(|a, b| a.0.total_cmp(&b.0));
            Some(entries.into_iter().map(|(_, e)| e).collect())
        }
        _ => None,
    }
}

/// The order a collection gives `provider`: its named order, or the primary
/// one for the game's primary order or the order that adopts it.
pub fn collection_order_for(provider: &dyn LoadOrderProvider, value: &Value) -> Option<Vec<LoadOrderEntry>> {
    let (primary, mut named) = collection_orders(value);
    if let Some(entries) = named.remove(provider.id()) {
        return Some(entries);
    }
    let owns_primary = provider.id() == DEFAULT_LOAD_ORDER_ID || provider.adopts_legacy_order();
    primary.filter(|p| owns_primary && !p.is_empty())
}

//
// Import / export (`loadOrderFile.ts`)
//

pub const LOAD_ORDER_FILE_VERSION: u32 = 1;

/// `serializeLoadOrderFile`.
pub fn export_file(load_order_id: &str, entries: &[LoadOrderEntry]) -> String {
    serde_json::to_string_pretty(&serde_json::json!({
        "version": LOAD_ORDER_FILE_VERSION,
        "loadOrderId": load_order_id,
        "entries": entries,
    }))
    .unwrap_or_default()
}

/// `parseLoadOrderFile`: the entries, and the load order the file names (a
/// bare list names none).
pub fn parse_file(data: &str) -> Result<(Vec<LoadOrderEntry>, Option<String>)> {
    let data = data.strip_prefix('\u{feff}').unwrap_or(data);
    let raw: Value = serde_json::from_str(data)?;
    let (entries, id) = match &raw {
        Value::Array(_) => (raw.clone(), None),
        Value::Object(o) => {
            if o.get("version").and_then(Value::as_u64) != Some(u64::from(LOAD_ORDER_FILE_VERSION)) {
                anyhow::bail!("invalid load order file: unknown version");
            }
            (o.get("entries").cloned().unwrap_or(Value::Null), o.get("loadOrderId").and_then(Value::as_str).map(String::from))
        }
        _ => anyhow::bail!("invalid load order file"),
    };
    let entries: Vec<LoadOrderEntry> =
        serde_json::from_value(entries).map_err(|e| anyhow::anyhow!("invalid load order file: {e}"))?;
    Ok((entries, id))
}

/// Strips Vortex's bbcode from usage instructions for plain display.
pub fn plain_text(bbcode: &str) -> String {
    let re = regex::Regex::new(r"\[/?[a-zA-Z]+(=[^\]]*)?\]").expect("valid regex");
    let text = bbcode.replace("[br][/br]", "\n");
    re.replace_all(&text, "").to_string()
}

#[cfg(test)]
mod tests;
