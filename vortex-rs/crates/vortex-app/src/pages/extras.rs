//! Upstream's smaller app extensions: the header's Help menu
//! (`Header/help/useHelpMenu.hook.tsx`), the mod report's "Save to file" and
//! "Share" (`extensions/mod-report`), the state backup's "Save copy"
//! (`recovery`) and "Multi-User Mode" (`settings_application`). The event
//! history, the log viewer and the About dialog have their own files.

use std::path::PathBuf;

use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::radio::Radio;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::engine::{Level, NoteCommand};

use crate::app::MainView;
use crate::i18n::{t, tr};
use crate::nav::{self, Nav as _};
use crate::pages::collection_dialogs::{footer, modal, scrim};
use crate::pages::settings::section;
use crate::theme::palette;
use crate::widgets::icon;

/// Upstream's knowledge base ("Help centre"; `extensions/documentation`).
pub(crate) const WIKI_URL: &str = "https://github.com/Nexus-Mods/Vortex/wiki";

/// The state of this file's dialogs and those of `history_dialog.rs`,
/// `logs_dialog.rs` and `about.rs`.
#[derive(Default)]
pub struct ExtrasUi {
    pub help_menu_open: bool,
    /// The event history dialog, on this stack.
    pub history: Option<&'static str>,
    pub logs: Option<crate::pages::logs_dialog::LogsDialog>,
    pub about: Option<crate::pages::about::AboutDialog>,
    /// "Report uploaded": the link.
    pub uploaded: Option<String>,
    /// A report is being uploaded.
    pub uploading: bool,
    /// "Multi-User Mode" as it was when the app started.
    pub multi_user_at_start: Option<bool>,
}

impl ExtrasUi {
    /// Escape.
    pub fn close_all(&mut self) {
        self.help_menu_open = false;
        self.history = None;
        self.logs = None;
        self.about = None;
        self.uploaded = None;
    }
}

impl MainView {
    /// The note buttons this file handles; true when handled.
    pub(crate) fn run_extras_note_command(&mut self, command: &NoteCommand, cx: &mut Context<Self>) -> bool {
        match command {
            NoteCommand::SaveModReport(key) => match self.engine.save_mod_report(key) {
                Ok(path) => {
                    if let Some(dir) = path.parent() {
                        cx.open_with_system(dir);
                    }
                }
                Err(e) => self.engine.notify(Level::Error, tr("Failed to create mod report: {{error}}", &[("error", format!("{e:#}"))])),
            },
            NoteCommand::ShareModReport(key) => self.share_mod_report(key.clone(), cx),
            NoteCommand::SaveBackupCopy(path) => self.save_backup_copy(path.clone(), cx),
            _ => return false,
        }
        true
    }

    fn share_mod_report(&mut self, key: String, cx: &mut Context<Self>) {
        if self.extras.uploading {
            return;
        }
        self.extras.uploading = true;
        let engine = self.engine.clone();
        let task = cx.background_executor().spawn(async move { engine.block_on(engine.upload_mod_report(&key)) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |view, cx| {
                view.extras.uploading = false;
                match result {
                    Ok(url) => view.extras.uploaded = Some(url),
                    Err(e) => view.engine.notify(Level::Error, tr("Failed to upload report: {{error}}", &[("error", format!("{e:#}"))])),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// "Save copy" of a state backup: where the user picks.
    fn save_backup_copy(&mut self, backup: PathBuf, cx: &mut Context<Self>) {
        let dir = dirs::document_dir().or_else(dirs::home_dir).unwrap_or_else(|| self.engine.paths.root.clone());
        let name = backup.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "backup.json".into());
        let rx = self.prompt_for_new_path(&dir, Some(&name), cx);
        let engine = self.engine.clone();
        cx.spawn(async move |_, _| {
            if let Ok(Ok(Some(path))) = rx.await
                && let Err(e) = std::fs::copy(&backup, &path)
            {
                engine.notify(Level::Error, tr("Failed to copy state backup: {{error}}", &[("error", e.to_string())]));
            }
        })
        .detach();
    }

    /// The header's "Help" button.
    pub(crate) fn render_help_button(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        let open = self.extras.help_menu_open;
        div()
            .id("help-menu-button")
            // The title bar behind it is a window-drag area (see `render_header`).
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .size(px(28.))
            .rounded(px(4.))
            .cursor_pointer()
            .text_color(if open { p.text_strong } else { p.text_subdued })
            .when(open, |d| d.bg(p.surface_mid))
            .hover(|s| s.bg(p.surface_mid).text_color(p.text_strong))
            .child(icon("circle-question-mark").with_size(px(18.)))
            .tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new(t("Help")).build(window, cx))
            .nav().on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.extras.help_menu_open = !this.extras.help_menu_open;
                this.account_menu_open = false;
                cx.notify();
            }))
    }

