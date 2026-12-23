//! Saves page (upstream `gamebryo-savegame-management`: `SavegameList.tsx`,
//! `savegameAttributes.tsx`, `views/PluginList.tsx`, `ScreenshotCanvas.tsx`):
//! the active profile's save games, newest first, with their screenshots,
//! sortable by column and searchable. A click shows the details, with every
//! field upstream has and the plugins the save was made with (those not
//! installed marked). "Delete" and "Restore Save Game Plugins" act on the
//! selection (Ctrl and Shift select more); the toolbar has "Refresh", "Open
//! Save Games" and "Transfer Save Games", which lists the saves of another
//! profile (or the shared ones) to import from.

use std::collections::{BTreeSet, HashMap};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::saves::{Details, SaveEntry, SaveSource};

use crate::app::{MainView, Page};
use crate::i18n::{t, tr};
use crate::nav::{self, Nav as _};
use crate::pages::page_header;
use crate::theme::palette;
use crate::widgets::{empty_state, icon, icon_button, label_value, section_title, th};

const ROW_H: f32 = 56.;
const THUMB_W: f32 = 80.;
const THUMB_H: f32 = 48.;

/// The columns the list sorts by (upstream's sortable attributes shown by
/// default, and the save number).
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum SortBy {
    Number,
    Character,
    Level,
    Location,
    #[default]
    Created,
}

/// The Saves page's own state.
#[derive(Default)]
pub struct SavesUi {
    /// Selected saves, by file name.
    pub selected: BTreeSet<String>,
    anchor: Option<String>,
    /// The save the details show.
    pub current: Option<String>,
    pub sort: SortBy,
    /// Newest, highest, A to Z first is "descending" for none: dates and
    /// numbers start with the largest, text with A.
    pub reversed: bool,
    search: Option<Entity<InputState>>,
    _search_changes: Option<Subscription>,
    /// "Show" on "Some saves couldn't be read": only those.
    pub only_corrupted: bool,
    /// "Transfer Save Games" is on: the list is of the profile to import from.
    pub transfer: bool,
    /// The game, profile and own-saves setting the list was read for.
    seen: Option<(String, String, bool)>,
    /// Decoded screenshots by file, with the modification time they are of.
    images: HashMap<PathBuf, (i64, Arc<Image>)>,
    rows: Vec<SaveEntry>,
    pub scroll: UniformListScrollHandle,
}

impl SavesUi {
    /// The page opens: its saves are read again.
    pub fn reopen(&mut self) {
        self.seen = None;
    }
}

fn created_text(e: &SaveEntry) -> String {
    match e.created().and_then(|s| chrono::DateTime::from_timestamp(s, 0)) {
        Some(t) => crate::fmt::ago(t),
        None => "-".into(),
    }
}

fn created_full(e: &SaveEntry) -> String {
    match e.created().and_then(|s| chrono::DateTime::from_timestamp(s, 0)) {
        Some(t) => t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M:%S").to_string(),
        None => "-".into(),
    }
}

