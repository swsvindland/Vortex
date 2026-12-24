//! Looking after installed collections, ported from upstream's
//! `collections` extension: removing one (`removeCollection`'s question),
//! updating to a new revision (`InstallChangelogDialog`, then "Remove mods
//! from old revision?" from `collectionUpdate`), and the curator's
//! instructions for single mods (the instructions overlays and the "Mod
//! instructions" notice of `InstructionsOverlay` / `util/showOverlay`).

use std::collections::BTreeSet;

use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::collections::manage::Overlay;

use crate::app::{MainView, Page};
use crate::i18n::{t, tr};
use crate::nav::{self, Nav as _};
use crate::pages::collection_dialogs::{footer, modal, scrim, text};
use crate::theme::palette;
use crate::widgets::icon;

/// The notice id upstream suppresses with "Don't show again".
const INSTRUCTIONS_NOTICE: &str = "collection-instructions-overlay";

#[derive(Default)]
pub struct CollectionUi {
    /// The removal question's answers so far.
    pub removal: Option<RemovalChoice>,
    /// The collection whose update changelog is open.
    pub changelog: Option<String>,
    /// "Remove mods from old revision?": reviewing, and the mods unticked.
    pub cleanup_review: bool,
    pub cleanup_keep: BTreeSet<String>,
    /// "Mod instructions", after an instructions overlay was closed; the
    /// collection it came from.
    pub instructions_notice: Option<String>,
    pub notice_dont_show: bool,
    /// Overlays shown collapsed, by id.
    pub collapsed: BTreeSet<String>,
    /// Updates were looked for since the Collections page was opened.
    pub updates_checked: bool,
    /// An installed collection's per-mod instructions, read from its manifest.
    pub instructions_cache: Option<(String, Vec<(String, String)>)>,
}

pub struct RemovalChoice {
    slug: String,
    remove_mods: bool,
    delete_archives: bool,
    /// Mods unticked in the list (kept).
    keep: BTreeSet<String>,
}

impl MainView {
    /// Called when the engine's state changed: dialogs follow it, and the
    /// Collections page looks for new revisions once per visit.
    pub fn sync_collection_ui(&mut self) {
        let (removal, cleanup) = {
            let s = self.engine.snapshot();
            (s.collection_removal.as_ref().map(|r| r.slug.clone()), s.collection_cleanup.as_ref().map(|c| c.slug.clone()))
        };
        match (removal, &self.collection_ui.removal) {
            (Some(slug), Some(r)) if r.slug == slug => {}
            (Some(slug), _) => {
                self.collection_ui.removal = Some(RemovalChoice { slug, remove_mods: false, delete_archives: false, keep: BTreeSet::new() })
            }
            (None, _) => self.collection_ui.removal = None,
        }
        if cleanup.is_none() {
            self.collection_ui.cleanup_review = false;
            self.collection_ui.cleanup_keep.clear();
        }
        if self.page == Page::Collections {
            if !self.collection_ui.updates_checked {
                self.collection_ui.updates_checked = true;
                self.engine.check_collection_updates();
            }
        } else {
            self.collection_ui.updates_checked = false;
        }
    }

    /// "Update" on a collection: its changelog first, when there is one.
    pub fn start_collection_update(&mut self, slug: &str, cx: &mut Context<Self>) {
        let has_changelog = self.engine.snapshot().collection_updates.get(slug).is_some_and(|u| u.changelog.is_some());
        if has_changelog {
            self.collection_ui.changelog = Some(slug.to_string());
        } else {
            self.engine.update_collection(slug);
        }
        cx.notify();
    }

    /// The dialogs of this module, topmost last.
    pub fn render_collection_manage(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = Vec::new();
        if let Some(d) = self.render_removal(cx) {
            out.push(d);
        }
        if let Some(d) = self.render_changelog(cx) {
            out.push(d);
        }
        if let Some(d) = self.render_cleanup(cx) {
            out.push(d);
        }
        if let Some(d) = self.render_instructions_notice(cx) {
            out.push(d);
        }
        out
    }

