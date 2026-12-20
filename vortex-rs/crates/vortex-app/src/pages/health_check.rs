//! Health Check page (upstream `health_check`'s `HealthCheckPage`):
//! suggestions for mods that installed Nexus Mods mods list as
//! requirements and that aren't installed.

use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::Sizable as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::health_check::MissingRequirement;

use crate::app::MainView;
use crate::nav::{self, Nav as _};
use crate::pages::{page_body, page_header};
use crate::theme::palette;
use crate::widgets::{empty_state, icon, panel, pill};

impl MainView {
    pub fn render_health_check(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let (view, enabled, premium) = {
            let s = self.engine.snapshot();
            (s.health.clone(), s.settings.health_check.mod_requirements_enabled, s.user.as_ref().is_some_and(|u| u.is_premium))
        };
        let hidden_tab = self.mods_ui.health_hidden_tab;
        let engine = self.engine.clone();
        let actions = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .justify_end()
            .items_center()
            .gap_2()
            .child(pill("Beta", p.info_weak, p.text_strong))
            .when_some(view.last_run, |d, t| {
                d.child(div().text_size(px(12.)).text_color(p.text_subdued).child(format!("Last updated: {}", crate::fmt::ago(t))))
            })
            .child(
                nav::button("health-refresh")
                    .ghost()
                    .small()
                    .icon(icon("refresh-cw"))
                    .label("Refresh")
                    .loading(view.running)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, _| this.engine.request_health_check(true))),
            )
            .child(nav::button("health-settings").ghost().small().icon(icon("settings")).label("Settings").dropdown_menu(move |menu, _, _| {
                let engine = engine.clone();
                menu.item(PopupMenuItem::label("Health Check (Beta)")).item(
                    PopupMenuItem::new("Missing mod requirements suggestions").checked(enabled).on_click(move |_, _, _| {
                        let _ = engine.update_settings(|s| s.health_check.mod_requirements_enabled = !enabled);
                        engine.request_health_check(true);
                    }),
                )
            }));
        let header = page_header("heart-pulse", "Health Check", "Review your Loadout for any issues and learn how to resolve them if needed.", actions);

        let body = if view.logged_out {
            empty_state(
                "heart-pulse",
                "Additional checks available",
                "Health Check found no issues in the checks it could run. Log in to also check for missing Nexus Mods requirements.",
            )
            .child(nav::button("health-login").primary().label("Log in to complete Health Check").on_click(cx.listener(
                |this, _: &ClickEvent, _, cx| {
                    this.login_open = true;
                    cx.notify();
                },
            )))
            .into_any_element()
        } else if !enabled {
            empty_state("heart-pulse", "Mod requirements check disabled", "Turn on \"Missing mod requirements suggestions\" under Settings to check them.")
                .into_any_element()
        } else if view.last_run.is_none() {
            empty_state("heart-pulse", if view.running { "Checking…" } else { "Health Check" }, "Click Refresh to check your mods.").into_any_element()
        } else {
            self.render_health_suggestions(&view, hidden_tab, premium, cx)
        };
        div().size_full().flex().flex_col().child(header).child(body).into_any_element()
    }

    fn render_health_suggestions(&mut self, view: &vortex_core::health_check::HealthView, hidden_tab: bool, premium: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let active: Vec<MissingRequirement> = view.missing.iter().filter(|m| !m.hidden).cloned().collect();
        let hidden: Vec<MissingRequirement> = view.missing.iter().filter(|m| m.hidden).cloned().collect();
        let shown = if hidden_tab { &hidden } else { &active };
        let tab = |id: &'static str, label: String, on: bool| {
            div()
                .id(id)
                .px_3()
                .py_1()
                .rounded(px(4.))
                .text_size(px(13.))
                .cursor_pointer()
                .text_color(if on { p.text_strong } else { p.text_subdued })
                .when(on, |d| d.bg(p.surface_high))
                .hover(|s| s.bg(p.surface_mid))
                .child(label)
        };
        let tabs = div()
            .flex()
            .flex_row()
            .gap_2()
            .child(tab("health-tab-active", format!("Active ({})", active.len()), !hidden_tab).nav().on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.mods_ui.health_hidden_tab = false;
                cx.notify();
            })))
            .child(tab("health-tab-hidden", format!("Hidden ({})", hidden.len()), hidden_tab).nav().on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.mods_ui.health_hidden_tab = true;
                cx.notify();
            })));

        let all: Vec<(u64, String)> = shown.iter().map(|m| (m.required_by_mod_id, m.id.clone())).collect();
        let installable: Vec<MissingRequirement> = active.clone();
        let section = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .child(div().text_size(px(15.)).font_weight(FontWeight::MEDIUM).child("Suggestions"))
                    .child(div().text_size(px(12.)).text_color(p.text_subdued).child("Changes that may improve your loadout or add optional extras.")),
            )
            .when(!shown.is_empty(), |d| {
                d.child(nav::button("health-hide-all").small().ghost().label(if hidden_tab { "Unhide all" } else { "Hide all" }).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        this.engine.set_requirement_hidden(&all, !hidden_tab);
                        cx.notify();
                    },
                )))
            })
            .when(premium && !hidden_tab && installable.len() > 1, |d| {
                let n = installable.len();
                d.child(nav::button("health-install-all").small().primary().label(format!("1-click install all ({n})")).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, _| {
                        for r in &installable {
                            this.engine.install_requirement(r);
                        }
                    },
                )))
            });

        let mut list = page_body("health-body").child(tabs).child(section);
        for e in &view.errors {
            list = list.child(div().text_size(px(12.)).text_color(p.warning).child(e.clone()));
        }
        if shown.is_empty() {
            list = list.child(if hidden_tab {
                empty_state("eye-off", "No hidden items", "").into_any_element()
            } else {
                empty_state("circle-check", "Health check passed", "Ready for gaming").into_any_element()
            });
        }
        for (k, r) in shown.iter().enumerate() {
            list = list.child(self.render_requirement(k, r, premium, cx));
        }
        list.into_any_element()
    }

    fn render_requirement(&mut self, k: usize, r: &MissingRequirement, premium: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let file = match &r.main_file.version {
            Some(v) if !v.is_empty() => format!("{} ({v})", r.main_file.name),
            _ => r.main_file.name.clone(),
        };
        let (mod_url, by_url) = (r.mod_url.clone(), r.required_by_url.clone());
        let (install, hide) = (r.clone(), (r.required_by_mod_id, r.id.clone()));
        let hidden = r.hidden;
        panel()
            .p_4()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(icon("circle-alert").with_size(px(16.)).text_color(p.warning))
                    .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child("Missing mod may be required for:"))
                    .child(
                        div()
                            .id(("health-by", k))
                            .text_size(px(13.))
                            .text_color(p.info)
                            .cursor_pointer()
                            .child(r.required_by_name.clone())
                            .nav().on_click(move |_, _, cx| cx.open_url(&by_url)),
                    ),
            )
            .child(div().text_size(px(12.)).text_color(p.text_moderate).child(match &r.notes {
                Some(n) => format!("Author note: {n}"),
                None => "May require this additional mod file to be installed to work correctly:".to_string(),
            }))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .text_size(px(12.))
                    .child("Missing mod:")
                    .child(div().id(("health-mod", k)).text_color(p.info).cursor_pointer().child(r.mod_name.clone()).nav().on_click(move |_, _, cx| cx.open_url(&mod_url)))
                    .child(div().text_color(p.text_subdued).child(format!("· {file}"))),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .when(!hidden, |d| {
                        d.child(
                            nav::button(("health-install", k))
                                .small()
                                .primary()
                                .label(if premium { "1-click install" } else { "Install via mod page" })
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, _| this.engine.install_requirement(&install))),
                        )
                    })
                    .child(nav::button(("health-hide", k)).small().ghost().label(if hidden { "Unhide" } else { "Hide" }).on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            this.engine.set_requirement_hidden(std::slice::from_ref(&hide), !hidden);
                            cx.notify();
                        },
                    ))),
            )
            .into_any_element()
    }
}
