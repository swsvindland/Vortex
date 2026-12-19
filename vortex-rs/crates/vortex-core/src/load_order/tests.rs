use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Arc;

use parking_lot::Mutex;
use serde_json::json;

use super::engine::{Inputs, SyncMode, pending_path, store_collection_orders};
use super::*;
use crate::games::GameSupport;
use crate::state::{ModEntry, NexusRef};

fn e(id: &str) -> LoadOrderEntry {
    let mut entry = LoadOrderEntry::new(id, id);
    entry.mod_id = Some(id.to_string());
    entry
}

fn ids(order: &[LoadOrderEntry]) -> Vec<&str> {
    order.iter().map(|e| e.id.as_str()).collect()
}

fn no_mods() -> BTreeMap<String, ModEntry> {
    BTreeMap::new()
}

#[test]
fn locked_states_follow_upstream() {
    assert!(Locked::Bool(true).is_locked());
    assert!(Locked::Text("always".into()).is_locked());
    assert!(Locked::Text("true".into()).is_locked());
    assert!(!Locked::Text("never".into()).is_locked());
    assert!(!Locked::Bool(false).is_locked());
    let entry: LoadOrderEntry = serde_json::from_value(json!({
        "id": "a", "name": "A", "enabled": true, "locked": "always", "modId": "m", "custom": 3
    }))
    .unwrap();
    assert!(entry.is_locked());
    assert_eq!(entry.mod_id.as_deref(), Some("m"));
    // Unknown keys survive a round trip.
    assert_eq!(serde_json::to_value(&entry).unwrap()["custom"], 3);
}

#[test]
fn reconcile_keeps_the_stored_order_of_entries_the_game_still_has() {
    let stored = vec![e("c"), e("a"), e("b")];
    let from_game = vec![e("a"), e("new"), e("b"), e("c")];
    let next = reconcile(&stored, &from_game, &no_mods(), false);
    // Continued entries take the stored order in the slots the game gave them;
    // the new entry keeps its slot.
    assert_eq!(ids(&next), ["c", "new", "a", "b"]);
}

#[test]
fn reconcile_drops_what_the_game_no_longer_has_and_keeps_locked_slots() {
    let mut locked = e("base");
    locked.locked = Some(Locked::Bool(true));
    let stored = vec![e("b"), e("gone"), e("a"), locked.clone()];
    let from_game = vec![locked, e("a"), e("b")];
    let next = reconcile(&stored, &from_game, &no_mods(), false);
    assert_eq!(ids(&next), ["base", "b", "a"]);
}

#[test]
fn reconcile_with_nothing_on_either_side_keeps_the_other() {
    let stored = vec![e("a"), e("b")];
    assert_eq!(ids(&reconcile(&stored, &[], &no_mods(), false)), ["a", "b"]);
    assert_eq!(ids(&reconcile(&[], &stored, &no_mods(), false)), ["a", "b"]);
}

#[test]
fn reconcile_follows_a_renamed_entry_of_the_same_mod() {
    let mut mods = BTreeMap::new();
    let mut m = ModEntry::new_for_test("mod-1");
    m.nexus = Some(NexusRef { domain: "x".into(), mod_id: 5, file_id: 9 });
    mods.insert("mod-1".to_string(), m);
    let mut old = LoadOrderEntry::new("old-file.pak", "Thing");
    old.mod_id = Some("mod-1".into());
    let mut renamed = LoadOrderEntry::new("new-file.pak", "Thing");
    renamed.mod_id = Some("mod-1".into());
    let stored = vec![old, e("x")];
    let from_game = vec![e("x"), renamed];
    let next = reconcile(&stored, &from_game, &mods, false);
    assert_eq!(ids(&next), ["new-file.pak", "x"]);
}

#[test]
fn reconcile_keeps_the_stored_checkbox_of_toggleable_orders() {
    let mut off = e("a");
    off.enabled = false;
    let stored = vec![off, e("b")];
    let from_game = vec![e("a"), e("b")];
    assert!(!reconcile(&stored, &from_game, &no_mods(), true)[0].enabled);
    assert!(reconcile(&stored, &from_game, &no_mods(), false)[0].enabled);
}

