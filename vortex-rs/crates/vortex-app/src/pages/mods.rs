//! Mods page (`MM/views/ModList.tsx`): legacy SuperTable look, virtualized.
//! Upstream's columns (`mods_table.rs`), with the column chooser, sorting,
//! grouping, the category filter, multi-selection and the bulk bar; the
//! details pane is in `mod_details.rs`.

use std::collections::{BTreeSet, HashSet};
use std::ops::Range;
use std::time::{Duration, Instant};

use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::input::{Input, InputEvent, InputState, TextareaState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Disableable as _, IconName, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::mod_meta::{self, CONTENT_TYPES, HIGHLIGHT_COLORS};
use vortex_core::nexus::updates::{UpdateState, update_state};
use vortex_core::state::ModEntry;

use crate::app::MainView;
use crate::i18n::{t, tr};
use crate::nav::{self, Nav as _};
use crate::pages::mods_table::{self, COLUMNS, Col, Ctx, Line, Rows, UNASSIGNED};
use crate::pages::page_header;
use crate::theme::palette;
use crate::widgets::{empty_state, icon, icon_button, status_chip, th};

pub use crate::pages::mods_table::ModFilter;

const ROW_H: f32 = 36.;
/// The name column never gets narrower than this.
const NAME_MIN_W: f32 = 180.;

/// A column being resized by dragging its header's edge.
#[derive(Clone, Copy, Debug)]
pub struct Resize {
    pub col: Col,
    start_x: f32,
    start_w: f32,
    pub width: f32,
}

/// The Mods page's own state.
pub struct ModsUi {
    /// The selected mods (`MainView::selected_mod` is the one last clicked,
    /// whose details show).
    pub selected: BTreeSet<String>,
    /// Where a shift-click range starts.
    pub anchor: Option<String>,
    pub rows: Rows,
    rows_key: Option<(u64, String, ModFilter)>,
    /// How long the last row build took (shown in the log).
    pub last_build: Duration,
    pub resizing: Option<Resize>,
    /// The details pane's notes (upstream's notes field, saved after 5 s).
    pub notes: Entity<TextareaState>,
    pub notes_for: Option<String>,
    pub notes_pending: Option<(String, String, Instant)>,
    /// A details field being edited inline.
    pub edit_input: Entity<InputState>,
    pub editing: Option<(String, crate::pages::mod_details::Field)>,
    /// "Edit Description".
    pub description: Entity<TextareaState>,
    pub description_for: Option<String>,
    /// The details pane's "Category" choice: for which mod and categories.
    pub category_select: Option<crate::pages::mod_details::CategorySelect>,
    /// The Health Check page shows hidden suggestions.
    pub health_hidden_tab: bool,
    /// Its file requirements shown in full: by file and kind.
    pub health_open: HashSet<(String, vortex_core::health_check::file_requirements::Category)>,
    /// The Categories dialog.
    pub categories: crate::pages::categories::CategoriesUi,
    _subs: Vec<Subscription>,
}

impl ModsUi {
    pub fn new(window: &mut Window, cx: &mut Context<MainView>) -> Self {
        let notes = cx.new(|cx| TextareaState::new(window, cx).rows(5).placeholder(t("Write your own notes on this mod")));
        let edit_input = cx.new(|cx| InputState::new(window, cx));
        let description = cx.new(|cx| TextareaState::new(window, cx).rows(10));
        let mut subs = Vec::new();
        subs.push(cx.subscribe_in(&notes, window, |this, input, ev: &InputEvent, _, cx| match ev {
            InputEvent::Change => {
                if let Some(id) = this.mods_ui.notes_for.clone() {
                    let text = input.read(cx).value().to_string();
                    this.mods_ui.notes_pending = Some((id, text, Instant::now()));
                }
            }
            InputEvent::Blur => this.flush_mod_notes(true),
            _ => {}
        }));
        subs.push(cx.subscribe_in(&edit_input, window, |this, _, ev: &InputEvent, _, cx| match ev {
            InputEvent::PressEnter { .. } | InputEvent::Blur => this.commit_mod_edit(cx),
            _ => {}
        }));
        let categories = crate::pages::categories::CategoriesUi::new(window, cx, &mut subs);
        Self {
            selected: BTreeSet::new(),
            anchor: None,
            rows: Rows::default(),
            rows_key: None,
            last_build: Duration::ZERO,
            resizing: None,
            notes,
            notes_for: None,
            notes_pending: None,
            edit_input,
            editing: None,
            description,
            description_for: None,
            category_select: None,
            categories,
            health_hidden_tab: false,
            health_open: HashSet::new(),
            _subs: subs,
        }
    }

    /// Escape: what the page has open closes.
    pub fn close_overlays(&mut self) {
        self.categories.close();
        self.description_for = None;
        self.editing = None;
        self.resizing = None;
    }
}

impl MainView {
    /// Rebuild the table's rows when the mods, the table settings, the
    /// search or the filter changed.
    pub fn refresh_mods_table(&mut self, cx: &mut Context<Self>) {
        let query = self.mod_search.read(cx).value().to_string();
        let key = (self.engine.revision(), query.clone(), self.mod_filter);
        if self.mods_ui.rows_key.as_ref() == Some(&key) {
            return;
        }
        let start = Instant::now();
        let rows = {
            let s = self.engine.snapshot();
            mods_table::build_rows(&s, &s.settings.mods_table, &query, self.mod_filter)
        };
        self.mods_ui.last_build = start.elapsed();
        tracing::debug!(mods = rows.matching, took = ?self.mods_ui.last_build, "mods table rows");
        self.mod_rows = rows.mods.clone();
        self.mods_ui.rows = rows;
        self.mods_ui.rows_key = Some(key);
        // Mods that went away leave the selection.
        let s = self.engine.snapshot();
        self.mods_ui.selected.retain(|id| s.game_state.mods.contains_key(id));
        if self.selected_mod.as_ref().is_some_and(|id| !s.game_state.mods.contains_key(id)) {
            self.selected_mod = None;
        }
    }

    /// Select one mod (the keyboard, other pages).
    pub fn select_single_mod(&mut self, id: String) {
        self.mods_ui.selected = [id.clone()].into();
        self.mods_ui.anchor = Some(id.clone());
        self.selected_mod = Some(id);
        self.confirm_remove = None;
    }

    /// A row clicked: alone, with Ctrl (on the Mac ⌘) added or taken away, with Shift a range.
    fn click_mod(&mut self, id: &str, modifiers: Modifiers, window: &mut Window, cx: &mut Context<Self>) {
        let ui = &mut self.mods_ui;
        let one_more = modifiers.secondary(cx);
        if modifiers.shift
            && let Some(anchor) = ui.anchor.clone()
            && let (Some(a), Some(b)) = (self.mod_rows.iter().position(|r| *r == anchor), self.mod_rows.iter().position(|r| r == id))
        {
            let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
            if !one_more {
                ui.selected.clear();
            }
            ui.selected.extend(self.mod_rows[lo..=hi].iter().cloned());
            self.selected_mod = Some(id.to_string());
        } else if one_more {
            if !ui.selected.remove(id) {
                ui.selected.insert(id.to_string());
                self.selected_mod = Some(id.to_string());
            } else if self.selected_mod.as_deref() == Some(id) {
                self.selected_mod = ui.selected.iter().next().cloned();
            }
            ui.anchor = Some(id.to_string());
        } else {
            self.select_single_mod(id.to_string());
        }
        self.confirm_remove = None;
        window.focus(&self.list_focus, cx);
        cx.notify();
    }

    /// Ctrl+A: every mod shown.
    pub fn select_all_mods(&mut self, cx: &mut Context<Self>) {
        if self.page != crate::app::Page::Mods {
            return;
        }
        self.mods_ui.selected = self.mod_rows.iter().cloned().collect();
        if self.selected_mod.is_none() {
            self.selected_mod = self.mod_rows.first().cloned();
        }
        cx.notify();
    }

    /// The mods an action applies to: the selection, or the focused mod.
    pub fn mod_targets(&self) -> Vec<String> {
        if !self.mods_ui.selected.is_empty() {
            self.mods_ui.selected.iter().cloned().collect()
        } else {
            self.selected_mod.iter().cloned().collect()
        }
    }

    fn update_table(&self, f: impl FnOnce(&mut mod_meta::TableSettings)) {
        let _ = self.engine.update_settings(|s| f(&mut s.mods_table));
    }

    /// Header click: sort by the column, ascending, then descending, then
    /// ascending again (upstream's cycle once a column is sorted).
    fn sort_by(&mut self, col: Col, cx: &mut Context<Self>) {
        let id = col.def().id.to_string();
        self.update_table(|t| {
            let current = t.sort_by.clone().unwrap_or_else(|| Col::Name.def().id.to_string());
            if current == id {
                t.sort_desc = !t.sort_desc;
            } else {
                t.sort_by = Some(id);
                t.sort_desc = false;
            }
        });
        cx.notify();
    }

    fn toggle_group(&mut self, col: Col, cx: &mut Context<Self>) {
        let id = col.def().id.to_string();
        self.update_table(|t| {
            t.group_by = if t.group_by.as_deref() == Some(id.as_str()) { None } else { Some(id) };
        });
        cx.notify();
    }

    fn set_all_groups_collapsed(&mut self, collapsed: bool, cx: &mut Context<Self>) {
        let keys: Vec<String> = self
            .mods_ui
            .rows
            .lines
            .iter()
            .filter_map(|l| if let Line::Group { key, .. } = l { Some(key.clone()) } else { None })
            .collect();
        let group = self.engine.snapshot().settings.mods_table.group_by.clone().and_then(|g| Col::by_id(&g));
        if let Some(col) = group {
            self.update_table(|t| {
                for k in &keys {
                    let k = mods_table::collapsed_key(col, k);
                    if collapsed {
                        t.collapsed_groups.insert(k);
                    } else {
                        t.collapsed_groups.remove(&k);
                    }
                }
            });
        }
        cx.notify();
    }

    fn finish_resize(&mut self) {
        if let Some(r) = self.mods_ui.resizing.take() {
            let id = r.col.def().id.to_string();
            self.update_table(|t| t.columns.entry(id).or_default().width = Some(r.width.round()));
        }
    }

    fn column_width(&self, col: Col, t: &mod_meta::TableSettings) -> f32 {
        match self.mods_ui.resizing {
            Some(r) if r.col == col => r.width,
            _ => col.width(t),
        }
    }

    pub fn render_mods(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        self.refresh_mods_table(cx);
        if let Some(id) = self.selected_mod.clone()
            && !self.mods_ui.selected.contains(&id)
        {
            // Selected from elsewhere (the downloads page, the keyboard).
            self.mods_ui.selected = [id.clone()].into();
            self.mods_ui.anchor = Some(id);
        }
        let (total, enabled, game_name, has_dir, checking, table) = {
            let s = self.engine.snapshot();
            (
                s.game_state.mods.len(),
                s.game_state.mods.values().filter(|m| m.enabled).count(),
                s.game.as_ref().map(|g| g.name.clone()).unwrap_or_default(),
                s.game.as_ref().is_some_and(|g| g.dir.is_some()),
                s.checking_updates,
                s.settings.mods_table.clone(),
            )
        };

        let actions = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .justify_end()
            .gap_1()
            .child(self.render_manage_rules_button(cx))
            .child(
                nav::button("install-file")
                    .ghost()
                    .small()
                    .icon(IconName::Plus)
                    .label(t("Install From File"))
                    .disabled(!has_dir)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.pick_and_install(cx))),
            )
            .child(
                nav::button("manage-categories")
                    .ghost()
                    .small()
                    .icon(icon("folder-tree"))
                    .label(t("Categories"))
                    .tooltip(t("modsTable::properties::manageCategories"))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.open_categories_dialog(window, cx))),
            )
            // Upstream's "Open" menu of game folders (`pages/shell.rs`).
            .child(self.render_open_menu(cx))
            .children(self.render_mods_import_actions(cx))
            .children(self.render_configure_fnis_button(cx))
            .child(
                nav::button("check-updates")
                    .ghost()
                    .small()
                    .icon(icon("refresh-cw"))
                    .label(if checking { t("Checking for mod updates") } else { t("modsTable::actions::checkForUpdates") })
                    .loading(checking)
                    .tooltip(t("Check every mod for a newer version on Nexus Mods"))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, _| this.engine.check_for_updates(None))),
            )
            // Upstream's mod-icons "History" (pinned) and recovery's "Reset to manifest".
            .child(
                nav::button("mods-history")
                    .ghost()
                    .small()
                    .icon(icon("list-clock"))
                    .label(crate::i18n::t("History"))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.open_history(vortex_core::history::MODS, cx))),
            )
            .child(
                nav::button("reset-to-manifest")
                    .ghost()
                    .small()
                    .icon(icon("undo"))
                    .label(crate::i18n::t("Reset to manifest"))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, _| this.engine.reset_to_manifest())),
            )
            .child(
                nav::button("purge")
                    .ghost()
                    .small()
                    .icon(icon("eraser"))
                    .label(t("Purge"))
                    .tooltip(t("Remove all deployed files from the game folder"))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, _| this.engine.purge())),
            )
            .child(
                nav::button("deploy")
                    .ghost()
                    .small()
                    .icon(IconName::RefreshCw)
                    .label(t("Apply"))
                    .tooltip(tr("Deploy enabled mods into the game folder ({{shortcut}})", &[("shortcut", crate::app::shortcut("Ctrl+D"))]))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, _| this.engine.deploy())),
            );

        let header = page_header("puzzle", "Mods", "Manage the mods installed for this game.", actions);

        if total == 0 {
            return self
                .drop_target(div(), cx)
                .size_full()
                .flex()
                .flex_col()
                .child(header)
                .child(
                    empty_state("puzzle", t("You don't have any installed mods"), t("Install a collection, or drop in an archive with Install From File.")).child(
                        nav::button("goto-collections")
                            .primary()
                            .label(tr("Get {{game}} collections", &[("game", game_name.to_string())]))
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.go(crate::app::Page::Collections, window, cx))),
                    ),
                )
                .into_any_element();
        }

        let filter_bar = self.render_mods_filter_bar(total, enabled, &table, cx);
        let columns = mods_table::visible_columns(&table);
        let fixed: f32 = columns.iter().filter(|c| **c != Col::Name).map(|c| self.column_width(*c, &table) + 12.).sum();
        let min_width = fixed + NAME_MIN_W + 48. + 32.;
        let table_header = self.render_mods_header(&columns, &table, cx);

        let list = nav::list(uniform_list(
            "mods-list",
            self.mods_ui.rows.lines.len(),
            cx.processor(|this, range: Range<usize>, _window, cx| this.render_mod_rows(range, cx)),
        )
        .track_scroll(&self.mods_scroll)
        .size_full());

        let multi = self.mods_ui.selected.len() > 1;
        let details = if multi { None } else { self.selected_mod.clone().and_then(|id| self.render_mod_details(&id, window, cx)) };
        let bulk = multi.then(|| self.render_mods_bulk_bar(cx));
        let notices = self.render_conflict_notices(cx);

        self.drop_target(div(), cx)
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(filter_bar)
            .children(notices)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .id("mods-table")
                                    .key_context("VortexList")
                                    // The Mac's Edit menu has the text fields' one.
                                    .on_action(cx.listener(|this, _: &gpui_kit::component::input::SelectAll, _, cx| this.select_all_mods(cx)))
                                    .track_focus(&self.list_focus)
                                    .flex_1()
                                    .min_h_0()
                                    // Dragging a header's edge resizes its column.
                                    .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                                        let Some(r) = this.mods_ui.resizing.as_mut() else { return };
                                        if ev.pressed_button != Some(MouseButton::Left) {
                                            this.finish_resize();
                                        } else {
                                            let x: f32 = ev.position.x.into();
                                            r.width = (r.start_w + x - r.start_x).max(mods_table::MIN_WIDTH);
                                        }
                                        cx.notify();
                                    }))
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(|this, _: &MouseUpEvent, _, cx| {
                                            if this.mods_ui.resizing.is_some() {
                                                this.finish_resize();
                                                cx.notify();
                                            }
                                        }),
                                    )
                                    .child(
                                        div()
                                            .h_full()
                                            .w_full()
                                            .min_w(px(min_width))
                                            .flex()
                                            .flex_col()
                                            .child(table_header)
                                            .child(div().flex_1().min_h_0().child(list)),
                                    )
                                    // Name keeps its minimum width (`min_width`): narrower than that
                                    // (the details panel open, many columns) the table scrolls sideways.
                                    .overflow_x_scrollbar(),
                            )
                            .children(bulk),
                    )
                    .when_some(details, |d, details| d.child(details)),
            )
            .children(self.render_description_dialog(cx))
            .into_any_element()
    }

    fn render_mods_filter_bar(&mut self, total: usize, enabled: usize, table: &mod_meta::TableSettings, cx: &mut Context<Self>) -> Div {
        let p = palette();
        let query_empty = self.mod_search.read(cx).value().is_empty();
        let filtered = !query_empty || self.mod_filter != ModFilter::All || !table.category_filter.is_empty();
        let shown = self.mods_ui.rows.matching;
        let choices = mods_table::filter_choices(&self.engine.snapshot());
        let chosen = table.category_filter.clone();
        let label = match chosen.len() {
            0 => t("Category: All"),
            1 => {
                let id = chosen.iter().next().cloned().unwrap_or_default();
                let name = if id == UNASSIGNED {
                    t("<Unassigned>")
                } else {
                    choices.iter().find(|(c, _)| *c == id).map(|(_, p)| p.rsplit(" --> ").next().unwrap_or(p).to_string()).unwrap_or(id)
                };
                tr("Category: {{name}}", &[("name", name.to_string())])
            }
            n => tr("Category: {{count}} selected", &[("count", n.to_string())]),
        };
        let view = cx.entity().downgrade();
        let category_filter = nav::button("category-filter")
            .ghost()
            .small()
            .icon(icon("tag"))
            .label(label)
            .dropdown_menu(move |mut menu, _, _| {
                menu = menu.max_h(px(420.)).scrollable(true);
                let toggle = |id: String| {
                    let view = view.clone();
                    move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                        let _ = view.update(cx, |this, cx| {
                            this.update_table(|t| {
                                if !t.category_filter.remove(&id) {
                                    t.category_filter.insert(id.clone());
                                }
                            });
                            cx.notify();
                        });
                    }
                };
                menu = menu.item(PopupMenuItem::new(t("<Unassigned>")).checked(chosen.contains(UNASSIGNED)).on_click(toggle(UNASSIGNED.into())));
                for (id, path) in &choices {
                    menu = menu.item(PopupMenuItem::new(path.clone()).checked(chosen.contains(id)).on_click(toggle(id.clone())));
                }
                let view = view.clone();
                menu.separator().item(PopupMenuItem::new(t("Show all")).on_click(move |_, _, cx| {
                    let _ = view.update(cx, |this, cx| {
                        this.update_table(|t| t.category_filter.clear());
                        cx.notify();
                    });
                }))
            });

        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_6()
            .py_2()
            .child(div().w(px(280.)).child(nav::text_field(Input::new(&self.mod_search).small().cleanable(true).prefix(icon("search").with_size(px(14.))))))
            .children(ModFilter::ALL.into_iter().map(|f| {
                let active = self.mod_filter == f;
                div()
                    .id(SharedString::from(format!("filter-{}", f.label())))
                    .px_2()
                    .py_1()
                    .rounded(px(4.))
                    .text_size(px(12.))
                    .cursor_pointer()
                    .text_color(if active { p.text_strong } else { p.text_subdued })
                    .when(active, |d| d.bg(p.surface_high))
                    .hover(|s| s.bg(p.surface_mid))
                    .child(t(f.label()))
                    .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.mod_filter = f;
                        cx.notify();
                    }))
            }))
            .child(category_filter)
            .child(div().flex_1())
            .when(filtered, |d| {
                d.child(div().text_size(px(12.)).text_color(p.warning).child(tr("This table is filtered, showing {{shown}}/{{hidden}} items.", &[("shown", shown.to_string()), ("hidden", total.to_string())])))
                    .child(nav::button("clear-filters").ghost().xsmall().label(t("Clear all filters")).on_click(cx.listener(
                        |this, _: &ClickEvent, window, cx| {
                            this.mod_filter = ModFilter::All;
                            this.mod_search.update(cx, |s, cx| s.set_value("", window, cx));
                            this.update_table(|t| t.category_filter.clear());
                            cx.notify();
                        },
                    )))
            })
            .when(!filtered, |d| d.child(div().text_size(px(12.)).text_color(p.text_subdued).child(tr("{{enabled}} of {{total}} enabled", &[("enabled", enabled.to_string()), ("total", total.to_string())]))))
    }

    fn render_mods_header(&mut self, columns: &[Col], table: &mod_meta::TableSettings, cx: &mut Context<Self>) -> Div {
        let p = palette();
        let sort_col = table.sort_by.as_deref().and_then(Col::by_id).unwrap_or(Col::Name);
        let group_col = table.group_by.as_deref().and_then(Col::by_id);
        let mut header = div()
            .flex()
            .flex_row()
            .items_center()
            .h(px(32.))
            .pl_6()
            .pr_2()
            .gap_3()
            .border_b_1()
            .border_color(p.stroke_weak)
            .bg(p.surface_low);
        for (i, col) in columns.iter().copied().enumerate() {
            let d = col.def();
            let sorted = sort_col == col;
            let grouped = group_col == Some(col);
            let width = self.column_width(col, table);
            let mut cell = div()
                .id(("mods-th", i))
                .relative()
                .h_full()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .id(("mods-th-label", i))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .min_w_0()
                        .cursor_pointer()
                        .child(th(t(d.name)).when(sorted, |t| t.text_color(p.text_strong)))
                        .when(sorted, |c| c.child(icon(if table.sort_desc { "arrow-down" } else { "arrow-up" }).with_size(px(12.)).text_color(p.text_strong)))
                        .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.sort_by(col, cx))),
                )
                .when(d.groupable, |c| {
                    c.child(
                        icon_button(("mods-th-group", i), "group", 18.)
                            .when(grouped, |b| b.text_color(p.primary))
                            .tooltip(|window, cx| Tooltip::new(t("Group the table by this attribute")).build(window, cx))
                            .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                this.toggle_group(col, cx);
                            })),
                    )
                });
            cell = if col == Col::Name {
                cell.flex_1().min_w(px(NAME_MIN_W))
            } else {
                cell.w(px(width)).flex_none().child(
                    // The column's right edge: drag to resize.
                    div()
                        .id(("mods-th-resize", i))
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right(px(-8.))
                        .w(px(6.))
                        .cursor_col_resize()
                        .hover(|s| s.bg(p.stroke_subdued))
                        .when(self.mods_ui.resizing.is_some_and(|r| r.col == col), |d| d.bg(p.primary))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                let t = this.engine.snapshot().settings.mods_table.clone();
                                let w = col.width(&t);
                                this.mods_ui.resizing = Some(Resize { col, start_x: ev.position.x.into(), start_w: w, width: w });
                                cx.notify();
                            }),
                        ),
                )
            };
            header = header.child(cell);
        }
        header.child(self.render_column_chooser(table, cx))
    }

    /// The header's gear: "Toggle Columns".
    fn render_column_chooser(&mut self, table: &mod_meta::TableSettings, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity().downgrade();
        let table = table.clone();
        let hide_top = self.engine.snapshot().settings.hide_top_level_category;
        let engine = self.engine.clone();
        div().w(px(32.)).flex_none().child(
            nav::icon_button("mods-columns", 20.).ghost().xsmall().icon(icon("settings")).tooltip(t("modsTable::displayOptions::toggleColumns")).dropdown_menu(move |mut menu, _, _| {
                menu = menu.max_h(px(520.)).scrollable(true).item(PopupMenuItem::label(t("modsTable::displayOptions::toggleColumns")));
                for d in COLUMNS.iter().filter(|d| d.can_hide) {
                    let (view, id, on) = (view.clone(), d.id.to_string(), d.col.visible(&table));
                    menu = menu.item(PopupMenuItem::new(t(d.name)).checked(on).on_click(move |_, _, cx| {
                        let _ = view.update(cx, |this, cx| {
                            this.update_table(|t| t.columns.entry(id.clone()).or_default().enabled = Some(!on));
                            cx.notify();
                        });
                    }));
                }
                let (view, engine) = (view.clone(), engine.clone());
                menu.separator()
                    .item(PopupMenuItem::new(t("Reset columns")).on_click(move |_, _, cx| {
                        let _ = view.update(cx, |this, cx| {
                            this.update_table(|t| t.columns.clear());
                            cx.notify();
                        });
                    }))
                    .item(PopupMenuItem::new(t("Hide Top-Level Category")).checked(hide_top).on_click(move |_, _, _| {
                        let _ = engine.update_settings(|s| s.hide_top_level_category = !hide_top);
                    }))
            }),
        )
    }

    fn render_mod_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let started = std::time::Instant::now();
        let p = palette();
        let engine = self.engine.clone();
        let s = engine.snapshot();
        let table = s.settings.mods_table.clone();
        let columns = mods_table::visible_columns(&table);
        let ctx = Ctx::new(&s, columns.contains(&Col::Downloaded));
        let logged_in = s.has_api_key;
        let user = s.user.as_ref().map(|u| u.name.clone());
        let mut want_content = Vec::new();
        let mut out = Vec::with_capacity(range.len());
        for ix in range {
            match self.mods_ui.rows.lines.get(ix).cloned() {
                Some(Line::Group { key, label, count, collapsed }) => out.push(self.render_group_row(ix, key, label, count, collapsed, cx)),
                Some(Line::Mod(i)) => {
                    let Some(m) = self.mod_rows.get(i).and_then(|id| s.game_state.mods.get(id)) else { continue };
                    if columns.contains(&Col::Content) && !m.attributes.contains_key("content") && m.mod_type != "collection" {
                        want_content.push(m.id.clone());
                    }
                    let selected = self.mods_ui.selected.contains(&m.id);
                    let focused = self.selected_mod.as_deref() == Some(m.id.as_str());
                    let id = m.id.clone();
                    let mut row = div()
                        .id(("mod-row", ix))
                        .w_full()
                        .h(px(ROW_H))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_3()
                        .pl_6()
                        .pr_2()
                        .text_size(px(12.))
                        .text_color(p.text_strong)
                        .cursor_pointer()
                        .when(selected, |d| d.bg(p.tint_low))
                        .when(focused && self.mods_ui.selected.len() > 1, |d| d.border_l_2().border_color(p.primary))
                        .hover(|st| st.bg(if selected { p.tint_mid } else { p.tint_low }))
                        .nav().on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| this.click_mod(&id, ev.modifiers(), window, cx)));
                    for (ci, col) in columns.iter().copied().enumerate() {
                        let cell = self.render_mod_cell(col, ix, ci, m, &ctx, logged_in, user.as_deref(), cx);
                        let wrapped = if col == Col::Name {
                            div().flex_1().min_w(px(NAME_MIN_W)).child(cell)
                        } else {
                            div().w(px(self.column_width(col, &table))).flex_none().min_w_0().overflow_hidden().child(cell)
                        };
                        row = row.child(wrapped);
                    }
                    row = row.child(div().w(px(32.)).flex_none());
                    let view = cx.entity().downgrade();
                    let row_id = m.id.clone();
                    out.push(row.context_menu(move |menu, window, cx| mod_context_menu(menu, &view, &row_id, window, cx)).into_any_element());
                }
                None => {}
            }
        }
        drop(s);
        if !want_content.is_empty() {
            self.engine.ensure_mod_content(want_content);
        }
        tracing::trace!(rows = out.len(), took = ?started.elapsed(), "mods table frame");
        out
    }

    fn render_group_row(&mut self, ix: usize, key: String, label: String, count: usize, collapsed: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let view = cx.entity().downgrade();
        div()
            .id(("mods-group", ix))
            .w_full()
            .h(px(ROW_H))
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_6()
            .bg(p.surface_mid)
            .border_b_1()
            .border_color(p.stroke_weak)
            .text_size(px(12.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(p.text_moderate)
            .cursor_pointer()
            .child(icon(if collapsed { "chevron-right" } else { "chevron-down" }).with_size(px(14.)))
            .child(format!("{label} ({count})"))
            .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                let group = this.engine.snapshot().settings.mods_table.group_by.clone().and_then(|g| Col::by_id(&g));
                if let Some(col) = group {
                    let k = mods_table::collapsed_key(col, &key);
                    this.update_table(|t| {
                        if !t.collapsed_groups.remove(&k) {
                            t.collapsed_groups.insert(k);
                        }
                    });
                }
                cx.notify();
            }))
            .context_menu(move |menu, _, _| {
                let (expand, collapse) = (view.clone(), view.clone());
                menu.item(PopupMenuItem::new(t("Expand all")).on_click(move |_, _, cx| {
                    let _ = expand.update(cx, |this, cx| this.set_all_groups_collapsed(false, cx));
                }))
                .item(PopupMenuItem::new(t("Collapse all")).on_click(move |_, _, cx| {
                    let _ = collapse.update(cx, |this, cx| this.set_all_groups_collapsed(true, cx));
                }))
            })
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_mod_cell(
        &self,
        col: Col,
        ix: usize,
        ci: usize,
        m: &ModEntry,
        ctx: &Ctx,
        logged_in: bool,
        user: Option<&str>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = palette();
        let cell_id = |what: &str| SharedString::from(format!("mod-{what}-{ix}-{ci}"));
        let subdued = |text: String| div().truncate().text_color(p.text_subdued).child(text).into_any_element();
        match col {
            Col::Status => {
                let (id, enabled) = (m.id.clone(), m.enabled);
                status_chip(enabled)
                    .id(cell_id("toggle"))
                    .w(px(96.))
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.85))
                    .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        this.engine.set_mod_enabled(&id, !enabled);
                        cx.notify();
                    }))
                    .into_any_element()
            }
            Col::Name => {
                let notes = m.attributes.get("notes").and_then(|v| v.as_str()).filter(|n| !n.is_empty()).map(String::from);
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .child(div().min_w_0().truncate().child(mod_meta::display_name(m).to_string()))
                    .when_some(notes, |d, notes| {
                        d.child(
                            div()
                                .id(cell_id("notes"))
                                .flex_none()
                                .text_color(p.text_subdued)
                                .child(icon("sticky-note").with_size(px(12.)))
                                .tooltip(move |window, cx| Tooltip::new(notes.clone()).build(window, cx)),
                        )
                    })
                    .into_any_element()
            }
            Col::Version => self.render_version_cell(ix, m, cx).into_any_element(),
            Col::Author => subdued(mod_meta::authors(m)),
            Col::Archive => subdued(m.archive_name.clone().unwrap_or_default()),
            Col::Size => match m.attributes.get("modSize").and_then(|v| v.as_u64()) {
                Some(size) => subdued(crate::fmt::bytes(size)),
                None if m.mod_type == "collection" => subdued(String::new()),
                None => {
                    let id = m.id.clone();
                    div()
                        .id(cell_id("size"))
                        .text_color(p.info)
                        .cursor_pointer()
                        .hover(|s| s.text_color(p.text_strong))
                        .child(t("Calculate"))
                        .tooltip(|window, cx| Tooltip::new(t("Click to calculate")).build(window, cx))
                        .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            this.engine.calculate_mod_size(&id);
                        }))
                        .into_any_element()
                }
            },
            Col::Category => subdued(ctx.category_name(m)),
            Col::ModType => subdued(mods_table::mod_type_name(m).to_string()),
            Col::Source => subdued(mod_meta::source_name(m).to_string()),
            Col::Collection => subdued(ctx.collection_name(m)),
            Col::Dependencies => self.render_dependency_cell(m, ix, cx),
            Col::Installed => subdued(crate::fmt::ago(m.installed_at)),
            Col::Enabled => subdued(mod_meta::time_attr(m, "enabledTime").map(crate::fmt::ago).unwrap_or_else(|| t("modsTable::values::never"))),
            Col::Downloaded => subdued(ctx.downloaded_at(m).map(crate::fmt::ago).unwrap_or_else(|| t("modsTable::values::unknown"))),
            Col::Endorsed => self.render_endorse_cell(cell_id("endorse"), m, logged_in, user, cx),
            Col::Tracked => match ctx.tracked(m) {
                None => div().into_any_element(),
                Some(tracked) => {
                    let id = m.id.clone();
                    icon_button(cell_id("track"), if tracked { "eye" } else { "eye-off" }, 22.)
                        .when(tracked, |b| b.text_color(p.text_strong))
                        .tooltip(move |window, cx| Tooltip::new(if tracked { t("Mod Tracked") } else { t("Mod not tracked") }).build(window, cx))
                        .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            this.engine.set_tracked(std::slice::from_ref(&id), !tracked);
                        }))
                        .into_any_element()
                }
            },
            Col::Content => {
                if m.attributes.get("noContent").and_then(|v| v.as_bool()) == Some(true) {
                    return subdued(t("Empty"));
                }
                let types: Vec<String> = m
                    .attributes
                    .get("content")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                    .unwrap_or_default();
                div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .children(types.into_iter().enumerate().map(|(k, t)| {
                        let tip = CONTENT_TYPES.iter().find(|(c, _)| *c == t).map(|(_, d)| *d).unwrap_or("");
                        div()
                            .id(SharedString::from(format!("mod-content-{ix}-{k}")))
                            .text_color(p.text_subdued)
                            .child(icon(content_icon(&t)).with_size(px(14.)))
                            .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                    }))
                    .into_any_element()
            }
            Col::Highlight => {
                let color = highlight_color(m);
                let ic = m.attributes.get("icon").and_then(|v| v.as_str()).map(highlight_icon);
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(icon(ic.unwrap_or("highlighter")).with_size(px(16.)).text_color(color.unwrap_or(p.text_weak)))
                    .into_any_element()
            }
        }
    }

    /// The version, with upstream's update icon when a newer file is known:
    /// click it to update (or, for "update-site", to open the files page).
    fn render_version_cell(&self, ix: usize, m: &ModEntry, cx: &mut Context<Self>) -> Div {
        let p = palette();
        let state = update_state(m);
        let newest = m.attributes.get("newestVersion").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let tooltip: SharedString = match state {
            UpdateState::Update => tr("Mod can be updated (Current version: {{newVersion}})", &[("newVersion", newest.to_string())]).into(),
            _ => t("Mod can be updated (but you will have to pick the file yourself)").into(),
        };
        let id = m.id.clone();
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .child(div().truncate().text_color(p.text_moderate).child(m.version.clone().unwrap_or_default()))
            .when(state != UpdateState::Current, |d| {
                d.child(
                    icon_button(("mod-update", ix), "circle-arrow-up", 20.)
                        .text_color(if state == UpdateState::Update { p.success } else { p.warning })
                        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
                        .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            this.engine.update_mods(vec![id.clone()]);
                            cx.notify();
                        })),
                )
            })
    }

    /// The "Endorsed" column (upstream `EndorseModButton`): hidden for mods
    /// not from Nexus Mods and for the user's own.
    fn render_endorse_cell(&self, id: SharedString, m: &ModEntry, logged_in: bool, user: Option<&str>, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let Some(status) = mod_meta::endorsed(m) else { return div().into_any_element() };
        let own = user.is_some_and(|u| {
            m.author.as_deref() == Some(u) || m.attributes.get("uploader").and_then(|v| v.as_str()) == Some(u)
        });
        if own {
            return div().into_any_element();
        }
        let allowed = m.attributes.get("allowRating").and_then(|v| v.as_bool()) != Some(false);
        let (ic, color) = match status {
            "Endorsed" => ("thumbs-up", p.primary),
            "Abstained" => ("thumbs-down", p.text_weak),
            "pending" => ("loader-circle", p.text_subdued),
            _ => ("thumbs-up", p.text_weak),
        };
        let tip = if !logged_in {
            t("Log in to endorse")
        } else if !allowed {
            t("Endorsement disabled by author")
        } else {
            match status {
                "Endorsed" => t("Endorsed (click to abstain)"),
                "Abstained" => t("Abstained (click to endorse)"),
                "pending" => t("Endorsing…"),
                _ => t("Endorse"),
            }
        };
        let mod_id = m.id.clone();
        icon_button(id, ic, 22.)
            .text_color(color)
            .when(!logged_in || !allowed, |b| b.opacity(0.5).cursor_default())
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                if logged_in && allowed {
                    this.engine.endorse_mod(&mod_id);
                } else if !logged_in {
                    this.login_open = true;
                }
                cx.notify();
            }))
            .into_any_element()
    }

    /// "{{ count }} items selected" with what upstream offers for several mods.
    fn render_mods_bulk_bar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let n = self.mods_ui.selected.len();
        let view = cx.entity().downgrade();
        let choices = {
            let s = self.engine.snapshot();
            s.categories.as_ref().map(|c| vortex_core::categories::choices(&c.categories, s.settings.hide_top_level_category)).unwrap_or_default()
        };
        let category = nav::button("bulk-category").small().outline().icon(icon("tag")).label(t("modsTable::columns::category")).dropdown_menu(move |mut menu, _, _| {
            menu = menu.max_h(px(420.)).scrollable(true);
            let set = |c: Option<String>| {
                let view = view.clone();
                move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                    let _ = view.update(cx, |this, cx| {
                        let ids = this.mod_targets();
                        let _ = this.engine.set_mods_category(&ids, c.clone());
                        cx.notify();
                    });
                }
            };
            menu = menu.item(PopupMenuItem::new(t("<None>")).on_click(set(None)));
            for (id, path) in &choices {
                menu = menu.item(PopupMenuItem::new(path.clone()).on_click(set(Some(id.clone()))));
            }
            menu
        });
        let button = |id: &'static str, label: &'static str| nav::button(id).small().outline().label(t(label));
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_6()
            .py_2()
            .border_t_1()
            .border_color(p.stroke_weak)
            .bg(p.surface_mid)
            .child(div().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).child(tr("modsTable::selection::count", &[("count", n.to_string())])))
            .child(button("bulk-enable", "Enable").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                for id in this.mod_targets() {
                    this.engine.set_mod_enabled(&id, true);
                }
                cx.notify();
            })))
            .child(button("bulk-disable", "Disable").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                for id in this.mod_targets() {
                    this.engine.set_mod_enabled(&id, false);
                }
                cx.notify();
            })))
            .child(button("bulk-check", "modsTable::actions::checkForUpdates").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.engine.check_for_updates(Some(this.mod_targets()));
                cx.notify();
            })))
            .child(category)
            .child(button("bulk-track", "modsTable::actions::track").on_click(cx.listener(|this, _: &ClickEvent, _, _| this.engine.set_tracked(&this.mod_targets(), true))))
            .child(button("bulk-untrack", "modsTable::actions::untrack").on_click(cx.listener(|this, _: &ClickEvent, _, _| this.engine.set_tracked(&this.mod_targets(), false))))
            .child(button("bulk-content", "modsTable::actions::refreshContent").on_click(cx.listener(|this, _: &ClickEvent, _, _| this.engine.refresh_mod_content(this.mod_targets()))))
            .child(nav::button("bulk-remove").small().danger().label(t("Remove")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.engine.confirm_remove_mods(this.mod_targets());
                cx.notify();
            })))
            .child(div().flex_1())
            .child(nav::button("bulk-deselect").small().ghost().label(t("Deselect All")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.mods_ui.selected.clear();
                this.selected_mod = None;
                cx.notify();
            })))
            .into_any_element()
    }

    /// "Install From File": the archives become downloads and are installed
    /// (upstream imports them into the download folder first, too).
    pub fn pick_and_install(&mut self, cx: &mut Context<Self>) {
        let rx = self.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some(t("Install").into()) }, cx);
        let engine = self.engine.clone();
        cx.spawn(async move |_, _| {
            if let Ok(Ok(Some(paths))) = rx.await {
                let e = engine.clone();
                engine.spawn(async move { e.import_downloads(paths, true).await.map(|_| ()) });
            }
        })
        .detach();
    }

    /// Archives, `.url` shortcuts and links dropped on the page are added and
    /// installed (upstream's Mods page drop zone).
    fn drop_target(&self, d: Div, cx: &mut Context<Self>) -> Div {
        d.drag_over::<ExternalPaths>(|style, _, _, _| style.bg(palette().tint_low)).on_drop(cx.listener(
            |this, paths: &ExternalPaths, _, cx| {
                this.engine.add_dropped(paths.paths().to_vec(), true);
                cx.notify();
            },
        ))
    }
}

