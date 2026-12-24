//! The Collections page's "Workshop" tab: making collections, the edit page
//! (upstream `collections/views/CollectionPageEdit/`), export and upload.
//! What a click does is in `vortex_core::collections::workshop`.

use std::collections::BTreeSet;
use std::ops::Range;
use std::time::{Duration, Instant};

use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::collections::types::SourceType;
use vortex_core::collections::workshop::{InstallMode, Member, SOURCES, VersionRule, WorkshopCollection, check_name, problems};
use vortex_core::engine::Level;
use vortex_core::state::ModEntry;

use crate::app::MainView;
use crate::i18n::{t, tr};
use crate::nav::{self, Nav as _};
use crate::pages::collection_dialogs::{footer, modal, scrim};
use crate::pages::collections::tile_art;
use crate::pages::{page_body, page_header};
use crate::theme::palette;
use crate::widgets::{empty_state, icon, icon_button, panel, progress_bar, th};

/// Typed text is saved once the user stopped for this long, or leaves the field.
const SAVE_DELAY: Duration = Duration::from_millis(800);
const ROW_H: f32 = 36.;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum EditTab {
    #[default]
    Mods,
    Rules,
    Instructions,
    Tools,
}

/// The rows picked in a list: click, Ctrl+click, Shift+click.
#[derive(Default)]
pub struct Picked {
    pub ids: BTreeSet<String>,
    anchor: Option<String>,
}

impl Picked {
    fn click(&mut self, rows: &[String], id: &str, range: bool, one_more: bool) {
        let at = |id: &str| rows.iter().position(|r| r == id);
        if range && let (Some(a), Some(b)) = (self.anchor.as_deref().and_then(at), at(id)) {
            if !one_more {
                self.ids.clear();
            }
            self.ids.extend(rows[a.min(b)..=a.max(b)].iter().cloned());
            return;
        }
        if !one_more {
            self.ids = BTreeSet::from([id.to_string()]);
        } else if !self.ids.remove(id) {
            self.ids.insert(id.to_string());
        }
        self.anchor = Some(id.to_string());
    }
}

pub struct WorkshopUi {
    /// The list page shows "Workshop" instead of "Added Collections".
    pub shown: bool,
    /// The collection on the edit page.
    pub editing: Option<String>,
    tab: EditTab,
    name: Entity<InputState>,
    summary: Entity<InputState>,
    instructions: Entity<TextareaState>,
    /// The collection those three hold.
    fields_for: Option<String>,
    rows: Vec<String>,
    picked: Picked,
    filter: Entity<InputState>,
    url: Entity<InputState>,
    download_instructions: Entity<InputState>,
    mod_instructions: Entity<TextareaState>,
    phase: Entity<InputState>,
    /// The collection and mod those four hold.
    member_for: Option<(String, String)>,
    /// When something was last typed.
    typed: Option<Instant>,
    /// "Add mods" is open.
    adding: bool,
    add_rows: Vec<String>,
    add_picked: Picked,
    add_filter: Entity<InputState>,
    _subs: Vec<Subscription>,
}

impl WorkshopUi {
    pub fn new(window: &mut Window, cx: &mut Context<MainView>) -> Self {
        let input = |placeholder: String, window: &mut Window, cx: &mut Context<MainView>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        let text = |rows: usize, window: &mut Window, cx: &mut Context<MainView>| {
            let placeholder = t("Enter instructions here (Markdown supported - Links, Bold, Italics)");
            cx.new(|cx| TextareaState::new(window, cx).rows(rows).placeholder(placeholder))
        };
        let name = input(t("Collection Name"), window, cx);
        let summary = input(t("Description"), window, cx);
        let filter = input(t("Filter"), window, cx);
        let add_filter = input(t("Filter"), window, cx);
        let url = input("https://…".into(), window, cx);
        let download_instructions = input(t("Instructions"), window, cx);
        let phase = input("0".into(), window, cx);
        let instructions = text(20, window, cx);
        let mod_instructions = text(4, window, cx);
        let mut subs = Vec::new();
        for field in [&name, &summary, &url, &download_instructions, &phase] {
            subs.push(cx.subscribe_in(field, window, |this, _, ev: &InputEvent, _, cx| this.workshop_typed(ev, cx)));
        }
        for field in [&instructions, &mod_instructions] {
            subs.push(cx.subscribe_in(field, window, |this, _, ev: &InputEvent, _, cx| this.workshop_typed(ev, cx)));
        }
        for field in [&filter, &add_filter] {
            subs.push(cx.subscribe_in(field, window, |_, _, ev: &InputEvent, _, cx| {
                if let InputEvent::Change = ev {
                    cx.notify();
                }
            }));
        }
        Self {
            shown: false,
            editing: None,
            tab: EditTab::Mods,
            name,
            summary,
            instructions,
            fields_for: None,
            rows: Vec::new(),
            picked: Picked::default(),
            filter,
            url,
            download_instructions,
            mod_instructions,
            phase,
            member_for: None,
            typed: None,
            adding: false,
            add_rows: Vec::new(),
            add_picked: Picked::default(),
            add_filter,
            _subs: subs,
        }
    }
}

/// A menu button that shows the current choice.
fn choice<T: Copy + 'static>(
    id: &'static str,
    current: String,
    choices: Vec<(T, String)>,
    view: WeakEntity<MainView>,
    pick: impl Fn(&mut MainView, T, &mut Context<MainView>) + Clone + 'static,
) -> impl IntoElement {
    nav::button(id).small().icon(icon("chevron-down")).label(current).dropdown_menu(move |mut menu, _, _| {
        for (value, label) in choices.clone() {
            let (view, pick) = (view.clone(), pick.clone());
            menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                let _ = view.update(cx, |this, cx| pick(this, value, cx));
            }));
        }
        menu
    })
}

