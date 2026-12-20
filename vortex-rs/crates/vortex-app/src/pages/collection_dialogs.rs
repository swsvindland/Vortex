//! The collection install dialogs, ported from upstream's
//! `collections/views/InstallDialog`: "collection added" (instructions,
//! profile choice, Later / Install Now), "Game version mismatch", "Do you want
//! to switch to this profile?", and "Collection installation complete".

use gpui_kit::component::IndexPath;
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::select::{Select, SelectItem, SelectState};
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::engine::{CollectionInstall, InstallStage};

use crate::app::{MainView, Page};
use crate::nav::{self, Nav as _};
use crate::pages::collections::{Tab, tile_art};
use crate::theme::palette;

/// The select value for "Create new profile" (upstream uses the same).
const NEW_PROFILE: &str = "__new";

/// One entry of the profile dropdown.
#[derive(Clone, Debug)]
pub struct ProfileChoice {
    value: String,
    title: SharedString,
}

impl SelectItem for ProfileChoice {
    type Value = String;
    fn title(&self) -> SharedString {
        self.title.clone()
    }
    fn value(&self) -> &String {
        &self.value
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QueryStep {
    /// Instructions and the profile choice.
    Choose,
    /// The game is not a version the curator used; `profile` is the choice made.
    VersionMismatch { profile: String },
    /// A profile other than the active one was chosen: switch to it first?
    ConfirmSwitch { profile: String },
}

/// The start dialog for an added collection.
pub struct CollectionQuery {
    pub slug: String,
    pub step: QueryStep,
    pub select: Entity<SelectState<Vec<ProfileChoice>>>,
}

/// Which members the collection page lists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MemberFilter {
    #[default]
    All,
    Failed,
    Optional,
}

/// Scrim and frame shared by the dialogs. Like upstream's, they don't close
/// on a click outside or on Escape: each has its own buttons.
pub(crate) fn modal(id: &'static str, width: f32, title: impl Into<SharedString>) -> Stateful<Div> {
    let p = palette();
    div()
        .id(id)
        .w(px(width))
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
        .child(div().text_size(px(18.)).font_weight(FontWeight::MEDIUM).child(title.into()))
}

pub(crate) fn scrim(id: &'static str, dialog: impl IntoElement) -> impl IntoElement {
    div()
        .id(id)
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(hsla(0., 0., 0., 0.8))
        .occlude()
        .nav_layer()
        .child(dialog)
}

pub(crate) fn footer() -> Div {
    div().flex().flex_row().justify_end().gap_2()
}

impl MainView {
    /// Open the start dialog for an added collection.
    pub fn open_collection_query(&mut self, slug: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (choices, selected) = {
            let s = self.engine.snapshot();
            let gs = &s.game_state;
            let Some(install) = s.installs.iter().find(|i| i.slug == slug) else { return };
            // Upstream lists the game's profiles in creation order, then "new".
            let mut profiles: Vec<_> = gs.profiles.values().collect();
            profiles.sort_by_key(|p| p.created_at);
            let mut choices: Vec<ProfileChoice> = profiles
                .iter()
                .map(|p| ProfileChoice {
                    value: p.id.clone(),
                    title: if p.id == gs.active_profile { format!("{} (Current)", p.name) } else { p.name.clone() }.into(),
                })
                .collect();
            choices.push(ProfileChoice {
                value: NEW_PROFILE.into(),
                title: if install.recommend_new_profile {
                    "Create new profile (Recommended by curator)"
                } else {
                    "Create new profile"
                }
                .into(),
            });
            let wanted = if install.recommend_new_profile { NEW_PROFILE } else { gs.active_profile.as_str() };
            let ix = choices.iter().position(|c| c.value == wanted).unwrap_or(0);
            self.queried.insert((slug.to_string(), install.started));
            (choices, ix)
        };
        let select = cx.new(|cx| SelectState::new(choices, Some(IndexPath::new(selected)), window, cx));
        self.collection_query = Some(CollectionQuery { slug: slug.to_string(), step: QueryStep::Choose, select });
        cx.notify();
    }