#[test]
fn same_order_compares_ids_places_and_checkboxes() {
    let a = vec![e("a"), e("b")];
    let mut b = a.clone();
    assert!(same_order(&a, &b));
    b[1].enabled = false;
    assert!(!same_order(&a, &b));
    assert!(!same_order(&a, &[e("b"), e("a")]));
    assert_eq!(order_to_persist(&a, &[]), a);
}

#[test]
fn collection_orders_read_every_shape() {
    // Plain list.
    let (primary, named) = collection_orders(&json!([{ "id": "a", "name": "A", "enabled": true }, { "id": "b" }]));
    assert_eq!(ids(&primary.unwrap()), ["a", "b"]);
    assert!(named.is_empty());
    // collection.json's loadOrder + fbLoadOrders.
    let value = json!({
        "loadOrder": [{ "id": "p", "name": "P", "enabled": true }],
        "fbLoadOrders": [{ "id": "named", "entries": [{ "id": "n", "name": "N", "enabled": false }] }]
    });
    let (primary, named) = collection_orders(&value);
    assert_eq!(ids(&primary.unwrap()), ["p"]);
    assert!(!named["named"][0].enabled);
    // The old page's map, by position.
    let (primary, _) = collection_orders(&json!({
        "m2": { "pos": 1, "enabled": true, "prefix": "AAB" },
        "m1": { "pos": 0, "enabled": false }
    }));
    let primary = primary.unwrap();
    assert_eq!(ids(&primary), ["m1", "m2"]);
    assert!(!primary[0].enabled);
    assert_eq!(primary[1].data.as_ref().unwrap()["prefix"], "AAB");
}

#[test]
fn load_order_files_round_trip() {
    let entries = vec![e("a"), e("b")];
    let text = export_file("default", &entries);
    let (back, id) = parse_file(&text).unwrap();
    assert_eq!(back, entries);
    assert_eq!(id.as_deref(), Some("default"));
    // A bare list names no load order.
    let (back, id) = parse_file(&serde_json::to_string(&entries).unwrap()).unwrap();
    assert_eq!(back.len(), 2);
    assert!(id.is_none());
    assert!(parse_file(r#"{"version": 7, "entries": []}"#).is_err());
}

#[test]
fn tabs_put_the_primary_order_first_then_by_priority() {
    let providers: Vec<Arc<dyn LoadOrderProvider>> = vec![
        Arc::new(Fake::named("second", 2)),
        Arc::new(Fake::named("first", 1)),
        Arc::new(Fake::new(Vec::new())),
    ];
    let sorted = sorted_providers(providers);
    let order: Vec<&str> = sorted.iter().map(|p| p.id()).collect();
    assert_eq!(order, ["default", "first", "second"]);
    assert_eq!(tab_name(sorted[0].as_ref()), "Load order");
    assert_eq!(tab_name(sorted[1].as_ref()), "first");
}

#[test]
fn plain_text_strips_bbcode() {
    assert_eq!(plain_text("a[br][/br]b [b]c[/b] [url=x]d[/url]"), "a\nb c d");
}

//
// A fake game with a fake load order provider.
//

#[derive(Default)]
struct Fake {
    id: &'static str,
    priority: Option<i32>,
    /// What the game reports.
    game: Mutex<Vec<LoadOrderEntry>>,
    /// What was written to the game.
    written: Mutex<Vec<Vec<LoadOrderEntry>>>,
    invalid: Option<&'static str>,
}

impl Fake {
    fn new(game: Vec<LoadOrderEntry>) -> Self {
        Fake { id: DEFAULT_LOAD_ORDER_ID, game: Mutex::new(game), ..Default::default() }
    }
    fn named(id: &'static str, priority: i32) -> Self {
        Fake { id, priority: Some(priority), ..Default::default() }
    }
}

impl LoadOrderProvider for Fake {
    fn id(&self) -> &'static str {
        self.id
    }
    fn priority(&self) -> Option<i32> {
        self.priority
    }
    fn deserialize(&self, _ctx: &LoadOrderContext) -> anyhow::Result<Vec<LoadOrderEntry>> {
        Ok(self.game.lock().clone())
    }
    fn serialize(&self, _ctx: &LoadOrderContext, order: &[LoadOrderEntry], _prev: &[LoadOrderEntry]) -> anyhow::Result<()> {
        *self.game.lock() = order.to_vec();
        self.written.lock().push(order.to_vec());
        Ok(())
    }
    fn validate(&self, _prev: &[LoadOrderEntry], current: &[LoadOrderEntry]) -> Option<Validation> {
        let bad = self.invalid?;
        current.iter().any(|e| e.id == bad).then(|| Validation {
            invalid: vec![InvalidEntry { id: bad.to_string(), reason: "not allowed".into() }],
        })
    }
}

struct FakeGame(Arc<Fake>);

impl GameSupport for FakeGame {
    fn id(&self) -> &'static str {
        "fakegame"
    }
    fn name(&self) -> &'static str {
        "Fake Game"
    }
    fn nexus_domain(&self) -> &'static str {
        "fakegame"
    }
    fn store_ids(&self) -> crate::gamestore::StoreIds {
        crate::gamestore::StoreIds::default()
    }
    fn required_files(&self) -> &'static [&'static str] {
        &[]
    }
    fn executable(&self) -> &'static str {
        "game.exe"
    }
    fn installers(&self) -> Vec<Arc<dyn crate::install::Installer>> {
        Vec::new()
    }
    fn mod_types(&self) -> Vec<crate::games::ModType> {
        Vec::new()
    }
    fn load_orders(&self) -> Vec<Arc<dyn LoadOrderProvider>> {
        vec![self.0.clone()]
    }
}