fn version_text(rule: VersionRule, version: Option<&str>) -> String {
    tr(rule.text(), &[("version", version.filter(|v| !v.is_empty()).unwrap_or("?").to_string())])
}

fn source_text(source: SourceType) -> String {
    SOURCES.iter().find(|(s, _)| *s == source).map_or_else(|| t("Unknown"), |(_, text)| t(text))
}

/// The one value `of` has for every member, else "Various".
fn common<T: PartialEq>(members: &[&Member], of: impl Fn(&Member) -> T, text: impl Fn(T) -> String) -> String {
    let mut values = members.iter().map(|m| of(m));
    match values.next() {
        Some(first) if values.all(|v| v == first) => text(first),
        _ => t("Various"),
    }
}

impl MainView {
    fn workshop_typed(&mut self, ev: &InputEvent, cx: &mut Context<Self>) {
        match ev {
            InputEvent::Change => {
                self.workshop.typed = Some(Instant::now());
                cx.notify();
            }
            InputEvent::Blur | InputEvent::PressEnter { .. } => self.save_workshop_fields(true, cx),
            _ => {}
        }
    }

    /// Save what was typed on the edit page, `now` or after a pause.
    pub fn save_workshop_fields(&mut self, now: bool, cx: &mut Context<Self>) {
        if !self.workshop.typed.is_some_and(|at| now || at.elapsed() >= SAVE_DELAY) {
            return;
        }
        self.workshop.typed = None;
        let ui = &self.workshop;
        let line = |e: &Entity<InputState>| e.read(cx).value().trim().to_string();
        let mut results = Vec::new();
        if let Some(id) = &ui.fields_for {
            let (name, summary, instructions) = (line(&ui.name), line(&ui.summary), ui.instructions.read(cx).value().to_string());
            results.push(self.engine.edit_collection(id, |c| {
                // A name that doesn't fit yet is marked next to the field.
                if check_name(&name).is_ok() {
                    c.name = name;
                }
                c.summary = summary;
                c.instructions = instructions;
            }));
        }
        if let Some((id, member)) = &ui.member_for {
            let (url, how, phase) = (line(&ui.url), line(&ui.download_instructions), line(&ui.phase).parse().ok());
            let instructions = ui.mod_instructions.read(cx).value().to_string();
            results.push(self.engine.edit_collection(id, |c| {
                if let Some(m) = c.member_mut(member) {
                    m.url = url;
                    m.download_instructions = how;
                    m.instructions = instructions;
                    m.phase = phase.unwrap_or(m.phase);
                }
            }));
        }
        for e in results.into_iter().filter_map(Result::err) {
            // The collection may be gone by now.
            tracing::warn!("saving a collection's texts: {e:#}");
        }
        cx.notify();
    }

    pub fn open_workshop_collection(&mut self, id: &str, cx: &mut Context<Self>) {
        self.save_workshop_fields(true, cx);
        self.selected_collection = None;
        self.workshop.shown = true;
        self.workshop.editing = Some(id.to_string());
        self.workshop.tab = EditTab::Mods;
        self.workshop.picked = Picked::default();
        self.workshop.fields_for = None;
        self.workshop.member_for = None;
        cx.notify();
    }

    /// Change the picked mods of the collection being edited.
    fn edit_members(&mut self, change: impl Fn(&mut Member), cx: &mut Context<Self>) {
        self.save_workshop_fields(true, cx);
        let Some(id) = self.workshop.editing.clone() else { return };
        let picked = &self.workshop.picked.ids;
        let result = self.engine.edit_collection(&id, |c| c.members.iter_mut().filter(|m| picked.contains(&m.mod_id)).for_each(change));
        self.workshop.member_for = None;
        self.report(result);
        cx.notify();
    }

    fn report(&self, result: anyhow::Result<()>) {
        if let Err(e) = result {
            self.engine.notify(Level::Error, format!("{e:#}"));
        }
    }

