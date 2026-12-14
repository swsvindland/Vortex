//! The main window: Vortex's modern shell (rail, header, menu, content pane).
//!
//! Rendering never waits on work. The engine runs on its own threads and
//! bumps a revision counter whenever state changes; a 100 ms ticker here
//! compares it and redraws only when something changed (or progress moved).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{Sizable as _, TitleBar};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::engine::{Engine, Level};

use crate::theme::palette;
use crate::widgets::{icon, icon_button};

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
    ]
);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-1", ShowDashboard, None),
        KeyBinding::new("ctrl-2", ShowMods, None),
        KeyBinding::new("ctrl-3", ShowCollections, None),
        KeyBinding::new("ctrl-4", ShowDownloads, None),
        KeyBinding::new("ctrl-5", ShowGames, None),
        KeyBinding::new("ctrl-,", ShowSettings, None),
        KeyBinding::new("ctrl-tab", NextPage, None),
        KeyBinding::new("ctrl-shift-tab", PrevPage, None),
        KeyBinding::new("ctrl-d", ApplyChanges, None),
        KeyBinding::new("ctrl-f", FocusSearch, None),
        KeyBinding::new("ctrl-b", ToggleMenu, None),
        KeyBinding::new("escape", CloseOverlay, None),
        KeyBinding::new("down", SelectNext, Some("VortexList")),
        KeyBinding::new("up", SelectPrev, Some("VortexList")),
        KeyBinding::new("space", ToggleSelected, Some("VortexList")),
        KeyBinding::new("enter", OpenSelected, Some("VortexList")),
    ]);
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Dashboard,
    Games,
    Settings,
    Mods,
    Plugins,
    Collections,
    Profiles,
    Tools,
    Downloads,
}

impl Page {
    pub const ORDER: [Page; 9] = [
        Page::Dashboard,
        Page::Mods,
        Page::Plugins,
        Page::Collections,
        Page::Profiles,
        Page::Tools,
        Page::Downloads,
        Page::Games,
        Page::Settings,
    ];

    /// For `--page <name>` on the command line.
    pub fn from_name(name: &str) -> Option<Page> {
        Page::ORDER.into_iter().find(|p| format!("{p:?}").eq_ignore_ascii_case(name))
    }

    /// Which rail button owns this page.
    pub fn spine(self) -> Spine {
        match self {
            Page::Dashboard | Page::Games | Page::Settings => Spine::Home,
            Page::Mods | Page::Plugins | Page::Collections | Page::Profiles | Page::Tools => Spine::Game,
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

const TOAST_TIME: Duration = Duration::from_secs(6);
const TOAST_TIME_ERROR: Duration = Duration::from_secs(12);

pub struct MainView {
    pub engine: Arc<Engine>,
    pub page: Page,
    pub focus: FocusHandle,
    pub list_focus: FocusHandle,
    activate: Arc<AtomicBool>,
    seen_revision: u64,
    last_busy_draw: Instant,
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

    // Tools
    pub tool_editor: Option<crate::pages::tools::ToolEditor>,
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

    // Mods page
    pub mod_filter: crate::pages::mods::ModFilter,
    pub mod_rows: Vec<String>,
    mod_rows_key: (u64, String, crate::pages::mods::ModFilter),
    pub selected_mod: Option<String>,
    pub confirm_remove: Option<String>,
    pub mods_scroll: UniformListScrollHandle,
    pub plugins_scroll: UniformListScrollHandle,
    pub plugin_rows: Vec<vortex_core::games::gamebryo::plugins::PluginRow>,

    // Collections page
    pub selected_collection: Option<String>,
    pub collection_tab: crate::pages::collections::Tab,
    pub members_scroll: UniformListScrollHandle,
    pub detail_members: Vec<vortex_core::engine::MemberView>,
    pub member_filter: crate::pages::collection_dialogs::MemberFilter,

    // Downloads page
    pub downloads_scroll: UniformListScrollHandle,
    pub download_rows: Vec<String>,
    download_rows_key: u64,

    // Speed graph: bytes/s samples, one per second.
    pub speed_samples: VecDeque<f64>,
    pub speed_now: f64,
    speed_last: HashMap<String, u64>,
    speed_at: Instant,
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
            InputState::new(window, cx).placeholder("https://next.nexusmods.com/cyberpunk2077/collections/…  or  nxm://…")
        });
        let api_key = cx.new(|cx| InputState::new(window, cx).placeholder("Paste your personal API key").masked(true));
        let mod_search = cx.new(|cx| InputState::new(window, cx).placeholder("Search mods"));
        let profile_name = cx.new(|cx| InputState::new(window, cx).placeholder("Profile name"));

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
        subs.push(cx.subscribe_in(&mod_search, window, |_, _, ev: &InputEvent, _, cx| {
            if let InputEvent::Change = ev {
                cx.notify();
            }
        }));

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
        Self {
            engine,
            page,
            focus,
            list_focus,
            activate,
            seen_revision: 0,
            last_busy_draw: Instant::now(),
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
            tool_editor: None,
            pending_launch: None,
            started_seen: engine_started,
            recover_after: None,
            profile_name,
            profile_dialog: None,
            profile_copy_active: false,
            confirm_delete_profile: None,
            deleted_profile_saves: None,
            mod_filter: Default::default(),
            mod_rows: Vec::new(),
            mod_rows_key: (u64::MAX, String::new(), Default::default()),
            selected_mod: None,
            confirm_remove: None,
            mods_scroll: UniformListScrollHandle::new(),
            plugins_scroll: UniformListScrollHandle::new(),
            plugin_rows: Vec::new(),
            selected_collection: None,
            collection_tab: Default::default(),
            members_scroll: UniformListScrollHandle::new(),
            detail_members: Vec::new(),
            member_filter: Default::default(),
            downloads_scroll: UniformListScrollHandle::new(),
            download_rows: Vec::new(),
            download_rows_key: u64::MAX,
            speed_samples: VecDeque::with_capacity(32),
            speed_now: 0.0,
            speed_last: HashMap::new(),
            speed_at: Instant::now(),
        }
    }

