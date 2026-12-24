//! Dashboard (`R/extensions/dashboard`): upstream's dashlets on its
//! three-column grid. "Let's get you set up" (`firststeps_dashlet`), "Get
//! Started" (`onboarding_dashlet`), "Tools" (`starter_dashlet`), "Recently
//! Managed" (`gamemode_management`), "Go Premium" (`nexus_integration`),
//! "What's New" (`changelog-dashlet`), "Latest News" and "New Files"
//! (`news_dashlet`). "Customize your dashboard" moves, resizes, closes and
//! adds dashlets; the layout is kept in the settings.

use std::collections::BTreeMap;
use std::path::PathBuf;

use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::{Disableable as _, IconName, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::feeds::{Feed, FeedState};
use vortex_core::interface::{self, DashletDef, InterfaceSettings};

use crate::app::{MainView, Page};
use crate::i18n::{t, tr};
use crate::nav::{self, Nav as _};
use crate::pages::{page_body, page_header};
use crate::theme::palette;
use crate::widgets::{icon, icon_button, panel};

/// Upstream's dashlets, as registered (title, width, height, position).
pub const DASHLETS: &[DashletDef] = &[
    DashletDef { title: "ToDo List", width: 3, height: 2, position: 0, closable: true },
    DashletDef { title: "Onboarding", width: 2, height: 3, position: 0, closable: true },
    DashletDef { title: "Tools", width: 2, height: 2, position: 100, closable: false },
    DashletDef { title: "Recently Managed", width: 2, height: 2, position: 175, closable: true },
    DashletDef { title: "Go Premium", width: 1, height: 2, position: 200, closable: false },
    DashletDef { title: "Changelog", width: 1, height: 3, position: 200, closable: true },
    DashletDef { title: "News", width: 1, height: 3, position: 250, closable: true },
    DashletDef { title: "Latest Mods", width: 1, height: 3, position: 300, closable: true },
];

/// Upstream's onboarding videos (`onboarding_dashlet/steps.ts`).
const STEPS: &[(&str, &str, &str, &str, &str)] = &[
    ("add-game", "Manage your game", "Link your account and add games.", "1:34", "Nn4fLIbe7mU"),
    ("add-mods", "Browse & install mods", "Install mods through Vortex.", "2:29", "MxmZNONcSVU"),
    ("use-profiles", "Using Profiles in Vortex", "Learn how to use Vortex profiles.", "1:23", "tNfA0iZ7kgw"),
];

/// A ToDo item (`firststeps_dashlet/todos.tsx`).
#[derive(Debug, Clone, PartialEq)]
pub struct Todo {
    pub id: &'static str,
    pub icon: &'static str,
    pub priority: u32,
    pub text: String,
    pub value: Option<String>,
}

/// What the ToDo list needs to know.
pub struct TodoFacts {
    pub game: Option<String>,
    pub downloads: PathBuf,
    pub staging: Option<PathBuf>,
    pub discovery_running: bool,
}

/// The ToDo items to show, by priority, the dismissed ones left out.
pub fn todos(facts: &TodoFacts, dismissed: &std::collections::BTreeSet<String>, free: &dyn Fn(&std::path::Path) -> Option<u64>) -> Vec<Todo> {
    let low = |p: &std::path::Path| free(p).is_some_and(|f| f < interface::MIN_DISK_SPACE);
    let mut out = Vec::new();
    if facts.game.is_none() {
        out.push(Todo { id: "pick-game", icon: "gamepad-2", priority: 10, text: t("Select a game to manage"), value: None });
    }
    if low(&facts.downloads) {
        out.push(Todo {
            id: "download-location",
            icon: "settings",
            priority: 30,
            text: t("Downloads are on drive"),
            value: interface::volume_of(&facts.downloads),
        });
    }
    match &facts.staging {
        Some(s) if low(s) => out.push(Todo {
            id: "mod-location",
            icon: "settings",
            priority: 31,
            text: t("Mods are staged on drive"),
            value: Some(interface::volume_of(s).unwrap_or_else(|| t("<Invalid Drive>"))),
        }),
        _ => {}
    }
    out.push(Todo {
        id: "manual-scan",
        icon: if facts.discovery_running { "loader-circle" } else { "search" },
        priority: 40,
        text: if facts.discovery_running { t("Discovery running") } else { t("Scan for missing games") },
        value: None,
    });
    out.retain(|t| !dismissed.contains(t.id));
    out.sort_by_key(|t| t.priority);
    out
}

/// A tool's picture: its extracted icon, else the first letter of its name
/// (upstream's fallback).
pub fn tool_picture(icons: &BTreeMap<String, PathBuf>, id: &str, name: &str, size: f32) -> AnyElement {
    match icons.get(id) {
        Some(path) => img(path.clone()).size(px(size)).into_any_element(),
        None => div().child(name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default()).into_any_element(),
    }
}

fn dashlet_title(title: &str) -> String {
    match title {
        "ToDo List" => t("Let's get you set up"),
        "Onboarding" => t("Get Started"),
        "Changelog" => t("What's New"),
        "News" => t("Latest News"),
        "Latest Mods" => t("New Files"),
        "Go Premium" => String::new(),
        other => t(other),
    }
}

impl MainView {
    fn dashlet_visible(&self, def: &DashletDef, todos: &[Todo]) -> bool {
        let s = self.engine.snapshot();
        match def.title {
            "ToDo List" => !todos.is_empty(),
            "Go Premium" => s.user.as_ref().is_some_and(|u| !u.is_premium && !u.is_supporter),
            "Latest Mods" => s.game.is_some(),
            _ => true,
        }
    }

    fn change_interface(&mut self, f: impl FnOnce(&mut InterfaceSettings), cx: &mut Context<Self>) {
        let _ = self.engine.update_settings(|s| f(&mut s.interface));
        cx.notify();
    }

    /// Ask for a feed once per game (upstream refreshes when mounted).
    fn want_feed(&mut self, feed: Feed) -> FeedState {
        let key = feed.key();
        if self.shell.feeds_requested.insert(key.clone()) {
            self.engine.refresh_feed(feed);
        }
        self.engine.snapshot().feeds.get(&key).cloned().unwrap_or_default()
    }

    pub fn render_dashboard(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let editing = self.shell.dashboard_edit;
        let (settings, facts, running) = {
            let s = self.engine.snapshot();
            let game = s.game.as_ref().map(|g| g.id.clone());
            let facts = TodoFacts {
                game: game.clone(),
                downloads: self.engine.paths.downloads_base(),
                staging: game.as_ref().map(|g| self.engine.paths.staging(g)),
                discovery_running: s.discovery.is_some(),
            };
            let running: Vec<(String, String, usize, usize)> =
                s.installs.iter().filter(|i| i.stage.is_running()).map(|i| (i.slug.clone(), i.name.clone(), i.done_count(), i.members.len())).collect();
            (s.settings.interface.clone(), facts, running)
        };
        let mut todo_items = todos(&facts, &settings.dismissed_steps, &interface::free_space);
        // FNIS and BSA redirection (`bethesda_checks.rs`).
        todo_items.extend(self.check_todos().into_iter().filter(|t| !settings.dismissed_steps.contains(t.id)));
        todo_items.sort_by_key(|t| t.priority);

        let defs: Vec<&DashletDef> = DASHLETS.iter().filter(|d| settings.dashlet_enabled(d) && self.dashlet_visible(d, &todo_items)).collect();
        let ordered = interface::order(&defs, &settings.dashboard_layout);
        let sizes: Vec<(&'static str, u8, u8)> = ordered.iter().map(|d| {
            let (w, h) = settings.dashlet_size(d);
            (d.title, w, h)
        }).collect();
        let placed = interface::place(&sizes);
        let row_h = crate::theme::dashlet_height();
        let gap = 12.;
        let height = interface::rows(&placed) as f32 * row_h;
        let shown: Vec<&'static str> = ordered.iter().map(|d| d.title).collect();

        let mut grid = div().relative().w_full().h(px(height));
        for item in &placed {
            let def = DASHLETS.iter().find(|d| d.title == item.title).expect("placed from DASHLETS");
            let body = self.render_dashlet_body(item.title, &todo_items, cx);
            let shown = shown.clone();
            let title = item.title;
            let (w, h) = (item.width, item.height);
            let controls = editing.then(|| {
                let step = |id: &'static str, ic: &'static str, tip: &'static str| {
                    icon_button(SharedString::from(format!("dash-{id}-{title}")), ic, 22.)
                        .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(t(tip)).build(window, cx))
                };
                let (s1, s2) = (shown.clone(), shown);
                div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .child(step("earlier", "arrow-left", "Move earlier").nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.change_interface(|i| i.move_dashlet(&s1, title, true), cx)
                    })))
                    .child(step("later", "arrow-right", "Move later").nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.change_interface(|i| i.move_dashlet(&s2, title, false), cx)
                    })))
                    .child(step("narrower", "fold-horizontal", "Narrower").nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.change_interface(|i| i.set_dashlet_size(title, w.saturating_sub(1).max(1), h), cx)
                    })))
                    .child(step("wider", "unfold-horizontal", "Wider").nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.change_interface(|i| i.set_dashlet_size(title, w + 1, h), cx)
                    })))
                    .child(step("shorter", "fold-vertical", "Shorter").nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.change_interface(|i| i.set_dashlet_size(title, w, h.saturating_sub(1).max(1)), cx)
                    })))
                    .child(step("taller", "unfold-vertical", "Taller").nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.change_interface(|i| i.set_dashlet_size(title, w, h + 1), cx)
                    })))
                    .when(def.closable, |d| {
                        d.child(step("close", "x", "Remove").nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.change_interface(|i| i.set_dashlet_enabled(title, false), cx)
                        })))
                    })
            });
            let heading = dashlet_title(item.title);
            grid = grid.child(
                div()
                    .absolute()
                    .left(relative(item.x as f32 / interface::COLUMNS as f32))
                    .top(px(item.y as f32 * row_h))
                    .w(relative(item.width as f32 / interface::COLUMNS as f32))
                    .h(px(item.height as f32 * row_h))
                    .p(px(gap / 2.))
                    .child(
                        panel()
                            .id(SharedString::from(format!("dashlet-{}", item.title)))
                            .size_full()
                            .flex()
                            .flex_col()
                            .overflow_hidden()
                            .when(editing, |d| d.border_1().border_color(p.primary))
                            .when(!heading.is_empty() || editing, |d| {
                                d.child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .px_3()
                                        .pt_2()
                                        .flex_shrink_0()
                                        .child(div().text_size(px(14.)).font_weight(FontWeight::MEDIUM).text_color(p.text_strong).truncate().child(heading))
                                        .children(controls),
                                )
                            })
                            .child(div().flex_1().min_h_0().px_3().pb_2().pt_1().child(body)),
                    ),
            );
        }

        let installing = (!running.is_empty()).then(|| {
            panel().p_4().flex().flex_col().gap_2().child(crate::widgets::section_title(t("Installing now"))).children(running.into_iter().map(|(slug, name, done, total)| {
                div()
                    .id(SharedString::from(format!("dash-run-{slug}")))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .cursor_pointer()
                    .child(div().flex().flex_row().justify_between().text_size(px(12.)).child(name).child(format!("{done}/{total}")))
                    .child(crate::widgets::progress_bar(done as f32 / total.max(1) as f32, p.legacy_orange))
                    .nav().on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.selected_collection = Some(slug.clone());
                        this.go(Page::Collections, window, cx);
                    }))
            }))
        });

        let addable: Vec<&'static str> = DASHLETS.iter().filter(|d| d.closable && !settings.dashlet_enabled(d)).map(|d| d.title).collect();
        let edit_bar = editing.then(|| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_3()
                .p_3()
                .rounded(px(4.))
                .bg(p.surface_mid)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(div().text_size(px(14.)).font_weight(FontWeight::MEDIUM).child(t("Customize your dashboard")))
                        .child(div().text_size(px(12.)).text_color(p.text_subdued).child(t("Use the arrows on a dashlet to move and resize it"))),
                )
                .child(
                    div()
                        .relative()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .child(nav::button("dash-add").small().outline().icon(IconName::Plus).label(t("Add Dashlet")).disabled(addable.is_empty()).on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                this.shell.add_dashlet_open = !this.shell.add_dashlet_open;
                                cx.notify();
                            },
                        )))
                        .child(nav::button("dash-done").small().primary().label(t("Done")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.shell.dashboard_edit = false;
                            this.shell.add_dashlet_open = false;
                            cx.notify();
                        })))
                        .when(self.shell.add_dashlet_open && !addable.is_empty(), |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .top(px(32.))
                                    .right_0()
                                    .w(px(220.))
                                    .flex()
                                    .flex_col()
                                    .p_1()
                                    .rounded(px(4.))
                                    .bg(p.surface_high)
                                    .shadow_lg()
                                    .children(addable.iter().map(|title| {
                                        let title = *title;
                                        div()
                                            .id(SharedString::from(format!("dash-add-{title}")))
                                            .px_2()
                                            .py_1()
                                            .rounded(px(4.))
                                            .text_size(px(12.))
                                            .cursor_pointer()
                                            .hover(|s| s.bg(p.tint_mid))
                                            .child(t(title))
                                            .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                                this.shell.add_dashlet_open = false;
                                                this.change_interface(|i| i.set_dashlet_enabled(title, true), cx)
                                            }))
                                    })),
                            )
                        }),
                )
        });

        let customize = nav::button("dash-customize").small().ghost().icon(crate::widgets::icon("settings-2")).label(t("Customize your dashboard")).on_click(cx.listener(
            |this, _: &ClickEvent, _, cx| {
                this.shell.dashboard_edit = !this.shell.dashboard_edit;
                cx.notify();
            },
        ));
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(page_header("layout-dashboard", t("Dashboard"), t("Your games and mods at a glance."), customize))
            .child(
                page_body("dashboard-body")
                    .gap_3()
                    .children(edit_bar)
                    .children(installing)
                    .child(div().mx(px(-gap / 2.)).child(grid)),
            )
            .into_any_element()
    }

    fn render_dashlet_body(&mut self, title: &str, todo_items: &[Todo], cx: &mut Context<Self>) -> AnyElement {
        match title {
            "ToDo List" => self.render_todo(todo_items, cx),
            "Onboarding" => self.render_onboarding(cx),
            "Tools" => self.render_starter(cx),
            "Recently Managed" => self.render_recently_managed(cx),
            "Go Premium" => render_go_premium(),
            "Changelog" => self.render_changelog_dashlet(cx),
            "News" => {
                let domain = self.engine.game().map(|g| g.nexus_domain().to_string());
                self.render_rss(Feed::News(domain), "No News", cx)
            }
            "Latest Mods" => match self.engine.game() {
                Some(g) => self.render_rss(Feed::NewFiles(g.nexus_domain().to_string()), "No New Files", cx),
                None => div().into_any_element(),
            },
            _ => div().into_any_element(),
        }
    }

    fn render_todo(&mut self, items: &[Todo], cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        div()
            .id("todo-list")
            .size_full()
            .overflow_y_scroll().nav_scroll()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_2()
            .children(items.iter().map(|todo| {
                let id = todo.id;
                div()
                    .id(SharedString::from(format!("todo-{id}")))
                    .w(px(260.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .p_2()
                    .rounded(px(4.))
                    .bg(p.surface_mid)
                    .cursor_pointer()
                    .hover(|s| s.bg(p.surface_high))
                    .child(icon(todo.icon).with_size(px(20.)).text_color(p.primary))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(div().text_size(px(12.)).text_color(p.text_strong).child(todo.text.clone()))
                            .when_some(todo.value.clone(), |d, v| d.child(div().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(p.text_moderate).child(v))),
                    )
                    .child(
                        icon_button(SharedString::from(format!("todo-dismiss-{id}")), "x", 18.)
                            .tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new(t("Dismiss")).build(window, cx))
                            .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                this.change_interface(|i| {
                                    i.dismissed_steps.insert(id.to_string());
                                }, cx)
                            })),
                    )
                    .nav().on_click(cx.listener(move |this, _: &ClickEvent, window, cx| match id {
                        "pick-game" => this.go(Page::Games, window, cx),
                        "download-location" => {
                            this.settings_ui.tab = crate::pages::settings::SettingsTab::Downloads;
                            this.go(Page::Settings, window, cx)
                        }
                        "mod-location" => {
                            this.settings_ui.tab = crate::pages::settings::SettingsTab::Mods;
                            this.go(Page::Settings, window, cx)
                        }
                        "manual-scan" => this.open_scan_dialog(cx),
                        other => this.click_check_todo(other, cx),
                    }))
            }))
            .into_any_element()
    }

    fn render_onboarding(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let done = self.engine.snapshot().settings.interface.onboarding_done.clone();
        if STEPS.iter().all(|(id, ..)| done.contains(*id)) {
            let domain = self.engine.game().map(|g| g.nexus_domain().to_string());
            return div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .child(div().text_size(px(18.)).font_weight(FontWeight::MEDIUM).child(format!("\u{1F389} {}", t("Congratulations, you've made it!"))))
                .child(div().text_size(px(13.)).text_color(p.text_subdued).child(t("Now you are all set up to enjoy Vortex and start modding!")))
                .child(nav::button("onboarding-more").primary().small().label(t("Get more mods")).on_click(move |_, _, cx| {
                    cx.open_url(&format!("https://www.nexusmods.com/{}", domain.as_deref().unwrap_or("mods")))
                }))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_3()
                        .child(nav::button("onboarding-again").ghost().xsmall().label(t("Watch again")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.change_interface(|i| i.onboarding_done.clear(), cx)
                        })))
                        .child(nav::button("onboarding-hide").ghost().xsmall().label(t("Hide")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.change_interface(|i| i.set_dashlet_enabled("Onboarding", false), cx)
                        }))),
                )
                .into_any_element();
        }
        div()
            .id("onboarding")
            .size_full()
            .overflow_y_scroll().nav_scroll()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().text_size(px(12.)).text_color(p.text_subdued).child(t("Watch these videos to guide you on how to start modding your favorite games.")))
            .children(STEPS.iter().enumerate().map(|(n, (id, title, desc, length, video))| {
                let completed = done.contains(*id);
                let id = *id;
                let url = format!("https://www.youtube.com/watch?v={video}");
                div()
                    .id(SharedString::from(format!("onboarding-{id}")))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .p_2()
                    .rounded(px(4.))
                    .bg(p.surface_mid)
                    .cursor_pointer()
                    .hover(|s| s.bg(p.surface_high))
                    .child(
                        div()
                            .size(px(32.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(if completed { p.success_weak } else { p.surface_high })
                            .child(if completed { icon("check").with_size(px(16.)).into_any_element() } else { (n + 1).to_string().into_any_element() }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(t(title)))
                            .child(div().text_size(px(12.)).text_color(p.text_subdued).child(format!("{} \u{00B7} {length}", t(desc)))),
                    )
                    .child(
                        nav::button(SharedString::from(format!("onboarding-done-{id}")))
                            .xsmall()
                            .map(|b| if completed { b.ghost() } else { b.outline() })
                            .label(if completed { t("Completed") } else { t("Mark as complete") })
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                this.change_interface(
                                    |i| {
                                        if !i.onboarding_done.remove(id) {
                                            i.onboarding_done.insert(id.to_string());
                                        }
                                    },
                                    cx,
                                )
                            })),
                    )
                    .nav().on_click(move |_, _, cx| cx.open_url(&url))
            }))
            .into_any_element()
    }

    fn render_starter(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let (tools, icons, primary, has_game) = {
            let s = self.engine.snapshot();
            let tools: Vec<(String, String, bool)> = s.tools.iter().filter(|t| !t.hidden && t.found()).map(|t| (t.id.clone(), t.name.clone(), t.running)).collect();
            (tools, s.tool_icons.clone(), s.primary_tool.clone(), s.game.is_some())
        };
        if !has_game || tools.is_empty() {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.))
                .text_color(p.text_subdued)
                .child(t("When you are managing a game, supported tools will appear here"))
                .into_any_element();
        }
        div()
            .id("starter")
            .size_full()
            .overflow_y_scroll().nav_scroll()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_2()
            .children(tools.into_iter().map(|(id, name, running)| {
                let is_primary = primary.as_deref() == Some(id.as_str());
                let picture = tool_picture(&icons, &id, &name, 32.);
                let run = id.clone();
                div()
                    .id(SharedString::from(format!("starter-{id}")))
                    .w(px(92.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .p_2()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|s| s.bg(p.surface_mid))
                    .child(
                        div()
                            .relative()
                            .size(px(40.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(4.))
                            .bg(p.surface_high)
                            .text_size(px(18.))
                            .child(if running { icon("loader-circle").with_size(px(20.)).into_any_element() } else { picture })
                            .when(is_primary, |d| {
                                d.child(div().absolute().top(px(-4.)).right(px(-4.)).text_color(p.primary).child(icon("star").with_size(px(12.))))
                            }),
                    )
                    .child(div().w_full().text_size(px(11.)).text_center().truncate().child(name))
                    .when(!running, |d| {
                        d.nav().on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.launch(crate::pages::tools::LaunchTarget::Tool(run.clone()), window, cx)))
                    })
            }))
            .into_any_element()
    }

    fn render_recently_managed(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let active = self.engine.snapshot().game.as_ref().map(|g| g.id.clone());
        // Read again when the managed game changes, off the UI thread.
        if self.shell.recent.as_ref().is_none_or(|(for_game, _)| *for_game != active) {
            self.shell.recent = Some((active.clone(), Vec::new()));
            let paths = self.engine.paths.clone();
            let engine = self.engine.clone();
            let game = active.clone();
            cx.spawn(async move |this, cx| {
                let list = cx
                    .background_executor()
                    .spawn(async move {
                        interface::recently_managed(&paths, game.as_deref())
                            .into_iter()
                            .filter(|(id, _)| engine.locate_game(id).dir.is_some())
                            .map(|(id, _)| id)
                            .collect::<Vec<String>>()
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if let Some((for_game, recent)) = this.shell.recent.as_mut()
                        && *for_game == active
                    {
                        *recent = list;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        let recent = self.shell.recent.as_ref().map(|(_, r)| r.clone()).unwrap_or_default();
        if recent.is_empty() {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .text_color(p.text_subdued)
                .child(icon("gamepad-2").with_size(px(28.)))
                .child(div().text_size(px(12.)).child(t("You don't have any recently managed games")))
                .into_any_element();
        }
        let root = self.engine.paths.root.clone();
        div()
            .id("recent-games")
            .size_full()
            .overflow_y_scroll().nav_scroll()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_start()
            .content_start()
            .gap_2()
            .children(recent.into_iter().filter_map(|id| {
                let game = vortex_core::games::by_id(&id)?;
                let name = game.name().to_string();
                let picture = vortex_core::exe_icon::game_icon_path(&root, &id);
                let picture = if picture.is_file() { img(picture).size(px(36.)).into_any_element() } else { name.chars().next().unwrap_or('?').to_string().into_any_element() };
                Some(
                    div()
                        .id(SharedString::from(format!("recent-{id}")))
                        .w(px(120.))
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_1()
                        .p_2()
                        .rounded(px(4.))
                        .bg(p.surface_mid)
                        .cursor_pointer()
                        .hover(|s| s.bg(p.surface_high))
                        .child(div().size(px(44.)).flex().items_center().justify_center().rounded(px(4.)).bg(p.surface_high).text_size(px(20.)).child(picture))
                        .child(div().w_full().text_size(px(12.)).text_center().truncate().child(name.clone()))
                        .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(tr("Manage {{ game }}", &[("game", name.clone())])).build(window, cx))
                        .nav().on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.open_game(&id, true, window, cx))),
                )
            }))
            .into_any_element()
    }

    fn render_changelog_dashlet(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let state = self.want_feed(Feed::Changelog);
        if state.changelogs.is_empty() {
            return feed_placeholder(&state, "No changelogs found", Feed::Changelog, cx);
        }
        div()
            .id("changelog")
            .size_full()
            .overflow_y_scroll().nav_scroll()
            .flex()
            .flex_col()
            .gap_3()
            .children(state.changelogs.into_iter().map(|c| {
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).text_color(p.text_strong).child(tr("Version {{ version }}", &[("version", c.version.clone())])))
                    .child(div().text_size(px(12.)).text_color(p.text_moderate).child(plain_markdown(&c.text)))
            }))
            .into_any_element()
    }

    fn render_rss(&mut self, feed: Feed, empty: &'static str, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let state = self.want_feed(feed.clone());
        if state.items.is_empty() {
            return feed_placeholder(&state, empty, feed, cx);
        }
        let refresh = feed.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div().flex().flex_row().justify_end().child(
                    icon_button(SharedString::from(format!("feed-refresh-{}", feed.key())), "refresh-cw", 20.)
                        .tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new(t("Refresh")).build(window, cx))
                        .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.engine.refresh_feed(refresh.clone());
                            cx.notify();
                        })),
                ),
            )
            .child(
                div()
                    .id(SharedString::from(format!("feed-{}", feed.key())))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll().nav_scroll()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .children(state.items.into_iter().enumerate().map(|(i, item)| {
                        let link = item.link.clone();
                        let extras: Vec<String> = [
                            item.comments.as_ref().map(|c| tr("{{ count }} comments", &[("count", c.clone())])),
                            item.endorsements.as_ref().map(|e| tr("{{ count }} endorsements", &[("count", e.clone())])),
                            item.downloads.as_ref().map(|d| tr("{{ count }} downloads", &[("count", d.clone())])),
                        ]
                        .into_iter()
                        .flatten()
                        .collect();
                        div()
                            .id(SharedString::from(format!("feed-item-{i}")))
                            .flex()
                            .flex_col()
                            .gap_1()
                            .p_1()
                            .rounded(px(4.))
                            .cursor_pointer()
                            .hover(|s| s.bg(p.surface_mid))
                            .when_some(item.image.clone(), |d, path| d.child(img(path).w_full().h(px(90.)).object_fit(ObjectFit::Cover).rounded(px(4.))))
                            .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).text_color(p.text_strong).child(item.title.clone()))
                            .child(div().text_size(px(12.)).text_color(p.text_subdued).child(item.summary.clone()))
                            .when(!extras.is_empty(), |d| d.child(div().text_size(px(11.)).text_color(p.text_weak).child(extras.join(" \u{00B7} "))))
                            .nav().on_click(move |_, _, cx| cx.open_url(&link))
                    })),
            )
            .into_any_element()
    }
}

