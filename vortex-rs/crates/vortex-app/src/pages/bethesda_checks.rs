//! The settings, ToDo items and Mods page action of the Bethesda games'
//! extras: FNIS (`fnis-integration`: Settings → Interface, the "FNIS
//! Integration" ToDo item, "Configure FNIS") and BSA redirection
//! (`gamebryo-archive-invalidation`: Settings → Workarounds, the "Archive
//! Invalidation" ToDo item). The work is the engine's (`fnis.rs`,
//! `games/gamebryo/bsa_redirection.rs`).

use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::Sizable as _;
use gpui_kit::*;
use vortex_core::fnis;
use vortex_core::games::gamebryo::bsa_redirection;

use crate::app::MainView;
use crate::i18n::t;
use crate::nav;
use crate::pages::dashboard::Todo;
use crate::pages::settings::section;
use crate::theme::palette;

/// The ToDo items of the managed game: (FNIS on, BSA redirection on), `None` where the game has no such thing.
pub fn todos(game: Option<&str>, fnis_on: bool, redirection_on: bool) -> Vec<Todo> {
    let yes_no = |on: bool| Some(if on { t("Yes") } else { t("No") });
    let mut out = Vec::new();
    let Some(game) = game else { return out };
    if fnis::fnis_game(game).is_some() {
        out.push(Todo { id: "fnis-integration", icon: "download", priority: 50, text: t("FNIS Integration"), value: yes_no(fnis_on) });
    }
    if bsa_redirection::redirection(game).is_some() {
        out.push(Todo { id: "bsa-redirection", icon: "settings-2", priority: 50, text: t("Archive Invalidation"), value: yes_no(redirection_on) });
    }
    out
}

impl MainView {
    /// The ToDo items above, for the managed game.
    pub fn check_todos(&self) -> Vec<Todo> {
        let s = self.engine.snapshot();
        let game = s.game.as_ref().map(|g| g.id.clone());
        let redirection = s.game_state.mods.contains_key(bsa_redirection::REDIRECTION_MOD);
        todos(game.as_deref(), s.settings.fnis.auto_run, redirection)
    }

    /// A click on one of those ToDo items: toggles it (as upstream).
    pub fn click_check_todo(&mut self, id: &str, cx: &mut Context<Self>) {
        match id {
            "fnis-integration" => {
                let on = self.engine.snapshot().settings.fnis.auto_run;
                self.engine.set_fnis_auto_run(!on);
            }
            "bsa-redirection" => self.engine.toggle_bsa_redirection(),
            _ => return,
        }
        cx.notify();
    }

    /// Settings → Interface: "Run FNIS when applying changes" (upstream FNIS `Settings.tsx`).
    pub fn render_fnis_settings(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        let (game, on) = {
            let s = self.engine.snapshot();
            (s.game.as_ref().map(|g| g.id.clone()), s.settings.fnis.auto_run)
        };
        fnis::fnis_game(game.as_deref()?)?;
        let p = palette();
        Some(
            section("Running FNIS automatically", "")
                .child(nav::control(Switch::new("fnis-auto-run").label(t("Run FNIS when applying changes (if necessary)")).checked(on).on_click(cx.listener(
                    |this, checked: &bool, _, cx| {
                        this.engine.set_fnis_auto_run(*checked);
                        cx.notify();
                    },
                ))))
                .child(div().text_size(px(12.)).text_color(p.text_subdued).child(t(
                    "Whenever you apply changes, Vortex RS checks whether any mods containing animations have changed. If \
                     necessary, it will run FNIS and create or update a mod named \"FNIS Data\". This mod contains the animations \
                     generated for your current mod setup and should load after other mods containing animations. Vortex RS \
                     should configure this automatically.\n\nImportant: If FNIS reports an error, its window will remain open and \
                     applying your changes will pause until you close FNIS.",
                ))),
        )
    }

    /// Settings → Workarounds: "Archive Invalidation" (upstream archive invalidation `Settings.tsx`).
    pub fn render_bsa_redirection_settings(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        let game = self.engine.game()?;
        bsa_redirection::redirection(game.id())?;
        let on = self.engine.bsa_redirection_on();
        let p = palette();
        Some(
            section("Archive Invalidation", "")
                .child(nav::control(Switch::new("bsa-redirection").label(t("BSA redirection")).checked(on).on_click(cx.listener(|this, _: &bool, _, cx| {
                    this.engine.toggle_bsa_redirection();
                    cx.notify();
                }))))
                .child(div().text_size(px(12.)).text_color(p.text_subdued).child(t(
                    "This adds a mod to vortex that provides Archive Invalidation similar to mods like \"Archive Invalidation Invalidated\".",
                ))),
        )
    }

    /// The Mods page's "Configure FNIS" (upstream's mod-icons action): when FNIS is set up for the game.
    pub fn render_configure_fnis_button(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let shown = {
            let s = self.engine.snapshot();
            s.game.as_ref().is_some_and(|g| fnis::fnis_game(&g.id).is_some()) && fnis::tool_path(&s).is_some()
        };
        if !shown {
            return None;
        }
        Some(
            nav::button("configure-fnis")
                .ghost()
                .small()
                .icon(crate::widgets::icon("settings"))
                .label(t("Configure FNIS"))
                .tooltip(t("Select the FNIS patches for this profile"))
                .on_click(cx.listener(|this, _: &ClickEvent, _, _| this.engine.configure_fnis()))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui_kit's glob brings its own `test` attribute.
    use super::todos;
    use crate::pages::dashboard::Todo;

    #[test]
    fn todos_follow_the_game() {
        let ids = |v: Vec<Todo>| v.into_iter().map(|t| (t.id, t.value.unwrap_or_default())).collect::<Vec<_>>();
        assert!(todos(None, true, true).is_empty());
        assert_eq!(ids(todos(Some("skyrimse"), true, false)), [("fnis-integration", "Yes".to_string())]);
        assert_eq!(ids(todos(Some("falloutnv"), true, false)), [("bsa-redirection", "No".to_string())]);
        assert!(todos(Some("cyberpunk2077"), true, true).is_empty());
    }
}
