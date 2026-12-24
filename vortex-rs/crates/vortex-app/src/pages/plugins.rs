//! Plugins page (upstream `gamebryo_plugin_management/views/PluginList.tsx`):
//! every installed plugin in load order, with its flags (LOOT's dirty, clean
//! and message flags among them), its group, the mod it comes from, its
//! index in the game, a toggle, and LOOT's "Sort now". A click on a row
//! shows its details; the toolbar opens the rule editor ("Manage Rules",
//! `UserlistEditor.tsx`), the group editor ("Manage Groups",
//! `GroupEditor.tsx`, as lists rather than a graph) and "Reset Plugin Rules".
//! The cycle dialog of autosort's `reportCycle` lives here too. Ghosted
//! plugins show the "Ghost" status; the details have "Enable", "Disable"
//! and "Ghost".

use std::ops::Range;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::games::gamebryo::loot::{self, CycleFix, MessageKind, RuleKind, UserRule};
use vortex_core::games::gamebryo::plugins::PluginRow;

use crate::app::{MainView, Page};
use crate::i18n::{t, tr};
use crate::nav::{self, Nav as _};
use crate::pages::page_header;
use crate::theme::palette;
use crate::widgets::{empty_state, icon, icon_button, label_value, pill, section_title, status_chip, th};

const ROW_H: f32 = 32.;
const CLEANING_GUIDE_LINK: &str = "https://tes5edit.github.io/docs/7-mod-cleaning-and-error-checking.html";

/// The plugins page's own state.
#[derive(Default)]
pub struct PluginsUi {
    pub selected: Option<String>,
    /// Only the plugins of this mod (the "Show" button of the multiple
    /// plugins notice).
    pub filter_mod: Option<String>,
    pub dialog: Option<PluginDialog>,
    /// The fixes ticked in the cycle dialog.
    pub cycle_checked: Vec<bool>,
    /// The game whose rules and groups were read.
    lists_for: Option<String>,
    pub group_input: Option<Entity<InputState>>,
    /// The rule being made in "Manage Rules".
    pub rule_plugin: Option<String>,
    pub rule_kind: usize,
    pub rule_reference: Option<String>,
    /// The group rule being made in "Manage Groups".
    pub group_from: Option<String>,
    pub group_after: Option<String>,
}

#[derive(Clone, PartialEq)]
pub enum PluginDialog {
    Cycle,
    Rules,
    Groups,
    ConfirmReset,
    /// The Group column's choice for a plugin.
    PickGroup(String),
    Pick(PickTarget),
}

/// What a picker fills in.
#[derive(Clone, Copy, PartialEq)]
pub enum PickTarget {
    RulePlugin,
    RuleReference,
    GroupFrom,
    GroupAfter,
}

/// Scrim and frame of the page's dialogs, like the app's others.
fn dialog(id: &'static str, width: f32, title: impl Into<SharedString>) -> Stateful<Div> {
    let p = palette();
    div()
        .id(id)
        .w(px(width))
        .max_h(px(720.))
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
        .child(div().text_size(px(18.)).font_weight(FontWeight::MEDIUM).child(title.into()))
}

fn footer() -> Div {
    div().flex().flex_row().justify_end().gap_2()
}

/// A fix for a cycle, in upstream's words (`CycleFix::label`, translated).
fn fix_label(fix: &CycleFix) -> String {
    match fix {
        CycleFix::RemoveRule { plugin, reference, .. } => {
            tr("Remove custom rule between \"{{name}}\" and \"{{next}}\"", &[("name", reference.clone()), ("next", plugin.clone())])
        }
        CycleFix::Unassign { plugin } => tr("Remove custom group assignment to \"{{name}}\"", &[("name", plugin.clone())]),
        CycleFix::ResetGroups { first, first_group, second, second_group } => tr(
            "Reset customized groups between \"{{first}}@{{firstGroup}}\" and \"{{second}}@{{secondGroup}}\"",
            &[("first", first.clone()), ("firstGroup", first_group.clone()), ("second", second.clone()), ("secondGroup", second_group.clone())],
        ),
    }
}

/// The status of a ghosted plugin (upstream's "Ghost").
fn ghost_chip() -> Div {
    let p = palette();
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .px(px(10.))
        .py(px(2.))
        .rounded(px(4.))
        .bg(p.status_disabled)
        .text_size(px(12.))
        .text_color(p.text_subdued)
        .child(icon("ghost").with_size(px(14.)))
        .child(t("Ghost"))
}

fn message_color(kind: MessageKind) -> Hsla {
    let p = palette();
    match kind {
        MessageKind::Info => p.info_strong,
        MessageKind::Warning => p.warning,
        MessageKind::Danger => p.danger,
    }
}

