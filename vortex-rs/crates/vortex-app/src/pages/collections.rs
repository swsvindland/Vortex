//! Collections: tile list and the collection detail page with install progress.

use std::ops::Range;
use std::sync::atomic::Ordering;

use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::input::Input;
use gpui_kit::component::{Disableable as _, IconName, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::engine::{CollectionInstall, InstallStage, MemberStatus, MemberView};
use vortex_core::progress::{RemovalProgress, RemovalStep};

use crate::app::MainView;
use crate::i18n::{t, tr};
use crate::nav::{self, Nav as _};
use crate::pages::collection_dialogs::MemberFilter;
use crate::pages::{page_body, page_header};
use crate::theme::palette;
use crate::widgets::{empty_state, icon, panel, pill, progress_bar, th};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Tab {
    #[default]
    Mods,
    Instructions,
}

/// One tile on the list page.
struct TileInfo {
    slug: String,
    name: String,
    author: String,
    revision: u32,
    mods: usize,
    status: (&'static str, Hsla),
    progress: Option<f32>,
}

const MEMBER_ROW_H: f32 = 36.;

/// It needs the user: installing it failed, or it has to be downloaded by hand.
fn is_failed(m: &MemberView) -> bool {
    matches!(m.status, MemberStatus::Failed | MemberStatus::Manual)
}

/// A collection's tile: colored by its slug, initials, status and revision
/// pills, name and author. Size it with `.w()`/`.h()`.
pub(crate) fn tile_art(slug: &str, name: &str, author: &str, revision: u32, mods: usize, status: Option<(&str, Hsla)>) -> Div {
    let p = palette();
    let initials: String = name.split_whitespace().filter_map(|w| w.chars().next()).take(2).collect::<String>().to_uppercase();
    let hue = (slug.bytes().fold(0u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32)) % 360) as f32 / 360.;
    div()
        .relative()
        .rounded(px(8.))
        .overflow_hidden()
        .bg(hsla(hue, 0.35, 0.25, 1.))
        .shadow_md()
        .child(
            div()
                .absolute()
                .top(relative(0.2))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .text_size(px(56.))
                .font_weight(FontWeight::BOLD)
                .text_color(hsla(0., 0., 1., 0.25))
                .child(initials),
        )
        .child(
            div()
                .absolute()
                .bottom_0()
                .left_0()
                .right_0()
                .p_3()
                .flex()
                .flex_col()
                .gap_1()
                .bg(linear_gradient(180., linear_color_stop(hsla(0., 0., 0., 0.), 0.), linear_color_stop(hsla(0., 0., 0., 0.9), 0.6)))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_1()
                        .when_some(status, |d, (label, color)| d.child(pill(t(label), color, p.text_strong)))
                        .child(pill(tr("Rev {{revision}}", &[("revision", revision.to_string())]), p.panel_dark, p.text_moderate)),
                )
                .child(div().text_size(px(14.)).font_weight(FontWeight::BOLD).line_clamp(2).child(name.to_string()))
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(p.text_disabled)
                        .child(tr("BY {{author}} · {{mods}} MODS", &[("author", author.to_uppercase()), ("mods", mods.to_string())])),
                ),
        )
}