    fn render_help_menu(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let item = |id: &'static str, ic: &'static str, label: &'static str| {
            div()
                .id(id)
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .h(px(32.))
                .px_3()
                .rounded(px(4.))
                .cursor_pointer()
                .text_size(px(12.))
                .text_color(p.text_moderate)
                .hover(|s| s.bg(p.surface_high).text_color(p.text_strong))
                .child(icon(ic).with_size(px(16.)))
                .child(t(label))
        };
        let close = |this: &mut MainView| this.extras.help_menu_open = false;
        div()
            .id("help-scrim")
            .absolute()
            .inset_0()
            .occlude()
            .nav_layer()
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                close(this);
                cx.notify();
            }))
            .child(
                div()
                    .id("help-menu")
                    .absolute()
                    .top(px(40.))
                    .right(px(110.))
                    .w(px(220.))
                    .flex()
                    .flex_col()
                    .p_1()
                    .rounded(px(6.))
                    .bg(p.surface_mid)
                    .border_1()
                    .border_color(p.surface_high)
                    .shadow_lg()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(item("help-centre", "circle-question-mark", "Help centre").nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        close(this);
                        cx.open_url(WIKI_URL);
                        cx.notify();
                    })))
                    .child(item("help-logs", "file-text", "View logs").nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        close(this);
                        this.open_logs_dialog(cx);
                        cx.notify();
                    })))
                    .child(item("help-support-bundle", "package", "Create support bundle").nav().on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            close(this);
                            this.create_support_bundle(cx);
                            cx.notify();
                        },
                    )))
                    .child(item("help-about", "info", "About").nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        close(this);
                        this.open_about_dialog(cx);
                        cx.notify();
                    }))),
            )
            .into_any_element()
    }

    /// Upstream's "Report uploaded" dialog.
    fn render_report_uploaded(&mut self, url: String, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let (open, copy) = (url.clone(), url.clone());
        let dialog = modal("report-uploaded", 560., t("Report uploaded"))
            .child(div().text_size(px(14.)).text_color(p.text_moderate).child(t(
                "Report has been uploaded. You can share this link with people trying to help you.",
            )))
            .child(div().text_size(px(14.)).text_color(p.danger).child(t("If you lose this link you will have to recreate the report.")))
            .child(div().p_3().rounded(px(4.)).bg(p.surface_low).text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).child(url))
            .child(
                footer()
                    .child(nav::button("report-open").outline().label(t("Open Report")).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        cx.open_url(&open);
                        this.extras.uploaded = None;
                        cx.notify();
                    })))
                    .child(nav::button("report-copy").primary().label(t("Copy Link")).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                        this.extras.uploaded = None;
                        cx.notify();
                    }))),
            );
        scrim("report-uploaded-scrim", dialog).into_any_element()
    }

    /// Every dialog of this file, `history_dialog.rs`, `logs_dialog.rs` and `about.rs`.
    pub(crate) fn render_extras_dialogs(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = Vec::new();
        if self.extras.history.is_some() {
            out.push(self.render_history_dialog(cx));
        }
        if self.extras.logs.is_some() {
            out.push(self.render_logs_dialog(cx));
        }
        if self.extras.about.is_some() {
            out.push(self.render_about_dialog(cx));
        }
        if let Some(url) = self.extras.uploaded.clone() {
            out.push(self.render_report_uploaded(url, cx));
        }
        if self.extras.help_menu_open {
            out.push(self.render_help_menu(cx));
        }
        out
    }

    /// Settings → Interface: "Multi-User Mode" (upstream's Vortex tab).
    pub fn render_multi_user_setting(&mut self, cx: &mut Context<Self>) -> Div {
        let p = palette();
        let shared = self.engine.multi_user();
        let at_start = *self.extras.multi_user_at_start.get_or_insert(shared);
        let pick = |id: &'static str, label: &'static str, value: bool| {
            nav::control(Radio::new(id).label(t(label)).checked(shared == value).on_click(cx.listener(move |this, _: &bool, _, cx| {
                if let Err(e) = this.engine.set_multi_user(value) {
                    this.engine.notify(Level::Error, format!("{e:#}"));
                }
                cx.notify();
            })))
        };
        section(
            "Multi-User Mode",
            "By default, every user account on your system has its own \"instance\" of Vortex with their own settings, mods, profiles and so on.",
        )
        .child(div().flex().flex_row().gap_4().child(pick("multi-user-shared", "Shared", true)).child(pick("multi-user-per-user", "Per-User", false)))
        .child(div().flex().flex_col().gap_2().text_size(px(12.)).text_color(p.text_subdued).children(
            [
                "If you want to share these things between all users of your PC, you can toggle to \"Shared\" mode. In this mode all data will be stored in a global location and available to all users on this system.",
                "Please note that this includes login credentials for Nexus Mods and other, potentially confidential, pieces of information you enter in Vortex.",
                "This switch is not destructive. The data stored with your user account is not touched while you're in shared mode, so you can toggle back and forth.",
            ]
            .map(|text| div().child(t(text))),
        ))
        .when(shared != at_start, |d| {
            d.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_4()
                    .p_3()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(p.info_weak)
                    .bg(p.surface_low)
                    .child(div().flex_1().text_size(px(13.)).text_color(p.text_moderate).child(t("You need to restart Vortex to activate this change")))
                    .child(nav::button("multi-user-restart").outline().small().label(t("Restart now")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.restart_app(cx);
                    }))),
            )
        })
    }

    /// Settings → Interface → About: the Help menu's "About" and "View logs".
    pub fn render_about_buttons(&mut self, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_row()
            .gap_2()
            .child(nav::button("settings-about").outline().small().icon(icon("info")).label(t("About")).on_click(cx.listener(
                |this, _: &ClickEvent, _, cx| {
                    this.open_about_dialog(cx);
                    cx.notify();
                },
            )))
            .child(nav::button("settings-view-logs").outline().small().icon(icon("file-text")).label(t("View logs")).on_click(cx.listener(
                |this, _: &ClickEvent, _, cx| this.open_logs_dialog(cx),
            )))
    }

    /// Upstream `relaunch`: start again (with the same arguments) and quit.
    pub fn restart_app(&mut self, cx: &mut Context<Self>) {
        self.engine.flush();
        let restarted = std::env::current_exe()
            .and_then(|exe| std::process::Command::new(exe).args(std::env::args().skip(1).filter(|a| !a.starts_with("nxm://"))).spawn());
        match restarted {
            Ok(_) => cx.quit(),
            Err(e) => self.engine.notify(Level::Error, tr("Failed to restart: {{error}}", &[("error", e.to_string())])),
        }
    }
}
