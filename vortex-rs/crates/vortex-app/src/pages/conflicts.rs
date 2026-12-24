//! File conflicts and mod rules, ported from upstream's
//! `mod-dependency-manager` views: the conflict editor (`ConflictEditor.tsx`),
//! the file override editor (`OverrideEditor.tsx`), the rule editor
//! (`Editor.tsx`), the cycles dialog (`showCycles`, with a rule list in place
//! of `ConflictGraph`), the "Unresolved Conflict" check before a launch
//! (`unsolvedConflictsCheck.ts`), the unresolved conflicts notice, and the
//! Mods page's dependencies column (`DependencyIcon.tsx`).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;
use std::sync::Arc;

use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::conflicts::{self, Conflicts, ProviderChoice, RuleEdit, SharedFile};
use vortex_core::engine::Level;
use vortex_core::state::{ModEntry, RuleKind};

use crate::app::MainView;
use crate::i18n::{t, tr};
use crate::nav::{self, Nav as _};
use crate::pages::collection_dialogs::{footer, modal, scrim, text};
use crate::theme::palette;
use crate::widgets::icon;

const ROW_H: f32 = 34.;

/// The open conflict and rule dialogs.
#[derive(Default)]
pub struct ConflictsUi {
    pub editor: Option<ConflictEditor>,
    pub overrides: Option<OverrideEditor>,
    pub rule_editor: Option<RuleEditor>,
    /// The cycles dialog: `Some(None)` lists the cycles, `Some(Some(i))`
    /// shows the rules of cycle `i`.
    pub cycles: Option<Option<usize>>,
    /// "Unresolved file conflicts": which mods conflict with which.
    pub unresolved: bool,
    /// "Unresolved Conflict", shown instead of starting the game or a tool.
    pub launch_check: bool,
    /// A question asked over the conflict editor.
    pub confirm: Option<Confirm>,
    /// "External Changes", which a deployment waits for.
    pub external: Option<crate::pages::external_changes::ExternalDialog>,
}

impl ConflictsUi {
    /// Escape: closes everything but the external changes dialog, which a
    /// deployment waits for (it has its own Cancel).
    pub fn close_all(&mut self) {
        let external = self.external.take();
        *self = Self { external, ..Self::default() };
    }
}

/// The conflict editor's confirmations (upstream's "Confirm" dialogs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Confirm {
    ClearRules,
    UseSuggestions,
    /// "Before All" / "After All" on rows that all have rules already.
    GroupRule { group: usize, kind: RuleKind, rows: Vec<usize> },
    /// Remove the other mod's rule on this one (the lock button).
    Unlock { group: usize, row: usize },
}

/// One mod's conflicts in the editor.
pub struct Group {
    mod_id: String,
    name: String,
    rows: Vec<Row>,
}

/// A conflict with another mod and the rule chosen for it.
pub struct Row {
    other: String,
    other_name: String,
    other_version: String,
    files: Vec<u32>,
    suggestion: Option<RuleKind>,
    /// The rule this mod has on the other one now.
    original: Option<RuleKind>,
    chosen: Option<RuleKind>,
    /// The rule the other mod has on this one now.
    reverse_saved: Option<RuleKind>,
}

/// The conflict editor (upstream `ConflictEditor`).
pub struct ConflictEditor {
    title: String,
    conflicts: Arc<Conflicts>,
    groups: Vec<Group>,
    index: HashMap<String, usize>,
    hide_resolved: bool,
    /// "Clear Rules" was confirmed: the mods' file overrides go on save.
    clear_overrides: bool,
    /// Rules of mods outside the editor on mods in it, unlocked: removed on save.
    unlocked: BTreeSet<(String, String)>,
    /// The row whose file list is open.
    files_of: Option<(usize, usize)>,
    /// What the list shows: a group header (`None`) or a row.
    items: Vec<(usize, Option<usize>)>,
    scroll: UniformListScrollHandle,
}

impl ConflictEditor {
    pub fn new(conflicts: Arc<Conflicts>, mods: &BTreeMap<String, ModEntry>, ids: &[String]) -> Self {
        let mut groups: Vec<Group> = ids
            .iter()
            .filter_map(|id| {
                let m = mods.get(id)?;
                let mut rows: Vec<Row> = conflicts
                    .of(id)
                    .iter()
                    .filter_map(|c| {
                        let o = mods.get(&c.other)?;
                        let original = conflicts::order_rule(m, &c.other);
                        Some(Row {
                            other: c.other.clone(),
                            other_name: o.name.clone(),
                            other_version: o.version.clone().unwrap_or_default(),
                            files: c.files.clone(),
                            suggestion: c.suggestion,
                            original,
                            chosen: original,
                            reverse_saved: conflicts::order_rule(o, id),
                        })
                    })
                    .collect();
                rows.sort_by_cached_key(|r| r.other_name.to_lowercase());
                (!rows.is_empty()).then(|| Group { mod_id: id.clone(), name: m.name.clone(), rows })
            })
            .collect();
        groups.sort_by_cached_key(|g| g.name.to_lowercase());
        let title = match ids {
            [one] => mods.get(one).map(|m| m.name.clone()).unwrap_or_default(),
            [] => String::new(),
            _ => t("Multiple"),
        };
        let index = groups.iter().enumerate().map(|(i, g)| (g.mod_id.clone(), i)).collect();
        let mut editor = Self {
            title,
            conflicts,
            groups,
            index,
            hide_resolved: false,
            clear_overrides: false,
            unlocked: BTreeSet::new(),
            files_of: None,
            items: Vec::new(),
            scroll: UniformListScrollHandle::new(),
        };
        editor.rebuild();
        editor
    }

    /// The rule the other mod has on this row's mod, as this mod sees it
    /// ("after" for the other's "before"), when this row has none itself.
    fn reverse(&self, gi: usize, ri: usize) -> Option<RuleKind> {
        let g = &self.groups[gi];
        let r = &g.rows[ri];
        if r.chosen.is_some() {
            return None;
        }
        if let Some(&oi) = self.index.get(&r.other) {
            // Both mods are in the editor: the other's unsaved choice counts.
            let k = self.groups[oi].rows.iter().find(|x| x.other == g.mod_id)?.chosen?;
            return matches!(k, RuleKind::Before | RuleKind::After).then(|| conflicts::invert(k));
        }
        if self.unlocked.contains(&(r.other.clone(), g.mod_id.clone())) {
            return None;
        }
        r.reverse_saved.map(conflicts::invert)
    }

    fn resolved(&self, gi: usize, ri: usize) -> bool {
        self.groups[gi].rows[ri].chosen.is_some() || self.reverse(gi, ri).is_some()
    }

    fn visible_rows(&self, gi: usize) -> Vec<usize> {
        (0..self.groups[gi].rows.len()).filter(|&ri| !self.hide_resolved || !self.resolved(gi, ri)).collect()
    }

    fn rebuild(&mut self) {
        let mut items = Vec::new();
        for gi in 0..self.groups.len() {
            let rows = self.visible_rows(gi);
            if rows.is_empty() {
                continue;
            }
            items.push((gi, None));
            items.extend(rows.into_iter().map(|ri| (gi, Some(ri))));
        }
        self.items = items;
    }

