//! Mod categories (port of `category_management` and the category fetch in
//! `nexus_integration`): a tree per game, fetched from Nexus Mods the first
//! time the game is managed while logged in, then the user's to edit.
//!
//! Upstream keeps `persistent.categories[gameId]` as `{ [id]: { name,
//! parentCategory, order } }`; here it is `<data>/<game>/categories.json`,
//! with Nexus Mods' numeric id of the game beside it (the health check needs
//! it). A mod's category is its `category` attribute: an id, a number or a
//! string, where a string may hold several ids separated by commas, of which
//! only the first counts.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use anyhow::{Result, anyhow};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::engine::{Engine, Level};
use crate::fsops::{read_json, write_json_atomic};
use crate::state::{AppPaths, ModEntry};

/// Separator of category paths (`categoryPathIn`).
pub const PATH_SEPARATOR: &str = " --> ";

/// Nexus category ids above this, and ids that are not numbers, are the
/// user's own: "Fetch from Nexus Mods" keeps them.
const MAX_NEXUS_ID: u64 = 1000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Category {
    pub name: String,
    #[serde(rename = "parentCategory", default, skip_serializing_if = "Option::is_none")]
    pub parent_category: Option<String>,
    #[serde(default)]
    pub order: i64,
}

pub type CategoryMap = BTreeMap<String, Category>;

/// A game's categories, as stored.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GameCategories {
    /// Nexus Mods' numeric id of the game (`/v1/games/{domain}` → `id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nexus_game_id: Option<u64>,
    #[serde(default)]
    pub categories: CategoryMap,
}

fn file(paths: &AppPaths, game: &str) -> std::path::PathBuf {
    paths.game_root(game).join("categories.json")
}

impl GameCategories {
    /// `None` until the categories were fetched once (upstream: unset).
    pub fn load(paths: &AppPaths, game: &str) -> Option<Self> {
        read_json(&file(paths, game)).ok().flatten()
    }
    pub fn save(&self, paths: &AppPaths, game: &str) -> Result<()> {
        write_json_atomic(&file(paths, game), self)
    }
}

/// One category as `/v1/games/{domain}` lists it (`IModCategory`).
#[derive(Debug, Clone, Deserialize)]
pub struct NexusCategory {
    pub category_id: u64,
    pub name: String,
    /// The parent's id, or `false` at the top.
    #[serde(default)]
    pub parent_category: Value,
}

impl NexusCategory {
    pub(crate) fn parent(&self) -> Option<String> {
        match &self.parent_category {
            Value::Number(n) => n.as_u64().map(|n| n.to_string()),
            Value::String(s) if !s.is_empty() => Some(s.clone()),
            _ => None,
        }
    }
}

/// The categories from Nexus Mods as a dictionary. `by_name` sorts them by
/// name first (the Categories dialog's fetch); otherwise they keep the API's
/// order (the automatic fetch). Orders run 1, 2, 3…; a category in a parent
/// loop loses its parent (`fixLoops`).
pub fn from_nexus(list: &[NexusCategory], by_name: bool) -> CategoryMap {
    let mut list: Vec<&NexusCategory> = list.iter().collect();
    if by_name {
        list.sort_by(|a, b| compare_names(&a.name, &b.name));
    }
    let mut out: CategoryMap = list
        .iter()
        .enumerate()
        .map(|(i, c)| {
            (c.category_id.to_string(), Category { name: c.name.clone(), parent_category: c.parent(), order: i as i64 + 1 })
        })
        .collect();
    fix_loops(&mut out);
    out
}

/// Categories whose parents lead back to themselves go to the top.
fn fix_loops(cats: &mut CategoryMap) {
    let looped: Vec<String> = cats
        .keys()
        .filter(|id| {
            let mut seen = HashSet::new();
            let mut cur = cats.get(*id).and_then(|c| c.parent_category.clone());
            while let Some(p) = cur {
                if &p == *id {
                    return true;
                }
                if !seen.insert(p.clone()) {
                    return false;
                }
                cur = cats.get(&p).and_then(|c| c.parent_category.clone());
            }
            false
        })
        .cloned()
        .collect();
    for id in looped {
        if let Some(c) = cats.get_mut(&id) {
            c.parent_category = None;
        }
    }
}

