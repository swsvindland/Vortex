//! Load Order page (upstream `file_based_loadorder/views/`:
//! `FileBasedLoadOrderPage.tsx`, `LoadOrderPanel.tsx`, `ItemRenderer.tsx`,
//! `loadOrderIndex.tsx`, `InfoPanel.tsx`): one tab per load order the game
//! registers, entries to drag into order (or to move by typing their
//! index), a checkbox where the game lets entries be switched off, locked
//! entries pinned at the top, and the game's instructions and validation
//! errors beside the list.

use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::Input;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::engine::Level;
use vortex_core::load_order::engine::LoadOrderView;
use vortex_core::load_order::{ActionInput, DEFAULT_INSTRUCTIONS, LoadOrderAction, LoadOrderEntry, plain_text};

use crate::app::MainView;
use crate::i18n::t;
use crate::nav::{self, Nav as _};
use crate::pages::collection_dialogs::scrim;
use crate::pages::page_header;
use crate::theme::palette;
use crate::widgets::{empty_state, icon, panel};

const ROW_H: f32 = 36.;

/// An entry being dragged: its order and where it was.
#[derive(Clone)]
pub struct DraggedEntry {
    order: String,
    index: usize,
    name: SharedString,
}

impl Render for DraggedEntry {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_3()
            .h(px(ROW_H))
            .rounded(px(4.))
            .bg(p.surface_high)
            .border_1()
            .border_color(p.primary)
            .shadow_lg()
            .text_size(px(13.))
            .text_color(p.text_strong)
            .child(icon("grip-vertical").with_size(px(14.)))
            .child(self.name.clone())
    }
}

/// A game action waiting for its confirmation dialog.
#[derive(Clone)]
pub struct ConfirmAction {
    pub order: String,
    pub action: LoadOrderAction,
}

/// `entries` with the entry at `from` moved to `to`, never above the locked
/// entries (`loadOrderIndex.tsx`: the first index is one past them).
pub fn moved(entries: &[LoadOrderEntry], from: usize, to: usize) -> Option<Vec<LoadOrderEntry>> {
    let locked = entries.iter().take_while(|e| e.is_locked()).count();
    let to = to.max(locked).min(entries.len().saturating_sub(1));
    if from >= entries.len() || from == to || entries[from].is_locked() {
        return None;
    }
    let mut out = entries.to_vec();
    let entry = out.remove(from);
    out.insert(to, entry);
    Some(out)
}

impl MainView {
    /// The load order shown: the tab picked, else the first.
    fn current_load_order(&self, orders: &[LoadOrderView]) -> Option<LoadOrderView> {
        self.load_order_tab
            .as_ref()
            .and_then(|id| orders.iter().find(|o| &o.id == id))
            .or_else(|| orders.first())
            .cloned()
    }

