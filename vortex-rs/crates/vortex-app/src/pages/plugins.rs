//! Plugins page (upstream `gamebryo_plugin_management/views/PluginList.tsx`):
//! every installed plugin in load order, with its flags, the mod it comes
//! from, its index in the game, a toggle, and LOOT's "Sort now".

use std::ops::Range;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::*;
use vortex_core::games::gamebryo::plugins::PluginRow;

use crate::app::MainView;
use crate::pages::page_header;
use crate::theme::palette;
use crate::widgets::{empty_state, icon, pill, status_chip, th};

const ROW_H: f32 = 32.;

impl MainView {
    pub fn render_plugins(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let (rows, error, sorting, auto_sort) = {
            let s = self.engine.snapshot();
            (s.plugins.clone(), s.plugins_error.clone(), s.sorting_plugins, s.settings.plugins_auto_sort)
        };
        let actions = div()
            .flex()
            .flex_row()
            .gap_1()
            .child(
                Button::new("sort-plugins")
                    .ghost()
                    .small()
                    .icon(icon("arrow-down-up"))
                    .label(if sorting { "Sorting…" } else { "Sort now" })
                    .tooltip("Sort the plugins with LOOT")
                    .disabled(sorting || rows.is_none())
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.engine.sort_plugins();
                        cx.notify();
                    })),
            )
            .child(
                Button::new("refresh-plugins")
                    .ghost()
                    .small()
                    .icon(icon("refresh-cw"))
                    .label("Refresh")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.engine.refresh_plugins();
                        cx.notify();
                    })),
            );
        let subtitle = if auto_sort {
            "Plugins load in this order. LOOT sorts them after each deployment."
        } else {
            "Plugins load in this order. Automatic sorting is off (Settings)."
        };
        let header = page_header("layers", "Plugins", subtitle, actions);

        let Some(rows) = rows else {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .child(header)
                .child(empty_state("layers", "Reading the plugin list…", ""))
                .into_any_element();
        };
        if let Some(e) = error {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .child(header)
                .child(empty_state("layers", "The plugin list could not be read", e))
                .into_any_element();
        }

        let enabled = rows.iter().filter(|r| r.enabled).count();
        let summary = div().flex().flex_row().items_center().px_6().py_2().child(div().flex_1()).child(
            div()
                .text_size(px(12.))
                .text_color(p.text_subdued)
                .child(format!("{enabled} of {} plugins enabled", rows.len())),
        );
        let table_header = div()
            .flex()
            .flex_row()
            .items_center()
            .h(px(32.))
            .px_6()
            .gap_3()
            .border_b_1()
            .border_color(p.stroke_weak)
            .bg(p.surface_low)
            .child(th("Status").w(px(104.)).flex_none())
            .child(th("Plugin Name").flex_1().min_w_0())
            .child(th("Flags").w(px(170.)).flex_none())
            .child(th("Mod Index").w(px(80.)).flex_none())
            .child(th("Mod").w(px(240.)).flex_none());

        let count = rows.len();
        self.plugin_rows = rows;
        let list = uniform_list("plugins-list", count, cx.processor(|this, range: Range<usize>, _window, cx| this.render_plugin_rows(range, cx)))
            .track_scroll(&self.plugins_scroll)
            .size_full();

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(summary)
            .child(div().flex_1().min_h_0().flex().flex_col().child(table_header).child(div().flex_1().min_h_0().child(list)))
            .into_any_element()
    }

    fn render_plugin_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = palette();
        let mut out = Vec::with_capacity(range.len());
        for ix in range {
            let Some(r) = self.plugin_rows.get(ix).cloned() else { continue };
            let PluginRow { name, enabled, native, master, light, index, mod_name } = r;
            let toggle_name = name.clone();
            let status = if native {
                // Upstream shows no toggle for plugins the game always loads.
                div().w(px(104.)).flex_none().text_color(p.text_subdued).child("Always loaded")
            } else {
                div().w(px(104.)).flex_none().child(
                    status_chip(enabled).id(("plugin-toggle", ix)).cursor_pointer().hover(|s| s.opacity(0.85)).on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            this.engine.set_plugins_enabled(vec![toggle_name.clone()], !enabled);
                            cx.notify();
                        },
                    )),
                )
            };
            let mut flags = div().w(px(170.)).flex_none().flex().flex_row().gap_1();
            if native {
                flags = flags.child(pill("Native", p.surface_high, p.text_moderate));
            }
            if master {
                flags = flags.child(pill("Master", p.surface_high, p.text_moderate));
            }
            if light {
                flags = flags.child(pill("Light", p.surface_high, p.text_moderate));
            }
            out.push(
                div()
                    .id(("plugin-row", ix))
                    .w_full()
                    .h(px(ROW_H))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .px_6()
                    .text_size(px(12.))
                    .text_color(if enabled || native { p.text_strong } else { p.text_subdued })
                    .hover(|s| s.bg(p.tint_low))
                    .child(status)
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .child(flags)
                    .child(div().w(px(80.)).flex_none().font_family("Consolas").text_color(p.text_moderate).child(index.unwrap_or_default()))
                    .child(div().w(px(240.)).flex_none().truncate().text_color(p.text_subdued).child(mod_name.unwrap_or_default()))
                    .into_any_element(),
            );
        }
        out
    }
}
