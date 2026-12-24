//! The Browse page's data (upstream `browse_nexus`): the active game's
//! collections and mods on Nexus Mods, searched, sorted and a page at a time,
//! what the user already has of them, and adding or installing one through
//! the same code as a link from the website.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use chrono::Utc;

use crate::engine::{Engine, Level, Snapshot};
use crate::nexus::browse::{self, CollectionSort, ListedCollection, ListedMod, ModPage, ModQuery, ModSort, PER_PAGE};
use crate::nexus::updates::{UpdateState, update_state};
use crate::nexus::v3::V3Error;
use crate::question::Question;

pub(crate) mod pictures;

/// The category of a mod's main files.
const MAIN_FILES: u32 = 1;
/// Pages that load by themselves while scrolling, before a button asks (`PAGES_BEFORE_PAUSE`).
pub const PAGES_BEFORE_PAUSE: u32 = 3;

const UNAVAILABLE: &str = "This mod isn't available through Vortex. Download it from Nexus Mods instead.";

/// The page's views of the mods (`ModPreset`), each with a sort and filters
/// of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum ModView {
    #[default]
    Trending,
    Popular,
    New,
}

impl ModView {
    pub const ALL: [Self; 3] = [Self::Trending, Self::Popular, Self::New];

    pub fn label(self) -> &'static str {
        match self {
            Self::Trending => "Trending",
            Self::Popular => "Most popular",
            Self::New => "New releases",
        }
    }

    /// `PRESET_SORTS`, `PRESET_FILTERS`.
    pub fn query(self) -> ModQuery {
        match self {
            Self::Trending => ModQuery::new(ModSort::Endorsements, Some(7)),
            Self::Popular => ModQuery::new(ModSort::Downloads, None),
            Self::New => ModQuery::new(ModSort::Added, None),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct CollectionList {
    /// What is searched for; empty for every collection.
    pub text: String,
    pub sort: CollectionSort,
    /// From 1.
    pub page: u32,
    /// The page's collections; the last one's while the next loads.
    pub items: Vec<ListedCollection>,
    pub total: u64,
    /// How many the game has in all.
    pub all: Option<u64>,
    pub loading: bool,
    pub error: Option<String>,
    /// The search was too short to look for.
    pub too_short: bool,
    /// Counts the searches, so a late answer to an earlier one is dropped.
    asked: u64,
}

impl CollectionList {
    pub fn pages(&self) -> u32 {
        u32::try_from(self.total.div_ceil(u64::from(PER_PAGE))).unwrap_or(u32::MAX).max(1)
    }
}

#[derive(Debug, Clone)]
pub struct ModList {
    pub view: ModView,
    pub query: ModQuery,
    /// The mods loaded so far, each only where it first came.
    pub items: Vec<ListedMod>,
    pub total: u64,
    /// How many of the game's mods a mod manager can install.
    pub all: Option<u64>,
    pub pages: u32,
    /// The first page of a search is on its way.
    pub loading: bool,
    pub loading_more: bool,
    pub error: Option<String>,
    next: Option<String>,
    /// The other views as the user left them.
    kept: BTreeMap<ModView, ModQuery>,
    asked: u64,
}

impl Default for ModList {
    fn default() -> Self {
        let view = ModView::default();
        Self {
            view,
            query: view.query(),
            items: Vec::new(),
            total: 0,
            all: None,
            pages: 0,
            loading: false,
            loading_more: false,
            error: None,
            next: None,
            kept: BTreeMap::new(),
            asked: 0,
        }
    }
}

impl ModList {
    pub fn has_more(&self) -> bool {
        self.next.is_some()
    }

    /// The next page may load without asking.
    pub fn loads_by_itself(&self) -> bool {
        self.has_more() && self.error.is_none() && !self.loading && !self.loading_more && !self.pages.is_multiple_of(PAGES_BEFORE_PAUSE)
    }

    /// The view's sort or filters aren't as it comes.
    pub fn changed(&self) -> bool {
        let (q, comes) = (&self.query, self.view.query());
        (q.sort, q.descending, q.days, q.adult) != (comes.sort, comes.descending, comes.days, comes.adult) || q.categories != comes.categories
    }
}

/// The game's mod categories, for the filter.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Categories {
    #[default]
    NotAsked,
    Loading,
    Failed,
    /// (name, depth), as a tree.
    Loaded(Vec<(String, usize)>),
}

#[derive(Debug, Clone, Default)]
pub struct BrowseView {
    /// The Vortex id of the game these are for.
    pub game: Option<String>,
    pub collections: CollectionList,
    pub mods: ModList,
    pub categories: Categories,
    /// The mod in the details pane, by its `uid`.
    pub open: Option<String>,
    /// Its page couldn't be loaded.
    pub page_error: Option<String>,
    /// The mods the page is installing, by `uid`.
    pub installing: BTreeSet<String>,
    pages: BTreeMap<String, ModPage>,
}

impl BrowseView {
    pub fn page_of(&self, uid: &str) -> Option<&ModPage> {
        self.pages.get(uid)
    }

    /// The mod in the details pane. It stays while the list loads another search.
    pub fn open_mod(&self) -> Option<&ListedMod> {
        self.mods.items.iter().find(|m| Some(&m.uid) == self.open.as_ref())
    }
}

/// What the user has of a mod (`ModInstallState`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Have {
    Nothing,
    Installing,
    /// By the download's id.
    Downloaded(String),
    Installed {
        mod_id: String,
        /// The Mods page offers an update for it.
        update: bool,
    },
}

