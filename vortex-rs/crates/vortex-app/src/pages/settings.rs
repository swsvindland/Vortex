//! Settings (`R/views/Settings.tsx`), in upstream's tabs: Interface (account,
//! links, plugins, automation), Downloads (folder, parallel downloads), Mods
//! (staging folder, deployment method), Workarounds (database backups).
//! Also the dialogs that go with them: folder-move progress, "Move
//! Deployment", "Missing staging folder", "Select backup", "Confirm" and
//! "Data corrupted".

use std::path::PathBuf;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::radio::Radio;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, IconName, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::backups::{BackupInfo, BackupKind};
use vortex_core::deploy::DeployMethod;
use vortex_core::engine::Level;
use vortex_core::storage::{self, Validation};
use vortex_core::storage_ops::StateProblem;

use crate::app::MainView;
use crate::i18n::{t, tr};
use crate::nav::{self, Nav as _};
use crate::pages::{page_body, page_header};
use crate::theme::palette;
use crate::widgets::{label_value, progress_bar};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum SettingsTab {
    #[default]
    Interface,
    Downloads,
    Mods,
    /// `theme-switcher`'s page (`pages/theme_settings.rs`).
    Theme,
    Workarounds,
    /// The Cyberpunk extension's own tab, while Cyberpunk is managed.
    V2077,
}

impl SettingsTab {
    const ALL: [SettingsTab; 6] = [Self::Interface, Self::Downloads, Self::Mods, Self::Theme, Self::Workarounds, Self::V2077];
    fn label(self) -> &'static str {
        match self {
            Self::Interface => "Interface",
            Self::Downloads => "Downloads",
            Self::Mods => "Mods",
            Self::Theme => "Theme",
            Self::Workarounds => "Workarounds",
            Self::V2077 => "V2077 Settings",
        }
    }

    fn visible(self, game_id: Option<&str>) -> bool {
        match self {
            Self::V2077 => game_id == Some("cyberpunk2077"),
            _ => true,
        }
    }
}

/// What the Settings page and its dialogs keep between frames.
pub struct SettingsUi {
    pub tab: SettingsTab,
    staging_input: Entity<InputState>,
    downloads_input: Entity<InputState>,
    /// The game whose staging folder the input shows.
    staging_for: Option<String>,
    downloads_filled: bool,
    /// The deployment method picked in the list, before Apply.
    method_choice: Option<DeployMethod>,
    /// "Move Deployment" asks first.
    confirm_move: bool,
    /// "Missing staging folder": the folder to start anew in.
    missing_staging: Option<String>,
    /// "Select backup": the backups and the one picked.
    restore_choices: Option<(Vec<BackupInfo>, Option<PathBuf>)>,
    /// "Confirm": the backup to restore and when it was made.
    confirm_restore: Option<(PathBuf, String)>,
    /// The "Data corrupted" dialog was closed.
    problems_dismissed: bool,
}

impl SettingsUi {
    pub fn new(window: &mut Window, cx: &mut Context<MainView>) -> Self {
        Self {
            tab: SettingsTab::default(),
            staging_input: cx.new(|cx| InputState::new(window, cx).placeholder(storage::default_staging_pattern())),
            downloads_input: cx.new(|cx| InputState::new(window, cx).placeholder(storage::default_downloads_pattern())),
            staging_for: None,
            downloads_filled: false,
            method_choice: None,
            confirm_move: false,
            missing_staging: None,
            restore_choices: None,
            confirm_restore: None,
            problems_dismissed: false,
        }
    }
}

pub(crate) fn section(title: &'static str, hint: &'static str) -> Div {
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
                .child(div().text_size(px(14.)).font_weight(FontWeight::MEDIUM).text_color(p.text_strong).child(crate::i18n::t(title)))
                .when(!hint.is_empty(), |d| d.child(div().text_size(px(12.)).text_color(p.text_subdued).child(crate::i18n::t(hint)))),
        )
}

fn hint(text: impl Into<SharedString>) -> Div {
    div().text_size(px(12.)).text_color(palette().text_subdued).child(text.into())
}

/// A validation message under a folder input, coloured by how bad it is.
fn validation_line(v: &Validation) -> Option<Div> {
    let p = palette();
    let color = if v.is_error() { p.danger } else { p.warning };
    v.message().map(|m| div().text_size(px(12.)).text_color(color).child(m.to_string()))
}

fn local_time(t: chrono::DateTime<chrono::Utc>) -> String {
    t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()
}

