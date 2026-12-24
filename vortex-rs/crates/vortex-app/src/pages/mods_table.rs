//! The Mods table's columns, sorting, grouping and filtering (upstream
//! `ModList`'s table attributes and `SuperTable`), apart from drawing them.

use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap, HashSet};

use chrono::{DateTime, Utc};
use vortex_core::categories::{self, CategoryMap};
use vortex_core::engine::Snapshot;
use vortex_core::mod_meta::{self, TableSettings};
use vortex_core::nexus::updates::{UpdateState, update_state};
use vortex_core::state::{CollectionEntry, ModEntry};

use crate::i18n::t;

/// The quick filters beside the search box.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ModFilter {
    #[default]
    All,
    Enabled,
    Disabled,
    Collection,
}

impl ModFilter {
    pub const ALL: [ModFilter; 4] = [ModFilter::All, ModFilter::Enabled, ModFilter::Disabled, ModFilter::Collection];

    pub fn matches(self, m: &ModEntry) -> bool {
        match self {
            ModFilter::All => true,
            ModFilter::Enabled => m.enabled,
            ModFilter::Disabled => !m.enabled,
            ModFilter::Collection => m.collection.is_some(),
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            ModFilter::All => "All",
            ModFilter::Enabled => "Enabled",
            ModFilter::Disabled => "Disabled",
            ModFilter::Collection => "From collections",
        }
    }
}

/// "<Unassigned>" in the category filter.
pub const UNASSIGNED: &str = "__unassigned";

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Col {
    Status,
    Name,
    Version,
    Author,
    Archive,
    Size,
    Category,
    ModType,
    Source,
    Endorsed,
    Tracked,
    Collection,
    Content,
    Dependencies,
    Highlight,
    Installed,
    Enabled,
    Downloaded,
}

pub struct ColumnDef {
    pub col: Col,
    /// Key in the saved table settings.
    pub id: &'static str,
    pub name: &'static str,
    /// Default width in pixels (the name column takes what is left).
    pub width: f32,
    pub default_on: bool,
    pub can_hide: bool,
    pub groupable: bool,
}

const fn def(col: Col, id: &'static str, name: &'static str, width: f32, default_on: bool, groupable: bool) -> ColumnDef {
    ColumnDef { col, id, name, width, default_on, can_hide: true, groupable }
}

/// Upstream's columns in upstream's order (`position`), with upstream's
/// names and which are shown at first.
pub const COLUMNS: [ColumnDef; 18] = [
    ColumnDef { col: Col::Status, id: "enabled", name: "modsTable::columns::status", width: 104., default_on: true, can_hide: false, groupable: true },
    ColumnDef { col: Col::Name, id: "name", name: "Mod Name", width: 240., default_on: true, can_hide: false, groupable: false },
    def(Col::Version, "version", "modsTable::columns::version", 110., true, true),
    def(Col::Author, "author", "modsTable::columns::author", 140., false, true),
    def(Col::Archive, "fileName", "modsTable::columns::archiveName", 200., false, false),
    def(Col::Size, "modSize", "modsTable::columns::modSize", 90., false, false),
    def(Col::Category, "category", "modsTable::columns::category", 160., true, true),
    def(Col::ModType, "modType", "modsTable::columns::modType", 120., false, true),
    def(Col::Source, "modSource", "modsTable::columns::source", 110., false, true),
    def(Col::Endorsed, "endorsed", "Endorsed", 120., true, true),
    def(Col::Tracked, "tracked", "Tracking", 80., false, true),
    def(Col::Collection, "collection", "modsTable::columns::collection", 160., false, true),
    def(Col::Content, "content", "Content", 130., false, false),
    def(Col::Dependencies, "dependencies", "Dependencies", 96., true, false),
    def(Col::Highlight, "modHighlight", "Highlight", 80., false, false),
    def(Col::Installed, "installTime", "modsTable::columns::installTime", 120., false, false),
    def(Col::Enabled, "enabledTime", "modsTable::columns::enabledTime", 120., false, false),
    def(Col::Downloaded, "downloadTime", "modsTable::columns::downloadTime", 120., false, false),
];

pub const MIN_WIDTH: f32 = 48.;

