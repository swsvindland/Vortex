//! The "External Changes" dialog (upstream
//! `mod_management/views/ExternalChangeDialog.tsx`): files in the game
//! folder or in staging that changed outside Vortex RS since the last
//! deployment. The deployment waits for it.

use std::ops::Range;
use std::sync::Arc;

use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::external_changes::{ChangeAction, ChangeKind, ExternalChange};

use crate::app::MainView;
use crate::i18n::{t, tr};
use crate::nav::{self, Nav as _};
use crate::pages::collection_dialogs::{footer, modal, scrim, text};
use crate::theme::palette;

const ROW_H: f32 = 30.;
/// Upstream's section order.
const KINDS: [ChangeKind; 3] = [ChangeKind::Modified, ChangeKind::SourceDeleted, ChangeKind::Deleted];

pub struct ExternalDialog {
    pub changes: Arc<Vec<ExternalChange>>,
    actions: Vec<ChangeAction>,
    by_file: bool,
    confirm_delete: bool,
    sections: Vec<Section>,
}

struct Section {
    kind: ChangeKind,
    /// Indexes into the changes.
    files: Vec<usize>,
    /// By mod: name and the indexes of its files.
    mods: Vec<(String, Vec<usize>)>,
}

impl ExternalDialog {
    pub fn new(changes: Arc<Vec<ExternalChange>>) -> Self {
        let actions = changes.iter().map(|c| c.kind.default_action()).collect();
        let sections = KINDS
            .iter()
            .filter_map(|&kind| {
                let files: Vec<usize> = (0..changes.len()).filter(|&i| changes[i].kind == kind).collect();
                if files.is_empty() {
                    return None;
                }
                let mut mods: Vec<(String, String, Vec<usize>)> = Vec::new();
                for &i in &files {
                    let c = &changes[i];
                    match mods.iter_mut().find(|(id, _, _)| *id == c.mod_id) {
                        Some(m) => m.2.push(i),
                        None => mods.push((c.mod_id.clone(), c.mod_name.clone(), vec![i])),
                    }
                }
                mods.sort_by_cached_key(|(_, name, _)| name.to_lowercase());
                Some(Section { kind, files, mods: mods.into_iter().map(|(_, n, f)| (n, f)).collect() })
            })
            .collect();
        Self { changes, actions, by_file: false, confirm_delete: false, sections }
    }

    fn set(&mut self, files: &[usize], action: ChangeAction) {
        for &i in files {
            self.actions[i] = action;
        }
    }

    /// The files Confirm would delete from staging for good (upstream counts
    /// its `delete` actions).
    fn deletions(&self) -> usize {
        self.changes.iter().zip(&self.actions).filter(|(c, a)| c.kind == ChangeKind::Deleted && **a == ChangeAction::Keep).count()
    }

    fn rows(&self, si: usize) -> usize {
        let s = &self.sections[si];
        if self.by_file { s.files.len() } else { s.mods.len() }
    }
}

fn short_label(kind: ChangeKind, action: ChangeAction) -> &'static str {
    match (kind, action) {
        (_, ChangeAction::Newer) => "Use newer",
        (_, ChangeAction::Keep) => "Save",
        (_, ChangeAction::Revert) => "Revert",
    }
}

fn time(t: Option<chrono::DateTime<chrono::Utc>>) -> String {
    t.map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M:%S").to_string()).unwrap_or_else(|| "–".into())
}

impl MainView {
    /// Open or close the dialog to match what the engine waits for.
    pub fn sync_external_changes(&mut self) {
        let pending = self.engine.snapshot().external_changes.clone();
        match (pending, &self.conflicts_ui.external) {
            (Some(c), Some(d)) if Arc::ptr_eq(&c, &d.changes) => {}
            (Some(c), _) => self.conflicts_ui.external = Some(ExternalDialog::new(c)),
            (None, Some(_)) => self.conflicts_ui.external = None,
            (None, None) => {}
        }
    }