/// The fetched categories plus the user's own ones from `existing`
/// (upstream keeps ids that aren't numbers or are above 1000).
pub fn merge_custom(mut fetched: CategoryMap, existing: &CategoryMap) -> CategoryMap {
    for (id, c) in existing {
        if id.parse::<u64>().map_or(true, |n| n > MAX_NEXUS_ID) {
            fetched.insert(id.clone(), c.clone());
        }
    }
    fetched
}

/// Case-insensitive name order (upstream's `localeCompare`).
pub fn compare_names(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b))
}

/// The first id of a `category` attribute value.
pub fn first_id(value: &Value) -> Option<String> {
    match value {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) => s.split(',').next().map(str::trim).filter(|s| !s.is_empty()).map(String::from),
        _ => None,
    }
}

/// The category id a mod has: its `category` attribute, else (collections
/// record category names) the category with the name it was installed with.
pub fn mod_category_id(m: &ModEntry, cats: Option<&CategoryMap>) -> Option<String> {
    if let Some(v) = m.attributes.get("category") {
        return first_id(v);
    }
    let name = m.category.as_deref()?;
    id_by_name(cats?, name)
}

/// The category name to show for a mod (the table's "Category" column).
pub fn mod_category_name(m: &ModEntry, cats: Option<&CategoryMap>) -> String {
    match m.attributes.get("category").and_then(first_id) {
        Some(id) => cats.and_then(|c| c.get(&id)).map(|c| c.name.clone()).unwrap_or_default(),
        None => m.category.clone().unwrap_or_default(),
    }
}

/// The first category (in display order) called `name` (upstream `resolveCategoryId`).
pub fn id_by_name(cats: &CategoryMap, name: &str) -> Option<String> {
    sorted_ids(cats).into_iter().find(|id| cats[id].name == name)
}

/// Ids by `order`, then by id (numbers compared as numbers) (`byCategoryOrder`).
pub fn sorted_ids(cats: &CategoryMap) -> Vec<String> {
    let mut ids: Vec<String> = cats.keys().cloned().collect();
    ids.sort_by(|a, b| cats[a].order.cmp(&cats[b].order).then_with(|| numeric_cmp(a, b)));
    ids
}

fn numeric_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    match (a.parse::<u64>(), b.parse::<u64>()) {
        (Ok(x), Ok(y)) => x.cmp(&y),
        (Ok(_), Err(_)) => std::cmp::Ordering::Less,
        (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
        _ => a.cmp(b),
    }
}

/// `id` and its parents, nearest first (stops at a loop or an unknown parent).
pub fn ancestors(cats: &CategoryMap, id: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = Some(id.to_string());
    while let Some(c) = cur {
        if out.contains(&c) || !cats.contains_key(&c) {
            break;
        }
        cur = cats[&c].parent_category.clone();
        out.push(c);
    }
    out
}

/// "Parent --> Child" (`categoryPathIn`). With `hide_top_level` the top
/// category is left out, unless it is the category itself. `None` for an
/// unknown id.
pub fn path(cats: &CategoryMap, id: &str, hide_top_level: bool) -> Option<String> {
    let chain = ancestors(cats, id);
    if chain.is_empty() {
        return None;
    }
    let mut names: Vec<&str> = chain.iter().rev().map(|c| cats[c].name.as_str()).collect();
    if hide_top_level && names.len() > 1 {
        names.remove(0);
    }
    Some(names.join(PATH_SEPARATOR))
}

/// The choices of the "Category" field: `(id, path)` in category order
/// (`categoryChoices`).
pub fn choices(cats: &CategoryMap, hide_top_level: bool) -> Vec<(String, String)> {
    sorted_ids(cats).into_iter().filter_map(|id| path(cats, &id, hide_top_level).map(|p| (id, p))).collect()
}

