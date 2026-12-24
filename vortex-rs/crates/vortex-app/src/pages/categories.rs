//! The Categories dialog (upstream `category_management`'s
//! `CategoryDialog`): the game's category tree to filter, expand, add to,
//! rename, delete from, reorder by dragging, sort and fetch from Nexus Mods.

use std::collections::{BTreeMap, HashMap, HashSet};

use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::*;
use vortex_core::categories::{self, CategoryMap, Drop as Place};

use crate::app::MainView;
use crate::i18n::{t, tr};
use crate::nav::{self, Nav as _};
use crate::pages::collection_dialogs::scrim;
use crate::theme::palette;
use crate::widgets::{icon, icon_button};

pub struct CategoriesUi {
    pub open: bool,
    /// Categories showing their children.
    pub expanded: HashSet<String>,
    /// "Show Empty" / "Hide Empty".
    pub show_empty: bool,
    pub filter: Entity<InputState>,
    /// The add form: `Some(None)` adds at the top, `Some(Some(parent))` below one.
    pub adding: Option<Option<String>>,
    pub name_input: Entity<InputState>,
    pub renaming: Option<String>,
    pub rename_input: Entity<InputState>,
}

impl CategoriesUi {
    pub fn new(window: &mut Window, cx: &mut Context<MainView>, subs: &mut Vec<Subscription>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder(t("Filter categories...")));
        let name_input = cx.new(|cx| InputState::new(window, cx).placeholder(t("Add category name...")));
        let rename_input = cx.new(|cx| InputState::new(window, cx));
        subs.push(cx.subscribe_in(&filter, window, |_, _, ev: &InputEvent, _, cx| {
            if let InputEvent::Change = ev {
                cx.notify();
            }
        }));
        subs.push(cx.subscribe_in(&name_input, window, |this, _, ev: &InputEvent, window, cx| match ev {
            InputEvent::PressEnter { .. } => this.create_category(window, cx),
            InputEvent::Change => cx.notify(),
            _ => {}
        }));
        subs.push(cx.subscribe_in(&rename_input, window, |this, _, ev: &InputEvent, _, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                this.save_category_rename(cx);
            }
        }));
        Self { open: false, expanded: HashSet::new(), show_empty: true, filter, adding: None, name_input, rename_input, renaming: None }
    }

    pub fn close(&mut self) {
        self.open = false;
        self.adding = None;
        self.renaming = None;
    }
}

/// A category being dragged.
#[derive(Clone)]
pub struct DraggedCategory {
    id: String,
    name: SharedString,
}

impl Render for DraggedCategory {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        div()
            .px_3()
            .py_1()
            .rounded(px(4.))
            .bg(p.surface_high)
            .border_1()
            .border_color(p.primary)
            .text_size(px(12.))
            .text_color(p.text_strong)
            .child(self.name.clone())
    }
}

/// One line of the tree.
struct TreeLine {
    id: String,
    depth: usize,
    has_children: bool,
}

/// The tree's lines: in order, expanded ones open, filtered by name (a
/// match shows with its parents, all open) and, with "Hide Empty", without
/// categories that hold no mods.
fn tree_lines(
    cats: &CategoryMap,
    children: &BTreeMap<String, Vec<String>>,
    expanded: &HashSet<String>,
    filter: &str,
    nested: &HashMap<String, usize>,
    show_empty: bool,
) -> Vec<TreeLine> {
    let q = filter.trim().to_lowercase();
    let keep: Option<HashSet<String>> = (!q.is_empty()).then(|| {
        cats.iter()
            .filter(|(_, c)| c.name.to_lowercase().contains(&q))
            .flat_map(|(id, _)| categories::ancestors(cats, id))
            .collect()
    });
    let mut out = Vec::new();
    let walk = Walk { children, expanded, keep: &keep, nested, show_empty };
    walk.lines("", 0, &mut out);
    out
}

/// What [`tree_lines`] walks the tree with.
struct Walk<'a> {
    children: &'a BTreeMap<String, Vec<String>>,
    expanded: &'a HashSet<String>,
    keep: &'a Option<HashSet<String>>,
    nested: &'a HashMap<String, usize>,
    show_empty: bool,
}

