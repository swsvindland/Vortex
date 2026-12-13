//! Dashboard (`R/extensions/dashboard`): a few dashlets.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{IconName, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::app::{MainView, Page};
use crate::pages::{page_body, page_header};
use crate::theme::palette;
use crate::widgets::{icon, label_value, panel, section_title};

impl MainView {
    pub fn render_dashboard(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let s = self.engine.snapshot();
        let game = s.game.clone();
        let mods = s.game_state.mods.len();
        let enabled = s.game_state.mods.values().filter(|m| m.enabled).count();
        let collections = s.game_state.collections.len();
        let downloads = s.downloads.files.len();
        let user = s.user.clone();
        let last_deploy = s.last_deploy.clone();
        let running: Vec<(String, String, usize, usize)> = s
            .installs
            .iter()
            .filter(|i| i.stage.is_running())
            .map(|i| (i.slug.clone(), i.name.clone(), i.done_count(), i.members.len()))
            .collect();
        drop(s);

        let stat = |label: &'static str, value: String, ic: &'static str| {
            panel()
                .flex_1()
                .p_4()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .child(icon(ic).with_size(px(28.)).text_color(p.primary))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(div().text_size(px(22.)).font_weight(FontWeight::SEMIBOLD).child(value))
                        .child(div().text_size(px(12.)).text_color(p.text_subdued).child(label)),
                )
        };

        let game_card = panel()
            .p_4()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_title("Managed game"))
            .map(|d| match &game {
                Some(g) => d
                    .child(div().text_size(px(18.)).font_weight(FontWeight::MEDIUM).child(g.name.clone()))
                    .child(label_value("Folder", g.dir.as_ref().map(|d| d.display().to_string()).unwrap_or_else(|| "Not found: set it in Games".into())))
                    .child(label_value("Store", g.store.as_ref().map(|s| format!("{s:?}")).unwrap_or_else(|| "–".into())))
                    .when_some(last_deploy.clone(), |d, ld| {
                        d.child(label_value(
                            "Last applied",
                            format!("{} · {} files linked in {:.1}s", crate::fmt::ago(ld.at), ld.report.linked + ld.report.unchanged, ld.took.as_secs_f32()),
                        ))
                    }),
                None => d.child(div().text_color(p.text_subdued).child("No game selected")),
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .pt_2()
                    .child(Button::new("dash-mods").small().outline().label("Mods").on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.go(Page::Mods, window, cx))))
                    .child(
                        Button::new("dash-collections")
                            .small()
                            .primary()
                            .icon(IconName::Plus)
                            .label("Install a collection")
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.go(Page::Collections, window, cx))),
                    ),
            );

        let account_card = panel()
            .p_4()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_title("Nexus Mods"))
            .map(|d| match &user {
                Some(u) => d
                    .child(div().text_size(px(16.)).child(u.name.clone()))
                    .child(div().text_size(px(12.)).text_color(p.text_subdued).child(if u.is_premium {
                        "Premium: downloads start automatically, at full speed."
                    } else {
                        "Free account: each file needs a click on the website (\"Slow download\"), like in Vortex."
                    })),
                None => d.child(div().text_size(px(12.)).text_color(p.text_subdued).child("Not logged in. You need to log in to download from Nexus Mods.")).child(
                    Button::new("dash-login").small().primary().label("Log in").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.login_open = true;
                        cx.notify();
                    })),
                ),
            });

        let running_card = (!running.is_empty()).then(|| {
            panel().p_4().flex().flex_col().gap_2().child(section_title("Installing now")).children(running.into_iter().map(|(slug, name, done, total)| {
                div()
                    .id(SharedString::from(format!("dash-run-{slug}")))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .cursor_pointer()
                    .child(div().flex().flex_row().justify_between().text_size(px(12.)).child(name).child(format!("{done}/{total}")))
                    .child(crate::widgets::progress_bar(done as f32 / total.max(1) as f32, p.legacy_orange))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.selected_collection = Some(slug.clone());
                        this.go(Page::Collections, window, cx);
                    }))
            }))
        });

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(page_header("layout-dashboard", "Dashboard", "Your games and mods at a glance.", div()))
            .child(
                page_body("dashboard-body")
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_3()
                            .child(stat("Mods installed", mods.to_string(), "puzzle"))
                            .child(stat("Enabled", enabled.to_string(), "toggle-right"))
                            .child(stat("Collections", collections.to_string(), "library"))
                            .child(stat("Downloads", downloads.to_string(), "download")),
                    )
                    .when_some(running_card, |d, c| d.child(c))
                    .child(div().flex().flex_row().gap_3().child(div().flex_1().child(game_card)).child(div().w(px(360.)).child(account_card))),
            )
            .into_any_element()
    }
}
