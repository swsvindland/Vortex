//! The Mods page's details pane (upstream's table attributes with
//! `placement: 'detail'`): the fields a user can edit (name, version,
//! author, source, category, notes, highlight, description) and what
//! upstream shows about a mod (Nexus Mods ids, installer choices, content,
//! size, times, endorsement, tracking).

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use gpui_kit::component::IndexPath;
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::input::{Input, Textarea};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::searchable_list::SearchableVec;
use gpui_kit::component::select::{Select, SelectEvent, SelectItem, SelectState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Disableable as _, IconName, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use regex::Regex;
use serde_json::{Value, json};
use vortex_core::mod_meta::{self, CONTENT_TYPES, HIGHLIGHT_COLORS, HIGHLIGHT_DEFAULT, HIGHLIGHT_ICONS, MOD_SOURCES};
use vortex_core::nexus::updates::{UpdateState, update_state};
use vortex_core::state::ModEntry;

use crate::app::MainView;
use crate::i18n::t;
use crate::nav::{self, Nav as _};
use crate::pages::collection_dialogs::{footer, scrim};
use crate::pages::mods::{content_icon, highlight_color, highlight_icon};
use crate::pages::mods_table::{self, Ctx};
use crate::theme::palette;
use crate::widgets::{icon, icon_button, label_value};

/// Upstream saves notes five seconds after the last keystroke.
const NOTES_DELAY: Duration = Duration::from_secs(5);

/// A details field edited inline.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Field {
    Name,
    Version,
    Author,
    Uploader,
    UploaderUrl,
    SourceUrl,
}

impl Field {
    /// The attribute it writes (upstream's names).
    fn key(self) -> &'static str {
        match self {
            Field::Name => "customFileName",
            Field::Version => "version",
            Field::Author => "author",
            Field::Uploader => "uploader",
            Field::UploaderUrl => "uploaderUrl",
            Field::SourceUrl => "url",
        }
    }
    fn current(self, m: &ModEntry) -> String {
        match self {
            Field::Name => mod_meta::display_name(m).to_string(),
            Field::Version => m.version.clone().unwrap_or_default(),
            Field::Author => m.author.clone().unwrap_or_default(),
            _ => m.attributes.get(self.key()).and_then(Value::as_str).unwrap_or("").to_string(),
        }
    }
}

/// One choice of the "Category" field.
#[derive(Clone, Debug)]
pub struct CategoryChoice {
    value: String,
    title: SharedString,
}

impl SelectItem for CategoryChoice {
    type Value = String;
    fn title(&self) -> SharedString {
        self.title.clone()
    }
    fn value(&self) -> &String {
        &self.value
    }
}

/// The "Category" field of one mod.
pub struct CategorySelect {
    /// (mod, categories, the mod's category, hide top level) it was built for.
    key: (String, usize, Option<String>, bool),
    state: Entity<SelectState<SearchableVec<CategoryChoice>>>,
    _sub: Subscription,
}

/// BBCode and HTML tags out, line breaks kept: the description as text.
/// Pictures and videos go entirely, what stands in their tags is an address.
pub fn plain_description(text: &str) -> String {
    static MEDIA: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?is)\[img\b[^\]]*\][^\[]*\[/img\]|\[youtube\b[^\]]*\][^\[]*\[/youtube\]").expect("valid regex"));
    static GAPS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n{3,}").expect("valid regex"));
    let text = MEDIA.replace_all(text, "");
    let text = text.replace("<br />", "\n").replace("<br/>", "\n").replace("<br>", "\n");
    let mut out = String::with_capacity(text.len());
    let mut depth = 0usize;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '[' | '<' if chars.peek().is_some_and(|n| n.is_ascii_alphabetic() || *n == '/') => depth += 1,
            ']' | '>' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    let out = out.replace("&amp;", "&").replace("&quot;", "\"").replace("&#39;", "'").replace("&lt;", "<").replace("&gt;", ">");
    let out = out.lines().map(str::trim_end).collect::<Vec<_>>().join("\n");
    GAPS.replace_all(out.trim(), "\n\n").into_owned()
}