    /// Open the dialogs the engine's state calls for: the start dialog for a
    /// newly added collection, the finished dialog for a completed install.
    pub(crate) fn check_collection_dialogs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.collection_query.is_some() || self.finished_dialog.is_some() {
            return;
        }
        let (query, finished) = {
            let s = self.engine.snapshot();
            let query = s
                .installs
                .iter()
                .find(|i| i.stage == InstallStage::Added && !self.queried.contains(&(i.slug.clone(), i.started)))
                .map(|i| i.slug.clone());
            // Upstream's review step: reached when the required mods settled.
            // An install that stopped on an error before that only reports it.
            let finished = s
                .installs
                .iter()
                .find(|i| {
                    i.profile.is_some()
                        && (i.stage == InstallStage::Done || (i.stage == InstallStage::Failed && i.failed_counts().0 > 0))
                        && !self.finished_seen.contains(&(i.slug.clone(), i.started))
                })
                .map(|i| (i.slug.clone(), i.started));
            (query, finished)
        };
        if let Some(slug) = query {
            self.open_collection_query(&slug, window, cx);
        } else if let Some((slug, started)) = finished {
            self.finished_seen.insert((slug.clone(), started));
            self.finished_dialog = Some(slug);
            cx.notify();
        }
    }

    fn collection_install_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(q) = &self.collection_query else { return };
        let active = self.engine.snapshot().game_state.active_profile.clone();
        let choice = q.select.read(cx).selected_value().cloned().unwrap_or(active);
        let mismatch = self.engine.snapshot().installs.iter().any(|i| i.slug == q.slug && i.game_version_mismatch());
        if mismatch {
            if let Some(q) = self.collection_query.as_mut() {
                q.step = QueryStep::VersionMismatch { profile: choice };
            }
            cx.notify();
            return;
        }
        self.collection_profile_chosen(choice, window, cx);
    }

    fn collection_profile_chosen(&mut self, choice: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(slug) = self.collection_query.as_ref().map(|q| q.slug.clone()) else { return };
        let (active, name) = {
            let s = self.engine.snapshot();
            let name = s.installs.iter().find(|i| i.slug == slug).map(|i| i.name.clone()).unwrap_or_else(|| slug.clone());
            (s.game_state.active_profile.clone(), name)
        };
        if choice == active {
            self.start_added_collection(slug, active, false, window, cx);
            return;
        }
        let profile = if choice == NEW_PROFILE {
            let id = self.engine.create_collection_profile(&slug, &name);
            // Upstream shows the Profiles page, with the new profile, behind the question.
            self.go(Page::Profiles, window, cx);
            id
        } else {
            choice
        };
        if let Some(q) = self.collection_query.as_mut() {
            q.step = QueryStep::ConfirmSwitch { profile };
        }
        cx.notify();
    }

    fn start_added_collection(&mut self, slug: String, profile: String, switch: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.engine.begin_collection_install(slug.clone(), profile, switch, false);
        self.collection_query = None;
        // Upstream opens the collection's page when its install starts.
        self.show_collection(slug, MemberFilter::All, window, cx);
    }

    pub fn show_collection(&mut self, slug: String, filter: MemberFilter, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_collection = Some(slug);
        self.collection_tab = Tab::Mods;
        self.member_filter = filter;
        self.go(Page::Collections, window, cx);
    }

    pub fn render_collection_query(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        let Some(q) = &self.collection_query else { return div().into_any_element() };
        let (install, game_name, profile_names, active) = {
            let s = self.engine.snapshot();
            let install = s.installs.iter().find(|i| i.slug == q.slug).cloned();
            let names: Vec<(String, String)> = s.game_state.profiles.values().map(|p| (p.id.clone(), p.name.clone())).collect();
            (install, s.game.as_ref().map(|g| g.name.clone()).unwrap_or_default(), names, s.game_state.active_profile.clone())
        };
        let Some(install) = install else {
            self.collection_query = None;
            return div().into_any_element();
        };
        let gamebryo = self.engine.game().is_some_and(|g| g.loot().is_some());
        let profile_name = |id: &str| profile_names.iter().find(|(i, _)| i == id).map(|(_, n)| n.clone()).unwrap_or_else(|| install.name.clone());

        let dialog = match q.step.clone() {
            QueryStep::Choose => {
                let instructions = install
                    .instructions
                    .clone()
                    .unwrap_or_else(|| "The curator has not provided instructions for this collection.".into());
                modal("collection-added", 760., format!("{game_name} collection added"))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_4()
                            .child(tile_art(&install.slug, &install.name, &install.author, install.revision, mods_count(&install), None).w(px(180.)).h(px(225.)).flex_none())
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap_2()
                                    .child(div().text_size(px(14.)).font_weight(FontWeight::MEDIUM).child("Collection instructions"))
                                    .child(div().text_size(px(12.)).text_color(p.text_subdued).child("Instructions can be reviewed during installation."))
                                    .child(
                                        div()
                                            .id("collection-added-instructions")
                                            .max_h(px(200.))
                                            .overflow_y_scroll().nav_scroll()
                                            .p_3()
                                            .rounded(px(4.))
                                            .bg(p.surface_low)
                                            .text_size(px(13.))
                                            .text_color(p.text_moderate)
                                            .child(instructions),
                                    ),
                            ),
                    )
                    .child(div().text_size(px(13.)).text_color(p.text_subdued).child(
                        "Profiles allow you to have multiple mod set-ups for a game at once and quickly switch between them.",
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_3()
                            .child(div().flex_none().text_size(px(13.)).child("Install this collection to profile:"))
                            .child(div().flex_1().child(nav::field(Select::new(&q.select).menu_width(px(420.))))),
                    )
                    .when(gamebryo, |d| {
                        let slug = install.slug.clone();
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    nav::control(Switch::new("skip-plugin-rules").label("Skip plugin rules").checked(install.skip_plugin_rules).on_click(
                                        cx.listener(move |this, checked: &bool, _, cx| {
                                            this.engine.set_skip_plugin_rules(&slug, *checked);
                                            cx.notify();
                                        }),
                                    )),
                                )
                                .child(div().text_size(px(12.)).text_color(p.text_subdued).child(
                                    "If enabled, custom LOOT plugin rules and groups included in this collection will not be \
                                     applied. This can help prevent inherited plugin rules from causing conflicts.",
                                )),
                        )
                    })
                    .child(
                        footer()
                            .child(nav::button("collection-later").ghost().label("Later").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                // The collection stays added; its page has an Install button.
                                this.collection_query = None;
                                cx.notify();
                            })))
                            .child(
                                nav::button("collection-install-now")
                                    .primary()
                                    .label("Install Now")
                                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.collection_install_now(window, cx))),
                            ),
                    )
            }
            QueryStep::VersionMismatch { profile } => {
                let actual = install.installed_game_version.clone().unwrap_or_default();
                let intended = install.game_versions.join(" or ");
                modal("collection-version", 560., "Game version mismatch")
                    .child(text(&p, "The version of the game you have installed is different to the one the curator used when creating this collection."))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .text_size(px(13.))
                            .child(div().flex().flex_row().gap_1().child("Your game version:").child(div().text_color(p.success).child(actual)))
                            .child(div().flex().flex_row().gap_1().child("Recommended game version:").child(div().text_color(p.danger).child(intended))),
                    )
                    .child(text(
                        &p,
                        "If you choose to continue, some or all of the mods included in the collection may not work properly for you. This will require manual troubleshooting to correct. For users who are not familiar with modding, we do not recommend continuing with installation.",
                    ))
                    .child(text(
                        &p,
                        "You can also check the description, comments and bug reports on the Collection page to see if others have been successful while playing with the game version you have installed or to request advice from the curator.",
                    ))
                    .child(
                        footer()
                            .child(nav::button("collection-version-cancel").ghost().label("Cancel").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.collection_query = None;
                                cx.notify();
                            })))
                            .child(nav::button("collection-version-continue").primary().label("Continue").on_click(cx.listener(
                                move |this, _: &ClickEvent, window, cx| this.collection_profile_chosen(profile.clone(), window, cx),
                            ))),
                    )
            }
            QueryStep::ConfirmSwitch { profile } => {
                let slug = install.slug.clone();
                let (yes_slug, yes_profile) = (slug.clone(), profile.clone());
                modal("collection-switch", 480., format!("{game_name} collection added"))
                    .child(text(&p, format!("Currently installing to profile: {}", profile_name(&profile))))
                    .child(text(&p, "Do you want to switch to this profile?"))
                    .when(profile != active, |d| {
                        d.child(div().text_size(px(12.)).text_color(p.text_subdued).child(format!(
                            "If you don't, its mods are installed and enabled in that profile, and deployed when you switch to it. \"{}\" stays active.",
                            profile_name(&active)
                        )))
                    })
                    .child(
                        footer()
                            .child(nav::button("collection-switch-no").ghost().label("No").on_click(cx.listener(
                                move |this, _: &ClickEvent, window, cx| this.start_added_collection(slug.clone(), profile.clone(), false, window, cx),
                            )))
                            .child(nav::button("collection-switch-yes").primary().label("Yes").on_click(cx.listener(
                                move |this, _: &ClickEvent, window, cx| this.start_added_collection(yes_slug.clone(), yes_profile.clone(), true, window, cx),
                            ))),
                    )
            }
        };
        scrim("collection-query-scrim", dialog).into_any_element()
    }

    pub fn render_collection_finished(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        let Some(slug) = self.finished_dialog.clone() else { return div().into_any_element() };
        let (install, game_name) = {
            let s = self.engine.snapshot();
            (s.installs.iter().find(|i| i.slug == slug).cloned(), s.game.as_ref().map(|g| g.name.clone()).unwrap_or_default())
        };
        let Some(install) = install else {
            self.finished_dialog = None;
            return div().into_any_element();
        };
        let (failed_required, failed_optional) = install.failed_counts();
        let has_failures = failed_required > 0;
        let optionals = install.optional_available();

        let close = |label: &'static str, id: &'static str| {
            nav::button(id).label(label).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.finished_dialog = None;
                cx.notify();
            }))
        };
        let view = |label: &'static str, id: &'static str, filter: MemberFilter| {
            let slug = slug.clone();
            nav::button(id).label(label).on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.finished_dialog = None;
                this.show_collection(slug.clone(), filter, window, cx);
            }))
        };

        let mut dialog = modal(
            "collection-finished",
            640.,
            if has_failures { "Collection installation incomplete" } else { "Collection installation complete" },
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap_4()
                .child(
                    tile_art(
                        &install.slug,
                        &install.name,
                        &install.author,
                        install.revision,
                        mods_count(&install),
                        has_failures.then_some(("Incomplete", p.danger_weak)),
                    )
                        .w(px(180.))
                        .h(px(225.))
                        .flex_none(),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(div().text_size(px(12.)).text_color(p.text_subdued).child(game_name))
                        .child(div().text_size(px(20.)).font_weight(FontWeight::BOLD).child(install.name.clone()))
                        .child(div().text_size(px(13.)).text_color(p.text_moderate).child(install.summary.clone().unwrap_or_else(|| "No description".into()))),
                ),
        );
        let buttons = footer();
        let buttons = if has_failures {
            dialog = dialog.child(section(
                &p,
                plural(failed_required + failed_optional, "mod could not be installed", "mods could not be installed"),
                "Some required mods failed to install (for example after a network interruption), so the collection is not fully installed. Review the failed mods to retry them.",
            ));
            buttons.child(view("View failed mods", "finished-view-failed", MemberFilter::Failed)).child(close("Close", "finished-close"))
        } else if optionals > 0 {
            dialog = dialog.child(section(
                &p,
                plural(optionals, "optional mod available", "optional mods available"),
                &format!(
                    "This collection has {optionals} optional mods which are not required to complete the installation but may provide additional features or options. You can view these mods before installing as they may change the default behavior of the collection or have additional requirements."
                ),
            ));
            let install_slug = slug.clone();
            let profile = install.profile.clone();
            buttons
                .when(failed_optional > 0, |d| d.child(view("View failed mods", "finished-view-failed", MemberFilter::Failed)))
                .child(close("No Thanks", "finished-no-thanks"))
                .child(view("View optional mods", "finished-view-optional", MemberFilter::Optional))
                .child(nav::button("finished-install-optional").primary().label("Install optional mods").on_click(cx.listener(
                    move |this, _: &ClickEvent, window, cx| {
                        let profile = profile.clone().unwrap_or_else(|| this.engine.snapshot().game_state.active_profile.clone());
                        this.engine.begin_collection_install(install_slug.clone(), profile, false, true);
                        this.finished_dialog = None;
                        this.show_collection(install_slug.clone(), MemberFilter::All, window, cx);
                    },
                )))
        } else {
            buttons
                .when(failed_optional > 0, |d| d.child(view("View failed mods", "finished-view-failed", MemberFilter::Failed)))
                .child(close("Done", "finished-done").primary())
        };
        if !has_failures && failed_optional > 0 {
            dialog = dialog.child(div().text_size(px(13.)).text_color(p.warning).child(plural(
                failed_optional,
                "optional mod could not be installed",
                "optional mods could not be installed",
            )));
        }
        scrim("collection-finished-scrim", dialog.child(buttons)).into_any_element()
    }
}

fn mods_count(i: &CollectionInstall) -> usize {
    i.members.iter().filter(|m| !m.optional).count()
}

pub(crate) fn text(p: &crate::theme::Palette, s: impl Into<SharedString>) -> Div {
    div().text_size(px(14.)).text_color(p.text_moderate).child(s.into())
}

fn section(p: &crate::theme::Palette, heading: String, body: &str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .p_3()
        .rounded(px(4.))
        .bg(p.surface_low)
        .child(div().text_size(px(14.)).font_weight(FontWeight::MEDIUM).child(heading))
        .child(div().text_size(px(13.)).text_color(p.text_subdued).child(body.to_string()))
}

fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {many}") }
}
