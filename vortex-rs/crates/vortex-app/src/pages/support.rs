//! Crash reports from the last run, and Settings → Support with "Create
//! support bundle". Upstream reports crashes to Nexus Mods on the next start
//! (`errorReporting.ts` `sendPendingCrashReport`) and attaches logs, settings
//! and state to a report from its Feedback page (`extensions/feedback`);
//! Vortex RS sends nothing and hands the user the files instead.

use std::path::{Path, PathBuf};

use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::{Disableable as _, IconName, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::engine::Level;

use crate::app::MainView;
use crate::i18n::{t, tr};
use crate::nav::{self, Nav as _};
use crate::pages::collection_dialogs::scrim;
use crate::pages::settings::section;
use crate::theme::palette;

/// "Create support bundle", while it runs and after.
#[derive(Debug, Clone, Default)]
pub enum SupportBundle {
    #[default]
    Idle,
    Working,
    Done(PathBuf),
}

/// Open Explorer on `path`'s folder with `path` selected.
pub fn reveal(path: &Path, cx: &mut App) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        if std::process::Command::new("explorer").raw_arg(format!("/select,\"{}\"", path.display())).spawn().is_ok() {
            return;
        }
    }
    if let Some(dir) = path.parent() {
        cx.open_with_system(dir);
    }
}

impl MainView {
    /// Make a support bundle off the UI thread, then show where it went.
    pub fn create_support_bundle(&mut self, cx: &mut Context<Self>) {
        if matches!(self.support_bundle, SupportBundle::Working) {
            return;
        }
        self.support_bundle = SupportBundle::Working;
        let paths = self.engine.paths.clone();
        self.engine.flush();
        let extra = {
            let s = self.engine.snapshot();
            let mut extra = vec![("Page".to_string(), format!("{:?}", self.page))];
            if let Some(g) = &s.game {
                extra.push(("Game".into(), format!("{} ({})", g.name, g.id)));
                extra.push(("Game folder".into(), g.dir.as_ref().map(|d| d.display().to_string()).unwrap_or_else(|| "not found".into())));
                extra.push(("Store".into(), g.store.as_ref().map(|s| format!("{s:?}")).unwrap_or_else(|| "none".into())));
            }
            extra.push(("Logged in".into(), if s.user.is_some() { "yes" } else { "no" }.into()));
            extra
        };
        let task = cx.background_executor().spawn(async move { vortex_core::support::create_bundle(&paths, &extra) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |view, cx| {
                match result {
                    Ok(path) => {
                        tracing::info!(bundle = %path.display(), "support bundle created");
                        // The name only: a whole path overflows a toast. Settings shows the path.
                        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        view.engine.notify(Level::Success, tr("Support bundle saved: {{name}}", &[("name", name.to_string())]));
                        view.support_bundle = SupportBundle::Done(path);
                    }
                    Err(e) => {
                        view.engine.notify(Level::Error, tr("Could not create the support bundle: {{error}}", &[("error", format!("{e:#}"))]));
                        view.support_bundle = SupportBundle::Idle;
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Settings → Support.
    pub fn render_support_settings(&mut self, cx: &mut Context<Self>) -> Div {
        let p = palette();
        let logs = self.engine.paths.log_dir();
        let crashes = vortex_core::crash::list(&logs).len();
        let working = matches!(self.support_bundle, SupportBundle::Working);
        section(
            "Support",
            "A support bundle is a zip to attach to a bug report: your logs and crash reports, your settings without your API key, and a summary of your mods, profiles and collections. Nothing is sent anywhere.",
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    nav::button("create-support-bundle")
                        .small()
                        .primary()
                        .label(if working { t("Creating support bundle...") } else { t("Create support bundle") })
                        .loading(working)
                        .disabled(working)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.create_support_bundle(cx))),
                )
                .when_some(
                    match &self.support_bundle {
                        SupportBundle::Done(path) => Some(path.clone()),
                        _ => None,
                    },
                    |d, path| {
                        let shown = path.display().to_string();
                        d.child(div().flex_1().min_w_0().truncate().text_size(px(12.)).text_color(p.text_subdued).child(shown)).child(
                            nav::button("reveal-support-bundle").xsmall().ghost().icon(IconName::FolderOpen).label(t("Open Folder")).on_click(
                                move |_, _, cx| reveal(&path, cx),
                            ),
                        )
                    },
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .text_size(px(12.))
                .child(div().w(px(120.)).text_color(p.text_subdued).child(t("Crash reports")))
                .child(div().text_color(p.text_strong).child(match crashes {
                    0 => t("None"),
                            n => tr("{{count}} in the logs folder", &[("count", n.to_string())]),
                }))
                .child(nav::button("open-crash-reports").xsmall().ghost().icon(IconName::FolderOpen).label(t("Open Folder")).on_click(
                    cx.listener(move |this, _: &ClickEvent, _, cx| this.open_path(&logs, cx)),
                )),
        )
    }

    /// The crash reports the last run left, shown once on start.
    pub fn render_crash_reports(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        let reports = self.crash_reports.clone();
        let many = reports.len() > 1;
        let logs = self.engine.paths.log_dir();
        let first = reports.first().map(|r| r.path.clone());
        let dialog = div()
            .id("crash-reports")
            .w(px(600.))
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
            .child(div().text_size(px(18.)).font_weight(FontWeight::MEDIUM).child(t("Vortex RS ran into a problem last time")))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .text_size(px(14.))
                    .text_color(p.text_moderate)
                    .child(if many {
                        t("It wrote crash reports to its logs folder. Nothing was sent anywhere.")
                    } else {
                        t("It wrote a crash report to its logs folder. Nothing was sent anywhere.")
                    })
                    .child(t("If you report the problem, attach the report, or a support bundle (Settings → Support), which includes it.")),
            )
            .child(
                div()
                    .id("crash-report-list")
                    .max_h(px(220.))
                    .overflow_y_scroll().nav_scroll()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .children(reports.iter().map(|r| {
                        let name = r.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .p_2()
                            .rounded(px(4.))
                            .bg(p.panel_dark)
                            .child(div().text_size(px(13.)).text_color(p.text_strong).truncate().child(if r.message.is_empty() { t("(no message)") } else { r.message.clone() }))
                            .child(div().text_size(px(11.)).text_color(p.text_subdued).child(match &r.time {
                                Some(t) => format!("{t} · {name}"),
                                None => name,
                            }))
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(nav::button("crash-open-folder").ghost().icon(IconName::FolderOpen).label(t("Open Folder")).on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            match &first {
                                Some(path) if !many => reveal(path, cx),
                                _ => this.open_path(&logs, cx),
                            }
                        },
                    )))
                    .child(div().flex_1())
                    .child(nav::button("crash-support-bundle").outline().label(t("Create support bundle")).on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.crash_reports.clear();
                            this.create_support_bundle(cx);
                        },
                    )))
                    .child(nav::button("crash-close").primary().label(t("Close")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.crash_reports.clear();
                        cx.notify();
                    }))),
            );
        scrim("crash-reports-scrim", dialog)
    }
}
