//! Collections: tile list and the collection detail page with install progress.

use std::ops::Range;
use std::sync::atomic::Ordering;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::Input;
use gpui_kit::component::{IconName, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::engine::{CollectionInstall, InstallStage, MemberStatus, MemberView};
use vortex_core::profiles::ProfileTarget;

use crate::app::MainView;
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

impl MainView {
    pub fn render_collections(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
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
        let logged_in = self.engine.snapshot().user.is_some();
        let active_profile = self.engine.snapshot().game_state.active_profile().map(|p| p.name.clone()).unwrap_or_default();
        let profile_choices = [
            (ProfileTarget::Auto, "As the curator recommends".to_string()),
            (ProfileTarget::New, "New profile".to_string()),
            (ProfileTarget::Current, format!("Current profile ({active_profile})")),
        ];
        let profile_picker = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .child(div().text_size(px(12.)).text_color(p.text_subdued).mr_1().child("Install into"))
            .children(profile_choices.into_iter().map(|(target, label)| {
                let active = self.collection_profile == target;
                div()
                    .id(SharedString::from(format!("collection-profile-{target:?}")))
                    .px_2()
                    .py_1()
                    .rounded(px(4.))
                    .text_size(px(12.))
                    .cursor_pointer()
                    .text_color(if active { p.text_strong } else { p.text_subdued })
                    .when(active, |d| d.bg(p.surface_high))
                    .hover(|s| s.bg(p.surface_mid))
                    .child(label)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.collection_profile = target;
                        cx.notify();
                    }))
            }));

        let add_panel = panel()
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().text_size(px(14.)).font_weight(FontWeight::MEDIUM).child("Add a collection"))
            .child(div().text_size(px(12.)).text_color(p.text_subdued).child(
                "Paste a collection link from nexusmods.com. With link handling turned on (Settings), the website's \"Add to Vortex\" button works too.",
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&self.collection_url).cleanable(true)))
                    .child(
                        Button::new("install-collection")
                            .primary()
                            .icon(IconName::ArrowDown)
                            .label("Install")
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.start_collection_install(window, cx))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_4()
                    .child(
                        Checkbox::new("include-optional")
                            .label("Also install optional mods")
                            .checked(self.include_optional)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.include_optional = *checked;
                                cx.notify();
                            })),
                    )
                    .child(profile_picker)
                    .when(!logged_in, |d| {
                        d.child(div().text_size(px(12.)).text_color(p.warning).child("Log in to Nexus Mods first (top right)."))
                    }),
            )
            .when(self.collection_profile == ProfileTarget::Auto, |d| {
                d.child(div().text_size(px(12.)).text_color(p.text_subdued).child(
                    "A collection goes into the profile made for it if there is one, else into a new profile when its curator recommends one, else into the current profile.",
                ))
            });

        let grid = if tiles.is_empty() {
            div()
                .h(px(260.))
                .child(empty_state("library", "No collections yet", "Collections you add show up here, with their install progress."))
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
                Button::new("browse-collections")
                    .ghost()
                    .small()
                    .icon(IconName::ExternalLink)
                    .label("Browse collections")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        let domain = this.engine.game().map(|g| g.nexus_domain().to_string()).unwrap_or_default();
                        cx.open_url(&format!("https://next.nexusmods.com/{domain}/collections"));
                    })),
            ))
            .child(page_body("collections-body").child(add_panel).child(grid))
            .into_any_element()
    }

    fn collection_tiles(&self) -> Vec<TileInfo> {
        let p = palette();
        let s = self.engine.snapshot();
        let mut tiles: Vec<TileInfo> = Vec::new();
        for i in s.installs.iter().rev() {
            let done = i.done_count();
            let total = i.members.len().max(1);
            let status = match i.stage {
                InstallStage::Done if i.count(MemberStatus::Failed) + i.count(MemberStatus::Manual) > 0 => ("Incomplete", p.danger_weak),
                InstallStage::Done => ("Enabled", p.success_weak),
                InstallStage::Failed => ("Failed", p.danger_weak),
                InstallStage::Cancelled => ("Cancelled", p.status_disabled),
                _ => ("Installing", p.info_weak),
            };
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
            let status = if c.completed_at.is_none() || !c.failed.is_empty() { ("Incomplete", p.danger_weak) } else { ("Enabled", p.success_weak) };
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
        let initials: String = t.name.split_whitespace().filter_map(|w| w.chars().next()).take(2).collect::<String>().to_uppercase();
        let hue = (t.slug.bytes().fold(0u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32)) % 360) as f32 / 360.;
        div()
            .id(SharedString::from(format!("tile-{}", t.slug)))
            .w(px(230.))
            .h(px(288.))
            .relative()
            .rounded(px(8.))
            .overflow_hidden()
            .bg(hsla(hue, 0.35, 0.25, 1.))
            .shadow_md()
            .cursor_pointer()
            .hover(|s| s.border_2().border_color(p.legacy_orange))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.selected_collection = Some(slug.clone());
                cx.notify();
            }))
            .child(
                div()
                    .absolute()
                    .top(px(60.))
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
                            .child(pill(t.status.0, t.status.1, p.text_strong))
                            .child(pill(format!("Rev {}", t.revision), p.panel_dark, p.text_moderate)),
                    )
                    .child(div().text_size(px(14.)).font_weight(FontWeight::BOLD).line_clamp(2).child(t.name))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(p.text_disabled)
                            .child(format!("BY {} · {} MODS", t.author.to_uppercase(), t.mods)),
                    )
                    .when_some(t.progress, |d, f| d.child(progress_bar(f, p.legacy_orange))),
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
                        message: (!m.enabled).then(|| "Disabled".to_string()),
                        size: m.archive_size,
                        progress: None,
                        mod_id: Some(m.id.clone()),
                        reused: None,
                    })
                    .collect();
                v.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
                v
            }
        };
        self.detail_members = members;

        let running = install.as_ref().is_some_and(|i| i.stage.is_running());
        let actions = div()
            .flex()
            .flex_row()
            .gap_1()
            .child(Button::new("collection-web").ghost().small().icon(IconName::ExternalLink).label("View on Nexus Mods").on_click(move |_, _, cx| cx.open_url(&page_url)))
            .when(running, |d| {
                d.child(Button::new("collection-cancel").ghost().small().icon(IconName::Close).label("Cancel").on_click(cx.listener({
                    let slug = slug_owned.clone();
                    move |this, _: &ClickEvent, _, cx| {
                        this.engine.cancel_collection_install(&slug);
                        cx.notify();
                    }
                })))
            })
            .when(!running && install.as_ref().is_some_and(|i| i.stage != InstallStage::Done), |d| {
                d.child(Button::new("collection-resume").primary().small().icon(IconName::RefreshCw).label("Resume install").on_click(cx.listener({
                    let slug = slug_owned.clone();
                    let rev = revision;
                    let domain = domain.clone();
                    move |this, _: &ClickEvent, _, cx| {
                        // Auto: back into the profile it was started in, if it got one.
                        this.engine.install_collection(
                            format!("nxm://{domain}/collections/{slug}/revisions/{rev}"),
                            this.include_optional,
                            ProfileTarget::Auto,
                        );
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
            .child("View all collections")
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.selected_collection = None;
                cx.notify();
            }));

        let progress = install.as_ref().map(|i| self.render_progress_strip(i));
        let instructions = install.as_ref().and_then(|i| i.instructions.clone());
        let tab = self.collection_tab;
        let tabs = div()
            .flex()
            .flex_row()
            .gap_4()
            .px_6()
            .border_b_1()
            .border_color(p.stroke_weak)
            .children([(Tab::Mods, format!("Mods ({})", self.detail_members.len())), (Tab::Instructions, "Instructions".to_string())].into_iter().map(|(t, label)| {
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
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.collection_tab = t;
                        cx.notify();
                    }))
            }));

        let body: AnyElement = match tab {
            Tab::Instructions => div()
                .id("instructions")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p_6()
                .text_size(px(13.))
                .text_color(p.text_moderate)
                .child(instructions.unwrap_or_else(|| "This collection has no install instructions.".into()))
                .into_any_element(),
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
                        .child(th("Status").w(px(150.)).flex_none())
                        .child(th("Required").w(px(70.)).flex_none())
                        .child(th("Name").flex_1().min_w_0())
                        .child(th("Version").w(px(100.)).flex_none())
                        .child(th("Source").w(px(90.)).flex_none())
                        .child(th("Phase").w(px(50.)).flex_none())
                        .child(th("Details").w(px(260.)).flex_none()),
                )
                .child(
                    div().flex_1().min_h_0().child(
                        uniform_list(
                            "members",
                            self.detail_members.len(),
                            cx.processor(|this, range: Range<usize>, _window, _cx| this.render_member_rows(range)),
                        )
                        .track_scroll(&self.members_scroll)
                        .size_full(),
                    ),
                )
                .into_any_element(),
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(back)
            .child(page_header("library", name, format!("By {author} · revision {revision}"), actions))
            .when_some(progress, |d, pr| d.child(pr))
            .child(tabs)
            .child(body)
            .into_any_element()
    }

    fn render_progress_strip(&self, i: &CollectionInstall) -> impl IntoElement {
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
        let wanted: Vec<&MemberView> = i.members.iter().filter(|m| m.status != MemberStatus::Skipped).collect();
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
            _ => p.info,
        };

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
                    .child(div().text_size(px(14.)).font_weight(FontWeight::MEDIUM).child(i.stage.label()))
                    .when_some(i.current_phase.filter(|_| i.stage.is_running()), |d, ph| {
                        d.child(div().text_size(px(12.)).text_color(p.text_subdued).child(format!("phase {ph}")))
                    })
                    .child(div().flex_1())
                    .child(div().text_size(px(12.)).text_color(p.text_subdued).child(format!(
                        "{} elapsed{}",
                        crate::fmt::duration(elapsed),
                        if reused > 0 { format!(" · {reused} reused, not downloaded") } else { String::new() }
                    ))),
            )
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
                                    .child(div().text_color(p.text_moderate).child(format!("Downloading {downloaded}/{n}")))
                                    .child(div().text_color(p.text_subdued).child(if downloading > 0 {
                                        format!("{downloading} active · {} / {} · {}", crate::fmt::bytes(received), crate::fmt::bytes(total), crate::fmt::speed(self.speed_now))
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
                                    .child(div().text_color(p.text_moderate).child(format!("Installing {installed}/{n}")))
                                    .child(div().text_color(p.text_subdued).truncate().child(installing.join(", "))),
                            )
                            .child(progress_bar(installed as f32 / n as f32, p.success)),
                    ),
            )
            .when(failed > 0, |d| {
                d.child(div().text_size(px(12.)).text_color(p.warning).child(format!("{failed} mods need attention; see Details below.")))
            })
    }

    fn render_member_rows(&mut self, range: Range<usize>) -> Vec<AnyElement> {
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
                MemberStatus::Skipped => ("toggle-left", p.text_disabled),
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
                _ => div()
                    .truncate()
                    .text_color(if m.status == MemberStatus::Failed { p.danger } else { p.text_subdued })
                    .child(m.message.clone().or(m.reused.map(|r| format!("Reused: {r}"))).unwrap_or_default())
                    .into_any_element(),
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
                            .child(m.status.label()),
                    )
                    .child(div().w(px(70.)).flex_none().text_color(p.text_subdued).child(if m.optional { "Optional" } else { "Required" }))
                    .child(div().flex_1().min_w_0().truncate().child(m.name.clone()))
                    .child(div().w(px(100.)).flex_none().truncate().text_color(p.text_moderate).child(m.version.clone()))
                    .child(div().w(px(90.)).flex_none().truncate().text_color(p.text_subdued).child(m.source))
                    .child(div().w(px(50.)).flex_none().text_color(p.text_subdued).child(m.phase.to_string()))
                    .child(div().w(px(260.)).flex_none().min_w_0().child(detail))
                    .into_any_element(),
            );
        }
        out
    }
}
