//! The import dialogs: "Import from Vortex", and upstream's Mod Organizer
//! and NMM import tools (`mo-import` and `nmm-import-tool`
//! `ImportDialog.tsx`), as one wizard of four steps: Start, Setup, Import,
//! Review. What they show is the engine's [`ImportView`].

use std::ops::Range;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, IconName, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::import::{ImportStep, ImportTool, ImportView, size_text};

use crate::app::MainView;
use crate::i18n::{t, tr};
use crate::nav::{self, Nav as _};
use crate::pages::collection_dialogs::{footer, modal, scrim, text};
use crate::pages::settings::section;
use crate::theme::{Palette, palette};
use crate::widgets::progress_bar;

const ROW_H: f32 = 30.;
/// Width of every column after the first.
const COL_W: f32 = 112.;

fn steps(p: &Palette, current: ImportStep) -> Div {
    let at = ImportStep::ALL.iter().position(|s| *s == current).unwrap_or(0);
    div().flex().flex_row().gap_2().children(ImportStep::ALL.iter().enumerate().map(|(i, s)| {
        let (dot, fg) = match i.cmp(&at) {
            std::cmp::Ordering::Less => (p.success, p.text_moderate),
            std::cmp::Ordering::Equal => (p.primary, p.text_strong),
            std::cmp::Ordering::Greater => (p.stroke_subdued, p.text_subdued),
        };
        div()
            .flex_1()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .pb_2()
            .border_b_2()
            .border_color(dot)
            .child(
                div()
                    .size(px(22.))
                    .flex_none()
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(dot)
                    .text_size(px(12.))
                    .text_color(p.text_inverted)
                    .child(if i < at { "✓".to_string() } else { (i + 1).to_string() }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).text_color(fg).child(s.title()))
                    .child(div().text_size(px(11.)).text_color(p.text_subdued).child(s.description())),
            )
    }))
}

fn note(color: Hsla, s: impl Into<SharedString>) -> Div {
    div().text_size(px(13.)).text_color(color).child(s.into())
}

