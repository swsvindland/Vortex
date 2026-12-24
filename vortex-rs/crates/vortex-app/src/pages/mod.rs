//! Pages of the content pane.

pub mod bethesda_checks;
pub mod browse;
pub mod categories;
pub mod collection_dialogs;
pub mod collection_manage;
pub mod collections;
pub mod conflicts;
pub mod about;
pub mod dashboard;
pub mod downloads;
pub mod external_changes;
pub mod extras;
pub mod file_picker;
pub mod fomod_dialog;
pub mod install_question;
pub mod games;
pub mod import_dialog;
pub mod interface_settings;
pub mod health_check;
pub mod health_files;
pub mod history_dialog;
pub mod load_order;
pub mod logs_dialog;
pub mod mod_details;
pub mod mods;
pub mod mods_table;
pub mod plugins;
pub mod profiles;
pub mod question_dialog;
pub mod saves;
pub mod scan;
pub mod settings;
pub mod shell;
pub mod support;
pub mod theme_settings;
pub mod tools;
pub mod updates;
pub mod workshop;

use gpui_kit::component::Sizable as _;
use gpui_kit::*;

use crate::nav::Nav as _;
use crate::theme::palette;
use crate::widgets::icon;

/// Vortex's PageHeader: orange pictogram, title, subtitle, actions on the right,
/// and a 1px rule below.
pub fn page_header(icon_name: &str, title: impl Into<SharedString>, subtitle: impl Into<SharedString>, actions: impl IntoElement) -> Div {
    let p = palette();
    div()
        .w_full()
        .flex_shrink_0()
        .py_3()
        .border_b_1()
        .border_color(p.stroke_weak)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .px_6()
                .child(
                    div()
                        .size(px(44.))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(p.primary)
                        .child(icon(icon_name).with_size(px(36.))),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(160.))
                        .flex()
                        .flex_col()
                        .child(div().text_size(px(18.)).font_weight(FontWeight::MEDIUM).text_color(p.text_moderate).truncate().child(crate::i18n::t(&title.into())))
                        .child(div().text_size(px(14.)).text_color(p.text_subdued).truncate().child(crate::i18n::t(&subtitle.into()))),
                )
                // Actions wrap onto more rows rather than run off the page.
                .child(div().flex().flex_row().flex_wrap().justify_end().items_center().gap_2().min_w_0().child(actions)),
        )
}

/// Standard scrollable page body with Vortex's 24px padding.
pub fn page_body(id: &'static str) -> Stateful<Div> {
    div().id(id).flex_1().min_h_0().overflow_y_scroll().nav_scroll().p_6().flex().flex_col().gap_6()
}