impl MainView {
    pub fn render_collections(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if let Some(id) = self.workshop.editing.clone().filter(|_| self.workshop.shown && self.selected_collection.is_none()) {
            if let Some(page) = self.render_workshop_edit(&id, window, cx) {
                return page;
            }
            self.workshop.editing = None;
        }
        if let Some(slug) = self.selected_collection.clone() {
            let exists = {
                let s = self.engine.snapshot();
                s.installs.iter().any(|i| i.slug == slug) || s.game_state.collections.contains_key(&slug)
            };
            if exists {
                return self.render_collection_detail(&slug, window, cx);
            }
            self.selected_collection = None;
        }
        let p = palette();
        let tiles = self.collection_tiles();
        let removal = self.engine.snapshot().removal.clone();
        let removal = removal.map(|r| panel().p_4().child(self.render_removal_progress(&r)));
        let logged_in = self.engine.snapshot().user.is_some();

        // Upstream adds collections from the website only; pasting a link is
        // this port's addition. Either way the collection is downloaded, then
        // the "collection added" dialog asks for the profile.
        let add_panel = panel()
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().text_size(px(14.)).font_weight(FontWeight::MEDIUM).child(t("Add a collection")))
            .child(div().text_size(px(12.)).text_color(p.text_subdued).child(
                t("Paste a collection link from nexusmods.com. With link handling turned on (Settings), the website's \"Add to Vortex\" button works too. Once it is downloaded you choose the profile it installs into."),
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().child(nav::text_field(Input::new(&self.collection_url).cleanable(true))))
                    .child(
                        nav::button("add-collection")
                            .primary()
                            .icon(IconName::Plus)
                            .label(t("Add"))
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.add_collection_from_input(window, cx))),
                    ),
            )
            .when(!logged_in, |d| d.child(div().text_size(px(12.)).text_color(p.warning).child(t("Log in to Nexus Mods first (top right)."))));

        let grid = if tiles.is_empty() {
            div()
                .h(px(260.))
                .child(empty_state("library", t("No collections yet"), t("Collections you add show up here, with their install progress.")))
        } else {
            let mut grid = div().flex().flex_row().flex_wrap().gap_3();
            for t in tiles {
                grid = grid.child(self.render_tile(t, cx));
            }
            grid
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(page_header(
                "library",
                "Collections",
                "Curated mod lists from Nexus Mods, installed in one go.",
                nav::button("browse-collections")
                    .ghost()
                    .small()
                    .icon(IconName::ExternalLink)
                    .label(t("Browse collections"))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        let domain = this.engine.game().map(|g| g.nexus_domain().to_string()).unwrap_or_default();
                        cx.open_url(&format!("https://next.nexusmods.com/{domain}/collections"));
                    })),
            ))
            .child(self.collection_tabs(cx))
            .child(if self.workshop.shown {
                self.render_workshop(cx)
            } else {
                page_body("collections-body").children(removal).child(add_panel).child(grid).into_any_element()
            })
            .into_any_element()
    }

    fn collection_tiles(&self) -> Vec<TileInfo> {
        let p = palette();
        let s = self.engine.snapshot();
        let mut tiles: Vec<TileInfo> = Vec::new();
        let removing = s.removal.as_ref().map(|r| r.slug.as_str());
        for i in s.installs.iter().rev() {
            let done = i.done_count();
            let total = i.members.len().max(1);
            let status = match i.stage {
                InstallStage::Added => ("Not installed", p.status_disabled),
                InstallStage::Done if i.count(MemberStatus::Failed) + i.count(MemberStatus::Manual) > 0 => ("Incomplete", p.danger_weak),
                InstallStage::Done => ("Enabled", p.success_weak),
                InstallStage::Failed => ("Failed", p.danger_weak),
                InstallStage::Cancelled => ("Cancelled", p.status_disabled),
                _ if i.cancelling() => ("Cancelling", p.status_disabled),
                _ if i.paused.is_some() => ("Paused", p.danger_weak),
                _ => ("Installing", p.info_weak),
            };
            let status = if removing == Some(i.slug.as_str()) { ("Removing", p.danger_weak) } else { status };
            tiles.push(TileInfo {
                slug: i.slug.clone(),
                name: i.name.clone(),
                author: i.author.clone(),
                revision: i.revision,
                mods: i.members.iter().filter(|m| !m.optional).count(),
                status,
                progress: i.stage.is_running().then_some(done as f32 / total as f32),
            });
        }
        for c in s.game_state.collections.values() {
            if tiles.iter().any(|t| t.slug == c.slug) {
                continue;
            }
            let status = match () {
                () if removing == Some(c.slug.as_str()) => ("Removing", p.danger_weak),
                () if c.completed_at.is_none() || !c.failed.is_empty() => ("Incomplete", p.danger_weak),
                () => ("Enabled", p.success_weak),
            };
            tiles.push(TileInfo {
                slug: c.slug.clone(),
                name: c.name.clone(),
                author: c.author.clone().unwrap_or_default(),
                revision: c.revision,
                mods: c.required,
                status,
                progress: None,
            });
        }
        tiles
    }

    fn render_tile(&self, t: TileInfo, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let slug = t.slug.clone();
        div()
            .id(SharedString::from(format!("tile-{}", t.slug)))
            .rounded(px(8.))
            .cursor_pointer()
            .hover(|s| s.border_2().border_color(p.legacy_orange))
            .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.selected_collection = Some(slug.clone());
                this.member_filter = MemberFilter::All;
                cx.notify();
            }))
            .child(
                tile_art(&t.slug, &t.name, &t.author, t.revision, t.mods, Some((t.status.0, t.status.1)))
                    .w(px(230.))
                    .h(px(288.))
                    .when_some(t.progress, |d, f| d.child(div().absolute().bottom_0().left_0().right_0().child(progress_bar(f, p.legacy_orange)))),
            )
            .into_any_element()
    }

    fn render_collection_detail(&mut self, slug: &str, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let (install, entry) = {
            let s = self.engine.snapshot();
            (s.installs.iter().find(|i| i.slug == slug).cloned(), s.game_state.collections.get(slug).cloned())
        };
        let name = install.as_ref().map(|i| i.name.clone()).or(entry.as_ref().map(|e| e.name.clone())).unwrap_or_else(|| slug.to_string());
        let author = install.as_ref().map(|i| i.author.clone()).or(entry.as_ref().and_then(|e| e.author.clone())).unwrap_or_default();
        let revision = install.as_ref().map(|i| i.revision).or(entry.as_ref().map(|e| e.revision)).unwrap_or(0);
        let domain = self.engine.game().map(|g| g.nexus_domain().to_string()).unwrap_or_default();
        let page_url = format!("https://next.nexusmods.com/{domain}/collections/{slug}");
        let slug_owned = slug.to_string();

        // Members: live view from the running/finished install, else the installed mods.
        let members: Vec<MemberView> = match &install {
            Some(i) if !i.members.is_empty() => i.members.clone(),
            _ => {
                // Instructions the curator gave, from the collection's manifest.
                let instructions = self.mod_instructions(slug);
                let s = self.engine.snapshot();
                let mut v: Vec<MemberView> = s
                    .game_state
                    .mods
                    .values()
                    .filter(|m| m.collection.as_deref() == Some(slug))
                    .map(|m| MemberView {
                        name: m.name.clone(),
                        version: m.version.clone().unwrap_or_default(),
                        phase: 0,
                        optional: false,
                        source: if m.nexus.is_some() { "Nexus Mods" } else { "Bundled" },
                        status: MemberStatus::Installed,
                        message: if m.enabled { m.partly_usable().map(String::from) } else { Some(t("Disabled")) },
                        size: m.archive_size,
                        progress: None,
                        mod_id: Some(m.id.clone()),
                        reused: None,
                        instructions: instructions.iter().find(|(n, _)| n.eq_ignore_ascii_case(&m.name)).map(|(_, t)| t.clone()),
                    })
                    .collect();
                // What could not be installed, and why.
                let failures = entry.iter().flat_map(|e| &e.failures);
                let failures = failures.map(|f| (f, if f.manual { MemberStatus::Manual } else { MemberStatus::Failed }));
                let unusable = entry.iter().flat_map(|e| &e.unusable).map(|f| (f, MemberStatus::Unusable));
                v.extend(failures.chain(unusable).map(|(f, status)| MemberView {
                    name: f.name.clone(),
                    version: f.version.clone(),
                    phase: 0,
                    optional: f.optional,
                    source: "",
                    status,
                    message: Some(f.reason.clone()),
                    size: None,
                    progress: None,
                    mod_id: None,
                    reused: None,
                    instructions: None,
                }));
                v.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
                v
            }
        };
        let total_members = members.len();
        let failed = members.iter().filter(|m| is_failed(m)).count();
        let filter = self.member_filter;
        self.detail_members = members
            .into_iter()
            .filter(|m| match filter {
                MemberFilter::All => true,
                MemberFilter::Failed => is_failed(m),
                MemberFilter::Optional => m.optional,
            })
            .collect();

        let stage = install.as_ref().map(|i| i.stage);
        let running = stage.is_some_and(|s| s.is_running());
        let cancelling = install.as_ref().is_some_and(|i| i.cancelling());
        let removal = self.engine.snapshot().removal.clone().filter(|r| r.slug == slug);
        // Unfinished: stopped this session, or (after a restart) recorded as incomplete.
        let resumable = removal.is_none()
            && match stage {
                Some(s) => matches!(s, InstallStage::Failed | InstallStage::Cancelled) || (s == InstallStage::Done && failed > 0),
                None => entry.as_ref().is_some_and(|e| e.completed_at.is_none() || !e.failed.is_empty() || !e.failures.is_empty()),
            };
        // It went through, and only mods that failed are left to do.
        let retry = failed > 0 && entry.as_ref().is_some_and(|e| e.completed_at.is_some());
        let resume_profile = {
            let s = self.engine.snapshot();
            install
                .as_ref()
                .and_then(|i| i.profile.clone())
                .filter(|id| s.game_state.profiles.contains_key(id))
                .or_else(|| {
                    s.game_state
                        .profiles
                        .values()
                        .filter(|p| p.collection.as_deref() == Some(slug))
                        .max_by_key(|p| p.last_activated)
                        .map(|p| p.id.clone())
                })
                .unwrap_or_else(|| s.game_state.active_profile.clone())
        };
        let manage = match removal {
            Some(_) => div(),
            None => self.collection_manage_actions(slug, running, cx),
        };
        let actions = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .justify_end()
            .gap_1()
            .child(nav::button("collection-web").ghost().small().icon(IconName::ExternalLink).label(t("View on Nexus Mods")).on_click(move |_, _, cx| cx.open_url(&page_url)))
            .child(manage)
            .when(running, |d| {
                let label = if cancelling { t("Cancelling…") } else { t("Cancel") };
                d.child(nav::button("collection-cancel").ghost().small().icon(IconName::Close).label(label).disabled(cancelling).on_click(cx.listener({
                    let slug = slug_owned.clone();
                    move |this, _: &ClickEvent, _, cx| {
                        this.engine.cancel_collection_install(&slug);
                        cx.notify();
                    }
                })))
            })
            .when(stage == Some(InstallStage::Added), |d| {
                d.child(nav::button("collection-install").primary().small().icon(IconName::ArrowDown).label(t("Install")).on_click(cx.listener({
                    let slug = slug_owned.clone();
                    move |this, _: &ClickEvent, window, cx| this.open_collection_query(&slug, window, cx)
                })))
            })
            .when(resumable, |d| {
                let label = if retry { t("Retry failed mods") } else { t("Resume install") };
                d.child(nav::button("collection-resume").primary().small().icon(IconName::RefreshCw).label(label).on_click(cx.listener({
                    let slug = slug_owned.clone();
                    move |this, _: &ClickEvent, _, cx| {
                        // Back into the profile it was going into, without switching.
                        this.engine.begin_collection_install(slug.clone(), resume_profile.clone(), false, false);
                        this.member_filter = MemberFilter::All;
                        cx.notify();
                    }
                })))
            });

        let back = div()
            .id("collections-back")
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_6()
            .pt_3()
            .text_size(px(12.))
            .text_color(p.primary)
            .cursor_pointer()
            .hover(|s| s.text_color(p.primary_hover))
            .child(icon("chevron-left").with_size(px(14.)))
            .child(t("View All Collections"))
            .nav().on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.selected_collection = None;
                cx.notify();
            }));

        let mod_instructions = if self.collection_tab == Tab::Instructions { self.mod_instructions(slug) } else { Vec::new() };
        let mod_instructions = (!mod_instructions.is_empty()).then(|| self.render_mod_instructions(slug, mod_instructions, cx));
        let progress = match &removal {
            Some(r) => Some(div().px_6().py_4().border_b_1().border_color(p.stroke_weak).child(self.render_removal_progress(r)).into_any_element()),
            None => install
                .as_ref()
                .filter(|i| i.stage != InstallStage::Added)
                .map(|i| self.render_progress_strip(i, cx).into_any_element())
                // Not installed since the app started: only what failed then.
                .or_else(|| {
                    (failed > 0)
                        .then(|| div().px_6().py_3().border_b_1().border_color(p.stroke_weak).child(self.render_failed_link(failed, cx)).into_any_element())
                }),
        };
        let filter_bar = (filter != MemberFilter::All).then(|| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_6()
                .py_2()
                .text_size(px(12.))
                .text_color(p.text_subdued)
                .child(tr("Showing {{shown}} of {{total}} mods: {{kind}}", &[("shown", self.detail_members.len().to_string()), ("total", total_members.to_string()), ("kind", if filter == MemberFilter::Failed { t("failed") } else { t("optional") })]))
                .child(
                    div()
                        .id("member-filter-clear")
                        .text_color(p.primary)
                        .cursor_pointer()
                        .hover(|s| s.text_color(p.primary_hover))
                        .child(t("Show all"))
                        .nav().on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.member_filter = MemberFilter::All;
                            cx.notify();
                        })),
                )
        });
        let instructions = install.as_ref().and_then(|i| i.instructions.clone());
        let tab = self.collection_tab;
        let tabs = div()
            .flex()
            .flex_row()
            .gap_4()
            .px_6()
            .border_b_1()
            .border_color(p.stroke_weak)
            .children([(Tab::Mods, tr("Mods ({{count}})", &[("count", self.detail_members.len().to_string())])), (Tab::Instructions, t("Instructions"))].into_iter().map(|(t, label)| {
                let active = tab == t;
                div()
                    .id(SharedString::from(format!("tab-{label}")))
                    .py_2()
                    .text_size(px(13.))
                    .cursor_pointer()
                    .text_color(if active { p.text_strong } else { p.text_subdued })
                    .when(active, |d| d.border_b_2().border_color(p.primary))
                    .hover(|s| s.text_color(p.text_strong))
                    .child(label)
                    .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.collection_tab = t;
                        cx.notify();
                    }))
            }));

        let body: AnyElement = match tab {
            Tab::Instructions => div()
                .id("instructions")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll().nav_scroll()
                .p_6()
                .text_size(px(13.))
                .text_color(p.text_moderate)
                .flex()
                .flex_col()
                .gap_4()
                .child(instructions.unwrap_or_else(|| t("This collection has no install instructions.")))
                .children(mod_instructions)
                .into_any_element(),
            // The reasons are long: each gets the room it needs.
            Tab::Mods if filter == MemberFilter::Failed => self.render_failed_members().into_any_element(),
            Tab::Mods => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .h(px(32.))
                        .px_6()
                        .gap_3()
                        .border_b_1()
                        .border_color(p.stroke_weak)
                        .child(th(t("Status")).w(px(150.)).flex_none())
                        .child(th(t("Required")).w(px(70.)).flex_none())
                        .child(th(t("Name")).flex_1().min_w_0())
                        .child(th(t("Version")).w(px(100.)).flex_none())
                        .child(th(t("Source")).w(px(90.)).flex_none())
                        .child(th(t("Phase")).w(px(50.)).flex_none())
                        .child(th(t("Details")).w(px(260.)).flex_none()),
                )
                .child(
                    div().flex_1().min_h_0().child(
                        nav::list(uniform_list(
                            "members",
                            self.detail_members.len(),
                            cx.processor(|this, range: Range<usize>, _window, cx| this.render_member_rows(range, cx)),
                        )
                        .track_scroll(&self.members_scroll)
                        .size_full()),
                    ),
                )
                .into_any_element(),
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(back)
            .child(page_header("library", name, tr("By {{author}} · revision {{revision}}", &[("author", author.to_string()), ("revision", revision.to_string())]), actions))
            .when_some(progress, |d, pr| d.child(pr))
            .child(tabs)
            .when_some(filter_bar.filter(|_| tab == Tab::Mods), |d, bar| d.child(bar))
            .child(body)
            .into_any_element()
    }

    /// "N mods need attention": shows those mods, with what went wrong.
    fn render_failed_link(&self, failed: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let p = palette();
        let text = tr("{{count}} mod needs attention", &[("count", failed.to_string())]);
        let showing = self.member_filter == MemberFilter::Failed && self.collection_tab == Tab::Mods;
        div().flex().child(
            div()
                .id("collection-failed")
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .text_size(px(13.))
                .text_color(p.warning)
                .child(icon("triangle-alert").with_size(px(14.)))
                .child(text)
                .when(!showing, |d| {
                    d.cursor_pointer()
                        .underline()
                        .hover(|s| s.text_color(p.text_strong))
                        .child(icon("chevron-right").with_size(px(14.)))
                        .nav().on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.member_filter = MemberFilter::Failed;
                            this.collection_tab = Tab::Mods;
                            cx.notify();
                        }))
                }),
        )
    }

    /// The mods that could not be installed, with the whole reason for each.
    fn render_failed_members(&self) -> impl IntoElement + use<> {
        let p = palette();
        let rows = self.detail_members.iter().enumerate().map(|(ix, m)| {
            let (ic, color) = if m.status == MemberStatus::Manual { ("hand", p.warning) } else { ("triangle-alert", p.danger) };
            div()
                .id(("failed-member", ix))
                .w_full()
                .flex()
                .flex_row()
                .gap_3()
                .px_6()
                .py_3()
                .border_b_1()
                .border_color(p.stroke_weak)
                .child(div().pt(px(1.)).text_color(color).child(icon(ic).with_size(px(16.))))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(div().min_w_0().truncate().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(m.name.clone()))
                                .child(div().flex_none().text_size(px(12.)).text_color(p.text_subdued).child(m.version.clone()))
                                .when(m.optional, |d| d.child(pill(t("Optional"), p.surface_high, p.text_moderate))),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(p.text_moderate)
                                .child(m.message.clone().filter(|t| !t.is_empty()).unwrap_or_else(|| t("The reason is in the log."))),
                        ),
                )
        });
        div()
            .id("failed-members")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll().nav_scroll()
            .children(rows)
            .when(self.detail_members.is_empty(), |d| d.child(empty_state("circle-check", t("No mods failed"), t("Every mod of this collection is in order."))))
    }

    /// How far the removal of a collection is.
    fn render_removal_progress(&self, r: &RemovalProgress) -> impl IntoElement + use<> {
        let p = palette();
        let work = match r.step {
            RemovalStep::Undeploying => self.engine.snapshot().deploy_progress.clone(),
            _ => Some(r.work.clone()),
        };
        let (done, total) = work.map(|w| w.counts()).unwrap_or_default();
        let steps = RemovalStep::ALL.len();
        let fraction = if total > 0 { done as f32 / total as f32 } else { 0. };
        let doing = match r.step {
            // The files are out; the load order and the game's own steps follow.
            RemovalStep::Undeploying if total > 0 && done >= total => t("Updating the load order"),
            step => t(step.label()),
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .child(div().size(px(8.)).flex_none().rounded_full().bg(p.info))
                    .child(div().min_w_0().truncate().text_size(px(14.)).font_weight(FontWeight::MEDIUM).child(tr("Removing {{name}}", &[("name", r.name.to_string())])))
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(12.))
                            .text_color(p.text_subdued)
                            .child(tr("{{time}} elapsed", &[("time", crate::fmt::duration(r.started.elapsed()))])),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .text_size(px(12.))
                    .child(div().text_color(p.text_moderate).child(tr("Step {{step}} of {{steps}}: {{doing}}", &[("step", r.step.number().to_string()), ("steps", steps.to_string()), ("doing", doing)])))
                    .child(div().text_color(p.text_subdued).child(if total > 0 { tr("{{ pos }} of {{ total }}", &[("pos", done.to_string()), ("total", total.to_string())]) } else { String::new() })),
            )
            .child(progress_bar(((r.step.number() - 1) as f32 + fraction.min(1.)) / steps as f32, p.legacy_orange))
    }

    fn render_progress_strip(&self, i: &CollectionInstall, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let p = palette();
        let s = self.engine.snapshot();
        let (mut received, mut total) = (0u64, 0u64);
        let mut downloading = 0;
        for d in s.active_downloads.iter().filter(|d| d.collection.as_deref() == Some(i.slug.as_str())) {
            received += d.progress.received.load(Ordering::Relaxed);
            total += d.progress.total.load(Ordering::Relaxed);
            downloading += 1;
        }
        drop(s);
        let wanted: Vec<&MemberView> =
            i.members.iter().filter(|m| !matches!(m.status, MemberStatus::Skipped | MemberStatus::Unusable)).collect();
        let n = wanted.len().max(1);
        let downloaded = wanted.iter().filter(|m| !matches!(m.status, MemberStatus::Pending | MemberStatus::Downloading)).count();
        let installed = wanted.iter().filter(|m| m.status == MemberStatus::Installed).count();
        let failed = wanted.iter().filter(|m| matches!(m.status, MemberStatus::Failed | MemberStatus::Manual)).count();
        let reused = wanted.iter().filter(|m| m.reused.is_some()).count();
        let installing: Vec<&str> = wanted.iter().filter(|m| m.status == MemberStatus::Installing).map(|m| m.name.as_str()).take(3).collect();
        let elapsed = i.elapsed.unwrap_or_else(|| i.started.elapsed());

        let stage_color = match i.stage {
            InstallStage::Done if failed == 0 => p.success,
            InstallStage::Done | InstallStage::Failed => p.danger,
            InstallStage::Cancelled => p.text_subdued,
            _ if i.paused.is_some() => p.warning,
            _ => p.info,
        };
        let paused = i.paused.as_ref().filter(|_| !i.cancelling()).map(|volume| {
            let slug = i.slug.clone();
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .p_3()
                .rounded(px(4.))
                .bg(p.surface_low)
                .border_1()
                .border_color(p.warning)
                .child(div().flex_none().text_color(p.warning).child(icon("triangle-alert").with_size(px(16.))))
                .child(div().flex_1().min_w_0().text_size(px(13.)).child(tr("There is not enough space on {{volume}}. Free up some space, then click Resume: the install goes on where it stopped.", &[("volume", volume.to_string())])))
                .child(nav::button("collection-continue").primary().small().label(t("Resume")).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        this.engine.continue_collection_install(&slug);
                        cx.notify();
                    },
                )))
        });

        div()
            .flex()
            .flex_col()
            .gap_3()
            .px_6()
            .py_4()
            .border_b_1()
            .border_color(p.stroke_weak)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .child(div().size(px(8.)).rounded_full().bg(stage_color))
                    .child(div().text_size(px(14.)).font_weight(FontWeight::MEDIUM).child(i.status_label()))
                    .when_some(i.current_phase.filter(|_| i.stage.is_running()), |d, ph| {
                        d.child(div().text_size(px(12.)).text_color(p.text_subdued).child(tr("Phase {{phase}}", &[("phase", ph.to_string())])))
                    })
                    .child(div().flex_1())
                    .child(div().text_size(px(12.)).text_color(p.text_subdued).child({
                        let time = tr("{{time}} elapsed", &[("time", crate::fmt::duration(elapsed))]);
                        match reused {
                            0 => time,
                            n => format!("{time} · {}", tr("{{count}} reused, not downloaded", &[("count", n.to_string())])),
                        }
                    })),
            )
            .children(paused)
            .when_some(i.error.clone(), |d, e| d.child(div().text_size(px(12.)).text_color(p.danger).child(e)))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_6()
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .justify_between()
                                    .text_size(px(12.))
                                    .child(div().text_color(p.text_moderate).child(tr("Downloading {{done}}/{{total}}", &[("done", downloaded.to_string()), ("total", n.to_string())])))
                                    .child(div().text_color(p.text_subdued).child(if downloading > 0 {
                                        tr("{{count}} active · {{received}} / {{total}} · {{speed}}", &[("count", downloading.to_string()), ("received", crate::fmt::bytes(received)), ("total", crate::fmt::bytes(total)), ("speed", crate::fmt::speed(self.speed_now))])
                                    } else {
                                        String::new()
                                    })),
                            )
                            .child(progress_bar(downloaded as f32 / n as f32, p.legacy_orange)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .justify_between()
                                    .text_size(px(12.))
                                    .child(div().text_color(p.text_moderate).child(tr("Installing {{done}}/{{total}}", &[("done", installed.to_string()), ("total", n.to_string())])))
                                    .child(div().text_color(p.text_subdued).truncate().child(installing.join(", "))),
                            )
                            .child(progress_bar(installed as f32 / n as f32, p.success)),
                    ),
            )
            .when(failed > 0, |d| d.child(self.render_failed_link(failed, cx)))
    }

    fn render_member_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let slug = self.selected_collection.clone().unwrap_or_default();
        let p = palette();
        let mut out = Vec::with_capacity(range.len());
        for ix in range {
            let Some(m) = self.detail_members.get(ix) else { continue };
            let (ic, color) = match m.status {
                MemberStatus::Installed => ("toggle-right", p.text_strong),
                MemberStatus::Installing | MemberStatus::Downloading => ("loader-circle", p.success),
                MemberStatus::Downloaded => ("package", p.warning_subdued),
                MemberStatus::Pending => ("download", p.warning_subdued),
                MemberStatus::Failed => ("triangle-alert", p.danger),
                MemberStatus::Manual => ("hand", p.warning),
                MemberStatus::Skipped | MemberStatus::Unusable => ("toggle-left", p.text_disabled),
            };
            let detail: AnyElement = match (&m.progress, m.status) {
                (Some(pr), MemberStatus::Downloading) => {
                    let total = pr.total.load(Ordering::Relaxed);
                    let got = pr.received.load(Ordering::Relaxed);
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1().child(progress_bar(if total > 0 { got as f32 / total as f32 } else { 0. }, p.legacy_orange)))
                        .child(div().text_size(px(11.)).text_color(p.text_subdued).child(if total > 0 {
                            format!("{}%", got * 100 / total)
                        } else {
                            crate::fmt::bytes(got)
                        }))
                        .into_any_element()
                }
                _ => {
                    let text = SharedString::from(m.message.clone().or(m.reused.map(|r| tr("Reused: {{reason}}", &[("reason", r.to_string())]))).unwrap_or_default());
                    div()
                        .id(("member-detail", ix))
                        .truncate()
                        .text_color(if m.status == MemberStatus::Failed { p.danger } else { p.text_subdued })
                        .child(text.clone())
                        // It rarely fits the column.
                        .when(!text.is_empty(), |d| {
                            d.tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(text.clone()).build(window, cx))
                        })
                        .into_any_element()
                }
            };
            out.push(
                div()
                    .id(("member", ix))
                    .w_full()
                    .h(px(MEMBER_ROW_H))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .px_6()
                    .text_size(px(12.))
                    .hover(|s| s.bg(p.tint_low))
                    .child(
                        div()
                            .w(px(150.))
                            .flex_none()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .text_color(color)
                            .child(icon(ic).with_size(px(14.)))
                            .child(t(m.status.label())),
                    )
                    .child(div().w(px(70.)).flex_none().text_color(p.text_subdued).child(if m.optional { t("Optional") } else { t("Required") }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .child(div().min_w_0().truncate().child(m.name.clone()))
                            .when_some(m.instructions.clone(), |d, text| {
                                let (slug, name) = (slug.clone(), m.name.clone());
                                d.child(
                                    crate::widgets::icon_button(("member-instructions", ix), "book-open", 20.)
                                        .tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new(t("Instructions")).build(window, cx))
                                        .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.reopen_instructions(&slug, &name, &text, cx))),
                                )
                            }),
                    )
                    .child(div().w(px(100.)).flex_none().truncate().text_color(p.text_moderate).child(m.version.clone()))
                    .child(div().w(px(90.)).flex_none().truncate().text_color(p.text_subdued).child(t(m.source)))
                    .child(div().w(px(50.)).flex_none().text_color(p.text_subdued).child(m.phase.to_string()))
                    .child(div().w(px(260.)).flex_none().min_w_0().child(detail))
                    .into_any_element(),
            );
        }
        out
    }
}