/// A row's right-click menu: for the selection when the row is in it,
/// otherwise for the row (upstream's row actions).
fn mod_context_menu(menu: PopupMenu, view: &WeakEntity<MainView>, row: &str, _: &mut Window, cx: &mut Context<PopupMenu>) -> PopupMenu {
    let Some(this) = view.upgrade() else { return menu };
    let (targets, single, from_nexus, can_reinstall, tracked) = {
        let this = this.read(cx);
        let targets: Vec<String> =
            if this.mods_ui.selected.contains(row) { this.mods_ui.selected.iter().cloned().collect() } else { vec![row.to_string()] };
        let s = this.engine.snapshot();
        let m = s.game_state.mods.get(row);
        let single = targets.len() == 1;
        let from_nexus = m.and_then(|m| m.nexus.as_ref().map(|n| format!("{}/{}/mods/{}", vortex_core::nexus::WEBSITE, n.domain, n.mod_id)));
        let tracked = m.and_then(|m| this.engine.is_tracked(m));
        (targets, single, from_nexus, single && this.engine.can_reinstall(row), tracked)
    };
    let act = |f: fn(&mut MainView, Vec<String>, &mut Context<MainView>)| {
        let (view, targets) = (view.clone(), targets.clone());
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            let _ = view.update(cx, |this, cx| {
                f(this, targets.clone(), cx);
                cx.notify();
            });
        }
    };
    let mut menu = menu
        .item(PopupMenuItem::new(t("Enable")).icon(icon("toggle-right")).on_click(act(|this, ids, _| {
            for id in ids {
                this.engine.set_mod_enabled(&id, true);
            }
        })))
        .item(PopupMenuItem::new(t("Disable")).icon(icon("toggle-left")).on_click(act(|this, ids, _| {
            for id in ids {
                this.engine.set_mod_enabled(&id, false);
            }
        })))
        .separator()
        .item(PopupMenuItem::new(t("modsTable::actions::checkForUpdates")).icon(icon("refresh-cw")).on_click(act(|this, ids, _| this.engine.check_for_updates(Some(ids)))));
    if single {
        menu = menu
            .item(PopupMenuItem::new(t("modsTable::actions::reinstall")).icon(icon("rotate-ccw")).disabled(!can_reinstall).on_click(act(|this, ids, _| {
                let (engine, id) = (this.engine.clone(), ids[0].clone());
                this.engine.spawn(async move { engine.reinstall_mod(&id).await.map(|_| ()) });
            })))
            // Upstream `mod-report`'s "Create Report".
            .item(PopupMenuItem::new(t("Create Report")).icon(icon("file-text")).on_click(act(|this, ids, _| this.engine.create_mod_report(&ids[0]))))
            .item(PopupMenuItem::new(t("modsTable::actions::openInFileManager")).icon(icon("folder-open")).on_click(act(|this, ids, cx| {
                if let Some(g) = this.engine.game() {
                    let path = this.engine.paths.staging(g.id()).join(&ids[0]);
                    this.open_path(&path, cx);
                }
            })));
        if let Some(url) = from_nexus {
            menu = menu.item(PopupMenuItem::new(t("modsTable::actions::openOnNexusMods")).icon(icon("external-link")).on_click(move |_, _, cx| cx.open_url(&url)));
        }
    }
    menu = menu.item(PopupMenuItem::new(t("modsTable::actions::refreshContent")).icon(icon("refresh-cw")).on_click(act(|this, ids, _| this.engine.refresh_mod_content(ids))));
    if tracked.is_some() || !single {
        menu = menu
            .item(PopupMenuItem::new(t("modsTable::actions::track")).icon(icon("eye")).disabled(single && tracked == Some(true)).on_click(act(|this, ids, _| this.engine.set_tracked(&ids, true))))
            .item(PopupMenuItem::new(t("modsTable::actions::untrack")).icon(icon("eye-off")).disabled(single && tracked == Some(false)).on_click(act(|this, ids, _| this.engine.set_tracked(&ids, false))));
    }
    // Upstream's `collection` actions, while there is a collection in the making.
    let (can_add, can_remove) = view.upgrade().map_or((false, false), |v| v.read(cx).engine.collection_actions(&targets));
    if can_add {
        menu = menu.item(PopupMenuItem::new(crate::i18n::t("Add to Collection...")).icon(icon("layers")).on_click(act(|this, ids, _| this.engine.ask_change_collection(ids, true))));
    }
    if can_remove {
        menu = menu
            .item(PopupMenuItem::new(crate::i18n::t("Remove from Collection...")).icon(icon("layers")).on_click(act(|this, ids, _| this.engine.ask_change_collection(ids, false))));
    }
    menu.separator().item(PopupMenuItem::new(t("Remove")).icon(icon("trash")).on_click(act(|this, ids, _| this.engine.confirm_remove_mods(ids))))
}