impl MainView {
    pub fn render_plugins(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let game_id = self.engine.game().map(|g| g.id().to_string());
        if self.plugins_ui.lists_for != game_id {
            self.plugins_ui.lists_for = game_id;
            self.plugins_ui.selected = None;
            self.plugins_ui.filter_mod = None;
            self.engine.refresh_loot_lists();
        }
        if self.plugins_ui.group_input.is_none() {
            self.plugins_ui.group_input = Some(cx.new(|cx| InputState::new(window, cx).placeholder(t("New group name"))));
        }
        let (rows, error, sorting, auto_sort) = {
            let s = self.engine.snapshot();
            // Morrowind and Starfield sort on "Sort now" only.
            let game_sorts = self.engine.game().and_then(|g| g.loot()).is_none_or(|lg| lg.autosort);
            (s.plugins.clone(), s.plugins_error.clone(), s.sorting_plugins, s.settings.plugins_auto_sort.then_some(game_sorts))
        };
        let tool = |id: &'static str, ic: &'static str, label: &'static str| nav::button(id).ghost().small().icon(icon(ic)).label(t(label));
        let actions = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .justify_end()
            .gap_1()
            .child(
                tool("sort-plugins", "arrow-down-up", if sorting { "Sorting…" } else { "Sort Now" })
                    .tooltip(t("Sort the plugins with LOOT"))
                    .disabled(sorting || rows.is_none())
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.engine.sort_plugins();
                        cx.notify();
                    })),
            )
            .child(tool("manage-rules", "list-ordered", "Manage Rules").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.engine.refresh_loot_lists();
                this.plugins_ui.dialog = Some(PluginDialog::Rules);
                cx.notify();
            })))
            .child(tool("manage-groups", "group", "Manage Groups").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.engine.refresh_loot_lists();
                this.plugins_ui.dialog = Some(PluginDialog::Groups);
                cx.notify();
            })))
            .child(tool("reset-plugin-rules", "undo", "Reset Plugin Rules").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.plugins_ui.dialog = Some(PluginDialog::ConfirmReset);
                cx.notify();
            })))
            .child(tool("plugins-history", "list-clock", "History").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.open_history(vortex_core::history::PLUGINS, cx);
            })))
            .child(tool("refresh-plugins", "refresh-cw", "Refresh").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.engine.refresh_plugins();
                this.engine.refresh_loot_lists();
                cx.notify();
            })));
        let subtitle = match auto_sort {
            Some(true) => "Plugins load in this order. LOOT sorts them after each deployment.",
            Some(false) => "Plugins load in this order. Sort them with LOOT when you choose to.",
            None => "Plugins load in this order. Automatic sorting is off (Settings).",
        };
        let header = page_header("layers", "Plugins", subtitle, actions);

        let Some(rows) = rows else {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .child(header)
                .child(empty_state("layers", t("Reading the plugin list…"), ""))
                .into_any_element();
        };
        if let Some(e) = error {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .child(header)
                .child(empty_state("layers", t("The plugin list could not be read"), e))
                .into_any_element();
        }

        let enabled = rows.iter().filter(|r| r.enabled).count();
        let total = rows.len();
        let filter = self.plugins_ui.filter_mod.clone();
        let rows: Vec<PluginRow> = match &filter {
            Some(m) => rows.into_iter().filter(|r| r.mod_name.as_deref() == Some(m.as_str())).collect(),
            None => rows,
        };
        let summary = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_6()
            .py_2()
            .when_some(filter, |d, m| {
                d.child(
                    div()
                        .id("plugin-mod-filter")
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .px_2()
                        .rounded(px(4.))
                        .bg(p.surface_mid)
                        .text_size(px(12.))
                        .cursor_pointer()
                        .child(tr("Mod: {{mod}}", &[("mod", m.to_string())]))
                        .child(icon("x").with_size(px(12.)))
                        .nav().on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.plugins_ui.filter_mod = None;
                            cx.notify();
                        })),
                )
            })
            .child(div().flex_1())
            .child(div().text_size(px(12.)).text_color(p.text_subdued).child(tr("{{enabled}} of {{total}} plugins enabled", &[("enabled", enabled.to_string()), ("total", total.to_string())])));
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
            .child(th(t("Status")).w(px(104.)).flex_none())
            .child(th(t("Plugin Name")).flex_1().min_w(px(180.)))
            .child(th(t("Flags")).w(px(150.)).flex_none())
            .child(th(t("Group")).w(px(140.)).flex_none())
            .child(th(t("Mod Index")).w(px(70.)).flex_none())
            .child(th(t("Mod")).flex_1().min_w_0());

        let count = rows.len();
        self.plugin_rows = rows;
        let list = nav::list(uniform_list("plugins-list", count, cx.processor(|this, range: Range<usize>, _window, cx| this.render_plugin_rows(range, cx)))
            .track_scroll(&self.plugins_scroll)
            .size_full());
        let details = self.plugins_ui.selected.clone().and_then(|name| self.render_plugin_details(&name, cx));

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(summary)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .child(div().flex_1().min_w_0().flex().flex_col().child(table_header).child(div().flex_1().min_h_0().child(list)))
                    .children(details),
            )
            .into_any_element()
    }

    fn render_plugin_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = palette();
        let (info, groups) = {
            let s = self.engine.snapshot();
            (s.plugin_info.clone(), s.loot_lists.as_ref().map(|l| l.plugin_groups.clone()).unwrap_or_default())
        };
        let selected = self.plugins_ui.selected.clone();
        let mut out = Vec::with_capacity(range.len());
        for ix in range {
            let Some(r) = self.plugin_rows.get(ix).cloned() else { continue };
            let PluginRow { name, enabled, native, master, light, index, mod_name, ghost } = r;
            let lower = name.to_lowercase();
            let loot_info = info.get(&lower);
            let toggle_name = name.clone();
            let status = if native {
                // Upstream shows no toggle for plugins the game always loads.
                div().w(px(104.)).flex_none().text_color(p.text_subdued).child(t("Always loaded"))
            } else {
                // A ghosted plugin's toggle unghosts and enables it (upstream).
                let chip = if ghost { ghost_chip() } else { status_chip(enabled) };
                div().w(px(104.)).flex_none().child(chip.id(("plugin-toggle", ix)).cursor_pointer().hover(|s| s.opacity(0.85)).nav().on_click(
                    cx.listener(move |this, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        this.engine.set_plugins_enabled(vec![toggle_name.clone()], ghost || !enabled);
                        cx.notify();
                    }),
                ))
            };
            let mut flags = div().w(px(150.)).flex_none().flex().flex_row().gap_1().overflow_hidden();
            if native {
                flags = flags.child(pill(t("Native"), p.surface_high, p.text_moderate));
            }
            if master {
                flags = flags.child(pill(t("Master"), p.surface_high, p.text_moderate));
            }
            if light {
                flags = flags.child(pill(t("Light"), p.surface_high, p.text_moderate));
            }
            if let Some(i) = loot_info {
                // Upstream's flag icons: "Requires cleaning (LOOT)", "Verified
                // clean (LOOT)", "LOOT Messages".
                if !i.dirty.is_empty() {
                    flags = flags.child(pill(t("Dirty"), p.danger_weak, p.text_strong));
                } else if !i.clean.is_empty() {
                    flags = flags.child(pill(t("Clean"), p.success_weak, p.text_strong));
                }
                if let Some(worst) = i.messages.iter().map(|(k, _)| *k).max_by_key(|k| *k as u8) {
                    flags = flags.child(icon("message-square-warning").with_size(px(14.)).text_color(message_color(worst)));
                }
            }
            let (group, custom) = groups
                .get(&lower)
                .cloned()
                .or_else(|| loot_info.map(|i| (i.group.clone().unwrap_or_else(|| "default".into()), i.custom_group)))
                .unwrap_or_else(|| ("default".into(), false));
            let group_name = name.clone();
            let group_cell = div()
                .id(("plugin-group", ix))
                .w(px(140.))
                .flex_none()
                .truncate()
                .cursor_pointer()
                .text_color(if custom { p.text_strong } else { p.text_moderate })
                .hover(|s| s.text_color(p.text_strong))
                .child(if custom { format!("{group} *") } else { group })
                .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.engine.refresh_loot_lists();
                    this.plugins_ui.dialog = Some(PluginDialog::PickGroup(group_name.clone()));
                    cx.notify();
                }));
            let select_name = name.clone();
            let is_selected = selected.as_deref() == Some(name.as_str());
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
                    .when(ghost, |d| d.italic())
                    .when(is_selected, |d| d.bg(p.tint_mid))
                    .hover(|s| s.bg(p.tint_low))
                    .cursor_pointer()
                    .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.plugins_ui.selected = Some(select_name.clone());
                        cx.notify();
                    }))
                    .child(status)
                    .child(div().flex_1().min_w(px(180.)).truncate().child(name))
                    .child(flags)
                    .child(group_cell)
                    .child(div().w(px(70.)).flex_none().font_family("Consolas").text_color(p.text_moderate).child(index.unwrap_or_default()))
                    .child(div().flex_1().min_w_0().truncate().text_color(p.text_subdued).child(mod_name.unwrap_or_default()))
                    .into_any_element(),
            );
        }
        out
    }

    /// The details of the selected plugin (upstream's details pane).
    fn render_plugin_details(&mut self, name: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = palette();
        let (row, info, group) = {
            let s = self.engine.snapshot();
            let row = s.plugins.as_ref()?.iter().find(|r| r.name == name).cloned()?;
            let lower = name.to_lowercase();
            let group = s.loot_lists.as_ref().and_then(|l| l.plugin_groups.get(&lower).cloned());
            (row, s.plugin_info.get(&lower).cloned(), group)
        };
        let info = info.unwrap_or_default();
        let (group, custom) = group.unwrap_or_else(|| (info.group.clone().unwrap_or_else(|| "default".into()), info.custom_group));
        let mut flags = Vec::new();
        if row.native {
            flags.push(t("Loaded by the engine, can't be configured"));
        }
        if row.master {
            flags.push(t("Master"));
        }
        if row.light {
            flags.push(t("Light"));
        }
        let text = |s: String| div().text_size(px(12.)).text_color(p.text_moderate).child(s);
        let mut body = div().flex().flex_col().gap_2().p_4();
        // Upstream's plugin actions: "Enable", "Disable" and "Ghost" (which
        // the game's own plugins don't have).
        if !row.native {
            let action = |id: &'static str, ic: &'static str, label: &str| nav::button(id).small().ghost().icon(icon(ic)).label(t(label));
            let (on, off, ghost, is_ghost) = (name.to_string(), name.to_string(), name.to_string(), row.ghost);
            body = body.child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_1()
                    .child(action("plugin-enable", "toggle-right", "Enable").disabled(row.enabled && !row.ghost).on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            this.engine.set_plugins_enabled(vec![on.clone()], true);
                            cx.notify();
                        },
                    )))
                    .child(action("plugin-disable", "toggle-left", "Disable").disabled(!row.enabled && !row.ghost).on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            this.engine.set_plugins_enabled(vec![off.clone()], false);
                            cx.notify();
                        },
                    )))
                    .child(
                        action("plugin-ghost", "ghost", if row.ghost { "Unghost" } else { "Ghost" })
                            .tooltip(t("Hide the plugin from the game: it is renamed to .ghost and kept in its place"))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.engine.set_plugins_ghosted(vec![ghost.clone()], !is_ghost);
                                cx.notify();
                            })),
                    ),
            );
        }
        // Morrowind's own plugins page orders its plugins by hand (upstream
        // `morrowind-plugin-management`, drag and drop there).
        if self.engine.game().is_some_and(|g| g.id() == "morrowind") {
            let (up, down) = (name.to_string(), name.to_string());
            body = body.child(
                div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .child(nav::button("plugin-up").small().ghost().icon(icon("arrow-up")).label(t("Move up")).on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            this.engine.move_plugin(up.clone(), -1);
                            cx.notify();
                        },
                    )))
                    .child(nav::button("plugin-down").small().ghost().icon(icon("arrow-down")).label(t("Move down")).on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.engine.move_plugin(down.clone(), 1);
                            cx.notify();
                        }),
                    )),
            );
        }
        if row.ghost {
            flags.push(t("Ghost"));
        }
        body = body
            .child(label_value(t("Mod"), row.mod_name.clone().unwrap_or_else(|| "-".into())))
            .child(label_value(t("Group"), if custom { tr("{{group}} (manually assigned)", &[("group", group.to_string())]) } else { group }))
            .when_some(info.version.clone(), |d, v| d.child(label_value(t("Version"), v)))
            .child(label_value(t("Flags"), if flags.is_empty() { "-".to_string() } else { flags.join(", ") }))
            .when(!info.tags.is_empty(), |d| d.child(label_value(t("Tags"), info.tags.join(", "))))
            .when(!info.masters.is_empty(), |d| {
                d.child(section_title(t("Masters"))).children(info.masters.iter().map(|m| text(m.clone())))
            });
        if !info.dirty.is_empty() || !info.clean.is_empty() {
            body = body.child(section_title(t("LOOT cleaning info")));
            for c in info.dirty.iter() {
                body = body.child(div().text_size(px(12.)).text_color(p.warning).child(c.describe()));
            }
            for c in info.clean.iter() {
                body = body.child(div().text_size(px(12.)).text_color(p.success).child(c.describe()));
            }
            if !info.dirty.is_empty() {
                body = body.child(
                    div()
                        .id("cleaning-guide")
                        .text_size(px(12.))
                        .text_color(p.info_strong)
                        .cursor_pointer()
                        .child(t("Read about mod cleaning"))
                        .nav().on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.open_url(CLEANING_GUIDE_LINK))),
                );
            }
        }
        body = body.child(section_title(t("LOOT Messages (only updates on sort)")));
        if info.messages.is_empty() {
            body = body.child(text(t("None")));
        }
        for (kind, msg) in &info.messages {
            body = body.child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .text_size(px(12.))
                    .child(div().w(px(3.)).flex_none().rounded(px(2.)).bg(message_color(*kind)))
                    .child(div().flex_1().min_w_0().text_color(p.text_moderate).child(msg.clone())),
            );
        }
        Some(
            div()
                .id("plugin-details")
                .w(px(340.))
                .h_full()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .bg(p.panel)
                .border_l_1()
                .border_color(p.stroke_weak)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .p_4()
                        .border_b_1()
                        .border_color(p.stroke_weak)
                        .child(div().flex_1().min_w_0().text_size(px(14.)).font_weight(FontWeight::MEDIUM).truncate().child(name.to_string()))
                        .child(icon_button("close-plugin-details", "x", 24.).nav().on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.plugins_ui.selected = None;
                            cx.notify();
                        }))),
                )
                .child(div().id("plugin-details-body").flex_1().min_h_0().overflow_y_scroll().nav_scroll().child(body))
                .into_any_element(),
        )
    }

    /// "Show" on the multiple plugins notice: the plugins page, filtered to
    /// the mod's plugins.
    pub fn show_plugins_of(&mut self, mod_name: String, window: &mut Window, cx: &mut Context<Self>) {
        self.plugins_ui.filter_mod = Some(mod_name);
        self.go(Page::Plugins, window, cx);
    }

    /// "More" on the cyclic rules notice: the cycle dialog.
    pub fn open_cycle_dialog(&mut self) {
        let fixes = self.engine.snapshot().plugin_cycle.as_ref().map(|c| c.fixes.len()).unwrap_or(0);
        self.plugins_ui.cycle_checked = vec![false; fixes];
        self.plugins_ui.dialog = Some(PluginDialog::Cycle);
    }

    /// Whichever of the page's dialogs is open (drawn over the whole window).
    pub fn render_plugin_dialogs(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.engine.snapshot().plugin_list_changed {
            return crate::pages::collection_dialogs::scrim("plugin-list-scrim", self.render_plugin_list_changed(cx)).into_any_element();
        }
        let Some(open) = self.plugins_ui.dialog.clone() else { return div().into_any_element() };
        let dialog = match open {
            PluginDialog::Cycle => self.render_cycle_dialog(cx),
            PluginDialog::Rules => self.render_rules_dialog(cx),
            PluginDialog::Groups => self.render_groups_dialog(cx),
            PluginDialog::ConfirmReset => self.render_reset_dialog(cx),
            PluginDialog::PickGroup(plugin) => self.render_group_picker(plugin, cx),
            PluginDialog::Pick(target) => self.render_picker(target, cx),
        };
        let Some(dialog) = dialog else {
            self.plugins_ui.dialog = None;
            return div().into_any_element();
        };
        crate::pages::collection_dialogs::scrim("plugins-scrim", dialog).into_any_element()
    }

    /// Upstream "Cyclic interaction".
    fn render_cycle_dialog(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = palette();
        let cycle = self.engine.snapshot().plugin_cycle.clone()?;
        if self.plugins_ui.cycle_checked.len() != cycle.fixes.len() {
            self.plugins_ui.cycle_checked = vec![false; cycle.fixes.len()];
        }
        let mut chain = div().flex().flex_col().gap_1().text_size(px(12.));
        for step in &cycle.steps {
            chain = chain
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_1()
                        .child(div().text_color(p.text_strong).child(step.plugin.clone()))
                        .child(div().text_color(p.text_subdued).italic().child(format!(
                            "@{}{}",
                            step.group,
                            if step.custom_group { format!(" ({})", t("This group was manually assigned")) } else { String::new() }
                        ))),
                )
                .child(div().pl_4().text_color(p.text_subdued).child(format!("--> {}", step.why)));
        }
        if let Some(first) = cycle.steps.first() {
            chain = chain.child(
                div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .child(div().text_color(p.text_strong).child(first.plugin.clone()))
                    .child(div().text_color(p.text_subdued).italic().child(format!("@{}", first.group))),
            );
        }
        let fixes = cycle.fixes.clone();
        let checks = fixes.iter().enumerate().map(|(i, fix)| {
            nav::control(Checkbox::new(SharedString::from(format!("cycle-fix-{i}")))
                .label(fix_label(fix))
                .checked(self.plugins_ui.cycle_checked.get(i).copied().unwrap_or(false))
                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                    if let Some(c) = this.plugins_ui.cycle_checked.get_mut(i) {
                        *c = *checked;
                    }
                    cx.notify();
                })))
        });
        let has_fixes = !fixes.is_empty();
        Some(
            dialog("cycle-dialog", 640., t("Cyclic interaction"))
                .child(div().text_size(px(13.)).text_color(p.text_moderate).child(loot::CYCLE_INTRO))
                .child(div().id("cycle-chain").max_h(px(320.)).overflow_y_scroll().nav_scroll().child(chain))
                .child(div().flex().flex_col().gap_2().text_size(px(13.)).children(checks))
                .child(
                    footer()
                        .child(nav::button("cycle-close").ghost().label(t("Close")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.plugins_ui.dialog = None;
                            this.engine.close_cycle();
                            cx.notify();
                        })))
                        .when(has_fixes, |d| {
                            d.child(nav::button("cycle-apply").primary().label(t("Apply Selected")).on_click(cx.listener(
                                move |this, _: &ClickEvent, _, cx| {
                                    let chosen: Vec<CycleFix> = fixes
                                        .iter()
                                        .zip(this.plugins_ui.cycle_checked.iter())
                                        .filter(|(_, on)| **on)
                                        .map(|(f, _)| f.clone())
                                        .collect();
                                    this.plugins_ui.dialog = None;
                                    this.engine.apply_cycle_fixes(chosen);
                                    cx.notify();
                                },
                            )))
                        }),
                )
                .into_any_element(),
        )
    }

    fn picker_button(&self, id: &'static str, value: Option<String>, placeholder: &'static str, target: PickTarget, cx: &mut Context<Self>) -> Button {
        nav::button(id).outline().small().label(value.unwrap_or_else(|| t(placeholder))).on_click(cx.listener(
            move |this, _: &ClickEvent, _, cx| {
                this.plugins_ui.dialog = Some(PluginDialog::Pick(target));
                cx.notify();
            },
        ))
    }

    /// Upstream "Set Rules" (`UserlistEditor`).
    fn render_rules_dialog(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = palette();
        let rules = self.engine.snapshot().loot_lists.as_ref().map(|l| l.rules.clone());
        let mut list = div().id("rules-list").flex().flex_col().max_h(px(360.)).overflow_y_scroll().nav_scroll().text_size(px(12.));
        match &rules {
            None => list = list.child(div().text_color(p.text_subdued).child(t("Reading the rules…"))),
            Some(r) if r.is_empty() => list = list.child(div().text_color(p.text_subdued).child(t("No custom rules"))),
            Some(r) => {
                for (i, rule) in r.iter().enumerate() {
                    let remove = rule.clone();
                    list = list.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .py_1()
                            .border_b_1()
                            .border_color(p.stroke_weak)
                            .child(icon_button(("remove-rule", i), "x", 20.).nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.engine.remove_plugin_rule(remove.clone());
                                cx.notify();
                            })))
                            .child(div().flex_1().min_w_0().truncate().text_color(p.text_strong).child(rule.plugin.clone()))
                            .child(div().w(px(140.)).flex_none().text_color(p.text_subdued).child(rule.kind.verb()))
                            .child(div().flex_1().min_w_0().truncate().text_color(p.text_strong).child(rule.reference.clone())),
                    );
                }
            }
        }
        let ui = &self.plugins_ui;
        let kind = RuleKind::ALL[ui.rule_kind.min(2)];
        let (plugin, reference) = (ui.rule_plugin.clone(), ui.rule_reference.clone());
        let can_add = plugin.is_some() && reference.is_some() && plugin != reference;
        let kinds = div().flex().flex_row().gap_1().children(RuleKind::ALL.iter().enumerate().map(|(i, k)| {
            let b = nav::button(("rule-kind", i)).small().label(t(k.label()));
            let b = if *k == kind { b.primary() } else { b.ghost() };
            b.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.plugins_ui.rule_kind = i;
                cx.notify();
            }))
        }));
        let add_controls = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .items_center()
                    .child(self.picker_button("rule-plugin", plugin.clone(), "Select Plugin...", PickTarget::RulePlugin, cx))
                    .child(kinds),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .items_center()
                    .child(self.picker_button("rule-reference", reference.clone(), "Select Plugin...", PickTarget::RuleReference, cx))
                    .child(nav::button("rule-swap").ghost().small().icon(icon("arrow-left-right")).label(t("Swap")).on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            let ui = &mut this.plugins_ui;
                            std::mem::swap(&mut ui.rule_plugin, &mut ui.rule_reference);
                            cx.notify();
                        },
                    )))
                    .child(nav::button("rule-add").primary().small().label(t("Add")).disabled(!can_add).on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            if let (Some(plugin), Some(reference)) = (plugin.clone(), reference.clone()) {
                                this.engine.add_plugin_rule(UserRule { plugin, kind, reference });
                                this.plugins_ui.rule_reference = None;
                            }
                            cx.notify();
                        },
                    ))),
            );
        Some(
            dialog("rules-dialog", 720., t("Set Rules"))
                .child(list)
                .child(add_controls)
                .child(footer().child(nav::button("rules-close").ghost().label(t("Close")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.plugins_ui.dialog = None;
                    cx.notify();
                }))))
                .into_any_element(),
        )
    }

    /// "Manage Groups" (upstream `GroupEditor`, as a list).
    fn render_groups_dialog(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = palette();
        let groups = self.engine.snapshot().loot_lists.as_ref().map(|l| l.groups.clone());
        let mut list = div().id("groups-list").flex().flex_col().max_h(px(380.)).overflow_y_scroll().nav_scroll().text_size(px(12.));
        match &groups {
            None => list = list.child(div().text_color(p.text_subdued).child(t("Reading the groups…"))),
            Some(groups) => {
                for (i, g) in groups.iter().enumerate() {
                    let mut after = div().flex().flex_row().flex_wrap().gap_1().items_center();
                    for (j, a) in g.after.iter().enumerate() {
                        let mine = g.user_after.iter().any(|u| u.eq_ignore_ascii_case(a));
                        let (group, rule) = (g.name.clone(), a.clone());
                        after = after.child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1()
                                .px_2()
                                .rounded(px(4.))
                                .bg(if mine { p.tint_mid } else { p.surface_mid })
                                .child(a.clone())
                                .when(mine, |d| {
                                    d.child(icon_button(SharedString::from(format!("group-rule-{i}-{j}")), "x", 16.).nav().on_click(cx.listener(
                                        move |this, _: &ClickEvent, _, cx| {
                                            this.engine.remove_group_rule(group.clone(), rule.clone());
                                            cx.notify();
                                        },
                                    )))
                                }),
                        );
                    }
                    let remove = g.name.clone();
                    list = list.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .py_1()
                            .border_b_1()
                            .border_color(p.stroke_weak)
                            .child(
                                div()
                                    .w(px(180.))
                                    .flex_none()
                                    .flex()
                                    .flex_row()
                                    .gap_1()
                                    .items_center()
                                    .child(div().truncate().text_color(p.text_strong).child(g.name.clone()))
                                    .when(g.custom, |d| d.child(pill(t("Custom"), p.surface_high, p.text_moderate))),
                            )
                            .child(div().w(px(70.)).flex_none().text_color(p.text_subdued).child(if g.after.is_empty() { String::new() } else { t("loads after") }))
                            .child(div().flex_1().min_w_0().child(after))
                            .when(g.custom, |d| {
                                d.child(icon_button(("remove-group", i), "trash", 20.).nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.engine.remove_plugin_group(remove.clone());
                                    cx.notify();
                                })))
                            }),
                    );
                }
            }
        }
        let ui = &self.plugins_ui;
        let (from, after) = (ui.group_from.clone(), ui.group_after.clone());
        let can_add = from.is_some() && after.is_some() && from != after;
        let input = ui.group_input.clone();
        let rule_row = div()
            .flex()
            .flex_row()
            .gap_2()
            .items_center()
            .text_size(px(12.))
            .child(self.picker_button("group-from", from.clone(), "Select Group...", PickTarget::GroupFrom, cx))
            .child(div().text_color(p.text_subdued).child(t("loads after")))
            .child(self.picker_button("group-after", after.clone(), "Select Group...", PickTarget::GroupAfter, cx))
            .child(nav::button("group-rule-add").primary().small().label(t("Add")).disabled(!can_add).on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    if let (Some(group), Some(after)) = (from.clone(), after.clone()) {
                        this.engine.add_group_rule(group, after);
                        this.plugins_ui.group_after = None;
                    }
                    cx.notify();
                },
            )));
        let new_group = input.map(|input| {
            let read = input.clone();
            div().flex().flex_row().gap_2().items_center().child(div().w(px(260.)).child(nav::text_field(Input::new(&input)))).child(
                nav::button("group-add").small().ghost().icon(icon("plus")).label(t("Add Group")).on_click(cx.listener(
                    move |this, _: &ClickEvent, window, cx| {
                        let name = read.read(cx).value().trim().to_string();
                        if !name.is_empty() {
                            this.engine.add_plugin_group(name);
                            read.update(cx, |s, cx| s.set_value("", window, cx));
                        }
                        cx.notify();
                    },
                )),
            )
        });
        Some(
            dialog("groups-dialog", 760., t("Manage Groups"))
                .child(list)
                .child(rule_row)
                .children(new_group)
                .child(footer().child(nav::button("groups-close").ghost().label(t("Close")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.plugins_ui.dialog = None;
                    cx.notify();
                }))))
                .into_any_element(),
        )
    }

    /// Upstream's keep/revert question (`pluginFileConflict.ts`).
    fn render_plugin_list_changed(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        dialog("plugin-list-changed", 480., t("Plugin list changed outside Vortex"))
            .child(div().text_size(px(13.)).text_color(p.text_moderate).child(
                t("Another tool or the game changed the plugin list files. \
                 Keep those changes or revert to the load order Vortex manages?"),
            ))
            .child(
                footer()
                    .child(nav::button("plugin-list-revert").ghost().label(t("Revert")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.engine.revert_plugin_list();
                        cx.notify();
                    })))
                    .child(nav::button("plugin-list-keep").primary().label(t("Keep")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.engine.keep_plugin_list();
                        cx.notify();
                    }))),
            )
            .into_any_element()
    }

    /// Upstream "Reset Plugin Rules".
    fn render_reset_dialog(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = palette();
        Some(
            dialog("reset-rules-dialog", 480., t("Reset Plugin Rules"))
                .child(div().text_size(px(13.)).text_color(p.text_moderate).child(
                    t("This will remove ALL custom plugin rules, plugin group assignments, and custom groups. \
                     Only rules from the LOOT masterlist will remain."),
                ))
                .child(div().text_size(px(13.)).text_color(p.text_moderate).child(t("This cannot be undone.")))
                .child(
                    footer()
                        .child(nav::button("reset-cancel").ghost().label(t("Cancel")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.plugins_ui.dialog = None;
                            cx.notify();
                        })))
                        .child(nav::button("reset-confirm").danger().label(t("Reset")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.plugins_ui.dialog = None;
                            this.engine.reset_plugin_rules();
                            cx.notify();
                        }))),
                )
                .into_any_element(),
        )
    }

    fn option_list(&self, id: &'static str, options: Vec<String>, pick: impl Fn(&mut MainView, String) + Clone + 'static, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = palette();
        div().id(id).flex().flex_col().max_h(px(420.)).overflow_y_scroll().nav_scroll().text_size(px(12.)).children(options.into_iter().enumerate().map(
            |(i, o)| {
                let pick = pick.clone();
                let value = o.clone();
                div()
                    .id((id, i))
                    .px_2()
                    .py_1()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_color(p.text_strong)
                    .hover(|s| s.bg(p.tint_low))
                    .child(o)
                    .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        pick(this, value.clone());
                        cx.notify();
                    }))
            },
        ))
    }

    /// The Group column's choice: a group for the plugin, or the masterlist's.
    fn render_group_picker(&mut self, plugin: String, cx: &mut Context<Self>) -> Option<AnyElement> {
        let groups: Vec<String> =
            self.engine.snapshot().loot_lists.as_ref().map(|l| l.groups.iter().map(|g| g.name.clone()).collect()).unwrap_or_default();
        let target = plugin.clone();
        let list = self.option_list(
            "group-options",
            groups,
            move |this, group| {
                this.engine.set_plugin_group(target.clone(), Some(group));
                this.plugins_ui.dialog = None;
            },
            cx,
        );
        let reset = plugin.clone();
        Some(
            dialog("group-picker", 420., tr("Group of {{plugin}}", &[("plugin", plugin.to_string())]))
                .child(list)
                .child(
                    footer()
                        .child(nav::button("group-reset").ghost().label(t("Use the masterlist's group")).on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                this.engine.set_plugin_group(reset.clone(), None);
                                this.plugins_ui.dialog = None;
                                cx.notify();
                            },
                        )))
                        .child(nav::button("group-picker-close").ghost().label(t("Cancel")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.plugins_ui.dialog = None;
                            cx.notify();
                        }))),
                )
                .into_any_element(),
        )
    }

    /// A plugin or group to fill into the rule or group editor.
    fn render_picker(&mut self, target: PickTarget, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (options, title, back) = {
            let s = self.engine.snapshot();
            match target {
                PickTarget::RulePlugin | PickTarget::RuleReference => (
                    s.plugins.iter().flatten().map(|r| r.name.clone()).collect::<Vec<_>>(),
                    "Select Plugin...",
                    PluginDialog::Rules,
                ),
                PickTarget::GroupFrom | PickTarget::GroupAfter => (
                    s.loot_lists.as_ref().map(|l| l.groups.iter().map(|g| g.name.clone()).collect()).unwrap_or_default(),
                    "Select Group...",
                    PluginDialog::Groups,
                ),
            }
        };
        let back_after_pick = back.clone();
        let list = self.option_list(
            "picker-options",
            options,
            move |this, value| {
                let ui = &mut this.plugins_ui;
                match target {
                    PickTarget::RulePlugin => ui.rule_plugin = Some(value),
                    PickTarget::RuleReference => ui.rule_reference = Some(value),
                    PickTarget::GroupFrom => ui.group_from = Some(value),
                    PickTarget::GroupAfter => ui.group_after = Some(value),
                }
                ui.dialog = Some(back_after_pick.clone());
            },
            cx,
        );
        Some(
            dialog("picker", 420., t(title))
                .child(list)
                .child(footer().child(nav::button("picker-cancel").ghost().label(t("Cancel")).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        this.plugins_ui.dialog = Some(back.clone());
                        cx.notify();
                    },
                ))))
                .into_any_element(),
        )
    }
}