impl Col {
    pub fn def(self) -> &'static ColumnDef {
        COLUMNS.iter().find(|c| c.col == self).unwrap_or(&COLUMNS[1])
    }
    pub fn by_id(id: &str) -> Option<Col> {
        COLUMNS.iter().find(|c| c.id == id).map(|c| c.col)
    }
    pub fn visible(self, t: &TableSettings) -> bool {
        let d = self.def();
        !d.can_hide || t.columns.get(d.id).and_then(|c| c.enabled).unwrap_or(d.default_on)
    }
    pub fn width(self, t: &TableSettings) -> f32 {
        let d = self.def();
        t.columns.get(d.id).and_then(|c| c.width).unwrap_or(d.width).max(MIN_WIDTH)
    }
}

/// The columns shown, in order.
pub fn visible_columns(t: &TableSettings) -> Vec<Col> {
    COLUMNS.iter().map(|c| c.col).filter(|c| c.visible(t)).collect()
}

/// What sorting, grouping and drawing read besides the mod.
pub struct Ctx<'a> {
    pub cats: Option<&'a CategoryMap>,
    pub hide_top: bool,
    pub collections: &'a std::collections::BTreeMap<String, CollectionEntry>,
    /// When each archive finished downloading, by file name (only filled
    /// when the "Downloaded Time" column needs it).
    pub downloaded: HashMap<&'a str, DateTime<Utc>>,
    pub tracked: Option<&'a HashSet<(String, u64)>>,
}

impl<'a> Ctx<'a> {
    pub fn new(s: &'a Snapshot, with_downloads: bool) -> Self {
        let downloaded = if with_downloads {
            s.downloads.files.values().map(|d| (d.file_name.as_str(), d.finished_at)).collect()
        } else {
            HashMap::new()
        };
        Ctx {
            cats: s.categories.as_ref().map(|c| &c.categories),
            hide_top: s.settings.hide_top_level_category,
            collections: &s.game_state.collections,
            downloaded,
            tracked: s.mod_meta.tracked.as_deref(),
        }
    }

    pub fn category_name(&self, m: &ModEntry) -> String {
        categories::mod_category_name(m, self.cats)
    }

    pub fn category_id(&self, m: &ModEntry) -> Option<String> {
        categories::mod_category_id(m, self.cats)
    }

    /// The category as the details pane shows it ("Parent --> Child").
    pub fn category_path(&self, m: &ModEntry) -> String {
        match (self.category_id(m), self.cats) {
            (Some(id), Some(c)) => categories::path(c, &id, self.hide_top).unwrap_or_else(|| self.category_name(m)),
            _ => self.category_name(m),
        }
    }

    pub fn collection_name(&self, m: &ModEntry) -> String {
        m.collection
            .as_ref()
            .map(|c| self.collections.get(c).map(|e| e.name.clone()).unwrap_or_else(|| c.clone()))
            .unwrap_or_default()
    }

    pub fn tracked(&self, m: &ModEntry) -> Option<bool> {
        let n = m.nexus.as_ref().filter(|_| m.mod_type != "collection")?;
        Some(self.tracked?.contains(&(n.domain.to_lowercase(), n.mod_id)))
    }

    pub fn downloaded_at(&self, m: &ModEntry) -> Option<DateTime<Utc>> {
        self.downloaded.get(m.archive_name.as_deref()?).copied()
    }
}

/// A mod type as upstream names it ("" is "Default").
pub fn mod_type_name(m: &ModEntry) -> &str {
    if m.mod_type.is_empty() { "Default" } else { &m.mod_type }
}

/// The text a column sorts, groups and searches by.
pub fn text_of(col: Col, m: &ModEntry, cx: &Ctx) -> String {
    match col {
        Col::Status => if m.enabled { t("Enabled") } else { t("Disabled") },
        Col::Name => mod_meta::display_name(m).to_string(),
        Col::Version => m.version.clone().unwrap_or_default(),
        Col::Author => mod_meta::authors(m),
        Col::Archive => m.archive_name.clone().unwrap_or_default(),
        Col::Category => cx.category_name(m),
        Col::ModType if m.mod_type.is_empty() => t(mod_type_name(m)),
        Col::ModType => mod_type_name(m).to_string(),
        Col::Source => mod_meta::source_name(m).to_string(),
        Col::Endorsed => mod_meta::endorsed(m).unwrap_or("").to_string(),
        Col::Collection => cx.collection_name(m),
        Col::Content => m
            .attributes
            .get("content")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(","))
            .unwrap_or_default(),
        Col::Highlight => {
            let get = |k: &str| m.attributes.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
            format!("{} {}", get("color"), get("icon"))
        }
        Col::Tracked => match cx.tracked(m) {
            Some(true) => t("Tracked"),
            Some(false) => t("Not tracked"),
            None => String::new(),
        },
        Col::Size | Col::Dependencies | Col::Installed | Col::Enabled | Col::Downloaded => String::new(),
    }
}