/// Loading, the error, or the empty text with "*crickets chirp*" (upstream's RSS dashlet).
fn feed_placeholder(state: &FeedState, empty: &'static str, feed: Feed, cx: &mut Context<MainView>) -> AnyElement {
    let p = palette();
    let (text, sub) = if state.loading {
        (t("Loading..."), None)
    } else if state.error.is_some() {
        (t("No messages received"), state.error.clone())
    } else {
        (t(empty), Some(t("*crickets chirp*")))
    };
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_1()
        .text_color(p.text_subdued)
        .child(div().text_size(px(13.)).child(text))
        .when_some(sub, |d, s| d.child(div().text_size(px(11.)).text_color(p.text_weak).text_center().child(s)))
        .when(!state.loading, |d| {
            d.child(
                icon_button(SharedString::from(format!("feed-retry-{}", feed.key())), "refresh-cw", 20.)
                    .tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new(t("Refresh")).build(window, cx))
                    .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.engine.refresh_feed(feed.clone());
                        cx.notify();
                    })),
            )
        })
        .into_any_element()
}

fn render_go_premium() -> AnyElement {
    let p = palette();
    div()
        .size_full()
        .flex()
        .flex_col()
        .justify_center()
        .gap_2()
        .child(icon("crown").with_size(px(28.)).text_color(p.premium))
        .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(t("Get fast downloads with premium")))
        .child(div().text_size(px(12.)).text_color(p.text_subdued).child(t("Upgrade to unlock uncapped download speeds, auto-install collections and no ads.")))
        .child(
            nav::button("go-premium")
                .small()
                .bg(p.premium)
                .label(t("Go Premium"))
                .on_click(|_, _, cx| cx.open_url("https://users.nexusmods.com/account/billing/premium")),
        )
        .into_any_element()
}

