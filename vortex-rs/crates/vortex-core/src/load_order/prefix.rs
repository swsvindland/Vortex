//! Load orders kept by folder name: games that load mods alphabetically,
//! where Vortex deploys each mod into `<prefix>-<mod id>` so the prefix
//! ("AAA", "AAB", ...) gives the order (upstream `toLOPrefix` / `makePrefix`
//! in the Code Vein, Bloodstained, Spyro and 7 Days to Die extensions).
//!
//! Upstream keeps the order, prefixes included, in `<profile>_loadOrder.json`
//! in the game folder; the port keeps it in the profile's load order store
//! and derives the prefix from the position.

use anyhow::Result;

use super::{LoadOrderContext, LoadOrderEntry, LoadOrderProvider, StoredOrders, DEFAULT_LOAD_ORDER_ID};
use crate::state::ModEntry;

/// `makePrefix`: `index` in letters of the given base, padded with "A" to three.
pub fn make_prefix(index: usize, base: usize) -> String {
    let mut letters = Vec::new();
    let mut rest = index;
    while rest > 0 {
        letters.push((b'A' + (rest % base) as u8) as char);
        rest /= base;
    }
    let mut out: String = letters.into_iter().rev().collect();
    while out.len() < 3 {
        out.insert(0, 'A');
    }
    out
}

/// The folder `m` deploys into (`toLOPrefix`): its prefix and id, or
/// `ZZZZ-<id>` when it isn't in the order.
pub fn prefixed_folder(m: &ModEntry, orders: &StoredOrders, base: usize) -> String {
    match orders.get(DEFAULT_LOAD_ORDER_ID).and_then(|o| o.iter().position(|e| e.id == m.id)) {
        Some(index) => format!("{}-{}", make_prefix(index, base), m.id),
        None => format!("ZZZZ-{}", m.id),
    }
}

/// The order of every enabled mod (upstream's `deserialize`): the kept
/// order without the mods since disabled or removed, newly enabled mods at
/// the bottom.
pub struct PrefixOrder {
    pub instructions: &'static str,
    /// Mod types that deploy outside the ordered folder (7 Days to Die's root mods).
    pub excluded_types: &'static [&'static str],
}

impl PrefixOrder {
    fn orderable(&self, m: &ModEntry) -> bool {
        m.enabled && m.mod_type != "collection" && !self.excluded_types.contains(&m.mod_type.as_str())
    }
}

impl LoadOrderProvider for PrefixOrder {
    fn toggleable_entries(&self) -> bool {
        false
    }
    fn usage_instructions(&self) -> &'static str {
        self.instructions
    }
    fn orders_deployment(&self) -> bool {
        true
    }
    fn read_before_deploy(&self) -> bool {
        true
    }
    fn deserialize(&self, ctx: &LoadOrderContext) -> Result<Vec<LoadOrderEntry>> {
        let mut order: Vec<LoadOrderEntry> = ctx
            .stored
            .unwrap_or_default()
            .iter()
            .filter(|e| ctx.mods.get(&e.id).is_some_and(|m| self.orderable(m)))
            .cloned()
            .collect();
        for m in ctx.mods.values().filter(|m| self.orderable(m)) {
            if !order.iter().any(|e| e.id == m.id) {
                let mut entry = LoadOrderEntry::new(m.id.clone(), m.name.clone());
                entry.mod_id = Some(m.id.clone());
                order.push(entry);
            }
        }
        Ok(order)
    }
    /// The game reads no file: the order is the folder names, which the
    /// next deployment renames.
    fn serialize(&self, _ctx: &LoadOrderContext, _order: &[LoadOrderEntry], _prev: &[LoadOrderEntry]) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};
    use std::path::Path;

    use super::*;

    #[test]
    fn prefixes_count_in_letters() {
        assert_eq!(make_prefix(0, 25), "AAA");
        assert_eq!(make_prefix(1, 25), "AAB");
        assert_eq!(make_prefix(24, 25), "AAY");
        assert_eq!(make_prefix(25, 25), "ABA");
        assert_eq!(make_prefix(26, 26), "ABA");
        assert_eq!(make_prefix(25, 26), "AAZ");
    }

    #[test]
    fn enabled_mods_keep_their_place_and_new_ones_go_last() {
        let mut mods = BTreeMap::new();
        for (id, enabled, kind) in [("a", true, ""), ("b", true, ""), ("c", false, ""), ("d", true, ""), ("coll", true, "collection")] {
            let mut m = ModEntry::new_for_test(id);
            m.enabled = enabled;
            m.mod_type = kind.into();
            mods.insert(id.to_string(), m);
        }
        let stored = vec![LoadOrderEntry::new("d", "d"), LoadOrderEntry::new("c", "c"), LoadOrderEntry::new("gone", "gone")];
        let deployed = HashMap::new();
        let dir = Path::new("nowhere");
        let ctx = LoadOrderContext {
            game_dir: dir,
            profile_id: "p",
            profile_dir: dir,
            game_data: dir,
            staging: dir,
            mods: &mods,
            stored: Some(&stored),
            deployed: &deployed,
        };
        let order = PrefixOrder { instructions: "", excluded_types: &[] }.deserialize(&ctx).unwrap();
        assert_eq!(order.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["d", "a", "b"]);

        let orders: StoredOrders = [(DEFAULT_LOAD_ORDER_ID.to_string(), order)].into();
        assert_eq!(prefixed_folder(&mods["a"], &orders, 25), "AAB-a");
        assert_eq!(prefixed_folder(&mods["c"], &orders, 25), "ZZZZ-c");
    }
}