    pub fn render_load_order(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let (view, needs_deploy, key) = {
            let s = self.engine.snapshot();
            let key = (s.game.as_ref().map(|g| g.id.clone()).unwrap_or_default(), s.game_state.active_profile.clone());
            (s.load_orders.clone(), s.needs_deploy, key)
        };
        // Opened at start, or the game or profile changed under the page.
        if self.load_order_seen.as_ref() != Some(&key) {
            self.load_order_seen = Some(key);
            self.load_order_tab = None;
            self.load_order_editing = None;
            self.engine.refresh_load_orders();
        }
        let orders = view.as_ref().map(|v| v.orders.clone()).unwrap_or_default();
        let loading = self.engine.has_load_order() && view.as_ref().is_none_or(|v| v.loading);
        let current = self.current_load_order(&orders);
        let current_id = current.as_ref().map(|o| o.id.clone());

        // Upstream's page is all toolbar (`IconBar`): with the game's own
        // buttons it doesn't fit beside the title, so it gets its own row.
        let header = div()
            .flex()
            .flex_col()
            .child(page_header("list-ordered", "Load Order", "The order the game loads your mods in.", div()))
            .child(self.render_load_order_actions(current.as_ref(), needs_deploy, cx));

        let Some(current) = current else {
            let body = if loading {
                empty_state("list-ordered", t("Reading the load order…"), "")
            } else {
                empty_state("folder-down", t("You don't have any orderable entries"), t("Please make sure to deploy"))
            };
            return div().size_full().flex().flex_col().child(header).child(body).into_any_element();
        };

        // Tabs when the game has several orders (`tabs.ts`).
        let tabs = (orders.len() > 1).then(|| {
            div().flex().flex_row().gap_4().px_6().border_b_1().border_color(p.stroke_weak).children(orders.iter().map(|o| {
                let active = current_id.as_deref() == Some(o.id.as_str());
                let id = o.id.clone();
                div()
                    .id(SharedString::from(format!("lo-tab-{}", o.id)))
                    .py_2()
                    .text_size(px(13.))
                    .cursor_pointer()
                    .text_color(if active { p.text_strong } else { p.text_subdued })
                    .when(active, |d| d.border_b_2().border_color(p.primary))
                    .hover(|s| s.text_color(p.text_strong))
                    .child(o.tab.clone())
                    .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.load_order_tab = Some(id.clone());
                        this.load_order_editing = None;
                        cx.notify();
                    }))
            }))
        });

        let filter = self.load_order_filter.read(cx).value().to_lowercase();
        let filter_bar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_6()
            .py_2()
            .child(div().w(px(280.)).child(nav::text_field(Input::new(&self.load_order_filter).small().cleanable(true).prefix(icon("search").with_size(px(14.))))))
            .child(div().flex_1())
            .when(loading, |d| d.child(div().text_size(px(12.)).text_color(p.text_subdued).child(t("Refreshing…"))));

        let list = self.render_load_order_list(&current, &filter, cx);
        let info = render_info_panel(&current);

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .when_some(tabs, |d, t| d.child(t))
            .child(filter_bar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .gap_4()
                    .px_6()
                    .pb_6()
                    .child(div().flex_1().min_w_0().h_full().child(list))
                    .child(div().w(px(360.)).flex_none().h_full().child(info)),
            )
            .into_any_element()
    }

    fn render_load_order_actions(&mut self, current: Option<&LoadOrderView>, needs_deploy: bool, cx: &mut Context<Self>) -> Div {
        let p = palette();
        let id = current.map(|o| o.id.clone());
        let mut bar = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_1()
            .px_6()
            .py_2()
            .border_b_1()
            .border_color(p.stroke_weak)
            .child(
                nav::button("lo-deploy")
                    .ghost()
                    .small()
                    .icon(icon("refresh-cw"))
                    .label(t("Deploy Mods"))
                    .when(needs_deploy, |b| b.text_color(p.primary))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, _| this.engine.deploy())),
            )
            .child(
                nav::button("lo-purge")
                    .ghost()
                    .small()
                    .icon(icon("eraser"))
                    .label(t("Purge Mods"))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, _| this.engine.purge())),
            )
            .child(
                nav::button("lo-refresh")
                    .ghost()
                    .small()
                    .icon(icon("refresh-ccw"))
                    .label(t("Refresh List"))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.engine.refresh_load_orders();
                        cx.notify();
                    })),
            );
        let Some(id) = id else { return bar };
        let (import_id, export_id, sort_id) = (id.clone(), id.clone(), id.clone());
        bar = bar
            .child(
                nav::button("lo-import")
                    .ghost()
                    .small()
                    .icon(icon("import"))
                    .label(t("Load Order Import"))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.pick_load_order_file(import_id.clone(), None, cx))),
            )
            .child(
                nav::button("lo-export")
                    .ghost()
                    .small()
                    .icon(icon("upload"))
                    .label(t("Load Order Export"))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.save_load_order_file(export_id.clone(), None, cx))),
            )
            .child(
                nav::button("lo-sort-deploy")
                    .ghost()
                    .small()
                    .icon(icon("arrow-down-up"))
                    .label(t("Sort by Deploy Order"))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.engine.sort_load_order_by_deploy_order(&sort_id);
                        cx.notify();
                    })),
            );
        // The game's own buttons for the order shown.
        for action in current.map(|o| o.actions.clone()).unwrap_or_default() {
            let order = id.clone();
            bar = bar.child(
                nav::button(SharedString::from(format!("lo-action-{}", action.id)))
                    .ghost()
                    .small()
                    .icon(icon(action.icon))
                    .label(action.label)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.start_load_order_action(order.clone(), action, cx))),
            );
        }
        bar
    }

    fn start_load_order_action(&mut self, order: String, action: LoadOrderAction, cx: &mut Context<Self>) {
        match action.input {
            ActionInput::None => self.engine.run_load_order_action(&order, action.id, None),
            ActionInput::OpenFile(_) => self.pick_load_order_file(order, Some(action.id), cx),
            ActionInput::SaveFile(name, _) => self.save_load_order_file(order, Some((action.id, name)), cx),
            ActionInput::Confirm { .. } => self.load_order_confirm = Some(ConfirmAction { order, action }),
        }
        cx.notify();
    }

    /// A file to import: "Load Order Import" (`action` None) or a game's import.
    fn pick_load_order_file(&mut self, order: String, action: Option<&'static str>, cx: &mut Context<Self>) {
        let rx = self.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some(t("Import").into()) }, cx);
        let engine = self.engine.clone();
        cx.spawn(async move |_, _| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(path) = paths.into_iter().next()
            {
                match action {
                    Some(a) => engine.run_load_order_action(&order, a, Some(path)),
                    None => engine.import_load_order(&order, path),
                }
            }
        })
        .detach();
    }

    /// Where to export: "Load Order Export" (`action` None) or a game's export.
    fn save_load_order_file(&mut self, order: String, action: Option<(&'static str, &'static str)>, cx: &mut Context<Self>) {
        let suggested = match action {
            Some((_, name)) => name.to_string(),
            None => format!("loadorder_{order}.json"),
        };
        let dir = dirs::document_dir().or_else(dirs::home_dir).unwrap_or_else(|| self.engine.paths.root.clone());
        let rx = self.prompt_for_new_path(&dir, Some(&suggested), cx);
        let engine = self.engine.clone();
        cx.spawn(async move |_, _| {
            if let Ok(Ok(Some(path))) = rx.await {
                match action {
                    Some((a, _)) => engine.run_load_order_action(&order, a, Some(path)),
                    None => engine.export_load_order(&order, path),
                }
            }
        })
        .detach();
    }

    fn apply_load_order_move(&mut self, order: &str, from: usize, to: usize, cx: &mut Context<Self>) {
        if !self.load_order_filter.read(cx).value().is_empty() {
            self.engine.notify(Level::Warning, t("Must clear filter to apply changes"));
            return;
        }
        let entries = {
            let s = self.engine.snapshot();
            s.load_orders.as_ref().and_then(|v| v.orders.iter().find(|o| o.id == order)).map(|o| o.entries.clone())
        };
        if let Some(next) = entries.and_then(|e| moved(&e, from, to)) {
            self.engine.set_load_order(order, next);
        }
        cx.notify();
    }

    /// Enter in the index box: move the entry there (1-based).
    pub fn apply_load_order_index(&mut self, cx: &mut Context<Self>) {
        let Some((order, from)) = self.load_order_editing.take() else { return };
        let typed = self.load_order_index.read(cx).value().trim().parse::<usize>().ok();
        if let Some(to) = typed {
            self.apply_load_order_move(&order, from, to.saturating_sub(1), cx);
        }
        cx.notify();
    }

    fn render_load_order_list(&mut self, view: &LoadOrderView, filter: &str, cx: &mut Context<Self>) -> AnyElement {
        if view.entries.is_empty() {
            return panel()
                .size_full()
                .child(empty_state("folder-down", t("You don't have any orderable entries"), t("Please make sure to deploy")))
                .into_any_element();
        }
        let invalid = |id: &str| view.validation.as_ref().and_then(|v| v.invalid.iter().find(|i| i.id == id)).map(|i| i.reason.clone());
        let filtering = !filter.is_empty();
        let mut rows = Vec::with_capacity(view.entries.len());
        for (ix, entry) in view.entries.iter().enumerate() {
            if filtering && !entry.name.to_lowercase().contains(filter) && !entry.id.to_lowercase().contains(filter) {
                continue;
            }
            rows.push(self.render_load_order_row(view, ix, entry, invalid(&entry.id), filtering, cx));
        }
        panel()
            .size_full()
            .overflow_hidden()
            .child(div().id("lo-list").size_full().overflow_y_scroll().nav_scroll().py_1().children(rows))
            .into_any_element()
    }

    fn render_load_order_row(
        &mut self,
        view: &LoadOrderView,
        ix: usize,
        entry: &LoadOrderEntry,
        invalid: Option<String>,
        filtering: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = palette();
        let locked = entry.is_locked();
        let order = view.id.clone();
        let editing = self.load_order_editing.as_ref().is_some_and(|(o, i)| *o == order && *i == ix);

        // `loadOrderIndex.tsx`: a box to type the position into, plain text when locked.
        let index: AnyElement = if editing {
            div().w(px(56.)).flex_none().child(nav::text_field(Input::new(&self.load_order_index).small())).into_any_element()
        } else {
            let o = order.clone();
            div()
                .id(("lo-index", ix))
                .w(px(56.))
                .flex_none()
                .px_2()
                .py(px(2.))
                .rounded(px(4.))
                .font_family("Consolas")
                .text_color(p.text_moderate)
                .when(!locked && !filtering, |d| {
                    d.border_1().border_color(p.stroke_weak).cursor_text().hover(|s| s.border_color(p.text_subdued)).nav().on_click(cx.listener(
                        move |this, _: &ClickEvent, window, cx| {
                            this.load_order_editing = Some((o.clone(), ix));
                            this.load_order_index.update(cx, |s, cx| {
                                s.set_value((ix + 1).to_string(), window, cx);
                                s.focus(window, cx);
                            });
                            cx.notify();
                        },
                    ))
                })
                .child((ix + 1).to_string())
                .into_any_element()
        };

        let toggle = view.toggleable.then(|| {
            let (o, id, enabled) = (order.clone(), entry.id.clone(), entry.enabled);
            nav::control(Checkbox::new(("lo-enabled", ix)).checked(enabled).disabled(locked).on_click(cx.listener(move |this, checked: &bool, _, cx| {
                let entries = {
                    let s = this.engine.snapshot();
                    s.load_orders.as_ref().and_then(|v| v.orders.iter().find(|x| x.id == o)).map(|x| x.entries.clone())
                };
                if let Some(mut entries) = entries {
                    if let Some(e) = entries.iter_mut().find(|e| e.id == id) {
                        e.enabled = *checked;
                    }
                    this.engine.set_load_order(&o, entries);
                }
                cx.notify();
            })))
        });

        let name = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(div().truncate().text_color(if entry.enabled { p.text_strong } else { p.text_subdued }).child(entry.name.clone()))
            .when(entry.is_external(), |d| d.child(div().text_size(px(11.)).text_color(p.text_subdued).child(t("Not managed by Vortex"))));

        let drop_order = order.clone();
        let mut row = div()
            .id(("lo-row", ix))
            .w_full()
            .h(px(ROW_H))
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .px_3()
            .text_size(px(13.))
            .border_b_1()
            .border_color(p.stroke_weak)
            .hover(|s| s.bg(p.tint_low))
            .child(
                div()
                    .w(px(16.))
                    .flex_none()
                    .text_color(if locked || filtering { p.text_weak } else { p.text_subdued })
                    .when(!locked && !filtering, |d| d.cursor_grab())
                    .child(icon("grip-vertical").with_size(px(14.))),
            )
            .child(index)
            .child(
                div().id(("lo-invalid", ix)).w(px(16.)).flex_none().when_some(invalid, |d, reason| {
                    d.text_color(p.danger)
                        .child(icon("circle-alert").with_size(px(14.)))
                        .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(reason.clone()).build(window, cx))
                }),
            )
            .child(name)
            .when_some(toggle, |d, t| d.child(t))
            .when(locked, |d| d.child(div().text_color(p.text_subdued).child(icon("lock").with_size(px(14.)))));

        // Drag to reorder (`DraggableList`): locked entries stay put, and a
        // filter blocks it (upstream refuses with a warning).
        if !locked && !filtering {
            row = row.on_drag(DraggedEntry { order: order.clone(), index: ix, name: entry.name.clone().into() }, |dragged, _, _, cx| {
                cx.new(|_| dragged.clone())
            });
        }
        row = row
            .drag_over::<DraggedEntry>(move |s, _, _, _| s.bg(palette().tint_low).border_t_2().border_color(palette().primary))
            .on_drop(cx.listener(move |this, dragged: &DraggedEntry, _, cx| {
                if dragged.order == drop_order {
                    this.apply_load_order_move(&drop_order, dragged.index, ix, cx);
                }
            }));
        row.into_any_element()
    }

    /// The confirmation a game action asks for (Cyberpunk's "Sort Archives Alphabetically").
    pub fn render_load_order_confirm(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        let Some(ConfirmAction { action, .. }) = self.load_order_confirm.clone() else { return div().into_any_element() };
        let ActionInput::Confirm { title, text, ok } = action.input else { return div().into_any_element() };
        scrim(
            "lo-confirm-scrim",
            div()
                .id("lo-confirm")
                .w(px(520.))
                .flex()
                .flex_col()
                .gap_4()
                .p_6()
                .rounded(px(8.))
                .bg(p.panel)
                .border_1()
                .border_color(p.stroke_weak)
                .shadow_xl()
                .child(div().text_size(px(18.)).font_weight(FontWeight::MEDIUM).child(title))
                .child(div().text_size(px(14.)).text_color(p.text_subdued).child(text))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .gap_2()
                        .child(nav::button("lo-confirm-cancel").label(t("Cancel")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.load_order_confirm = None;
                            cx.notify();
                        })))
                        .child(nav::button("lo-confirm-ok").primary().label(ok).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            if let Some(c) = this.load_order_confirm.take() {
                                this.engine.run_load_order_action(&c.order, c.action.id, None);
                            }
                            cx.notify();
                        }))),
                ),
        )
        .into_any_element()
    }
}

