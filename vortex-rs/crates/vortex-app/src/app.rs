//! The main window: Vortex's modern shell (rail, header, menu, content pane).
//!
//! Rendering never waits on work. The engine runs on its own threads and
//! bumps a revision counter whenever state changes; a 100 ms ticker here
//! compares it and redraws only when something changed (or progress moved).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{Sizable as _, TitleBar};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::engine::{Engine, Level, NoteCommand};

use crate::gamepad::{Button as PadButton, Command};
use crate::i18n::{t, tr};
use crate::nav::{self, Ask, Dir, Nav as _};
use crate::theme::palette;
use crate::widgets::{icon, icon_button};

/// The width of the rail with the games, and of the menu next to it.
pub const SPINE_WIDTH: f32 = 72.;
pub const MENU_WIDTH: f32 = 222.;
pub const MENU_WIDTH_COLLAPSED: f32 = 64.;

gpui_kit::actions!(
    vortex,
    [
        ShowDashboard,
        ShowGames,
        ShowMods,
        ShowCollections,
        ShowDownloads,
        ShowSettings,
        NextPage,
        PrevPage,
        ApplyChanges,
        FocusSearch,
        SelectNext,
        SelectPrev,
        ToggleSelected,
        OpenSelected,
        CloseOverlay,
        ToggleMenu,
        SelectAll,
        RemoveSelected,
    ]
);

/// A key with Ctrl, on the Mac with ⌘.
macro_rules! ctrl {
    ($key:literal) => {
        if cfg!(target_os = "macos") { concat!("cmd-", $key) } else { concat!("ctrl-", $key) }
    };
}

pub fn key_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new(ctrl!("1"), ShowDashboard, None),
        KeyBinding::new(ctrl!("2"), ShowMods, None),
        KeyBinding::new(ctrl!("3"), ShowCollections, None),
        KeyBinding::new(ctrl!("4"), ShowDownloads, None),
        KeyBinding::new(ctrl!("5"), ShowGames, None),
        KeyBinding::new(ctrl!(","), ShowSettings, None),
        KeyBinding::new("ctrl-tab", NextPage, None),
        KeyBinding::new("ctrl-shift-tab", PrevPage, None),
        KeyBinding::new(ctrl!("d"), ApplyChanges, None),
        KeyBinding::new(ctrl!("f"), FocusSearch, None),
        KeyBinding::new(ctrl!("b"), ToggleMenu, None),
        // Not everywhere: an open menu or list closes first, with its own Escape.
        KeyBinding::new("escape", CloseOverlay, Some("VortexMain")),
        KeyBinding::new("down", SelectNext, Some("VortexList")),
        KeyBinding::new("up", SelectPrev, Some("VortexList")),
        KeyBinding::new("space", ToggleSelected, Some("VortexList")),
        KeyBinding::new("enter", OpenSelected, Some("VortexList")),
        KeyBinding::new(ctrl!("a"), SelectAll, Some("VortexList")),
        KeyBinding::new("delete", RemoveSelected, Some("VortexList")),
    ]
}

/// A shortcut as the system's own apps write it: `Ctrl+D`, on the Mac `⌘D`.
pub fn shortcut(keys: &str) -> String {
    if !cfg!(target_os = "macos") {
        return keys.to_string();
    }
    keys.replace("Ctrl+Shift+Tab", "⌃⇧Tab").replace("Ctrl+Tab", "⌃Tab").replace("Ctrl+", "⌘").replace("Shift+", "⇧")
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Dashboard,
    Games,
    Settings,
    Browse,
    Mods,
    Plugins,
    Saves,
    LoadOrder,
    Collections,
    Profiles,
    Tools,
    Downloads,
    HealthCheck,
}

impl Page {
    /// As the rail and its menus list them: L1 and R1 go round in this order.
    pub const ORDER: [Page; 13] = [
        Page::Dashboard,
        Page::Games,
        Page::Settings,
        Page::Browse,
        Page::Mods,
        Page::Plugins,
        Page::Saves,
        Page::LoadOrder,
        Page::Collections,
        Page::Profiles,
        Page::Tools,
        Page::HealthCheck,
        Page::Downloads,
    ];

    /// For `--page <name>` on the command line.
    pub fn from_name(name: &str) -> Option<Page> {
        Page::ORDER.into_iter().find(|p| format!("{p:?}").eq_ignore_ascii_case(name))
    }