impl MainView {
    /// The import dialog, when one is open.
    pub fn render_import_dialog(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = palette();
        let v = self.engine.snapshot().import.clone()?;
        let body = match v.step {
            ImportStep::Start => self.import_start(&p, &v),
            ImportStep::Setup => self.import_setup(&p, &v, cx),
            ImportStep::Working => self.import_working(&p, &v),
            ImportStep::Review => self.import_review(&p, &v, cx),
        };
        let working = v.step == ImportStep::Working;
        let review = v.step == ImportStep::Review;
        let dialog = modal("import-dialog", 940., v.tool.title())
            .max_h(px(780.))
            .child(steps(&p, v.step))
            .child(div().id("import-body").flex().flex_col().gap_3().min_h(px(220.)).max_h(px(540.)).overflow_y_scroll().nav_scroll().child(body))
            .child(
                footer()
                    .when(!review, |f| {
                        f.child(
                            nav::button("import-cancel")
                                .ghost()
                                .label(if working { t("Stop") } else { t("Cancel") })
                                .disabled(working && v.cancelling)
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.engine.import_cancel();
                                    cx.notify();
                                })),
                        )
                    })
                    .child(nav::button("import-next").primary().label(t(v.next_label())).disabled(!v.can_next()).on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.engine.import_next();
                            cx.notify();
                        },
                    ))),
            );
        Some(scrim("import-scrim", dialog).into_any_element())
    }

    fn import_start(&self, p: &Palette, v: &ImportView) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_3()
            .children(v.intro.iter().map(|t| text(p, t.clone())))
            .child(div().flex().flex_col().gap_1().pl_4().children(v.bullets.iter().map(|b| {
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(div().text_color(p.primary).child("•"))
                    .child(div().flex_1().min_w_0().text_size(px(14.)).text_color(p.text_moderate).child(b.clone()))
            })))
            .when_some(v.error.clone(), |d, e| d.child(note(p.danger, e)))
    }

    fn import_setup(&mut self, p: &Palette, v: &ImportView, cx: &mut Context<Self>) -> Div {
        let selected = v.source.clone();
        let sources = div().flex().flex_col().gap_1().children(v.sources.iter().enumerate().map(|(i, s)| {
            let on = selected.as_deref() == Some(s.id.as_str());
            let id = s.id.clone();
            div()
                .id(("import-source", i))
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .px_3()
                .py_2()
                .rounded(px(4.))
                .border_1()
                .border_color(if on { p.primary } else { p.stroke_weak })
                .when(on, |d| d.bg(p.tint_low))
                .cursor_pointer()
                .hover(|s| s.bg(p.surface_mid))
                .child(
                    div()
                        .size(px(14.))
                        .rounded_full()
                        .border_2()
                        .border_color(if on { p.primary } else { p.stroke_subdued })
                        .when(on, |d| d.bg(p.primary)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().text_size(px(13.)).text_color(p.text_strong).truncate().child(s.label.clone()))
                        .child(div().text_size(px(11.)).text_color(p.text_subdued).truncate().child(s.detail.clone())),
                )
                .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.engine.import_select_source(&id);
                    cx.notify();
                }))
        }));
        let all_on = v.rows.iter().filter(|r| r.selectable).all(|r| r.selected) && v.selected() > 0;
        let notes = v.rows.iter().any(|r| r.note.is_some());
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .h(px(28.))
            .px_2()
            .text_size(px(11.))
            .text_color(p.text_subdued)
            .border_b_1()
            .border_color(p.stroke_weak)
            .child(nav::control(Checkbox::new("import-all").checked(all_on).on_click(cx.listener(|this, checked: &bool, _, cx| {
                this.engine.import_set_all(*checked);
                cx.notify();
            }))))
            .children(v.columns.iter().enumerate().map(|(i, c)| {
                if i == 0 { div().flex_1().min_w_0().child(c.clone()) } else { div().w(px(COL_W)).flex_none().child(c.clone()) }
            }))
            .when(notes, |d| d.child(div().w(px(220.)).flex_none().child(t("Note"))));
        let n = v.rows.len();
        let table = div()
            .flex()
            .flex_col()
            .child(header)
            .child(
                div().h(px(n.clamp(1, 10) as f32 * ROW_H)).child(
                    nav::list(uniform_list("import-rows", n, cx.processor(|this, range: Range<usize>, _window, cx| this.render_import_rows(range, cx)))
                        .size_full()),
                ),
            )
            .child(div().text_size(px(12.)).text_color(p.text_subdued).child(tr("{{selected}} of {{total}} selected", &[("selected", v.selected().to_string()), ("total", n.to_string())])));
        let options: Vec<Div> = v.options.iter().filter(|o| !o.on_review).map(|o| self.import_option(p, o, cx)).collect();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .when(!v.sources.is_empty(), |d| d.child(div().text_size(px(13.)).text_color(p.text_moderate).child(v.sources_label.clone())).child(sources))
            .when_some(v.browse.clone(), |d, label| {
                d.child(
                    div().child(nav::button("import-browse").small().outline().icon(IconName::FolderOpen).label(label).on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.pick_import_folder(cx);
                        },
                    ))),
                )
            })
            .when_some(v.setup_text.clone(), |d, t| d.child(text(p, t)))
            .when_some(v.busy.clone(), |d, b| d.child(note(p.text_subdued, b)))
            .when_some(v.error.clone(), |d, e| d.child(note(p.danger, e)))
            .when(!v.blockers.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .p_3()
                        .rounded(px(4.))
                        .border_1()
                        .border_color(p.warning)
                        .children(v.blockers.iter().map(|b| note(p.warning, b.clone())))
                        .child(div().child(nav::button("import-recheck").small().outline().label(t("Check again")).on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                this.engine.import_recheck();
                                cx.notify();
                            },
                        )))),
                )
            })
            .when(v.busy.is_none() && n > 0, |d| d.child(table))
            .children(options)
            .when_some(v.space.clone(), |d, s| {
                let color = if s.enough() { p.text_subdued } else { p.danger };
                let mut line = tr("Needed: {{needed}}. Free on {{drive}}: {{free}}.", &[("needed", size_text(s.needed)), ("drive", s.drive.to_string()), ("free", size_text(s.free))]);
                if !s.enough() {
                    line = format!("{line} {}", t("Not enough space: select fewer archives or free up space."));
                }
                d.child(note(color, line))
            })
    }

    fn import_option(&self, p: &Palette, o: &vortex_core::import::ImportOption, cx: &mut Context<Self>) -> Div {
        let id = o.id.clone();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(nav::control(Switch::new(SharedString::from(format!("import-opt-{}", o.id))).label(o.label.clone()).checked(o.value).on_click(cx.listener(
                move |this, checked: &bool, _, cx| {
                    this.engine.import_set_option(&id, *checked);
                    cx.notify();
                },
            ))))
            .when_some(o.hint.clone(), |d, h| d.child(div().pl_10().text_size(px(12.)).text_color(p.text_subdued).child(h)))
    }

    fn render_import_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = palette();
        let Some(v) = self.engine.snapshot().import.clone() else { return Vec::new() };
        let notes = v.rows.iter().any(|r| r.note.is_some());
        range
            .filter_map(|ix| {
                let r = v.rows.get(ix)?;
                let id = r.id.clone();
                let fg = if r.selectable { p.text_moderate } else { p.text_disabled };
                Some(
                    div()
                        .id(("import-row", ix))
                        .w_full()
                        .h(px(ROW_H))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_3()
                        .px_2()
                        .text_size(px(13.))
                        .text_color(fg)
                        .border_b_1()
                        .border_color(p.stroke_weak)
                        .child(nav::control(Checkbox::new(("import-row-check", ix)).checked(r.selected && r.selectable).disabled(!r.selectable).on_click(
                            cx.listener(move |this, _: &bool, _, cx| {
                                this.engine.import_toggle_row(&id);
                                cx.notify();
                            }),
                        )))
                        .children(r.cells.iter().enumerate().map(|(i, c)| {
                            if i == 0 {
                                div().flex_1().min_w_0().truncate().child(c.clone())
                            } else {
                                div().w(px(COL_W)).flex_none().truncate().child(c.clone())
                            }
                        }))
                        .when(notes, |d| {
                            d.child(div().w(px(220.)).flex_none().truncate().text_size(px(11.)).text_color(p.text_subdued).child(r.note.clone().unwrap_or_default()))
                        })
                        .into_any_element(),
                )
            })
            .collect()
    }

    fn import_working(&self, p: &Palette, v: &ImportView) -> Div {
        let progress = v.progress.clone().unwrap_or_default();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .pt_6()
            .child(text(p, if progress.text.is_empty() { t("Starting…") } else { progress.text.clone() }))
            .child(progress_bar(progress.fraction(), p.primary))
            .when(progress.total > 0, |d| {
                d.child(div().text_size(px(12.)).text_color(p.text_subdued).child(tr("{{ pos }} of {{ total }}", &[("pos", progress.done.to_string()), ("total", progress.total.to_string())])))
            })
            .when(v.cancelling, |d| d.child(note(p.warning, t("Stopping after the current item…"))))
    }

    fn import_review(&mut self, p: &Palette, v: &ImportView, cx: &mut Context<Self>) -> Div {
        let ok = v.failed.is_empty();
        let log = v.log.clone();
        let options: Vec<Div> = v.options.iter().filter(|o| o.on_review).map(|o| self.import_option(p, o, cx)).collect();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(note(if ok { p.success } else { p.danger }, if ok { t("Import successful") } else { t("There were errors") }))
            .children(v.summary.iter().map(|s| text(p, s.clone())))
            .when(!ok, |d| d.child(div().flex().flex_col().gap_1().children(v.failed.iter().map(|f| note(p.danger, f.clone())))))
            .children(options)
            .when_some(log, |d, log| {
                let shown = log.display().to_string();
                d.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(div().text_size(px(12.)).text_color(p.text_subdued).child(t("You can review the log at")))
                        .child(
                            div()
                                .id("import-log")
                                .text_size(px(12.))
                                .text_color(p.primary)
                                .cursor_pointer()
                                .hover(|s| s.text_color(p.primary_hover))
                                .child(shown)
                                .nav().on_click(cx.listener(move |_, _: &ClickEvent, _, cx| cx.open_with_system(&log))),
                        ),
                )
            })
    }

    /// "Browse…" for an MO install that isn't listed.
    fn pick_import_folder(&mut self, cx: &mut Context<Self>) {
        let rx = self.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some(t("Import from here").into()) }, cx);
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(mut picked))) = rx.await
                && let Some(dir) = picked.pop()
            {
                engine.import_browse(dir);
                let _ = this.update(cx, |_, cx| cx.notify());
            }
        })
        .detach();
    }

    /// Settings → Interface: the import tools.
    pub fn render_import_settings(&mut self, cx: &mut Context<Self>) -> Div {
        let game = self.engine.game().map(|g| g.id().to_string());
        let mo = game.as_deref().is_some_and(|g| vortex_core::import::mo2::SUPPORTED.contains(&g));
        let nmm = game.as_deref().is_some_and(|g| vortex_core::import::nmm::SUPPORTED.contains(&g));
        section(
            "Import",
            "Bring your mods over from another mod manager. Vortex: every game it manages, with profiles, load orders, downloads and what it has deployed. Mod Organizer and Nexus Mod Manager: the mods of the game Vortex RS manages now.",
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap_2()
                .child(self.import_button("import-open-vortex", "Import from Vortex…", ImportTool::Vortex, true, cx))
                .child(self.import_button("import-open-mo", "Import from Mod Organizer…", ImportTool::ModOrganizer, mo, cx))
                .child(self.import_button("import-open-nmm", "Import from NMM…", ImportTool::Nmm, nmm, cx)),
        )
    }

    /// The Games page's header action.
    pub fn render_import_action(&mut self, cx: &mut Context<Self>) -> Button {
        self.import_button("games-import-vortex", "Import from Vortex…", ImportTool::Vortex, true, cx)
            .small()
            .icon(crate::widgets::icon("import"))
    }

    /// The Mods page's "Import From MO" and "Import From NMM" (upstream's
    /// `mod-icons` actions, shown only for the games each tool supports),
    /// together under one "Import" menu.
    pub fn render_mods_import_actions(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
        let game = self.engine.game().map(|g| g.id().to_string());
        let mo = game.as_deref().is_some_and(|g| vortex_core::import::mo2::SUPPORTED.contains(&g));
        let nmm = game.as_deref().is_some_and(|g| vortex_core::import::nmm::SUPPORTED.contains(&g));
        if !mo && !nmm {
            return None;
        }
        let view = cx.entity().downgrade();
        Some(
            nav::button("mods-import")
                .ghost()
                .small()
                .icon(crate::widgets::icon("import"))
                .label(t("Import"))
                .dropdown_menu(move |mut menu, _, _| {
                    for (shown, label, tool) in [(mo, "Import From MO", ImportTool::ModOrganizer), (nmm, "Import From NMM", ImportTool::Nmm)] {
                        if shown {
                            let view = view.clone();
                            menu = menu.item(PopupMenuItem::new(t(label)).icon(crate::widgets::icon("import")).on_click(move |_, _, cx| {
                                let _ = view.update(cx, |this, cx| {
                                    this.engine.open_import(tool);
                                    cx.notify();
                                });
                            }));
                        }
                    }
                    menu
                })
                .into_any_element(),
        )
    }

    fn import_button(&mut self, id: &'static str, label: &'static str, tool: ImportTool, enabled: bool, cx: &mut Context<Self>) -> Button {
        nav::button(id).outline().label(t(label)).disabled(!enabled).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.engine.open_import(tool);
            cx.notify();
        }))
    }
}
