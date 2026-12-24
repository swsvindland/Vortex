//! Health Check page (upstream `health_check`'s `HealthCheckPage`):
//! warnings for files that enabled files need (`health_files.rs`), and
//! suggestions for mods that installed Nexus Mods mods list as
//! requirements and that aren't installed.

use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::Sizable as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::health_check::file_requirements::FileIssue;
use vortex_core::health_check::{HealthSettings, HealthView, MissingRequirement};

use crate::app::MainView;
use crate::i18n::{t, tr};
use crate::nav::{self, Nav as _};
use crate::pages::health_files::install_all;
use crate::pages::{page_body, page_header};
use crate::theme::palette;
use crate::widgets::{empty_state, icon, panel, pill};

/// A section's title with the number of its entries, and its description.
fn section_head(key: &str, count: usize) -> Div {
    let p = palette();
    div().flex().flex_row().items_center().gap_2().child(
        div()
            .flex_1()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .text_size(px(15.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(t(&format!("{key}::title")))
                    .child(div().text_color(p.text_subdued).child(count.to_string())),
            )
            .child(div().text_size(px(12.)).text_color(p.text_subdued).child(t(&format!("{key}::description")))),
    )
}

impl MainView {
    pub fn render_health_check(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let (view, settings, premium) = {
            let s = self.engine.snapshot();
            (s.health.clone(), s.settings.health_check.clone(), s.user.as_ref().is_some_and(|u| u.is_premium))
        };
        let (mods, files) = (settings.mod_requirements_enabled, settings.file_requirements_enabled);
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
                let toggle = |text: &str, on: bool, set: fn(&mut HealthSettings, bool)| {
                    let engine = engine.clone();
                    PopupMenuItem::new(t(text)).checked(on).on_click(move |_, _, _| {
                        let _ = engine.update_settings(|s| set(&mut s.health_check, !on));
                        engine.request_health_check(true);
                    })
                };
                menu.item(PopupMenuItem::label(t("settings::title")))
                    .item(toggle("settings::mod_requirements", mods, |s, on| s.mod_requirements_enabled = on))
                    .item(toggle("settings::file_requirements", files, |s, on| s.file_requirements_enabled = on))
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
        } else if !mods && !files {
            empty_state("heart-pulse", t("Every check is turned off"), t("Turn one on under Settings to check your mods.")).into_any_element()
        } else if view.last_run.is_none() {
            empty_state("heart-pulse", if view.running { "Checking…" } else { "Health Check" }, "Click Refresh to check your mods.").into_any_element()
        } else {
            self.render_health_entries(&view, &settings, premium, cx)
        };
        div().size_full().flex().flex_col().child(header).child(body).into_any_element()
    }

    fn render_health_entries(&mut self, view: &HealthView, settings: &HealthSettings, premium: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let hidden_tab = self.mods_ui.health_hidden_tab;
        let (hidden, active): (Vec<MissingRequirement>, Vec<_>) = view.missing.iter().cloned().partition(|m| m.hidden);
        let (hidden_files, active_files): (Vec<FileIssue>, Vec<_>) = view.file_issues(settings).into_iter().partition(|i| i.hidden);
        let (active_count, hidden_count) = (active.len() + active_files.len(), hidden.len() + hidden_files.len());
        let (shown, shown_files) = if hidden_tab { (hidden, hidden_files) } else { (active, active_files) };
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
            .child(tab("health-tab-active", format!("Active ({})", active_count), !hidden_tab).nav().on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.mods_ui.health_hidden_tab = false;
                cx.notify();
            })))
            .child(tab("health-tab-hidden", format!("Hidden ({})", hidden_count), hidden_tab).nav().on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.mods_ui.health_hidden_tab = true;
                cx.notify();
            })));

        let mut list = page_body("health-body").child(tabs);
        for e in &view.errors {
            list = list.child(div().text_size(px(12.)).text_color(p.warning).child(e.clone()));
        }
        if shown.is_empty() && shown_files.is_empty() {
            list = list.child(if hidden_tab {
                empty_state("eye-off", t("listing::no_results_hidden::title"), "").into_any_element()
            } else {
                empty_state("circle-check", t("listing::no_results_active::title"), t("listing::no_results_active::message")).into_any_element()
            });
        }
        let hide_all = t(if hidden_tab { "Unhide all" } else { "Hide all" });
        // Upstream installs all with one click for Premium members only.
        let all_button = |id: &'static str, count: usize| {
            let show = premium && !hidden_tab && count > 1;
            show.then(|| nav::button(id).small().primary().label(tr("actions::install_all", &[("count", count.to_string())])))
        };
        if !shown_files.is_empty() {
            let fixes = install_all(&shown_files);
            let issues = shown_files.clone();
            let hide = nav::button("health-files-hide-all").small().ghost().label(hide_all.clone()).on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    this.engine.set_file_issues_hidden(&issues, !hidden_tab);
                    cx.notify();
                },
            ));
            let install = all_button("health-files-install-all", fixes.len())
                .map(|b| b.on_click(cx.listener(move |this, _: &ClickEvent, _, _| this.engine.apply_fixes(fixes.clone()))));
            list = list.child(section_head("listing::section::warning", shown_files.len()).child(hide).children(install));
            for (k, issue) in shown_files.iter().enumerate() {
                list = list.child(self.render_file_issue(k, issue, premium, cx));
            }
        }
        if !shown.is_empty() {
            let all: Vec<(u64, String)> = shown.iter().map(|m| (m.required_by_mod_id, m.id.clone())).collect();
            let hide = nav::button("health-hide-all").small().ghost().label(hide_all).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.engine.set_requirement_hidden(&all, !hidden_tab);
                cx.notify();
            }));
            let installable = shown.clone();
            let install = all_button("health-install-all", installable.len()).map(|b| {
                b.on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
                    for r in &installable {
                        this.engine.install_requirement(r);
                    }
                }))
            });
            list = list.child(section_head("listing::section::suggestion", shown.len()).child(hide).children(install));
            for (k, r) in shown.iter().enumerate() {
                list = list.child(self.render_requirement(k, r, premium, cx));
            }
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
