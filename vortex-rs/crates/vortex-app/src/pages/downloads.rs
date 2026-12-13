//! Downloads page (`DM/views/DownloadView.tsx`): speed graph, active downloads, history.

use std::ops::Range;
use std::sync::atomic::Ordering;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{IconName, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::state::DownloadOrigin;

use crate::app::MainView;
use crate::pages::page_header;
use crate::theme::palette;
use crate::widgets::{empty_state, icon_button, progress_bar, th};

const ROW_H: f32 = 36.;

impl MainView {
    pub fn render_downloads(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        self.refresh_download_rows();
        let active: Vec<(String, String, u64, u64, std::time::Duration)> = self
            .engine
            .snapshot()
            .active_downloads
            .iter()
            .map(|d| (d.id.clone(), d.name.clone(), d.progress.received.load(Ordering::Relaxed), d.progress.total.load(Ordering::Relaxed), d.started.elapsed()))
            .collect();

        let actions = Button::new("open-downloads").ghost().small().icon(IconName::FolderOpen).label("Open Folder").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            if let Some(g) = this.engine.game() {
                let path = this.engine.paths.downloads(g.id());
                this.open_path(&path, cx);
            }
        }));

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

        let active_list = div().flex().flex_col().children(active.into_iter().map(|(id, name, got, total, took)| {
            let frac = if total > 0 { got as f32 / total as f32 } else { 0. };
            let secs = took.as_secs_f64().max(0.001);
            let rate = got as f64 / secs;
            let eta = if total > got && rate > 1.0 { crate::fmt::duration(std::time::Duration::from_secs_f64((total - got) as f64 / rate)) } else { "…".into() };
            let cancel_id = id.clone();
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
                .child(
                    div()
                        .w(px(260.))
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(progress_bar(frac, p.legacy_orange))
                        .child(div().text_size(px(11.)).italic().text_color(p.text_subdued).child(format!("{:.0}% · {eta} left", frac * 100.))),
                )
                .child(icon_button(SharedString::from(format!("cancel-{id}")), "x", 24.).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.engine.cancel_download(&cancel_id);
                    cx.notify();
                })))
        }));

        let history_count = self.download_rows.len();
        let has_any = history_count > 0 || !self.engine.snapshot().active_downloads.is_empty();

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(page_header("download", "Downloads", "Everything downloaded for this game.", actions))
            .child(graph)
            .child(active_list)
            .map(|d| {
                if !has_any {
                    return d.child(empty_state("download", "No downloads yet", "Downloads from collections and the website show up here."));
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
                        .child(th("Filename").flex_1().min_w_0())
                        .child(th("Downloaded").w(px(130.)).flex_none())
                        .child(th("File Size").w(px(100.)).flex_none())
                        .child(th("Progress").w(px(100.)).flex_none())
                        .child(th("").w(px(56.)).flex_none()),
                )
                .child(
                    div().flex_1().min_h_0().child(
                        uniform_list("downloads", history_count, cx.processor(|this, range: Range<usize>, _window, cx| this.render_download_rows(range, cx)))
                            .track_scroll(&self.downloads_scroll)
                            .size_full(),
                    ),
                )
            })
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
                    .child(div().w(px(100.)).flex_none().text_color(p.text_subdued).child(if from_vortex { "Vortex's copy" } else { "Finished" }))
                    .child(
                        div().w(px(56.)).flex_none().flex().flex_row().justify_end().child(
                            icon_button(("reveal", ix), "folder-open", 24.)
                                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| cx.reveal_path(&path))),
                        ),
                    )
                    .into_any_element(),
            );
        }
        out
    }
}