impl MainView {
    pub fn render_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let game_id = self.engine.game().map(|g| g.id());
        if !self.settings_ui.tab.visible(game_id) {
            self.settings_ui.tab = SettingsTab::Interface;
        }
        let tab = self.settings_ui.tab;
        let body = match tab {
            SettingsTab::Interface => self.settings_interface(cx),
            SettingsTab::Downloads => self.settings_downloads(window, cx),
            SettingsTab::Mods => self.settings_mods(window, cx),
            SettingsTab::Theme => self.render_theme_settings(window, cx),
            SettingsTab::Workarounds => self.settings_workarounds(cx),
            SettingsTab::V2077 => self.settings_v2077(cx),
        };
        let tabs = div()
            .flex()
            .flex_row()
            .gap_4()
            .px_6()
            .flex_shrink_0()
            .border_b_1()
            .border_color(p.stroke_weak)
            .children(SettingsTab::ALL.into_iter().filter(|t| t.visible(game_id)).map(|t| {
                let active = tab == t;
                div()
                    .id(SharedString::from(format!("settings-tab-{}", t.label())))
                    .py_2()
                    .text_size(px(13.))
                    .cursor_pointer()
                    .text_color(if active { p.text_strong } else { p.text_subdued })
                    .when(active, |d| d.border_b_2().border_color(p.primary))
                    .hover(|s| s.text_color(p.text_strong))
                    .child(crate::i18n::t(t.label()))
                    .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.settings_ui.tab = t;
                        cx.notify();
                    }))
            }));
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(page_header("settings", "Settings", "Configure Vortex RS.", div()))
            .child(tabs)
            .child(body)
            .into_any_element()
    }

    fn settings_interface(&mut self, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = palette();
        let (settings, user, login_error, logging_in) = {
            let s = self.engine.snapshot();
            (s.settings.clone(), s.user.clone(), s.login_error.clone(), s.logging_in)
        };
        let handler = crate::nxm_handler::current();
        let handler_ours = crate::nxm_handler::is_ours();

        let account = section("Nexus Mods account", "Vortex RS uses a personal API key. It is stored on this computer only.").map(|d| match &user {
            Some(u) => d
                .child(label_value(t("Logged in as"), format!("{} ({})", u.name, if u.is_premium { t("Premium") } else { t("free account") })))
                .child(
                    nav::button("logout")
                        .small()
                        .outline()
                        .label(t("Log out"))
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
                        .child(div().w(px(420.)).child(nav::text_field(Input::new(&self.api_key).mask_toggle())))
                        .child(
                            nav::button("settings-login")
                                .primary()
                                .label(t("Log in"))
                                .loading(logging_in)
                                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.submit_api_key(window, cx))),
                        )
                        .child(
                            nav::button("settings-keys")
                                .ghost()
                                .icon(IconName::ExternalLink)
                                .label(t("Get your API key"))
                                .on_click(|_, _, cx| cx.open_url(vortex_core::nexus::API_KEYS_PAGE)),
                        ),
                )
                .when_some(login_error, |d, e| d.child(div().text_size(px(12.)).text_color(p.danger).child(e))),
        });

        // Upstream "Automation" (Settings → Interface).
        let automation = section("Automation", "What happens after a mod is installed.")
            .child(
                nav::control(Switch::new("auto-enable")
                    .label(t("Enable Mods when installed (in current profile)"))
                    .checked(settings.auto_enable)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        let v = *checked;
                        let _ = this.engine.update_settings(|s| s.auto_enable = v);
                        cx.notify();
                    }))),
            )
            .child(
                nav::control(Switch::new("auto-deploy")
                    .label(t("Deploy Mods when Enabled"))
                    .checked(settings.auto_deploy)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        let v = *checked;
                        let _ = this.engine.update_settings(|s| s.auto_deploy = v);
                        cx.notify();
                    }))),
            )
            .child(hint(
                t("Deploys a mod as soon as it is installed and enabled. Turning mods on or off in the mod list waits for Apply either way."),
            ));

        // Upstream's plugin settings ("Sort automatically").
        let plugins = section(
            "Plugins",
            "Bethesda games: LOOT sorts the plugin load order with its masterlist and your rules. A collection install always sorts once at its end.",
        )
        .child(
            nav::control(Switch::new("loot-autosort")
                .label(t("Sort plugins automatically after each deployment"))
                .checked(settings.plugins_auto_sort)
                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                    let v = *checked;
                    let _ = this.engine.update_settings(|s| s.plugins_auto_sort = v);
                    cx.notify();
                }))),
        )
        // Upstream `gamebryo_plugin_management/views/Settings.tsx`.
        .child(
            nav::control(Switch::new("plugins-auto-enable")
                .label(t("Enable externally added plugins automatically"))
                .checked(settings.plugins_auto_enable)
                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                    let v = *checked;
                    let _ = this.engine.update_settings(|s| s.plugins_auto_enable = v);
                    cx.notify();
                }))),
        )
        .child(div().text_size(px(12.)).text_color(p.text_subdued).child(
            t("If checked, plugins you add to the game directory outside Vortex RS \
             (e.g. when you create one with the Creation Kit) will be enabled automatically."),
        ));

        let links = section(
            "Mod manager links",
            "The website's \"Vortex\" and \"Mod manager download\" buttons open nxm:// links. Point them at Vortex RS to send downloads and collections here. This replaces Vortex as the handler; Vortex can take them back from its own settings.",
        )
        .child(label_value(t("Opens with"), handler.clone().unwrap_or_else(|| t("Nothing registered"))))
        .child(
            div().flex().flex_row().gap_2().child(
                nav::button("register-nxm")
                    .small()
                    .map(|b| if handler_ours { b.outline() } else { b.primary() })
                    .label(if handler_ours { t("Vortex RS handles nxm links") } else { t("Handle nxm links with Vortex RS") })
                    .disabled(handler_ours)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        let registered = crate::nxm_handler::register(cx);
                        let engine = this.engine.clone();
                        cx.spawn(async move |this, cx| {
                            match registered.await {
                                Ok(()) => engine.notify(Level::Success, t("Vortex RS now opens nxm:// links")),
                                Err(e) => engine.notify(Level::Error, tr("Could not register the link handler: {{error}}", &[("error", format!("{e:#}"))])),
                            }
                            let _ = this.update(cx, |_, cx| cx.notify());
                        })
                        .detach();
                    })),
            ),
        );

        #[cfg(target_os = "linux")]
        let links = links.child(
            div()
                .flex()
                .flex_row()
                .gap_2()
                .child(nav::button("menu-entry").small().outline().label(t("Add to the application menu")).on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                    match crate::desktop::install() {
                        Ok(_) => this.engine.notify(Level::Success, t("Vortex RS is in the application menu")),
                        Err(e) => this.engine.notify(Level::Error, tr("Could not add it to the application menu: {{error}}", &[("error", format!("{e:#}"))])),
                    }
                })))
                .child(
                    nav::button("add-to-steam")
                        .small()
                        .outline()
                        .label(t("Add to Steam"))
                        .tooltip(t("Shows Vortex RS in your Steam library, so it opens in Gaming Mode too"))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, _| match crate::desktop::add_to_steam() {
                            Ok(()) => this.engine.notify(Level::Success, t("Steam was asked to add Vortex RS to its library")),
                            Err(e) => this.engine.notify(Level::Error, tr("Could not add it to Steam: {{error}}", &[("error", format!("{e:#}"))])),
                        })),
                ),
        );

        let keys = section("Keyboard and controller", "Every page works from the keyboard and with a controller.").child(
            div().flex().flex_col().gap_1().text_size(px(12.)).text_color(p.text_subdued).children(
                [
                    ("Ctrl+1 … Ctrl+5", "Dashboard, Mods, Collections, Downloads, Games"),
                    ("Ctrl+Tab / Ctrl+Shift+Tab", "Next / previous page"),
                    ("Up / Down, Space", "Move in the mod list, enable or disable"),
                    ("Ctrl+F", "Search mods"),
                    ("Ctrl+D", "Apply (deploy)"),
                    ("Ctrl+B", "Collapse the menu"),
                    ("Tab / Shift+Tab", "Move between controls"),
                    ("D-pad or left stick", "Move the highlight"),
                    ("A, B", "Select, go back"),
                    ("X, Y", "Apply (deploy), search mods"),
                    ("LB / RB (L1 / R1)", "Previous / next page"),
                    ("Right stick, LT / RT", "Scroll"),
                    ("Menu", "Options of the highlighted item"),
                ]
                .into_iter()
                .map(|(k, v)| div().flex().flex_row().gap_3().child(div().w(px(200.)).text_color(p.text_strong).child(crate::app::shortcut(k))).child(t(v))),
            ),
        );

        let about = section("About", "Vortex RS is a Rust port of Vortex (GPL-3.0). Not affiliated with Nexus Mods.")
            .child(label_value(t("Version"), env!("CARGO_PKG_VERSION")))
            .child(label_value(t("Ported from upstream"), include_str!("../../../../UPSTREAM_BASE").trim().chars().take(12).collect::<String>()))
            .child(self.render_about_buttons(cx));

        // Updates and Support live in `updates.rs` and `support.rs`.
        let updates = self.render_update_settings(cx);
        let multi_user = self.render_multi_user_setting(cx);
        let support = self.render_support_settings(cx);

        // Language, start-up, notifications and dashlets (`interface_settings.rs`).
        let language = self.render_language_setting(cx);
        let extras = self.render_interface_extras(cx);
        let import = self.render_import_settings(cx);
        page_body("settings-body")
            .child(language)
            .child(account)
            .child(automation)
            .children(extras)
            .child(plugins)
            .children(self.render_fnis_settings(cx))
            .child(links)
            .child(updates)
            .child(multi_user)
            .child(import)
            .child(support)
            .child(keys)
            .child(about)
    }

    /// The Cyberpunk extension's "V2077 Settings" (`views/settings.tsx`).
    fn settings_v2077(&mut self, cx: &mut Context<Self>) -> Stateful<Div> {
        let settings = self.engine.snapshot().settings.clone();
        let fallback_key = vortex_core::games::cyberpunk2077::FALLBACK_INSTALL_ANYWAYS;
        let fallback = section(
            "V2077 Settings",
            "Usually, when you are installing mods and we can't figure out what you are installing, we will tell \
             you that and let you cancel to make changes or install anyways (and make changes after the fact). This \
             setting hides the prompt we would be showing in that case. Be warned that you could end up installing \
             something wrong if the mod is packaged wrong.",
        )
        .child(
            nav::control(Switch::new("v2077-fallback-install-anyways")
                .label(t("Don't prompt when reaching the fallback installer"))
                .checked(settings.installer_flags.get(fallback_key).copied().unwrap_or(false))
                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                    let v = *checked;
                    let _ = this.engine.update_settings(|s| {
                        s.installer_flags.insert(fallback_key.to_string(), v);
                    });
                    cx.notify();
                }))),
        );
        page_body("settings-body").child(fallback)
    }

    fn settings_downloads(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = palette();
        let settings = self.engine.snapshot().settings.clone();
        let paths = self.engine.paths.clone();
        let current = settings.download_folder.clone().unwrap_or_else(storage::default_downloads_pattern);
        if !self.settings_ui.downloads_filled {
            self.settings_ui.downloads_filled = true;
            let v = current.clone();
            self.settings_ui.downloads_input.update(cx, |s, cx| s.set_value(v, window, cx));
        }
        let typed = self.settings_ui.downloads_input.read(cx).value().trim().to_string();
        let typed_or_default = if typed.is_empty() { storage::default_downloads_pattern() } else { typed.clone() };
        let resolved = storage::resolve_pattern(&typed_or_default, None, &paths.root);
        let validation = storage::validate_downloads(&resolved);
        let changed = typed_or_default != current;

        let folder = section(
            "Downloads Folder",
            "Downloads are kept here, one folder per game. Changing it moves every download there. {USERDATA} is Vortex RS's data folder.",
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap_2()
                .child(div().flex_1().max_w(px(560.)).child(nav::text_field(Input::new(&self.settings_ui.downloads_input))))
                .child(nav::button("downloads-browse").outline().label(t("Browse...")).on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.browse_into(false, window, cx);
                })))
                .child(
                    nav::button("downloads-apply")
                        .primary()
                        .label(t("Apply"))
                        .disabled(!changed || validation.is_error())
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.engine.change_download_folder(typed_or_default.clone());
                            cx.notify();
                        })),
                ),
        )
        .child(label_value(t("Folder"), resolved.display().to_string()))
        .when_some(validation_line(&validation), |d, l| d.child(l));

        let n = settings.max_parallel_downloads;
        let threads = section(
            "Download Threads",
            "How many files download at once. Vortex downloads one at a time; more is faster on a good connection (Premium only).",
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(div().w(px(200.)).text_size(px(12.)).child(t("Parallel downloads")))
                .child(nav::icon_button("dl-minus", 24.).small().outline().icon(IconName::Minus).disabled(n <= 1).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let _ = this.engine.update_settings(|s| s.max_parallel_downloads = n.saturating_sub(1).max(1));
                    cx.notify();
                })))
                .child(div().w(px(32.)).text_center().child(n.to_string()))
                .child(nav::icon_button("dl-plus", 24.).small().outline().icon(IconName::Plus).disabled(n >= 16).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let _ = this.engine.update_settings(|s| s.max_parallel_downloads = (n + 1).min(16));
                    cx.notify();
                })))
                .child(div().text_size(px(11.)).text_color(p.text_subdued).child(t("Lowering it takes effect after a restart."))),
        );

        let reuse = section("Vortex downloads", "Archives Vortex already downloaded are used instead of downloading them again.")
            .child(
                nav::control(Switch::new("reuse-vortex")
                    .label(t("Reuse archives already in Vortex's download folder (read-only, matched by MD5)"))
                    .checked(settings.reuse_vortex_downloads)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        let v = *checked;
                        let _ = this.engine.update_settings(|s| s.reuse_vortex_downloads = v);
                        cx.notify();
                    }))),
            )
            .child(label_value(
                t("Vortex downloads"),
                settings.vortex_downloads_root().map(|p| p.display().to_string()).unwrap_or_else(|| t("Not found")),
            ));

        page_body("settings-body").child(folder).child(threads).child(reuse)
    }

    fn settings_mods(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = palette();
        let game = self.engine.game();
        let game_dir = self.engine.game_dir();
        let (settings, methods, deploying) = {
            let s = self.engine.snapshot();
            (s.settings.clone(), s.deploy_methods.clone(), s.deploying)
        };
        let paths = self.engine.paths.clone();
        let Some(game) = game else {
            return page_body("settings-body").child(hint(t("Pick a game on the Games page first: these settings are per game.")));
        };
        let id = game.id().to_string();
        let current = settings.staging_folders.get(&id).cloned().unwrap_or_else(storage::default_staging_pattern);
        if self.settings_ui.staging_for.as_deref() != Some(id.as_str()) {
            self.settings_ui.staging_for = Some(id.clone());
            self.settings_ui.method_choice = None;
            let v = current.clone();
            self.settings_ui.staging_input.update(cx, |s, cx| s.set_value(v, window, cx));
        }
        let typed = self.settings_ui.staging_input.read(cx).value().trim().to_string();
        let typed_or_default = if typed.is_empty() { storage::default_staging_pattern() } else { typed.clone() };
        let resolved = storage::resolve_pattern(&typed_or_default, Some(&id), &paths.root);
        let validation = storage::validate_staging(&resolved, &paths.downloads(&id));
        let changed = typed_or_default != current;
        let suggestion = game_dir.as_deref().map(|d| storage::suggest_staging(d, &paths.root));
        let staging_now = paths.staging(&id);

        let staging = section(
            "Mod Staging Folder",
            "Mods are installed here and deployed into the game folder from here. Hard links and moves need it on the same drive as the game. {GAME} is the game's id, {USERDATA} Vortex RS's data folder.",
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap_2()
                .child(div().flex_1().max_w(px(560.)).child(nav::text_field(Input::new(&self.settings_ui.staging_input))))
                .child(nav::button("staging-browse").outline().label(t("Browse...")).on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.browse_into(true, window, cx);
                })))
                .when_some(suggestion, |d, s| {
                    d.child(nav::button("staging-suggest").outline().label(t("Suggest Path")).on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        let v = s.clone();
                        this.settings_ui.staging_input.update(cx, |st, cx| st.set_value(v, window, cx));
                        cx.notify();
                    })))
                })
                .child(
                    nav::button("staging-apply")
                        .primary()
                        .label(t("Apply"))
                        .disabled(!changed || validation.is_error() || deploying)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if this.engine.paths.staging(&id).is_dir() {
                                this.engine.change_staging_folder(typed_or_default.clone(), false);
                            } else {
                                this.settings_ui.missing_staging = Some(typed_or_default.clone());
                            }
                            cx.notify();
                        })),
                ),
        )
        .child(label_value(t("Folder"), resolved.display().to_string()))
        .when_some(validation_line(&validation), |d, l| d.child(l))
        .child(
            nav::control(Switch::new("suggest-staging")
                .label(t("Automatically use suggested path for staging folder"))
                .checked(settings.suggest_staging_path)
                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                    let v = *checked;
                    let _ = this.engine.update_settings(|s| s.suggest_staging_path = v);
                    cx.notify();
                }))),
        )
        .child(hint(t("Games managed for the first time get a staging folder on their own drive, so hard links work.")));

        // Deployment method (upstream Settings → Mods → Deployment Method).
        let configured = settings.deploy_methods.get(game.id()).and_then(|m| DeployMethod::from_id(m));
        let choice = self.settings_ui.method_choice.or(configured);
        let mut list = div().flex().flex_col().gap_3();
        if methods.is_empty() {
            list = list.child(hint(if game_dir.is_some() { t("Checking which methods work here…") } else { t("The game was not found: set its folder on the Games page.") }));
        } else if configured.is_none() {
            list = list.child(hint(t("None chosen yet: the next deployment uses the first one that works here, and keeps it.")));
        }
        for v in &methods {
            let m = v.method;
            let usable = v.problem.is_none();
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        nav::control(Radio::new(SharedString::from(format!("method-{}", m.id())))
                            .label(if configured == Some(m) { tr("{{method}} (active)", &[("method", t(m.name()))]) } else { t(m.name()) })
                            .checked(choice == Some(m))
                            .disabled(!usable)
                            .on_click(cx.listener(move |this, _: &bool, _, cx| {
                                this.settings_ui.method_choice = Some(m);
                                cx.notify();
                            }))),
                    )
                    .child(div().pl_6().child(hint(m.description())))
                    .when_some(v.problem.clone(), |d, prob| {
                        d.child(
                            div()
                                .pl_6()
                                .text_size(px(12.))
                                .text_color(p.warning)
                                .child(tr("Not available: {{description}}", &[("description", prob.description.to_string())])),
                        )
                        .when_some(prob.solution, |d, s| d.child(div().pl_6().child(hint(s))))
                    }),
            );
        }
        let pending = choice.filter(|c| Some(*c) != configured);
        let method = section(
            "Deployment Method",
            "How mod files get into the game folder. Switching purges what the old method deployed and deploys again. There is no silent fallback: a method that can't work here says why.",
        )
        .child(list)
        .child(
            div()
                .flex()
                .flex_row()
                .gap_2()
                .child(
                    nav::button("method-apply")
                        .primary()
                        .label(t("Apply"))
                        .disabled(pending.is_none() || deploying)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if let Some(m) = pending {
                                if m == DeployMethod::Move {
                                    this.settings_ui.confirm_move = true;
                                } else {
                                    this.engine.set_deploy_method(m);
                                    this.settings_ui.method_choice = None;
                                }
                            }
                            cx.notify();
                        })),
                )
                .child(nav::button("method-recheck").ghost().label(t("Check again")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.engine.refresh_deploy_methods();
                    cx.notify();
                }))),
        );

        let logs = paths.log_dir();
        let root = paths.root.clone();
        let downloads_dir = paths.downloads(game.id());
        let folders = section("Folders", "Where Vortex RS keeps its data for this game.")
            .child(folder_row("Data", root, cx))
            .child(folder_row("Mod staging", staging_now, cx))
            .child(folder_row("Downloads", downloads_dir, cx))
            .child(folder_row("Logs", logs, cx));

        page_body("settings-body").child(staging).child(method).child(folders)
    }

    fn settings_workarounds(&mut self, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = palette();
        let backups = self.engine.list_backups();
        let problems = self.engine.snapshot().state_problems.clone();
        let list = div().flex().flex_col().gap_1().children(backups.iter().map(|b| {
            label_value(
                match b.kind {
                    BackupKind::Startup => t("Last startup"),
                    BackupKind::Hourly => t("Hourly"),
                    BackupKind::Manual => t("Manual"),
                },
                tr("{{time}} ({{ago}}), {{count}} game", &[("time", local_time(b.created)), ("ago", crate::fmt::ago(b.created)), ("count", b.games.len().to_string())]),
            )
        }));
        let caution = div()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .rounded(px(8.))
            .border_1()
            .border_color(p.danger)
            .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).text_color(p.danger).child(t("Caution")))
            .child(div().text_size(px(14.)).font_weight(FontWeight::MEDIUM).text_color(p.text_strong).child(t("Database backup")))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(nav::button("backup-restore").outline().label(t("Restore...")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.open_restore(cx);
                    })))
                    .child(nav::button("backup-create").outline().label(t("Create Backup")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.engine.create_backup(BackupKind::Manual);
                        cx.notify();
                    }))),
            )
            .child(hint(
                t("Vortex RS keeps its settings and each game's mod list, profiles and collections in its data folder, and backs them up when it starts, every hour, and when you click Create Backup. Restoring one puts those back as they were then. It does not restore or delete mod files on disk, or undo deployments: deploy afterwards. Your staging folders, download folder and deployment methods stay as they are now."),
            ))
            .child(list)
            .when(backups.is_empty(), |d| d.child(hint(t("No backups yet."))));

        let mut body = page_body("settings-body").child(caution);
        // Oblivion, Fallout 3 and New Vegas: BSA redirection (`bethesda_checks.rs`).
        body = body.children(self.render_bsa_redirection_settings(cx));
        if !problems.is_empty() {
            body = body.child(self.problems_panel(&problems, cx));
        }
        body
    }

    /// What can't be read, and the ways out (also the "Data corrupted" dialog's body).
    fn problems_panel(&self, problems: &[StateProblem], cx: &mut Context<Self>) -> Div {
        let p = palette();
        let game_problem = problems.iter().any(|x| matches!(x, StateProblem::Game { .. }));
        let settings_problem = problems.iter().any(|x| matches!(x, StateProblem::Settings(_)));
        div()
            .flex()
            .flex_col()
            .gap_3()
            .children(problems.iter().map(|x| {
                let what = match x {
                    StateProblem::Settings(_) => t("The settings"),
                    StateProblem::Game { game, .. } => tr("The mod list of {{game}}", &[("game", (vortex_core::games::by_id(game).map(|g| g.name().to_string()).unwrap_or(game.clone())).to_string())]),
                };
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_size(px(13.)).text_color(p.text_strong).child(tr("{{what}} could not be read.", &[("what", what.to_string())])))
                    .child(div().text_size(px(12.)).text_color(p.text_subdued).child(x.error().to_string()))
            }))
            .child(hint(
                t("Until this is fixed Vortex RS won't deploy or purge: with the list missing, that would remove every deployed file. The unreadable file was kept next to the original with the extension .corrupt."),
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(nav::button("problem-restore").primary().label(t("Restore a backup...")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.open_restore(cx);
                    })))
                    .when(game_problem, |d| {
                        d.child(nav::button("problem-rebuild").outline().label(t("Rebuild from staging folder")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.engine.rebuild_game_state();
                            this.settings_ui.problems_dismissed = true;
                            cx.notify();
                        })))
                    })
                    .when(settings_problem, |d| {
                        d.child(nav::button("problem-defaults").outline().label(t("Continue with default settings")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.engine.continue_with_default_settings();
                            cx.notify();
                        })))
                    }),
            )
    }

    fn open_restore(&mut self, cx: &mut Context<Self>) {
        let backups = self.engine.list_backups();
        let first = backups.first().map(|b| b.path.clone());
        self.settings_ui.restore_choices = Some((backups, first));
        self.settings_ui.problems_dismissed = true;
        cx.notify();
    }

    /// Browse for the staging folder (`staging`) or the download folder.
    fn browse_into(&mut self, staging: bool, window: &mut Window, cx: &mut Context<Self>) {
        let rx = self.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some(t("Use this folder").into()) }, cx);
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(mut picked))) = rx.await
                && let Some(dir) = picked.pop()
            {
                let _ = this.update_in(cx, |view, window, cx| {
                    let input = if staging { view.settings_ui.staging_input.clone() } else { view.settings_ui.downloads_input.clone() };
                    input.update(cx, |s, cx| s.set_value(dir.display().to_string(), window, cx));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn pick_backup_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = self.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some(t("Restore").into()) }, cx);
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(mut picked))) = rx.await
                && let Some(file) = picked.pop()
            {
                let _ = this.update(cx, |view, cx| {
                    let when = std::fs::metadata(&file)
                        .and_then(|m| m.modified())
                        .map(|t| local_time(chrono::DateTime::<chrono::Utc>::from(t)))
                        .unwrap_or_else(|_| t("an unknown time"));
                    view.settings_ui.confirm_restore = Some((file, when));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// The Settings dialogs that are open, if any (drawn over every page).
    pub fn render_settings_dialogs(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.settings_dialog(cx).map(scrim)
    }

    fn settings_dialog(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = palette();
        let (transfer, problems) = {
            let s = self.engine.snapshot();
            (s.transfer.clone(), s.state_problems.clone())
        };
        if let Some(moving) = transfer {
            return Some(
                modal(&moving.title)
                    .child(progress_bar(moving.fraction, p.primary))
                    .child(hint(format!("{:.0}%{}", moving.fraction * 100.0, moving.file.map(|f| format!(" · {f}")).unwrap_or_default())))
                    .child(hint(t("Please wait: mods can't be changed until this is done.")))
                    .into_any_element(),
            );
        }
        if let Some((path, when)) = self.settings_ui.confirm_restore.clone() {
            return Some(
                modal("Confirm")
                    .child(body_text(tr("This will reset Vortex RS settings and persistent data to a state from {{time}}.", &[("time", when.to_string())])))
                    .child(body_text(t("Are you sure you want to proceed? Note that this option is not meant to be used lightly or in a haphazard attempt to fix an issue.")))
                    .child(body_text(t("This will not:\n • Restore or delete mods/files on disk\n • Undo deployments")))
                    .child(body_text(t("Your mod staging folders, download folder and deployment methods stay as they are now. The files it replaces are kept in the backup folder (before_restore).")))
                    .child(buttons(
                        nav::button("restore-cancel").ghost().label(t("Cancel")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.settings_ui.confirm_restore = None;
                            cx.notify();
                        })),
                        nav::button("restore-confirm").danger().label(t("Confirm")).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.engine.restore_backup(path.clone());
                            this.settings_ui.confirm_restore = None;
                            cx.notify();
                        })),
                    ))
                    .into_any_element(),
            );
        }
        if let Some((backups, selected)) = self.settings_ui.restore_choices.clone() {
            let mut choices = div().flex().flex_col().gap_2();
            for b in &backups {
                let path = b.path.clone();
                choices = choices.child(
                    nav::control(Radio::new(SharedString::from(format!("backup-{}", b.kind.file_stem())))
                        .label(b.kind.label(&format!("{}, {}", local_time(b.created), crate::fmt::ago(b.created))))
                        .checked(selected.as_ref() == Some(&b.path))
                        .on_click(cx.listener(move |this, _: &bool, _, cx| {
                            if let Some((_, sel)) = this.settings_ui.restore_choices.as_mut() {
                                *sel = Some(path.clone());
                            }
                            cx.notify();
                        }))),
                );
            }
            let from_file = nav::button("backup-from-file").ghost().label(t("From file (DANGEROUS!)...")).on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.settings_ui.restore_choices = None;
                this.pick_backup_file(window, cx);
                cx.notify();
            }));
            let pick = selected.clone();
            let picked = backups.iter().find(|b| Some(&b.path) == selected.as_ref()).map(|b| local_time(b.created));
            return Some(
                modal("Select backup")
                    .child(body_text(if backups.is_empty() { t("Found no backup to restore") } else { t("Please select the backup to restore") }))
                    .child(choices)
                    .child(div().flex().flex_row().child(from_file))
                    .child(buttons(
                        nav::button("restore-close").ghost().label(t("Cancel")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.settings_ui.restore_choices = None;
                            cx.notify();
                        })),
                        nav::button("restore-next").primary().label(t("Restore")).disabled(pick.is_none()).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if let (Some(path), Some(when)) = (pick.clone(), picked.clone()) {
                                this.settings_ui.confirm_restore = Some((path, when));
                            }
                            this.settings_ui.restore_choices = None;
                            cx.notify();
                        })),
                    ))
                    .into_any_element(),
            );
        }
        if self.settings_ui.confirm_move {
            return Some(
                modal("Move Deployment")
                    .child(body_text(t("You're about to enable \"Move Deployment\".\nPlease note that move deployment is slightly slower, uses more disk space and is less robust regarding changes from external applications than \"Hardlink Deployment\".\nThere are no advantages compared to hardlink deployment except that it also works on exFAT/FAT32 formatted drives.\nSo please only use this if hardlink really is no option.")))
                    .child(buttons(
                        nav::button("move-cancel").ghost().label(t("Cancel")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.settings_ui.confirm_move = false;
                            this.settings_ui.method_choice = None;
                            cx.notify();
                        })),
                        nav::button("move-continue").primary().label(t("Continue")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.settings_ui.confirm_move = false;
                            this.settings_ui.method_choice = None;
                            this.engine.set_deploy_method(DeployMethod::Move);
                            cx.notify();
                        })),
                    ))
                    .into_any_element(),
            );
        }
        if let Some(pattern) = self.settings_ui.missing_staging.clone() {
            let old = self.engine.game().map(|g| self.engine.paths.staging(g.id())).unwrap_or_default();
            return Some(
                modal("Missing staging folder")
                    .child(body_text(tr("Vortex RS is unable to find your current mods staging folder:\n{{path}}\n\nThis can happen when the folder was removed or renamed, or when the drive it is on is not connected. If it is on a drive that is not connected, cancel, connect it and try again.\n\nReinitialize starts a new, empty staging folder at the new place. Your mods there are lost to Vortex RS; files already deployed stay where they are.", &[("path", old.display().to_string())])))
                    .child(buttons(
                        nav::button("missing-cancel").ghost().label(t("Cancel")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.settings_ui.missing_staging = None;
                            cx.notify();
                        })),
                        nav::button("missing-reinit").danger().label(t("Reinitialize")).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.engine.change_staging_folder(pattern.clone(), true);
                            this.settings_ui.missing_staging = None;
                            cx.notify();
                        })),
                    ))
                    .into_any_element(),
            );
        }
        if !problems.is_empty() && !self.settings_ui.problems_dismissed {
            return Some(
                modal("Data corrupted")
                    .child(self.problems_panel(&problems, cx))
                    .child(div().flex().flex_row().child(div().flex_1()).child(nav::button("problems-later").ghost().label(t("Later")).on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.settings_ui.problems_dismissed = true;
                            cx.notify();
                        },
                    ))))
                    .into_any_element(),
            );
        }
        None
    }
}