    pub fn render_external_changes(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = palette();
        let d = self.conflicts_ui.external.as_ref()?;
        if d.confirm_delete {
            let count = d.deletions();
            let dialog = modal("external-delete", 480., t("Confirm deletion"))
                .child(text(&p, tr("You're about to delete {{count}} file. Are you sure this is what you want?", &[("count", count.to_string())])))
                .child(
                    footer()
                        .child(nav::button("ext-back").ghost().label(t("Back")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            if let Some(d) = this.conflicts_ui.external.as_mut() {
                                d.confirm_delete = false;
                            }
                            cx.notify();
                        })))
                        .child(nav::button("ext-continue").danger().label(t("Continue")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            if let Some(d) = this.conflicts_ui.external.take() {
                                this.engine.resolve_external_changes(d.actions);
                            }
                            cx.notify();
                        }))),
                );
            return Some(scrim("external-delete-scrim", dialog).into_any_element());
        }
        let by_file = d.by_file;
        let sections: Vec<AnyElement> = (0..d.sections.len())
            .map(|si| {
                let s = &d.sections[si];
                let kind = s.kind;
                let n = d.rows(si);
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(kind.heading()))
                    .child(div().flex().flex_row().gap_3().children(kind.actions().iter().enumerate().map(|(ai, &action)| {
                        div()
                            .id(SharedString::from(format!("ext-all-{si}-{ai}")))
                            .text_size(px(12.))
                            .text_color(p.primary)
                            .cursor_pointer()
                            .hover(|s| s.text_color(p.primary_hover))
                            .child(t(kind.label_all(action)))
                            .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                if let Some(d) = this.conflicts_ui.external.as_mut() {
                                    let files = d.sections[si].files.clone();
                                    d.set(&files, action);
                                }
                                cx.notify();
                            }))
                    })))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_3()
                            .h(px(24.))
                            .items_center()
                            .text_size(px(11.))
                            .text_color(p.text_subdued)
                            .border_b_1()
                            .border_color(p.stroke_weak)
                            .map(|h| {
                                if by_file {
                                    h.child(div().flex_1().child(t("File Name")))
                                        .child(div().w(px(180.)).flex_none().child(t("Mod")))
                                        .child(div().w(px(130.)).flex_none().child(t("Staged file modified")))
                                        .child(div().w(px(130.)).flex_none().child(t("Deployed file modified")))
                                        .child(div().w(px(220.)).flex_none().child(t("Action")))
                                } else {
                                    h.child(div().flex_1().child(t("Mod Name")))
                                        .child(div().w(px(100.)).flex_none().child(t("File Count")))
                                        .child(div().w(px(220.)).flex_none().child(t("Action")))
                                }
                            }),
                    )
                    .child(
                        div().h(px(n.min(8) as f32 * ROW_H)).child(
                            nav::list(uniform_list(
                                SharedString::from(format!("ext-rows-{si}")),
                                n,
                                cx.processor(move |this, range: Range<usize>, _window, cx| this.render_external_rows(si, range, cx)),
                            )
                            .size_full()),
                        ),
                    )
                    .into_any_element()
            })
            .collect();
        let dialog = modal("external-changes", 1000., t("External Changes"))
            .child(text(&p, t("Mod files were changed outside Vortex. You can undo these changes now or apply them permanently.")))
            .child(div().id("external-sections").max_h(px(560.)).overflow_y_scroll().nav_scroll().flex().flex_col().gap_4().children(sections))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .child(nav::control(Checkbox::new("ext-by-file").label(t("Show individual files")).checked(by_file).on_click(cx.listener(
                        |this, checked: &bool, _, cx| {
                            if let Some(d) = this.conflicts_ui.external.as_mut() {
                                d.by_file = *checked;
                            }
                            cx.notify();
                        },
                    ))))
                    .child(div().flex_1())
                    .child(
                        footer()
                            .child(nav::button("ext-cancel").ghost().label(t("Cancel")).tooltip(t("Cancel deployment")).on_click(cx.listener(
                                |this, _: &ClickEvent, _, cx| {
                                    this.conflicts_ui.external = None;
                                    this.engine.cancel_external_changes();
                                    cx.notify();
                                },
                            )))
                            .child(nav::button("ext-confirm").primary().label(t("Confirm")).tooltip(t("Confirm changes")).on_click(cx.listener(
                                |this, _: &ClickEvent, _, cx| {
                                    let Some(d) = this.conflicts_ui.external.as_mut() else { return };
                                    if d.deletions() > 1 {
                                        d.confirm_delete = true;
                                    } else if let Some(d) = this.conflicts_ui.external.take() {
                                        this.engine.resolve_external_changes(d.actions);
                                    }
                                    cx.notify();
                                },
                            ))),
                    ),
            );
        Some(scrim("external-changes-scrim", dialog).into_any_element())
    }

    fn render_external_rows(&mut self, si: usize, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = palette();
        let Some(d) = self.conflicts_ui.external.as_ref() else { return Vec::new() };
        let Some(s) = d.sections.get(si) else { return Vec::new() };
        let kind = s.kind;
        let mut out = Vec::with_capacity(range.len());
        for ix in range {
            let files: Vec<usize> = if d.by_file {
                match s.files.get(ix) {
                    Some(&i) => vec![i],
                    None => continue,
                }
            } else {
                match s.mods.get(ix) {
                    Some((_, f)) => f.clone(),
                    None => continue,
                }
            };
            // The action all its files share, if they do.
            let current = files.first().map(|&i| d.actions[i]).filter(|a| files.iter().all(|&i| d.actions[i] == *a));
            let chips = div().w(px(220.)).flex_none().flex().flex_row().gap_1().children(kind.actions().iter().enumerate().map(|(ai, &action)| {
                let active = current == Some(action);
                let files = files.clone();
                div()
                    .id(SharedString::from(format!("ext-act-{si}-{ix}-{ai}")))
                    .px_2()
                    .py(px(2.))
                    .rounded(px(4.))
                    .border_1()
                    .text_size(px(11.))
                    .cursor_pointer()
                    .border_color(if active { p.primary } else { p.stroke_subdued })
                    .text_color(if active { p.text_strong } else { p.text_moderate })
                    .when(active, |d| d.bg(p.tint_mid))
                    .hover(|s| s.bg(p.surface_mid))
                    .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(t(kind.label(action))).build(window, cx))
                    .child(t(short_label(kind, action)))
                    .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(d) = this.conflicts_ui.external.as_mut() {
                            d.set(&files, action);
                        }
                        cx.notify();
                    }))
            }));
            let row = div().id(("ext-row", si * 1_000_000 + ix)).w_full().h(px(ROW_H)).flex().flex_row().items_center().gap_3().text_size(px(12.)).hover(|s| s.bg(p.tint_low));
            let row = if d.by_file {
                let c = &d.changes[files[0]];
                row.child(div().flex_1().min_w_0().truncate().child(c.path.clone()))
                    .child(div().w(px(180.)).flex_none().truncate().text_color(p.text_subdued).child(c.mod_name.clone()))
                    .child(div().w(px(130.)).flex_none().text_color(p.text_subdued).child(time(c.source_time)))
                    .child(div().w(px(130.)).flex_none().text_color(p.text_subdued).child(time(c.target_time)))
                    .child(chips)
            } else {
                let (name, f) = &s.mods[ix];
                row.child(div().flex_1().min_w_0().truncate().child(name.clone()))
                    .child(div().w(px(100.)).flex_none().text_color(p.text_subdued).child(tr("{{ count }} file", &[("count", f.len().to_string())])))
                    .child(chips)
            };
            out.push(row.into_any_element());
        }
        out
    }
}
