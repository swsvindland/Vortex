//! Searching Nexus Mods' collections and mods for the Browse page (upstream
//! `nexus_integration/queries/{collection_search,mod_search,mod,mod_categories}`
//! and the search options of `browse_nexus`). All of it works without a
//! login; with one, the site leaves out what the user has blocked there.

use std::collections::{BTreeMap, HashSet};

use anyhow::{Context, Result};
use chrono::{DateTime, SecondsFormat, Utc};
use reqwest::Method;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{NexusClient, NexusError};

/// Collections and mods per page (`COLLECTIONS_PER_PAGE`, `MODS_PER_PAGE`).
pub const PER_PAGE: u32 = 20;
/// The bounds on a search: characters other than spaces at least, and in all.
pub const MIN_QUERY: usize = 2;
pub const MAX_QUERY: usize = 100;

const SITE: &str = "https://www.nexusmods.com/games";

// ----- collections ---------------------------------------------------------

/// `SORT_OPTIONS`; all of them descending.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CollectionSort {
    RecentlyListed,
    #[default]
    MostEndorsed,
    HighestRated,
    MostDownloaded,
}

impl CollectionSort {
    pub const ALL: [Self; 4] = [Self::RecentlyListed, Self::MostEndorsed, Self::HighestRated, Self::MostDownloaded];

    fn field(self) -> &'static str {
        match self {
            Self::RecentlyListed => "createdAt",
            Self::MostEndorsed => "endorsements",
            Self::HighestRated => "recentRating",
            Self::MostDownloaded => "downloads",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::RecentlyListed => "Recently Listed",
            Self::MostEndorsed => "Most Endorsed",
            Self::HighestRated => "Highest Rated",
            Self::MostDownloaded => "Most Downloaded",
        }
    }
}

/// A collection in the search's results.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListedCollection {
    pub slug: String,
    pub name: String,
    pub summary: String,
    /// The game's Nexus Mods domain.
    pub domain: String,
    pub author: Option<String>,
    pub category: Option<String>,
    /// What the "Easy install" badge says, for one that has it.
    pub easy_install: Option<String>,
    pub endorsements: u64,
    /// The latest published revision.
    pub revision: Option<u32>,
    pub adult: bool,
    pub mods: u64,
    /// Bytes.
    pub size: u64,
    pub picture: Option<String>,
}

impl ListedCollection {
    pub fn page_url(&self) -> String {
        format!("{SITE}/{}/collections/{}", self.domain, self.slug)
    }

    /// The link "Add collection" follows.
    pub fn nxm(&self) -> String {
        super::nxm::NxmUrl::collection(&self.domain, &self.slug, self.revision)
    }
}

/// Numbers the API sends as numbers or as text.
fn number(v: &Value) -> u64 {
    v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())).unwrap_or(0)
}

fn text(v: &Value) -> Option<String> {
    v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from)
}

fn listed_collection(v: &Value) -> Option<ListedCollection> {
    let revision = &v["latestPublishedRevision"];
    let badges = v["badges"].as_array().map(Vec::as_slice).unwrap_or_default();
    let easy = badges.iter().find(|b| b["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case("easy install")));
    Some(ListedCollection {
        slug: text(&v["slug"])?,
        name: text(&v["name"]).unwrap_or_default(),
        summary: text(&v["summary"]).unwrap_or_default(),
        domain: text(&v["game"]["domainName"])?,
        author: text(&v["user"]["name"]),
        category: text(&v["category"]["name"]),
        easy_install: easy.map(|b| text(&b["description"]).unwrap_or_default()),
        endorsements: number(&v["endorsements"]),
        revision: revision["revisionNumber"].as_u64().and_then(|n| u32::try_from(n).ok()),
        adult: revision["adultContent"].as_bool().unwrap_or(false),
        mods: number(&revision["modCount"]),
        size: number(&revision["totalSize"]),
        picture: text(&v["tileImage"]["thumbnailUrl"]).or_else(|| text(&v["tileImage"]["url"])),
    })
}

/// `COLLECTION_SEARCH_QUERY`, with the revision to add.
const COLLECTIONS: &str = "query Collections($filter: CollectionsSearchFilter, $sort: [CollectionsSearchSort!], $offset: Int, $count: Int) {
  collectionsV2(filter: $filter, sort: $sort, offset: $offset, count: $count) {
    totalCount
    nodes {
      id name slug collectionStatus endorsements totalDownloads summary
      badges { name description }
      category { name }
      game { domainName id name }
      latestPublishedRevision { revisionNumber adultContent modCount totalSize }
      tileImage { url thumbnailUrl(size: med) }
      user { name memberId }
    }
  }
}";

/// The API turned a search down as too short to match on (`isSearchTooShortError`).
pub fn too_short(e: &anyhow::Error) -> bool {
    matches!(e.downcast_ref::<NexusError>(), Some(NexusError::GraphQl(m)) if m.contains("Wildcard value must have 2 or more characters"))
}

// ----- mods ----------------------------------------------------------------

/// What the mods can be sorted by, in the order the page lists them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModSort {
    Downloads,
    UniqueDownloads,
    Endorsements,
    Size,
    Added,
    Updated,
    LatestComment,
}