/// Children by parent id, `""` for the top level, each list in category
/// order. Categories whose parent is gone or in a loop are at the top.
pub fn children(cats: &CategoryMap) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for id in sorted_ids(cats) {
        let parent = cats[&id]
            .parent_category
            .clone()
            .filter(|p| cats.contains_key(p) && !ancestors(cats, p).contains(&id))
            .unwrap_or_default();
        out.entry(parent).or_default().push(id);
    }
    out
}

/// The tree's ids, parents before their children, siblings in order.
pub fn preorder(cats: &CategoryMap) -> Vec<String> {
    preorder_of(&children(cats))
}

fn preorder_of(children: &BTreeMap<String, Vec<String>>) -> Vec<String> {
    fn walk(children: &BTreeMap<String, Vec<String>>, id: &str, out: &mut Vec<String>) {
        for c in children.get(id).map(Vec::as_slice).unwrap_or_default() {
            if out.contains(c) {
                continue;
            }
            out.push(c.clone());
            walk(children, c, out);
        }
    }
    let mut out = Vec::new();
    walk(children, "", &mut out);
    out
}

/// `id` and everything below it.
pub fn descendants(cats: &CategoryMap, id: &str) -> Vec<String> {
    let children = children(cats);
    let mut out = vec![id.to_string()];
    let mut i = 0;
    while i < out.len() {
        for c in children.get(&out[i]).cloned().unwrap_or_default() {
            if !out.contains(&c) {
                out.push(c);
            }
        }
        i += 1;
    }
    out
}

/// Where a dragged category goes, relative to the one it is dropped on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drop {
    Before,
    After,
    Inside,
}

/// A new category (upstream gives it a random UUID and order 0). Returns its id.
pub fn add(cats: &mut CategoryMap, name: &str, parent: Option<&str>) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    cats.insert(id.clone(), Category { name: name.trim().to_string(), parent_category: parent.map(String::from), order: 0 });
    id
}

/// Remove a category and everything below it. Mods keep their ids (as upstream).
pub fn remove(cats: &mut CategoryMap, id: &str) -> Vec<String> {
    let gone = descendants(cats, id);
    for g in &gone {
        cats.remove(g);
    }
    gone
}

/// Move `id` before, after or into `target` (drag and drop in the
/// Categories dialog). Refused onto itself or one of its own descendants.
/// Orders become the tree's preorder position, from 0 (`setCategoryOrder`).
pub fn move_to(cats: &mut CategoryMap, id: &str, target: &str, drop: Drop) -> Result<()> {
    if !cats.contains_key(id) || !cats.contains_key(target) {
        anyhow::bail!("unknown category");
    }
    if descendants(cats, id).iter().any(|d| d == target) {
        anyhow::bail!("A category can't be moved into itself");
    }
    let mut kids = children(cats);
    for list in kids.values_mut() {
        list.retain(|c| c != id);
    }
    let parent = match drop {
        Drop::Inside => target.to_string(),
        _ => kids.iter().find(|(_, l)| l.iter().any(|c| c == target)).map(|(p, _)| p.clone()).unwrap_or_default(),
    };
    let list = kids.entry(parent.clone()).or_default();
    match drop {
        Drop::Inside => list.push(id.to_string()),
        Drop::Before | Drop::After => {
            let at = list.iter().position(|c| c == target).unwrap_or(list.len());
            list.insert(if drop == Drop::After { at + 1 } else { at }, id.to_string());
        }
    }
    let new_parent = (!parent.is_empty()).then_some(parent);
    if let Some(c) = cats.get_mut(id) {
        c.parent_category = new_parent;
    }
    for (i, c) in preorder_of(&kids).iter().enumerate() {
        if let Some(cat) = cats.get_mut(c) {
            cat.order = i as i64;
        }
    }
    Ok(())
}