    fn mod_ids(&self) -> Vec<String> {
        self.groups.iter().map(|g| g.mod_id.clone()).collect()
    }

    /// The rule changes to save (upstream `buildRuleActions`).
    fn edits(&self, only: Option<usize>) -> Vec<RuleEdit> {
        let mut out = Vec::new();
        for (gi, g) in self.groups.iter().enumerate() {
            if only.is_some_and(|o| o != gi) {
                continue;
            }
            for r in g.rows.iter().filter(|r| r.chosen != r.original) {
                out.push(RuleEdit { mod_id: g.mod_id.clone(), other: r.other.clone(), kind: r.chosen });
            }
        }
        if only.is_none() {
            out.extend(self.unlocked.iter().map(|(owner, target)| RuleEdit { mod_id: owner.clone(), other: target.clone(), kind: None }));
        }
        out
    }

    /// "Use Suggestions": the rule the file times suggest wherever there is
    /// one, unless the other mod got the same rule the other way already.
    fn use_suggestions(&mut self) {
        for gi in 0..self.groups.len() {
            for ri in 0..self.groups[gi].rows.len() {
                let (mod_id, other, suggestion, original) = {
                    let r = &self.groups[gi].rows[ri];
                    (self.groups[gi].mod_id.clone(), r.other.clone(), r.suggestion, r.original)
                };
                let reverse_set = self
                    .index
                    .get(&other)
                    .filter(|&&oi| oi < gi)
                    .and_then(|&oi| self.groups[oi].rows.iter().find(|x| x.other == mod_id))
                    .and_then(|x| x.chosen);
                self.groups[gi].rows[ri].chosen = match suggestion {
                    Some(s) if reverse_set == Some(conflicts::invert(s)) => None,
                    Some(s) => Some(s),
                    None => original,
                };
            }
        }
        self.rebuild();
    }

    fn clear_rules(&mut self) {
        for g in &mut self.groups {
            for r in &mut g.rows {
                r.chosen = None;
            }
        }
        self.clear_overrides = true;
        self.rebuild();
    }

    /// "Before All" / "After All": the rows without a rule either way, or
    /// all shown rows when every one has a rule (then it asks first).
    fn group_rule_rows(&self, gi: usize) -> (Vec<usize>, bool) {
        let shown = self.visible_rows(gi);
        let unassigned: Vec<usize> = shown.iter().copied().filter(|&ri| !self.resolved(gi, ri)).collect();
        if unassigned.is_empty() { (shown, true) } else { (unassigned, false) }
    }

    fn apply_group_rule(&mut self, gi: usize, kind: RuleKind, rows: &[usize]) {
        let this = self.groups[gi].mod_id.clone();
        for &ri in rows {
            let other = self.groups[gi].rows[ri].other.clone();
            self.drop_reverse(gi, ri, &this, &other);
            self.groups[gi].rows[ri].chosen = Some(kind);
        }
        self.rebuild();
    }

    /// Remove the other mod's rule on this one (in the editor, or on save).
    fn drop_reverse(&mut self, gi: usize, ri: usize, this: &str, other: &str) {
        if let Some(&oi) = self.index.get(other) {
            if let Some(x) = self.groups[oi].rows.iter_mut().find(|x| x.other == this) {
                x.chosen = None;
            }
        } else if self.groups[gi].rows[ri].reverse_saved.is_some() {
            self.unlocked.insert((other.to_string(), this.to_string()));
        }
    }
}

/// The override editor (upstream `OverrideEditor`): which mod provides each
/// file the selected mod shares with others.
pub struct OverrideEditor {
    title: String,
    unresolved: bool,
    rows: Vec<OverrideRow>,
    names: HashMap<String, String>,
    scroll: UniformListScrollHandle,
}

struct OverrideRow {
    file: SharedFile,
    /// What the load order alone picks.
    default: String,
    /// What deploys it now.
    current: String,
    chosen: String,
}

/// The rule editor (upstream `Editor.tsx`, opened from the mod details
/// instead of by dragging one mod onto another).
pub struct RuleEditor {
    mod_id: String,
    mod_name: String,
    kind: RuleKind,
    target: Option<String>,
    search: Entity<InputState>,
    /// The mods the search matches: id, name.
    rows: Vec<(String, String)>,
    scroll: UniformListScrollHandle,
    _watch: Subscription,
}

/// Upstream's names for rule types, as the rules list shows them.
pub fn rule_label(kind: RuleKind) -> &'static str {
    match kind {
        RuleKind::Before => "Loads before",
        RuleKind::After => "Loads after",
        RuleKind::Requires => "Requires",
        RuleKind::Recommends => "Recommends",
        RuleKind::Conflicts => "Conflicts with",
        RuleKind::Provides => "Provides",
    }
}

/// The rule editor's choices (upstream `Editor.tsx`'s select).
const EDITOR_KINDS: [(RuleKind, &str); 4] = [
    (RuleKind::Before, "Must deploy before"),
    (RuleKind::After, "Must deploy after"),
    (RuleKind::Requires, "Requires"),
    (RuleKind::Conflicts, "Conflicts with / Can't be deployed together with"),
];

/// A small toggle in a row of choices.
fn chip(id: impl Into<ElementId>, label: impl Into<SharedString>, active: bool, enabled: bool) -> Stateful<Div> {
    let p = palette();
    div()
        .id(id)
        .flex_none()
        .px_2()
        .py(px(3.))
        .rounded(px(4.))
        .border_1()
        .text_size(px(12.))
        .whitespace_nowrap()
        .border_color(if active { p.primary } else { p.stroke_subdued })
        .text_color(if active { p.text_strong } else if enabled { p.text_moderate } else { p.text_disabled })
        .when(active, |d| d.bg(p.tint_mid))
        .when(enabled, |d| d.cursor_pointer().hover(|s| s.bg(p.surface_mid)))
        .child(label.into())
}

fn link(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    let p = palette();
    div()
        .id(id)
        .flex_none()
        .text_size(px(12.))
        .text_color(p.primary)
        .cursor_pointer()
        .hover(|s| s.text_color(p.primary_hover))
        .child(label.into())
}

impl MainView {
    /// Whether any conflict between enabled mods has no rule.
    pub fn has_unresolved_conflicts(&self) -> bool {
        let s = self.engine.snapshot();
        s.conflicts.as_ref().is_some_and(|c| c.unresolved_pairs(&s.game_state.mods) > 0)
    }

    /// Open the conflict editor on these mods.
    pub fn open_conflict_editor(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        let s = self.engine.snapshot();
        let Some(conflicts) = s.conflicts.clone() else {
            drop(s);
            self.engine.notify(Level::Info, t("Conflicts haven't been calculated yet, please wait a moment"));
            return;
        };
        self.conflicts_ui.editor = Some(ConflictEditor::new(conflicts, &s.game_state.mods, &ids));
        cx.notify();
    }

    /// "Manage Rules" (`show_all`) and the notice's "Show": the editor on
    /// every mod with conflicts, or on those with unresolved ones
    /// (upstream `showUnsolvedConflictsDialog`).
    pub fn show_unresolved_conflicts(&mut self, show_all: bool, cx: &mut Context<Self>) {
        let ids = {
            let s = self.engine.snapshot();
            match s.conflicts.as_ref() {
                None => None,
                Some(c) if show_all => Some(c.by_mod.keys().cloned().collect::<Vec<_>>()),
                Some(c) => Some(c.unresolved_mods(&s.game_state.mods)),
            }
        };
        match ids {
            None => self.engine.notify(Level::Info, t("Conflicts haven't been calculated yet, please wait a moment")),
            Some(ids) if !ids.is_empty() || show_all => self.open_conflict_editor(ids, cx),
            Some(_) => {}
        }
    }

