//! Games page (`GamePicker.tsx`): supported games and where they are installed.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{IconName, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::engine::Level;

use crate::app::MainView;
use crate::pages::{page_body, page_header};
use crate::theme::palette;
use crate::widgets::{label_value, panel, pill};

impl MainView {
    pub fn render_games(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        // "Scan for missing games" (`pages/scan.rs`).
        let scan = self.render_scan_button(cx);
        let current = self.engine.snapshot().game.clone();
        let import = self.render_import_action(cx);
        let games: Vec<(String, String)> = vortex_core::games::all().iter().map(|g| (g.id().to_string(), g.name().to_string())).collect();

        let cards = games.into_iter().map(|(id, name)| {
            let managed = current.as_ref().filter(|g| g.id == id);
            // Every game's own location, managed or not (upstream's picker
            // lists discovered games apart from undiscovered ones).
            let location = self.engine.locate_game(&id);
            let dir = managed.and_then(|g| g.dir.clone()).or(location.dir);
            let store = managed.and_then(|g| g.store.clone()).or(location.store);
            let id_manage = id.clone();
            let id_browse = id.clone();
            panel()
                .w(px(420.))
                .p_4()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1().text_size(px(16.)).font_weight(FontWeight::MEDIUM).child(name))
                        .when(managed.is_some(), |d| d.child(pill("Managed", p.success_weak, p.text_strong))),
                )
                .child(label_value("Folder", dir.as_ref().map(|d| d.display().to_string()).unwrap_or_else(|| "Not found".into())))
                .when_some(store, |d, s| d.child(label_value("Store", format!("{s:?}"))))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap_2()
                        .pt_2()
                        .when(managed.is_none(), |d| {
                            d.child(Button::new(SharedString::from(format!("manage-{id}"))).small().primary().label("Manage").on_click(cx.listener(
                                move |this, _: &ClickEvent, _, cx| {
                                    this.engine.select_game(&id_manage);
                                    cx.notify();
                                },
                            )))
                        })
                        .child(
                            Button::new(SharedString::from(format!("browse-{id}")))
                                .small()
                                .outline()
                                .icon(IconName::FolderOpen)
                                .label("Set game folder…")
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.pick_game_folder_for(id_browse.clone(), cx))),
                        )
                        .when_some(dir, |d, dir| {
                            d.child(
                                Button::new(SharedString::from(format!("open-{id}")))
                                    .small()
                                    .ghost()
                                    .label(crate::i18n::t("Open Game Folder"))
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.open_path(&dir, cx))),
                            )
                        })
                        // Upstream's "Open Mod Folder": the game's staging folder.
                        .when(managed.is_some(), |d| {
                            let staging = self.engine.paths.staging(&id);
                            d.child(
                                Button::new(SharedString::from(format!("open-mods-{id}")))
                                    .small()
                                    .ghost()
                                    .label(crate::i18n::t("Open Mod Folder"))
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.open_path(&staging, cx))),
                            )
                        }),
                )
        });

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(page_header("gamepad-2", "Games", "Games Vortex RS can manage. More are ported from Vortex over time.", div().flex().flex_row().gap_2().child(import).child(scan)))
            .child(page_body("games-body").child(div().flex().flex_row().flex_wrap().gap_3().children(cards)))
            .into_any_element()
    }

    pub fn pick_game_folder_for(&mut self, id: String, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Use this folder".into()) });
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(mut paths))) = rx.await
                && let Some(dir) = paths.pop()
            {
                if let Err(e) = engine.set_game_dir_for(&id, dir) {
                    engine.notify(Level::Error, format!("{e:#}"));
                }
                let _ = this.update(cx, |_, cx| cx.notify());
            }
        })
        .detach();
    }
}
