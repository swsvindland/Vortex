//! "View Logs" (upstream `diagnostics_files/DiagnosticsFilesDialog.tsx`):
//! Vortex RS's sessions from `<data>/logs`, one picked, its lines filtered
//! by level, copied to the clipboard, or the folder opened.

use std::ops::Range;
use std::sync::Arc;

use chrono::Local;
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::logs::{LogLevel, LogLine, Session};

use crate::app::MainView;
use crate::i18n::{t, tr};
use crate::nav::{self, Nav as _};
use crate::pages::collection_dialogs::{footer, modal, scrim};
use crate::theme::palette;

/// Rows made for a session and the levels shown.
type RowCache = (Option<usize>, [bool; 4], Arc<Vec<Row>>);

pub struct LogsDialog {
    /// `None` while reading; an error message when that failed.
    pub sessions: Option<Result<Vec<Session>, String>>,
    pub selected: Option<usize>,
    /// Shown levels, in [`LogLevel::ALL`]'s order (debug off, as upstream).
    pub show: [bool; 4],
    pub scroll: UniformListScrollHandle,
    /// The list's rows for (selected, show).
    cache: Option<RowCache>,
}

impl LogsDialog {
    fn shown(&self, level: LogLevel) -> bool {
        self.show[LogLevel::ALL.iter().position(|l| *l == level).unwrap_or(0)]
    }

    fn session(&self) -> Option<&Session> {
        self.sessions.as_ref()?.as_ref().ok()?.get(self.selected?)
    }

    /// The selected session's lines the filters let through.
    fn lines(&self) -> Vec<&LogLine> {
        self.session().map(|s| s.logs.iter().filter(|l| self.shown(l.level)).collect()).unwrap_or_default()
    }

    fn rows(&mut self) -> Arc<Vec<Row>> {
        if let Some((selected, show, rows)) = &self.cache
            && *selected == self.selected
            && *show == self.show
        {
            return rows.clone();
        }
        let built = Arc::new(rows(&self.lines()));
        self.cache = Some((self.selected, self.show, built.clone()));
        built
    }
}

/// One row of the list: an entry's first line, or one of its continuations.
struct Row {
    head: Option<(String, LogLevel)>,
    text: String,
}

fn rows(lines: &[&LogLine]) -> Vec<Row> {
    let mut out = Vec::new();
    for l in lines {
        for (i, part) in l.text.split('\n').enumerate() {
            out.push(Row { head: (i == 0).then(|| (l.time.clone(), l.level)), text: part.to_string() });
        }
    }
    out
}