    pub fn open_override_editor(&mut self, mod_id: &str, cx: &mut Context<Self>) {
        let s = self.engine.snapshot();
        let mods = &s.game_state.mods;
        let Some(m) = mods.get(mod_id) else { return };
        let Some(conflicts) = s.conflicts.clone() else {
            drop(s);
            self.engine.notify(Level::Info, t("Conflicts haven't been calculated yet, please wait a moment"));
            return;
        };
        let order = conflicts::order_index(mods);
        let mut rows: Vec<OverrideRow> = conflicts
            .files_of(mod_id)
            .into_iter()
            .filter_map(|i| {
                let file = conflicts.files.get(i as usize)?.clone();
                let default = conflicts::default_provider(&file, &order)?.to_string();
                let current = conflicts::provider(&file, mods, &order)?.to_string();
                Some(OverrideRow { chosen: current.clone(), file, default, current })
            })
            .collect();
        if rows.is_empty() {
            drop(s);
            self.engine.notify(Level::Info, t("No file conflicts"));
            return;
        }
        rows.sort_by_cached_key(|r| r.file.path.to_lowercase());
        let names = rows
            .iter()
            .flat_map(|r| r.file.providers.iter().map(|(id, _)| id))
            .filter_map(|id| mods.get(id).map(|m| (id.clone(), m.name.clone())))
            .collect();
        let unresolved = !conflicts.unresolved_of(mod_id, mods).is_empty();
        let title = m.name.clone();
        drop(s);
        self.conflicts_ui.overrides =
            Some(OverrideEditor { title, unresolved, rows, names, scroll: UniformListScrollHandle::new() });
        cx.notify();
    }

