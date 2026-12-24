//! Profiles: the game's profiles, switching, and the new/rename dialog.

use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::Input;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::engine::Level;

use crate::app::MainView;
use crate::nav::{self, Nav as _};
use crate::fmt::ago;
use crate::i18n::{t, tr};
use crate::pages::{page_body, page_header};
use crate::theme::palette;
use crate::widgets::{icon, panel, pill};

/// What the profile dialog is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProfileDialog {
    /// A new profile; `copy_from` starts it with that profile's enabled mods.
    Create { copy_from: Option<String> },
    Rename(String),
}

struct Row {
    id: String,
    name: String,
    active: bool,
    enabled: usize,
    collection: Option<String>,
    last_used: Option<chrono::DateTime<chrono::Utc>>,
    /// "Game Settings" and "Save Games", for games that have them.
    features: Option<(bool, bool)>,
    /// Whether the game keeps its saves where Vortex can point it per profile.
    saves_feature: bool,
    /// "LOOT Rules", for games with plugins.
    loot_rules: Option<bool>,
    /// "Open Save Games", for games with a Saves page.
    open_saves: bool,
}

impl MainView {
    pub fn open_profile_dialog(&mut self, dialog: ProfileDialog, window: &mut Window, cx: &mut Context<Self>) {
        let name = {
            let s = self.engine.snapshot();
            let gs = &s.game_state;
            match &dialog {
                ProfileDialog::Rename(id) => gs.profiles.get(id).map(|p| p.name.clone()).unwrap_or_default(),
                ProfileDialog::Create { copy_from: Some(id) } => gs
                    .profiles
                    .get(id)
                    .map(|p| gs.unique_profile_name(&format!("{} copy", p.name), None))
                    .unwrap_or_default(),
                ProfileDialog::Create { copy_from: None } => gs.unique_profile_name("New profile", None),
            }
        };
        self.profile_name.update(cx, |s, cx| s.set_value(name, window, cx));
        self.profile_name.update(cx, |s, cx| s.focus(window, cx));
        self.profile_dialog = Some(dialog);
        self.profile_copy_active = false;
        cx.notify();
    }

    pub fn submit_profile_dialog(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.profile_dialog.clone() else { return };
        let name = self.profile_name.read(cx).value().trim().to_string();
        let active = self.engine.snapshot().game_state.active_profile.clone();
        let result = match &dialog {
            ProfileDialog::Rename(id) => self.engine.rename_profile(id, &name),
            ProfileDialog::Create { copy_from } => {
                let from = copy_from.clone().or(self.profile_copy_active.then_some(active));
                self.engine.create_profile(&name, from.as_deref()).map(|_| ())
            }
        };
        match result {
            Ok(()) => self.profile_dialog = None,
            Err(e) => self.engine.notify(Level::Error, format!("{e:#}")),
        }
        cx.notify();
    }

    pub fn render_profiles(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let (rows, total, busy) = {
            let s = self.engine.snapshot();
            let gs = &s.game_state;
            let settings = self.engine.game().and_then(|g| g.game_settings(s.game.as_ref().and_then(|g| g.store.as_ref())));
            let has_features = settings.is_some();
            // Starfield has game settings but no save game setting.
            let saves_feature = settings.is_some_and(|s| s.saves_ini.is_some());
            let has_plugins = self.engine.game().is_some_and(|g| g.loot().is_some());
            let open_saves = self.engine.has_saves();
            let rows: Vec<Row> = gs
                .profiles_sorted()
                .into_iter()
                .map(|pr| Row {
                    id: pr.id.clone(),
                    name: pr.name.clone(),
                    active: pr.id == gs.active_profile,
                    enabled: gs.enabled_in(&pr.id).len(),
                    collection: pr.collection.as_ref().map(|c| gs.collections.get(c).map(|e| e.name.clone()).unwrap_or_else(|| c.clone())),
                    last_used: pr.last_activated,
                    features: has_features.then_some((pr.local_game_settings, pr.local_saves)),
                    saves_feature,
                    loot_rules: has_plugins.then_some(pr.local_loot_rules),
                    open_saves,
                })
                .collect();
            let busy = s.deploying || s.installs.iter().any(|i| i.stage.is_running());
            (rows, gs.mods.len(), busy)
        };

        let mut list = div().flex().flex_col().gap_2();
        for row in rows {
            list = list.child(self.render_profile_row(row, total, busy, cx));
        }

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(page_header(
                "users",
                "Profiles",
                "Each profile has its own enabled mods and load order. Mods are installed once and shared, so switching is quick.",
                nav::button("profile-new").primary().small().icon(icon("plus")).label(t("New profile")).on_click(cx.listener(
                    |this, _: &ClickEvent, window, cx| this.open_profile_dialog(ProfileDialog::Create { copy_from: None }, window, cx),
                )),
            ))
            .child(
                page_body("profiles-body")
                    .when(busy, |d| {
                        d.child(div().text_size(px(12.)).text_color(p.warning).child(
                            t("Switching is paused while mods are deploying or a collection is installing."),
                        ))
                    })
                    .child(list),
            )
            .into_any_element()
    }

