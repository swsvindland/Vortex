//! Downloads page (`DM/views/DownloadView.tsx`): speed graph, the queue
//! (running, paused, failed and interrupted downloads with Pause, Resume,
//! Retry and Cancel), and finished downloads with Install, Delete, Redownload
//! for damaged archives, and the mod each one installed. Archives, `.url`
//! shortcuts and links dropped on the page are added (upstream `Dropzone`).

use std::ops::Range;
use std::sync::atomic::Ordering;

use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::input::Input;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{IconName, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::download_queue::state_label;
use vortex_core::state::{AfterDownload, DownloadOrigin, QueueState};

use crate::app::{MainView, Page};
use crate::i18n::{t, tr};
use crate::nav::{self, Nav as _};
use crate::pages::page_header;
use crate::theme::palette;
use crate::widgets::{empty_state, icon_button, progress_bar, th};

const ROW_H: f32 = 36.;

/// A row of the queue.
struct QueueRow {
    id: String,
    name: String,
    size: u64,
    received: u64,
    state: QueueState,
    label: &'static str,
    note: Option<String>,
    running: bool,
    /// A collection's download while that collection installs: its install
    /// controls it (upstream hides Pause and Cancel there too).
    locked: bool,
}

fn tip(text: &'static str) -> impl Fn(&mut Window, &mut App) -> AnyView {
    move |window, cx| Tooltip::new(t(text)).build(window, cx)
}

impl MainView {
    pub fn render_downloads(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        self.refresh_download_rows();
        let (queue, others) = {
            let s = self.engine.snapshot();
            let mut queue: Vec<(chrono::DateTime<chrono::Utc>, QueueRow)> = s
                .downloads
                .queue
                .values()
                .map(|q| {
                    let active = s.active_downloads.iter().find(|d| d.id == q.id);
                    let (received, total) = match active {
                        Some(d) => (d.progress.received.load(Ordering::Relaxed), d.progress.total.load(Ordering::Relaxed)),
                        None => (q.received, q.size.unwrap_or(0)),
                    };
                    let locked = q.collection.as_ref().is_some_and(|c| s.installs.iter().any(|i| &i.slug == c && i.stage.is_running()));
                    let note = match q.state {
                        QueueState::Failed => q.fail_cause.clone(),
                        _ => q.note.clone(),
                    };
                    let row = QueueRow {
                        id: q.id.clone(),
                        name: q.name.clone(),
                        size: total,
                        received,
                        state: q.state,
                        label: state_label(q, active.is_some()),
                        note,
                        running: active.is_some(),
                        locked,
                    };
                    (q.started_at, row)
                })
                .collect();
            queue.sort_by_key(|(at, _)| *at);
            // Downloads outside the queue (a collection's own archive).
            let others: Vec<(String, String, u64, u64)> = s
                .active_downloads
                .iter()
                .filter(|d| !s.downloads.queue.contains_key(&d.id))
                .map(|d| (d.id.clone(), d.name.clone(), d.progress.received.load(Ordering::Relaxed), d.progress.total.load(Ordering::Relaxed)))
                .collect();
            (queue.into_iter().map(|(_, r)| r).collect::<Vec<_>>(), others)
        };
        let running = queue.iter().filter(|q| q.running).count() + others.len();
        let per_download = if running > 0 { self.speed_now / running as f64 } else { 0. };

        let show_all = self.downloads_show_all;
        let actions = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .justify_end()
            .gap_1()
            .child(nav::button("download-url").ghost().small().icon(IconName::Plus).label(t("Download from URL")).on_click(cx.listener(
                |this, _: &ClickEvent, window, cx| {
                    this.download_url_open = !this.download_url_open;
                    if this.download_url_open {
                        this.download_url.update(cx, |s, cx| s.focus(window, cx));
                    }
                    cx.notify();
                },
            )))
            .child(
                nav::button("downloads-filter")
                    .ghost()
                    .small()
                    .icon(IconName::Eye)
                    .label(if show_all { t("View not-yet-installed Downloads") } else { t("View All Downloads") })
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.downloads_show_all = !this.downloads_show_all;
                        cx.notify();
                    })),
            )
            .child(nav::button("open-downloads").ghost().small().icon(IconName::FolderOpen).label(t("Open Folder")).on_click(cx.listener(
                |this, _: &ClickEvent, _, cx| {
                    if let Some(g) = this.engine.game() {
                        let path = this.engine.paths.downloads(g.id());
                        this.open_path(&path, cx);
                    }
                },
            )));

        // Speed graph: last 30 one-second samples as bars.
        let max = self.speed_samples.iter().cloned().fold(1.0f64, f64::max);
        let graph = div()
            .h(px(120.))
            .flex()
            .flex_row()
            .items_end()
            .gap(px(2.))
            .px_6()
            .pt_4()
            .pb_2()
            .bg(p.panel_dark)
            .child(
                div()
                    .w(px(90.))
                    .h_full()
                    .flex()
                    .flex_col()
                    .justify_between()
                    .text_size(px(11.))
                    .text_color(p.text_subdued)
                    .child(crate::fmt::speed(max))
                    .child(div().text_size(px(14.)).text_color(p.text_strong).child(crate::fmt::speed(self.speed_now)))
                    .child("0"),
            )
            .children(self.speed_samples.iter().map(|v| {
                div().flex_1().h(relative(((*v / max) as f32).max(0.01))).bg(p.legacy_orange.opacity(0.75)).rounded_t(px(1.))
            }));

        let url_row = self.download_url_open.then(|| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_6()
                .py_2()
                .border_b_1()
                .border_color(p.stroke_weak)
                .child(div().text_size(px(12.)).text_color(p.text_subdued).child(t("Enter download URL")))
                .child(div().flex_1().child(nav::text_field(Input::new(&self.download_url).small())))
                .child(nav::button("download-url-cancel").ghost().small().label(t("Cancel")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.download_url_open = false;
                    cx.notify();
                })))
                .child(nav::button("download-url-go").primary().small().label(t("Download")).on_click(cx.listener(
                    |this, _: &ClickEvent, window, cx| this.add_download_url(window, cx),
                )))
        });

        let mut queue_rows = Vec::with_capacity(queue.len());
        for q in queue {
            queue_rows.push(self.render_queue_row(q, per_download, cx));
        }
        let queue_list = div()
            .flex()
            .flex_col()
            .children(queue_rows)
            .children(others.into_iter().map(|(id, name, got, total)| {
                let frac = if total > 0 { got as f32 / total as f32 } else { 0. };
                div()
                    .h(px(48.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .px_6()
                    .border_b_1()
                    .border_color(p.stroke_weak)
                    .text_size(px(12.))
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .child(div().w(px(110.)).text_color(p.text_subdued).child(if total > 0 { crate::fmt::bytes(total) } else { "?".into() }))
                    .child(div().w(px(260.)).child(progress_bar(frac, p.legacy_orange)))
                    .child(icon_button(SharedString::from(format!("cancel-{id}")), "x", 24.).nav().on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            this.engine.cancel_download(&id);
                            cx.notify();
                        },
                    )))
            }));

        let history_count = self.download_rows.len();
        let has_any = history_count > 0 || !self.engine.snapshot().downloads.queue.is_empty() || running > 0;

        div()
            .id("downloads-page")
            .size_full()
            .flex()
            .flex_col()
            .drag_over::<ExternalPaths>(|style, _, _, _| style.bg(palette().tint_low))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                // Upstream: dropped on the Downloads page, files are only added.
                this.engine.add_dropped(paths.paths().to_vec(), false);
                cx.notify();
            }))
            .child(page_header("download", "Downloads", "Everything downloaded for this game. Drop archives or links here to add them.", actions))
            .child(graph)
            .when_some(url_row, |d, row| d.child(row))
            .child(queue_list)
            .map(|d| {
                if !has_any {
                    return d.child(empty_state(
                        "download",
                        t("No downloads yet"),
                        t("Downloads from collections and the website show up here. Drop archives or links here to add them."),
                    ));
                }
                d.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .h(px(32.))
                        .px_6()
                        .gap_3()
                        .border_b_1()
                        .border_color(p.stroke_weak)
                        .child(th(t("Filename")).flex_1().min_w_0())
                        .child(th(t("Downloaded")).w(px(130.)).flex_none())
                        .child(th(t("File Size")).w(px(100.)).flex_none())
                        .child(th(t("Status")).w(px(110.)).flex_none())
                        .child(th("").w(px(150.)).flex_none()),
                )
                .child(
                    div().flex_1().min_h_0().child(
                        nav::list(uniform_list("downloads", history_count, cx.processor(|this, range: Range<usize>, _window, cx| this.render_download_rows(range, cx)))
                            .track_scroll(&self.downloads_scroll)
                            .size_full()),
                    ),
                )
            })
            .into_any_element()
    }

    fn render_queue_row(&self, q: QueueRow, per_download: f64, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let frac = if q.size > 0 { q.received as f32 / q.size as f32 } else { 0. };
        let detail = if q.running && q.state == QueueState::Downloading {
            let eta = if q.size > q.received && per_download > 1.0 {
                crate::fmt::duration(std::time::Duration::from_secs_f64((q.size - q.received) as f64 / per_download))
            } else {
                "…".into()
            };
            tr("{{percent}}% · {{time}} left", &[("percent", format!("{:.0}", frac * 100.)), ("time", eta.to_string())])
        } else if q.size > 0 {
            format!("{:.0}% · {}", frac * 100., t(q.label))
        } else {
            t(q.label)
        };
        let can_pause = q.running && !q.locked;
        let can_resume = !q.running && !q.locked && matches!(q.state, QueueState::Paused | QueueState::Downloading | QueueState::Pending);
        let can_retry = !q.running && !q.locked && q.state == QueueState::Failed;
        let failed = q.state == QueueState::Failed;
        let id = q.id.clone();
        div()
            .min_h(px(48.))
            .py_1()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .px_6()
            .border_b_1()
            .border_color(p.stroke_weak)
            .text_size(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().truncate().child(q.name.clone()))
                    .when_some(q.note.clone(), |d, n| {
                        d.child(div().text_size(px(11.)).text_color(if failed { p.danger } else { p.text_subdued }).child(n))
                    }),
            )
            .child(div().w(px(110.)).flex_none().text_color(p.text_subdued).child(if q.size > 0 { crate::fmt::bytes(q.size) } else { "?".into() }))
            .child(
                div()
                    .w(px(260.))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(progress_bar(frac, if failed { p.danger } else if q.running { p.legacy_orange } else { p.text_subdued }))
                    .child(div().text_size(px(11.)).italic().text_color(p.text_subdued).child(detail)),
            )
            .child(
                div()
                    .w(px(84.))
                    .flex_none()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .when(can_pause, |d| {
                        let id = id.clone();
                        d.child(icon_button(SharedString::from(format!("pause-{id}")), "pause", 24.).tooltip(tip("Pause")).nav().on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                this.engine.pause_download(&id);
                                cx.notify();
                            },
                        )))
                    })
                    .when(can_resume || can_retry, |d| {
                        let id = id.clone();
                        d.child(
                            icon_button(SharedString::from(format!("resume-{id}")), if can_retry { "rotate-cw" } else { "play" }, 24.)
                                .tooltip(tip(if can_retry { "Retry" } else { "Resume" }))
                                .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.engine.resume_download(&id);
                                    cx.notify();
                                })),
                        )
                    })
                    .when(!q.locked, |d| {
                        d.child(icon_button(SharedString::from(format!("cancel-{id}")), "x", 24.).tooltip(tip("Cancel")).nav().on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                this.engine.cancel_download(&id);
                                cx.notify();
                            },
                        )))
                    }),
            )
            .into_any_element()
    }

    fn render_download_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = palette();
        let s = self.engine.snapshot();
        let mut out = Vec::new();
        for ix in range {
            let Some(id) = self.download_rows.get(ix) else { continue };
            let Some(d) = s.downloads.files.get(id) else { continue };
            let path = d.path.clone();
            let from_vortex = d.origin == DownloadOrigin::Vortex;
            let installed = s.game_state.mods.values().find(|m| d.installed_as(m)).map(|m| m.id.clone());
            let broken = s.downloads.broken.contains_key(id);
            let can_redownload = broken && (d.nexus.is_some() || s.downloads.sources.contains_key(id));
            let (status, color) = if broken {
                ("Damaged", p.danger)
            } else if installed.is_some() {
                ("Installed", p.success)
            } else if from_vortex {
                ("Vortex's copy", p.text_subdued)
            } else {
                ("Finished", p.text_subdued)
            };
            let (install_id, delete_id, redownload_id) = (id.clone(), id.clone(), id.clone());
            out.push(
                div()
                    .id(("download-row", ix))
                    .w_full()
                    .h(px(ROW_H))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .px_6()
                    .text_size(px(12.))
                    .hover(|s| s.bg(p.tint_low))
                    .child(div().flex_1().min_w_0().truncate().child(d.file_name.clone()))
                    .child(div().w(px(130.)).flex_none().text_color(p.text_subdued).child(crate::fmt::ago(d.finished_at)))
                    .child(div().w(px(100.)).flex_none().text_color(p.text_subdued).child(crate::fmt::bytes(d.size)))
                    .child(div().w(px(110.)).flex_none().text_color(color).child(t(status)))
                    .child(
                        div()
                            .w(px(150.))
                            .flex_none()
                            .flex()
                            .flex_row()
                            .justify_end()
                            .child(icon_button(("install", ix), "package-plus", 24.).tooltip(tip("Install")).nav().on_click(cx.listener(
                                move |this, _: &ClickEvent, _, cx| {
                                    let (engine, id) = (this.engine.clone(), install_id.clone());
                                    this.engine.spawn(async move { engine.install_download(&id).await.map(|_| ()) });
                                    cx.notify();
                                },
                            )))
                            .when_some(installed, |d, mod_id| {
                                d.child(icon_button(("show-mod", ix), "puzzle", 24.).tooltip(tip("Show the installed mod")).nav().on_click(cx.listener(
                                    move |this, _: &ClickEvent, window, cx| {
                                        this.selected_mod = Some(mod_id.clone());
                                        this.go(Page::Mods, window, cx);
                                    },
                                )))
                            })
                            .when(can_redownload, |d| {
                                d.child(icon_button(("redownload", ix), "refresh-cw", 24.).tooltip(tip("Delete & Redownload")).nav().on_click(cx.listener(
                                    move |this, _: &ClickEvent, _, cx| {
                                        if let Err(e) = this.engine.redownload(&redownload_id, AfterDownload::Keep) {
                                            this.engine.notify(vortex_core::engine::Level::Error, format!("{e:#}"));
                                        }
                                        cx.notify();
                                    },
                                )))
                            })
                            .child(
                                icon_button(("reveal", ix), "folder-open", 24.)
                                    .tooltip(tip("Open in folder"))
                                    .nav().on_click(cx.listener(move |_, _: &ClickEvent, _, cx| cx.reveal_path(&path))),
                            )
                            .child(icon_button(("delete", ix), "trash", 24.).tooltip(tip("Delete")).nav().on_click(cx.listener(
                                move |this, _: &ClickEvent, _, cx| {
                                    this.engine.confirm_delete_downloads(vec![delete_id.clone()]);
                                    cx.notify();
                                },
                            ))),
                    )
                    .into_any_element(),
            );
        }
        out
    }
}