    /// "Added Collections" and "Workshop" over the list page.
    pub(crate) fn collection_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let p = palette();
        let shown = self.workshop.shown;
        div().flex().flex_row().gap_4().px_6().border_b_1().border_color(p.stroke_weak).children([("Added Collections", false), ("Workshop", true)].map(|(label, workshop)| {
            let active = shown == workshop;
            div()
                .id(label)
                .py_3()
                .cursor_pointer()
                .text_size(px(14.))
                .border_b_2()
                .border_color(if active { p.primary } else { transparent_black() })
                .text_color(if active { p.text_strong } else { p.text_subdued })
                .hover(|s| s.text_color(p.text_strong))
                .child(t(label))
                .nav()
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.workshop.shown = workshop;
                    cx.notify();
                }))
        }))
    }

    /// The Workshop tab: "Create a collection" and the user's collections.
    pub(crate) fn render_workshop(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let job = self.render_workshop_job(cx);
        let (collections, can_quick) = {
            let s = self.engine.snapshot();
            let nexus = s.game_state.mods.values().any(|m| m.enabled && m.nexus.is_some());
            (s.workshop.collections.values().cloned().collect::<Vec<_>>(), nexus)
        };
        let card = |id: &'static str, ic: &str, title: &str, text: &str| {
            panel()
                .id(id)
                .flex_1()
                .min_w(px(200.))
                .p_4()
                .flex()
                .flex_col()
                .gap_2()
                .cursor_pointer()
                .hover(|s| s.border_color(p.primary))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(icon(ic).with_size(px(18.)).text_color(p.primary))
                        .child(div().text_size(px(14.)).font_weight(FontWeight::MEDIUM).child(t(title))),
                )
                .child(div().text_size(px(12.)).text_color(p.text_subdued).child(t(text)))
        };
        let create = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().text_size(px(14.)).font_weight(FontWeight::MEDIUM).child(t("Create a collection")))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_3()
                    .child(
                        card("create-profile", "users", "From Profile", "Create a collection containing the mods enabled in your current profile.")
                            .nav()
                            .on_click(cx.listener(|this, _: &ClickEvent, _, _| this.engine.make_profile_collection(None))),
                    )
                    .child(
                        card("create-empty", "folder-plus", "Empty", "Create an empty collection which you can manually add mods to.")
                            .nav()
                            .on_click(cx.listener(|this, _: &ClickEvent, _, _| this.engine.make_empty_collection())),
                    )
                    .when(can_quick, |d| {
                        d.child(
                            card("create-quick", "zap", "Quick Collection", "A backup of your mods from Nexus Mods, for easy import on another PC.")
                                .nav()
                                .on_click(cx.listener(|this, _: &ClickEvent, _, _| this.engine.make_quick_collection())),
                        )
                    }),
            );
        let tiles = collections.into_iter().map(|c| {
            let id = c.id.clone();
            let status = match &c.uploaded {
                Some(_) => (t("Uploaded"), p.success_weak),
                None => (t("Not uploaded"), p.status_disabled),
            };
            div()
                .id(SharedString::from(format!("workshop-{}", c.id)))
                .rounded(px(8.))
                .cursor_pointer()
                .hover(|s| s.border_2().border_color(p.legacy_orange))
                .nav()
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.open_workshop_collection(&id, cx)))
                .child(
                    tile_art(&c.id, &c.name, &c.author, c.uploaded.as_ref().map_or(0, |u| u.revision), c.members.len(), Some((&status.0, status.1)))
                        .w(px(230.))
                        .h(px(288.)),
                )
        });
        page_body("workshop-body")
            .children(job)
            .child(create)
            .child(div().flex().flex_row().flex_wrap().gap_3().children(tiles))
            .into_any_element()
    }

    /// Building or uploading, with "Cancel".
    fn render_workshop_job(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = palette();
        let job = self.engine.snapshot().workshop.job.clone()?;
        let (done, total) = job.progress;
        let uploading = job.title == "Uploading Collection";
        let text = if uploading { format!("{} / {}", crate::fmt::bytes(done), crate::fmt::bytes(total)) } else { job.message.clone() };
        let stopping = job.cancel.load(std::sync::atomic::Ordering::Relaxed);
        Some(
            panel()
                .p_4()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_3()
                        .child(div().text_size(px(14.)).font_weight(FontWeight::MEDIUM).child(t(job.title)))
                        .child(div().flex_1().min_w_0().truncate().text_size(px(12.)).text_color(p.text_subdued).child(text))
                        .child(
                            nav::button("workshop-cancel")
                                .ghost()
                                .small()
                                .label(t(if stopping { "Cancelling…" } else { "Cancel" }))
                                .disabled(stopping)
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.engine.cancel_workshop_job();
                                    cx.notify();
                                })),
                        ),
                )
                .child(progress_bar(if total == 0 { 0. } else { done as f32 / total as f32 }, p.legacy_orange))
                .into_any_element(),
        )
    }

    /// "Export": a `.7z` file where the user picks.
    fn export_workshop_collection(&mut self, c: &WorkshopCollection, cx: &mut Context<Self>) {
        self.save_workshop_fields(true, cx);
        let dir = dirs::document_dir().or_else(dirs::home_dir).unwrap_or_else(|| self.engine.paths.root.clone());
        let name = format!("{}.7z", vortex_core::fsops::sanitize_file_name(&c.name));
        let rx = self.prompt_for_new_path(&dir, Some(&name), cx);
        let (engine, id) = (self.engine.clone(), c.id.clone());
        cx.spawn(async move |_, _| {
            if let Ok(Ok(Some(path))) = rx.await {
                engine.export_collection(&id, path);
            }
        })
        .detach();
    }

    /// Put the collection's and the picked mod's texts into the fields.
    fn load_workshop_fields(&mut self, c: &WorkshopCollection, window: &mut Window, cx: &mut Context<Self>) {
        if self.workshop.fields_for.as_ref() != Some(&c.id) {
            let ui = &mut self.workshop;
            ui.name.update(cx, |s, cx| s.set_value(c.name.clone(), window, cx));
            ui.summary.update(cx, |s, cx| s.set_value(c.summary.clone(), window, cx));
            ui.instructions.update(cx, |s, cx| s.set_value(c.instructions.clone(), window, cx));
            ui.fields_for = Some(c.id.clone());
        }
        let one = self.workshop.picked.ids.first().filter(|_| self.workshop.picked.ids.len() == 1);
        let key = one.map(|m| (c.id.clone(), m.clone()));
        if self.workshop.member_for != key {
            let ui = &mut self.workshop;
            if let Some(m) = key.as_ref().and_then(|(_, m)| c.member(m)) {
                ui.url.update(cx, |s, cx| s.set_value(m.url.clone(), window, cx));
                ui.download_instructions.update(cx, |s, cx| s.set_value(m.download_instructions.clone(), window, cx));
                ui.mod_instructions.update(cx, |s, cx| s.set_value(m.instructions.clone(), window, cx));
                ui.phase.update(cx, |s, cx| s.set_value(m.phase.to_string(), window, cx));
            }
            ui.member_for = key;
        }
    }

    /// "Edit Collection".
    pub(crate) fn render_workshop_edit(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = palette();
        let gamebryo = self.engine.game().is_some_and(|g| g.loot().is_some());
        let (c, logged_in, busy) = {
            let s = self.engine.snapshot();
            (s.workshop.collections.get(id)?.clone(), s.user.is_some(), s.workshop.job.is_some())
        };
        self.load_workshop_fields(&c, window, cx);

        // The profile "Update Collection" takes its mods from.
        let profile = {
            let s = self.engine.snapshot();
            let all = &s.workshop.collections;
            let found = s.game_state.profiles.values().find(|pr| vortex_core::collections::workshop::collection_of_profile(all, &pr.id).is_some_and(|l| l.id == c.id));
            found.map(|pr| (pr.id.clone(), pr.name.clone()))
        };
        let no_upload = match () {
            () if c.members.is_empty() => Some(t("Can't upload an empty collection")),
            () if !logged_in => Some(t("You have to be logged into nexusmods.com to upload collections.")),
            () => None,
        };
        let actions = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .justify_end()
            .gap_1()
            .when_some(c.uploaded.clone(), |d, u| {
                let domain = self.engine.game().map(|g| g.nexus_domain()).unwrap_or_default();
                let url = format!("https://www.nexusmods.com/games/{domain}/collections/{}/revisions/{}", u.slug, u.revision);
                d.child(nav::button("workshop-site").ghost().small().icon(icon("external-link")).label(t("View Site")).on_click(move |_, _, cx| cx.open_url(&url)))
            })
            .when_some(profile, |d, (profile, name)| {
                d.child(
                    nav::button("workshop-update")
                        .ghost()
                        .small()
                        .icon(icon("refresh-cw"))
                        .label(t("Update Collection"))
                        .tooltip(tr("Take the mods enabled in the profile \"{{name}}\"", &[("name", name)]))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, _| this.engine.make_profile_collection(Some(&profile)))),
                )
            })
            .child({
                let id = c.id.clone();
                nav::button("workshop-remove")
                    .ghost()
                    .small()
                    .icon(icon("trash"))
                    .label(t("Remove"))
                    .tooltip(t("Remove this collection"))
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, _| this.engine.ask_remove_workshop_collection(&id)))
            })
            .child({
                let c = c.clone();
                nav::button("workshop-export")
                    .small()
                    .icon(icon("archive"))
                    .label(t("Export"))
                    .tooltip(t("Save the collection as a file others can install"))
                    .disabled(busy || c.members.is_empty())
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.export_workshop_collection(&c, cx)))
            })
            .child({
                let id = c.id.clone();
                nav::button("workshop-upload")
                    .primary()
                    .small()
                    .icon(icon("upload"))
                    .label(t(if c.uploaded.is_some() { "Upload Update" } else { "Upload New" }))
                    .disabled(busy || no_upload.is_some())
                    .tooltip(no_upload.unwrap_or_else(|| t("Upload to Nexus Mods")))
                    // Asks first: nothing is sent on this click.
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.save_workshop_fields(true, cx);
                        this.engine.upload_collection(&id);
                    }))
            });

        let back = div()
            .id("workshop-back")
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_6()
            .pt_3()
            .text_size(px(12.))
            .text_color(p.primary)
            .cursor_pointer()
            .hover(|s| s.text_color(p.primary_hover))
            .child(icon("chevron-left").with_size(px(14.)))
            .child(t("View all collections"))
            .nav()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.save_workshop_fields(true, cx);
                this.workshop.editing = None;
                cx.notify();
            }));

        let typed_name = self.workshop.name.read(cx).value().trim().to_string();
        let name_hint = check_name(&typed_name).err().map(|e| e.to_string());
        let toggle = |id: &'static str, label: &str, tip: String, on: bool| Switch::new(id).label(t(label)).tooltip(tip).checked(on);
        let new_profile = {
            let id = c.id.clone();
            nav::control(
                toggle("recommend-profile", "Recommend new profile", t("Suggests installing this collection into its own profile"), c.recommend_new_profile).on_click(
                    cx.listener(move |this, on: &bool, _, cx| {
                        let result = this.engine.edit_collection(&id, |c| c.recommend_new_profile = *on);
                        this.report(result);
                        cx.notify();
                    }),
                ),
            )
        };
        let plugin_rules = gamebryo.then(|| {
            let id = c.id.clone();
            nav::control(
                toggle("exclude-rules", "Exclude plugin rules", t("Your own plugin rules and groups stay out of the collection"), c.exclude_plugin_rules).on_click(
                    cx.listener(move |this, on: &bool, _, cx| {
                        let result = this.engine.edit_collection(&id, |c| c.exclude_plugin_rules = *on);
                        this.report(result);
                        cx.notify();
                    }),
                ),
            )
        });
        let fields = div()
            .px_6()
            .py_3()
            .flex()
            .flex_col()
            .gap_2()
            .children(self.render_workshop_job(cx))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_3()
                    .child(div().w(px(280.)).child(nav::text_field(Input::new(&self.workshop.name))))
                    .child(div().flex_1().child(nav::text_field(Input::new(&self.workshop.summary)))),
            )
            .when_some(name_hint, |d, hint| d.child(div().text_size(px(12.)).text_color(p.danger).child(hint)))
            .child(div().flex().flex_row().gap_6().text_size(px(12.)).child(new_profile).children(plugin_rules));

        let current = self.workshop.tab;
        let tabs = [
            (EditTab::Mods, format!("{} ({})", t("Mods"), c.members.len())),
            (EditTab::Rules, t("Mod Rules")),
            (EditTab::Instructions, t("Collection Instructions")),
            (EditTab::Tools, t("Tools")),
        ];
        let tabs = div().flex().flex_row().gap_4().px_6().border_b_1().border_color(p.stroke_weak).children(tabs.map(|(tab, label)| {
            let active = tab == current;
            div()
                .id(SharedString::from(format!("workshop-tab-{tab:?}")))
                .py_2()
                .cursor_pointer()
                .text_size(px(13.))
                .border_b_2()
                .border_color(if active { p.primary } else { transparent_black() })
                .text_color(if active { p.text_strong } else { p.text_subdued })
                .hover(|s| s.text_color(p.text_strong))
                .child(label)
                .nav()
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.save_workshop_fields(true, cx);
                    this.workshop.tab = tab;
                    cx.notify();
                }))
        }));
        let body = match current {
            EditTab::Mods => self.render_workshop_mods(&c, cx),
            EditTab::Rules => self.render_workshop_rules(&c, cx),
            EditTab::Instructions => page_body("workshop-instructions")
                .child(div().text_size(px(12.)).text_color(p.text_subdued).child(t("These instructions are shown before the collection is installed.")))
                .child(nav::text_field(Textarea::new(&self.workshop.instructions).h(px(360.))))
                .into_any_element(),
            EditTab::Tools => self.render_workshop_tools(&c, cx),
        };
        let title = format!("{} / {}", t("Edit Collection"), c.name);
        Some(
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(back)
                .child(page_header("library", title, "Set up your mod collection's rules and site preferences.", actions))
                .child(fields)
                .child(tabs)
                .child(div().flex_1().min_h_0().flex().flex_col().child(body))
                .into_any_element(),
        )
    }

    fn render_workshop_mods(&mut self, c: &WorkshopCollection, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let filter = self.workshop.filter.read(cx).value().trim().to_lowercase();
        let mut rows: Vec<(&str, &str)> =
            c.members.iter().filter(|m| m.name.to_lowercase().contains(&filter)).map(|m| (m.name.as_str(), m.mod_id.as_str())).collect();
        rows.sort_by_key(|(name, _)| name.to_lowercase());
        self.workshop.rows = rows.into_iter().map(|(_, id)| id.to_string()).collect();
        self.workshop.picked.ids.retain(|id| c.member(id).is_some());

        let bar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_4()
            .py_2()
            .child(div().w(px(240.)).child(nav::text_field(Input::new(&self.workshop.filter).small().cleanable(true))))
            .child(div().flex_1())
            .child(nav::button("workshop-add-mods").small().icon(icon("plus")).label(t("Add more mods")).on_click(cx.listener(
                |this, _: &ClickEvent, window, cx| {
                    this.workshop.adding = true;
                    this.workshop.add_picked = Picked::default();
                    this.workshop.add_filter.update(cx, |s, cx| s.set_value("", window, cx));
                    cx.notify();
                },
            )));
        if c.members.is_empty() {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .child(bar)
                .child(div().flex_1().child(empty_state("puzzle", t("There are no mods in this collection"), "")))
                .into_any_element();
        }
        let head = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .px_4()
            .h(px(30.))
            .border_b_1()
            .border_color(p.stroke_weak)
            .child(div().w(px(18.)))
            .child(div().flex_1().min_w_0().child(th(t("Name"))))
            .child(div().w(px(70.)).child(th(t("Required"))))
            .child(div().w(px(140.)).child(th(t("Version"))))
            .child(div().w(px(130.)).child(th(t("Source"))))
            .child(div().w(px(130.)).child(th(t("Install Type"))));
        let table = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(bar)
            .child(head)
            .child(div().flex_1().min_h_0().child(nav::list(
                uniform_list(
                    "workshop-mods",
                    self.workshop.rows.len(),
                    cx.processor(|this, range: Range<usize>, _window, cx| this.render_workshop_rows(range, cx)),
                )
                .size_full(),
            )));
        div().size_full().flex().flex_row().child(table).children(self.render_workshop_member(c, cx)).into_any_element()
    }

    fn render_workshop_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = palette();
        let Some(id) = self.workshop.editing.clone() else { return Vec::new() };
        let rows: Vec<(Member, Option<String>, Vec<&'static str>)> = {
            let s = self.engine.snapshot();
            let Some(c) = s.workshop.collections.get(&id) else { return Vec::new() };
            let shown = self.workshop.rows.get(range).unwrap_or_default();
            shown
                .iter()
                .filter_map(|r| c.member(r))
                .map(|m| {
                    let entry = m.find(&s.game_state.mods);
                    let trouble = entry.map(|e| problems(m, e).iter().map(|p| p.summary).collect()).unwrap_or_else(|| vec!["This mod is no longer installed"]);
                    (m.clone(), entry.and_then(|e| e.version.clone()), trouble)
                })
                .collect()
        };
        rows.into_iter()
            .map(|(m, version, trouble)| {
                let picked = self.workshop.picked.ids.contains(&m.mod_id);
                let mod_id = m.mod_id.clone();
                let required = {
                    let (id, mod_id) = (id.clone(), m.mod_id.clone());
                    nav::control(Switch::new(SharedString::from(format!("required-{mod_id}"))).small().checked(!m.optional).on_click(cx.listener(
                        move |this, on: &bool, _, cx| {
                            let result = this.engine.edit_collection(&id, |c| {
                                if let Some(m) = c.member_mut(&mod_id) {
                                    m.optional = !on;
                                }
                            });
                            this.report(result);
                            cx.notify();
                        },
                    )))
                };
                let warning = (!trouble.is_empty()).then(|| {
                    let tip = trouble.iter().map(|t| crate::i18n::t(t)).collect::<Vec<_>>().join("\n");
                    div()
                        .id(SharedString::from(format!("trouble-{}", m.mod_id)))
                        .text_color(p.warning)
                        .child(icon("triangle-alert").with_size(px(14.)))
                        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                });
                div()
                    .id(SharedString::from(format!("member-{}", m.mod_id)))
                    .h(px(ROW_H))
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .px_4()
                    .text_size(px(13.))
                    .cursor_pointer()
                    .when(picked, |d| d.bg(p.surface_high))
                    .when(!picked, |d| d.hover(|s| s.bg(p.surface_mid)))
                    .nav()
                    .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                        this.save_workshop_fields(true, cx);
                        let ui = &mut this.workshop;
                        ui.picked.click(&ui.rows, &mod_id, ev.modifiers().shift, ev.modifiers().secondary(cx));
                        cx.notify();
                    }))
                    .child(div().w(px(18.)).children(warning))
                    .child(div().flex_1().min_w_0().truncate().child(m.name.clone()))
                    // The switch is not a click on the row.
                    .child(div().id("required").w(px(70.)).on_click(|_, _, cx| cx.stop_propagation()).child(required))
                    .child(div().w(px(140.)).truncate().text_color(p.text_subdued).child(version_text(m.version, version.as_deref())))
                    .child(div().w(px(130.)).truncate().text_color(p.text_subdued).child(source_text(m.source)))
                    .child(div().w(px(130.)).truncate().text_color(p.text_subdued).child(t(m.install.text())))
                    .into_any_element()
            })
            .collect()
    }

    /// The panel with the settings of the picked mods.
    fn render_workshop_member(&mut self, c: &WorkshopCollection, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = palette();
        let members: Vec<&Member> = c.members.iter().filter(|m| self.workshop.picked.ids.contains(&m.mod_id)).collect();
        let first = *members.first()?;
        let single = members.len() == 1;
        let entry: Option<ModEntry> = first.find(&self.engine.snapshot().game_state.mods).cloned();
        let version = entry.as_ref().and_then(|e| e.version.clone()).filter(|_| single);
        let view = cx.entity().downgrade();
        let title = if single { first.name.clone() } else { tr("{{ count }} mods selected", &[("count", members.len().to_string())]) };

        let field = |label: &str, control: AnyElement| {
            div().flex().flex_col().gap_1().child(div().text_size(px(12.)).text_color(p.text_subdued).child(t(label))).child(control)
        };
        let version_choice = choice(
            "member-version",
            common(&members, |m| m.version, |v| version_text(v, version.as_deref())),
            VersionRule::ALL.map(|v| (v, version_text(v, version.as_deref()))).to_vec(),
            view.clone(),
            |this, v, cx| this.edit_members(|m| m.version = v, cx),
        );
        let source_choice = choice(
            "member-source",
            common(&members, |m| m.source, source_text),
            SOURCES.map(|(s, text)| (s, t(text))).to_vec(),
            view.clone(),
            |this, s, cx| this.edit_members(|m| m.source = s, cx),
        );
        let install_choice = choice(
            "member-install",
            common(&members, |m| m.install, |i| t(i.text())),
            InstallMode::ALL.map(|i| (i, t(i.text()))).to_vec(),
            view,
            |this, i, cx| this.edit_members(|m| m.install = i, cx),
        );
        let switch = |id: &'static str, label: &str, tip: String, on: bool| Switch::new(id).label(t(label)).tooltip(tip).checked(on);
        let required = nav::control(
            switch("member-required", "Required", t("Whether the entire collection will fail if this mod is missing"), members.iter().all(|m| !m.optional))
                .on_click(cx.listener(|this, on: &bool, _, cx| this.edit_members(|m| m.optional = !on, cx))),
        );
        let patching = nav::control(
            switch("member-patching", "Binary Patching", t("Your changes to this mod's files go along as patches"), members.iter().all(|m| m.save_edits))
                .on_click(cx.listener(|this, on: &bool, _, cx| this.edit_members(|m| m.save_edits = *on, cx))),
        );
        let overrides = entry.as_ref().filter(|e| single && !e.file_overrides.is_empty()).map(|e| {
            let label = format!("{} ({})", t("File Overrides"), e.file_overrides.len());
            nav::control(
                Switch::new("member-overrides")
                    .label(label)
                    .tooltip(t("The files of this mod that are not deployed are left out for users too"))
                    .checked(first.file_overrides)
                    .on_click(cx.listener(|this, on: &bool, _, cx| this.edit_members(|m| m.file_overrides = *on, cx))),
            )
        });
        let web = single && matches!(first.source, SourceType::Browse | SourceType::Direct);
        let trouble = match &entry {
            Some(e) if single => problems(first, e),
            _ => Vec::new(),
        };
        let texts = single.then(|| {
            div()
                .flex()
                .flex_col()
                .gap_3()
                .when(web, |d| {
                    d.child(field("URL", nav::text_field(Input::new(&self.workshop.url).small()).into_any_element()))
                        .child(field("Download instructions", nav::text_field(Input::new(&self.workshop.download_instructions).small()).into_any_element()))
                })
                .when(!first.optional, |d| d.child(field("Phase", nav::text_field(Input::new(&self.workshop.phase).small()).into_any_element())))
                .child(field("Instructions", nav::text_field(Textarea::new(&self.workshop.mod_instructions).h(px(96.))).into_any_element()))
        });
        let remove = nav::button("member-remove").ghost().small().icon(icon("trash")).label(t("Remove from collection")).on_click(cx.listener(
            |this, _: &ClickEvent, _, cx| {
                let Some(id) = this.workshop.editing.clone() else { return };
                this.workshop.member_for = None;
                let picked: Vec<String> = std::mem::take(&mut this.workshop.picked).ids.into_iter().collect();
                let result = this.engine.remove_from_collection(&id, &picked);
                this.report(result);
                cx.notify();
            },
        ));
        Some(
            div()
                .id("workshop-member")
                .w(px(330.))
                .flex_shrink_0()
                .h_full()
                .overflow_y_scroll()
                .nav_scroll()
                .border_l_1()
                .border_color(p.stroke_weak)
                .p_4()
                .flex()
                .flex_col()
                .gap_3()
                .child(div().text_size(px(15.)).font_weight(FontWeight::MEDIUM).child(title))
                .when(entry.is_none(), |d| d.child(div().text_size(px(12.)).text_color(p.warning).child(t("This mod is no longer installed"))))
                .child(required)
                .child(field("Version", version_choice.into_any_element()))
                .child(field("Source", source_choice.into_any_element()))
                .child(field("Install Type", install_choice.into_any_element()))
                .child(patching)
                .children(overrides)
                .children(texts)
                .children(trouble.into_iter().map(|t| {
                    div()
                        .p_3()
                        .rounded(px(4.))
                        .bg(p.panel_dark)
                        .flex()
                        .flex_col()
                        .gap_1()
                        .text_size(px(12.))
                        .child(div().text_color(p.warning).font_weight(FontWeight::MEDIUM).child(crate::i18n::t(t.summary)))
                        .child(div().text_color(p.text_subdued).child(crate::i18n::t(t.message)))
                }))
                .child(div().flex().child(remove))
                .into_any_element(),
        )
    }

    fn render_workshop_rules(&mut self, c: &WorkshopCollection, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let rules = self.engine.collection_rules(&c.id);
        if rules.is_empty() {
            return empty_state("arrow-down-up", t("There are no rules between the mods in this collection"), "").into_any_element();
        }
        let rows = rules.into_iter().map(|r| {
            let (collection, rule) = (c.id.clone(), r.id.clone());
            let verb = t(match r.kind {
                vortex_core::state::RuleKind::Before => "Before",
                vortex_core::state::RuleKind::After => "After",
                vortex_core::state::RuleKind::Conflicts => "Conflicts",
                _ => "Provides",
            });
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .text_size(px(13.))
                .child(nav::control(Switch::new(SharedString::from(format!("rule-{}", r.id))).small().checked(r.enabled).on_click(cx.listener(
                    move |this, on: &bool, _, cx| {
                        let result = this.engine.edit_collection(&collection, |c| {
                            if *on {
                                c.disabled_rules.remove(&rule);
                            } else {
                                c.disabled_rules.insert(rule.clone());
                            }
                        });
                        this.report(result);
                        cx.notify();
                    },
                ))))
                .child(div().flex_1().min_w_0().truncate().child(r.source))
                .child(div().w(px(80.)).text_color(p.text_subdued).child(verb))
                .child(div().flex_1().min_w_0().truncate().child(r.reference))
        });
        page_body("workshop-rules")
            .child(div().text_size(px(12.)).text_color(p.text_subdued).child(t(
                "By default the collection will include all custom rules you have created for the included mods so that your users get the same conflict resolution. Here you can disable individual rules.",
            )))
            .child(div().flex().flex_col().gap_2().children(rows))
            .into_any_element()
    }

    fn render_workshop_tools(&mut self, c: &WorkshopCollection, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let tools: Vec<_> = self.engine.snapshot().tools.iter().filter(|t| t.custom && !t.hidden).cloned().collect();
        if tools.is_empty() {
            return empty_state("settings-2", t("You have not added custom tools to this game"), "").into_any_element();
        }
        let rows = tools.into_iter().map(|tool| {
            let (collection, id) = (c.id.clone(), tool.id.clone());
            div()
                .flex()
                .flex_col()
                .child(nav::control(
                    Checkbox::new(SharedString::from(format!("workshop-tool-{}", tool.id))).label(tool.name.clone()).checked(c.included_tools.contains(&tool.id)).on_click(
                        cx.listener(move |this, on: &bool, _, cx| {
                            let result = this.engine.edit_collection(&collection, |c| {
                                if *on {
                                    c.included_tools.insert(id.clone());
                                } else {
                                    c.included_tools.remove(&id);
                                }
                            });
                            this.report(result);
                            cx.notify();
                        }),
                    ),
                ))
                .children(tool.path.map(|path| div().pl_6().text_size(px(12.)).text_color(p.text_subdued).child(path.display().to_string())))
        });
        page_body("workshop-tools")
            .child(div().text_size(px(12.)).text_color(p.text_subdued).child(t(
                "Select tools you want to be included in the collection. Please note that the tools themselves will not be included, only the configuration.",
            )))
            .child(div().flex().flex_col().gap_3().children(rows))
            .into_any_element()
    }

    /// "Add mods to the collection" (upstream `AddModsDialog`).
    pub fn render_workshop_add(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = palette();
        let id = self.workshop.editing.clone().filter(|_| self.workshop.adding && self.page == crate::app::Page::Collections)?;
        let filter = self.workshop.add_filter.read(cx).value().trim().to_lowercase();
        let mut rows: Vec<(String, String)> = {
            let s = self.engine.snapshot();
            let c = s.workshop.collections.get(&id)?;
            let known: BTreeSet<&str> = c.members.iter().map(|m| m.mod_id.as_str()).collect();
            let mods = s.game_state.mods.values().filter(|m| m.mod_type != "collection" && !known.contains(m.id.as_str()));
            mods.map(|m| (vortex_core::mod_meta::display_name(m).to_string(), m.id.clone())).filter(|(n, _)| n.to_lowercase().contains(&filter)).collect()
        };
        rows.sort_by_key(|(name, _)| name.to_lowercase());
        self.workshop.add_rows = rows.into_iter().map(|(_, id)| id).collect();
        let picked = self.workshop.add_picked.ids.len();
        let close = |this: &mut Self, cx: &mut Context<Self>| {
            this.workshop.adding = false;
            cx.notify();
        };
        let dialog = modal("workshop-add", 640., t("Add mods to collection"))
            .child(div().text_size(px(13.)).text_color(p.text_subdued).child(t(
                "Select (click, shift-click, ...) installed mods you want to add to your collection below:",
            )))
            .child(nav::text_field(Input::new(&self.workshop.add_filter).cleanable(true)))
            .child(
                div().h(px(360.)).bg(p.panel_dark).rounded(px(4.)).child(nav::list(
                    uniform_list(
                        "workshop-add-mods",
                        self.workshop.add_rows.len(),
                        cx.processor(|this, range: Range<usize>, _window, cx| this.render_workshop_add_rows(range, cx)),
                    )
                    .size_full(),
                )),
            )
            .child(
                footer()
                    .child(nav::button("workshop-add-cancel").ghost().label(t("Cancel")).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| close(this, cx))))
                    .child(
                        nav::button("workshop-add-done")
                            .primary()
                            .label(if picked > 0 { format!("{} ({picked})", t("Add Selection")) } else { t("Add Selection") })
                            .disabled(picked == 0)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                let picked: Vec<String> = std::mem::take(&mut this.workshop.add_picked).ids.into_iter().collect();
                                let result = this.engine.add_to_collection(&id, &picked);
                                this.report(result);
                                close(this, cx);
                            })),
                    ),
            );
        Some(scrim("workshop-add-scrim", dialog).into_any_element())
    }

    fn render_workshop_add_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = palette();
        let rows: Vec<ModEntry> = {
            let s = self.engine.snapshot();
            let ids = self.workshop.add_rows.get(range).unwrap_or_default();
            ids.iter().filter_map(|id| s.game_state.mods.get(id)).cloned().collect()
        };
        rows.into_iter()
            .map(|m| {
                let picked = self.workshop.add_picked.ids.contains(&m.id);
                let id = m.id.clone();
                div()
                    .id(SharedString::from(format!("add-{}", m.id)))
                    .h(px(30.))
                    .w_full()
                    .px_3()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .text_size(px(13.))
                    .cursor_pointer()
                    .when(picked, |d| d.bg(p.surface_high))
                    .when(!picked, |d| d.hover(|s| s.bg(p.surface_mid)))
                    .child(div().flex_1().min_w_0().truncate().child(vortex_core::mod_meta::display_name(&m).to_string()))
                    .child(div().text_color(p.text_subdued).child(m.version.clone().unwrap_or_default()))
                    .nav()
                    .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                        let ui = &mut this.workshop;
                        ui.add_picked.click(&ui.add_rows, &id, ev.modifiers().shift, ev.modifiers().secondary(cx));
                        cx.notify();
                    }))
                    .into_any_element()
            })
            .collect()
    }

    /// "Init Collection" or "Update Collection", and "Link Collection", for a
    /// profile's row.
    pub(crate) fn profile_collection_actions(&self, profile: &str, cx: &mut Context<Self>) -> AnyElement {
        let (known, any) = {
            let s = self.engine.snapshot();
            let all = &s.workshop.collections;
            (vortex_core::collections::workshop::collection_of_profile(all, profile).is_some(), !all.is_empty())
        };
        let (a, b) = (profile.to_string(), profile.to_string());
        div()
            .flex()
            .flex_row()
            .gap_1()
            .child(
                nav::button(SharedString::from(format!("profile-collection-{profile}")))
                    .ghost()
                    .small()
                    .icon(icon("layers"))
                    .label(t(if known { "Update Collection" } else { "Init Collection" }))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, _| this.engine.make_profile_collection(Some(&a)))),
            )
            .when(any, |d| {
                d.child(
                    icon_button(SharedString::from(format!("profile-link-{profile}")), "link", 24.)
                        .tooltip(|window, cx| Tooltip::new(t("Link Collection")).build(window, cx))
                        .nav()
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, _| this.engine.ask_link_profile(&b))),
                )
            })
            .into_any_element()
    }

    /// A collection was made or updated: show it.
    pub(crate) fn show_new_workshop_collection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.engine.take_workshop_open() {
            self.go(crate::app::Page::Collections, window, cx);
            self.open_workshop_collection(&id, cx);
        }
    }

    /// Escape on the edit page's dialog.
    pub(crate) fn close_workshop_overlays(&mut self) {
        self.workshop.adding = false;
    }
}

#[cfg(test)]
mod tests {
    use super::Picked;

    #[test]
    fn rows_are_picked_as_in_the_mods_table() {
        let rows: Vec<String> = ["a", "b", "c", "d"].map(String::from).to_vec();
        let mut picked = Picked::default();
        let ids = |p: &Picked| p.ids.iter().cloned().collect::<String>();
        picked.click(&rows, "b", false, false);
        picked.click(&rows, "d", true, false);
        assert_eq!(ids(&picked), "bcd");
        picked.click(&rows, "a", true, false);
        assert_eq!(ids(&picked), "ab", "from the row clicked first");
        picked.click(&rows, "d", false, true);
        picked.click(&rows, "a", false, true);
        assert_eq!(ids(&picked), "bd");
        picked.click(&rows, "c", false, false);
        assert_eq!(ids(&picked), "c");
    }
}