    fn render_profile_row(&self, row: Row, total: usize, busy: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let confirming = self.confirm_delete_profile.as_deref() == Some(row.id.as_str());
        let mut details = vec![tr("{{enabled}} of {{total}} mods enabled", &[("enabled", row.enabled.to_string()), ("total", total.to_string())])];
        if let Some(c) = &row.collection {
            details.push(tr("Collection: {{name}}", &[("name", c.to_string())]));
        }
        details.push(match row.last_used {
            Some(t) if !row.active => tr("Last used {{ago}}", &[("ago", ago(t))]),
            Some(_) => t("In use"),
            None => t("Never used"),
        });

        let id = row.id.clone();
        let actions = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .flex_shrink_0()
            .when(!row.active, |d| {
                let id = id.clone();
                d.child(
                    nav::button(SharedString::from(format!("profile-switch-{id}")))
                        .primary()
                        .small()
                        .label(t("Switch to"))
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.engine.switch_profile(&id);
                            cx.notify();
                        })),
                )
            })
            .child({
                let id = id.clone();
                nav::button(SharedString::from(format!("profile-copy-{id}")))
                    .ghost()
                    .small()
                    .icon(icon("copy"))
                    .label(t("Duplicate"))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.open_profile_dialog(ProfileDialog::Create { copy_from: Some(id.clone()) }, window, cx)
                    }))
            })
            .child({
                let id = id.clone();
                nav::button(SharedString::from(format!("profile-rename-{id}")))
                    .ghost()
                    .small()
                    .icon(icon("pencil"))
                    .label(t("Rename"))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.open_profile_dialog(ProfileDialog::Rename(id.clone()), window, cx)
                    }))
            })
            .child(self.profile_collection_actions(&row.id, cx))
            // Upstream's profile action "Open Save Games": the profile's own
            // saves, or the shared ones.
            .when(row.open_saves, |d| {
                let id = id.clone();
                d.child(
                    nav::button(SharedString::from(format!("profile-saves-{id}")))
                        .ghost()
                        .small()
                        .icon(icon("folder-open"))
                        .label(t("Open Save Games"))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if let Some(dir) = this.engine.profile_saves_dir(&id) {
                                this.open_path(&dir, cx);
                            }
                        })),
                )
            })
            .when(!row.active, |d| {
                let id = id.clone();
                d.child(
                    nav::button(SharedString::from(format!("profile-delete-{id}")))
                        .ghost()
                        .small()
                        .icon(icon("trash"))
                        .label(if confirming { t("Delete, keep mods") } else { t("Delete") })
                        .when(confirming, |b| b.danger())
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if this.confirm_delete_profile.as_deref() == Some(id.as_str()) {
                                match this.engine.remove_profile(&id) {
                                    Ok(saves) => this.deleted_profile_saves = saves,
                                    Err(e) => this.engine.notify(Level::Error, format!("{e:#}")),
                                }
                                this.confirm_delete_profile = None;
                            } else {
                                this.confirm_delete_profile = Some(id.clone());
                            }
                            cx.notify();
                        })),
                )
            });

        panel()
            .id(SharedString::from(format!("profile-{}", row.id)))
            .flex()
            .flex_row()
            .items_center()
            .gap_4()
            .px_4()
            .py_3()
            .when(row.active, |d| d.border_color(p.primary))
            .child(
                div()
                    .size(px(36.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(if row.active { p.primary } else { p.surface_high })
                    .text_color(if row.active { p.text_inverted } else { p.text_moderate })
                    .child(icon("user-round").with_size(px(18.))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(div().text_size(px(14.)).font_weight(FontWeight::MEDIUM).truncate().child(row.name))
                            .when(row.active, |d| d.child(pill(t("Active"), p.success_weak, p.text_strong))),
                    )
                    .child(div().text_size(px(12.)).text_color(p.text_subdued).truncate().child(details.join(" · ")))
                    .when_some(row.features, |d, (settings, saves)| {
                        // Upstream's profile features.
                        let (a, b) = (row.id.clone(), row.id.clone());
                        d.child(
                            div()
                                .flex()
                                .flex_row()
                                .gap_4()
                                .pt_1()
                                .text_size(px(12.))
                                .child(
                                    nav::control(Checkbox::new(SharedString::from(format!("profile-settings-{}", row.id)))
                                        .label(t("Game Settings"))
                                        .tooltip(t("This profile has its own game settings"))
                                        .checked(settings)
                                        .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                            if let Err(e) = this.engine.set_profile_features(&a, *checked, saves) {
                                                this.engine.notify(Level::Error, format!("{e:#}"));
                                            }
                                            cx.notify();
                                        }))),
                                )
                                .when(row.saves_feature, |d| d.child(
                                    nav::control(Checkbox::new(SharedString::from(format!("profile-saves-{}", row.id)))
                                        .label(t("Save Games"))
                                        .tooltip(t("This profile has its own save games"))
                                        .checked(saves)
                                        .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                            if let Err(e) = this.engine.set_profile_features(&b, settings, *checked) {
                                                this.engine.notify(Level::Error, format!("{e:#}"));
                                            }
                                            cx.notify();
                                        }))),
                                )),
                        )
                    })
                    .when_some(row.loot_rules, |d, on| {
                        // Upstream's `local_loot_rules` profile feature.
                        let id = row.id.clone();
                        d.child(
                            div().flex().flex_row().pt_1().text_size(px(12.)).child(
                                nav::control(Checkbox::new(SharedString::from(format!("profile-loot-rules-{}", row.id)))
                                    .label(t("LOOT Rules"))
                                    .tooltip(t("This profile has its own plugin rules and groups"))
                                    .checked(on)
                                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                        if let Err(e) = this.engine.set_profile_loot_rules(&id, *checked) {
                                            this.engine.notify(Level::Error, format!("{e:#}"));
                                        }
                                        cx.notify();
                                    }))),
                            ),
                        )
                    }),
            )
            .child(actions)
            .into_any_element()
    }

    pub fn render_profile_dialog(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        let dialog = self.profile_dialog.clone();
        let (title, text, confirm) = {
            let s = self.engine.snapshot();
            let gs = &s.game_state;
            let name_of = |id: &str| gs.profiles.get(id).map(|p| p.name.clone()).unwrap_or_default();
            match &dialog {
                Some(ProfileDialog::Rename(id)) => (tr("Rename \"{{name}}\"", &[("name", name_of(id))]), String::new(), t("Rename")),
                Some(ProfileDialog::Create { copy_from: Some(id) }) => (
                    t("Duplicate profile"),
                    tr("The new profile starts with the {{count}} mod enabled in \"{{name}}\".", &[("count", gs.enabled_in(id).len().to_string()), ("name", name_of(id))]),
                    t("Create"),
                ),
                _ => (
                    t("New profile"),
                    t("A new profile starts with every mod disabled. Switch to it, then enable the mods you want."),
                    t("Create"),
                ),
            }
        };
        let is_plain_new = dialog == Some(ProfileDialog::Create { copy_from: None });
        div()
            .id("profile-scrim")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(hsla(0., 0., 0., 0.8))
            .nav_layer()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.profile_dialog = None;
                cx.notify();
            }))
            .child(
                div()
                    .id("profile-dialog")
                    .w(px(480.))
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
                    .child(div().text_size(px(18.)).font_weight(FontWeight::MEDIUM).child(title))
                    .when(!text.is_empty(), |d| d.child(div().text_size(px(14.)).text_color(p.text_subdued).child(text)))
                    .child(nav::text_field(Input::new(&self.profile_name)))
                    .when(is_plain_new, |d| {
                        d.child(
                            nav::control(Checkbox::new("profile-copy-active")
                                .label(t("Start with the mods enabled in the active profile"))
                                .checked(self.profile_copy_active)
                                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                    this.profile_copy_active = *checked;
                                    cx.notify();
                                }))),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_end()
                            .gap_2()
                            .child(nav::button("profile-cancel").ghost().label(t("Cancel")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.profile_dialog = None;
                                cx.notify();
                            })))
                            .child(
                                nav::button("profile-save")
                                    .primary()
                                    .label(confirm)
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.submit_profile_dialog(cx))),
                            ),
                    ),
            )
    }

    /// Upstream's "Profile deleted" question, for a profile that had its own
    /// save games.
    pub fn render_deleted_profile_saves(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let Some(dir) = self.deleted_profile_saves.clone() else { return div().into_any_element() };
        let close = |this: &mut Self, cx: &mut Context<Self>| {
            this.deleted_profile_saves = None;
            cx.notify();
        };
        let open = dir.clone();
        div()
            .id("saves-scrim")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(hsla(0., 0., 0., 0.8))
            .nav_layer()
            .child(
                div()
                    .id("saves-dialog")
                    .w(px(520.))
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
                    .child(div().text_size(px(18.)).font_weight(FontWeight::MEDIUM).child(t("Profile deleted")))
                    .child(div().text_size(px(14.)).text_color(p.text_subdued).child(tr("The profile you just deleted had savegames associated with it. Do you want to remove those savegames now? If you don't, they will still be on disk in {{savesPath}} but they won't show up in the game until you move them.", &[("savesPath", dir.display().to_string())])))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(
                                nav::button("saves-open")
                                    .ghost()
                                    .small()
                                    .icon(icon("folder-open"))
                                    .label(t("Open Directory"))
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.open_path(&open, cx))),
                            )
                            .child(div().flex_1())
                            .child(nav::button("saves-cancel").ghost().label(t("Cancel")).on_click(cx.listener(
                                move |this, _: &ClickEvent, _, cx| close(this, cx),
                            )))
                            .child(nav::button("saves-remove").danger().label(t("Remove")).on_click(cx.listener(
                                move |this, _: &ClickEvent, _, cx| {
                                    if let Err(e) = this.engine.remove_profile_saves(&dir) {
                                        this.engine.notify(Level::Error, format!("{e:#}"));
                                    }
                                    close(this, cx);
                                },
                            ))),
                    ),
            )
            .into_any_element()
    }
}