/// "Sort A-Z": every level by name, then orders by preorder position.
pub fn sort_alphabetically(cats: &mut CategoryMap) {
    let mut kids = children(cats);
    for list in kids.values_mut() {
        list.sort_by(|a, b| compare_names(&cats[a].name, &cats[b].name));
    }
    for (i, c) in preorder_of(&kids).iter().enumerate() {
        if let Some(cat) = cats.get_mut(c) {
            cat.order = i as i64;
        }
    }
}

/// Mods per category id (the first id of each mod's category).
pub fn mod_counts<'a>(mods: impl Iterator<Item = &'a ModEntry>, cats: &CategoryMap) -> HashMap<String, usize> {
    let mut out = HashMap::new();
    for m in mods {
        if let Some(id) = mod_category_id(m, Some(cats)) {
            *out.entry(id).or_insert(0) += 1;
        }
    }
    out
}

/// Mods in a category and below it.
pub fn nested_count(cats: &CategoryMap, counts: &HashMap<String, usize>, id: &str) -> usize {
    descendants(cats, id).iter().map(|d| counts.get(d).copied().unwrap_or(0)).sum()
}

// ----- engine -----------------------------------------------------------------

/// The Categories dialog's fetch problem: (title, detail).
pub type FetchError = (String, String);

impl Engine {
    /// Read the active game's categories (on game activation).
    pub fn load_categories(&self) {
        let Some(game) = self.game() else { return };
        let cats = GameCategories::load(&self.paths, game.id()).map(Arc::new);
        self.mutate(|s| {
            s.categories = cats;
            s.categories_error = None;
        });
    }

    /// Upstream `shouldFetchCategories`: the game has no categories yet, none
    /// are being fetched, and the user is logged in.
    pub fn maybe_fetch_categories(self: &Arc<Self>) {
        let wanted = {
            let s = self.snapshot();
            s.game.is_some() && s.categories.is_none() && !s.categories_fetching && self.nexus.has_api_key()
        };
        if wanted {
            let this = self.clone();
            self.spawn(async move { this.fetch_categories(false).await });
        }
    }

    /// Fetch the categories from Nexus Mods. `from_dialog` ("Fetch from Nexus
    /// Mods" in the Categories dialog) sorts them by name and keeps the user's
    /// own; the automatic fetch replaces everything. Problems of the dialog's
    /// fetch show in the dialog, the others as a notification.
    pub async fn fetch_categories(self: &Arc<Self>, from_dialog: bool) -> Result<()> {
        let game = self.game().ok_or_else(|| anyhow!("no game selected"))?;
        if !self.nexus.has_api_key() {
            if from_dialog {
                self.mutate(|s| s.categories_error = Some(("Failed to fetch categories from Nexus Mods".into(), "You must be logged in to use this feature.".into())));
            } else {
                self.notify(Level::Error, "An error occurred retrieving categories: You are not logged in to Nexus Mods!");
            }
            return Ok(());
        }
        if self.mutate(|s| std::mem::replace(&mut s.categories_fetching, true)) {
            return Ok(());
        }
        self.mutate(|s| s.categories_error = None);
        let result = self.nexus.game_info(game.nexus_domain()).await;
        self.mutate(|s| s.categories_fetching = false);
        let info = match result {
            Ok(info) => info,
            Err(e) => {
                tracing::warn!(error = %format!("{e:#}"), "fetching categories");
                if from_dialog {
                    self.mutate(|s| s.categories_error = Some(("Failed to fetch categories from Nexus Mods".into(), format!("{e:#}"))));
                } else {
                    self.notify(Level::Error, format!("Failed to retrieve categories: {e:#}"));
                }
                return Ok(());
            }
        };
        // The game changed meanwhile: these belong to another one.
        if self.game().is_none_or(|g| g.id() != game.id()) {
            return Ok(());
        }
        let fetched = from_nexus(&info.categories, from_dialog);
        let existing = self.snapshot().categories.as_ref().map(|c| c.categories.clone()).unwrap_or_default();
        let categories = if from_dialog { merge_custom(fetched, &existing) } else { fetched };
        let cats = GameCategories { nexus_game_id: Some(info.id), categories };
        cats.save(&self.paths, game.id())?;
        self.mutate(|s| s.categories = Some(Arc::new(cats)));
        Ok(())
    }