/// Lucide stand-ins for upstream's content icons.
pub fn content_icon(kind: &str) -> &'static str {
    match kind {
        "plugin" => "puzzle",
        "interface" => "app-window",
        "texture" => "image",
        "mesh" => "box",
        "animation" => "film",
        "map" => "map",
        "music" => "music",
        "shader" => "sparkles",
        "archive" => "package",
        "script" => "file-code",
        "extender" => "plug",
        "config" => "settings-2",
        "executable" => "terminal",
        _ => "list-tree",
    }
}

/// Lucide stand-ins for upstream's highlight icons.
pub fn highlight_icon(name: &str) -> &'static str {
    match name {
        "highlight-conflict" => "swords",
        "highlight-patch" => "bandage",
        "highlight-shield" => "shield",
        "highlight-map" => "map",
        "highlight-lab" => "flask-conical",
        "highlight-flag" => "flag",
        "highlight-temple" => "landmark",
        "highlight-home" => "house",
        "highlight-person" => "user",
        "highlight-visuals" => "image",
        "highlight-tool" => "wrench",
        "highlight-ui" => "app-window",
        _ => "highlighter",
    }
}

/// A mod's highlight colour, if it has one.
pub fn highlight_color(m: &ModEntry) -> Option<Hsla> {
    let class = m.attributes.get("color").and_then(|v| v.as_str())?;
    HIGHLIGHT_COLORS.iter().find(|(c, _)| *c == class).map(|(_, rgb_value)| rgb(*rgb_value).into())
}