    pub fn open_rule_editor(&mut self, mod_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.engine.snapshot().game_state.mods.get(mod_id).map(|m| m.name.clone()) else { return };
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(t("Search mods")));
        let watch = cx.observe(&search, |_, _, cx| cx.notify());
        self.conflicts_ui.rule_editor = Some(RuleEditor {
            mod_id: mod_id.to_string(),
            mod_name: name,
            kind: RuleKind::After,
            target: None,
            search,
            rows: Vec::new(),
            scroll: UniformListScrollHandle::new(),
            _watch: watch,
        });
        cx.notify();
    }

    /// The dialogs of this module, topmost last.
    pub fn render_conflict_dialogs(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = Vec::new();
        if self.conflicts_ui.editor.is_some() {
            out.push(self.render_conflict_editor(cx));
            if self.conflicts_ui.editor.as_ref().is_some_and(|e| e.files_of.is_some()) {
                out.push(self.render_conflict_files(cx));
            }
        }
        if self.conflicts_ui.overrides.is_some() {
            out.push(self.render_override_editor(cx));
        }
        if self.conflicts_ui.rule_editor.is_some() {
            out.push(self.render_rule_editor(cx));
        }
        if self.conflicts_ui.cycles.is_some() {
            out.push(self.render_cycles(cx));
        }
        if self.conflicts_ui.unresolved {
            out.push(self.render_unresolved(cx));
        }
        if self.conflicts_ui.launch_check {
            out.push(self.render_launch_check(cx));
        }
        if self.conflicts_ui.confirm.is_some() {
            out.push(self.render_conflict_confirm(cx));
        }
        out
    }

    // ----- conflict editor ----------------------------------------------------

    fn render_conflict_editor(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let loading = self.engine.snapshot().conflicts.is_none();
        let Some(ed) = self.conflicts_ui.editor.as_ref() else { return div().into_any_element() };
        let has = !ed.groups.is_empty();
        let hide = ed.hide_resolved;
        let filtered = has && ed.items.is_empty();
        let count = ed.items.len();
        let body: AnyElement = if loading {
            text(&p, t("Conflicts haven't been calculated yet")).into_any_element()
        } else if !has {
            div()
                .h(px(160.))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .text_color(p.text_subdued)
                .child(icon("zap").with_size(px(32.)))
                .child(t("You have no file conflicts. Wow!"))
                .into_any_element()
        } else if filtered {
            div()
                .h(px(160.))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_1()
                .child(div().text_color(p.text_moderate).child(t("Filters are applied")))
                .child(div().text_size(px(12.)).text_color(p.text_subdued).child(t("Please remove applied filters to view all conflicts")))
                .into_any_element()
        } else {
            div()
                .h(px((count as f32 * ROW_H).clamp(ROW_H * 3., 460.)))
                .child(
                    nav::list(uniform_list("conflict-rows", count, cx.processor(|this, range: Range<usize>, _window, cx| this.render_conflict_rows(range, cx)))
                        .track_scroll(&ed.scroll)
                        .size_full()),
                )
                .into_any_element()
        };
        let dialog = modal("conflict-editor", 1040., ed.title.clone())
            .child(body)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(
                        nav::button("ce-clear")
                            .ghost()
                            .label(t("Clear Rules"))
                            .disabled(!has || hide)
                            .when(hide, |b| b.tooltip(t("Unavailable when filters are applied")))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.conflicts_ui.confirm = Some(Confirm::ClearRules);
                                cx.notify();
                            })),
                    )
                    .child(
                        nav::button("ce-suggest")
                            .ghost()
                            .label(t("Use Suggestions"))
                            .disabled(!has || hide)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.conflicts_ui.confirm = Some(Confirm::UseSuggestions);
                                cx.notify();
                            })),
                    )
                    .child(
                        nav::button("ce-hide")
                            .ghost()
                            .label(if hide { t("Show Resolved") } else { t("Hide Resolved") })
                            .disabled(!has)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                if let Some(ed) = this.conflicts_ui.editor.as_mut() {
                                    ed.hide_resolved = !ed.hide_resolved;
                                    ed.rebuild();
                                }
                                cx.notify();
                            })),
                    )
                    .child(div().flex_1())
                    .child(nav::button("ce-cancel").ghost().label(t("Cancel")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.conflicts_ui.editor = None;
                        cx.notify();
                    })))
                    .child(nav::button("ce-save").primary().label(t("Save")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        if let Some(ed) = this.conflicts_ui.editor.take() {
                            if ed.clear_overrides {
                                this.engine.clear_file_overrides(&ed.mod_ids());
                            }
                            let edits = ed.edits(None);
                            if !edits.is_empty() {
                                this.engine.set_conflict_rules(edits);
                            }
                        }
                        cx.notify();
                    }))),
            );
        scrim("conflict-editor-scrim", dialog).into_any_element()
    }

    fn render_conflict_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = palette();
        let Some(ed) = self.conflicts_ui.editor.as_ref() else { return Vec::new() };
        let mut out = Vec::with_capacity(range.len());
        for ix in range {
            let Some(&(gi, ri)) = ed.items.get(ix) else { continue };
            let g = &ed.groups[gi];
            let Some(ri) = ri else {
                // Group header: the mod, "Before All | After All".
                let all = |kind: RuleKind| {
                    move |this: &mut MainView, _: &ClickEvent, _: &mut Window, cx: &mut Context<MainView>| {
                        let Some(ed) = this.conflicts_ui.editor.as_mut() else { return };
                        let (rows, ask) = ed.group_rule_rows(gi);
                        if ask {
                            this.conflicts_ui.confirm = Some(Confirm::GroupRule { group: gi, kind, rows });
                        } else {
                            ed.apply_group_rule(gi, kind, &rows);
                        }
                        cx.notify();
                    }
                };
                out.push(
                    div()
                        .id(("ce-item", ix))
                        .h(px(ROW_H))
                        .flex()
                        .flex_row()
                        .items_end()
                        .gap_3()
                        .pb_1()
                        .border_b_1()
                        .border_color(p.stroke_weak)
                        .child(div().text_size(px(14.)).font_weight(FontWeight::MEDIUM).truncate().child(g.name.clone()))
                        .child(link(("ce-before-all", ix), t("Before All")).nav().on_click(cx.listener(all(RuleKind::Before))))
                        .child(div().text_size(px(12.)).text_color(p.text_subdued).child("|"))
                        .child(link(("ce-after-all", ix), t("After All")).nav().on_click(cx.listener(all(RuleKind::After))))
                        .into_any_element(),
                );
                continue;
            };
            let r = &g.rows[ri];
            let reverse = ed.reverse(gi, ri);
            let shown = r.chosen.or(reverse);
            let locked = reverse.is_some();
            let suggested = |k: RuleKind, label: &str| if r.suggestion == Some(k) { tr("{{label}} (suggested)", &[("label", t(label))]) } else { t(label) };
            let choices: [(Option<RuleKind>, String); 4] = [
                (None, "???".to_string()),
                (Some(RuleKind::Before), suggested(RuleKind::Before, "before")),
                (Some(RuleKind::After), suggested(RuleKind::After, "after")),
                (Some(RuleKind::Conflicts), t("never together with")),
            ];
            let n_files = r.files.len();
            out.push(
                div()
                    .id(("ce-item", ix))
                    .h(px(ROW_H))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .text_size(px(12.))
                    .hover(|s| s.bg(p.tint_low))
                    .child(div().w(px(32.)).flex_none().text_color(p.text_subdued).child(t("Load")))
                    .child(div().w(px(200.)).flex_none().truncate().child(g.name.clone()))
                    .child(div().flex().flex_row().gap_1().flex_none().children(choices.into_iter().enumerate().map(|(ci, (kind, label))| {
                        chip(SharedString::from(format!("ce-choice-{ix}-{ci}")), label, shown == kind, !locked).when(!locked, |d| {
                            d.nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                if let Some(ed) = this.conflicts_ui.editor.as_mut() {
                                    ed.groups[gi].rows[ri].chosen = kind;
                                    ed.rebuild();
                                }
                                cx.notify();
                            }))
                        })
                    })))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(if r.other_version.is_empty() { r.other_name.clone() } else { format!("{} ({})", r.other_name, r.other_version) }),
                    )
                    .child(link(("ce-files", ix), tr("{{ count }} conflicting file", &[("count", n_files.to_string())])).nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(ed) = this.conflicts_ui.editor.as_mut() {
                            ed.files_of = Some((gi, ri));
                        }
                        cx.notify();
                    })))
                    .child(div().w(px(24.)).flex_none().when(locked, |d| {
                        let tip = tr("{{ otherMod }} has a rule referencing {{ thisMod }}", &[("otherMod", r.other_name.to_string()), ("thisMod", g.name.to_string())]);
                        d.child(
                            crate::widgets::icon_button(("ce-lock", ix), "lock", 22.)
                                .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx))
                                .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.conflicts_ui.confirm = Some(Confirm::Unlock { group: gi, row: ri });
                                    cx.notify();
                                })),
                        )
                    }))
                    .into_any_element(),
            );
        }
        out
    }

    /// The files two mods both deploy, and "Edit individual files".
    fn render_conflict_files(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let Some(ed) = self.conflicts_ui.editor.as_ref() else { return div().into_any_element() };
        let Some((gi, ri)) = ed.files_of else { return div().into_any_element() };
        let g = &ed.groups[gi];
        let r = &g.rows[ri];
        let mut files: Vec<String> = r.files.iter().filter_map(|&i| ed.conflicts.files.get(i as usize).map(|f| f.path.clone())).collect();
        files.sort();
        let mod_id = g.mod_id.clone();
        let dialog = modal("conflict-files", 640., tr("{{first}} and {{second}}", &[("first", g.name.to_string()), ("second", r.other_name.to_string())]))
            .child(
                div()
                    .id("conflict-files-list")
                    .max_h(px(360.))
                    .overflow_y_scroll().nav_scroll()
                    .flex()
                    .flex_col()
                    .text_size(px(12.))
                    .text_color(p.text_moderate)
                    .children(files.into_iter().take(2000).map(|f| div().child(f))),
            )
            .child(
                footer()
                    .child(nav::button("cf-overrides").ghost().label(t("Edit individual files")).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        // The override editor works from saved rules: save
                        // this mod's first (upstream does the same).
                        if let Some(ed) = this.conflicts_ui.editor.as_mut() {
                            ed.files_of = None;
                            let edits = ed.edits(Some(gi));
                            for e in &edits {
                                if let Some(r) = ed.groups[gi].rows.iter_mut().find(|r| r.other == e.other) {
                                    r.original = e.kind;
                                }
                            }
                            if !edits.is_empty() {
                                this.engine.set_conflict_rules(edits);
                            }
                        }
                        this.open_override_editor(&mod_id, cx);
                        cx.notify();
                    })))
                    .child(nav::button("cf-close").primary().label(t("Close")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        if let Some(ed) = this.conflicts_ui.editor.as_mut() {
                            ed.files_of = None;
                        }
                        cx.notify();
                    }))),
            );
        scrim("conflict-files-scrim", dialog).into_any_element()
    }

    fn render_conflict_confirm(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let Some(confirm) = self.conflicts_ui.confirm.clone() else { return div().into_any_element() };
        let (body, action): (String, &str) = match &confirm {
            Confirm::ClearRules => (
                t("This change will only be applied once you choose to \"Save\" the change in the main dialogue window. \
                 Please be aware that once saved, this action cannot be undone and the mod rules and file overrides will have to be set again."),
                "Clear Rules",
            ),
            Confirm::UseSuggestions => (
                t("Vortex can set some of the rules automatically based on the last modified date. Mods with newer files will be loaded \
                 after mods with older files, effectively overriding older mods. While this is a quick way to resolve mod conflicts \
                 with generally decent results, it is no guarantee for a working mod load order.\n\n\
                 Please note: Vortex will be unable to suggest rules for mods with files that are both older than some and newer \
                 than others from a conflicting mod.\n\n\
                 Loading mods in the incorrect order can lead to in-game errors such as:\n\
                 • Mods not having an effect on the game\n• Incorrect textures or models showing up\n• The game crashing\n\n\
                 If you find that your mods don't work correctly you can always come here and change their order."),
                "Use Suggested",
            ),
            Confirm::GroupRule { group, rows, .. } => {
                let names: Vec<String> = self
                    .conflicts_ui
                    .editor
                    .as_ref()
                    .map(|ed| {
                        let g = &ed.groups[*group];
                        std::iter::once(g.name.clone()).chain(rows.iter().map(|&ri| g.rows[ri].other_name.clone())).collect()
                    })
                    .unwrap_or_default();
                (
                    tr("You are about to apply a group rule (before/after all), to the following mods:\n\n{{mods}}", &[("mods", names.join("\n"))]),
                    "Apply Rule",
                )
            }
            Confirm::Unlock { .. } => (t("This will remove the existing rule so you can set a new one on this mod."), "Remove Rule"),
        };
        let dialog = modal("conflict-confirm", 520., t("Confirm"))
            .child(div().id("conflict-confirm-body").max_h(px(360.)).overflow_y_scroll().nav_scroll().child(text(&p, body)))
            .child(
                footer()
                    .child(nav::button("cc-cancel").ghost().label(t("Cancel")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.conflicts_ui.confirm = None;
                        cx.notify();
                    })))
                    .child(nav::button("cc-ok").primary().label(t(action)).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.conflicts_ui.confirm = None;
                        if let Some(ed) = this.conflicts_ui.editor.as_mut() {
                            match &confirm {
                                Confirm::ClearRules => ed.clear_rules(),
                                Confirm::UseSuggestions => ed.use_suggestions(),
                                Confirm::GroupRule { group, kind, rows } => ed.apply_group_rule(*group, *kind, rows),
                                Confirm::Unlock { group, row } => {
                                    let this_id = ed.groups[*group].mod_id.clone();
                                    let other = ed.groups[*group].rows[*row].other.clone();
                                    ed.drop_reverse(*group, *row, &this_id, &other);
                                    ed.rebuild();
                                }
                            }
                        }
                        cx.notify();
                    }))),
            );
        scrim("conflict-confirm-scrim", dialog).into_any_element()
    }

    // ----- override editor ----------------------------------------------------

    fn render_override_editor(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let Some(ed) = self.conflicts_ui.overrides.as_ref() else { return div().into_any_element() };
        let count = ed.rows.len();
        let dialog = modal("override-editor", 960., ed.title.clone())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .text_size(px(13.))
                    .text_color(p.text_moderate)
                    .child(t("Use this dialog to select which mod should provide a file."))
                    .child(t("The mod marked as \"Default\" is the one that will provide the file based on current mod rules, if you make no change."))
                    .child(t("Please try to minimize the number of overrides you set up here. Use mod rules to order entire mods."))
                    .child(div().text_color(p.text_subdued).child(t("This lists only the files in the selected mod that aren't exclusive to it."))),
            )
            .when(ed.unresolved, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .p_2()
                        .rounded(px(4.))
                        .bg(p.surface_low)
                        .text_size(px(13.))
                        .text_color(p.warning)
                        .child(icon("triangle-alert").with_size(px(16.)))
                        .child(
                            t("This mod has unresolved conflicts. Please create mod rules to establish a default load order and only use this screen to make exceptions."),
                        ),
                )
            })
            .child(
                div().h(px((count as f32 * ROW_H).clamp(ROW_H * 2., 420.))).child(
                    nav::list(uniform_list("override-rows", count, cx.processor(|this, range: Range<usize>, _window, cx| this.render_override_rows(range, cx)))
                        .track_scroll(&ed.scroll)
                        .size_full()),
                ),
            )
            .child(
                footer()
                    .child(nav::button("oe-cancel").ghost().label(t("Cancel")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.conflicts_ui.overrides = None;
                        cx.notify();
                    })))
                    .child(nav::button("oe-save").primary().label(t("Save")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        if let Some(ed) = this.conflicts_ui.overrides.take() {
                            let choices: Vec<ProviderChoice> = ed
                                .rows
                                .into_iter()
                                .filter(|r| r.chosen != r.current)
                                .map(|r| ProviderChoice { file: r.file, chosen: r.chosen })
                                .collect();
                            if !choices.is_empty() {
                                this.engine.set_file_providers(choices);
                            }
                        }
                        cx.notify();
                    }))),
            );
        scrim("override-editor-scrim", dialog).into_any_element()
    }

    fn render_override_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = palette();
        let Some(ed) = self.conflicts_ui.overrides.as_ref() else { return Vec::new() };
        let mut out = Vec::with_capacity(range.len());
        for ix in range {
            let Some(r) = ed.rows.get(ix) else { continue };
            let changed = r.chosen != r.current;
            out.push(
                div()
                    .id(("oe-row", ix))
                    .h(px(ROW_H))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .text_size(px(12.))
                    .hover(|s| s.bg(p.tint_low))
                    .child(div().flex_1().min_w_0().truncate().when(changed, |d| d.text_color(p.primary)).child(r.file.path.clone()))
                    // Upstream's "Preview" (`file_preview`): the mods' versions of the file.
                    .child(nav::button(("oe-preview", ix)).ghost().xsmall().label(t("Preview")).on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
                        this.preview_override_file(ix);
                    })))
                    .child(div().flex().flex_row().gap_1().flex_none().max_w(px(560.)).overflow_hidden().children(r.file.providers.iter().enumerate().map(
                        |(pi, (id, _))| {
                            let name = ed.names.get(id).cloned().unwrap_or_else(|| id.clone());
                            let label = if *id == r.default { tr("{{name}} (Default)", &[("name", name.to_string())]) } else { name };
                            let id = id.clone();
                            chip(SharedString::from(format!("oe-choice-{ix}-{pi}")), label, r.chosen == id, true).max_w(px(260.)).truncate().nav().on_click(cx.listener(
                                move |this, _: &ClickEvent, _, cx| {
                                    if let Some(ed) = this.conflicts_ui.overrides.as_mut()
                                        && let Some(r) = ed.rows.get_mut(ix)
                                    {
                                        r.chosen = id.clone();
                                    }
                                    cx.notify();
                                },
                            ))
                        },
                    )))
                    .into_any_element(),
            );
        }
        out
    }

    /// "Preview" in the override editor: each providing mod's version of the file.
    fn preview_override_file(&mut self, ix: usize) {
        let Some(ed) = self.conflicts_ui.overrides.as_ref() else { return };
        let Some(r) = ed.rows.get(ix) else { return };
        let Some(game) = self.engine.game() else { return };
        let staging = self.engine.paths.staging(game.id());
        let files = r
            .file
            .providers
            .iter()
            .map(|(id, rel)| vortex_core::file_preview::PreviewFile {
                label: ed.names.get(id).cloned().unwrap_or_else(|| id.clone()),
                path: staging.join(id).join(rel),
            })
            .collect();
        self.engine.preview_files(files);
    }

    // ----- rule editor --------------------------------------------------------

    fn render_rule_editor(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        // The mods the search matches.
        {
            let Some(ed) = self.conflicts_ui.rule_editor.as_mut() else { return div().into_any_element() };
            let needle = ed.search.read(cx).value().to_lowercase();
            let s = self.engine.snapshot();
            let mut rows: Vec<(String, String)> = s
                .game_state
                .mods
                .values()
                .filter(|m| m.id != ed.mod_id && m.mod_type != "collection")
                .filter(|m| needle.is_empty() || m.name.to_lowercase().contains(&needle))
                .map(|m| (m.id.clone(), m.name.clone()))
                .collect();
            rows.sort_by_cached_key(|(_, n)| n.to_lowercase());
            ed.rows = rows;
        }
        let Some(ed) = self.conflicts_ui.rule_editor.as_ref() else { return div().into_any_element() };
        let count = ed.rows.len();
        let target_name = ed.target.as_ref().and_then(|t| self.engine.snapshot().game_state.mods.get(t).map(|m| m.name.clone()));
        let can_save = ed.target.is_some();
        let dialog = modal("rule-editor", 640., t("Add Rule"))
            .child(div().text_size(px(14.)).font_weight(FontWeight::MEDIUM).child(ed.mod_name.clone()))
            .child(div().flex().flex_row().flex_wrap().gap_1().children(EDITOR_KINDS.iter().enumerate().map(|(i, (kind, label))| {
                let kind = *kind;
                chip(("re-kind", i), t(label), ed.kind == kind, true).nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if let Some(ed) = this.conflicts_ui.rule_editor.as_mut() {
                        ed.kind = kind;
                    }
                    cx.notify();
                }))
            })))
            .child(
                div()
                    .text_size(px(14.))
                    .text_color(if target_name.is_some() { p.text_strong } else { p.text_subdued })
                    .child(target_name.unwrap_or_else(|| t("Pick a mod below"))),
            )
            .child(nav::text_field(Input::new(&ed.search).small().cleanable(true)))
            .child(
                div().h(px(260.)).border_1().border_color(p.stroke_weak).rounded(px(4.)).child(
                    nav::list(uniform_list("rule-targets", count, cx.processor(|this, range: Range<usize>, _window, cx| this.render_rule_targets(range, cx)))
                        .track_scroll(&ed.scroll)
                        .size_full()),
                ),
            )
            .child(
                footer()
                    .child(nav::button("re-cancel").ghost().label(t("Cancel")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.conflicts_ui.rule_editor = None;
                        cx.notify();
                    })))
                    .child(nav::button("re-save").primary().label(t("Save")).disabled(!can_save).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        if let Some(ed) = this.conflicts_ui.rule_editor.take()
                            && let Some(target) = ed.target
                        {
                            this.engine.add_mod_rule(&ed.mod_id, ed.kind, &target);
                        }
                        cx.notify();
                    }))),
            );
        scrim("rule-editor-scrim", dialog).into_any_element()
    }

    fn render_rule_targets(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = palette();
        let Some(ed) = self.conflicts_ui.rule_editor.as_ref() else { return Vec::new() };
        range
            .filter_map(|ix| {
                let (id, name) = ed.rows.get(ix)?.clone();
                let selected = ed.target.as_deref() == Some(id.as_str());
                Some(
                    div()
                        .id(("re-target", ix))
                        .w_full()
                        .h(px(28.))
                        .px_2()
                        .flex()
                        .items_center()
                        .text_size(px(12.))
                        .cursor_pointer()
                        .truncate()
                        .when(selected, |d| d.bg(p.tint_mid))
                        .hover(|s| s.bg(p.tint_low))
                        .child(name)
                        .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if let Some(ed) = this.conflicts_ui.rule_editor.as_mut() {
                                ed.target = Some(id.clone());
                            }
                            cx.notify();
                        }))
                        .into_any_element(),
                )
            })
            .collect()
    }

    // ----- cycles, notices ----------------------------------------------------

    fn render_cycles(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let s = self.engine.snapshot();
        let mods = &s.game_state.mods;
        let name = |id: &str| mods.get(id).map(|m| m.name.clone()).unwrap_or_else(|| id.to_string());
        let shown = self.conflicts_ui.cycles.flatten().filter(|&i| i < s.rule_cycles.len());
        let dialog = match shown {
            None => modal("cycles", 640., t("Cycles"))
                .child(text(
                    &p,
                    t("Dependency rules between your mods contain cycles, like \"A after B\" and \"B after A\". You need to remove one of the rules causing the cycle, otherwise your mods can't be applied in the right order."),
                ))
                .when(s.rule_cycles.is_empty(), |d| d.child(text(&p, t("There are no cycles left."))))
                .child(div().id("cycle-list").max_h(px(320.)).overflow_y_scroll().nav_scroll().flex().flex_col().gap_1().children(s.rule_cycles.iter().enumerate().map(
                    |(i, cycle)| {
                        let label = cycle.iter().map(|id| format!("[{}]", name(id))).collect::<Vec<_>>().join(" --> ");
                        link(("cycle", i), label).nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.conflicts_ui.cycles = Some(Some(i));
                            cx.notify();
                        }))
                    },
                )))
                .child(footer().child(nav::button("cycles-close").primary().label(t("Close")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.conflicts_ui.cycles = None;
                    cx.notify();
                })))),
            Some(i) => {
                let members: BTreeSet<&str> = s.rule_cycles[i].iter().map(String::as_str).collect();
                let mut rules: Vec<(String, RuleKind, String)> = Vec::new();
                for id in &members {
                    if let Some(m) = mods.get(*id) {
                        for r in m.rules.iter().filter(|r| matches!(r.kind, RuleKind::Before | RuleKind::After) && members.contains(r.target.as_str())) {
                            rules.push((m.id.clone(), r.kind, r.target.clone()));
                        }
                    }
                }
                modal("cycles", 720., t("Cycles"))
                    .child(text(&p, t("Remove one of the rules causing the cycle:")))
                    .child(div().id("cycle-rules").max_h(px(360.)).overflow_y_scroll().nav_scroll().flex().flex_col().gap_1().children(rules.into_iter().enumerate().map(
                        |(ri, (owner, kind, target))| {
                            let label = format!("{} {} {}", name(&owner), if kind == RuleKind::Before { t("loads before") } else { t("loads after") }, name(&target));
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .text_size(px(13.))
                                .child(div().flex_1().min_w_0().truncate().child(label))
                                .child(nav::button(("cycle-remove", ri)).small().ghost().label(t("Remove")).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.engine.remove_mod_rule(&owner, kind, &target);
                                    // The cycles are found again; back to the list.
                                    this.conflicts_ui.cycles = Some(None);
                                    cx.notify();
                                })))
                        },
                    )))
                    .child(
                        footer()
                            .child(nav::button("cycles-back").ghost().label(t("Back")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.conflicts_ui.cycles = Some(None);
                                cx.notify();
                            })))
                            .child(nav::button("cycles-close").primary().label(t("Close")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.conflicts_ui.cycles = None;
                                cx.notify();
                            }))),
                    )
            }
        };
        drop(s);
        scrim("cycles-scrim", dialog).into_any_element()
    }

    /// "Unresolved file conflicts": each mod with the mods it conflicts with.
    fn render_unresolved(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let s = self.engine.snapshot();
        let mods = &s.game_state.mods;
        let lines: Vec<(String, String)> = s
            .conflicts
            .as_ref()
            .map(|c| {
                let mut v: Vec<(String, String)> = c
                    .unresolved_mods(mods)
                    .into_iter()
                    .filter_map(|id| {
                        let m = mods.get(&id)?;
                        let others: Vec<String> = c.unresolved_of(&id, mods).iter().filter_map(|x| mods.get(&x.other).map(|o| o.name.clone())).collect();
                        Some((m.name.clone(), others.join(", ")))
                    })
                    .collect();
                v.sort_by_cached_key(|(n, _)| n.to_lowercase());
                v
            })
            .unwrap_or_default();
        drop(s);
        let dialog = modal("unresolved", 720., t("Unresolved file conflicts"))
            .child(text(
                &p,
                t("There are unresolved file conflicts. This just means that two or more mods contain the same files and you need to decide which of them loads last and thus provides the files."),
            ))
            .child(div().id("unresolved-list").max_h(px(360.)).overflow_y_scroll().nav_scroll().flex().flex_col().gap_1().children(lines.into_iter().map(|(m, others)| {
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .text_size(px(12.))
                    .child(div().w(px(240.)).flex_none().truncate().child(m))
                    .child(div().flex_none().text_color(p.danger).child(icon("zap").with_size(px(14.))))
                    .child(div().flex_1().min_w_0().text_color(p.text_subdued).child(others))
            })))
            .child(
                footer()
                    .child(nav::button("unresolved-close").ghost().label(t("Close")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.conflicts_ui.unresolved = false;
                        cx.notify();
                    })))
                    .child(nav::button("unresolved-show").primary().label(t("Show")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.conflicts_ui.unresolved = false;
                        this.show_unresolved_conflicts(false, cx);
                    }))),
            );
        scrim("unresolved-scrim", dialog).into_any_element()
    }

    /// Before Play or a tool (upstream's `check-unsolved-conflicts` start hook).
    fn render_launch_check(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let dialog = modal("launch-check", 560., t("Unresolved Conflict"))
            .child(text(
                &p,
                t("You have unresolved file conflicts. In some cases this can lead to incompatible files being used which can cause all kind of problems inside the game.\nPlease address all file conflicts before running the game."),
            ))
            .child(
                footer()
                    .child(nav::button("launch-check-cancel").ghost().label(t("Cancel")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.conflicts_ui.launch_check = false;
                        cx.notify();
                    })))
                    .child(nav::button("launch-check-show").primary().label(t("Show")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.conflicts_ui.launch_check = false;
                        this.show_unresolved_conflicts(false, cx);
                    }))),
            );
        scrim("launch-check-scrim", dialog).into_any_element()
    }

    // ----- Mods page pieces ---------------------------------------------------

    /// The notices above the mods table: unresolved conflicts, rule cycles.
    pub fn render_conflict_notices(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = palette();
        let (unresolved, cycles) = {
            let s = self.engine.snapshot();
            (s.conflicts.as_ref().map_or(0, |c| c.unresolved_pairs(&s.game_state.mods)), s.rule_cycles.len())
        };
        if unresolved == 0 && cycles == 0 {
            return None;
        }
        let notice = |id: &'static str, color: Hsla, message: String| {
            div()
                .id(id)
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .rounded(px(4.))
                .bg(p.surface_mid)
                .text_size(px(12.))
                .child(div().text_color(color).child(icon("triangle-alert").with_size(px(14.))))
                .child(div().flex_1().child(message))
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .px_6()
                .pb_2()
                .when(unresolved > 0, |d| {
                    d.child(
                        notice(
                            "conflicts-notice",
                            p.warning,
                            tr("There are unresolved file conflicts ({{pairs}})", &[("pairs", tr("{{count}} pair of mods", &[("count", unresolved.to_string())]))]),
                        )
                        .child(link("conflicts-more", t("More")).nav().on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.conflicts_ui.unresolved = true;
                            cx.notify();
                        })))
                        .child(link("conflicts-show", t("Show")).nav().on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.show_unresolved_conflicts(false, cx)))),
                    )
                })
                .when(cycles > 0, |d| {
                    d.child(notice("cycles-notice", p.danger, t("Mod rules contain cycles")).child(link("cycles-show", t("Show")).nav().on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.conflicts_ui.cycles = Some(None);
                            cx.notify();
                        },
                    ))))
                })
                .into_any_element(),
        )
    }

    /// The Mods page's "Manage Rules" button.
    pub fn render_manage_rules_button(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let unresolved = {
            let s = self.engine.snapshot();
            s.conflicts.as_ref().map_or(0, |c| c.unresolved_pairs(&s.game_state.mods))
        };
        nav::button("manage-rules")
            .ghost()
            .small()
            .icon(icon("list-checks"))
            .label(if unresolved > 0 { tr("Manage Rules ({{count}})", &[("count", unresolved.to_string())]) } else { t("Manage Rules") })
            .tooltip(if unresolved > 0 { t("There are unresolved file conflicts") } else { t("Manage the rules for mods with file conflicts") })
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.show_unresolved_conflicts(true, cx)))
    }

    /// A mod's cell in the dependencies column: its conflicts (red while
    /// unresolved), file overrides and rule cycles.
    pub fn render_dependency_cell(&self, m: &ModEntry, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let s = self.engine.snapshot();
        let mods = &s.game_state.mods;
        let (conflicting, unresolved) = s.conflicts.as_ref().map_or((Vec::new(), false), |c| {
            let names: Vec<String> = c.of(&m.id).iter().filter_map(|x| mods.get(&x.other).map(|o| o.name.clone())).collect();
            (names, !c.unresolved_of(&m.id, mods).is_empty())
        });
        let in_cycle = s.rule_cycles.iter().any(|c| c.contains(&m.id));
        drop(s);
        let id = m.id.clone();
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .when(!conflicting.is_empty(), |d| {
                let tip = tr("Conflicts with: {{conflicts}}", &[("conflicts", conflicting.join(", "))]);
                d.child(
                    div()
                        .id(("dep-conflict", ix))
                        .text_color(if unresolved { p.danger } else { p.success })
                        .cursor_pointer()
                        .child(icon("zap").with_size(px(14.)))
                        .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx))
                        .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            this.open_conflict_editor(vec![id.clone()], cx);
                        })),
                )
            })
            .when(!m.file_overrides.is_empty(), |d| {
                d.child(
                    div()
                        .id(("dep-override", ix))
                        .text_color(p.text_moderate)
                        .child(icon("layers").with_size(px(14.)))
                        .tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new(t("This mod has files override the deploy order")).build(window, cx)),
                )
            })
            .when(in_cycle, |d| {
                d.child(
                    div()
                        .id(("dep-cycle", ix))
                        .text_color(p.danger)
                        .cursor_pointer()
                        .child(icon("repeat").with_size(px(14.)))
                        .tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new(t("Mod rules contain cycles")).build(window, cx))
                        .nav().on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            this.conflicts_ui.cycles = Some(None);
                            cx.notify();
                        })),
                )
            })
            .into_any_element()
    }

    /// The mod details' rules: this mod's (removable), other mods' on it,
    /// its conflicts, and the rule and conflict editors.
    pub fn render_mod_rules(&mut self, m: &ModEntry, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let s = self.engine.snapshot();
        let mods = &s.game_state.mods;
        let name = |id: &str| mods.get(id).map(|m| m.name.clone()).unwrap_or_else(|| id.to_string());
        let own: Vec<(RuleKind, String, String)> = m.rules.iter().map(|r| (r.kind, r.target.clone(), name(&r.target))).collect();
        let mut theirs: Vec<(String, RuleKind)> = mods
            .values()
            .flat_map(|o| o.rules.iter().filter(|r| r.target == m.id).map(move |r| (o.name.clone(), r.kind)))
            .collect();
        theirs.sort_by_key(|t| t.0.to_lowercase());
        let (conflicts, unresolved, shared) = s.conflicts.as_ref().map_or((0, 0, 0), |c| (c.of(&m.id).len(), c.unresolved_of(&m.id, mods).len(), c.files_of(&m.id).len()));
        drop(s);
        let id = m.id.clone();
        let id2 = m.id.clone();
        let id3 = m.id.clone();
        let mut section = div()
            .mt_3()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_size(px(12.)).text_color(p.text_subdued).child(t("Rules")))
            .when(own.is_empty() && theirs.is_empty(), |d| d.child(div().text_size(px(12.)).text_color(p.text_weak).child(t("No rules"))));
        for (ri, (kind, target, target_name)) in own.into_iter().enumerate() {
            let owner = m.id.clone();
            section = section.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .text_size(px(12.))
                    .child(div().flex_1().min_w_0().truncate().child(format!("{} {target_name}", t(rule_label(kind)))))
                    .child(crate::widgets::icon_button(("rule-remove", ri), "x", 20.).nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.engine.remove_mod_rule(&owner, kind, &target);
                        cx.notify();
                    }))),
            );
        }
        for (other, kind) in theirs {
            section = section.child(
                div().text_size(px(12.)).text_color(p.text_subdued).truncate().child(format!("{other}: {}", t(rule_label(kind)).to_lowercase())),
            );
        }
        section
            .when(conflicts > 0, |d| {
                d.child(div().mt_2().text_size(px(12.)).text_color(if unresolved > 0 { p.danger } else { p.text_moderate }).child({
                    let mut line = tr("Conflicts with {{count}} mod", &[("count", conflicts.to_string())]);
                    if unresolved > 0 {
                        line += &format!(" ({})", tr("{{count}} unresolved", &[("count", unresolved.to_string())]));
                    }
                    format!("{line} · {}", tr("{{count}} shared file", &[("count", shared.to_string())]))
                }))
            })
            .child(
                div()
                    .mt_1()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_1()
                    .child(nav::button("details-add-rule").small().ghost().icon(icon("plus")).label(t("Add Rule")).on_click(cx.listener(
                        move |this, _: &ClickEvent, window, cx| this.open_rule_editor(&id, window, cx),
                    )))
                    .when(conflicts > 0, |d| {
                        d.child(nav::button("details-manage-rules").small().ghost().icon(icon("zap")).label(t("Manage Rules")).on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| this.open_conflict_editor(vec![id2.clone()], cx),
                        )))
                        .child(nav::button("details-file-conflicts").small().ghost().icon(icon("layers")).label(t("Manage File Conflicts")).on_click(
                            cx.listener(move |this, _: &ClickEvent, _, cx| this.open_override_editor(&id3, cx)),
                        ))
                    }),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: that brings gpui's `test` macro, which shadows the built-in one.
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use vortex_core::conflicts::{Conflict, Conflicts, RuleEdit, SharedFile};
    use vortex_core::state::{ModEntry, ModRule, RuleKind};

    use super::ConflictEditor;

    fn mods(rules: &[(&str, RuleKind, &str)]) -> BTreeMap<String, ModEntry> {
        let mut out = BTreeMap::new();
        for id in ["a", "b", "c"] {
            let m = ModEntry {
                id: id.into(),
                name: id.to_uppercase(),
                version: None,
                mod_type: String::new(),
                enabled: true,
                installed_at: chrono::Utc::now(),
                archive_name: None,
                archive_md5: None,
                archive_size: None,
                nexus: None,
                collection: None,
                tag: None,
                author: None,
                category: None,
                installer: String::new(),
                installer_choices: None,
                patches: None,
                file_list_hash: None,
                file_overrides: vec![],
                rules: rules.iter().filter(|r| r.0 == id).map(|r| ModRule { kind: r.1, target: r.2.to_string() }).collect(),
                attributes: Default::default(),
            };
            out.insert(id.to_string(), m);
        }
        out
    }

    fn conflicts() -> Arc<Conflicts> {
        let c = |other: &str, suggestion| Conflict { other: other.to_string(), files: vec![0], suggestion };
        let mut by_mod = BTreeMap::new();
        by_mod.insert("a".to_string(), vec![c("b", Some(RuleKind::Before)), c("c", None)]);
        by_mod.insert("b".to_string(), vec![c("a", Some(RuleKind::After))]);
        by_mod.insert("c".to_string(), vec![c("a", None)]);
        let files = vec![SharedFile { path: "data/x.dds".into(), providers: vec![("a".into(), "x.dds".into()), ("b".into(), "x.dds".into())] }];
        Arc::new(Conflicts { files, by_mod })
    }

    #[test]
    fn a_rule_the_other_way_locks_the_row() {
        let mods = mods(&[("c", RuleKind::After, "a")]);
        let ed = ConflictEditor::new(conflicts(), &mods, &["a".to_string()]);
        assert_eq!(ed.title, "A");
        let g = &ed.groups[0];
        let ci = g.rows.iter().position(|r| r.other == "c").unwrap();
        assert_eq!(ed.reverse(0, ci), Some(RuleKind::Before));
        assert!(ed.resolved(0, ci));
        let bi = g.rows.iter().position(|r| r.other == "b").unwrap();
        assert!(!ed.resolved(0, bi));
    }

    #[test]
    fn suggestions_and_group_rules() {
        let mods = mods(&[]);
        let ids: Vec<String> = ["a", "b", "c"].map(String::from).to_vec();
        let mut ed = ConflictEditor::new(conflicts(), &mods, &ids);
        assert_eq!(ed.title, "Multiple");
        ed.use_suggestions();
        // a before b is suggested to a; b's "after a" is the same rule: not doubled.
        let edits = ed.edits(None);
        assert_eq!(edits, vec![RuleEdit { mod_id: "a".into(), other: "b".into(), kind: Some(RuleKind::Before) }]);
        // "After All" on c: c's row on a has no rule either way, so it gets one.
        let gc = ed.index["c"];
        let (rows, ask) = ed.group_rule_rows(gc);
        assert!(!ask);
        ed.apply_group_rule(gc, RuleKind::After, &rows);
        let edits = ed.edits(None);
        assert!(edits.contains(&RuleEdit { mod_id: "c".into(), other: "a".into(), kind: Some(RuleKind::After) }));
        // Now everything is resolved; hiding resolved rows hides them all.
        ed.hide_resolved = true;
        ed.rebuild();
        assert!(ed.items.is_empty());
    }

    #[test]
    fn unlocking_removes_the_other_mods_rule_on_save() {
        let mods = mods(&[("c", RuleKind::After, "a")]);
        let mut ed = ConflictEditor::new(conflicts(), &mods, &["a".to_string()]);
        let ci = ed.groups[0].rows.iter().position(|r| r.other == "c").unwrap();
        ed.drop_reverse(0, ci, "a", "c");
        assert_eq!(ed.reverse(0, ci), None);
        assert_eq!(ed.edits(None), vec![RuleEdit { mod_id: "c".into(), other: "a".into(), kind: None }]);
    }
}