/// Columns that sort by a number.
fn numeric(col: Col) -> bool {
    matches!(col, Col::Status | Col::Size | Col::Dependencies | Col::Installed | Col::Enabled | Col::Downloaded)
}

/// The number a [`numeric`] column sorts by (missing ones first).
fn number_of(col: Col, m: &ModEntry, cx: &Ctx) -> i64 {
    match col {
        Col::Size => m.attributes.get("modSize").and_then(|v| v.as_i64()).unwrap_or(-1),
        Col::Dependencies => m.rules.len() as i64,
        Col::Installed => m.installed_at.timestamp_millis(),
        Col::Enabled => mod_meta::time_attr(m, "enabledTime").map_or(-1, |t| t.timestamp_millis()),
        Col::Downloaded => cx.downloaded_at(m).map_or(-1, |t| t.timestamp_millis()),
        // Enabled first when ascending.
        Col::Status => i64::from(!m.enabled),
        _ => 0,
    }
}

/// "Mod 2" before "Mod 10", case-insensitive.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    natural_cmp_lower(&a.to_lowercase(), &b.to_lowercase())
}

/// [`natural_cmp`] of text already in lower case (sorting keys): no
/// allocation, numbers compared by value.
fn natural_cmp_lower(a: &str, b: &str) -> Ordering {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let (mut i, mut j) = (0, 0);
    let digits = |s: &[u8], mut k: usize| {
        while k < s.len() && s[k].is_ascii_digit() {
            k += 1;
        }
        k
    };
    let trim = |s: &[u8]| -> usize { s.iter().take_while(|c| **c == b'0').count() };
    while i < a.len() && j < b.len() {
        if a[i].is_ascii_digit() && b[j].is_ascii_digit() {
            let (ei, ej) = (digits(a, i), digits(b, j));
            let (na, nb) = (&a[i..ei], &b[j..ej]);
            let (na, nb) = (&na[trim(na)..], &nb[trim(nb)..]);
            let ord = na.len().cmp(&nb.len()).then_with(|| na.cmp(nb));
            if ord != Ordering::Equal {
                return ord;
            }
            (i, j) = (ei, ej);
        } else {
            let ord = a[i].cmp(&b[j]);
            if ord != Ordering::Equal {
                return ord;
            }
            i += 1;
            j += 1;
        }
    }
    (a.len() - i).cmp(&(b.len() - j))
}

/// A group of the grouped table: its key and the label its header shows.
pub fn group_of(col: Col, m: &ModEntry, cx: &Ctx) -> (String, String) {
    let text = match col {
        Col::Version => match update_state(m) {
            UpdateState::Current => t("modsTable::groups::upToDate"),
            _ => t("modsTable::groups::updateAvailable"),
        },
        Col::Category => {
            let name = cx.category_name(m);
            if name.is_empty() {
                return (String::new(), t("modsTable::groups::noCategory"));
            }
            name
        }
        Col::Endorsed if mod_meta::endorsed(m).is_none() => "N/A".into(),
        _ => text_of(col, m, cx),
    };
    if text.is_empty() { (String::new(), t("<Unspecified>")) } else { (text.clone(), text) }
}

/// One line of the table.
#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    /// A group's header: "{label} ({count})".
    Group { key: String, label: String, count: usize, collapsed: bool },
    /// A mod, by its index in [`Rows::mods`].
    Mod(usize),
}

#[derive(Clone, Debug, Default)]
pub struct Rows {
    /// The mods shown, in order (collapsed groups' mods left out).
    pub mods: Vec<String>,
    pub lines: Vec<Line>,
    /// Mods that pass the filters, collapsed ones included.
    pub matching: usize,
}

impl Rows {
    /// The line that shows mod `id`.
    pub fn line_of(&self, id: &str) -> Option<usize> {
        let ix = self.mods.iter().position(|m| m == id)?;
        self.lines.iter().position(|l| *l == Line::Mod(ix))
    }
}

/// A group's key as kept in `collapsed_groups`.
pub fn collapsed_key(col: Col, key: &str) -> String {
    format!("{}:{key}", col.def().id)
}

