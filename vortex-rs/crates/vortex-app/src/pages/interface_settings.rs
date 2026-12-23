//! The shell's parts of Settings → Interface: "Language" (`util/i18n`,
//! `SettingsInterface.tsx`), "Run Vortex RS when my computer starts" and
//! "Start Vortex RS in the background (Minimized)" (`settings.automation`),
//! "Notifications" ("Reset suppressed notifications") and "Dashlets"
//! (`dashboard/views/Settings.tsx`).

use gpui_kit::component::radio::Radio;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::engine::Level;

use crate::app::MainView;
use crate::i18n::{t, tr};
use crate::nav;
use crate::pages::settings::section;
use crate::theme::palette;

impl MainView {
    /// "Language": the languages there are files for; applied at once.
    pub fn render_language_setting(&mut self, cx: &mut Context<Self>) -> Div {
        let current = self.engine.snapshot().settings.interface.language.clone();
        let languages = crate::i18n::languages(&self.engine.paths.root);
        section("Language", "When you select a language for the first time you may have to restart Vortex.").child(div().flex().flex_row().flex_wrap().gap_4().children(
            languages.into_iter().map(|(code, name)| {
                let pick = code.clone();
                nav::control(Radio::new(SharedString::from(format!("lang-{code}"))).label(name).checked(code == current).on_click(cx.listener(move |this, _: &bool, _, cx| {
                    let lang = pick.clone();
                    let _ = this.engine.update_settings(|s| s.interface.language = lang.clone());
                    crate::i18n::set_language(&this.engine.paths.root, &lang);
                    #[cfg(target_os = "macos")]
                    crate::mac_menu::show(cx);
                    cx.refresh_windows();
                    cx.notify();
                })))
            }),
        ))
    }

    /// Start-up, notifications and dashlets.
    pub fn render_interface_extras(&mut self, cx: &mut Context<Self>) -> Vec<Div> {
        let p = palette();
        let interface = self.engine.snapshot().settings.interface.clone();
        let suppressed = self.engine.snapshot().settings.suppressed.len();

        let startup = section("Start-up", "")
            .child(nav::control(Switch::new("run-on-startup").label(t("Run Vortex RS when my computer starts")).checked(interface.run_on_startup).on_click(cx.listener(
                |this, checked: &bool, _, cx| {
                    let on = *checked;
                    let minimized = this.engine.snapshot().settings.interface.start_minimized;
                    match crate::tray::set_autostart(on, minimized) {
                        Ok(()) => {
                            let _ = this.engine.update_settings(|s| s.interface.run_on_startup = on);
                        }
                        Err(e) => this.engine.notify(Level::Error, format!("{e:#}")),
                    }
                    cx.notify();
                },
            ))))
            .when(interface.run_on_startup && cfg!(windows), |d| {
                d.child(nav::control(Switch::new("start-minimized").label(t("Start Vortex RS in the background (Minimized)")).checked(interface.start_minimized).on_click(
                    cx.listener(|this, checked: &bool, _, cx| {
                        let minimized = *checked;
                        match crate::tray::set_autostart(true, minimized) {
                            Ok(()) => {
                                let _ = this.engine.update_settings(|s| s.interface.start_minimized = minimized);
                            }
                            Err(e) => this.engine.notify(Level::Error, format!("{e:#}")),
                        }
                        cx.notify();
                    }),
                )))
            });

        let notifications = section("Notifications", "").child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(nav::button("reset-suppressed").small().outline().label(t("Reset suppressed notifications")).disabled(suppressed == 0).on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        this.engine.reset_suppressed_notifications();
                        cx.notify();
                    },
                )))
                .child(div().text_size(px(12.)).text_color(p.text_subdued).child(format!(
                    "({})",
                    tr("{{ count }} notification is being suppressed", &[("count", suppressed.to_string())])
                ))),
        );

        let dashlets = section("Dashlets", "Enable Dashboard Widgets").child(div().flex().flex_col().gap_2().children(
            crate::pages::dashboard::DASHLETS.iter().filter(|d| d.closable).map(|def| {
                let title = def.title;
                nav::control(Switch::new(SharedString::from(format!("dashlet-{title}"))).label(t(title)).checked(interface.dashlet_enabled(def)).on_click(cx.listener(
                    move |this, checked: &bool, _, cx| {
                        let on = *checked;
                        let _ = this.engine.update_settings(|s| s.interface.set_dashlet_enabled(title, on));
                        cx.notify();
                    },
                )))
            }),
        ));

        vec![startup, notifications, dashlets]
    }
}
