//! Mods page (`MM/views/ModList.tsx`): legacy SuperTable look, virtualized.

use std::ops::Range;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::{Disableable as _, IconName, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::state::ModEntry;

use crate::app::MainView;
use crate::pages::page_header;
use crate::theme::palette;
use crate::widgets::{empty_state, icon, label_value, status_chip, th};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ModFilter {
    #[default]
    All,
    Enabled,
    Disabled,
    Collection,
}

impl ModFilter {
    pub fn matches(self, m: &ModEntry) -> bool {
        match self {
            ModFilter::All => true,
            ModFilter::Enabled => m.enabled,
            ModFilter::Disabled => !m.enabled,
            ModFilter::Collection => m.collection.is_some(),
        }
    }
    fn label(self) -> &'static str {
        match self {
            ModFilter::All => "All",
            ModFilter::Enabled => "Enabled",
            ModFilter::Disabled => "Disabled",
            ModFilter::Collection => "From collections",
        }
    }
}

const ROW_H: f32 = 36.;

impl MainView {
    pub fn render_mods(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        self.refresh_mod_rows(cx);
        let (total, enabled, game_name, has_dir) = {
            let s = self.engine.snapshot();
            (
                s.game_state.mods.len(),
                s.game_state.mods.values().filter(|m| m.enabled).count(),
                s.game.as_ref().map(|g| g.name.clone()).unwrap_or_default(),
                s.game.as_ref().is_some_and(|g| g.dir.is_some()),
            )
        };

        let actions = div()
            .flex()
            .flex_row()
            .gap_1()
            .child(
                Button::new("install-file")
                    .ghost()
                    .small()
                    .icon(IconName::Plus)
                    .label("Install From File")
                    .disabled(!has_dir)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.pick_and_install(cx))),
            )
            .child(
                Button::new("open-staging")
                    .ghost()
                    .small()
                    .icon(IconName::FolderOpen)
                    .label("Open…")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        if let Some(g) = this.engine.game() {
                            let path = this.engine.paths.staging(g.id());
                            this.open_path(&path, cx);
                        }
                    })),
            )
            .child(
                Button::new("purge")
                    .ghost()
                    .small()
                    .icon(icon("eraser"))
                    .label("Purge")
                    .tooltip("Remove all deployed files from the game folder")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, _| this.engine.purge())),
            )
            .child(
                Button::new("deploy")
                    .ghost()
                    .small()
                    .icon(IconName::RefreshCw)
                    .label("Apply")
                    .tooltip("Deploy enabled mods into the game folder (Ctrl+D)")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, _| this.engine.deploy())),
            );

        let header = page_header("puzzle", "Mods", "Manage the mods installed for this game.", actions);

        if total == 0 {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .child(header)
                .child(
                    empty_state("puzzle", "You don't have any installed mods", "Install a collection, or drop in an archive with Install From File.").child(
                        Button::new("goto-collections")
                            .primary()
                            .label(format!("Get {game_name} collections"))
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.go(crate::app::Page::Collections, window, cx))),
                    ),
                )
                .into_any_element();
        }

        let filter_bar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_6()
            .py_2()
            .child(div().w(px(280.)).child(Input::new(&self.mod_search).small().cleanable(true).prefix(icon("search").with_size(px(14.)))))
            .children([ModFilter::All, ModFilter::Enabled, ModFilter::Disabled, ModFilter::Collection].into_iter().map(|f| {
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
                    .child(f.label())
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.mod_filter = f;
                        cx.notify();
                    }))
            }))
            .child(div().flex_1())
            .child(div().text_size(px(12.)).text_color(p.text_subdued).child(format!(
                "{} shown · {enabled} of {total} enabled",
                self.mod_rows.len()
            )));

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
            .child(th("Status").w(px(104.)).flex_none())
            .child(th("Mod Name").flex_1().min_w_0())
            .child(th("Version").w(px(110.)).flex_none().text_right())
            .child(th("Mod Type").w(px(150.)).flex_none())
            .child(th("Collection").w(px(160.)).flex_none())
            .child(th("Installed").w(px(100.)).flex_none());

        let list = uniform_list(
            "mods-list",
            self.mod_rows.len(),
            cx.processor(|this, range: Range<usize>, _window, cx| this.render_mod_rows(range, cx)),
        )
        .track_scroll(&self.mods_scroll)
        .size_full();

        let details = self.selected_mod.clone().and_then(|id| self.render_mod_details(&id, cx));

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(filter_bar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .child(
                        div()
                            .id("mods-table")
                            .key_context("VortexList")
                            .track_focus(&self.list_focus)
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            .child(table_header)
                            .child(div().flex_1().min_h_0().child(list)),
                    )
                    .when_some(details, |d, details| d.child(details)),
            )
            .into_any_element()
    }

    fn render_mod_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = palette();
        let s = self.engine.snapshot();
        let mut out = Vec::with_capacity(range.len());
        for ix in range {
            let Some(id) = self.mod_rows.get(ix) else { continue };
            let Some(m) = s.game_state.mods.get(id) else { continue };
            let selected = self.selected_mod.as_deref() == Some(id.as_str());
            let id_click = id.clone();
            let id_toggle = id.clone();
            let enabled = m.enabled;
            let collection = m
                .collection
                .as_ref()
                .map(|c| s.game_state.collections.get(c).map(|e| e.name.clone()).unwrap_or_else(|| c.clone()))
                .unwrap_or_default();
            out.push(
                div()
                    .id(("mod-row", ix))
                    .w_full()
                    .h(px(ROW_H))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .px_6()
                    .text_size(px(12.))
                    .text_color(p.text_strong)
                    .cursor_pointer()
                    .when(selected, |d| d.bg(p.tint_low))
                    .hover(|s| s.bg(if selected { p.tint_mid } else { p.tint_low }))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.selected_mod = Some(id_click.clone());
                        this.confirm_remove = None;
                        window.focus(&this.list_focus, cx);
                        cx.notify();
                    }))
                    .child(
                        div().w(px(104.)).flex_none().child(
                            status_chip(enabled)
                                .id(("mod-toggle", ix))
                                .cursor_pointer()
                                .hover(|s| s.opacity(0.85))
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    cx.stop_propagation();
                                    this.engine.set_mod_enabled(&id_toggle, !enabled);
                                    cx.notify();
                                })),
                        ),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(m.name.clone()))
                    .child(div().w(px(110.)).flex_none().text_right().truncate().text_color(p.text_moderate).child(m.version.clone().unwrap_or_default()))
                    .child(div().w(px(150.)).flex_none().truncate().text_color(p.text_subdued).child(if m.mod_type.is_empty() { "Default".to_string() } else { m.mod_type.clone() }))
                    .child(div().w(px(160.)).flex_none().truncate().text_color(p.text_subdued).child(collection))
                    .child(div().w(px(100.)).flex_none().truncate().text_color(p.text_subdued).child(crate::fmt::ago(m.installed_at)))
                    .into_any_element(),
            );
        }
        out
    }

    fn render_mod_details(&mut self, id: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = palette();
        let m = self.engine.snapshot().game_state.mods.get(id).cloned()?;
        let staging = self.engine.game().map(|g| self.engine.paths.staging(g.id()).join(&m.id));
        let confirm = self.confirm_remove.as_deref() == Some(id);
        let id_owned = id.to_string();
        let nexus_url = m.nexus.as_ref().map(|n| format!("https://www.nexusmods.com/{}/mods/{}", n.domain, n.mod_id));
        let warnings: Vec<String> = m
            .attributes
            .get("installWarnings")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).take(8).collect())
            .unwrap_or_default();

        Some(
            div()
                .id("mod-details")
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
                        .items_start()
                        .gap_2()
                        .p_4()
                        .border_b_1()
                        .border_color(p.stroke_weak)
                        .child(div().flex_1().min_w_0().text_size(px(16.)).font_weight(FontWeight::MEDIUM).child(m.name.clone()))
                        .child(crate::widgets::icon_button("close-details", "x", 24.).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.selected_mod = None;
                            cx.notify();
                        }))),
                )
                .child(
                    div()
                        .id("mod-details-body")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .p_4()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(label_value("Status", if m.enabled { "Enabled" } else { "Disabled" }))
                        .child(label_value("Version", m.version.clone().unwrap_or_else(|| "–".into())))
                        .when_some(m.author.clone(), |d, a| d.child(label_value("Author", a)))
                        .child(label_value("Mod type", if m.mod_type.is_empty() { "Default".to_string() } else { m.mod_type.clone() }))
                        .child(label_value("Installer", m.installer.clone()))
                        .when_some(m.category.clone(), |d, c| d.child(label_value("Category", c)))
                        .when_some(m.archive_name.clone(), |d, a| d.child(label_value("Archive", a)))
                        .when_some(m.archive_size, |d, s| d.child(label_value("Archive size", crate::fmt::bytes(s))))
                        .when_some(m.collection.clone(), |d, c| d.child(label_value("Collection", c)))
                        .when_some(m.nexus.as_ref().map(|n| format!("{} / file {}", n.mod_id, n.file_id)), |d, n| d.child(label_value("Nexus mod", n)))
                        .child(label_value("Installed", m.installed_at.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()))
                        .when(!m.rules.is_empty(), |d| d.child(label_value("Rules", format!("{}", m.rules.len()))))
                        .when(!warnings.is_empty(), |d| {
                            d.child(div().mt_3().text_size(px(12.)).text_color(p.warning).child("Install notes"))
                                .children(warnings.into_iter().map(|w| div().text_size(px(11.)).text_color(p.text_subdued).child(w)))
                        }),
                )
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
                                    Button::new("details-toggle")
                                        .small()
                                        .map(|b| if m.enabled { b.outline() } else { b.primary() })
                                        .label(if m.enabled { "Disable" } else { "Enable" })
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
                                    d.child(Button::new("details-open").small().ghost().icon(IconName::FolderOpen).label("Open folder").on_click(
                                        cx.listener(move |this, _: &ClickEvent, _, cx| this.open_path(&path, cx)),
                                    ))
                                })
                                .when_some(nexus_url, |d, url| {
                                    d.child(
                                        Button::new("details-nexus")
                                            .small()
                                            .ghost()
                                            .icon(IconName::ExternalLink)
                                            .tooltip("View on Nexus Mods")
                                            .on_click(move |_, _, cx| cx.open_url(&url)),
                                    )
                                }),
                        )
                        .child(
                            Button::new("details-remove")
                                .small()
                                .danger()
                                .w_full()
                                .label(if confirm { "Click again to remove (deletes the staged files)" } else { "Remove" })
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    if this.confirm_remove.as_deref() == Some(id_owned.as_str()) {
                                        this.engine.remove_mod(&id_owned);
                                        this.confirm_remove = None;
                                        this.selected_mod = None;
                                    } else {
                                        this.confirm_remove = Some(id_owned.clone());
                                    }
                                    cx.notify();
                                })),
                        ),
                )
                .into_any_element(),
        )
    }

    pub fn pick_and_install(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some("Install".into()) });
        let engine = self.engine.clone();
        cx.spawn(async move |_, _| {
            if let Ok(Ok(Some(paths))) = rx.await {
                for path in paths {
                    let e = engine.clone();
                    engine.spawn(async move { e.install_archive(path, None).await });
                }
            }
        })
        .detach();
    }
}