impl ModSort {
    pub const ALL: [Self; 7] =
        [Self::Downloads, Self::UniqueDownloads, Self::Endorsements, Self::Size, Self::Added, Self::Updated, Self::LatestComment];

    fn field(self) -> &'static str {
        match self {
            Self::Downloads => "downloads",
            Self::UniqueDownloads => "unique_downloads",
            Self::Endorsements => "endorsements",
            Self::Size => "size",
            Self::Added => "new",
            Self::Updated => "updated",
            Self::LatestComment => "latest_comment",
        }
    }

    /// `WEBSITE_SORTS`.
    fn website(self) -> &'static str {
        match self {
            Self::Downloads => "downloads",
            Self::UniqueDownloads => "uniqueDownloads",
            Self::Endorsements => "endorsements",
            Self::Size => "size",
            Self::Added => "createdAt",
            Self::Updated => "updatedAt",
            Self::LatestComment => "lastComment",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Downloads => "Downloads",
            Self::UniqueDownloads => "Unique downloads",
            Self::Endorsements => "Endorsements",
            Self::Size => "File size",
            Self::Added => "Date added",
            Self::Updated => "Date updated",
            Self::LatestComment => "Latest comment",
        }
    }

    /// Which way round they are, in words: by age for dates, else by size.
    pub fn order_label(self, descending: bool) -> &'static str {
        match (matches!(self, Self::Added | Self::Updated | Self::LatestComment), descending) {
            (true, false) => "Oldest first",
            (true, true) => "Newest first",
            (false, false) => "Lowest first",
            (false, true) => "Highest first",
        }
    }
}

/// Whether adult mods are shown alongside the rest, left out, or shown alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Adult {
    #[default]
    Include,
    Exclude,
    Only,
}

impl Adult {
    pub const ALL: [Self; 3] = [Self::Include, Self::Exclude, Self::Only];

    pub fn label(self) -> &'static str {
        match self {
            Self::Include => "Show all content",
            Self::Exclude => "Hide adult content",
            Self::Only => "Show only adult content",
        }
    }

    /// In the chip.
    pub fn short(self) -> &'static str {
        match self {
            Self::Include => "All content",
            Self::Exclude => "No adult content",
            Self::Only => "Adult content only",
        }
    }
}

/// The "Dates" filter: days back, `None` for all time, with its long and short label.
pub const TIME_RANGES: [(Option<u32>, &str, &str); 6] = [
    (Some(1), "Last 24 hours", "24 hours"),
    (Some(7), "Last 7 days", "7 days"),
    (Some(14), "Last 14 days", "14 days"),
    (Some(28), "Last 28 days", "28 days"),
    (Some(365), "Last year", "1 year"),
    (None, "All time", "All time"),
];

/// The most category names the API takes in one search.
pub const MAX_CATEGORIES: usize = 100;

/// A search for a game's mods.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModQuery {
    /// Words in the mods' names; empty for every mod.
    pub text: String,
    pub sort: ModSort,
    pub descending: bool,
    pub days: Option<u32>,
    pub adult: Adult,
    /// By name; any of them, with the categories under it.
    pub categories: Vec<String>,
    /// What `days` counts back from: when the search was made, so that all
    /// its pages are of the same search.
    pub from: DateTime<Utc>,
}

impl ModQuery {
    pub fn new(sort: ModSort, days: Option<u32>) -> Self {
        Self { text: String::new(), sort, descending: true, days, adult: Adult::Include, categories: Vec::new(), from: Utc::now() }
    }