/// Filter, sort and group the mods for the table.
pub fn build_rows(s: &Snapshot, t: &TableSettings, query: &str, filter: ModFilter) -> Rows {
    let sort_col = t.sort_by.as_deref().and_then(Col::by_id).unwrap_or(Col::Name);
    let group_col = t.group_by.as_deref().and_then(Col::by_id).filter(|c| c.def().groupable);
    let needs_downloads = sort_col == Col::Downloaded;
    let cx = Ctx::new(s, needs_downloads);
    let q = query.trim().to_lowercase();
    // The category filter matches a category and everything below it.
    let cat_filter: Option<HashSet<&str>> = (!t.category_filter.is_empty()).then(|| t.category_filter.iter().map(String::as_str).collect());

    let mut rows: Vec<(&ModEntry, String)> = s
        .game_state
        .mods
        .values()
        .filter(|m| filter.matches(m))
        .filter(|m| {
            let Some(f) = &cat_filter else { return true };
            match cx.category_id(m) {
                None => f.contains(UNASSIGNED),
                Some(id) => match cx.cats {
                    Some(c) => categories::ancestors(c, &id).iter().any(|a| f.contains(a.as_str())) || f.contains(id.as_str()),
                    None => f.contains(id.as_str()),
                },
            }
        })
        .filter(|m| {
            q.is_empty()
                || mod_meta::display_name(m).to_lowercase().contains(&q)
                || m.name.to_lowercase().contains(&q)
                || m.author.as_deref().is_some_and(|a| a.to_lowercase().contains(&q))
                || m.mod_type.to_lowercase().contains(&q)
                || cx.category_name(m).to_lowercase().contains(&q)
        })
        .map(|m| (m, mod_meta::display_name(m).to_lowercase()))
        .collect();

    // Sort: by the column, then by name.
    if numeric(sort_col) {
        let mut keyed: Vec<(i64, &ModEntry, String)> =
            rows.into_iter().map(|(m, n)| (number_of(sort_col, m, &cx), m, n)).collect();
        keyed.sort_by(|a, b| {
            let ord = a.0.cmp(&b.0);
            let ord = if t.sort_desc { ord.reverse() } else { ord };
            ord.then_with(|| natural_cmp_lower(&a.2, &b.2))
        });
        rows = keyed.into_iter().map(|(_, m, n)| (m, n)).collect();
    } else if sort_col == Col::Name {
        rows.sort_by(|a, b| {
            let ord = natural_cmp_lower(&a.1, &b.1);
            if t.sort_desc { ord.reverse() } else { ord }
        });
    } else {
        let mut keyed: Vec<(String, &ModEntry, String)> =
            rows.into_iter().map(|(m, n)| (text_of(sort_col, m, &cx).to_lowercase(), m, n)).collect();
        keyed.sort_by(|a, b| {
            // Empty values last, whichever way.
            let ord = match (a.0.is_empty(), b.0.is_empty()) {
                (true, false) => return Ordering::Greater,
                (false, true) => return Ordering::Less,
                _ => natural_cmp_lower(&a.0, &b.0),
            };
            let ord = if t.sort_desc { ord.reverse() } else { ord };
            ord.then_with(|| natural_cmp_lower(&a.2, &b.2))
        });
        rows = keyed.into_iter().map(|(_, m, n)| (m, n)).collect();
    }

    let matching = rows.len();
    let mut out = Rows { matching, ..Default::default() };
    match group_col {
        None => {
            out.mods = rows.into_iter().map(|(m, _)| m.id.clone()).collect();
            out.lines = (0..out.mods.len()).map(Line::Mod).collect();
        }
        Some(col) => {
            // Groups in label order, "<Unspecified>" last; mods keep the sort order.
            let mut groups: Vec<(String, String, Vec<&ModEntry>)> = Vec::new();
            let mut index: HashMap<String, usize> = HashMap::new();
            for (m, _) in &rows {
                let (key, label) = group_of(col, m, &cx);
                let i = *index.entry(key.clone()).or_insert_with(|| {
                    groups.push((key, label, Vec::new()));
                    groups.len() - 1
                });
                groups[i].2.push(m);
            }
            groups.sort_by(|a, b| match (a.0.is_empty(), b.0.is_empty()) {
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                _ => natural_cmp(&a.1, &b.1),
            });
            let collapsed: &BTreeSet<String> = &t.collapsed_groups;
            for (key, label, mods) in groups {
                let folded = collapsed.contains(&collapsed_key(col, &key));
                out.lines.push(Line::Group { key, label, count: mods.len(), collapsed: folded });
                if !folded {
                    for m in mods {
                        out.lines.push(Line::Mod(out.mods.len()));
                        out.mods.push(m.id.clone());
                    }
                }
            }
        }
    }
    out
}