    /// Called every 100 ms on the UI thread. Cheap: atomics plus one read lock.
    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.activate.swap(false, Ordering::AcqRel) {
            window.activate_window();
        }
        self.sample_speed();
        let rev = self.engine.revision();
        let busy = {
            let s = self.engine.snapshot();
            !s.active_downloads.is_empty()
                || s.activity.is_some()
                || s.installs.iter().any(|i| i.stage.is_running())
                || s.notifications.iter().any(|n| n.at.elapsed() < TOAST_TIME_ERROR)
        };
        if rev != self.seen_revision {
            self.seen_revision = rev;
            self.check_collection_dialogs(window, cx);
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
        self.page = page;
        self.tray_open = false;
        self.account_menu_open = false;
        self.confirm_delete_profile = None;
        if page == Page::Mods {
            window.focus(&self.list_focus, cx);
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

    /// Mods table rows: ids filtered and sorted, rebuilt only when something changed.
    pub fn refresh_mod_rows(&mut self, cx: &mut Context<Self>) {
        let query = self.mod_search.read(cx).value().to_string();
        let key = (self.engine.revision(), query.clone(), self.mod_filter);
        if key == self.mod_rows_key {
            return;
        }
        let q = query.to_lowercase();
        let s = self.engine.snapshot();
        let mut rows: Vec<(&String, String)> = s
            .game_state
            .mods
            .iter()
            .filter(|(_, m)| self.mod_filter.matches(m))
            .filter(|(_, m)| {
                q.is_empty()
                    || m.name.to_lowercase().contains(&q)
                    || m.author.as_deref().is_some_and(|a| a.to_lowercase().contains(&q))
                    || m.mod_type.to_lowercase().contains(&q)
            })
            .map(|(id, m)| (id, m.name.to_lowercase()))
            .collect();
        rows.sort_by(|a, b| a.1.cmp(&b.1));
        self.mod_rows = rows.into_iter().map(|(id, _)| id.clone()).collect();
        drop(s);
        self.mod_rows_key = key;
    }

    pub fn refresh_download_rows(&mut self) {
        let rev = self.engine.revision();
        if rev == self.download_rows_key {
            return;
        }
        let s = self.engine.snapshot();
        let mut rows: Vec<(&String, chrono::DateTime<chrono::Utc>)> =
            s.downloads.files.iter().filter(|(_, d)| d.name.as_deref().is_none_or(|n| !n.starts_with("collection:"))).map(|(id, d)| (id, d.finished_at)).collect();
        rows.sort_by(|a, b| b.1.cmp(&a.1));
        self.download_rows = rows.into_iter().map(|(id, _)| id.clone()).collect();
        drop(s);
        self.download_rows_key = rev;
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
        self.selected_mod = Some(self.mod_rows[next].clone());
        self.mods_scroll.scroll_to_item(next, ScrollStrategy::Center);
        cx.notify();
    }

    // ----- shell ---------------------------------------------------------------

    fn render_spine(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        let spine = self.page.spine();
        let (game_name, has_game) = {
            let s = self.engine.snapshot();
            (s.game.as_ref().map(|g| g.name.clone()).unwrap_or_default(), s.game.is_some())
        };
        let (note_color, has_notes) = {
            let s = self.engine.snapshot();
            let worst = s.notifications.iter().map(|n| n.level).max_by_key(|l| match l {
                Level::Error => 3,
                Level::Warning => 2,
                _ => 1,
            });
            (
                match worst {
                    Some(Level::Error) => p.danger,
                    Some(Level::Warning) => p.warning,
                    _ => p.info,
                },
                !s.notifications.is_empty(),
            )
        };
        let downloading = !self.engine.snapshot().active_downloads.is_empty();
        let speed_mb = self.speed_now / 1_000_000.0;

        let spine_button = |id: &'static str, icon_name: &'static str, active: bool, round: bool| {
            div()
                .id(id)
                .size(px(48.))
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

        let letter = game_name.chars().next().unwrap_or('?').to_string();
        let game_tile = div()
            .id("spine-game")
            .size(px(48.))
            .rounded(px(8.))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(20.))
            .font_weight(FontWeight::BOLD)
            .text_color(p.text_strong)
            .bg(hsla(55. / 360., 0.40, 0.35, 1.0))
            .cursor_pointer()
            .when(spine == Spine::Game, |d| d.border_2().border_color(p.text_strong))
            .when(spine != Spine::Game, |d| d.border_1().border_color(p.stroke_weak))
            .hover(|s| s.border_2().border_color(p.text_strong))
            .child(letter)
            .tooltip({
                let name = game_name.clone();
                move |window, cx| gpui_kit::component::tooltip::Tooltip::new(name.clone()).build(window, cx)
            })
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.go(Page::Mods, window, cx)));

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
                        .child(div().text_size(px(7.)).text_color(p.text_subdued).child("MB/S"))
                } else {
                    d.child(icon("download").with_size(px(24.)))
                }
            })
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.go(Page::Downloads, window, cx)));

        div()
            .w(px(72.))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_between()
            .py_3()
            .border_r_1()
            .border_color(p.stroke_weak)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_3()
                    .child(
                        spine_button("spine-home", "house", spine == Spine::Home, false)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.go(Page::Dashboard, window, cx))),
                    )
                    .child(div().h(px(1.)).w(px(32.)).bg(p.stroke_weak))
                    .when(has_game, |d| d.child(game_tile))
                    .child(
                        spine_button("spine-games", "plus", false, false)
                            .border_color(hsla(0., 0., 0., 0.))
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.go(Page::Games, window, cx))),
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
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.tray_open = !this.tray_open;
                                        cx.notify();
                                    })),
                            )
                            .when(has_notes, |d| {
                                d.child(
                                    div()
                                        .absolute()
                                        .top_0()
                                        .right_0()
                                        .size(px(12.))
                                        .rounded_full()
                                        .border_2()
                                        .border_color(p.surface_base)
                                        .bg(note_color),
                                )
                            }),
                    )
                    .child(downloads_button),
            )
    }

    fn render_header(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        let (title, user, logging_in, profile) = {
            let s = self.engine.snapshot();
            let title = match self.page.spine() {
                Spine::Home => "Home".to_string(),
                Spine::Downloads => "Downloads".to_string(),
                Spine::Game => s.game.as_ref().map(|g| g.name.clone()).unwrap_or_else(|| "Game".into()),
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
                        gpui_kit::component::tooltip::Tooltip::new(if collapsed { "Open menu" } else { "Collapse menu" }).build(window, cx)
                    })
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_menu(cx))),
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
                        .tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new("Active profile").build(window, cx))
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.go(Page::Profiles, window, cx))),
                )
            });

        let account: AnyElement = match &user {
            None => div()
                .id("login-wrap")
                .occlude()
                .child(
                    Button::new("login")
                        .primary()
                        .small()
                        .label(if logging_in { "Logging in…" } else { "Log in" })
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
                        .child("PREMIUM")
                        .into_any_element()
                } else {
                    div()
                        .text_size(px(12.))
                        .px_2()
                        .py(px(2.))
                        .rounded(px(4.))
                        .bg(p.premium)
                        .text_color(p.text_strong)
                        .child("Free account")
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
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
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

    fn render_menu(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        let collapsed = self.menu_collapsed;
        let spine = self.page.spine();
        let items: Vec<(Page, &'static str, &'static str, Option<String>)> = match spine {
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
                let mut items = vec![(Page::Mods, "puzzle", "Mods", Some(mods.to_string()).filter(|_| mods > 0))];
                // Upstream's Plugins page exists for games with plugins.
                if let Some(enabled) = plugins {
                    items.push((Page::Plugins, "layers", "Plugins", Some(enabled.to_string()).filter(|_| enabled > 0)));
                }
                items.push((Page::Collections, "library", "Collections", Some(format!("{running} installing")).filter(|_| running > 0)));
                items.push((Page::Profiles, "users", "Profiles", Some(profiles.to_string()).filter(|_| profiles > 1)));
                items.push((Page::Tools, "wrench", "Tools", None));
                items
            }
            Spine::Downloads => {
                let n = self.engine.snapshot().active_downloads.len();
                vec![(Page::Downloads, "download", "All downloads", Some(n.to_string()).filter(|_| n > 0))]
            }
        };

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
                        d.child(div().flex_1().truncate().child(label)).when_some(badge, |d, b| {
                            d.child(div().text_size(px(10.)).px(px(6.)).rounded_full().bg(p.surface_high).text_color(p.text_moderate).child(b))
                        })
                    })
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.go(page, window, cx))),
            );
        }

        let show_actions = spine != Spine::Home && self.engine.snapshot().game.as_ref().is_some_and(|g| g.dir.is_some());
        let (needs_deploy, deploying, running, game_name, launcher) = {
            let s = self.engine.snapshot();
            let launcher = s.primary_tool.as_ref().and_then(|id| s.tools.iter().find(|t| &t.id == id)).map(|t| t.name.clone());
            (s.needs_deploy, s.deploying, s.game_running, s.game.as_ref().map(|g| g.name.clone()).unwrap_or_default(), launcher)
        };
        // Upstream disables Play while the game, the launcher or an exclusive
        // tool runs, and during a deployment.
        let play_disabled = running || deploying;
        let pinned = if show_actions { self.render_pinned_tools(collapsed, cx) } else { None };

        div()
            .relative()
            .h_full()
            .flex_shrink_0()
            .w(if collapsed { px(64.) } else { px(222.) })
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
                                    .when(!collapsed, |d| d.child(if deploying { "Applying…" } else { "Apply" }))
                                    .tooltip(|window, cx| {
                                        gpui_kit::component::tooltip::Tooltip::new("Apply your mod changes to the game").build(window, cx)
                                    })
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, _| this.engine.deploy())),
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
                                .when(!collapsed, |d| d.child(if running { "Running..." } else { "Play" }))
                                .tooltip(move |window, cx| {
                                    let mut lines = vec![if running { "Running...".to_string() } else { format!("Play {game_name}") }];
                                    if deploying {
                                        lines.push("Waiting for mod changes to apply".into());
                                    }
                                    if let Some(tool) = &launcher {
                                        lines.push(format!("Launch with {tool}"));
                                    }
                                    gpui_kit::component::tooltip::Tooltip::new(lines.join("\n")).build(window, cx)
                                })
                                .when(!play_disabled, |d| {
                                    d.on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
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
            Page::Mods => self.render_mods(window, cx),
            Page::Plugins => self.render_plugins(window, cx),
            Page::Collections => self.render_collections(window, cx),
            Page::Profiles => self.render_profiles(window, cx),
            Page::Tools => self.render_tools(window, cx),
            Page::Downloads => self.render_downloads(window, cx),
        }
    }

    fn render_toasts(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        let toasts: Vec<(u64, Level, String)> = self
            .engine
            .snapshot()
            .notifications
            .iter()
            .filter(|n| n.at.elapsed() < if n.level == Level::Error { TOAST_TIME_ERROR } else { TOAST_TIME })
            .rev()
            .take(4)
            .map(|n| (n.id, n.level, n.text.clone()))
            .collect();
        div()
            .absolute()
            .bottom(px(24.))
            .left_0()
            .right_0()
            .flex()
            .flex_col()
            .items_center()
            .gap_2()
            .children(toasts.into_iter().rev().map(|(id, level, text)| {
                let (ic, color) = match level {
                    Level::Error => ("circle-alert", p.danger),
                    Level::Warning => ("triangle-alert", p.warning),
                    Level::Success => ("circle-check", p.success),
                    Level::Info => ("info", p.info_strong),
                };
                div()
                    .id(("toast", id))
                    .max_w(px(640.))
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .rounded(px(8.))
                    .bg(p.surface_high)
                    .text_size(px(12.))
                    .text_color(p.text_strong)
                    .shadow_lg()
                    .cursor_pointer()
                    .child(icon(ic).with_size(px(16.)).text_color(color))
                    .child(div().flex_1().child(text))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.engine.dismiss_notification(id);
                        cx.notify();
                    }))
            }))
    }

    fn render_tray(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        let notes: Vec<(u64, Level, String, Instant)> =
            self.engine.snapshot().notifications.iter().rev().map(|n| (n.id, n.level, n.text.clone(), n.at)).collect();
        div()
            .absolute()
            .left(px(80.))
            .bottom(px(64.))
            .w(px(360.))
            .max_h(px(480.))
            .flex()
            .flex_col()
            .rounded(px(4.))
            .bg(p.surface_mid)
            .border_1()
            .border_color(p.surface_high)
            .shadow_lg()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(p.stroke_weak)
                    .child(div().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).child("Notifications"))
                    .child(
                        Button::new("dismiss-all").ghost().xsmall().label("Dismiss all").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            let ids: Vec<u64> = this.engine.snapshot().notifications.iter().map(|n| n.id).collect();
                            for id in ids {
                                this.engine.dismiss_notification(id);
                            }
                            this.tray_open = false;
                            cx.notify();
                        })),
                    ),
            )
            .child(
                div()
                    .id("tray-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .when(notes.is_empty(), |d| d.child(div().p_3().text_size(px(12.)).text_color(p.text_subdued).child("Nothing new")))
                    .children(notes.into_iter().map(|(id, level, text, at)| {
                        let (ic, color) = match level {
                            Level::Error => ("circle-alert", c_rgb(0xf87171)),
                            Level::Warning => ("triangle-alert", c_rgb(0xfef08a)),
                            Level::Success => ("circle-check", c_rgb(0x86efac)),
                            Level::Info => ("info", c_rgb(0x93c5fd)),
                        };
                        div()
                            .flex()
                            .flex_row()
                            .gap_3()
                            .p_2()
                            .border_b_1()
                            .border_color(p.stroke_weak)
                            .child(icon(ic).with_size(px(16.)).text_color(color))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(div().text_size(px(12.)).text_color(p.text_moderate).child(text))
                                    .child(div().text_size(px(10.)).text_color(p.text_weak).child(format!("{} ago", crate::fmt::duration(at.elapsed())))),
                            )
                            .child(icon_button(("dismiss", id), "x", 20.).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.engine.dismiss_notification(id);
                                cx.notify();
                            })))
                    })),
            )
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
                .child(label)
        };
        // Transparent scrim: a click anywhere else closes the menu.
        div()
            .id("account-scrim")
            .absolute()
            .inset_0()
            .occlude()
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
                                "Premium member"
                            } else if user.is_supporter {
                                "Supporter"
                            } else {
                                "Free account"
                            })),
                    )
                    .child(item("account-profile", "external-link", "View profile on Nexus Mods").on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            cx.open_url(&profile);
                            this.account_menu_open = false;
                            cx.notify();
                        },
                    )))
                    .child(item("account-settings", "settings", "Account settings").on_click(cx.listener(
                        |this, _: &ClickEvent, window, cx| this.go(Page::Settings, window, cx),
                    )))
                    .child(item("account-logout", "log-out", "Log out").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        if let Err(e) = this.engine.logout() {
                            this.engine.notify(Level::Error, format!("Could not log out: {e:#}"));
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
                    .child(div().text_size(px(18.)).font_weight(FontWeight::MEDIUM).child("Log in to Nexus Mods"))
                    .child(div().text_size(px(14.)).text_color(p.text_subdued).child(
                        "Vortex RS logs in with your personal API key. Open the API keys page, copy the key from \"Personal API Key\" at the bottom, and paste it here. It is stored on this computer only.",
                    ))
                    .child(
                        Button::new("open-api-keys")
                            .outline()
                            .small()
                            .icon(gpui_kit::component::IconName::ExternalLink)
                            .label("Open the API keys page")
                            .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.open_url(vortex_core::nexus::API_KEYS_PAGE))),
                    )
                    .child(gpui_kit::component::input::Input::new(&self.api_key).mask_toggle())
                    .when_some(error, |d, e| d.child(div().text_size(px(12.)).text_color(p.danger).child(e)))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_end()
                            .gap_2()
                            .child(Button::new("login-cancel").ghost().label("Cancel").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.login_open = false;
                                cx.notify();
                            })))
                            .child(
                                Button::new("login-save")
                                    .primary()
                                    .label(if busy { "Checking…" } else { "Log in" })
                                    .loading(busy)
                                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.submit_api_key(window, cx))),
                            ),
                    ),
            )
    }
}