    /// The Categories dialog opened again: its last fetch problem goes.
    pub fn clear_categories_error(&self) {
        self.mutate(|s| s.categories_error = None);
    }

    /// Change the active game's categories (the Categories dialog) and save them.
    pub fn edit_categories<R>(&self, f: impl FnOnce(&mut CategoryMap) -> R) -> Result<R> {
        let game = self.game().ok_or_else(|| anyhow!("no game selected"))?;
        let mut cats = self.snapshot().categories.as_deref().cloned().unwrap_or_default();
        let r = f(&mut cats.categories);
        cats.save(&self.paths, game.id())?;
        self.mutate(|s| s.categories = Some(Arc::new(cats)));
        Ok(r)
    }

    /// Nexus Mods' numeric id of the active game, fetched with the
    /// categories when not known yet.
    pub async fn nexus_game_id(self: &Arc<Self>) -> Result<u64> {
        if let Some(id) = self.snapshot().categories.as_ref().and_then(|c| c.nexus_game_id) {
            return Ok(id);
        }
        let game = self.game().ok_or_else(|| anyhow!("no game selected"))?;
        let info = self.nexus.game_info(game.nexus_domain()).await?;
        let id = info.id;
        if self.game().is_some_and(|g| g.id() == game.id()) {
            let mut cats = self.snapshot().categories.as_deref().cloned();
            match &mut cats {
                Some(c) => c.nexus_game_id = Some(id),
                // Nothing stored yet: keep the fetch's categories too.
                None => cats = Some(GameCategories { nexus_game_id: Some(id), categories: from_nexus(&info.categories, false) }),
            }
            let cats = cats.unwrap_or_default();
            cats.save(&self.paths, game.id())?;
            self.mutate(|s| s.categories = Some(Arc::new(cats)));
        }
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn nexus(list: Value) -> Vec<NexusCategory> {
        serde_json::from_value(list).unwrap()
    }

    /// Skyrim's categories as `/v1/games/skyrimspecialedition` lists them (part).
    fn skyrim() -> CategoryMap {
        from_nexus(
            &nexus(json!([
                { "category_id": 1, "name": "Skyrim Special Edition", "parent_category": false },
                { "category_id": 2, "name": "Weapons", "parent_category": 1 },
                { "category_id": 3, "name": "Audio", "parent_category": 1 },
                { "category_id": 4, "name": "Music", "parent_category": 3 },
                { "category_id": 5, "name": "Armour", "parent_category": 1 }
            ])),
            false,
        )
    }

    #[test]
    fn nexus_categories_become_a_tree_in_api_order() {
        let c = skyrim();
        assert_eq!(c["1"].parent_category, None);
        assert_eq!(c["4"].parent_category.as_deref(), Some("3"));
        assert_eq!(c.values().map(|c| c.order).collect::<Vec<_>>(), [1, 2, 3, 4, 5]);
        assert_eq!(preorder(&c), ["1", "2", "3", "4", "5"]);
        // The dialog's fetch sorts by name.
        let by_name = from_nexus(&nexus(json!([{ "category_id": 9, "name": "b" }, { "category_id": 8, "name": "A" }])), true);
        assert_eq!(by_name["8"].order, 1);
        assert_eq!(by_name["9"].order, 2);
    }

    #[test]
    fn loops_are_broken() {
        let c = from_nexus(
            &nexus(json!([
                { "category_id": 1, "name": "a", "parent_category": 2 },
                { "category_id": 2, "name": "b", "parent_category": 1 },
                { "category_id": 3, "name": "c", "parent_category": 2 }
            ])),
            false,
        );
        assert_eq!(c["1"].parent_category, None);
        assert_eq!(c["2"].parent_category, None);
        assert_eq!(c["3"].parent_category.as_deref(), Some("2"));
    }

    #[test]
    fn paths_names_and_choices() {
        let c = skyrim();
        assert_eq!(path(&c, "4", false).unwrap(), "Skyrim Special Edition --> Audio --> Music");
        assert_eq!(path(&c, "4", true).unwrap(), "Audio --> Music");
        assert_eq!(path(&c, "1", true).unwrap(), "Skyrim Special Edition", "the top level stays when it is the category");
        assert_eq!(path(&c, "99", false), None);
        let ch = choices(&c, true);
        assert_eq!(ch[0], ("1".to_string(), "Skyrim Special Edition".to_string()));
        assert_eq!(ch[3], ("4".to_string(), "Audio --> Music".to_string()));
        assert_eq!(first_id(&json!("95,1704")).as_deref(), Some("95"));
        assert_eq!(first_id(&json!(4)).as_deref(), Some("4"));
        assert_eq!(first_id(&json!(null)), None);
    }

    #[test]
    fn a_mods_category_from_its_attribute_or_the_collections_name() {
        let c = skyrim();
        let mut m = ModEntry::new_for_test("m");
        assert_eq!(mod_category_name(&m, Some(&c)), "");
        m.category = Some("Music".into());
        assert_eq!(mod_category_id(&m, Some(&c)).as_deref(), Some("4"));
        assert_eq!(mod_category_name(&m, Some(&c)), "Music");
        m.attributes.insert("category".into(), json!("2,4"));
        assert_eq!(mod_category_id(&m, Some(&c)).as_deref(), Some("2"));
        assert_eq!(mod_category_name(&m, Some(&c)), "Weapons");
        let counts = mod_counts([&m].into_iter(), &c);
        assert_eq!(counts["2"], 1);
        assert_eq!(nested_count(&c, &counts, "1"), 1);
    }

    #[test]
    fn user_categories_survive_a_fetch() {
        let mut existing = skyrim();
        existing.get_mut("2").unwrap().name = "Renamed".into();
        let mine = add(&mut existing, "Mine", Some("1"));
        existing.insert("2001".into(), Category { name: "Big id".into(), parent_category: None, order: 0 });
        let merged = merge_custom(skyrim(), &existing);
        assert_eq!(merged["2"].name, "Weapons", "a Nexus category's edits are lost, as upstream");
        assert_eq!(merged[&mine].name, "Mine");
        assert!(merged.contains_key("2001"));
    }

    #[test]
    fn moving_removing_and_sorting() {
        let mut c = skyrim();
        // Weapons into Audio, after Music.
        move_to(&mut c, "2", "4", Drop::After).unwrap();
        assert_eq!(c["2"].parent_category.as_deref(), Some("3"));
        assert_eq!(preorder(&c), ["1", "3", "4", "2", "5"]);
        assert_eq!(c["1"].order, 0);
        // Audio to the top, before the game's category.
        move_to(&mut c, "3", "1", Drop::Before).unwrap();
        assert_eq!(c["3"].parent_category, None);
        assert_eq!(preorder(&c), ["3", "4", "2", "1", "5"]);
        // Not into its own child.
        assert!(move_to(&mut c, "3", "4", Drop::Inside).is_err());
        move_to(&mut c, "5", "4", Drop::Inside).unwrap();
        assert_eq!(c["5"].parent_category.as_deref(), Some("4"));

        sort_alphabetically(&mut c);
        // Audio before Skyrim Special Edition; under Audio, Music before Weapons.
        assert_eq!(preorder(&c), ["3", "4", "5", "2", "1"]);
        let gone = remove(&mut c, "3");
        assert_eq!(gone.len(), 4);
        assert_eq!(c.keys().collect::<Vec<_>>(), ["1"]);
    }
}