pub fn have(s: &Snapshot, m: &ListedMod) -> Have {
    if s.browse.installing.contains(&m.uid) {
        return Have::Installing;
    }
    let is = |n: &crate::state::NexusRef| n.mod_id == m.mod_id && n.domain.eq_ignore_ascii_case(&m.domain);
    let mut installed: Option<(String, bool)> = None;
    for e in s.game_state.mods.values().filter(|e| e.nexus.as_ref().is_some_and(is)) {
        let update = update_state(e) != UpdateState::Current;
        if installed.is_none() || update {
            installed = Some((e.id.clone(), update));
        }
        if update {
            break;
        }
    }
    if let Some((mod_id, update)) = installed {
        return Have::Installed { mod_id, update };
    }
    match s.downloads.files.values().find(|d| d.nexus.as_ref().is_some_and(is) && !s.downloads.broken.contains_key(&d.id)) {
        Some(d) => Have::Downloaded(d.id.clone()),
        None => Have::Nothing,
    }
}

/// The collection is installed, or on its way.
pub fn collection_added(s: &Snapshot, slug: &str) -> bool {
    s.game_state.collections.contains_key(slug) || s.installs.iter().any(|i| i.slug == slug && i.stage.is_running())
}

fn explain(e: &anyhow::Error) -> String {
    e.downcast_ref::<V3Error>().map_or_else(|| format!("{e:#}"), |e| e.detail.clone())
}

impl Engine {
    /// The Browse page is on screen: load the active game's lists, once per
    /// game. True when they just started over.
    pub fn open_browse(self: &Arc<Self>) -> bool {
        let game = self.snapshot().game.as_ref().map(|g| g.id.clone());
        if self.snapshot().browse.game == game {
            return false;
        }
        // Another game starts over; its searches don't mix with these.
        let asked = self.mutate(|s| {
            let asked = s.browse.collections.asked.max(s.browse.mods.asked) + 1;
            let installing = std::mem::take(&mut s.browse.installing);
            s.browse = BrowseView { game: game.clone(), installing, ..Default::default() };
            (s.browse.collections.asked, s.browse.mods.asked) = (asked, asked);
            asked
        });
        self.pictures.prune_once(&self.paths.root);
        let Some(domain) = self.browse_domain() else { return true };
        self.load_collections();
        self.load_mods();
        // The tab counts every mod, whatever the view shows.
        let this = self.clone();
        self.spawn(async move {
            let found = this.nexus.search_mods(&domain, &ModView::New.query(), None, 1).await;
            if let Err(e) = &found {
                tracing::info!("counting the mods: {e:#}");
            }
            this.mutate(|s| {
                if s.browse.game == game && s.browse.mods.asked >= asked {
                    s.browse.mods.all = Some(found.map(|f| f.total).unwrap_or_default());
                }
            });
            Ok(())
        });
        true
    }

    fn browse_domain(&self) -> Option<String> {
        self.game().map(|g| g.nexus_domain().to_string()).filter(|d| !d.is_empty())
    }

    // ----- collections -------------------------------------------------------

    /// Search from the first page; an empty text lists them all.
    pub fn search_collections(self: &Arc<Self>, typed: &str) {
        let text = typed.trim();
        let short = !text.is_empty() && browse::search_text(text).is_none();
        self.mutate(|s| s.browse.collections.too_short = short);
        if !short {
            self.change_collections(|l| (l.text, l.page) = (text.to_string(), 1));
        }
    }