impl MainView {
    pub fn open_logs_dialog(&mut self, cx: &mut Context<Self>) {
        self.extras.logs =
            Some(LogsDialog { sessions: None, selected: None, show: [false, true, true, true], scroll: UniformListScrollHandle::new(), cache: None });
        let dir = self.engine.paths.log_dir();
        let task = cx.background_executor().spawn(async move { vortex_core::logs::load(&dir) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |view, cx| {
                if let Some(d) = view.extras.logs.as_mut() {
                    d.sessions = Some(result.map_err(|e| {
                        view.engine.notify(vortex_core::engine::Level::Error, tr("Failed to read Vortex logs: {{error}}", &[("error", format!("{e:#}"))]));
                        format!("{e:#}")
                    }));
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn render_log_rows(&mut self, range: Range<usize>, _cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = palette();
        let Some(dialog) = self.extras.logs.as_mut() else { return Vec::new() };
        let all = dialog.rows();
        all.iter()
            .skip(range.start)
            .take(range.len())
            .map(|row| {
                let color = |level: LogLevel| match level {
                    LogLevel::Error => p.danger,
                    LogLevel::Warn => p.warning,
                    LogLevel::Info => p.text_moderate,
                    LogLevel::Debug => p.text_subdued,
                };
                let line = match &row.head {
                    Some((time, level)) => div()
                        .flex()
                        .flex_row()
                        .gap_1()
                        .child(div().flex_none().text_color(p.text_subdued).child(format!("{time} - ")))
                        .child(div().flex_none().text_color(color(*level)).child(level.label()))
                        .child(div().flex_none().text_color(p.text_subdued).child(" - "))
                        .child(div().truncate().text_color(p.text_strong).child(row.text.clone())),
                    None => div().pl(px(24.)).truncate().text_color(p.text_moderate).child(row.text.clone()),
                };
                div().h(px(20.)).text_size(px(12.)).font_family("monospace").child(line).into_any_element()
            })
            .collect()
    }

    pub(crate) fn render_logs_dialog(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let count = self.extras.logs.as_mut().map(|d| d.rows().len()).unwrap_or(0);
        let Some(dialog) = self.extras.logs.as_ref() else { return div().into_any_element() };
        let body: AnyElement = match &dialog.sessions {
            None => div().p_6().text_size(px(13.)).text_color(p.text_subdued).child(t("Loading...")).into_any_element(),
            Some(Err(_)) => div().p_6().text_size(px(14.)).text_color(p.text_moderate).child(t("An error occurred loading Vortex logs.")).into_any_element(),
            Some(Ok(sessions)) if sessions.is_empty() => {
                div().p_6().text_size(px(14.)).text_color(p.text_moderate).child(t("An error occurred loading Vortex logs.")).into_any_element()
            }
            Some(Ok(sessions)) => {
                let selected = dialog.selected;
                let list = div().id("log-sessions").w(px(330.)).flex_none().h_full().overflow_y_scroll().nav_scroll().flex().flex_col().gap_1().children(
                    sessions.iter().enumerate().map(|(i, s)| {
                        let from = s.from.with_timezone(&Local).format("%Y-%m-%d %H:%M:%S").to_string();
                        let to = s.to.with_timezone(&Local).format("%Y-%m-%d %H:%M:%S").to_string();
                        let errors = s.errors();
                        let mut text = format!("{} {from} {} {to}", t("From"), t("to"));
                        if errors > 0 {
                            text.push_str(&format!(" - {}", tr("{{ count }} error", &[("count", errors.to_string())])));
                        }
                        div()
                            .id(("log-session", i))
                            .p_2()
                            .rounded(px(4.))
                            .cursor_pointer()
                            .text_size(px(12.))
                            .border_1()
                            .border_color(p.stroke_weak)
                            .when(selected == Some(i), |d| d.bg(p.primary).text_color(p.text_inverted))
                            .when(selected != Some(i), |d| d.text_color(p.text_moderate).hover(|s| s.bg(p.surface_mid)))
                            .child(text)
                            .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                if let Some(d) = this.extras.logs.as_mut() {
                                    d.selected = Some(i);
                                }
                                cx.notify();
                            }))
                    }),
                );
                let log = match dialog.session() {
                    None => div().flex_1(),
                    Some(_) => {
                        let filters = div().flex().flex_row().items_center().gap_4().children(LogLevel::ALL.iter().enumerate().map(|(i, level)| {
                            nav::control(Checkbox::new(SharedString::from(format!("log-filter-{}", level.name())))
                                .label(t(level.label()))
                                .checked(dialog.show[i])
                                .on_click(cx.listener(move |this, _: &bool, _, cx| {
                                    if let Some(d) = this.extras.logs.as_mut() {
                                        d.show[i] = !d.show[i];
                                    }
                                    cx.notify();
                                })))
                        }));
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div().flex().flex_row().items_center().child(filters).child(div().flex_1()).child(
                                    nav::button("log-copy").outline().small().label(t("Copy to Clipboard")).on_click(cx.listener(
                                        |this, _: &ClickEvent, _, cx| {
                                            if let Some(d) = this.extras.logs.as_ref() {
                                                let text = vortex_core::logs::clipboard_text(d.lines());
                                                cx.write_to_clipboard(ClipboardItem::new_string(text));
                                            }
                                        },
                                    )),
                                ),
                            )
                            .child(
                                div().flex_1().min_h_0().p_2().rounded(px(4.)).bg(p.surface_low).child(
                                    nav::list(uniform_list("log-lines", count, cx.processor(|this, range: Range<usize>, _window, cx| this.render_log_rows(range, cx)))
                                        .track_scroll(&dialog.scroll)
                                        .size_full()),
                                ),
                            )
                    }
                };
                div().flex().flex_row().gap_4().h(px(520.)).child(list).child(log).into_any_element()
            }
        };
        let dialog = modal("logs-dialog", 1100., t("View Logs")).child(body).child(
            footer()
                .child(nav::button("logs-close").label(t("Close")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.extras.logs = None;
                    cx.notify();
                })))
                .child(nav::button("logs-open-folder").primary().label(t("Open Log Folder")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    let dir = this.engine.paths.log_dir();
                    cx.open_with_system(&dir);
                }))),
        );
        scrim("logs-scrim", dialog).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use vortex_core::logs::LogLine;

    use super::rows;

    #[test]
    fn continuations_get_their_own_rows() {
        let lines = vortex_core::logs::parse("2026-12-18T10:00:00Z ERROR a: one\ntwo\n2026-12-18T10:00:01Z  INFO b: three\n");
        let refs: Vec<&LogLine> = lines.iter().collect();
        let r = rows(&refs);
        assert_eq!(r.iter().map(|r| r.text.as_str()).collect::<Vec<_>>(), ["a: one", "two", "b: three"]);
        assert!(r[0].head.is_some() && r[1].head.is_none() && r[2].head.is_some());
    }
}