/// `InfoPanel.tsx`: how to change the order, which entries win, the game's
/// instructions and the validation console.
fn render_info_panel(view: &LoadOrderView) -> AnyElement {
    let p = palette();
    let instructions = if view.instructions.trim().is_empty() { DEFAULT_INSTRUCTIONS.to_string() } else { plain_text(&view.instructions) };
    let console = match &view.validation {
        Some(v) => v.message(),
        None => t("No validation errors."),
    };
    panel()
        .size_full()
        .overflow_hidden()
        .child(
            div()
                .id("lo-info")
                .size_full()
                .overflow_y_scroll().nav_scroll()
                .p_4()
                .flex()
                .flex_col()
                .gap_3()
                .text_size(px(13.))
                .text_color(p.text_moderate)
                .child(div().text_size(px(16.)).font_weight(FontWeight::MEDIUM).text_color(p.text_strong).child(t("Changing your load order")))
                .when_some(view.conflict, |d, c| d.child(div().child(c)))
                .children(instructions.split("\n\n").map(|para| div().child(para.to_string())))
                .when_some(view.error.clone(), |d, e| d.child(div().text_color(p.danger).child(e)))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .pt_2()
                        .border_t_1()
                        .border_color(p.stroke_weak)
                        .child(div().font_weight(FontWeight::MEDIUM).text_color(p.text_strong).child(t("Validation Error Console:")))
                        .child(
                            div()
                                .font_family("Consolas")
                                .text_size(px(12.))
                                .text_color(if view.validation.is_some() { p.danger } else { p.text_subdued })
                                .child(console),
                        ),
                ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui_kit's glob brings its own `test` attribute.
    use super::moved;
    use vortex_core::load_order::LoadOrderEntry;

    fn entries(ids: &[&str], locked: usize) -> Vec<LoadOrderEntry> {
        ids.iter()
            .enumerate()
            .map(|(i, id)| {
                let mut e = LoadOrderEntry::new(id.to_string(), id.to_string());
                if i < locked {
                    e.locked = Some(vortex_core::load_order::Locked::Bool(true));
                }
                e
            })
            .collect()
    }

    fn ids(e: &[LoadOrderEntry]) -> Vec<&str> {
        e.iter().map(|e| e.id.as_str()).collect()
    }

    #[test]
    fn moves_stay_below_locked_entries() {
        let list = entries(&["lock", "a", "b", "c"], 1);
        assert_eq!(ids(&moved(&list, 3, 1).unwrap()), ["lock", "c", "a", "b"]);
        assert_eq!(ids(&moved(&list, 3, 0).unwrap()), ["lock", "c", "a", "b"], "not above the locked entry");
        assert_eq!(ids(&moved(&list, 1, 9).unwrap()), ["lock", "b", "c", "a"], "past the end goes last");
        assert!(moved(&list, 0, 2).is_none(), "a locked entry doesn't move");
        assert!(moved(&list, 2, 2).is_none());
    }
}