    pub fn sort_collections(self: &Arc<Self>, sort: CollectionSort) {
        self.change_collections(|l| (l.sort, l.page) = (sort, 1));
    }

    pub fn show_collections_page(self: &Arc<Self>, page: u32) {
        self.change_collections(|l| l.page = page.clamp(1, l.pages()));
    }

    /// "Refresh", and "Try again".
    pub fn refresh_collections(self: &Arc<Self>) {
        self.load_collections();
    }

    fn change_collections(self: &Arc<Self>, f: impl FnOnce(&mut CollectionList)) {
        let changed = self.mutate(|s| {
            let l = &mut s.browse.collections;
            let before = (l.text.clone(), l.sort, l.page);
            f(l);
            before != (l.text.clone(), l.sort, l.page)
        });
        if changed {
            self.load_collections();
        }
    }

    fn load_collections(self: &Arc<Self>) {
        let Some(domain) = self.browse_domain() else { return };
        let (asked, text, sort, page) = self.mutate(|s| {
            let l = &mut s.browse.collections;
            l.asked += 1;
            l.page = l.page.max(1);
            (l.loading, l.error) = (true, None);
            (l.asked, l.text.clone(), l.sort, l.page)
        });
        let this = self.clone();
        self.spawn(async move {
            let found = this.nexus.search_collections(&domain, sort, &text, page).await;
            let short = found.as_ref().is_err_and(browse::too_short);
            this.mutate(|s| {
                let l = &mut s.browse.collections;
                if l.asked != asked {
                    return;
                }
                l.loading = false;
                match found {
                    Ok((items, total)) => {
                        (l.items, l.total) = (items, total);
                        if text.is_empty() {
                            l.all = Some(total);
                        }
                    }
                    // Turned down as too short: the box says so, over the full list.
                    Err(_) if short => (l.too_short, l.text) = (true, String::new()),
                    Err(e) => {
                        tracing::info!("collections: {e:#}");
                        l.error = Some(explain(&e));
                    }
                }
            });
            if short && !text.is_empty() {
                this.load_collections();
            }
            Ok(())
        });
    }

    /// "Add collection": as the website's "Add to Vortex" button.
    pub fn add_browsed_collection(self: &Arc<Self>, slug: &str) {
        let link = {
            let s = self.snapshot();
            s.browse.collections.items.iter().find(|c| c.slug == slug).filter(|_| !collection_added(&s, slug)).map(ListedCollection::nxm)
        };
        if let Some(link) = link {
            self.add_collection(link);
        }
    }

    // ----- mods --------------------------------------------------------------

    /// Search the mods' names, in every view; empty for every mod. False
    /// when the text is too short to look for.
    pub fn search_mods(self: &Arc<Self>, typed: &str) -> bool {
        let text = browse::search_text(typed);
        if text.is_none() && !typed.trim().is_empty() {
            return false;
        }
        self.change_mods(|q| q.text = text.unwrap_or_default());
        true
    }

    /// Change the open view's sort or filters.
    pub fn change_mods(self: &Arc<Self>, f: impl FnOnce(&mut ModQuery)) {
        let changed = self.mutate(|s| {
            let before = s.browse.mods.query.clone();
            f(&mut s.browse.mods.query);
            before != s.browse.mods.query
        });
        if changed {
            self.load_mods();
        }
    }

    pub fn pick_mod_view(self: &Arc<Self>, view: ModView) {
        let changed = self.mutate(|s| {
            let l = &mut s.browse.mods;
            if l.view == view {
                return false;
            }
            let text = l.query.text.clone();
            let next = l.kept.remove(&view).unwrap_or_else(|| view.query());
            let left = std::mem::replace(&mut l.query, ModQuery { text, ..next });
            l.kept.insert(std::mem::replace(&mut l.view, view), left);
            true
        });
        if changed {
            self.load_mods();
        }
    }

    /// The open view's sort and filters as it comes.
    pub fn reset_mod_view(self: &Arc<Self>) {
        let query = self.snapshot().browse.mods.view.query();
        self.change_mods(|q| *q = ModQuery { text: std::mem::take(&mut q.text), ..query });
    }