impl Walk<'_> {
    fn lines(&self, id: &str, depth: usize, out: &mut Vec<TreeLine>) {
        for c in self.children.get(id).map(Vec::as_slice).unwrap_or_default() {
            if self.keep.as_ref().is_some_and(|k| !k.contains(c)) || (!self.show_empty && self.nested.get(c).copied().unwrap_or(0) == 0) {
                continue;
            }
            let has_children = self.children.get(c).is_some_and(|l| !l.is_empty());
            out.push(TreeLine { id: c.clone(), depth, has_children });
            if has_children && (self.keep.is_some() || self.expanded.contains(c)) {
                self.lines(c, depth + 1, out);
            }
        }
    }
}

impl MainView {
    pub fn open_categories_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ui = &mut self.mods_ui.categories;
        ui.open = true;
        ui.adding = None;
        ui.renaming = None;
        ui.show_empty = true;
        // Upstream opens with the top level expanded.
        ui.expanded = self
            .engine
            .snapshot()
            .categories
            .as_ref()
            .map(|c| categories::children(&c.categories).get("").cloned().unwrap_or_default().into_iter().collect())
            .unwrap_or_default();
        ui.filter.update(cx, |s, cx| s.set_value("", window, cx));
        self.engine.clear_categories_error();
        cx.notify();
    }

    fn start_adding_category(&mut self, parent: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(p) = &parent {
            self.mods_ui.categories.expanded.insert(p.clone());
        }
        self.mods_ui.categories.adding = Some(parent);
        self.mods_ui.categories.name_input.update(cx, |s, cx| {
            s.set_value("", window, cx);
            s.focus(window, cx);
        });
        cx.notify();
    }

    /// "Create": names need two characters.
    fn create_category(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.mods_ui.categories.name_input.read(cx).value().trim().to_string();
        let Some(parent) = self.mods_ui.categories.adding.clone() else { return };
        if name.chars().count() < 2 {
            return;
        }
        if let Err(e) = self.engine.edit_categories(|c| categories::add(c, &name, parent.as_deref())) {
            self.engine.notify(vortex_core::engine::Level::Error, format!("{e:#}"));
        }
        self.mods_ui.categories.adding = None;
        self.mods_ui.categories.name_input.update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();
    }

    fn save_category_rename(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.mods_ui.categories.renaming.take() else { return };
        let name = self.mods_ui.categories.rename_input.read(cx).value().trim().to_string();
        if !name.is_empty() {
            let _ = self.engine.edit_categories(|c| {
                if let Some(cat) = c.get_mut(&id) {
                    cat.name = name;
                }
            });
        }
        cx.notify();
    }

    fn move_category(&mut self, id: &str, target: &str, drop: Place, cx: &mut Context<Self>) {
        if id == target {
            return;
        }
        match self.engine.edit_categories(|c| categories::move_to(c, id, target, drop)) {
            Ok(Ok(())) => {
                if drop == Place::Inside {
                    self.mods_ui.categories.expanded.insert(target.to_string());
                }
            }
            Ok(Err(e)) | Err(e) => tracing::info!(error = %e, "category move refused"),
        }
        cx.notify();
    }

    pub fn render_categories_dialog(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.mods_ui.categories.open {
            return None;
        }
        let p = palette();
        let (cats, fetching, error, logged_in, counts) = {
            let s = self.engine.snapshot();
            let cats = s.categories.as_ref().map(|c| c.categories.clone()).unwrap_or_default();
            let counts = categories::mod_counts(s.game_state.mods.values(), &cats);
            (cats, s.categories_fetching, s.categories_error.clone(), s.has_api_key, counts)
        };
        let ui = &self.mods_ui.categories;
        let filter = ui.filter.read(cx).value().to_string();
        let children = categories::children(&cats);
        let nested: HashMap<String, usize> = cats.keys().map(|id| (id.clone(), categories::nested_count(&cats, &counts, id))).collect();
        let lines = tree_lines(&cats, &children, &ui.expanded, &filter, &nested, ui.show_empty);
        let with_children: Vec<String> = children.keys().filter(|k| !k.is_empty()).cloned().collect();
        let all_expanded = !with_children.is_empty() && with_children.iter().all(|id| ui.expanded.contains(id));
        let show_empty = ui.show_empty;
        let adding = ui.adding.clone();
        let renaming = ui.renaming.clone();
        let name_len = ui.name_input.read(cx).value().trim().chars().count();

        let toolbar = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_2()
            .child(
                nav::button("cat-expand")
                    .small()
                    .ghost()
                    .icon(icon(if all_expanded { "chevrons-down-up" } else { "chevrons-up-down" }))
                    .label(if all_expanded { t("Collapse All") } else { t("Expand All") })
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.mods_ui.categories.expanded = if all_expanded { HashSet::new() } else { with_children.iter().cloned().collect() };
                        cx.notify();
                    })),
            )
            .child(
                nav::button("cat-empty")
                    .small()
                    .ghost()
                    .icon(icon(if show_empty { "eye-off" } else { "eye" }))
                    .label(if show_empty { t("Hide Empty") } else { t("Show Empty") })
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.mods_ui.categories.show_empty = !this.mods_ui.categories.show_empty;
                        cx.notify();
                    })),
            )
            .child(nav::button("cat-add-top").small().ghost().icon(icon("folder-plus")).label(t("Add Top Level")).on_click(cx.listener(
                |this, _: &ClickEvent, window, cx| this.start_adding_category(None, window, cx),
            )))
            .child(nav::button("cat-sort").small().ghost().icon(icon("arrow-up-a-z")).label(t("Sort A-Z")).on_click(cx.listener(
                |this, _: &ClickEvent, _, cx| {
                    let _ = this.engine.edit_categories(categories::sort_alphabetically);
                    cx.notify();
                },
            )))
            .child(
                nav::button("cat-fetch")
                    .small()
                    .ghost()
                    .icon(icon("download"))
                    .label(t("Fetch from Nexus Mods"))
                    .loading(fetching)
                    .disabled(!logged_in || fetching)
                    .tooltip(if logged_in { t("Replace the Nexus Mods categories with the current ones (your own stay)") } else { t("You must be logged in to use this feature.") })
                    .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                        let engine = this.engine.clone();
                        this.engine.spawn(async move { engine.fetch_categories(true).await });
                    })),
            );

        let error_box = error.map(|(title, detail)| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .p_3()
                .rounded(px(6.))
                .bg(p.danger_weak)
                .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(title))
                .child(div().text_size(px(12.)).text_color(p.text_moderate).child(detail))
                .child(div().child(nav::button("cat-retry").xsmall().outline().label(t("Try again")).on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                    let engine = this.engine.clone();
                    this.engine.spawn(async move { engine.fetch_categories(true).await });
                }))))
        });

        let add_form = adding.map(|parent| {
            let title = match parent.as_ref().and_then(|p| cats.get(p)) {
                Some(c) => tr("Add subcategory to {{category}}", &[("category", c.name.to_string())]),
                None => t("Category name"),
            };
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_size(px(12.)).text_color(p.text_subdued).child(title))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .child(div().flex_1().child(nav::text_field(Input::new(&self.mods_ui.categories.name_input).small())))
                        .child(nav::button("cat-create").small().primary().label(t("Create")).disabled(name_len < 2).on_click(cx.listener(
                            |this, _: &ClickEvent, window, cx| this.create_category(window, cx),
                        )))
                        .child(nav::button("cat-create-cancel").small().ghost().label(t("Cancel")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.mods_ui.categories.adding = None;
                            cx.notify();
                        }))),
                )
        });

        let tree: AnyElement = if lines.is_empty() {
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .py_8()
                .child(icon("folder-tree").with_size(px(32.)).text_color(p.text_weak))
                .child(div().text_size(px(14.)).text_color(p.text_moderate).child(if filter.trim().is_empty() {
                    t("No categories")
                } else {
                    tr("No categories matching \"{{searchTerm}}\"", &[("searchTerm", filter.trim().to_string())])
                }))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .child(nav::button("cat-empty-create").small().outline().label(t("Create Category")).on_click(cx.listener(
                            |this, _: &ClickEvent, window, cx| this.start_adding_category(None, window, cx),
                        )))
                        .child(nav::button("cat-empty-sync").small().outline().label(t("Sync with Nexus Mods")).disabled(!logged_in || fetching).on_click(
                            cx.listener(|this, _: &ClickEvent, _, _| {
                                let engine = this.engine.clone();
                                this.engine.spawn(async move { engine.fetch_categories(true).await });
                            }),
                        )),
                )
                .into_any_element()
        } else {
            let mut list = div().id("categories-tree").flex_1().min_h_0().overflow_y_scroll().nav_scroll().flex().flex_col();
            for (k, line) in lines.iter().enumerate() {
                let Some(cat) = cats.get(&line.id) else { continue };
                let id = line.id.clone();
                let count = counts.get(&id).copied().unwrap_or(0);
                let descendants = categories::descendants(&cats, &id);
                let sub = descendants.len().saturating_sub(1);
                let nested_mods = nested.get(&id).copied().unwrap_or(0).saturating_sub(count);
                let mut subtitle = if count == 0 { t("Empty") } else { tr("{{ count }} mod(s)", &[("count", count.to_string())]) };
                if sub > 0 {
                    subtitle.push_str(&tr(" ({{ sub }} sub-categories with {{ nested }} mod(s))", &[("sub", sub.to_string()), ("nested", nested_mods.to_string())]));
                }
                let expanded = self.mods_ui.categories.expanded.contains(&id);
                let tip: SharedString = tr("Category ID: {{id}} - Order {{order}}", &[("id", id.to_string()), ("order", cat.order.to_string())]).into();
                let zone = |which: &'static str, drop: Place| {
                    let target = id.clone();
                    div()
                        .id(SharedString::from(format!("cat-drop-{which}-{k}")))
                        .h(px(5.))
                        .w_full()
                        .drag_over::<DraggedCategory>(|s, _, _, _| s.bg(palette().primary))
                        .on_drop(cx.listener(move |this, dragged: &DraggedCategory, _, cx| this.move_category(&dragged.id, &target, drop, cx)))
                };
                let main = if renaming.as_deref() == Some(id.as_str()) {
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .h(px(30.))
                        .child(div().w(px(240.)).child(nav::text_field(Input::new(&self.mods_ui.categories.rename_input).xsmall())))
                        .child(nav::button(SharedString::from(format!("cat-rename-save-{k}"))).xsmall().primary().label(t("Save")).on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| this.save_category_rename(cx),
                        )))
                        .child(nav::button(SharedString::from(format!("cat-rename-cancel-{k}"))).xsmall().ghost().label(t("Cancel")).on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.mods_ui.categories.renaming = None;
                                cx.notify();
                            }),
                        ))
                        .into_any_element()
                } else {
                    let (toggle_id, edit_id, add_id, delete_id, drop_id) = (id.clone(), id.clone(), id.clone(), id.clone(), id.clone());
                    let name = cat.name.clone();
                    div()
                        .id(SharedString::from(format!("cat-row-{k}")))
                        .h(px(30.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .rounded(px(4.))
                        .hover(|s| s.bg(p.surface_mid))
                        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                        .on_drag(DraggedCategory { id: id.clone(), name: cat.name.clone().into() }, |d, _, _, cx| cx.new(|_| d.clone()))
                        .drag_over::<DraggedCategory>(|s, _, _, _| s.bg(palette().tint_mid))
                        .on_drop(cx.listener(move |this, dragged: &DraggedCategory, _, cx| this.move_category(&dragged.id, &drop_id, Place::Inside, cx)))
                        .child(icon("grip-vertical").with_size(px(12.)).text_color(p.text_weak))
                        .child(if line.has_children {
                            icon_button(SharedString::from(format!("cat-toggle-{k}")), if expanded { "chevron-down" } else { "chevron-right" }, 18.)
                                .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    let ex = &mut this.mods_ui.categories.expanded;
                                    if !ex.remove(&toggle_id) {
                                        ex.insert(toggle_id.clone());
                                    }
                                    cx.notify();
                                }))
                                .into_any_element()
                        } else {
                            div().w(px(18.)).into_any_element()
                        })
                        .child(div().text_size(px(13.)).text_color(p.text_strong).child(name.clone()))
                        .child(div().flex_1().min_w_0().truncate().text_size(px(11.)).text_color(p.text_subdued).child(subtitle))
                        .child(
                            icon_button(SharedString::from(format!("cat-edit-{k}")), "pencil", 22.)
                                .tooltip(|window, cx| Tooltip::new(t("Edit")).build(window, cx))
                                .nav().on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    this.mods_ui.categories.renaming = Some(edit_id.clone());
                                    let name = name.clone();
                                    this.mods_ui.categories.rename_input.update(cx, |s, cx| {
                                        s.set_value(name, window, cx);
                                        s.focus(window, cx);
                                    });
                                    cx.notify();
                                })),
                        )
                        .child(
                            icon_button(SharedString::from(format!("cat-sub-{k}")), "folder-plus", 22.)
                                .tooltip(|window, cx| Tooltip::new(t("New Sub-Category")).build(window, cx))
                                .nav().on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.start_adding_category(Some(add_id.clone()), window, cx))),
                        )
                        .child(
                            icon_button(SharedString::from(format!("cat-delete-{k}")), "trash", 22.)
                                .tooltip(|window, cx| Tooltip::new(t("Delete")).build(window, cx))
                                .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    let _ = this.engine.edit_categories(|c| categories::remove(c, &delete_id));
                                    cx.notify();
                                })),
                        )
                        .into_any_element()
                };
                list = list.child(
                    div()
                        .pl(px(line.depth as f32 * 20.))
                        .flex()
                        .flex_col()
                        .child(zone("before", Place::Before))
                        .child(main)
                        .child(zone("after", Place::After)),
                );
            }
            list.into_any_element()
        };

        let dialog = div()
            .id("categories-dialog")
            .w(px(720.))
            .h(px(640.))
            .flex()
            .flex_col()
            .gap_3()
            .p_6()
            .rounded(px(8.))
            .bg(p.panel)
            .border_1()
            .border_color(p.stroke_weak)
            .shadow_xl()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .child(div().flex_1().text_size(px(18.)).font_weight(FontWeight::MEDIUM).child(t("Categories")))
                    .child(icon_button("categories-close", "x", 24.).nav().on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.mods_ui.categories.close();
                        cx.notify();
                    }))),
            )
            .child(toolbar)
            .children(error_box)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_size(px(12.)).text_color(p.text_subdued).child(t("Filter categories")))
                    .child(nav::text_field(Input::new(&self.mods_ui.categories.filter).small().cleanable(true).prefix(icon("search").with_size(px(14.))))),
            )
            .children(add_form)
            .child(div().flex_1().min_h_0().flex().flex_col().child(tree));
        Some(scrim("categories-scrim", dialog).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};

    use vortex_core::categories::{self, Category, CategoryMap};

    use super::{TreeLine, tree_lines};

    fn cats() -> CategoryMap {
        let mut c = CategoryMap::new();
        for (id, name, parent, order) in [("1", "Game", None, 1), ("2", "Armour", Some("1"), 2), ("3", "Heavy", Some("2"), 3), ("4", "Audio", None, 4)] {
            c.insert(id.into(), Category { name: name.into(), parent_category: parent.map(String::from), order });
        }
        c
    }

    fn ids(lines: &[TreeLine]) -> Vec<(&str, usize)> {
        lines.iter().map(|l| (l.id.as_str(), l.depth)).collect()
    }

    #[test]
    fn the_tree_opens_filters_and_hides_empty() {
        let c = cats();
        let ch = categories::children(&c);
        let none = HashMap::new();
        let top: HashSet<String> = ["1".to_string()].into();
        assert_eq!(ids(&tree_lines(&c, &ch, &top, "", &none, true)), [("1", 0), ("2", 1), ("4", 0)]);
        // A match shows with its parents, open.
        assert_eq!(ids(&tree_lines(&c, &ch, &HashSet::new(), "heav", &none, true)), [("1", 0), ("2", 1), ("3", 2)]);
        // Hide Empty: only categories with mods (here or below).
        let nested: HashMap<String, usize> = [("1".to_string(), 1), ("2".to_string(), 1), ("3".to_string(), 1)].into();
        let all: HashSet<String> = ["1".to_string(), "2".to_string()].into();
        assert_eq!(ids(&tree_lines(&c, &ch, &all, "", &nested, false)), [("1", 0), ("2", 1), ("3", 2)]);
    }
}
