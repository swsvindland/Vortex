//! Settings (`R/views/Settings.tsx`): account, downloads, link handling, folders.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, IconName, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::engine::Level;

use crate::app::MainView;
use crate::pages::{page_body, page_header};
use crate::theme::palette;
use crate::widgets::label_value;

fn section(title: &'static str, hint: &'static str) -> Div {
    let p = palette();
    div()
        .flex()
        .flex_col()
        .gap_3()
        .pb_6()
        .border_b_1()
        .border_color(p.stroke_weak)
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_size(px(14.)).font_weight(FontWeight::MEDIUM).text_color(p.text_strong).child(title))
                .child(div().text_size(px(12.)).text_color(p.text_subdued).child(hint)),
        )
}

impl MainView {
    pub fn render_settings(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let (settings, user, login_error, logging_in) = {
            let s = self.engine.snapshot();
            (s.settings.clone(), s.user.clone(), s.login_error.clone(), s.logging_in)
        };
        let handler = crate::nxm_handler::current();
        let handler_ours = crate::nxm_handler::is_ours();
        let paths = self.engine.paths.clone();
        let game_id = self.engine.game().map(|g| g.id().to_string()).unwrap_or_else(|| "cyberpunk2077".into());

        let account = section("Nexus Mods account", "Vortex RS uses a personal API key. It is stored on this computer only.").map(|d| match &user {
            Some(u) => d
                .child(label_value("Logged in as", format!("{} ({})", u.name, if u.is_premium { "Premium" } else { "free account" })))
                .child(
                    Button::new("logout")
                        .small()
                        .outline()
                        .label("Log out")
                        .w(px(120.))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            let _ = this.engine.logout();
                            cx.notify();
                        })),
                ),
            None => d
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .child(div().w(px(420.)).child(Input::new(&self.api_key).mask_toggle()))
                        .child(
                            Button::new("settings-login")
                                .primary()
                                .label("Log in")
                                .loading(logging_in)
                                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.submit_api_key(window, cx))),
                        )
                        .child(
                            Button::new("settings-keys")
                                .ghost()
                                .icon(IconName::ExternalLink)
                                .label("Get your API key")
                                .on_click(|_, _, cx| cx.open_url(vortex_core::nexus::API_KEYS_PAGE)),
                        ),
                )
                .when_some(login_error, |d, e| d.child(div().text_size(px(12.)).text_color(p.danger).child(e))),
        });

        let n = settings.max_parallel_downloads;
        let downloads = section(
            "Downloads",
            "How many files download at once. Vortex downloads one at a time; more is faster on a good connection (Premium only).",
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(div().w(px(200.)).text_size(px(12.)).child("Parallel downloads"))
                .child(Button::new("dl-minus").small().outline().icon(IconName::Minus).disabled(n <= 1).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let _ = this.engine.update_settings(|s| s.max_parallel_downloads = n.saturating_sub(1).max(1));
                    cx.notify();
                })))
                .child(div().w(px(32.)).text_center().child(n.to_string()))
                .child(Button::new("dl-plus").small().outline().icon(IconName::Plus).disabled(n >= 16).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let _ = this.engine.update_settings(|s| s.max_parallel_downloads = (n + 1).min(16));
                    cx.notify();
                })))
                .child(div().text_size(px(11.)).text_color(p.text_subdued).child("Lowering it takes effect after a restart.")),
        )
        .child(
            Switch::new("reuse-vortex")
                .label("Reuse archives already in Vortex's download folder (read-only, matched by MD5)")
                .checked(settings.reuse_vortex_downloads)
                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                    let v = *checked;
                    let _ = this.engine.update_settings(|s| s.reuse_vortex_downloads = v);
                    cx.notify();
                })),
        )
        .child(label_value(
            "Vortex downloads",
            settings.vortex_downloads_root().map(|p| p.display().to_string()).unwrap_or_else(|| "Not found".into()),
        ));

        // Upstream's plugin settings (Settings → Interface → Plugins: "Sort automatically").
        let plugins = section(
            "Plugins",
            "Bethesda games: LOOT sorts the plugin load order with its masterlist and your rules. A collection install always sorts once at its end.",
        )
        .child(
            Switch::new("loot-autosort")
                .label("Sort plugins automatically after each deployment")
                .checked(settings.plugins_auto_sort)
                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                    let v = *checked;
                    let _ = this.engine.update_settings(|s| s.plugins_auto_sort = v);
                    cx.notify();
                })),
        );

        let links = section(
            "Mod manager links",
            "The website's \"Vortex\" and \"Mod manager download\" buttons open nxm:// links. Point them at Vortex RS to send downloads and collections here. This replaces Vortex as the handler; Vortex can take them back from its own settings.",
        )
        .child(label_value("Opens with", handler.clone().unwrap_or_else(|| "Nothing registered".into())))
        .child(
            div().flex().flex_row().gap_2().child(
                Button::new("register-nxm")
                    .small()
                    .map(|b| if handler_ours { b.outline() } else { b.primary() })
                    .label(if handler_ours { "Vortex RS handles nxm links" } else { "Handle nxm links with Vortex RS" })
                    .disabled(handler_ours)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        match crate::nxm_handler::register() {
                            Ok(()) => this.engine.notify(Level::Success, "Vortex RS now opens nxm:// links"),
                            Err(e) => this.engine.notify(Level::Error, format!("Could not register the link handler: {e:#}")),
                        }
                        cx.notify();
                    })),
            ),
        );

        let staging = paths.staging(&game_id);
        let downloads_dir = paths.downloads(&game_id);
        let logs = paths.log_dir();
        let root = paths.root.clone();
        let folders = section("Folders", "Mods are staged here and hardlinked into the game folder, so keep them on the same drive as the game.")
            .child(folder_row("Data", root, cx))
            .child(folder_row("Mod staging", staging, cx))
            .child(folder_row("Downloads", downloads_dir, cx))
            .child(folder_row("Logs", logs, cx));

        let keys = section("Keyboard and controller", "Every page works from the keyboard; on Steam Deck, Steam Input maps the controller to these keys.").child(
            div().flex().flex_col().gap_1().text_size(px(12.)).text_color(p.text_subdued).children(
                [
                    ("Ctrl+1 … Ctrl+5", "Dashboard, Mods, Collections, Downloads, Games"),
                    ("Ctrl+Tab / Ctrl+Shift+Tab", "Next / previous page"),
                    ("Up / Down, Space", "Move in the mod list, enable or disable"),
                    ("Ctrl+F", "Search mods"),
                    ("Ctrl+D", "Apply (deploy)"),
                    ("Ctrl+B", "Collapse the menu"),
                    ("Tab / Shift+Tab", "Move between controls"),
                ]
                .into_iter()
                .map(|(k, v)| div().flex().flex_row().gap_3().child(div().w(px(200.)).text_color(p.text_strong).child(k)).child(v)),
            ),
        );

        let about = section("About", "Vortex RS is a Rust port of Vortex (GPL-3.0). Not affiliated with Nexus Mods.")
            .child(label_value("Version", env!("CARGO_PKG_VERSION")))
            .child(label_value("Ported from upstream", include_str!("../../../../UPSTREAM_BASE").trim().chars().take(12).collect::<String>()));

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(page_header("settings", "Settings", "Configure Vortex RS.", div()))
            .child(page_body("settings-body").child(account).child(downloads).child(plugins).child(links).child(folders).child(keys).child(about))
            .into_any_element()
    }
}

fn folder_row(label: &'static str, path: std::path::PathBuf, cx: &mut Context<MainView>) -> impl IntoElement {
    let p = palette();
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_3()
        .text_size(px(12.))
        .child(div().w(px(120.)).text_color(p.text_subdued).child(label))
        .child(div().flex_1().min_w_0().truncate().child(path.display().to_string()))
        .child(
            Button::new(SharedString::from(format!("open-{label}")))
                .xsmall()
                .ghost()
                .icon(IconName::FolderOpen)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.open_path(&path, cx))),
        )
}