impl MainView {
    pub fn render_saves(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        // Read again when the game, the profile, or where its saves are changed
        // (upstream refreshes on profile changes).
        let key = {
            let s = self.engine.snapshot();
            match (&s.game, s.game_state.active_profile()) {
                (Some(g), Some(pr)) => Some((g.id.clone(), pr.id.clone(), pr.local_saves)),
                _ => None,
            }
        };
        if key != self.saves_ui.seen {
            self.saves_ui.seen = key;
            self.saves_ui.selected.clear();
            self.saves_ui.current = None;
            self.saves_ui.transfer = false;
            self.engine.close_import_saves();
        }
        if self.saves_ui.search.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(t("Search saves")));
            self.saves_ui._search_changes = Some(cx.subscribe(&input, |_, _, ev: &InputEvent, cx| {
                if let InputEvent::Change = ev {
                    cx.notify();
                }
            }));
            self.saves_ui.search = Some(input);
        }
        let search = self.saves_ui.search.clone().expect("made above");
        let query = search.read(cx).value().trim().to_lowercase();
        let (list, truncated, loading, import, dir) = {
            let s = self.engine.snapshot();
            (s.saves.saves.clone(), s.saves.truncated, s.saves.loading, s.saves.import.clone(), s.saves.dir.clone())
        };
        let transfer = self.saves_ui.transfer;

        let tool = |id: &'static str, ic: &'static str, label: &str| nav::button(id).ghost().small().icon(icon(ic)).label(t(label));
        let actions = if transfer {
            let sources = self.engine.save_sources();
            let chosen = import.as_ref().and_then(|i| sources.iter().find(|(s, _)| *s == i.source)).map(|(_, l)| l.clone());
            let view = cx.entity().downgrade();
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .justify_end()
                .items_center()
                .gap_2()
                .child(div().text_size(px(12.)).text_color(p.text_subdued).child(t("Import from")))
                .child({
                    use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
                    nav::button("saves-import-from")
                        .outline()
                        .small()
                        .label(chosen.unwrap_or_else(|| "------".into()))
                        .disabled(sources.is_empty())
                        .dropdown_menu(move |mut menu, _, _| {
                            for (source, label) in &sources {
                                let (view, source) = (view.clone(), source.clone());
                                menu = menu.item(PopupMenuItem::new(label.clone()).on_click(move |_, _, cx| {
                                    let _ = view.update(cx, |this, cx| {
                                        this.saves_ui.selected.clear();
                                        this.saves_ui.current = None;
                                        this.engine.load_import_saves(source.clone());
                                        cx.notify();
                                    });
                                }));
                            }
                            menu
                        })
                })
                .child(tool("saves-transfer-cancel", "x", "Cancel").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.saves_ui.transfer = false;
                    this.saves_ui.selected.clear();
                    this.saves_ui.current = None;
                    this.engine.close_import_saves();
                    cx.notify();
                })))
        } else {
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .justify_end()
                .gap_1()
                .child(tool("saves-refresh", "refresh-cw", "Refresh").disabled(loading).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.engine.refresh_saves();
                    cx.notify();
                })))
                .child(tool("saves-open", "folder-open", "Open Save Games").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    if let Some(dir) = this.engine.saves_dir_of(&SaveSource::Active) {
                        this.open_path(&dir, cx);
                    }
                })))
                .child(tool("saves-transfer", "arrow-right-left", "Transfer Save Games").on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        this.saves_ui.transfer = true;
                        this.saves_ui.selected.clear();
                        this.saves_ui.current = None;
                        cx.notify();
                    },
                )))
        };
        let subtitle = match (transfer, import.as_ref().map(|i| &i.dir), &dir) {
            (true, Some(from), _) => tr("Save games to import into this profile, from {{ folder }}", &[("folder", from.display().to_string())]),
            (true, None, _) => t("Import save games from another profile into this one"),
            (false, _, Some(d)) => tr("The active profile's save games, in {{ folder }}", &[("folder", d.display().to_string())]),
            (false, _, None) => t("The active profile's save games"),
        };
        let header = page_header("save", t("Save Games"), subtitle, actions);

        let shown = if transfer { import.as_ref().map(|i| i.saves.clone()) } else { Some(list) };
        let shown = match shown {
            None => {
                return div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(header)
                    .child(empty_state("arrow-right-left", t("Please select a profile to import from"), ""))
                    .into_any_element();
            }
            Some(None) => {
                return div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(header)
                    .child(empty_state("save", t("Reading save games…"), ""))
                    .into_any_element();
            }
            Some(Some(list)) => list,
        };

        let only_corrupted = self.saves_ui.only_corrupted && !transfer;
        let mut rows: Vec<SaveEntry> = shown
            .iter()
            .filter(|e| !only_corrupted || e.corrupted())
            .filter(|e| {
                query.is_empty()
                    || e.character().to_lowercase().contains(&query)
                    || e.location().to_lowercase().contains(&query)
                    || e.file_name.to_lowercase().contains(&query)
            })
            .cloned()
            .collect();
        let (sort, reversed) = (self.saves_ui.sort, self.saves_ui.reversed);
        rows.sort_by(|a, b| {
            let order = match sort {
                SortBy::Number => b.save_number().cmp(&a.save_number()),
                SortBy::Character => a.character().to_lowercase().cmp(&b.character().to_lowercase()),
                SortBy::Level => b.level().cmp(&a.level()),
                SortBy::Location => a.location().to_lowercase().cmp(&b.location().to_lowercase()),
                SortBy::Created => b.created().unwrap_or(b.modified).cmp(&a.created().unwrap_or(a.modified)),
            };
            if reversed { order.reverse() } else { order }
        });
        let total = shown.len();
        let count = rows.len();
        self.saves_ui.rows = rows;
        self.saves_ui.selected.retain(|f| shown.iter().any(|e| e.file_name == *f));
        if self.saves_ui.current.as_ref().is_some_and(|c| !shown.iter().any(|e| e.file_name == *c)) {
            self.saves_ui.current = None;
        }

        let summary = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_6()
            .py_2()
            .when(only_corrupted, |d| {
                d.child(
                    div()
                        .id("saves-corrupted-filter")
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .px_2()
                        .rounded(px(4.))
                        .bg(p.surface_mid)
                        .text_size(px(12.))
                        .cursor_pointer()
                        .child(t("Saves that couldn't be read"))
                        .child(icon("x").with_size(px(12.)))
                        .nav().on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.saves_ui.only_corrupted = false;
                            cx.notify();
                        })),
                )
            })
            .when(truncated && !transfer, |d| {
                d.child(div().text_size(px(12.)).text_color(p.warning).child(tr(
                    "For performance reasons only the {{count}} most recent save games were loaded.",
                    &[("count", vortex_core::saves::MAX_SAVEGAMES.to_string())],
                )))
            })
            .child(div().flex_1())
            .child(div().text_size(px(12.)).text_color(p.text_subdued).child(if count == total && total == 1 {
                t("1 save game")
            } else if count == total {
                tr("{{ count }} save games", &[("count", total.to_string())])
            } else {
                tr("{{ shown }} of {{ count }} save games", &[("shown", count.to_string()), ("count", total.to_string())])
            }))
            .child(div().w(px(240.)).child(nav::text_field(Input::new(&search).small().cleanable(true).prefix(icon("search").with_size(px(14.))))));

        let sort_header = |id: &'static str, label: &str, by: SortBy, cx: &mut Context<Self>| {
            let arrow = (sort == by).then(|| icon(if reversed { "chevron-up" } else { "chevron-down" }).with_size(px(12.)));
            div()
                .id(id)
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .cursor_pointer()
                .child(th(t(label)))
                .children(arrow)
                .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if this.saves_ui.sort == by {
                        this.saves_ui.reversed = !this.saves_ui.reversed;
                    } else {
                        this.saves_ui.sort = by;
                        this.saves_ui.reversed = false;
                    }
                    cx.notify();
                }))
        };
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
            .child(th(t("Screenshot")).w(px(THUMB_W)).flex_none())
            .child(sort_header("saves-sort-number", "Save Game ID", SortBy::Number, cx).w(px(90.)).flex_none())
            .child(sort_header("saves-sort-character", "Character Name", SortBy::Character, cx).flex_1().min_w(px(140.)))
            .child(sort_header("saves-sort-level", "Character Level", SortBy::Level, cx).w(px(100.)).flex_none())
            .child(sort_header("saves-sort-location", "Ingame Location", SortBy::Location, cx).flex_1().min_w(px(140.)))
            .child(sort_header("saves-sort-created", "Creation Time", SortBy::Created, cx).w(px(120.)).flex_none());

        let body = if count == 0 {
            let (title, text) = if total == 0 {
                (t("No save games"), if transfer { String::new() } else { t("Saves the game makes for this profile show here.") })
            } else {
                (t("No save game matches"), String::new())
            };
            empty_state("save", title, text).into_any_element()
        } else {
            nav::list(uniform_list("saves-list", count, cx.processor(|this, range: Range<usize>, _window, cx| this.render_save_rows(range, cx)))
                .track_scroll(&self.saves_ui.scroll)
                .size_full())
                .into_any_element()
        };
        let details = self.saves_ui.current.clone().and_then(|f| self.render_save_details(&f, &shown, cx));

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
                    .child(div().flex_1().min_w_0().flex().flex_col().child(table_header).child(div().flex_1().min_h_0().child(body)))
                    .children(details),
            )
            .into_any_element()
    }

    /// The screenshot of a save as an image, decoded once.
    fn save_image(&mut self, path: &Path, modified: i64, png: &Arc<Vec<u8>>) -> Arc<Image> {
        if let Some((m, image)) = self.saves_ui.images.get(path)
            && *m == modified
        {
            return image.clone();
        }
        if self.saves_ui.images.len() > 400 {
            self.saves_ui.images.clear();
        }
        let image = Arc::new(Image::from_bytes(ImageFormat::Png, png.to_vec()));
        self.saves_ui.images.insert(path.to_path_buf(), (modified, image.clone()));
        image
    }

    /// The screenshot of a save, read when it first comes into view (upstream
    /// reads the whole save when its screenshot is drawn).
    fn save_screenshot(&mut self, e: &SaveEntry, width: f32, height: f32) -> AnyElement {
        let p = palette();
        let frame = || div().w(px(width)).h(px(height)).flex_none().flex().items_center().justify_center().rounded(px(4.)).bg(p.surface_mid);
        if e.corrupted() {
            return frame().child(icon("file-x").with_size(px(16.)).text_color(p.text_weak)).into_any_element();
        }
        let details = self.engine.snapshot().saves.details.get(&e.path).filter(|(m, _)| *m == e.modified).map(|(_, d)| d.clone());
        match details {
            Some(Details::Ready(d)) => match &d.screenshot {
                Some(png) => {
                    let image = self.save_image(&e.path, e.modified, png);
                    frame().overflow_hidden().child(img(image).w(px(width)).h(px(height)).object_fit(ObjectFit::Contain)).into_any_element()
                }
                None => frame().child(icon("image-off").with_size(px(16.)).text_color(p.text_weak)).into_any_element(),
            },
            Some(Details::Failed(_)) => frame().child(icon("image-off").with_size(px(16.)).text_color(p.text_weak)).into_any_element(),
            Some(Details::Loading) => frame().into_any_element(),
            None => {
                self.engine.load_save_details(&e.path, e.modified);
                frame().into_any_element()
            }
        }
    }

    fn render_save_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = palette();
        let mut out = Vec::with_capacity(range.len());
        for ix in range {
            let Some(e) = self.saves_ui.rows.get(ix).cloned() else { continue };
            let shot = self.save_screenshot(&e, THUMB_W, THUMB_H);
            let selected = self.saves_ui.selected.contains(&e.file_name);
            let file = e.file_name.clone();
            let number = if e.corrupted() { "-".to_string() } else { e.save_number().to_string() };
            let level = if e.corrupted() { "-".to_string() } else { e.level().to_string() };
            out.push(
                div()
                    .id(("save-row", ix))
                    .w_full()
                    .h(px(ROW_H))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .px_6()
                    .text_size(px(12.))
                    .text_color(if e.corrupted() { p.text_subdued } else { p.text_strong })
                    .when(selected, |d| d.bg(p.tint_mid))
                    .hover(|s| s.bg(p.tint_low))
                    .cursor_pointer()
                    .nav().on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| this.click_save(&file, ev.modifiers(), cx)))
                    .child(shot)
                    .child(div().w(px(90.)).flex_none().font_family("Consolas").text_color(p.text_moderate).child(number))
                    .child(div().flex_1().min_w(px(140.)).truncate().child(e.character().to_string()))
                    .child(div().w(px(100.)).flex_none().child(level))
                    .child(div().flex_1().min_w(px(140.)).truncate().text_color(p.text_moderate).child(e.location().to_string()))
                    .child(div().w(px(120.)).flex_none().text_color(p.text_moderate).child(created_text(&e)))
                    .into_any_element(),
            );
        }
        out
    }

    /// A click on a save: it alone, or with Ctrl (on the Mac ⌘) one more (or one less),
    /// with Shift the ones in between too.
    fn click_save(&mut self, file: &str, modifiers: Modifiers, cx: &mut Context<Self>) {
        let ui = &mut self.saves_ui;
        let one_more = modifiers.secondary(cx);
        let position = |f: &str| ui.rows.iter().position(|r| r.file_name == f);
        if modifiers.shift
            && let Some(anchor) = ui.anchor.clone()
            && let (Some(a), Some(b)) = (position(&anchor), position(file))
        {
            let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
            let range: Vec<String> = ui.rows[lo..=hi].iter().map(|r| r.file_name.clone()).collect();
            if !one_more {
                ui.selected.clear();
            }
            ui.selected.extend(range);
            ui.current = Some(file.to_string());
        } else if one_more {
            if ui.selected.remove(file) {
                if ui.current.as_deref() == Some(file) {
                    ui.current = ui.selected.iter().next().cloned();
                }
            } else {
                ui.selected.insert(file.to_string());
                ui.current = Some(file.to_string());
            }
            ui.anchor = Some(file.to_string());
        } else {
            ui.selected = BTreeSet::from([file.to_string()]);
            ui.current = Some(file.to_string());
            ui.anchor = Some(file.to_string());
        }
        cx.notify();
    }

    /// The details of a save (upstream's details pane), with its actions.
    fn render_save_details(&mut self, file: &str, shown: &Arc<Vec<SaveEntry>>, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = palette();
        let e = shown.iter().find(|e| e.file_name == file)?.clone();
        let transfer = self.saves_ui.transfer;
        let selection: Vec<String> =
            if self.saves_ui.selected.contains(file) { self.saves_ui.selected.iter().cloned().collect() } else { vec![file.to_string()] };
        let n = selection.len();
        let source = if transfer {
            self.engine.snapshot().saves.import.as_ref().map(|i| i.source.clone()).unwrap_or(SaveSource::Active)
        } else {
            SaveSource::Active
        };
        let action = |id: &'static str, ic: &'static str, label: String| nav::button(id).small().ghost().icon(icon(ic)).label(label);
        let several = |label: &str| if n > 1 { format!("{} ({n})", t(label)) } else { t(label) };
        let mut actions = div().flex().flex_row().flex_wrap().gap_1();
        if transfer {
            let (files, source) = (selection.clone(), source.clone());
            actions = actions.child(action("save-import", "arrow-right-left", several("Import")).on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    this.engine.import_saves(source.clone(), files.clone());
                    cx.notify();
                },
            )));
        } else {
            let path = e.path.clone();
            actions = actions.child(
                action("save-restore", "list-restart", t("Restore Save Game Plugins"))
                    .tooltip(t("Enable the plugins this save was made with, in its order, and disable the rest"))
                    .disabled(e.corrupted() || n > 1 || self.engine.game().and_then(|g| g.loot()).is_none())
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.engine.restore_save_plugins(path.clone());
                        cx.notify();
                    })),
            );
        }
        {
            let files = selection.clone();
            actions = actions.child(action("save-delete", "trash", several("Delete")).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.engine.delete_saves(source.clone(), files.clone());
                cx.notify();
            })));
        }

        let screenshot = self.save_screenshot(&e, 300., 180.);
        let (details, installed) = {
            let s = self.engine.snapshot();
            (s.saves.details.get(&e.path).filter(|(m, _)| *m == e.modified).map(|(_, d)| d.clone()), s.saves.installed.clone())
        };
        let mut body = div().flex().flex_col().gap_2().p_4().child(actions).child(screenshot);
        if let Some(error) = &e.error {
            body = body.child(div().text_size(px(12.)).text_color(p.danger).child(tr("This save couldn't be read: {{ error }}", &[("error", error.clone())])));
        }
        let dash = |v: String| if e.corrupted() { "-".to_string() } else { v };
        body = body
            .child(label_value(t("Save Game ID"), dash(e.save_number().to_string())))
            .child(label_value(t("Character Name"), e.character().to_string()))
            .child(label_value(t("Character Level"), dash(e.level().to_string())))
            .child(label_value(t("Ingame Location"), e.location().to_string()))
            .child(label_value(t("Filename"), e.file_name.clone()))
            .child(label_value(t("Filesize"), crate::fmt::bytes(e.size)))
            .child(label_value(t("Creation Time"), created_full(&e)))
            .child(label_value(t("Savegame Type"), t(e.kind().label())))
            .child(label_value(t("Play Time"), e.play_time().to_string()))
            .child(section_title(t("Plugins")));
        let text = |s: String| div().text_size(px(12.)).text_color(p.text_moderate).child(s);
        match details {
            _ if e.corrupted() => body = body.child(text("-".into())),
            Some(Details::Ready(d)) => {
                let mut seen = BTreeSet::new();
                for plugin in d.plugins.iter().filter(|n| seen.insert(n.to_lowercase())) {
                    let missing = installed.as_ref().is_some_and(|i| !i.contains(&plugin.to_lowercase()));
                    body = body.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .px_2()
                            .py(px(3.))
                            .rounded(px(4.))
                            .text_size(px(12.))
                            .when(missing, |d| d.bg(p.warning_subdued))
                            .child(div().flex_1().min_w_0().truncate().text_color(p.text_strong).child(plugin.clone()))
                            .when(missing, |d| d.child(div().flex_none().text_color(p.text_moderate).child(t("not installed")))),
                    );
                }
                if d.plugins.is_empty() {
                    body = body.child(text(t("None")));
                }
            }
            Some(Details::Failed(e)) => body = body.child(div().text_size(px(12.)).text_color(p.danger).child(e)),
            _ => body = body.child(text(t("Reading…"))),
        }

        Some(
            div()
                .id("save-details")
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
                        .child(div().flex_1().min_w_0().text_size(px(14.)).font_weight(FontWeight::MEDIUM).truncate().child(file.to_string()))
                        .child(icon_button("close-save-details", "x", 24.).nav().on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.saves_ui.current = None;
                            this.saves_ui.selected.clear();
                            cx.notify();
                        }))),
                )
                .child(div().id("save-details-body").flex_1().min_h_0().overflow_y_scroll().nav_scroll().child(body))
                .into_any_element(),
        )
    }

    /// "Show" on "Some saves couldn't be read": the Saves page with those.
    pub fn show_unreadable_saves(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.saves_ui.only_corrupted = true;
        self.saves_ui.transfer = false;
        self.go(Page::Saves, window, cx);
    }
}
