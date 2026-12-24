//! Small Vortex-styled building blocks.

use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::*;

use crate::theme::palette;

/// A Lucide icon by file name, e.g. `icon("puzzle")`.
pub fn icon(name: &str) -> Icon {
    Icon::default().path(SharedString::from(format!("icons/{name}.svg")))
}

/// Legacy Vortex progress bar: 4px, orange fill on a grey track.
/// Plain divs, so redrawing many of them every frame is cheap.
pub fn progress_bar(fraction: f32, color: Hsla) -> Div {
    let p = palette();
    let f = fraction.clamp(0.0, 1.0);
    div()
        .h(px(4.))
        .w_full()
        .rounded(px(4.))
        .bg(p.surface_high)
        .overflow_hidden()
        .child(div().h_full().w(relative(f)).rounded(px(4.)).bg(color))
}

pub fn pill(text: impl Into<SharedString>, bg: Hsla, fg: Hsla) -> Div {
    div()
        .flex_shrink_0()
        .px(px(8.))
        .py(px(1.))
        .rounded_full()
        .text_size(px(10.))
        .font_weight(FontWeight::SEMIBOLD)
        .bg(bg)
        .text_color(fg)
        .child(text.into().to_uppercase())
}

pub fn section_title(text: impl Into<SharedString>) -> Div {
    let p = palette();
    div()
        .text_size(px(12.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(p.text_subdued)
        .child(text.into().to_uppercase())
}

pub fn label_value(label: impl Into<SharedString>, value: impl IntoElement) -> Div {
    let p = palette();
    div()
        .flex()
        .flex_row()
        .gap_3()
        .py(px(3.))
        .text_size(px(12.))
        .child(div().w(px(120.)).flex_shrink_0().text_color(p.text_subdued).child(label.into()))
        .child(div().flex_1().min_w_0().text_color(p.text_strong).child(value))
}

pub fn empty_state(icon_name: &str, title: impl Into<SharedString>, text: impl Into<SharedString>) -> Div {
    let p = palette();
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_2()
        .p_6()
        .child(icon(icon_name).with_size(px(48.)).text_color(p.text_weak))
        .child(div().text_size(px(18.)).text_color(p.text_moderate).child(title.into()))
        .child(div().text_size(px(14.)).max_w(px(480.)).text_center().text_color(p.text_subdued).child(text.into()))
}

/// Table header cell (legacy SuperTable: #a1a1aa, no wrap).
pub fn th(text: impl Into<SharedString>) -> Div {
    let p = palette();
    div().text_size(px(12.)).text_color(p.text_subdued).truncate().child(text.into())
}

/// A rounded panel on the content pane.
pub fn panel() -> Div {
    let p = palette();
    div().bg(p.panel_dark).border_1().border_color(p.stroke_weak).rounded(px(8.))
}

/// Status split button colours (Mods table).
pub fn status_chip(enabled: bool) -> Div {
    let p = palette();
    let (bg, label, ic) = if enabled { (p.success_weak, "Enabled", "toggle-right") } else { (p.status_disabled, "Disabled", "toggle-left") };
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .px(px(10.))
        .py(px(2.))
        .rounded(px(4.))
        .bg(bg)
        .text_size(px(12.))
        .text_color(p.text_strong)
        .child(icon(ic).with_size(px(14.)))
        .child(crate::i18n::t(label))
}

/// A Vortex "weak" icon button: transparent, hover tint.
pub fn icon_button(id: impl Into<ElementId>, icon_name: &str, size: f32) -> Stateful<Div> {
    let p = palette();
    div()
        .id(id)
        .size(px(size))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .text_color(p.text_subdued)
        .cursor_pointer()
        .hover(|s| s.bg(p.surface_mid).text_color(p.text_strong))
        .child(icon(icon_name).with_size(px(16.)))
}