    /// How many filters narrow the mods.
    pub fn active_filters(&self) -> usize {
        usize::from(self.days.is_some()) + usize::from(self.adult != Adult::Include) + usize::from(!self.categories.is_empty())
    }

    /// The same mods without any filter.
    pub fn without_filters(mut self) -> Self {
        (self.days, self.adult) = (None, Adult::Include);
        self.categories.clear();
        self
    }

    /// `searchFor`: only mods a mod manager can install.
    fn body(&self, domain: &str, cursor: Option<&str>, count: u32) -> Value {
        let mut filters = Map::new();
        filters.insert("games".into(), json!([domain]));
        if let Some(days) = self.days {
            let since = self.from - chrono::Duration::days(i64::from(days));
            let field = if self.sort == ModSort::Updated { "updated_at" } else { "created_at" };
            filters.insert(field.into(), json!({ "gte": since.to_rfc3339_opts(SecondsFormat::Millis, true) }));
        }
        match self.adult {
            Adult::Include => {}
            Adult::Exclude => drop(filters.insert("adult".into(), json!("exclude"))),
            Adult::Only => drop(filters.insert("adult".into(), json!("only"))),
        }
        if !self.categories.is_empty() {
            filters.insert("categories".into(), json!(self.categories.iter().take(MAX_CATEGORIES).collect::<Vec<_>>()));
        }
        filters.insert("supports_mod_managers".into(), json!(true));
        filters.insert("exclude_requirements".into(), json!(["mod", "external"]));
        let mut pagination = json!({ "type": "cursor", "page_size": count });
        if let Some(cursor) = cursor {
            pagination["cursor"] = json!(cursor);
        }
        let mut body = json!({
            "filters": filters,
            "sort": { "field": self.sort.field(), "direction": if self.descending { "desc" } else { "asc" } },
            "pagination": pagination,
        });
        if let Some(text) = search_text(&self.text) {
            body["query"] = json!(text);
        }
        body
    }

    /// The same search on the website (`websiteModSearchUrl`).
    pub fn website(&self, domain: &str) -> String {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        if let Some(text) = search_text(&self.text) {
            query.append_pair("keyword", &text);
        }
        query.append_pair("sort", self.sort.website());
        query.append_pair("sortDirection", if self.descending { "DESC" } else { "ASC" });
        if let Some(days) = self.days {
            query.append_pair("timeRange", &days.to_string());
        }
        match self.adult {
            Adult::Include => {}
            Adult::Exclude => drop(query.append_pair("adultContent", "false")),
            Adult::Only => drop(query.append_pair("showAdultContent", "true")),
        }
        for name in &self.categories {
            query.append_pair("categoryName", name);
        }
        format!("{SITE}/{domain}/mods?{}", query.finish())
    }
}

/// What the API is asked for: trimmed and cut to its limit, or nothing when
/// that is too short for it (`searchQueryFor`).
pub fn search_text(typed: &str) -> Option<String> {
    let text: String = typed.trim().chars().take(MAX_QUERY).collect();
    (text.chars().filter(|c| !c.is_whitespace()).count() >= MIN_QUERY).then_some(text)
}

/// A mod in the search's results.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedMod {
    /// The mod's id across games.
    pub uid: String,
    /// Its id within the game.
    pub mod_id: u64,
    /// The game's Nexus Mods domain.
    pub domain: String,
    pub name: String,
    pub summary: String,
    pub version: String,
    pub author: String,
    pub category: Option<String>,
    /// For an adult mod the blurred one: whether the user wants to see
    /// more is only known on the website (`AdultAwareImage`).
    pub picture: Option<String>,
    pub endorsements: u64,
    pub downloads: u64,
    pub unique_downloads: u64,
    /// Bytes.
    pub size: u64,
    pub created: Option<DateTime<Utc>>,
    pub updated: Option<DateTime<Utc>>,
    pub adult: bool,
}

impl ListedMod {
    pub fn page_url(&self) -> String {
        format!("https://www.nexusmods.com/{}/mods/{}", self.domain, self.mod_id)
    }
}