struct Setup {
    _tmp: tempfile::TempDir,
    inputs: Inputs,
    provider: Arc<Fake>,
}

fn setup(game: Vec<LoadOrderEntry>, deployed: bool) -> Setup {
    let tmp = tempfile::tempdir().unwrap();
    let provider = Arc::new(Fake::new(game));
    let manifest = tmp.path().join("manifest.json");
    if deployed {
        let mut m = crate::deploy::Manifest::default();
        m.files.insert(
            tmp.path().join("game/file"),
            crate::deploy::ManifestFile { mod_id: "a".into(), source: tmp.path().join("s"), size: 1, mtime: None, file_id: None },
        );
        crate::fsops::write_json_atomic(&manifest, &m).unwrap();
    }
    let inputs = Inputs {
        game: Arc::new(FakeGame(provider.clone())),
        game_dir: tmp.path().join("game"),
        game_data: tmp.path().to_path_buf(),
        staging: tmp.path().join("mods"),
        profile_id: "p1".into(),
        profile_dir: tmp.path().join("profiles/p1"),
        mods: BTreeMap::new(),
        manifest,
        collection_order: None,
    };
    Setup { _tmp: tmp, inputs, provider }
}

fn stored(dir: &Path) -> Vec<LoadOrderEntry> {
    read_stored(dir).unwrap().remove(DEFAULT_LOAD_ORDER_ID).unwrap_or_default()
}

#[test]
fn a_deploy_stores_the_game_order_and_writes_back_the_profile_order() {
    let s = setup(vec![e("a"), e("b")], true);
    let synced = s.inputs.sync(SyncMode::Deploy);
    assert_eq!(ids(&synced.orders["default"]), ["a", "b"]);
    assert_eq!(ids(&stored(&s.inputs.profile_dir)), ["a", "b"]);
    // A first order is written back, as upstream does when its state changes.
    assert_eq!(s.provider.written.lock().len(), 1);
    // The same again changes nothing and writes nothing.
    s.inputs.sync(SyncMode::Deploy);
    assert_eq!(s.provider.written.lock().len(), 1);

    // The game reordered its files (another profile's deploy); this
    // profile's order wins at its next deployment.
    *s.provider.game.lock() = vec![e("b"), e("c"), e("a")];
    let synced = s.inputs.sync(SyncMode::Deploy);
    assert_eq!(ids(&synced.views[0].entries), ["a", "c", "b"]);
    assert_eq!(ids(&s.provider.written.lock()[1]), ["a", "c", "b"]);
}