    fn render_removal(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = palette();
        let removal = self.engine.snapshot().collection_removal.clone()?;
        let choice = self.collection_ui.removal.as_ref().filter(|c| c.slug == removal.slug)?;
        let remove_mods = choice.remove_mods;
        let to_remove: Vec<String> = removal
            .members
            .iter()
            .filter(|m| m.kept_for.is_empty() && !choice.keep.contains(&m.id))
            .map(|m| m.id.clone())
            .collect();
        let shared = removal.members.iter().filter(|m| !m.kept_for.is_empty()).count();
        let title = if removal.incomplete { t("Are you sure you want to cancel the installation?") } else { t("Are you sure you want to remove the collection?") };
        let members = removal.members.clone();
        let dialog = modal("collection-removal", 640., title)
            .child(text(
                &p,
                tr("This collection will be removed from Vortex and unlinked from any associated mods. You can also choose to uninstall mods related to this collection and delete the downloaded archives.\n\nPlease note, some mods may be required by multiple collections.\n\nAre you sure you want to remove \"{{name}}\" from your collections?", &[("name", removal.name.to_string())]),
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(nav::control(Checkbox::new("removal-mods").label(t("Remove mods")).checked(remove_mods).on_click(cx.listener(
                        |this, checked: &bool, _, cx| {
                            if let Some(c) = this.collection_ui.removal.as_mut() {
                                c.remove_mods = *checked;
                                if !*checked {
                                    c.delete_archives = false;
                                }
                            }
                            cx.notify();
                        },
                    ))))
                    .when(remove_mods && !members.is_empty(), |d| {
                        d.child(
                            div()
                                .id("removal-members")
                                .ml_6()
                                .max_h(px(220.))
                                .overflow_y_scroll().nav_scroll()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .children(members.into_iter().enumerate().map(|(i, m)| {
                                    let shared = !m.kept_for.is_empty();
                                    let ticked = !shared && !choice.keep.contains(&m.id);
                                    let label = if shared { tr("{{name}} (kept: used by {{collections}})", &[("name", m.name.to_string()), ("collections", m.kept_for.join(", "))]) } else { m.name.clone() };
                                    let id = m.id.clone();
                                    nav::control(Checkbox::new(("removal-member", i)).label(label).checked(ticked).disabled(shared).on_click(cx.listener(
                                        move |this, checked: &bool, _, cx| {
                                            if let Some(c) = this.collection_ui.removal.as_mut() {
                                                if *checked {
                                                    c.keep.remove(&id);
                                                } else {
                                                    c.keep.insert(id.clone());
                                                }
                                            }
                                            cx.notify();
                                        },
                                    )))
                                })),
                        )
                    })
                    .when(remove_mods && shared > 0, |d| {
                        d.child(div().ml_6().text_size(px(12.)).text_color(p.text_subdued).child(tr("{{count}} of its mods are also in other collections you have installed: they stay.", &[("count", shared.to_string())])))
                    })
                    .child(
                        nav::control(Checkbox::new("removal-archives")
                            .label(t("Delete mod archives"))
                            .checked(choice.delete_archives)
                            .disabled(!remove_mods)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                if let Some(c) = this.collection_ui.removal.as_mut() {
                                    c.delete_archives = *checked;
                                }
                                cx.notify();
                            }))),
                    ),
            )
            .child(
                footer()
                    .child(nav::button("removal-close").ghost().label(t("Close")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.collection_ui.removal = None;
                        this.engine.cancel_collection_removal();
                        cx.notify();
                    })))
                    .child(
                        nav::button("removal-confirm")
                            .danger()
                            .label(if removal.incomplete { t("Cancel installation") } else { t("Remove collection") })
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                if let Some(c) = this.collection_ui.removal.take() {
                                    let remove = if c.remove_mods { to_remove.clone() } else { Vec::new() };
                                    if this.selected_collection.as_deref() == Some(c.slug.as_str()) {
                                        this.selected_collection = None;
                                    }
                                    this.engine.remove_collection(&c.slug, remove, c.remove_mods && c.delete_archives);
                                }
                                cx.notify();
                            })),
                    ),
            );
        Some(scrim("collection-removal-scrim", dialog).into_any_element())
    }

    fn render_changelog(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = palette();
        let slug = self.collection_ui.changelog.clone()?;
        let (name, update) = {
            let s = self.engine.snapshot();
            let update = s.collection_updates.get(&slug).cloned()?;
            (s.game_state.collections.get(&slug).map(|c| c.name.clone()).unwrap_or_else(|| slug.clone()), update)
        };
        let domain = self.engine.game().map(|g| g.nexus_domain().to_string()).unwrap_or_default();
        let url = format!("https://next.nexusmods.com/{domain}/collections/{slug}?tab=Changelog");
        let date = update.changelog_at.as_deref().and_then(|d| chrono::DateTime::parse_from_rfc3339(d).ok()).map(|d| d.format("%Y-%m-%d").to_string());
        let dialog = modal("collection-changelog", 640., tr("{{collectionName}} update", &[("collectionName", name.to_string())]))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(div().text_size(px(14.)).font_weight(FontWeight::MEDIUM).child(tr("Revision {{revNum}} Changelog", &[("revNum", update.revision.to_string())])))
                    .when_some(date, |d, date| d.child(div().text_size(px(12.)).text_color(p.text_subdued).child(date))),
            )
            .child(
                div()
                    .id("changelog-body")
                    .max_h(px(360.))
                    .overflow_y_scroll().nav_scroll()
                    .text_size(px(13.))
                    .child(TextView::markdown("changelog-text", update.changelog.unwrap_or_default())),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .child(
                        div()
                            .id("changelog-view")
                            .text_size(px(12.))
                            .text_color(p.primary)
                            .cursor_pointer()
                            .hover(|s| s.text_color(p.primary_hover))
                            .child(t("View Collection"))
                            .nav().on_click(move |_, _, cx| cx.open_url(&url)),
                    )
                    .child(div().flex_1())
                    .child(
                        footer()
                            .child(nav::button("changelog-later").ghost().label(t("Later")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.collection_ui.changelog = None;
                                cx.notify();
                            })))
                            .child(nav::button("changelog-update").primary().label(t("Download Update")).on_click(cx.listener(
                                move |this, _: &ClickEvent, _, cx| {
                                    this.collection_ui.changelog = None;
                                    this.engine.update_collection(&slug);
                                    cx.notify();
                                },
                            ))),
                    ),
            );
        Some(scrim("collection-changelog-scrim", dialog).into_any_element())
    }

    fn render_cleanup(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = palette();
        let cleanup = self.engine.snapshot().collection_cleanup.clone()?;
        let all: Vec<String> = cleanup.mods.iter().map(|(id, _)| id.clone()).collect();
        let dialog = if !self.collection_ui.cleanup_review {
            let all = all.clone();
            modal("collection-cleanup", 600., t("Remove mods from old revision?"))
                .child(text(
                    &p,
                    tr("There are {{count}} mods installed that are not present in the latest revision of \"{{name}}\". It is recommended that you remove the unused mods to avoid compatibility issues going forward. If you choose to keep the mods installed they will no longer be associated with this Collection and will be managed as if they have been installed individually. Would you like to remove the old mods now?", &[("count", cleanup.mods.len().to_string()), ("name", cleanup.name.to_string())]),
                ))
                .child(
                    footer()
                        .child(nav::button("cleanup-keep").ghost().label(t("Keep All")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.engine.resolve_collection_cleanup(Vec::new());
                            cx.notify();
                        })))
                        .child(nav::button("cleanup-review").ghost().label(t("Review Mods")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.collection_ui.cleanup_review = true;
                            this.collection_ui.cleanup_keep.clear();
                            cx.notify();
                        })))
                        .child(nav::button("cleanup-remove").primary().label(t("Remove All")).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.engine.resolve_collection_cleanup(all.clone());
                            cx.notify();
                        }))),
                )
        } else {
            let keep = self.collection_ui.cleanup_keep.clone();
            let selected: Vec<String> = all.iter().filter(|id| !keep.contains(*id)).cloned().collect();
            modal("collection-cleanup", 600., t("Remove mods from old revision?"))
                .child(text(
                    &p,
                    tr("The following mods are not present in the latest revision of \"{{name}}\". Please select the ones to remove.", &[("name", cleanup.name.to_string())]),
                ))
                .child(div().id("cleanup-list").max_h(px(300.)).overflow_y_scroll().nav_scroll().flex().flex_col().gap_1().children(cleanup.mods.iter().enumerate().map(
                    |(i, (id, name))| {
                        let id = id.clone();
                        nav::control(Checkbox::new(("cleanup-mod", i)).label(name.clone()).checked(!keep.contains(&id)).on_click(cx.listener(
                            move |this, checked: &bool, _, cx| {
                                if *checked {
                                    this.collection_ui.cleanup_keep.remove(&id);
                                } else {
                                    this.collection_ui.cleanup_keep.insert(id.clone());
                                }
                                cx.notify();
                            },
                        )))
                    },
                )))
                .child(
                    footer()
                        .child(nav::button("cleanup-keep").ghost().label(t("Keep All")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.engine.resolve_collection_cleanup(Vec::new());
                            cx.notify();
                        })))
                        .child(nav::button("cleanup-remove-selected").primary().label(t("Remove selected")).on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                this.engine.resolve_collection_cleanup(selected.clone());
                                cx.notify();
                            },
                        ))),
                )
        };
        Some(scrim("collection-cleanup-scrim", dialog).into_any_element())
    }

    /// Close an instructions overlay; the first time one from a collection
    /// closes, say where to find it again (unless told not to).
    fn close_overlay(&mut self, overlay: &Overlay, cx: &mut Context<Self>) {
        self.engine.dismiss_overlay(&overlay.id);
        self.collection_ui.collapsed.remove(&overlay.id);
        let suppressed = self.engine.snapshot().settings.suppressed.contains(INSTRUCTIONS_NOTICE);
        if let Some(slug) = overlay.collection.clone().filter(|_| !suppressed) {
            self.collection_ui.instructions_notice = Some(slug);
            self.collection_ui.notice_dont_show = false;
        }
        cx.notify();
    }

    fn render_instructions_notice(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = palette();
        self.collection_ui.instructions_notice.as_ref()?;
        let finish = |go: bool| {
            move |this: &mut MainView, _: &ClickEvent, window: &mut Window, cx: &mut Context<MainView>| {
                let slug = this.collection_ui.instructions_notice.take();
                if this.collection_ui.notice_dont_show {
                    this.engine.suppress_notice(INSTRUCTIONS_NOTICE);
                }
                if go && let Some(slug) = slug {
                    this.selected_collection = Some(slug);
                    this.collection_tab = crate::pages::collections::Tab::Instructions;
                    this.go(Page::Collections, window, cx);
                }
                cx.notify();
            }
        };
        let dialog = modal("instructions-notice", 520., t("Mod instructions"))
            .child(text(&p, t("You can refer back to closed mod instructions at any time in the Instructions tab on the Collections page.")))
            .child(nav::control(Checkbox::new("instructions-dont-show").label(t("Don't show again")).checked(self.collection_ui.notice_dont_show).on_click(
                cx.listener(|this, checked: &bool, _, cx| {
                    this.collection_ui.notice_dont_show = *checked;
                    cx.notify();
                }),
            )))
            .child(
                footer()
                    .child(nav::button("instructions-go").ghost().label(t("Take me to instructions")).on_click(cx.listener(finish(true))))
                    .child(nav::button("instructions-close").primary().label(t("Close")).on_click(cx.listener(finish(false)))),
            );
        Some(scrim("instructions-notice-scrim", dialog).into_any_element())
    }

    /// The curator's instructions for mods, docked bottom right over
    /// everything but dialogs (upstream's draggable overlays).
    pub fn render_overlays(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = palette();
        let overlays = self.engine.snapshot().overlays.clone();
        if overlays.is_empty() {
            return None;
        }
        Some(
            div()
                .absolute()
                .right(px(16.))
                .bottom(px(16.))
                .w(px(380.))
                .flex()
                .flex_col()
                .gap_2()
                .children(overlays.into_iter().enumerate().map(|(i, o)| {
                    let collapsed = self.collection_ui.collapsed.contains(&o.id);
                    let toggle_id = o.id.clone();
                    let closing = o.clone();
                    div()
                        .id(("overlay", i))
                        .flex()
                        .flex_col()
                        .rounded(px(8.))
                        .bg(p.panel)
                        .border_1()
                        .border_color(p.stroke_subdued)
                        .shadow_xl()
                        .occlude()
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .px_3()
                                .py_2()
                                .child(div().text_color(p.primary).child(icon("book-open").with_size(px(16.))))
                                .child(div().flex_1().min_w_0().truncate().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(o.title.clone()))
                                .child(
                                    crate::widgets::icon_button(("overlay-collapse", i), if collapsed { "chevron-up" } else { "chevron-down" }, 22.).nav().on_click(
                                        cx.listener(move |this, _: &ClickEvent, _, cx| {
                                            if !this.collection_ui.collapsed.remove(&toggle_id) {
                                                this.collection_ui.collapsed.insert(toggle_id.clone());
                                            }
                                            cx.notify();
                                        }),
                                    ),
                                )
                                .child(crate::widgets::icon_button(("overlay-close", i), "x", 22.).nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.close_overlay(&closing, cx)
                                }))),
                        )
                        .when(!collapsed, |d| {
                            d.child(
                                div()
                                    .id(("overlay-body", i))
                                    .max_h(px(240.))
                                    .overflow_y_scroll().nav_scroll()
                                    .px_3()
                                    .pb_3()
                                    .text_size(px(13.))
                                    .child(TextView::markdown(SharedString::from(format!("overlay-text-{}", o.id)), o.text.clone())),
                            )
                        })
                }))
                .into_any_element(),
        )
    }

    /// The collection page's per-mod instructions (the Instructions tab).
    pub fn mod_instructions(&mut self, slug: &str) -> Vec<(String, String)> {
        // From this session's install, else from the collection's manifest.
        let from_install: Vec<(String, String)> = self
            .engine
            .snapshot()
            .installs
            .iter()
            .find(|i| i.slug == slug)
            .map(|i| i.members.iter().filter_map(|m| m.instructions.clone().map(|t| (m.name.clone(), t))).collect())
            .unwrap_or_default();
        if !from_install.is_empty() {
            return from_install;
        }
        // Cached per revision: an update brings a new manifest.
        let key = format!("{slug}@{}", self.engine.snapshot().game_state.collections.get(slug).map(|c| c.revision).unwrap_or(0));
        if let Some((cached, list)) = &self.collection_ui.instructions_cache
            && *cached == key
        {
            return list.clone();
        }
        let list = self.engine.collection_mod_instructions(slug);
        self.collection_ui.instructions_cache = Some((key, list.clone()));
        list
    }

    /// The Instructions tab's list of mods with instructions.
    pub fn render_mod_instructions(&mut self, slug: &str, list: Vec<(String, String)>, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().text_size(px(14.)).font_weight(FontWeight::MEDIUM).text_color(p.text_strong).child(t("Mod instructions")))
            .children(list.into_iter().enumerate().map(|(i, (name, text))| {
                let slug = slug.to_string();
                let (n, body) = (name.clone(), text.clone());
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_3()
                    .rounded(px(4.))
                    .bg(p.surface_mid)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::MEDIUM).text_color(p.text_strong).child(name))
                            .child(nav::button(("mod-instructions-show", i)).ghost().small().icon(icon("book-open")).label(t("Show")).on_click(cx.listener(
                                move |this, _: &ClickEvent, _, cx| this.reopen_instructions(&slug, &n, &body, cx),
                            ))),
                    )
                    .child(TextView::markdown(SharedString::from(format!("mod-instructions-{i}")), text))
            }))
            .into_any_element()
    }

    /// Show one mod's instructions again.
    pub fn reopen_instructions(&mut self, slug: &str, name: &str, text: &str, cx: &mut Context<Self>) {
        self.engine.show_overlay(Overlay {
            id: format!("install-instructions-{name}"),
            title: name.to_string(),
            text: text.to_string(),
            collection: Some(slug.to_string()),
        });
        cx.notify();
    }

    /// The Remove and Update buttons of a collection's page.
    pub fn collection_manage_actions(&mut self, slug: &str, running: bool, cx: &mut Context<Self>) -> Div {
        let (installed, update) = {
            let s = self.engine.snapshot();
            (s.game_state.collections.contains_key(slug) || s.installs.iter().any(|i| i.slug == slug), s.collection_updates.get(slug).map(|u| u.revision))
        };
        let slug_update = slug.to_string();
        let slug_remove = slug.to_string();
        div()
            .flex()
            .flex_row()
            .gap_1()
            .when_some(update.filter(|_| !running), |d, revision| {
                d.child(nav::button("collection-update").primary().small().icon(icon("circle-arrow-up")).label(tr("Update to revision {{revision}}", &[("revision", revision.to_string())])).on_click(
                    cx.listener(move |this, _: &ClickEvent, _, cx| this.start_collection_update(&slug_update, cx)),
                ))
            })
            .when(installed, |d| {
                d.child(nav::button("collection-remove").ghost().small().icon(icon("x")).label(t("Remove")).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        this.engine.prepare_collection_removal(&slug_remove);
                        cx.notify();
                    },
                )))
            })
    }
}