fn listed_mod(v: &Value) -> Option<ListedMod> {
    let time = |v: &Value| v.as_str().and_then(|t| t.parse::<DateTime<Utc>>().ok());
    let adult = v["adult"].as_bool().unwrap_or(false);
    Some(ListedMod {
        uid: text(&v["id"])?,
        mod_id: Some(number(&v["game_scoped_id"])).filter(|n| *n > 0)?,
        domain: text(&v["game"]["domain_name"])?,
        name: text(&v["name"]).unwrap_or_default(),
        summary: text(&v["summary"]).unwrap_or_default(),
        version: text(&v["version"]).unwrap_or_default(),
        author: text(&v["author"]["name"]).unwrap_or_default(),
        category: text(&v["category"]["name"]),
        picture: text(&v[if adult { "blurred_thumbnail_url" } else { "thumbnail_url" }]),
        endorsements: number(&v["endorsements"]),
        downloads: number(&v["downloads"]),
        unique_downloads: number(&v["unique_downloads"]),
        size: number(&v["file_size_kilobytes"]) * 1024,
        created: time(&v["created_at"]),
        updated: time(&v["updated_at"]),
        adult,
    })
}

/// A page of the search.
#[derive(Debug, Clone, Default)]
pub struct ModsFound {
    pub mods: Vec<ListedMod>,
    /// How many mods the search found in all.
    pub total: u64,
    /// Where the next page starts; `None` on the last one.
    pub next: Option<String>,
}

/// One picture of a mod's gallery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub url: String,
    pub title: String,
}

/// The file a mod downloads by default: the primary one, or else the newest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MainFile {
    pub file_id: u64,
    pub primary: bool,
    /// How many main files the mod has.
    pub count: u64,
}

/// What a mod's page says (`GET /mods/{uid}`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModPage {
    /// BBCode.
    pub description: String,
    pub tags: Vec<String>,
    pub pictures: Vec<Picture>,
    /// `None`: nothing a mod manager can install.
    pub main_file: Option<MainFile>,
}

fn mod_page(v: &Value) -> ModPage {
    let adult = v["adult_content"].as_bool().unwrap_or(false);
    let picture = |p: &Value| {
        let sizes: &[&str] = if adult { &["blurred_large_thumbnail_url"] } else { &["large_thumbnail_url", "url"] };
        let url = sizes.iter().find_map(|k| text(&p[*k]))?;
        Some(Picture { url, title: text(&p["title"]).unwrap_or_default() })
    };
    let gallery = v["gallery_images"].as_array().map(Vec::as_slice).unwrap_or_default();
    let mut pictures: Vec<Picture> = gallery.iter().filter_map(picture).collect();
    // The main one first, with its title if it's in the gallery.
    if let Some(primary) = picture(&v["primary_image"]) {
        let at = pictures.iter().position(|p| p.url == primary.url);
        let primary = at.map_or(primary, |i| pictures.remove(i));
        pictures.insert(0, primary);
    }
    let file = &v["main_file_version"];
    ModPage {
        description: v["description"].as_str().unwrap_or_default().to_string(),
        tags: v["tags"].as_array().map(Vec::as_slice).unwrap_or_default().iter().filter_map(|t| text(&t["name"])).collect(),
        pictures,
        main_file: Some(number(&file["game_scoped_id"])).filter(|id| *id > 0 && file["supports_mod_managers"] != false).map(|file_id| {
            MainFile { file_id, primary: file["is_primary"].as_bool().unwrap_or(false), count: number(&file["count"]) }
        }),
    }
}

/// The names of categories in the order of a tree, each with its depth.
/// `list`: (id, name, parent's id).
pub(crate) fn category_tree(list: &[(String, String, Option<String>)]) -> Vec<(String, usize)> {
    let known: HashSet<&str> = list.iter().map(|(id, _, _)| id.as_str()).collect();
    let mut under: BTreeMap<Option<&str>, Vec<(&str, &str)>> = BTreeMap::new();
    for (id, name, parent) in list {
        let parent = parent.as_deref().filter(|p| known.contains(p) && p != id);
        under.entry(parent).or_default().push((id, name));
    }
    under.values_mut().for_each(|v| v.sort_by_key(|(_, name)| name.to_lowercase()));
    let mut out = Vec::new();
    let mut open: Vec<(&str, &str, usize)> = under.get(&None).into_iter().flatten().rev().map(|(id, name)| (*id, *name, 0)).collect();
    while let Some((id, name, depth)) = open.pop() {
        out.push((name.to_string(), depth));
        open.extend(under.get(&Some(id)).into_iter().flatten().rev().map(|(id, name)| (*id, *name, depth + 1)));
    }
    out
}