    /// Which rail button owns this page.
    pub fn spine(self) -> Spine {
        match self {
            Page::Dashboard | Page::Games | Page::Settings => Spine::Home,
            Page::Browse
            | Page::Mods
            | Page::Plugins
            | Page::Saves
            | Page::LoadOrder
            | Page::Collections
            | Page::Profiles
            | Page::Tools
            | Page::HealthCheck => Spine::Game,
            Page::Downloads => Spine::Downloads,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Spine {
    Home,
    Game,
    Downloads,
}

/// Redraws continue this long after a notification (its pop-up timing is
/// `vortex_core::notifications::popup_time`).
pub(crate) const TOAST_TIME_ERROR: Duration = Duration::from_secs(12);

/// The button hints of a controller.
const HINTS_HEIGHT: f32 = 28.;

pub struct MainView {
    pub engine: Arc<Engine>,
    pub page: Page,
    pub focus: FocusHandle,
    pub list_focus: FocusHandle,
    activate: Arc<AtomicBool>,
    seen_revision: u64,
    last_busy_draw: Instant,
    full_speed: crate::full_speed::FullSpeed,
    _ticker: Task<()>,
    _subs: Vec<Subscription>,

    pub menu_collapsed: bool,
    pub tray_open: bool,
    pub login_open: bool,
    pub account_menu_open: bool,

    // Inputs
    pub collection_url: Entity<InputState>,
    pub api_key: Entity<InputState>,
    pub mod_search: Entity<InputState>,

    // Collection install dialogs
    pub collection_query: Option<crate::pages::collection_dialogs::CollectionQuery>,
    /// Added collections whose start dialog was shown, by `(slug, started)`.
    pub queried: HashSet<(String, Instant)>,
    /// The collection whose "installation complete" dialog is open.
    pub finished_dialog: Option<String>,
    /// Installs whose finished dialog was shown, by `(slug, started)`.
    pub finished_seen: HashSet<(String, Instant)>,
    /// The FOMOD dialog's option under the pointer.
    pub fomod_hovered: Option<crate::pages::fomod_dialog::Hovered>,
    /// The FOMOD dialog image shown enlarged (upstream `ZoomableImage`).
    pub fomod_zoomed: Option<std::path::PathBuf>,

    // Tools
    pub tool_editor: Option<crate::pages::tools::ToolEditor>,
    /// A built-in tool waiting for the "Remove {name}?" answer: (id, name).
    pub removing_tool: Option<(String, String)>,
    /// A launch waiting for the "Pending deployment" answer.
    pub pending_launch: Option<crate::pages::tools::LaunchTarget>,
    /// The engine's last start that was acted on ("On Start").
    pub started_seen: u64,
    /// The tool whose end brings the window back.
    pub recover_after: Option<String>,

    // Profiles page
    pub profile_name: Entity<InputState>,
    pub profile_dialog: Option<crate::pages::profiles::ProfileDialog>,
    pub profile_copy_active: bool,
    pub confirm_delete_profile: Option<String>,
    /// A deleted profile's own save games: asks whether to remove them.
    pub deleted_profile_saves: Option<std::path::PathBuf>,

    // Updates and support (`pages/updates.rs`, `pages/support.rs`)
    /// What's New for this update is open.
    pub whats_new: Option<Arc<vortex_core::updater::Offer>>,
    /// Our own file dialog, where the system has none (`pages/file_picker.rs`).
    pub file_picker: Option<crate::pages::file_picker::FilePicker>,
    /// The folder chosen in it last.
    pub file_picker_dir: Option<std::path::PathBuf>,
    /// Beta or "No automatic updates" waiting for its confirmation.
    pub confirm_channel: Option<vortex_core::updater::UpdateChannel>,
    /// Crash reports the last run left, shown once.
    pub crash_reports: Vec<vortex_core::crash::CrashReport>,
    pub support_bundle: crate::pages::support::SupportBundle,

    // Mods page
    pub mod_filter: crate::pages::mods::ModFilter,
    pub mod_rows: Vec<String>,
    /// The Mods page's selection, table, details editors and dialogs.
    pub mods_ui: crate::pages::mods::ModsUi,
    pub selected_mod: Option<String>,
    pub confirm_remove: Option<String>,
    pub mods_scroll: UniformListScrollHandle,
    pub plugins_scroll: UniformListScrollHandle,
    pub plugin_rows: Vec<vortex_core::games::gamebryo::plugins::PluginRow>,
    pub plugins_ui: crate::pages::plugins::PluginsUi,
    /// The Saves page (`pages/saves.rs`).
    pub saves_ui: crate::pages::saves::SavesUi,

    // Load order page
    pub load_order_tab: Option<String>,
    pub load_order_filter: Entity<InputState>,
    /// The index box being edited: `(order, entry index)`.
    pub load_order_index: Entity<InputState>,
    pub load_order_editing: Option<(String, usize)>,
    pub load_order_confirm: Option<crate::pages::load_order::ConfirmAction>,
    /// The `(game, profile)` the page last read the orders for.
    pub load_order_seen: Option<(String, String)>,

    // Collections page
    pub selected_collection: Option<String>,
    pub collection_tab: crate::pages::collections::Tab,
    pub members_scroll: UniformListScrollHandle,
    pub detail_members: Vec<vortex_core::engine::MemberView>,
    pub member_filter: crate::pages::collection_dialogs::MemberFilter,
    /// Removing and updating collections, instructions overlays.
    pub collection_ui: crate::pages::collection_manage::CollectionUi,
    /// Making collections (`pages/workshop.rs`).
    pub workshop: crate::pages::workshop::WorkshopUi,
    /// Searching Nexus Mods (`pages/browse.rs`).
    pub browse: crate::pages::browse::BrowseUi,

    // Conflicts, rules, external changes
    pub conflicts_ui: crate::pages::conflicts::ConflictsUi,

    // Downloads page
    pub downloads_scroll: UniformListScrollHandle,
    pub download_rows: Vec<String>,
    download_rows_key: (u64, bool),
    /// Finished downloads that are installed are listed too.
    pub downloads_show_all: bool,
    /// The "Enter download URL" field is open.
    pub download_url_open: bool,
    pub download_url: Entity<InputState>,

    // The engine's question dialog: its text field, and the question it holds.
    pub question_input: Entity<InputState>,
    pub question_input_for: Option<u64>,
    // The install question's password field (`pages/install_question.rs`),
    // and whether it has had the focus since its question showed.
    pub install_question_input: Entity<InputState>,
    pub install_question_focused: bool,

    // Settings page: tabs, folder inputs and its dialogs.
    pub settings_ui: crate::pages::settings::SettingsUi,

    // Speed graph: bytes/s samples, one per second.
    pub speed_samples: VecDeque<f64>,
    pub speed_now: f64,
    speed_last: HashMap<String, u64>,
    speed_at: Instant,

    // The shell: notification center, dashboard, scan dialog, theme editor (`pages/shell.rs`).
    pub shell: crate::pages::shell::ShellUi,
    // Help menu, event history, logs, About, report upload (`pages/extras.rs`).
    pub extras: crate::pages::extras::ExtrasUi,
}

impl MainView {
    pub fn new(
        engine: Arc<Engine>,
        activate: Arc<AtomicBool>,
        start_page: Option<Page>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        let list_focus = cx.focus_handle();
        window.focus(&focus, cx);

        let collection_url = cx.new(|cx| {
            InputState::new(window, cx).placeholder("https://www.nexusmods.com/games/…/collections/…  or  nxm://…")
        });
        let api_key = cx.new(|cx| InputState::new(window, cx).placeholder(t("Paste your personal API key")).masked(true));
        let mod_search = cx.new(|cx| InputState::new(window, cx).placeholder(t("Search mods")));
        let profile_name = cx.new(|cx| InputState::new(window, cx).placeholder(t("Profile name")));
        let download_url = cx.new(|cx| InputState::new(window, cx).placeholder("https://…  or  nxm://…"));
        let question_input = cx.new(|cx| InputState::new(window, cx));
        let install_question_input = cx.new(|cx| InputState::new(window, cx).masked(true));
        let load_order_filter = cx.new(|cx| InputState::new(window, cx).placeholder(t("Filter")));
        let load_order_index = cx.new(|cx| InputState::new(window, cx));

        let mut subs = Vec::new();
        subs.push(cx.subscribe_in(&collection_url, window, |this, _, ev: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                this.add_collection_from_input(window, cx);
            }
        }));
        subs.push(cx.subscribe_in(&api_key, window, |this, _, ev: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                this.submit_api_key(window, cx);
            }
        }));
        subs.push(cx.subscribe_in(&profile_name, window, |this, _, ev: &InputEvent, _, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                this.submit_profile_dialog(cx);
            }
        }));
        subs.push(cx.subscribe_in(&download_url, window, |this, _, ev: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                this.add_download_url(window, cx);
            }
        }));
        subs.push(cx.subscribe_in(&question_input, window, |this, input, ev: &InputEvent, _, cx| {
            if let (InputEvent::Change, Some(id)) = (ev, this.question_input_for) {
                let value = input.read(cx).value().to_string();
                this.engine.question_input(id, &value);
            }
        }));
        subs.push(cx.subscribe_in(&install_question_input, window, |this, _, ev: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                this.submit_install_question(window, cx);
            }
        }));
        subs.push(cx.subscribe_in(&mod_search, window, |_, _, ev: &InputEvent, _, cx| {
            if let InputEvent::Change = ev {
                cx.notify();
            }
        }));
        subs.push(cx.subscribe_in(&load_order_filter, window, |_, _, ev: &InputEvent, _, cx| {
            if let InputEvent::Change = ev {
                cx.notify();
            }
        }));
        subs.push(cx.subscribe_in(&load_order_index, window, |this, _, ev: &InputEvent, _, cx| match ev {
            InputEvent::PressEnter { .. } => this.apply_load_order_index(cx),
            InputEvent::Blur => {
                this.load_order_editing = None;
                cx.notify();
            }
            _ => {}
        }));
        // What had the focus is gone (another page, a closed dialog): without
        // this no shortcut and no menu item would reach the handlers below.
        subs.push(cx.on_focus_lost(window, |this, window, cx| window.focus(&this.focus, cx)));
        // Upstream reads the saves again whenever the window gets focus.
        subs.push(cx.observe_window_activation(window, |this, window, _| {
            if window.is_window_active() && this.page == Page::Saves && !this.saves_ui.transfer {
                this.engine.refresh_saves();
            }
        }));

        crate::gamepad::start(window, cx);
        let ticker = cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(100)).await;
                if this.update_in(cx, |view, window, cx| view.tick(window, cx)).is_err() {
                    break;
                }
            }
        });

        let menu_collapsed = engine.snapshot().settings.sidebar_collapsed;
        let has_game = engine.snapshot().game.as_ref().is_some_and(|g| g.dir.is_some());
        let page = start_page.unwrap_or(if has_game { Page::Mods } else { Page::Dashboard });
        if page == Page::Mods {
            window.focus(&list_focus, cx);
        }
        let engine_started = engine.snapshot().started.as_ref().map_or(0, |s| s.seq);
        let crash_reports = vortex_core::crash::take_pending(&engine.paths.log_dir());
        let settings_ui = crate::pages::settings::SettingsUi::new(window, cx);
        let mods_ui = crate::pages::mods::ModsUi::new(window, cx);
        let workshop = crate::pages::workshop::WorkshopUi::new(window, cx);
        let browse = crate::pages::browse::BrowseUi::new(window, cx);
        Self {
            engine,
            page,
            focus,
            list_focus,
            activate,
            seen_revision: 0,
            last_busy_draw: Instant::now(),
            full_speed: Default::default(),
            _ticker: ticker,
            _subs: subs,
            menu_collapsed,
            tray_open: false,
            login_open: false,
            account_menu_open: false,
            collection_url,
            api_key,
            mod_search,
            collection_query: None,
            queried: HashSet::new(),
            finished_dialog: None,
            finished_seen: HashSet::new(),
            fomod_hovered: None,
            fomod_zoomed: None,
            tool_editor: None,
            removing_tool: None,
            pending_launch: None,
            started_seen: engine_started,
            recover_after: None,
            profile_name,
            profile_dialog: None,
            profile_copy_active: false,
            confirm_delete_profile: None,
            deleted_profile_saves: None,
            whats_new: None,
            file_picker: None,
            file_picker_dir: None,
            confirm_channel: None,
            crash_reports,
            support_bundle: Default::default(),
            mod_filter: Default::default(),
            mod_rows: Vec::new(),
            mods_ui,
            selected_mod: None,
            confirm_remove: None,
            mods_scroll: UniformListScrollHandle::new(),
            plugins_scroll: UniformListScrollHandle::new(),
            plugin_rows: Vec::new(),
            load_order_tab: None,
            load_order_filter,
            load_order_index,
            load_order_editing: None,
            load_order_confirm: None,
            load_order_seen: None,
            plugins_ui: Default::default(),
            saves_ui: Default::default(),
            selected_collection: None,
            collection_tab: Default::default(),
            members_scroll: UniformListScrollHandle::new(),
            detail_members: Vec::new(),
            member_filter: Default::default(),
            collection_ui: Default::default(),
            workshop,
            browse,
            conflicts_ui: Default::default(),
            downloads_scroll: UniformListScrollHandle::new(),
            download_rows: Vec::new(),
            download_rows_key: (u64::MAX, false),
            downloads_show_all: true,
            download_url_open: false,
            download_url,
            question_input,
            question_input_for: None,
            install_question_input,
            install_question_focused: false,
            settings_ui,
            speed_samples: VecDeque::with_capacity(32),
            speed_now: 0.0,
            speed_last: HashMap::new(),
            speed_at: Instant::now(),
            shell: Default::default(),
            extras: Default::default(),
        }
    }

    /// Called every 100 ms on the UI thread. Cheap: atomics plus one read lock.
    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.activate.swap(false, Ordering::AcqRel) {
            crate::tray::restore(window);
        }
        self.shell_tick(window);
        self.sample_speed();
        self.sync_collection_ui();
        // Mods page: notes saved after a pause; the health check after changes.
        self.flush_mod_notes(false);
        self.save_workshop_fields(false, cx);
        self.engine.health_check_on_change();
        let rev = self.engine.revision();
        let busy = {
            let s = self.engine.snapshot();
            let working = s.working();
            self.full_speed.set(working);
            working
                || s.installs.iter().any(|i| i.stage.is_running())
                || s.notifications.iter().any(|n| n.at.elapsed() < TOAST_TIME_ERROR)
                || s.notifications.iter().any(|n| n.extra.updated.is_some_and(|u| u.elapsed() < TOAST_TIME_ERROR))
                || s.feeds.values().any(|f| f.loading)
        };
        if rev != self.seen_revision {
            self.seen_revision = rev;
            self.check_collection_dialogs(window, cx);
            self.show_new_workshop_collection(window, cx);
            self.engine.check_conflicts();
            self.sync_external_changes();
            cx.notify();
        } else if busy && self.last_busy_draw.elapsed() >= Duration::from_millis(250) {
            // Progress lives in atomics (no revision bump): redraw at 4 Hz.
            self.last_busy_draw = Instant::now();
            cx.notify();
        }
    }

    fn sample_speed(&mut self) {
        let dt = self.speed_at.elapsed();
        if dt < Duration::from_secs(1) {
            return;
        }
        self.speed_at = Instant::now();
        let mut delta = 0u64;
        let mut next = HashMap::new();
        {
            let s = self.engine.snapshot();
            for d in &s.active_downloads {
                let now = d.progress.received.load(Ordering::Relaxed);
                let before = self.speed_last.get(&d.id).copied().unwrap_or(now);
                delta += now.saturating_sub(before);
                next.insert(d.id.clone(), now);
            }
        }
        self.speed_last = next;
        self.speed_now = delta as f64 / dt.as_secs_f64();
        if self.speed_samples.len() >= 30 {
            self.speed_samples.pop_front();
        }
        self.speed_samples.push_back(self.speed_now);
    }

    pub fn go(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if page != self.page {
            nav::restart();
        }
        self.page = page;
        self.tray_open = false;
        self.account_menu_open = false;
        self.confirm_delete_profile = None;
        if page == Page::Mods {
            window.focus(&self.list_focus, cx);
        }
        if page == Page::LoadOrder {
            // Upstream reads the orders from the game whenever the page opens.
            self.load_order_editing = None;
            self.engine.refresh_load_orders();
        }
        if page == Page::Saves {
            // The saves are read again whenever the page opens.
            self.saves_ui.reopen();
        }
        cx.notify();
    }

    /// Add the pasted collection. Once it is downloaded, the "collection
    /// added" dialog asks which profile to install it into.
    pub fn add_collection_from_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let url = self.collection_url.read(cx).value().trim().to_string();
        if url.is_empty() {
            return;
        }
        if !self.engine.nexus.has_api_key() {
            self.login_open = true;
            cx.notify();
            return;
        }
        match vortex_core::nexus::nxm::parse_collection_reference(&url) {
            Ok((_, slug, _)) => {
                self.engine.add_collection(url);
                self.collection_url.update(cx, |s, cx| s.set_value("", window, cx));
                self.show_collection(slug, Default::default(), window, cx);
            }
            Err(e) => self.engine.notify(Level::Error, format!("{e:#}")),
        }
        cx.notify();
    }

    pub fn submit_api_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let key = self.api_key.read(cx).value().trim().to_string();
        if key.is_empty() {
            return;
        }
        self.engine.login(key);
        self.api_key.update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();
    }

    pub fn open_path(&self, path: &std::path::Path, cx: &mut Context<Self>) {
        let _ = std::fs::create_dir_all(path);
        cx.open_with_system(path);
    }

    /// "Download" in the "Enter download URL" field (upstream's URL drop
    /// zone hint): a link to download, or an nxm link.
    pub fn add_download_url(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let url = self.download_url.read(cx).value().trim().to_string();
        if url.is_empty() {
            return;
        }
        self.engine.add_url(&url);
        self.download_url.update(cx, |s, cx| s.set_value("", window, cx));
        self.download_url_open = false;
        cx.notify();
    }

    /// A notification button that opens a page or a dialog; false for the
    /// engine's.
    pub(crate) fn run_app_note_command(&mut self, command: &NoteCommand, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match command {
            NoteCommand::ShowPlugins(mod_name) => self.show_plugins_of(mod_name.clone(), window, cx),
            NoteCommand::ShowCycle => self.open_cycle_dialog(),
            NoteCommand::ShowSaves => self.show_unreadable_saves(window, cx),
            _ => return self.run_extras_note_command(command, cx),
        }
        true
    }

    pub fn refresh_download_rows(&mut self) {
        let key = (self.engine.revision(), self.downloads_show_all);
        if key == self.download_rows_key {
            return;
        }
        let s = self.engine.snapshot();
        let show_all = self.downloads_show_all;
        let mut rows: Vec<(&String, chrono::DateTime<chrono::Utc>)> = s
            .downloads
            .files
            .iter()
            .filter(|(_, d)| d.name.as_deref().is_none_or(|n| !n.starts_with("collection:")))
            .filter(|(_, d)| show_all || !s.game_state.mods.values().any(|m| d.installed_as(m)))
            .map(|(id, d)| (id, d.finished_at))
            .collect();
        rows.sort_by(|a, b| b.1.cmp(&a.1));
        self.download_rows = rows.into_iter().map(|(id, _)| id.clone()).collect();
        drop(s);
        self.download_rows_key = key;
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.page != Page::Mods || self.mod_rows.is_empty() {
            return;
        }
        let current = self.selected_mod.as_ref().and_then(|id| self.mod_rows.iter().position(|r| r == id));
        let next = match current {
            Some(i) => (i as isize + delta).clamp(0, self.mod_rows.len() as isize - 1) as usize,
            None => 0,
        };
        let id = self.mod_rows[next].clone();
        let line = self.mods_ui.rows.line_of(&id).unwrap_or(next);
        self.select_single_mod(id);
        self.mods_scroll.scroll_to_item(line, ScrollStrategy::Center);
        cx.notify();
    }

    // ----- shell ---------------------------------------------------------------

    fn render_spine(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        let spine = self.page.spine();
        // Upstream lists the managed games that are installed; the active one
        // always shows, so it can be reached when its folder is missing.
        let (active_game, games) = {
            let s = self.engine.snapshot();
            let active = s.game.as_ref().map(|g| g.id.clone()).unwrap_or_default();
            let games: Vec<(String, String)> =
                s.managed_games.iter().filter(|g| g.dir.is_some() || g.id == active).map(|g| (g.id.clone(), g.name.clone())).collect();
            (active, games)
        };
        // The bell's count badge, coloured by the worst level (`pages/shell.rs`).
        let bell_badge = self.render_bell_badge();
        let downloading = !self.engine.snapshot().active_downloads.is_empty();
        let speed_mb = self.speed_now / 1_000_000.0;

        let spine_button = |id: &'static str, icon_name: &'static str, active: bool, round: bool| {
            div()
                .id(id)
                .size(px(48.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .border_2()
                .border_color(if active { p.text_strong } else { p.stroke_weak })
                .when(round, |d| d.rounded_full())
                .when(!round, |d| d.rounded(px(8.)))
                .when(active, |d| d.bg(p.tint_low))
                .text_color(if active { p.text_strong } else { p.text_moderate })
                .cursor_pointer()
                .hover(|s| s.bg(p.tint_high).border_color(p.text_strong).text_color(p.text_strong))
                .child(icon(icon_name).with_size(px(24.)))
        };

        let icons = &self.engine.paths.root;
        let game_tiles: Vec<AnyElement> = games
            .into_iter()
            .map(|(id, name)| {
                let current = spine == Spine::Game && id == active_game;
                let picture = vortex_core::exe_icon::game_icon_path(icons, &id);
                let picture = if picture.is_file() {
                    img(picture).size(px(32.)).into_any_element()
                } else {
                    name.chars().next().unwrap_or('?').to_string().into_any_element()
                };
                div()
                    .id(SharedString::from(format!("spine-game-{id}")))
                    .size(px(48.))
                    .flex_none()
                    .rounded(px(8.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(20.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(p.text_strong)
                    .bg(hsla(55. / 360., 0.40, 0.35, 1.0))
                    .cursor_pointer()
                    .when(current, |d| d.border_2().border_color(p.text_strong))
                    .when(!current, |d| d.border_1().border_color(p.stroke_weak))
                    .hover(|s| s.border_2().border_color(p.text_strong))
                    .child(picture)
                    .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(name.clone()).build(window, cx))
                    .nav().on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.open_game(&id, true, window, cx)))
                    .into_any_element()
            })
            .collect();

        let downloads_button = div()
            .id("spine-downloads")
            .size(px(48.))
            .rounded_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .border_2()
            .border_color(if spine == Spine::Downloads {
                p.text_strong
            } else if downloading {
                rgb(0x3b82f6).into()
            } else {
                p.stroke_weak
            })
            .text_color(if spine == Spine::Downloads { p.text_strong } else { p.text_moderate })
            .cursor_pointer()
            .hover(|s| s.bg(p.tint_high).text_color(p.text_strong))
            .map(|d| {
                if downloading {
                    d.child(div().text_size(px(12.)).font_weight(FontWeight::MEDIUM).child(format!("{speed_mb:.1}")))
                        .child(div().text_size(px(7.)).text_color(p.text_subdued).child(t("MB/S")))
                } else {
                    d.child(icon("download").with_size(px(24.)))
                }
            })
            .nav().on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.go(Page::Downloads, window, cx)));

        div()
            .w(px(SPINE_WIDTH))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_between()
            .py_3()
            // The Mac puts the window's buttons in this corner.
            .when(cfg!(target_os = "macos"), |d| d.pt(px(36.)))
            .border_r_1()
            .border_color(p.stroke_weak)
            .gap_3()
            .child(
                div()
                    .id("spine-games-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll().nav_scroll()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_3()
                    .child(
                        spine_button("spine-home", "house", spine == Spine::Home, false)
                            .nav().on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.go(Page::Dashboard, window, cx))),
                    )
                    .child(div().h(px(1.)).w(px(32.)).flex_none().bg(p.stroke_weak))
                    .children(game_tiles)
                    .child(
                        spine_button("spine-games", "plus", false, false)
                            .border_color(hsla(0., 0., 0., 0.))
                            .nav().on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.go(Page::Games, window, cx))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .relative()
                            .child(
                                spine_button("spine-bell", "bell", self.tray_open, true)
                                    .border_color(hsla(0., 0., 0., 0.))
                                    .tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new(crate::i18n::t("Notifications")).build(window, cx))
                                    .nav().on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.tray_open = !this.tray_open;
                                        cx.notify();
                                    })),
                            )
                            .children(bell_badge),
                    )
                    .child(downloads_button),
            )
    }

    fn render_header(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        let (title, user, logging_in, profile) = {
            let s = self.engine.snapshot();
            let title = match self.page.spine() {
                Spine::Home => crate::i18n::t("Home"),
                Spine::Downloads => crate::i18n::t("Downloads"),
                Spine::Game => s.game.as_ref().map(|g| g.name.clone()).unwrap_or_else(|| t("Game")),
            };
            let profile = (self.page.spine() == Spine::Game && s.game.is_some())
                .then(|| s.game_state.active_profile().map(|p| p.name.clone()))
                .flatten();
            (title, s.user.clone(), s.logging_in, profile)
        };
        let collapsed = self.menu_collapsed;

        let left = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .min_w_0()
            .child(
                icon_button("menu-toggle", if collapsed { "panel-left-open" } else { "panel-left-close" }, 28.)
                    // Every control in the title bar must occlude: the bar behind it is a
                    // window-drag area, and on Windows a click that reaches it becomes a
                    // window move (WM_NCHITTEST → HTCAPTION) instead of a click.
                    .occlude()
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(if collapsed { t("Open menu") } else { t("Collapse menu") }).build(window, cx)
                    })
                    .nav().on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_menu(cx))),
            )
            .child(div().ml_2().text_size(px(14.)).font_weight(FontWeight::MEDIUM).text_color(p.text_strong).truncate().child(title))
            .when_some(profile, |d, name| {
                d.child(
                    div()
                        .id("profile-chip")
                        .occlude()
                        .ml_2()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .px_2()
                        .py(px(3.))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(p.stroke_weak)
                        .cursor_pointer()
                        .text_size(px(12.))
                        .text_color(p.text_subdued)
                        .hover(|s| s.bg(p.surface_mid).text_color(p.text_strong))
                        .child(icon("users").with_size(px(14.)))
                        .child(div().max_w(px(240.)).truncate().child(name))
                        .tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new(t("Active profile")).build(window, cx))
                        .nav().on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.go(Page::Profiles, window, cx))),
                )
            });

        let account: AnyElement = match &user {
            None => div()
                .id("login-wrap")
                .occlude()
                .child(
                    nav::button("login")
                        .primary()
                        .small()
                        .label(crate::i18n::t(if logging_in { "Logging in…" } else { "Log in" }))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.login_open = true;
                            cx.notify();
                        })),
                )
                .into_any_element(),
            Some(u) => div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(if u.is_premium {
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.text_moderate)
                        .child(t("PREMIUM"))
                        .into_any_element()
                } else {
                    div()
                        .text_size(px(12.))
                        .px_2()
                        .py(px(2.))
                        .rounded(px(4.))
                        .bg(p.premium)
                        .text_color(p.text_strong)
                        .child(t("Free account"))
                        .into_any_element()
                })
                .child(
                    div()
                        .id("account")
                        .occlude()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .px_2()
                        .py_1()
                        .rounded(px(4.))
                        .cursor_pointer()
                        .text_size(px(12.))
                        .text_color(if self.account_menu_open { p.text_strong } else { p.text_subdued })
                        .when(self.account_menu_open, |d| d.bg(p.surface_mid))
                        .hover(|s| s.bg(p.surface_mid).text_color(p.text_strong))
                        .child(icon("circle-user-round").with_size(px(20.)))
                        .child(u.name.clone())
                        .child(icon("chevron-down").with_size(px(14.)))
                        .nav().on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.account_menu_open = !this.account_menu_open;
                            this.tray_open = false;
                            cx.notify();
                        })),
                )
                .into_any_element(),
        };

        let right = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .pr_2()
            .child(self.render_help_button(cx))
            .child(div().text_size(px(12.)).text_color(p.stroke_subdued).child(concat!("v", env!("CARGO_PKG_VERSION"))))
            .child(account)
            .child(div().h(px(24.)).w(px(2.)).rounded(px(6.)).bg(p.stroke_weak));

        TitleBar::new().h(px(44.)).pl(px(12.)).bg(p.surface_base).border_b_0().child(left).child(right)
    }

    pub fn toggle_menu(&mut self, cx: &mut Context<Self>) {
        self.menu_collapsed = !self.menu_collapsed;
        let v = self.menu_collapsed;
        let _ = self.engine.update_settings(|s| s.sidebar_collapsed = v);
        cx.notify();
    }

    /// The pages in the menu of `spine`: page, icon, label, badge.
    fn menu_items(&self, spine: Spine) -> Vec<(Page, &'static str, &'static str, Option<String>)> {
        match spine {
            Spine::Home => vec![
                (Page::Dashboard, "layout-dashboard", "Dashboard", None),
                (Page::Games, "gamepad-2", "Games", None),
                (Page::Settings, "settings", "Settings", None),
            ],
            Spine::Game => {
                let s = self.engine.snapshot();
                let mods = s.game_state.mods.len();
                let running = s.installs.iter().filter(|i| i.stage.is_running()).count();
                let profiles = s.game_state.profiles.len();
                let plugins = s.plugins.as_ref().map(|p| p.iter().filter(|r| r.enabled).count());
                let mut items =
                    vec![(Page::Browse, "compass", "Browse", None), (Page::Mods, "puzzle", "Mods", Some(mods.to_string()).filter(|_| mods > 0))];
                // Upstream's Plugins page exists for games with plugins.
                if let Some(enabled) = plugins {
                    items.push((Page::Plugins, "layers", "Plugins", Some(enabled.to_string()).filter(|_| enabled > 0)));
                }
                // Upstream's "Save games" page, for the games it reads saves of.
                if self.engine.has_saves() {
                    items.push((Page::Saves, "save", "Save Games", None));
                }
                // Games with a load order (upstream `registerLoadOrder`).
                if self.engine.has_load_order() {
                    items.push((Page::LoadOrder, "list-ordered", "Load Order", None));
                }
                items.push((Page::Collections, "library", "Collections", Some(tr("{{running}} installing", &[("running", running.to_string())])).filter(|_| running > 0)));
                items.push((Page::Profiles, "users", "Profiles", Some(profiles.to_string()).filter(|_| profiles > 1)));
                items.push((Page::Tools, "wrench", "Tools", None));
                let issues = s.health.active_issues(&s.settings.health_check);
                items.push((Page::HealthCheck, "heart-pulse", "Health Check", (issues > 0).then(|| issues.to_string())));
                items
            }
            Spine::Downloads => {
                let n = self.engine.snapshot().active_downloads.len();
                vec![(Page::Downloads, "download", "All downloads", Some(n.to_string()).filter(|_| n > 0))]
            }
        }
    }

    /// To the next or previous page, among those the menus show.
    fn turn_page(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        // A game's pages only while one is managed, as the rail shows them.
        let game = self.engine.snapshot().game.is_some();
        let spines = [Spine::Home, Spine::Game, Spine::Downloads].into_iter().filter(|s| game || *s != Spine::Game);
        let shown: Vec<Page> = spines.flat_map(|s| self.menu_items(s)).map(|i| i.0).collect();
        let pages: Vec<Page> = Page::ORDER.into_iter().filter(|p| shown.contains(p)).collect();
        let i = pages.iter().position(|p| *p == self.page).unwrap_or(0);
        let to = pages[(i + if forward { 1 } else { pages.len() - 1 }) % pages.len()];
        self.go(to, window, cx);
    }

    /// What a controller asks for (`gamepad.rs`).
    pub fn controller(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        if !crate::gamepad::is_for(window) {
            return;
        }
        let contexts = window.context_stack();
        let inside = |name: &str| contexts.iter().any(|c| c.contains(name));
        // An open menu has the keyboard's focus and its own keys.
        if nav::menu_is_open(window) {
            let key = match command {
                Command::Move(Dir::Up) => "up",
                Command::Move(Dir::Down) => "down",
                Command::Move(Dir::Left) => "left",
                Command::Move(Dir::Right) => "right",
                Command::Press(PadButton::A) => "enter",
                Command::Press(PadButton::B | PadButton::Menu) => "escape",
                _ => return,
            };
            if let Ok(key) = Keystroke::parse(key) {
                // It draws the window, which can't happen while this view is updated.
                window.defer(cx, move |window, cx| {
                    window.dispatch_keystroke(key, cx);
                });
            }
            return;
        }
        // Done with a text field.
        if inside("Input") && !matches!(command, Command::Press(PadButton::A) | Command::Scroll(_)) {
            window.focus(&self.focus, cx);
            if command == Command::Press(PadButton::B) {
                return nav::wake(window);
            }
        }
        let page = !nav::in_dialog();
        match command {
            Command::Move(dir) => nav::ask(Ask::Move(dir), window),
            Command::Scroll(by) => nav::ask(Ask::Scroll(-by * 24.), window),
            Command::Press(PadButton::A) => nav::ask(Ask::Press, window),
            Command::Press(PadButton::Menu) => nav::ask(Ask::Menu, window),
            Command::Press(PadButton::L2) => nav::ask(Ask::ScrollPage(0.8), window),
            Command::Press(PadButton::R2) => nav::ask(Ask::ScrollPage(-0.8), window),
            Command::Press(PadButton::B) => {
                window.focus(&self.focus, cx);
                window.dispatch_action(Box::new(CloseOverlay), cx);
                nav::wake(window);
            }
            Command::Press(PadButton::X | PadButton::Y) if page && self.engine.snapshot().game.is_none() => nav::wake(window),
            Command::Press(PadButton::X) if page => {
                self.engine.deploy();
                nav::wake(window);
            }
            Command::Press(PadButton::Y) if page => {
                self.go(Page::Mods, window, cx);
                self.mod_search.update(cx, |s, cx| s.focus(window, cx));
                crate::gamepad::show_keyboard();
                nav::ask(Ask::Field, window);
            }
            Command::Press(button @ (PadButton::L1 | PadButton::R1)) if page => {
                self.turn_page(button == PadButton::R1, window, cx);
                nav::wake(window);
            }
            Command::Press(_) => nav::wake(window),
        }
        cx.notify();
    }

    /// What the buttons do, along the bottom while a controller is used.
    fn render_hints(&self) -> impl IntoElement {
        let p = palette();
        let deck = cfg!(target_os = "linux");
        let mut hints = vec![("A", "Select"), ("B", "Back"), (if deck { "☰" } else { "Menu" }, "Options")];
        if !nav::in_dialog() {
            if self.engine.snapshot().game.is_some() {
                hints.extend([("X", "Apply"), ("Y", "Search mods")]);
            }
            hints.push((if deck { "L1 R1" } else { "LB RB" }, "Switch page"));
        }
        div()
            .absolute()
            .bottom_0()
            .left_0()
            .right_0()
            .h(px(HINTS_HEIGHT))
            .px_4()
            .flex()
            .flex_row()
            .items_center()
            .justify_end()
            .gap_4()
            .bg(p.surface_base)
            .text_size(px(12.))
            .text_color(p.text_subdued)
            .children(hints.into_iter().map(|(button, does)| {
                let cap = div().px(px(6.)).rounded_full().bg(p.surface_high).text_color(p.text_strong).font_weight(FontWeight::SEMIBOLD).child(button);
                div().flex().flex_row().items_center().gap(px(6.)).child(cap).child(crate::i18n::t(does))
            }))
    }

    fn render_menu(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        let collapsed = self.menu_collapsed;
        let spine = self.page.spine();
        let items = self.menu_items(spine);

        let mut column = div().flex().flex_col().gap(px(2.)).pt_1().w(if collapsed { px(40.) } else { px(196.) });
        for (page, icon_name, label, badge) in items {
            let active = self.page == page;
            column = column.child(
                div()
                    .id(SharedString::from(format!("menu-{label}")))
                    .h(px(40.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .px_3()
                    .rounded(px(8.))
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .cursor_pointer()
                    .text_color(if active { p.text_moderate } else { p.text_subdued })
                    .when(active, |d| d.bg(p.surface_low))
                    .hover(|s| s.bg(p.surface_mid).text_color(p.text_moderate))
                    .child(icon(icon_name).with_size(px(16.)))
                    .when(!collapsed, |d| {
                        d.child(div().flex_1().truncate().child(crate::i18n::t(label))).when_some(badge, |d, b| {
                            d.child(div().text_size(px(10.)).px(px(6.)).rounded_full().bg(p.surface_high).text_color(p.text_moderate).child(b))
                        })
                    })
                    .nav().on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.go(page, window, cx))),
            );
        }

        let show_actions = spine != Spine::Home && self.engine.snapshot().game.as_ref().is_some_and(|g| g.dir.is_some());
        let (needs_deploy, deploying, deployed, running, game_name, launcher) = {
            let s = self.engine.snapshot();
            let launcher = s.primary_tool.as_ref().and_then(|id| s.tools.iter().find(|t| &t.id == id)).map(|t| t.name.clone());
            let deployed = s.deploy_progress.as_ref().and_then(|p| p.fraction());
            (s.needs_deploy, s.deploying, deployed, s.game_running, s.game.as_ref().map(|g| g.name.clone()).unwrap_or_default(), launcher)
        };
        // Upstream disables Play while the game, the launcher or an exclusive
        // tool runs, and during a deployment.
        let play_disabled = running || deploying;
        let pinned = if show_actions { self.render_pinned_tools(collapsed, cx) } else { None };

        div()
            .relative()
            .h_full()
            .flex_shrink_0()
            .w(px(if collapsed { MENU_WIDTH_COLLAPSED } else { MENU_WIDTH }))
            .pl_3()
            .child(column)
            .when(show_actions, |d| {
                d.child(
                    div()
                        .absolute()
                        .bottom_3()
                        .left_3()
                        .w(if collapsed { px(40.) } else { px(196.) })
                        .flex()
                        .flex_col()
                        .gap_3()
                        .children(pinned)
                        .when(needs_deploy || deploying, |d| {
                            d.child(
                                div()
                                    .id("apply")
                                    .h(px(40.))
                                    .w_full()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_center()
                                    .gap_2()
                                    .rounded(px(4.))
                                    .bg(p.primary)
                                    .text_color(p.text_inverted)
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(p.primary_hover))
                                    .child(icon("refresh-cw").with_size(px(18.)))
                                    .when(!collapsed, |d| {
                                        let text = crate::i18n::t(if deploying { "Applying…" } else { "Apply" });
                                        // Nothing is counted while plugins are sorted after the files.
                                        match deployed.filter(|f| deploying && *f < 1.) {
                                            Some(f) => d.child(format!("{text} {}%", (f * 100.) as u32)),
                                            None => d.child(text),
                                        }
                                    })
                                    .tooltip(|window, cx| {
                                        gpui_kit::component::tooltip::Tooltip::new(t("Apply your mod changes to the game")).build(window, cx)
                                    })
                                    .nav().on_click(cx.listener(|this, _: &ClickEvent, _, _| this.engine.deploy())),
                            )
                        })
                        .child(
                            div()
                                .id("play")
                                .h(if collapsed { px(40.) } else { px(48.) })
                                .w_full()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_center()
                                .gap_2()
                                .rounded(px(4.))
                                .bg(p.text_strong)
                                .text_color(p.text_inverted)
                                .text_size(px(16.))
                                .font_weight(FontWeight::MEDIUM)
                                .when(play_disabled, |d| d.opacity(0.5))
                                .when(!play_disabled, |d| d.cursor_pointer().hover(|s| s.bg(p.text_subdued)))
                                .child(icon("play").with_size(px(22.)))
                                .when(!collapsed, |d| d.child(crate::i18n::t(if running { "Running..." } else { "Play" })))
                                .tooltip(move |window, cx| {
                                    let mut lines = vec![if running { t("Running...") } else { tr("Play {{game}}", &[("game", game_name.to_string())]) }];
                                    if deploying {
                                        lines.push(t("Waiting for mod changes to apply"));
                                    }
                                    if let Some(tool) = &launcher {
                                        lines.push(tr("Launch with {{tool}}", &[("tool", tool.to_string())]));
                                    }
                                    gpui_kit::component::tooltip::Tooltip::new(lines.join("\n")).build(window, cx)
                                })
                                .when(!play_disabled, |d| {
                                    d.nav().on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                        this.launch(crate::pages::tools::LaunchTarget::Play, window, cx)
                                    }))
                                }),
                        ),
                )
            })
    }

    fn render_content(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        match self.page {
            Page::Dashboard => self.render_dashboard(window, cx),
            Page::Games => self.render_games(window, cx),
            Page::Settings => self.render_settings(window, cx),
            Page::Browse => self.render_browse(window, cx),
            Page::Mods => self.render_mods(window, cx),
            Page::Plugins => self.render_plugins(window, cx),
            Page::Saves => self.render_saves(window, cx),
            Page::LoadOrder => self.render_load_order(window, cx),
            Page::Collections => self.render_collections(window, cx),
            Page::Profiles => self.render_profiles(window, cx),
            Page::Tools => self.render_tools(window, cx),
            Page::Downloads => self.render_downloads(window, cx),
            Page::HealthCheck => self.render_health_check(window, cx),
        }
    }

    /// The pop-ups (`pages/shell.rs`, upstream's timing and grouping).
    fn render_toasts(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_note_popups(cx)
    }

    /// The notification center under the bell (`pages/shell.rs`).
    fn render_tray(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_note_center(cx)
    }

    /// The menu under the account name in the header (Vortex's user menu).
    fn render_account_menu(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let Some(user) = self.engine.snapshot().user.clone() else {
            self.account_menu_open = false;
            return div().into_any_element();
        };
        let profile = format!("https://www.nexusmods.com/users/{}", user.user_id);
        let item = |id: &'static str, ic: &'static str, label: &'static str| {
            div()
                .id(id)
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .h(px(32.))
                .px_3()
                .rounded(px(4.))
                .cursor_pointer()
                .text_size(px(12.))
                .text_color(p.text_moderate)
                .hover(|s| s.bg(p.surface_high).text_color(p.text_strong))
                .child(icon(ic).with_size(px(16.)))
                .child(t(label))
        };
        // Transparent scrim: a click anywhere else closes the menu.
        div()
            .id("account-scrim")
            .absolute()
            .inset_0()
            .occlude()
            .nav_layer()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.account_menu_open = false;
                cx.notify();
            }))
            .child(
                div()
                    .id("account-menu")
                    .absolute()
                    .top(px(40.))
                    .right(px(146.))
                    .w(px(240.))
                    .flex()
                    .flex_col()
                    .p_1()
                    .rounded(px(6.))
                    .bg(p.surface_mid)
                    .border_1()
                    .border_color(p.surface_high)
                    .shadow_lg()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .px_3()
                            .py_2()
                            .mb_1()
                            .border_b_1()
                            .border_color(p.stroke_weak)
                            .child(div().text_size(px(14.)).font_weight(FontWeight::MEDIUM).text_color(p.text_strong).child(user.name.clone()))
                            .child(div().text_size(px(12.)).text_color(p.text_subdued).child(if user.is_premium {
                                t("Premium member")
                            } else if user.is_supporter {
                                t("Supporter")
                            } else {
                                t("Free account")
                            })),
                    )
                    .child(item("account-profile", "external-link", "View profile on Nexus Mods").nav().on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            cx.open_url(&profile);
                            this.account_menu_open = false;
                            cx.notify();
                        },
                    )))
                    .child(item("account-settings", "settings", "Account settings").nav().on_click(cx.listener(
                        |this, _: &ClickEvent, window, cx| this.go(Page::Settings, window, cx),
                    )))
                    .child(item("account-logout", "log-out", "Log out").nav().on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        if let Err(e) = this.engine.logout() {
                            this.engine.notify(Level::Error, tr("Could not log out: {{error}}", &[("error", format!("{e:#}"))]));
                        }
                        this.account_menu_open = false;
                        cx.notify();
                    }))),
            )
            .into_any_element()
    }

    fn render_login_dialog(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        let (error, busy, user) = {
            let s = self.engine.snapshot();
            (s.login_error.clone(), s.logging_in, s.user.clone())
        };
        if user.is_some() && self.login_open {
            // Logged in: close on the next frame.
            self.login_open = false;
        }
        div()
            .id("login-scrim")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(hsla(0., 0., 0., 0.8))
            .nav_layer()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.login_open = false;
                cx.notify();
            }))
            .child(
                div()
                    .id("login-dialog")
                    .w(px(560.))
                    .flex()
                    .flex_col()
                    .gap_4()
                    .p_6()
                    .rounded(px(8.))
                    .bg(p.panel)
                    .border_1()
                    .border_color(p.stroke_weak)
                    .shadow_xl()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(div().text_size(px(18.)).font_weight(FontWeight::MEDIUM).child(t("Log in to Nexus Mods")))
                    .child(div().text_size(px(14.)).text_color(p.text_subdued).child(
                        t("Vortex RS logs in with your personal API key. Open the API keys page, copy the key from \"Personal API Key\" at the bottom, and paste it here. It is stored on this computer only."),
                    ))
                    .child(
                        nav::button("open-api-keys")
                            .outline()
                            .small()
                            .icon(gpui_kit::component::IconName::ExternalLink)
                            .label(t("Open the API keys page"))
                            .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.open_url(vortex_core::nexus::API_KEYS_PAGE))),
                    )
                    .child(nav::text_field(gpui_kit::component::input::Input::new(&self.api_key).mask_toggle()))
                    .when_some(error, |d, e| d.child(div().text_size(px(12.)).text_color(p.danger).child(e)))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_end()
                            .gap_2()
                            .child(nav::button("login-cancel").ghost().label(t("Cancel")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.login_open = false;
                                cx.notify();
                            })))
                            .child(
                                nav::button("login-save")
                                    .primary()
                                    .label(if busy { t("Checking…") } else { t("Log in") })
                                    .loading(busy)
                                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.submit_api_key(window, cx))),
                            ),
                    ),
            )
    }
}