    /// "Retry": the page that failed.
    pub fn retry_mods(self: &Arc<Self>) {
        let more = self.mutate(|s| {
            let l = &mut s.browse.mods;
            l.error = None;
            l.pages > 0
        });
        if more { self.more_mods() } else { self.load_mods() }
    }

    /// The first page of the search as it is now.
    fn load_mods(self: &Arc<Self>) {
        let Some(domain) = self.browse_domain() else { return };
        let (asked, query) = self.mutate(|s| {
            let l = &mut s.browse.mods;
            l.asked += 1;
            l.query.from = Utc::now();
            (l.loading, l.loading_more, l.error, l.pages, l.next) = (true, false, None, 0, None);
            (l.asked, l.query.clone())
        });
        let this = self.clone();
        self.spawn(async move {
            let found = this.nexus.search_mods(&domain, &query, None, PER_PAGE).await;
            let first = this.mutate(|s| {
                let l = &mut s.browse.mods;
                if l.asked != asked {
                    return None;
                }
                l.loading = false;
                match found {
                    Ok(found) => {
                        (l.items, l.total, l.next, l.pages) = (found.mods, found.total, found.next, 1);
                        // Something is always open while there is something.
                        let open = s.browse.open.as_ref();
                        let gone = !s.browse.mods.items.iter().any(|m| Some(&m.uid) == open);
                        s.browse.mods.items.first().filter(|_| gone).map(|m| m.uid.clone())
                    }
                    Err(e) => {
                        tracing::info!("mods: {e:#}");
                        l.items.clear();
                        l.error = Some(explain(&e));
                        None
                    }
                }
            });
            if let Some(first) = first {
                this.open_browsed_mod(&first);
            }
            Ok(())
        });
    }

    /// The next page of the mods.
    pub fn more_mods(self: &Arc<Self>) {
        let Some(domain) = self.browse_domain() else { return };
        let Some((asked, query, cursor)) = self.mutate(|s| {
            let l = &mut s.browse.mods;
            if l.loading || l.loading_more {
                return None;
            }
            let cursor = l.next.clone()?;
            (l.loading_more, l.error) = (true, None);
            Some((l.asked, l.query.clone(), cursor))
        }) else {
            return;
        };
        let this = self.clone();
        self.spawn(async move {
            let found = this.nexus.search_mods(&domain, &query, Some(&cursor), PER_PAGE).await;
            // Only the cursor can be wrong: the first page was accepted with the
            // same search (`isRefusedCursor`).
            let refused = found.as_ref().is_err_and(|e| e.downcast_ref::<V3Error>().is_some_and(|e| e.status == 422));
            let restart = this.mutate(|s| {
                let l = &mut s.browse.mods;
                if l.asked != asked {
                    return false;
                }
                l.loading_more = false;
                match found {
                    Ok(found) => {
                        let have: BTreeSet<String> = l.items.iter().map(|m| m.uid.clone()).collect();
                        l.items.extend(found.mods.into_iter().filter(|m| !have.contains(&m.uid)));
                        (l.total, l.next) = (found.total, found.next);
                        l.pages += 1;
                    }
                    Err(_) if refused => return true,
                    Err(e) => l.error = Some(explain(&e)),
                }
                false
            });
            if restart {
                this.load_mods();
            }
            Ok(())
        });
    }

    /// The categories for the filter: from the v3 API, else (the user is
    /// logged in) as the Categories dialog gets them.
    pub fn load_browse_categories(self: &Arc<Self>) {
        let Some(domain) = self.browse_domain() else { return };
        let ask = self.mutate(|s| {
            let ask = matches!(s.browse.categories, Categories::NotAsked | Categories::Failed);
            if ask {
                s.browse.categories = Categories::Loading;
            }
            ask
        });
        if !ask {
            return;
        }
        let (this, game) = (self.clone(), self.snapshot().browse.game.clone());
        self.spawn(async move {
            let found = match this.nexus.mod_categories(&domain).await {
                Ok(list) => Some(list),
                Err(e) => {
                    tracing::info!("mod categories: {e:#}");
                    let list = this.nexus.game_info(&domain).await.ok().map(|g| g.categories);
                    list.map(|l| browse::category_tree(&l.iter().map(|c| (c.category_id.to_string(), c.name.clone(), c.parent())).collect::<Vec<_>>()))
                }
            };
            this.mutate(|s| {
                if s.browse.game == game {
                    s.browse.categories = found.map_or(Categories::Failed, Categories::Loaded);
                }
            });
            Ok(())
        });
    }

