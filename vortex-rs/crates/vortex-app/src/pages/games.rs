//! Games page (`GamePicker.tsx`): supported games, where they are installed
//! and which are managed.

use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{IconName, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::engine::Level;

use crate::app::{MENU_WIDTH, MENU_WIDTH_COLLAPSED, MainView, Page, SPINE_WIDTH};
use crate::i18n::t;
use crate::nav::{self, Nav as _};
use crate::pages::{page_body, page_header};
use crate::theme::palette;
use crate::widgets::{panel, pill};

/// Between cards, and around the page (`page_body`).
const GAP: f32 = 12.;
const PADDING: f32 = 24.;
/// The narrowest card that holds its three folder buttons in one row.
const MIN_CARD: f32 = 460.;

/// How many cards fit next to each other in a page `width` wide. The cards
/// then share the whole width.
fn columns(width: f32) -> u16 {
    let inner = width - 2. * PADDING;
    (((inner + GAP) / (MIN_CARD + GAP)).floor() as u16).max(1)
}

/// "Folder", "Store": a short label and its value on one line.
fn card_line(id: String, label: &str, value: String) -> Stateful<Div> {
    let p = palette();
    let full = value.clone();
    div()
        .id(SharedString::from(id))
        .flex()
        .flex_row()
        .gap_2()
        .text_size(px(12.))
        .child(div().w(px(44.)).flex_none().text_color(p.text_subdued).child(crate::i18n::t(label)))
        .child(div().flex_1().min_w_0().truncate().text_color(p.text_strong).child(value))
        // A longer path is cut off: the tooltip has all of it.
        .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
}

impl MainView {
    pub fn render_games(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        // "Scan for missing games" (`pages/scan.rs`).
        let scan = self.render_scan_button(cx);
        let import = self.render_import_action(cx);
        let managed: Vec<String> = self.engine.snapshot().managed_games.iter().map(|g| g.id.clone()).collect();
        let mut games: Vec<(String, String)> = vortex_core::games::all().iter().map(|g| (g.id().to_string(), g.name().to_string())).collect();
        // Upstream's "Managed" section comes first.
        games.sort_by_key(|(id, _)| !managed.contains(id));

        let menu = if self.menu_collapsed { MENU_WIDTH_COLLAPSED } else { MENU_WIDTH };
        let columns = columns(window.viewport_size().width.as_f32() - SPINE_WIDTH - menu);

        let cards = games.into_iter().map(|(id, name)| {
            let managed = managed.contains(&id);
            // Every game's own location, managed or not (upstream's picker
            // lists discovered games apart from undiscovered ones).
            let location = self.engine.locate_game(&id);
            let (dir, store) = (location.dir, location.store);
            let (id_open, id_browse) = (id.clone(), id.clone());
            let open = nav::button(SharedString::from(format!("manage-{id}"))).small();
            // Upstream's lead actions: "Open" goes to a managed game, "Manage" adds one.
            let open = if managed { open.outline().label(crate::i18n::t("Open")) } else { open.primary().label(crate::i18n::t("Manage")) };
            panel()
                .p_4()
                .flex()
                .flex_col()
                .gap_2()
                .nav_group()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1().min_w_0().truncate().text_size(px(16.)).font_weight(FontWeight::MEDIUM).child(name))
                        .when(managed, |d| d.child(pill(t("Managed"), p.success_weak, p.text_strong)))
                        .child(open.on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.open_game(&id_open, managed, window, cx)))),
                )
                .child(card_line(
                    format!("folder-{id}"),
                    "Folder",
                    dir.as_ref().map(|d| d.display().to_string()).unwrap_or_else(|| crate::i18n::t("Not found").to_string()),
                ))
                .when_some(store, |d, s| d.child(card_line(format!("store-{id}"), "Store", format!("{s:?}"))))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap_2()
                        .pt_2()
                        .child(
                            nav::button(SharedString::from(format!("browse-{id}")))
                                .small()
                                .outline()
                                .icon(IconName::FolderOpen)
                                .label(t("Set game folder…"))
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.pick_game_folder_for(id_browse.clone(), false, cx))),
                        )
                        .when_some(dir, |d, dir| {
                            d.child(
                                nav::button(SharedString::from(format!("open-{id}")))
                                    .small()
                                    .ghost()
                                    .label(crate::i18n::t("Open Game Folder"))
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.open_path(&dir, cx))),
                            )
                        })
                        // Upstream's "Open Mod Folder": the game's staging folder.
                        .when(managed, |d| {
                            let staging = self.engine.paths.staging(&id);
                            d.child(
                                nav::button(SharedString::from(format!("open-mods-{id}")))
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
            .child(page_header(
                "gamepad-2",
                "Games",
                "Games Vortex RS can manage. More are ported from Vortex over time.",
                div().flex().flex_row().flex_wrap().justify_end().items_center().gap_2().child(import).child(scan),
            ))
            .child(page_body("games-body").child(div().grid().grid_cols(columns).gap(px(GAP)).children(cards)))
            .into_any_element()
    }

    /// Make a game the active one: from its card, the rail or the dashboard.
    /// A game that was managed already opens on its mods (upstream `selectGame`).
    pub fn open_game(&mut self, id: &str, show_mods: bool, window: &mut Window, cx: &mut Context<Self>) {
        // A game not found yet is managed once the user says where it is
        // (upstream `manageGameUndiscovered`).
        let managed = self.engine.snapshot().managed_games.iter().any(|g| g.id == id);
        if !managed && self.engine.locate_game(id).dir.is_none() {
            self.pick_game_folder_for(id.to_string(), true, cx);
            return;
        }
        let active = self.engine.snapshot().game.as_ref().is_some_and(|g| g.id == id);
        // Stays on the page when the engine can't switch now; it says why.
        if (active || self.engine.select_game(id)) && show_mods {
            self.go(Page::Mods, window, cx);
        }
        cx.notify();
    }

    /// Asks where the game is; `manage` starts managing it there.
    pub fn pick_game_folder_for(&mut self, id: String, manage: bool, cx: &mut Context<Self>) {
        let rx = self.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some(t("Use this folder").into()) }, cx);
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(mut paths))) = rx.await
                && let Some(dir) = paths.pop()
            {
                match engine.set_game_dir_for(&id, dir) {
                    Err(e) => engine.notify(Level::Error, format!("{e:#}")),
                    Ok(()) if manage => {
                        engine.select_game(&id);
                    }
                    Ok(()) => {}
                }
                let _ = this.update(cx, |_, cx| cx.notify());
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::{GAP, MIN_CARD, PADDING, columns};

    #[test]
    fn cards_fill_the_page() {
        let two = 2. * MIN_CARD + GAP + 2. * PADDING;
        assert_eq!(columns(two - 1.), 1);
        assert_eq!(columns(two), 2);
        // The default window (1360 wide) with the menu open: two columns, nothing left over.
        assert_eq!(columns(1360. - crate::app::SPINE_WIDTH - crate::app::MENU_WIDTH), 2);
        assert_eq!(columns(2560. - crate::app::SPINE_WIDTH - crate::app::MENU_WIDTH), 4);
        assert_eq!(columns(100.), 1, "never none");
    }
}