impl Render for MainView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        nav::begin_frame();
        self.apply_on_start(window, cx);
        let content = self.render_content(window, cx);
        let has_installer_dialog = self.engine.snapshot().installer_dialog.is_some();
        let question = self.engine.snapshot().question.clone();
        let has_install_question = self.engine.snapshot().install_question.is_some();
        div()
            .id("vortex-root")
            .key_context("VortexMain")
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .flex()
            .flex_row()
            .when(nav::active(), |d| d.pb(px(HINTS_HEIGHT)))
            .bg(p.surface_base)
            .text_color(p.text_strong)
            .text_size(px(14.))
            .map(|d| {
                #[cfg(target_os = "macos")]
                let d = crate::mac_menu::handle(d, cx);
                d
            })
            .on_action(cx.listener(|this, _: &ShowDashboard, window, cx| this.go(Page::Dashboard, window, cx)))
            .on_action(cx.listener(|this, _: &ShowGames, window, cx| this.go(Page::Games, window, cx)))
            .on_action(cx.listener(|this, _: &ShowMods, window, cx| this.go(Page::Mods, window, cx)))
            .on_action(cx.listener(|this, _: &ShowCollections, window, cx| this.go(Page::Collections, window, cx)))
            .on_action(cx.listener(|this, _: &ShowDownloads, window, cx| this.go(Page::Downloads, window, cx)))
            .on_action(cx.listener(|this, _: &ShowSettings, window, cx| this.go(Page::Settings, window, cx)))
            .on_action(cx.listener(|this, _: &NextPage, window, cx| this.turn_page(true, window, cx)))
            .on_action(cx.listener(|this, _: &PrevPage, window, cx| this.turn_page(false, window, cx)))
            .on_action(cx.listener(|this, _: &ApplyChanges, _, _| this.engine.deploy()))
            .on_action(cx.listener(|this, _: &ToggleMenu, _, cx| this.toggle_menu(cx)))
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                if this.page == Page::Browse {
                    return this.focus_browse_search(window, cx);
                }
                this.go(Page::Mods, window, cx);
                this.mod_search.update(cx, |s, cx| s.focus(window, cx));
            }))
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.move_selection(1, cx)))
            .on_action(cx.listener(|this, _: &SelectPrev, _, cx| this.move_selection(-1, cx)))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| this.select_all_mods(cx)))
            .on_action(cx.listener(|this, _: &RemoveSelected, _, cx| {
                let ids = this.mod_targets();
                if this.page == Page::Mods && !ids.is_empty() {
                    this.engine.confirm_remove_mods(ids);
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleSelected, _, cx| {
                if let Some(id) = this.selected_mod.clone() {
                    let enabled = this.engine.snapshot().game_state.mods.get(&id).map(|m| m.enabled);
                    if let Some(e) = enabled {
                        this.engine.set_mod_enabled(&id, !e);
                    }
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &CloseOverlay, _, cx| {
                // The import dialog closes (or stops) unless its question is on top.
                if this.engine.snapshot().question.is_none() && this.engine.snapshot().import.is_some() {
                    this.engine.import_cancel();
                }
                this.fomod_zoomed = None;
                this.login_open = false;
                this.tray_open = false;
                this.account_menu_open = false;
                this.profile_dialog = None;
                this.confirm_delete_profile = None;
                this.deleted_profile_saves = None;
                this.confirm_remove = None;
                this.tool_editor = None;
                this.removing_tool = None;
                this.pending_launch = None;
                this.whats_new = None;
                this.confirm_channel = None;
                this.file_picker = None;
                this.crash_reports.clear();
                this.download_url_open = false;
                // Upstream dialogs answer Escape with their first button (Cancel).
                if let Some(q) = this.engine.snapshot().question.as_ref().map(|q| q.id) {
                    this.engine.dismiss_question(q);
                }
                this.conflicts_ui.close_all();
                this.collection_ui.changelog = None;
                this.close_workshop_overlays();
                if this.collection_ui.removal.take().is_some() {
                    this.engine.cancel_collection_removal();
                }
                // "Later" and "Cancel"; the question whether to switch profiles waits for an answer.
                use crate::pages::collection_dialogs::QueryStep;
                if this.collection_query.as_ref().is_some_and(|q| matches!(q.step, QueryStep::Choose | QueryStep::VersionMismatch { .. })) {
                    this.collection_query = None;
                }
                this.load_order_confirm = None;
                this.load_order_editing = None;
                this.shell.scan = None;
                this.shell.add_dashlet_open = false;
                this.shell.theme.clone = None;
                this.shell.theme.confirm_remove = None;
                this.mods_ui.close_overlays();
                this.extras.close_all();
                cx.notify();
            }))
            .child(self.render_spine(cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(self.render_header(cx))
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_row()
                            .child(self.render_menu(cx))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .pr_3()
                                    .pb_3()
                                    .child(
                                        div()
                                            .size_full()
                                            .flex()
                                            .flex_col()
                                            .rounded(px(8.))
                                            .overflow_hidden()
                                            .bg(p.surface_low)
                                            .nav_start()
                                            .child(content),
                                    ),
                            ),
                    ),
            )
            .child(self.render_toasts(cx))
            .children(self.render_update_notice(cx))
            .children(self.render_overlays(cx))
            .when(self.tray_open, |d| d.child(self.render_tray(cx)))
            .when(self.account_menu_open, |d| d.child(self.render_account_menu(cx)))
            .when(self.profile_dialog.is_some(), |d| d.child(self.render_profile_dialog(cx)))
            .when(self.deleted_profile_saves.is_some(), |d| d.child(self.render_deleted_profile_saves(cx)))
            .when(self.collection_query.is_some(), |d| d.child(self.render_collection_query(cx)))
            .when(self.finished_dialog.is_some(), |d| d.child(self.render_collection_finished(cx)))
            .when(self.login_open, |d| d.child(self.render_login_dialog(cx)))
            .when(self.tool_editor.is_some(), |d| d.child(self.render_tool_editor(cx)))
            .when(self.pending_launch.is_some(), |d| d.child(self.render_pending_deployment(cx)))
            .when(self.removing_tool.is_some(), |d| d.child(self.render_remove_tool(cx)))
            .when(self.whats_new.is_some(), |d| d.child(self.render_whats_new(cx)))
            .when(self.confirm_channel.is_some(), |d| d.child(self.render_confirm_channel(cx)))
            .when(!self.crash_reports.is_empty(), |d| d.child(self.render_crash_reports(cx)))
            .children(self.render_import_dialog(cx))
            .when_some(self.render_settings_dialogs(cx), |d, dialog| d.child(dialog))
            .children(self.render_conflict_dialogs(cx))
            // Over the override editor: its "Preview" asks which files to open.
            .when_some(question, |d, q| d.child(self.render_question(q, window, cx)))
            .children(self.render_collection_manage(cx))
            .children(self.render_workshop_add(cx))
            .children(self.render_external_changes(cx))
            .children(self.render_categories_dialog(cx))
            .when(self.load_order_confirm.is_some(), |d| d.child(self.render_load_order_confirm(cx)))
            .child(self.render_plugin_dialogs(cx))
            // "Select directories to scan", the theme dialogs (`pages/scan.rs`, `pages/theme_settings.rs`).
            .children(self.render_scan_dialog(cx))
            .children(self.render_theme_dialogs(cx))
            .children(self.render_extras_dialogs(cx))
            // Last: an install is waiting on it, whatever else is open.
            .when(has_installer_dialog, |d| d.child(self.render_installer_dialog(cx)))
            .when(has_install_question, |d| d.child(self.render_install_question(window, cx)))
            // Over everything: any dialog may have asked for a file.
            .when(self.file_picker.is_some(), |d| d.child(self.render_file_picker(cx)))
            .when(nav::active(), |d| d.child(self.render_hints()))
            .child(nav::highlight())
    }
}

impl Focusable for MainView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

#[cfg(test)]
mod tests {
    // Not `*`: GPUI has a `test` of its own.
    use super::{key_bindings, shortcut};

    /// Ctrl, on the Mac ⌘. Only Ctrl+Tab is the same everywhere.
    #[test]
    fn shortcuts_use_the_systems_key() {
        let mac = cfg!(target_os = "macos");
        let mut with_key = 0;
        for binding in key_bindings() {
            let key = binding.keystrokes()[0].inner();
            let (ctrl, cmd) = (key.modifiers.control, key.modifiers.platform);
            if key.key == "tab" {
                assert!(ctrl && !cmd);
            } else if ctrl || cmd {
                assert_eq!((ctrl, cmd), (!mac, mac), "{key:?}");
                with_key += 1;
            }
        }
        assert_eq!(with_key, 10);
    }

    #[test]
    fn shortcuts_are_written_as_the_system_does() {
        let expected = if cfg!(target_os = "macos") {
            ["⌘1 … ⌘5", "⌃Tab / ⌃⇧Tab", "Tab / ⇧Tab", "Up / Down, Space"]
        } else {
            ["Ctrl+1 … Ctrl+5", "Ctrl+Tab / Ctrl+Shift+Tab", "Tab / Shift+Tab", "Up / Down, Space"]
        };
        assert_eq!(["Ctrl+1 … Ctrl+5", "Ctrl+Tab / Ctrl+Shift+Tab", "Tab / Shift+Tab", "Up / Down, Space"].map(shortcut), expected);
    }
}
