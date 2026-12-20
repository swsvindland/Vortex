//! "Select directories to scan" (port of `gamemode_management/views/
//! PathSelection.tsx` and the Games page's "Scan" button): the folders the
//! search for missing games and tools walks, fixed drives by default.

use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::{Disableable as _, IconName, Sizable as _};
use gpui_kit::*;

use crate::app::MainView;
use crate::i18n::{t, tr};
use crate::nav;
use crate::theme::palette;

/// The dialog's folders, before "Scan".
#[derive(Debug, Clone, Default)]
pub struct ScanDialog {
    pub paths: Vec<String>,
}

impl MainView {
    /// Open the dialog with the folders searched last, else the fixed drives.
    pub fn open_scan_dialog(&mut self, cx: &mut Context<Self>) {
        let saved = self.engine.snapshot().settings.interface.search_paths.clone();
        let paths = if saved.is_empty() { vortex_core::discovery::default_search_paths() } else { saved };
        self.shell.scan = Some(ScanDialog { paths });
        cx.notify();
    }

    /// Pick a folder for row `index` ("Change"), or a new row.
    fn browse_search_path(&mut self, index: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let rx = self.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some(t("Select").into()) }, cx);
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(mut picked))) = rx.await
                && let Some(dir) = picked.pop()
            {
                let _ = this.update(cx, |view, cx| {
                    if let Some(scan) = view.shell.scan.as_mut() {
                        let dir = dir.display().to_string();
                        match index.and_then(|i| scan.paths.get_mut(i)) {
                            Some(row) => *row = dir,
                            None => scan.paths.push(dir),
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn render_scan_dialog(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let scan = self.shell.scan.clone()?;
        let p = palette();
        let rows = scan.paths.iter().enumerate().map(|(i, path)| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .px_2()
                        .py_1()
                        .rounded(px(4.))
                        .bg(p.panel_dark)
                        .border_1()
                        .border_color(p.stroke_weak)
                        .text_size(px(13.))
                        .truncate()
                        .child(path.clone()),
                )
                .child(
                    nav::icon_button(("scan-change", i), 20.)
                        .xsmall()
                        .ghost()
                        .icon(IconName::FolderOpen)
                        .tooltip(t("Change"))
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.browse_search_path(Some(i), window, cx))),
                )
                .child(nav::icon_button(("scan-remove", i), 20.).xsmall().ghost().icon(IconName::Close).tooltip(t("Remove")).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        if let Some(scan) = this.shell.scan.as_mut()
                            && i < scan.paths.len()
                        {
                            scan.paths.remove(i);
                        }
                        cx.notify();
                    },
                )))
        });
        let can_scan = !scan.paths.is_empty();
        let dialog = div()
            .id("scan-dialog")
            .flex()
            .flex_col()
            .gap_4()
            .p_6()
            .w(px(560.))
            .rounded(px(8.))
            .bg(p.panel)
            .border_1()
            .border_color(p.stroke_weak)
            .shadow_xl()
            .child(div().text_size(px(18.)).font_weight(FontWeight::MEDIUM).child(t("Select directories to scan")))
            .child(div().flex().flex_col().gap_2().children(rows))
            .child(
                div().flex().flex_row().child(
                    nav::button("scan-add")
                        .small()
                        .ghost()
                        .icon(IconName::Plus)
                        .label(t("Add a search path"))
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.browse_search_path(None, window, cx))),
                ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1())
                    .child(nav::button("scan-cancel").ghost().label(t("Cancel")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.shell.scan = None;
                        cx.notify();
                    })))
                    .child(nav::button("scan-start").primary().label(t("Scan")).disabled(!can_scan).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        if let Some(scan) = this.shell.scan.take() {
                            this.engine.start_game_search(scan.paths);
                        }
                        cx.notify();
                    }))),
            );
        Some(crate::pages::settings::scrim(dialog.into_any_element()))
    }

    /// The Games page's scan control: "Scan for missing games", or the
    /// running scan with "Cancel".
    pub fn render_scan_button(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let progress = self.engine.snapshot().discovery.clone();
        match progress {
            None => nav::button("games-scan")
                .small()
                .outline()
                .icon(crate::widgets::icon("search"))
                .label(t("Scan for missing games"))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.open_scan_dialog(cx)))
                .into_any_element(),
            Some(d) => div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .max_w(px(320.))
                        .text_size(px(12.))
                        .text_color(p.text_subdued)
                        .truncate()
                        .child(tr("Discovery running: {{ path }} ({{ count }} directories searched)", &[
                            ("path", d.current.clone()),
                            ("count", d.searched.load(std::sync::atomic::Ordering::Relaxed).to_string()),
                        ])),
                )
                .child(nav::button("games-scan-cancel").small().ghost().label(t("Cancel")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.engine.cancel_game_search();
                    cx.notify();
                })))
                .into_any_element(),
        }
    }
}