pub fn c_rgb(hex: u32) -> Hsla {
    rgb(hex).into()
}

impl Render for MainView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        self.apply_on_start(window, cx);
        let content = self.render_content(window, cx);
        let has_installer_dialog = self.engine.snapshot().installer_dialog.is_some();
        div()
            .id("vortex-root")
            .key_context("VortexMain")
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .flex()
            .flex_row()
            .bg(p.surface_base)
            .text_color(p.text_strong)
            .text_size(px(14.))
            .on_action(cx.listener(|this, _: &ShowDashboard, window, cx| this.go(Page::Dashboard, window, cx)))
            .on_action(cx.listener(|this, _: &ShowGames, window, cx| this.go(Page::Games, window, cx)))
            .on_action(cx.listener(|this, _: &ShowMods, window, cx| this.go(Page::Mods, window, cx)))
            .on_action(cx.listener(|this, _: &ShowCollections, window, cx| this.go(Page::Collections, window, cx)))
            .on_action(cx.listener(|this, _: &ShowDownloads, window, cx| this.go(Page::Downloads, window, cx)))
            .on_action(cx.listener(|this, _: &ShowSettings, window, cx| this.go(Page::Settings, window, cx)))
            .on_action(cx.listener(|this, _: &NextPage, window, cx| {
                let i = Page::ORDER.iter().position(|p| *p == this.page).unwrap_or(0);
                this.go(Page::ORDER[(i + 1) % Page::ORDER.len()], window, cx)
            }))
            .on_action(cx.listener(|this, _: &PrevPage, window, cx| {
                let i = Page::ORDER.iter().position(|p| *p == this.page).unwrap_or(0);
                this.go(Page::ORDER[(i + Page::ORDER.len() - 1) % Page::ORDER.len()], window, cx)
            }))
            .on_action(cx.listener(|this, _: &ApplyChanges, _, _| this.engine.deploy()))
            .on_action(cx.listener(|this, _: &ToggleMenu, _, cx| this.toggle_menu(cx)))
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                this.go(Page::Mods, window, cx);
                this.mod_search.update(cx, |s, cx| s.focus(window, cx));
            }))
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.move_selection(1, cx)))
            .on_action(cx.listener(|this, _: &SelectPrev, _, cx| this.move_selection(-1, cx)))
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
                this.login_open = false;
                this.tray_open = false;
                this.account_menu_open = false;
                this.profile_dialog = None;
                this.confirm_delete_profile = None;
                this.deleted_profile_saves = None;
                this.confirm_remove = None;
                this.tool_editor = None;
                this.pending_launch = None;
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
                                            .child(content),
                                    ),
                            ),
                    ),
            )
            .child(self.render_toasts(cx))
            .when(self.tray_open, |d| d.child(self.render_tray(cx)))
            .when(self.account_menu_open, |d| d.child(self.render_account_menu(cx)))
            .when(self.profile_dialog.is_some(), |d| d.child(self.render_profile_dialog(cx)))
            .when(self.deleted_profile_saves.is_some(), |d| d.child(self.render_deleted_profile_saves(cx)))
            .when(self.collection_query.is_some(), |d| d.child(self.render_collection_query(cx)))
            .when(self.finished_dialog.is_some(), |d| d.child(self.render_collection_finished(cx)))
            .when(self.login_open, |d| d.child(self.render_login_dialog(cx)))
            .when(self.tool_editor.is_some(), |d| d.child(self.render_tool_editor(cx)))
            .when(self.pending_launch.is_some(), |d| d.child(self.render_pending_deployment(cx)))
            // Last: an install is waiting on it, whatever else is open.
            .when(has_installer_dialog, |d| d.child(self.render_installer_dialog(cx)))
    }
}

impl Focusable for MainView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