#[test]
fn reading_takes_the_game_order_unless_nothing_is_deployed() {
    let s = setup(vec![e("a"), e("b")], true);
    s.inputs.sync(SyncMode::Deploy);
    *s.provider.game.lock() = vec![e("b"), e("a")];
    s.inputs.sync(SyncMode::Read);
    assert_eq!(ids(&stored(&s.inputs.profile_dir)), ["b", "a"]);

    // Purged: what the game shows isn't stored, the order is held.
    let purged = setup(vec![e("a"), e("b")], false);
    crate::load_order::write_stored(
        &purged.inputs.profile_dir,
        &BTreeMap::from([("default".to_string(), vec![e("b"), e("a")])]),
    )
    .unwrap();
    *purged.provider.game.lock() = vec![e("x")];
    let synced = purged.inputs.sync(SyncMode::Read);
    assert_eq!(ids(&synced.views[0].entries), ["x"]);
    assert_eq!(ids(&stored(&purged.inputs.profile_dir)), ["b", "a"]);
    assert!(purged.provider.written.lock().is_empty());
}

#[test]
fn an_invalid_order_is_stored_but_not_written() {
    let mut s = setup(vec![e("a"), e("bad")], true);
    let provider = Arc::new(Fake { invalid: Some("bad"), ..Fake::new(vec![e("a"), e("bad")]) });
    s.inputs.game = Arc::new(FakeGame(provider.clone()));
    crate::load_order::write_stored(&s.inputs.profile_dir, &BTreeMap::from([("default".to_string(), vec![e("bad"), e("a")])]))
        .unwrap();
    let synced = s.inputs.sync(SyncMode::Deploy);
    assert!(synced.views[0].validation.is_some());
    assert!(synced.warnings.iter().any(|w| w.starts_with("Load order failed validation")));
    assert!(provider.written.lock().is_empty());
}

#[test]
fn a_collection_order_applies_at_the_next_deployment() {
    let s = setup(vec![e("mine-a"), e("mine-b"), e("other")], true);
    let mut mods = BTreeMap::new();
    let mut a = ModEntry::new_for_test("mine-a");
    a.archive_name = Some("Curated A-1-0.zip".into());
    mods.insert("mine-a".to_string(), a);
    let inputs = Inputs { mods, ..s.inputs };
    // The curator's ids are theirs: one matches by name, one by archive.
    let mut by_name = LoadOrderEntry::new("their-b", "mine-b");
    by_name.enabled = false;
    let collection = json!({ "loadOrder": [by_name, LoadOrderEntry::new("Curated A-1-0", "A")] });
    let game = FakeGame(s.provider.clone());
    assert_eq!(store_collection_orders(&game, &inputs.profile_dir, &collection).unwrap(), 1);
    assert!(pending_path(&inputs.profile_dir).exists());
    let synced = inputs.sync(SyncMode::Deploy);
    let order = &synced.orders["default"];
    assert_eq!(ids(order), ["mine-b", "mine-a", "other"]);
    assert!(!order[0].enabled);
    assert!(!pending_path(&inputs.profile_dir).exists());
    assert_eq!(ids(&s.provider.written.lock()[0]), ["mine-b", "mine-a", "other"]);
}

#[test]
fn deployed_paths_are_looked_up_case_insensitively() {
    let deployed = HashMap::from([(deployed_key(Path::new("C:/Game/Mods/A.pak")), "mod-a".to_string())]);
    let mods = BTreeMap::new();
    let ctx = LoadOrderContext {
        game_dir: Path::new("C:/Game"),
        profile_id: "p",
        profile_dir: Path::new("C:/p"),
        game_data: Path::new("C:/d"),
        staging: Path::new("C:/d/mods"),
        mods: &mods,
        stored: None,
        deployed: &deployed,
    };
    assert_eq!(ctx.deployed_by(Path::new("c:\\game\\mods\\a.pak")), Some("mod-a"));
}