/// A dialog panel (the caller puts it on a [`scrim`]).
fn modal(title: &str) -> Div {
    let p = palette();
    div()
        .flex()
        .flex_col()
        .gap_4()
        .p_6()
        .w(px(560.))
        .rounded(px(8.))
        .bg(p.panel)
        .border_1()
        .border_color(p.stroke_weak)
        .shadow_xl()
        .child(div().text_size(px(18.)).font_weight(FontWeight::MEDIUM).child(t(title)))
}

fn body_text(text: impl Into<SharedString>) -> Div {
    div().text_size(px(14.)).text_color(palette().text_subdued).child(text.into())
}

fn buttons(cancel: Button, ok: Button) -> Div {
    div().flex().flex_row().items_center().gap_2().child(div().flex_1()).child(cancel).child(ok)
}

/// Put a dialog on a dark scrim over the window.
pub fn scrim(dialog: AnyElement) -> AnyElement {
    div()
        .id("settings-scrim")
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(hsla(0., 0., 0., 0.8))
        .on_click(|_, _, cx| cx.stop_propagation())
        .nav_layer()
        .child(dialog)
        .into_any_element()
}

fn folder_row(label: &'static str, path: std::path::PathBuf, cx: &mut Context<MainView>) -> impl IntoElement {
    let p = palette();
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_3()
        .text_size(px(12.))
        .child(div().w(px(120.)).text_color(p.text_subdued).child(t(label)))
        .child(div().flex_1().min_w_0().truncate().child(path.display().to_string()))
        .child(
            nav::icon_button(SharedString::from(format!("open-{label}")), 20.)
                .xsmall()
                .ghost()
                .icon(IconName::FolderOpen)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.open_path(&path, cx))),
        )
}