    /// Show a mod in the details pane.
    pub fn open_browsed_mod(self: &Arc<Self>, uid: &str) {
        let known = self.mutate(|s| {
            s.browse.open = Some(uid.to_string());
            s.browse.page_error = None;
            s.browse.pages.contains_key(uid)
        });
        if known {
            return;
        }
        let (this, uid) = (self.clone(), uid.to_string());
        self.spawn(async move {
            if let Err(e) = this.page_of(&uid).await {
                this.mutate(|s| {
                    if s.browse.open.as_ref() == Some(&uid) {
                        s.browse.page_error = Some(explain(&e));
                    }
                });
            }
            Ok(())
        });
    }

    async fn page_of(&self, uid: &str) -> Result<ModPage> {
        let known = self.snapshot().browse.pages.get(uid).cloned();
        if let Some(page) = known {
            return Ok(page);
        }
        let page = self.nexus.mod_page(uid).await?;
        self.mutate(|s| s.browse.pages.insert(uid.to_string(), page.clone()));
        Ok(page)
    }

    /// The button of a listed mod: install what is downloaded, else download
    /// the main file and install it, both as for a link from the website. (A
    /// free account gets the file's page, and its "Slow download" goes on here.)
    pub fn install_browsed_mod(self: &Arc<Self>, uid: &str) {
        let Some(m) = self.snapshot().browse.mods.items.iter().find(|m| m.uid == uid).cloned() else { return };
        let have = have(&self.snapshot(), &m);
        if have == Have::Installing || !self.mutate(|s| s.browse.installing.insert(m.uid.clone())) {
            return;
        }
        let this = self.clone();
        self.spawn(async move {
            let result = match have {
                Have::Downloaded(id) => this.install_download(&id).await.map(|_| ()),
                _ => this.install_main_file(&m).await,
            };
            this.mutate(|s| s.browse.installing.remove(&m.uid));
            if let Err(e) = result
                && !crate::install::Cancelled::caused(&e)
            {
                this.notify(Level::Error, format!("Failed to install {}: {}", m.name, explain(&e)));
            }
            Ok(())
        });
    }

    async fn install_main_file(self: &Arc<Self>, m: &ListedMod) -> Result<()> {
        if !self.nexus.has_api_key() {
            bail!("You are not logged in to Nexus Mods!");
        }
        let Some(main) = self.page_of(&m.uid).await?.main_file else { bail!(UNAVAILABLE) };
        let file = if !main.primary && main.count > 1 { self.choose_main_file(m).await? } else { Some(main.file_id) };
        match file {
            Some(file) => self.download_and_install_mod(&m.domain, m.mod_id, file, None).await,
            None => Ok(()),
        }
    }

    /// The mod has several main files, none of them the primary one: ask
    /// which (`MainFilePicker`). `None`: cancelled.
    async fn choose_main_file(self: &Arc<Self>, m: &ListedMod) -> Result<Option<u64>> {
        let mut files = self.nexus.mod_files(&m.domain, m.mod_id).await?.files;
        files.retain(|f| f.category_id == Some(MAIN_FILES));
        files.sort_by_key(|f| (!f.is_primary.unwrap_or(false), std::cmp::Reverse(f.uploaded_timestamp)));
        match files.as_slice() {
            [] => return Err(anyhow!(UNAVAILABLE)),
            [only] => return Ok(Some(only.file_id)),
            _ => {}
        }
        let mut q = Question::new(
            "Choose a file to install",
            format!("{} has {} main files. Choose which you'd like to install.", m.name, files.len()),
            &["Cancel", "Install"],
        );
        for f in &files {
            let size = f.size_in_bytes.or(f.size_kb.map(|k| k * 1024)).map(|b| format!("{:.1} MB", b as f64 / 1e6));
            let date = f.uploaded_timestamp.and_then(|t| chrono::DateTime::from_timestamp(t, 0)).map(|t| t.format("%Y-%m-%d").to_string());
            let about: Vec<String> = [f.version.clone(), size, date].into_iter().flatten().filter(|t| !t.is_empty()).collect();
            q = q.choice(&f.file_id.to_string(), &f.name, Some(&about.join(" · ")));
        }
        let answer = self.ask(q).await;
        Ok(answer.choice.filter(|_| answer.button == "Install").and_then(|id| id.parse().ok()))
    }
}

#[cfg(test)]
mod tests;