/// Release notes as plain text: headings and list markers kept readable.
fn plain_markdown(text: &str) -> String {
    let link = regex::Regex::new(r"\[([^\]]*)\]\([^)]*\)").expect("valid regex");
    text.lines()
        .map(|l| {
            let l = l.trim_end();
            let l = l.trim_start_matches('#').trim_start();
            let l = l.strip_prefix("* ").or_else(|| l.strip_prefix("- ")).map(|r| format!("\u{2022} {r}")).unwrap_or_else(|| l.to_string());
            link.replace_all(&l.replace("**", ""), "$1").to_string()
        })
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui_kit's glob brings its own `test` attribute.
    use std::path::PathBuf;

    use vortex_core::interface::{self, DashletDef};

    use super::{DASHLETS, Todo, TodoFacts, plain_markdown, todos};

    #[test]
    fn todo_items_follow_upstream() {
        let facts = TodoFacts { game: None, downloads: PathBuf::from(r"D:\dl"), staging: None, discovery_running: false };
        let plenty = |_: &std::path::Path| Some(interface::MIN_DISK_SPACE * 2);
        let ids = |v: Vec<Todo>| v.into_iter().map(|t| t.id).collect::<Vec<_>>();
        assert_eq!(ids(todos(&facts, &Default::default(), &plenty)), ["pick-game", "manual-scan"]);
        let little = |_: &std::path::Path| Some(1);
        let facts = TodoFacts { game: Some("skyrimse".into()), staging: Some(PathBuf::from(r"E:\mods")), discovery_running: true, ..facts };
        let items = todos(&facts, &Default::default(), &little);
        assert_eq!(ids(items.clone()), ["download-location", "mod-location", "manual-scan"]);
        assert_eq!(items[2].text, "Discovery running");
        let dismissed = ["download-location".to_string()].into_iter().collect();
        assert_eq!(ids(todos(&facts, &dismissed, &little)), ["mod-location", "manual-scan"]);
    }

    #[test]
    fn dashlets_are_upstreams() {
        assert_eq!(DASHLETS.len(), 8);
        assert!(DASHLETS.iter().filter(|d| !d.closable).all(|d| d.title == "Tools" || d.title == "Go Premium"));
        let defs: Vec<&DashletDef> = DASHLETS.iter().collect();
        let order: Vec<&str> = interface::order(&defs, &[]).iter().map(|d| d.title).collect();
        assert_eq!(&order[..3], ["ToDo List", "Onboarding", "Tools"]);
        assert_eq!(plain_markdown("## Fixed\n- a [link](http://x) **bold**\n"), "Fixed\n\u{2022} a link bold");
    }
}