impl NexusClient {
    /// A page (from 1) of a game's listed collections, and how many there are.
    pub async fn search_collections(&self, domain: &str, sort: CollectionSort, search: &str, page: u32) -> Result<(Vec<ListedCollection>, u64)> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Found {
            total_count: u64,
            nodes: Option<Vec<Value>>,
        }
        let is = |value: &str, op: &str| json!([{ "value": value, "op": op }]);
        let mut filter = json!({
            "gameDomain": is(domain, "EQUALS"),
            "collectionStatus": is("listed", "EQUALS"),
            "categoryName": is("Wabbajack Mod List", "NOT_EQUALS"),
        });
        if !search.is_empty() {
            filter["generalSearch"] = is(search, "WILDCARD");
        }
        let variables = json!({
            "filter": filter,
            "sort": [{ sort.field(): { "direction": "DESC" } }],
            "offset": page.saturating_sub(1) * PER_PAGE,
            "count": PER_PAGE,
        });
        let found: Found = self.open_graphql(COLLECTIONS, variables, "collectionsV2").await?;
        Ok((found.nodes.unwrap_or_default().iter().filter_map(listed_collection).collect(), found.total_count))
    }

    /// `count` of the mods a search finds, from `cursor` on.
    pub async fn search_mods(&self, domain: &str, query: &ModQuery, cursor: Option<&str>, count: u32) -> Result<ModsFound> {
        let v: Value =
            self.open_v3(Method::POST, "/mods/search", Some(&query.body(domain, cursor, count))).await?.context("an empty answer from Nexus Mods")?;
        let mods = v["data"]["mods"].as_array().context("unexpected response from Nexus Mods")?;
        Ok(ModsFound { mods: mods.iter().filter_map(listed_mod).collect(), total: number(&v["meta"]["total_count"]), next: text(&v["meta"]["next_cursor"]) })
    }

    /// A mod's page, by its id across games.
    pub async fn mod_page(&self, uid: &str) -> Result<ModPage> {
        let v: Value = self.open_v3(Method::GET, &format!("/mods/{uid}"), None).await?.context("an empty answer from Nexus Mods")?;
        Ok(mod_page(&v["data"]))
    }

    /// The game's mod categories as a tree: (name, depth).
    pub async fn mod_categories(&self, domain: &str) -> Result<Vec<(String, usize)>> {
        let v: Value =
            self.open_v3(Method::GET, &format!("/games/{domain}/mod-categories"), None).await?.context("an empty answer from Nexus Mods")?;
        let list = v["data"]["categories"].as_array().context("unexpected response from Nexus Mods")?;
        let list: Vec<_> = list.iter().filter_map(|c| Some((text(&c["id"])?, text(&c["name"])?, text(&c["parent_id"])))).collect();
        Ok(category_tree(&list))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn searches_need_two_letters() {
        for (typed, asked) in [("", None), (" x ", None), ("a b", Some("a b")), ("  night  ", Some("night"))] {
            assert_eq!(search_text(typed).as_deref(), asked, "{typed:?}");
        }
        assert_eq!(search_text(&"é".repeat(150)).unwrap().chars().count(), 100);
    }

    /// Categories under a parent that is missing, itself or in a loop.
    #[test]
    fn a_broken_category_tree() {
        let c = |id: &str, name: &str, parent: Option<&str>| (id.to_string(), name.to_string(), parent.map(String::from));
        let tree = category_tree(&[c("1", "b", None), c("2", "A", Some("9")), c("3", "c", Some("3")), c("4", "loop", Some("5")), c("5", "loop2", Some("4"))]);
        assert_eq!(tree, [("A".to_string(), 0), ("b".to_string(), 0), ("c".to_string(), 0)]);
    }

    #[test]
    fn the_primary_picture_comes_first() {
        let v = json!({
            "primary_image": { "large_thumbnail_url": "b" },
            "gallery_images": [{ "title": "A", "large_thumbnail_url": "a" }, { "title": "B", "large_thumbnail_url": "b" }]
        });
        let titles: Vec<String> = mod_page(&v).pictures.into_iter().map(|p| p.title).collect();
        assert_eq!(titles, ["B", "A"]);
        assert_eq!(mod_page(&v).main_file, None);
    }
}