/// "{group} = {choices}" per installer group (upstream's "Installer" field).
fn installer_lines(m: &ModEntry) -> Vec<String> {
    let Some(choices) = &m.installer_choices else { return Vec::new() };
    choices
        .options
        .iter()
        .flat_map(|step| step.groups.iter())
        .filter(|g| !g.choices.is_empty())
        .map(|g| format!("{} = {}", g.name, g.choices.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", ")))
        .collect()
}

fn local_time(t: chrono::DateTime<chrono::Utc>) -> String {
    t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M:%S").to_string()
}

impl MainView {
    /// Save typed notes once the user stopped for five seconds, or now.
    pub fn flush_mod_notes(&mut self, now: bool) {
        let due = self.mods_ui.notes_pending.as_ref().is_some_and(|(_, _, at)| now || at.elapsed() >= NOTES_DELAY);
        if due && let Some((id, text, _)) = self.mods_ui.notes_pending.take() {
            self.engine.set_mod_attribute(&[id], "notes", Some(json!(text)));
        }
    }

    fn start_mod_edit(&mut self, id: &str, field: Field, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.engine.snapshot().game_state.mods.get(id).map(|m| field.current(m)).unwrap_or_default();
        self.mods_ui.editing = Some((id.to_string(), field));
        self.mods_ui.edit_input.update(cx, |s, cx| {
            s.set_value(current, window, cx);
            s.focus(window, cx);
        });
        cx.notify();
    }

    /// Enter or leaving the field saves it.
    pub fn commit_mod_edit(&mut self, cx: &mut Context<Self>) {
        let Some((id, field)) = self.mods_ui.editing.take() else { return };
        let value = self.mods_ui.edit_input.read(cx).value().trim().to_string();
        let unchanged = self.engine.snapshot().game_state.mods.get(&id).is_some_and(|m| field.current(m) == value);
        if !unchanged {
            // An empty name goes back to the mod's own.
            self.engine.set_mod_attribute(&[id], field.key(), Some(json!(value)));
        }
        cx.notify();
    }

