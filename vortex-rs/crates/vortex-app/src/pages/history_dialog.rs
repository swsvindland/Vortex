//! "Event history" (upstream `history_management/HistoryDialog.tsx`): a
//! stack's events, newest first, each with when, the game, what happened
//! and its revert button.

use chrono::{DateTime, Utc};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::history::{HistoryEvent, Revertability, Text};

use crate::app::MainView;
use crate::i18n::{t, tr};
use crate::nav::{self, Nav as _};
use crate::pages::collection_dialogs::{footer, modal, scrim};
use crate::theme::palette;

const SEC_PER_MIN: i64 = 60;
const SEC_PER_HOUR: i64 = SEC_PER_MIN * 60;
const SEC_PER_DAY: i64 = SEC_PER_HOUR * 24;
const SEC_PER_WEEK: i64 = SEC_PER_DAY * 7;
const SEC_PER_MONTH: i64 = SEC_PER_DAY * 30;
const SEC_PER_YEAR: i64 = SEC_PER_DAY * 365;

/// Upstream `util/relativeTime.ts`: the English key and its count.
pub fn relative_time(then: DateTime<Utc>, now: DateTime<Utc>) -> (&'static str, Option<i64>) {
    let delta = (now - then).num_seconds().max(0);
    let days = (delta as f64 / SEC_PER_DAY as f64).round() as i64;
    if delta < SEC_PER_MIN {
        ("seconds ago", None)
    } else if delta < SEC_PER_HOUR {
        ("{{ count }} minute ago", Some(delta / SEC_PER_MIN))
    } else if delta < SEC_PER_DAY {
        ("{{ count }} hour ago", Some(delta / SEC_PER_HOUR))
    } else if days <= 7 {
        // Days are rounded, so up to 7 they read as days.
        ("{{ count }} day ago", Some(days))
    } else if delta < SEC_PER_MONTH {
        ("{{ count }} week ago", Some(delta / SEC_PER_WEEK))
    } else if delta < SEC_PER_YEAR {
        ("{{ count }} month ago", Some(delta / SEC_PER_MONTH))
    } else {
        ("{{ count }} year ago", Some(delta / SEC_PER_YEAR))
    }
}

fn ago_text(then: DateTime<Utc>) -> String {
    match relative_time(then, Utc::now()) {
        (key, Some(count)) => tr(key, &[("count", count.to_string())]),
        (key, None) => t(key),
    }
}

fn text(x: &Text) -> String {
    let args: Vec<(&str, String)> = x.args.iter().map(|(k, v)| (*k, v.clone())).collect();
    tr(x.key, &args)
}

impl MainView {
    pub fn open_history(&mut self, stack: &'static str, cx: &mut Context<Self>) {
        self.extras.history = Some(stack);
        cx.notify();
    }

    fn history_row(&self, stack: &'static str, ev: HistoryEvent, cx: &mut Context<Self>) -> Div {
        let p = palette();
        let can = self.engine.history_revertability(&ev);
        let game = vortex_core::games::by_id(&ev.game_id).map(|g| g.name().to_string()).unwrap_or_else(|| ev.game_id.clone());
        let id = ev.id.clone();
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_4()
            .min_h(px(40.))
            .px_3()
            .border_b_1()
            .border_color(p.stroke_weak)
            .text_size(px(13.))
            .when(can == Revertability::Invalid, |d| d.opacity(0.8))
            .child(div().w(px(140.)).flex_none().text_color(p.text_subdued).child(ago_text(ev.timestamp)))
            .child(div().w(px(160.)).flex_none().truncate().text_color(p.text_moderate).child(game))
            .child(div().flex_1().min_w_0().text_color(p.text_strong).child(text(&ev.event.describe())))
            .child(div().w(px(170.)).flex_none().when_some(ev.event.describe_revert(), |d, label| {
                d.child(
                    nav::button(SharedString::from(format!("history-revert-{id}")))
                        .outline()
                        .small()
                        .w_full()
                        .label(text(&label))
                        .disabled(can != Revertability::Yes)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.engine.revert_history_event(stack, &id);
                            cx.notify();
                        })),
                )
            }))
    }

    pub(crate) fn render_history_dialog(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let Some(stack) = self.extras.history else { return div().into_any_element() };
        let events = self.engine.history(stack);
        let rows: Vec<Div> = events.into_iter().map(|ev| self.history_row(stack, ev, cx)).collect();
        let empty = rows.is_empty();
        let dialog = modal("history-dialog", 960., t("Event history"))
            .max_h(relative(0.9))
            .child(
                div()
                    .id("history-list")
                    .max_h(px(520.))
                    .overflow_y_scroll().nav_scroll()
                    .flex()
                    .flex_col()
                    .children(rows)
                    .when(empty, |d| d.child(div().p_3().text_size(px(13.)).text_color(p.text_subdued).child(t("No events")))),
            )
            .child(div().p_2().rounded(px(4.)).bg(p.surface_low).text_size(px(12.)).text_color(p.text_moderate).child(t(
                "Please note that this is not \"Undo\"! This screen allows you to revert specific actions but we make no promises that this actually returns Vortex or your game to the state before that action. Not every Action can be undone.",
            )))
            .child(footer().child(nav::button("history-close").label(t("Close")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.extras.history = None;
                cx.notify();
            }))));
        scrim("history-scrim", dialog).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use chrono::Utc;

    use super::{SEC_PER_DAY, SEC_PER_HOUR, relative_time};

    #[test]
    fn upstreams_relative_time() {
        let now = Utc::now();
        let ago = |secs: i64| relative_time(now - chrono::Duration::seconds(secs), now);
        assert_eq!(ago(5), ("seconds ago", None));
        assert_eq!(ago(61), ("{{ count }} minute ago", Some(1)));
        assert_eq!(ago(3 * SEC_PER_HOUR + 5), ("{{ count }} hour ago", Some(3)));
        // Rounded days up to 7.
        assert_eq!(ago(SEC_PER_DAY * 6 + SEC_PER_HOUR * 13), ("{{ count }} day ago", Some(7)));
        assert_eq!(ago(SEC_PER_DAY * 10), ("{{ count }} week ago", Some(1)));
        assert_eq!(ago(SEC_PER_DAY * 65), ("{{ count }} month ago", Some(2)));
        assert_eq!(ago(SEC_PER_DAY * 800), ("{{ count }} year ago", Some(2)));
    }
}