/// The categories the filter offers: those in use and their parents, in
/// category order, as `(id, path)`.
pub fn filter_choices(s: &Snapshot) -> Vec<(String, String)> {
    let cx = Ctx::new(s, false);
    let Some(cats) = cx.cats else {
        // Not fetched: the names collections gave.
        let names: BTreeSet<String> = s.game_state.mods.values().filter_map(|m| m.category.clone()).collect();
        return names.into_iter().map(|n| (n.clone(), n)).collect();
    };
    let mut used: HashSet<String> = HashSet::new();
    for m in s.game_state.mods.values() {
        if let Some(id) = cx.category_id(m) {
            used.extend(categories::ancestors(cats, &id));
        }
    }
    categories::choices(cats, cx.hide_top).into_iter().filter(|(id, _)| used.contains(id)).collect()
}

/// An enabled mod of the default type (the core's `new_for_test` is for its own tests).
#[cfg(test)]
pub(crate) fn test_mod(id: &str) -> ModEntry {
    serde_json::from_value(serde_json::json!({ "id": id, "name": id, "enabled": true, "installed_at": "2026-01-01T00:00:00Z" })).unwrap()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Instant;

    use serde_json::json;
    use vortex_core::categories::GameCategories;
    use vortex_core::state::NexusRef;

    use super::*;

    fn snapshot(n: usize) -> Snapshot {
        let mut s = Snapshot::default();
        let mut cats = CategoryMap::new();
        for (id, name, parent) in [("1", "Game", None), ("2", "Armour", Some("1")), ("3", "Weapons", Some("1")), ("4", "Swords", Some("3"))] {
            cats.insert(id.into(), categories::Category { name: name.into(), parent_category: parent.map(String::from), order: id.parse().unwrap() });
        }
        s.categories = Some(Arc::new(GameCategories { nexus_game_id: Some(1704), categories: cats }));
        for i in 0..n {
            let mut m = crate::pages::mods_table::test_mod(&format!("mod{i}"));
            m.name = format!("Mod {i}");
            m.enabled = i % 3 != 0;
            m.version = Some(format!("1.{}", i % 7));
            m.author = Some(format!("Author {}", i % 13));
            m.nexus = Some(NexusRef { domain: "skyrimspecialedition".into(), mod_id: i as u64 + 1, file_id: 1 });
            if i % 4 != 0 {
                m.attributes.insert("category".into(), json!(["2", "3", "4"][i % 3]));
            }
            if i % 5 == 0 {
                m.attributes.insert("newestFileId".into(), json!(99));
            }
            if i % 2 == 0 {
                m.collection = Some("coll".into());
            }
            s.game_state.mods.insert(m.id.clone(), m);
        }
        s
    }

    #[test]
    fn sorts_naturally_by_name_by_default() {
        let s = snapshot(12);
        let rows = build_rows(&s, &TableSettings::default(), "", ModFilter::All);
        let names: Vec<&str> = rows.mods.iter().map(|id| s.game_state.mods[id].name.as_str()).collect();
        assert_eq!(names[..3], ["Mod 0", "Mod 1", "Mod 2"]);
        assert_eq!(names[11], "Mod 11");
        let t = TableSettings { sort_desc: true, ..Default::default() };
        assert_eq!(build_rows(&s, &t, "", ModFilter::All).mods[0], "mod11");
    }

    #[test]
    fn sorts_by_category_with_empty_last_then_name() {
        let s = snapshot(8);
        let t = TableSettings { sort_by: Some("category".into()), ..Default::default() };
        let rows = build_rows(&s, &t, "", ModFilter::All);
        let cats: Vec<String> = rows.mods.iter().map(|id| Ctx::new(&s, false).category_name(&s.game_state.mods[id])).collect();
        assert_eq!(cats, ["Armour", "Armour", "Swords", "Swords", "Weapons", "Weapons", "", ""]);
    }

    #[test]
    fn groups_and_collapses() {
        let s = snapshot(8);
        let mut t = TableSettings { group_by: Some("category".into()), ..Default::default() };
        let rows = build_rows(&s, &t, "", ModFilter::All);
        let headers: Vec<(String, usize)> = rows
            .lines
            .iter()
            .filter_map(|l| match l {
                Line::Group { label, count, .. } => Some((label.clone(), *count)),
                _ => None,
            })
            .collect();
        assert_eq!(headers, [("Armour".into(), 2), ("Swords".into(), 2), ("Weapons".into(), 2), ("No category".into(), 2)]);
        t.collapsed_groups.insert(collapsed_key(Col::Category, "Armour"));
        let rows = build_rows(&s, &t, "", ModFilter::All);
        assert_eq!(rows.mods.len(), 6);
        assert_eq!(rows.matching, 8);
        assert!(matches!(rows.lines[0], Line::Group { collapsed: true, .. }));
        assert_eq!(rows.lines[1], Line::Group { key: "Swords".into(), label: "Swords".into(), count: 2, collapsed: false });
        assert_eq!(rows.line_of(&rows.mods[0]), Some(2));

        let t = TableSettings { group_by: Some("version".into()), ..Default::default() };
        let labels: Vec<String> = build_rows(&s, &t, "", ModFilter::All)
            .lines
            .iter()
            .filter_map(|l| if let Line::Group { label, .. } = l { Some(label.clone()) } else { None })
            .collect();
        assert_eq!(labels, ["Up-to-date", "Update available"]);
    }

    #[test]
    fn category_filter_includes_subcategories_and_unassigned() {
        let s = snapshot(8);
        let mut t = TableSettings::default();
        t.category_filter.insert("3".into());
        let rows = build_rows(&s, &t, "", ModFilter::All);
        assert_eq!(rows.mods.len(), 4, "Weapons and Swords");
        t.category_filter = [UNASSIGNED.to_string()].into();
        assert_eq!(build_rows(&s, &t, "", ModFilter::All).mods, ["mod0", "mod4"]);
        assert_eq!(build_rows(&s, &TableSettings::default(), "swords", ModFilter::All).mods.len(), 2);
        let choices = filter_choices(&s);
        assert_eq!(choices.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["1", "2", "3", "4"]);
    }

    #[test]
    fn columns_default_to_upstreams() {
        let t = TableSettings::default();
        assert_eq!(visible_columns(&t), [Col::Status, Col::Name, Col::Version, Col::Category, Col::Endorsed, Col::Dependencies]);
        let mut t = TableSettings::default();
        t.columns.insert("enabled".into(), mod_meta::ColumnSettings { enabled: Some(false), width: Some(10.) });
        assert!(Col::Status.visible(&t), "can't be hidden");
        assert_eq!(Col::Status.width(&t), MIN_WIDTH);
    }

    #[test]
    fn natural_order() {
        assert_eq!(natural_cmp("Mod 2", "Mod 10"), Ordering::Less);
        assert_eq!(natural_cmp("a", "B"), Ordering::Less);
        assert_eq!(natural_cmp("v1.10", "v1.9"), Ordering::Greater);
        assert_eq!(natural_cmp("x01", "x1"), Ordering::Equal);
    }

    /// The table with a 2,000-mod collection: building the rows is what runs
    /// on every change, so it has to stay far below a frame.
    #[test]
    fn two_thousand_mods_build_fast() {
        let s = snapshot(2000);
        let cases = [
            ("name", TableSettings::default()),
            ("category", TableSettings { sort_by: Some("category".into()), ..Default::default() }),
            ("version desc", TableSettings { sort_by: Some("version".into()), sort_desc: true, ..Default::default() }),
            ("grouped by category", TableSettings { group_by: Some("category".into()), ..Default::default() }),
            ("install time", TableSettings { sort_by: Some("installTime".into()), ..Default::default() }),
        ];
        for (what, t) in cases {
            let start = Instant::now();
            let mut rows = Rows::default();
            for _ in 0..10 {
                rows = build_rows(&s, &t, "", ModFilter::All);
            }
            let each = start.elapsed() / 10;
            eprintln!("2000 mods, {what}: {each:?} per build");
            assert_eq!(rows.matching, 2000);
            assert!(each.as_millis() < 100, "{what}: {each:?}");
        }
        let start = Instant::now();
        let rows = build_rows(&s, &TableSettings::default(), "mod 19", ModFilter::Enabled);
        eprintln!("2000 mods, search: {:?}", start.elapsed());
        assert!(!rows.mods.is_empty());
    }
}