    /// A field: its value, a pencil to edit it, or the input while editing.
    fn editable_field(&self, label: &'static str, field: Field, m: &ModEntry, cx: &mut Context<Self>) -> Div {
        let p = palette();
        let editing = self.mods_ui.editing.as_ref().is_some_and(|(id, f)| *id == m.id && *f == field);
        if editing {
            return label_value(t(label), nav::text_field(Input::new(&self.mods_ui.edit_input).xsmall()));
        }
        let value = field.current(m);
        let id = m.id.clone();
        label_value(
            t(label),
            div()
                .id(SharedString::from(format!("edit-{label}")))
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .cursor_pointer()
                .child(div().min_w_0().truncate().when(value.is_empty(), |d| d.text_color(p.text_weak)).child(if value.is_empty() { "–".to_string() } else { value }))
                .child(icon("pencil").with_size(px(11.)).text_color(p.text_weak))
                .nav().on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.start_mod_edit(&id, field, window, cx))),
        )
    }

    /// The "Category" field, built again when the mod or the categories change.
    fn category_field(&mut self, m: &ModEntry, ctx: &Ctx, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let current = ctx.category_id(m);
        let cats_ptr = self.engine.snapshot().categories.as_ref().map_or(0, |c| Arc::as_ptr(c) as usize);
        let key = (m.id.clone(), cats_ptr, current.clone(), ctx.hide_top);
        if self.mods_ui.category_select.as_ref().is_none_or(|c| c.key != key) {
            let mut items = vec![CategoryChoice { value: String::new(), title: "".into() }];
            if let Some(cats) = ctx.cats {
                items.extend(
                    vortex_core::categories::choices(cats, ctx.hide_top)
                        .into_iter()
                        .map(|(value, path)| CategoryChoice { value, title: path.into() }),
                );
            }
            let selected = current.as_ref().and_then(|c| items.iter().position(|i| &i.value == c)).map(IndexPath::new);
            let state = cx.new(|cx| SelectState::new(SearchableVec::new(items), selected, window, cx).searchable(true));
            let mod_id = m.id.clone();
            let sub = cx.subscribe_in(&state, window, move |this, _, ev: &SelectEvent<SearchableVec<CategoryChoice>>, _, cx| {
                let SelectEvent::Confirm(value) = ev;
                let value = value.clone().filter(|v| !v.is_empty());
                if let Err(e) = this.engine.set_mods_category(std::slice::from_ref(&mod_id), value) {
                    this.engine.notify(vortex_core::engine::Level::Error, format!("{e:#}"));
                }
                cx.notify();
            });
            self.mods_ui.category_select = Some(CategorySelect { key, state, _sub: sub });
        }
        let Some(select) = &self.mods_ui.category_select else { return div().into_any_element() };
        let no_cats = ctx.cats.is_none_or(|c| c.is_empty());
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(nav::field(Select::new(&select.state).xsmall().placeholder(if no_cats { t("No categories") } else { String::new() }).search_placeholder(t("modsTable::filters::category::search")).menu_width(px(360.))))
            // A collection's category that doesn't exist here.
            .when(current.is_none() && m.category.is_some(), |d| {
                d.child(div().text_size(px(11.)).text_color(palette().text_subdued).child(m.category.clone().unwrap_or_default()))
            })
            .into_any_element()
    }

    pub fn render_mod_details(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = palette();
        let m = self.engine.snapshot().game_state.mods.get(id).cloned()?;
        self.engine.want_mod_info(id);
        // The notes field follows the mod shown.
        if self.mods_ui.notes_for.as_deref() != Some(id) {
            self.flush_mod_notes(true);
            let notes = m.attributes.get("notes").and_then(Value::as_str).unwrap_or("").to_string();
            self.mods_ui.notes.update(cx, |s, cx| s.set_value(notes, window, cx));
            self.mods_ui.notes_for = Some(id.to_string());
        }
        let engine = self.engine.clone();
        let snap = engine.snapshot();
        let ctx = Ctx::new(&snap, true);
        let category = self.category_field(&m, &ctx, window, cx);
        let category_path = ctx.category_path(&m);
        let collection = ctx.collection_name(&m);
        let downloaded = ctx.downloaded_at(&m);
        let tracked = ctx.tracked(&m);
        let long_description = snap.mod_meta.descriptions.get(id).cloned().or_else(|| m.attributes.get("description").and_then(Value::as_str).map(String::from));
        let logged_in = snap.has_api_key;
        let checking = snap.checking_updates;
        drop(ctx);
        drop(snap);

        let staging = self.engine.game().map(|g| self.engine.paths.staging(g.id()).join(&m.id));
        let id_owned = id.to_string();
        let can_reinstall = self.engine.can_reinstall(id);
        let update = update_state(&m);
        let from_nexus = m.nexus.is_some();
        let nexus_url = m.nexus.as_ref().map(|n| format!("{}/{}/mods/{}", vortex_core::nexus::WEBSITE, n.domain, n.mod_id));
        let rules = self.render_mod_rules(&m, cx);
        let warnings: Vec<String> = m
            .attributes
            .get("installWarnings")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).take(8).collect())
            .unwrap_or_default();
        let warnings: Vec<String> = m.partly_usable().map(String::from).into_iter().chain(warnings).collect();
        let short = m.attributes.get("shortDescription").and_then(Value::as_str).filter(|s| !s.is_empty()).map(String::from);
        let installer = installer_lines(&m);
        let source = mod_meta::source_id(&m).map(String::from);
        let content: Vec<String> = m
            .attributes
            .get("content")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
            .unwrap_or_default();
        let enabled_time = mod_meta::time_attr(&m, "enabledTime");
        let endorsed = mod_meta::endorsed(&m).map(String::from);
        // The mod's optional INI edits (upstream `useIniTweaks`). The folder
        // is listed once per mod, not every frame.
        let tweaks: Vec<(String, String, bool)> = {
            static LISTED: std::sync::Mutex<Option<(String, Vec<String>)>> = std::sync::Mutex::new(None);
            let mut listed = LISTED.lock().unwrap_or_else(|e| e.into_inner());
            if listed.as_ref().is_none_or(|(id, _)| id != &m.id) {
                let files = self.engine.mod_ini_tweaks(&m.id).into_iter().map(|(f, _, _)| f).collect();
                *listed = Some((m.id.clone(), files));
            }
            let on = vortex_core::ini_tweaks::enabled(&m.attributes);
            listed
                .as_ref()
                .map(|(_, files)| files.clone())
                .unwrap_or_default()
                .into_iter()
                .map(|f| {
                    let name = vortex_core::ini_tweaks::tweak_name(&f).unwrap_or_else(|| f.clone());
                    let is_on = on.contains(&f);
                    (f, name, is_on)
                })
                .collect()
        };

        let source_menu = {
            let (view, mod_id, current) = (cx.entity().downgrade(), m.id.clone(), source.clone());
            nav::button("details-source").xsmall().ghost().label(mod_meta::source_name(&m)).dropdown_menu(move |mut menu, _, _| {
                for (sid, name) in MOD_SOURCES {
                    let (view, mod_id) = (view.clone(), mod_id.clone());
                    menu = menu.item(PopupMenuItem::new(name).checked(current.as_deref() == Some(sid)).on_click(move |_, _, cx| {
                        let _ = view.update(cx, |this, cx| {
                            this.engine.set_mod_attribute(std::slice::from_ref(&mod_id), "source", Some(json!(sid)));
                            cx.notify();
                        });
                    }));
                }
                let (view, mod_id) = (view.clone(), mod_id.clone());
                menu.item(PopupMenuItem::new(t("None")).checked(current.is_none()).on_click(move |_, _, cx| {
                    let _ = view.update(cx, |this, cx| {
                        this.engine.set_mod_attribute(std::slice::from_ref(&mod_id), "source", None);
                        cx.notify();
                    });
                }))
            })
        };

        let highlight = {
            let current_color = m.attributes.get("color").and_then(Value::as_str).unwrap_or(HIGHLIGHT_DEFAULT).to_string();
            let current_icon = m.attributes.get("icon").and_then(Value::as_str).unwrap_or("highlight").to_string();
            let swatch = |class: &'static str, color: Hsla, k: usize| {
                let mod_id = m.id.clone();
                let selected = current_color == class;
                div()
                    .id(("hl-color", k))
                    .size(px(18.))
                    .rounded(px(4.))
                    .bg(color)
                    .border_1()
                    .border_color(if selected { p.text_strong } else { p.stroke_subdued })
                    .cursor_pointer()
                    .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.engine.set_mod_attribute(std::slice::from_ref(&mod_id), "color", Some(json!(class)));
                        cx.notify();
                    }))
            };
            let mut colors = div().flex().flex_row().flex_wrap().gap_1().child(swatch(HIGHLIGHT_DEFAULT, transparent_black(), 0));
            for (k, (class, value)) in HIGHLIGHT_COLORS.iter().enumerate() {
                colors = colors.child(swatch(class, rgb(*value).into(), k + 1));
            }
            let tint = highlight_color(&m).unwrap_or(p.text_moderate);
            let icons = div().flex().flex_row().flex_wrap().gap_1().children(HIGHLIGHT_ICONS.iter().enumerate().map(|(k, name)| {
                let mod_id = m.id.clone();
                let selected = current_icon == *name;
                icon_button(("hl-icon", k), highlight_icon(name), 22.)
                    .when(selected, |b| b.bg(p.surface_high).text_color(tint))
                    .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.engine.set_mod_attribute(std::slice::from_ref(&mod_id), "icon", Some(json!(name)));
                        cx.notify();
                    }))
            }));
            div().flex().flex_col().gap_1().child(div().text_size(px(11.)).text_color(p.text_subdued).child(t("Select theme"))).child(colors).child(
                div().text_size(px(11.)).text_color(p.text_subdued).child(t("Select mod icon")),
            ).child(icons)
        };

        let nexus_ids = m.nexus.as_ref().map(|n| {
            format!(
                "M: {}, F: {}",
                if n.mod_id > 0 { n.mod_id.to_string() } else { t("No mod id") },
                if n.file_id > 0 { n.file_id.to_string() } else { t("No file id") }
            )
        });

        let body = div()
            .id("mod-details-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll().nav_scroll()
            .p_4()
            .flex()
            .flex_col()
            .gap_1()
            // Description: the short one, the long one from Nexus Mods below.
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .pb_2()
                    .child(div().text_size(px(12.)).text_color(if short.is_some() { p.text_moderate } else { p.text_weak }).child(short.clone().unwrap_or_else(|| t("<No description>"))))
                    .when_some(long_description.map(|d| plain_description(&d)).filter(|d| !d.is_empty() && Some(d) != short.as_ref()), |d, text| {
                        let text: String = text.chars().take(3000).collect();
                        d.child(
                            div()
                                .id("mod-description")
                                .max_h(px(180.))
                                .overflow_y_scroll().nav_scroll()
                                .text_size(px(11.))
                                .text_color(p.text_subdued)
                                .whitespace_normal()
                                .child(text),
                        )
                    })
                    .child(
                        div()
                            .id("edit-description")
                            .text_size(px(11.))
                            .text_color(p.info)
                            .cursor_pointer()
                            .child(t("Edit Description"))
                            .nav().on_click(cx.listener({
                                let id = id_owned.clone();
                                move |this, _: &ClickEvent, window, cx| {
                                    let text = this
                                        .engine
                                        .snapshot()
                                        .game_state
                                        .mods
                                        .get(&id)
                                        .and_then(|m| m.attributes.get("description").and_then(Value::as_str).map(plain_description))
                                        .unwrap_or_default();
                                    this.mods_ui.description.update(cx, |s, cx| s.set_value(text, window, cx));
                                    this.mods_ui.description_for = Some(id.clone());
                                    cx.notify();
                                }
                            })),
                    ),
            )
            .child(self.editable_field("Name", Field::Name, &m, cx))
            .child(label_value(t("modsTable::columns::status"), if m.enabled { t("Enabled") } else { t("Disabled") }))
            .child(self.editable_field("modsTable::columns::version", Field::Version, &m, cx))
            .when(update != UpdateState::Current, |d| {
                let newest = m.attributes.get("newestVersion").and_then(Value::as_str).unwrap_or("").to_string();
                d.child(label_value(t("Newest Version"), div().text_color(p.success).child(newest)))
            })
            .child(self.editable_field("modsTable::columns::author", Field::Author, &m, cx))
            .child(self.editable_field("Uploader", Field::Uploader, &m, cx))
            .child(self.editable_field("Uploader URL", Field::UploaderUrl, &m, cx))
            .child(label_value(t("modsTable::columns::source"), div().flex().flex_row().child(source_menu)))
            .when(source.as_deref() == Some("website") || m.attributes.contains_key("url"), |d| {
                let url = m.attributes.get("url").and_then(Value::as_str).unwrap_or("").to_string();
                d.child(self.editable_field("Source website", Field::SourceUrl, &m, cx)).when(!url.is_empty(), |d| {
                    d.child(label_value(
                        "",
                        nav::button("open-source-url").xsmall().ghost().icon(IconName::ExternalLink).label(t("Open website in your browser")).on_click(move |_, _, cx| cx.open_url(&url)),
                    ))
                })
            })
            .child(label_value(t("modsTable::columns::category"), category))
            .when(!category_path.is_empty(), |d| d.child(label_value("", div().text_size(px(11.)).text_color(p.text_subdued).child(category_path))))
            .child(label_value(t("modsTable::columns::modType"), mods_table::mod_type_name(&m).to_string()))
            .child(label_value(
                t("Installer"),
                if installer.is_empty() {
                    div().child(if m.installer.is_empty() { t("<None>") } else { m.installer.clone() })
                } else {
                    div().flex().flex_col().children(installer.into_iter().map(|l| div().text_size(px(11.)).child(l)))
                },
            ))
            .when_some(m.archive_name.clone(), |d, a| d.child(label_value(t("modsTable::columns::archiveName"), a)))
            .child(label_value(
                t("modsTable::columns::modSize"),
                match m.attributes.get("modSize").and_then(Value::as_u64) {
                    Some(size) => div().child(crate::fmt::bytes(size)),
                    None => {
                        let mid = m.id.clone();
                        div().child(
                            div()
                                .id("details-calc-size")
                                .text_color(p.info)
                                .cursor_pointer()
                                .child(t("Calculate"))
                                .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, _| this.engine.calculate_mod_size(&mid))),
                        )
                    }
                },
            ))
            .child(label_value(
                t("Content"),
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .children(content.into_iter().enumerate().map(|(k, t)| {
                        let tip = CONTENT_TYPES.iter().find(|(c, _)| *c == t).map(|(_, d)| *d).unwrap_or("");
                        div()
                            .id(("details-content", k))
                            .text_color(p.text_subdued)
                            .child(icon(content_icon(&t)).with_size(px(14.)))
                            .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                    }))
                    .child(icon_button("details-refresh-content", "refresh-cw", 18.).tooltip(|window, cx| Tooltip::new(t("modsTable::actions::refreshContent")).build(window, cx)).nav().on_click(
                        cx.listener({
                            let id = id_owned.clone();
                            move |this, _: &ClickEvent, _, _| this.engine.refresh_mod_content(vec![id.clone()])
                        }),
                    )),
            ))
            .when(!collection.is_empty(), |d| d.child(label_value(t("modsTable::columns::collection"), collection)))
            .when_some(nexus_ids, |d, ids| {
                d.child(label_value(
                    t("Nexus Mods IDs"),
                    div().flex().flex_row().items_center().gap_1().child(ids).when_some(nexus_url.clone(), |d, url| {
                        d.child(
                            icon_button("details-open-nexus", "external-link", 18.)
                                .tooltip(|window, cx| Tooltip::new(t("modsTable::actions::openOnNexusMods")).build(window, cx))
                                .nav().on_click(move |_, _, cx| cx.open_url(&url)),
                        )
                    }),
                ))
            })
            .when_some(endorsed, |d, status| {
                let id = id_owned.clone();
                d.child(label_value(
                    t("Endorsed"),
                    div().flex().flex_row().items_center().gap_2().child(status.clone()).when(logged_in && status != "pending", |d| {
                        d.child(nav::button("details-endorse").xsmall().outline().label(if status == t("Endorsed") { t("Abstain") } else { t("Endorse") }).on_click(
                            cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.engine.endorse_mod(&id);
                                cx.notify();
                            }),
                        ))
                    }),
                ))
            })
            .when_some(tracked, |d, tracked| {
                let id = id_owned.clone();
                d.child(label_value(
                    t("Tracking"),
                    div().flex().flex_row().items_center().gap_2().child(if tracked { t("Tracked") } else { t("Not tracked") }).child(
                        nav::button("details-track").xsmall().outline().label(if tracked { t("modsTable::actions::untrack") } else { t("modsTable::actions::track") }).on_click(cx.listener(
                            move |this, _: &ClickEvent, _, _| this.engine.set_tracked(std::slice::from_ref(&id), !tracked),
                        )),
                    ),
                ))
            })
            .child(label_value(t("modsTable::columns::installTime"), local_time(m.installed_at)))
            .child(label_value(t("modsTable::columns::enabledTime"), enabled_time.map(local_time).unwrap_or_else(|| t("Never enabled"))))
            .child(label_value(t("modsTable::columns::downloadTime"), downloaded.map(local_time).unwrap_or_else(|| t("modsTable::values::unknown"))))
            .when(!tweaks.is_empty(), |d| {
                let mod_id = m.id.clone();
                d.child(div().mt_3().text_size(px(12.)).text_color(p.text_subdued).child(t("Ini Tweaks"))).children(tweaks.into_iter().enumerate().map(
                    |(i, (file, name, on))| {
                        let mod_id = mod_id.clone();
                        div().py(px(3.)).child(nav::control(gpui_kit::component::switch::Switch::new(("ini-tweak", i)).label(name).checked(on).on_click(
                            cx.listener(move |this, checked: &bool, _, cx| {
                                this.engine.set_ini_tweak_enabled(&mod_id, &file, *checked);
                                cx.notify();
                            }),
                        )))
                    },
                ))
            })
            .when(!warnings.is_empty(), |d| {
                d.child(div().mt_3().text_size(px(12.)).text_color(p.warning).child(t("Install notes")))
                    .children(warnings.into_iter().map(|w| div().text_size(px(11.)).text_color(p.text_subdued).child(w)))
            })
            .child(div().mt_3().text_size(px(12.)).text_color(p.text_subdued).child(t("Highlight")))
            .child(highlight)
            .child(div().mt_3().text_size(px(12.)).text_color(p.text_subdued).child(t("modsTable::properties::notes")))
            .child(nav::text_field(Textarea::new(&self.mods_ui.notes).h(px(96.))))
            .child(rules);

        Some(
            div()
                .id("mod-details")
                .w(px(360.))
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
                        .items_start()
                        .gap_2()
                        .p_4()
                        .border_b_1()
                        .border_color(p.stroke_weak)
                        .child(div().flex_1().min_w_0().text_size(px(16.)).font_weight(FontWeight::MEDIUM).child(mod_meta::display_name(&m).to_string()))
                        .child(icon_button("close-details", "x", 24.).nav().on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.flush_mod_notes(true);
                            this.selected_mod = None;
                            this.mods_ui.selected.clear();
                            cx.notify();
                        }))),
                )
                .child(body)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .p_4()
                        .border_t_1()
                        .border_color(p.stroke_weak)
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .gap_2()
                                .child(
                                    nav::button("details-toggle")
                                        .small()
                                        .map(|b| if m.enabled { b.outline() } else { b.primary() })
                                        .label(if m.enabled { t("Disable") } else { t("Enable") })
                                        .on_click(cx.listener({
                                            let id = id_owned.clone();
                                            let enabled = m.enabled;
                                            move |this, _: &ClickEvent, _, cx| {
                                                this.engine.set_mod_enabled(&id, !enabled);
                                                cx.notify();
                                            }
                                        })),
                                )
                                .when_some(staging, |d, path| {
                                    d.child(nav::button("details-open").small().ghost().icon(IconName::FolderOpen).label(crate::i18n::t("Open in File Manager")).on_click(
                                        cx.listener(move |this, _: &ClickEvent, _, cx| this.open_path(&path, cx)),
                                    ))
                                })
                                // Upstream's "Open Archive" (`pages/shell.rs`).
                                .child(self.render_open_archive(&m, cx))
                                .when_some(nexus_url, |d, url| {
                                    d.child(
                                        nav::icon_button("details-nexus", 24.)
                                            .small()
                                            .ghost()
                                            .icon(IconName::ExternalLink)
                                            .tooltip(t("modsTable::actions::openOnNexusMods"))
                                            .on_click(move |_, _, cx| cx.open_url(&url)),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .flex_wrap()
                                .gap_2()
                                .child(
                                    nav::button("details-reinstall")
                                        .small()
                                        .outline()
                                        .label(t("modsTable::actions::reinstall"))
                                        .disabled(!can_reinstall)
                                        .tooltip(if can_reinstall { t("Run the installer again on this mod's archive") } else { t("No associated archive.") })
                                        .on_click(cx.listener({
                                            let id = id_owned.clone();
                                            move |this, _: &ClickEvent, _, cx| {
                                                let (engine, id) = (this.engine.clone(), id.clone());
                                                this.engine.spawn(async move { engine.reinstall_mod(&id).await.map(|_| ()) });
                                                cx.notify();
                                            }
                                        })),
                                )
                                .when(update != UpdateState::Current, |d| {
                                    d.child(nav::button("details-update").small().primary().label(t("Update")).on_click(cx.listener({
                                        let id = id_owned.clone();
                                        move |this, _: &ClickEvent, _, cx| {
                                            this.engine.update_mods(vec![id.clone()]);
                                            cx.notify();
                                        }
                                    })))
                                })
                                .when(from_nexus, |d| {
                                    d.child(
                                        nav::button("details-check-update")
                                            .small()
                                            .ghost()
                                            .label(t("modsTable::actions::checkForUpdates"))
                                            .loading(checking)
                                            .on_click(cx.listener({
                                                let id = id_owned.clone();
                                                move |this, _: &ClickEvent, _, cx| {
                                                    this.engine.check_for_updates(Some(vec![id.clone()]));
                                                    cx.notify();
                                                }
                                            })),
                                    )
                                }),
                        )
                        .child(
                            nav::button("details-remove")
                                .small()
                                .danger()
                                .w_full()
                                .label(t("Remove"))
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    // Upstream "Confirm removal", with "Delete Archive".
                                    this.engine.confirm_remove_mods(vec![id_owned.clone()]);
                                    cx.notify();
                                })),
                        ),
                )
                .into_any_element(),
        )
    }

    /// "Edit Description": "Enter new description".
    pub fn render_description_dialog(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = palette();
        self.mods_ui.description_for.as_ref()?;
        let dialog = div()
            .id("description-dialog")
            .w(px(560.))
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
            .child(div().text_size(px(18.)).font_weight(FontWeight::MEDIUM).child(t("Description")))
            .child(div().text_size(px(13.)).text_color(p.text_moderate).child(t("Enter new description")))
            .child(nav::text_field(Textarea::new(&self.mods_ui.description).h(px(220.))))
            .child(
                footer()
                    .child(nav::button("description-cancel").ghost().label(t("Cancel")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.mods_ui.description_for = None;
                        cx.notify();
                    })))
                    .child(nav::button("description-save").primary().label(t("Save")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        if let Some(id) = this.mods_ui.description_for.take() {
                            let text = this.mods_ui.description.read(cx).value().to_string();
                            this.engine.set_mod_description(&id, &text);
                        }
                        cx.notify();
                    }))),
            );
        Some(scrim("description-scrim", dialog).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::{installer_lines, plain_description};

    #[test]
    fn descriptions_lose_their_markup() {
        assert_eq!(plain_description("[b]Bold[/b] and [url=https://x]link[/url]<br />next &amp; last"), "Bold and link\nnext & last");
        assert_eq!(plain_description("a [1] b"), "a [1] b", "not a tag");
        assert_eq!(plain_description("<p>Hi</p>"), "Hi");
        let pictures = "Before[IMG width=300]https://x/a.png[/img] after\n[center][img]https://x/b.png[/img][/center]\n[youtube]dQw4w9WgXcQ[/youtube]\nend";
        assert_eq!(plain_description(pictures), "Before after\n\nend", "a picture's address is no text");
        assert_eq!(plain_description("an [img]unclosed tag"), "an unclosed tag");
    }

    #[test]
    fn installer_choices_read_like_upstream() {
        let mut m = crate::pages::mods_table::test_mod("m");
        assert!(installer_lines(&m).is_empty());
        m.installer_choices = Some(vortex_core::install::FomodChoices {
            kind: "fomod".into(),
            options: vec![vortex_core::install::FomodStepChoice {
                name: "Main".into(),
                groups: vec![vortex_core::install::FomodGroupChoice {
                    name: "Textures".into(),
                    choices: vec![
                        vortex_core::install::FomodPluginChoice { name: "2K".into(), idx: 0 },
                        vortex_core::install::FomodPluginChoice { name: "Extra".into(), idx: 1 },
                    ],
                }],
            }],
        });
        assert_eq!(installer_lines(&m), ["Textures = 2K, Extra"]);
    }
}
