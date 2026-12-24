//! The Mac's menu bar, and the shortcuts only the Mac has (not in upstream,
//! where Electron brings its own). GPUI shows each item's shortcut from the
//! key bindings and greys out what the focused part of the window can't do.

use gpui_kit::component::input;
use gpui_kit::*;

use crate::app::{self, MainView};
use crate::i18n::t;

gpui_kit::actions!(vortex_mac, [Quit, Hide, HideOthers, ShowAll, About, InstallFromFile, CloseWindow, Minimize, Zoom, HelpCentre, ViewLogs]);

fn key_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("alt-cmd-h", HideOthers, None),
        KeyBinding::new("cmd-o", InstallFromFile, None),
        KeyBinding::new("cmd-w", CloseWindow, None),
        KeyBinding::new("cmd-m", Minimize, None),
        // The key labelled "delete" is Backspace here; alone it is easily hit.
        KeyBinding::new("cmd-backspace", app::RemoveSelected, Some("VortexList")),
    ]
}

fn menus() -> Vec<Menu> {
    use input::{Copy, Cut, Paste, Redo, Undo};
    let line = MenuItem::separator;
    vec![
        Menu::new("Vortex RS").items([
            MenuItem::action(format!("{} Vortex RS", t("About")), About),
            line(),
            MenuItem::action(format!("{}…", t("Settings")), app::ShowSettings),
            line(),
            MenuItem::os_submenu(t("Services"), SystemMenuType::Services),
            line(),
            MenuItem::action(t("Hide Vortex RS"), Hide),
            MenuItem::action(t("Hide Others"), HideOthers),
            MenuItem::action(t("Show All"), ShowAll),
            line(),
            MenuItem::action(t("Quit Vortex RS"), Quit),
        ]),
        Menu::new(t("File")).items([
            MenuItem::action(format!("{}…", t("Install From File")), InstallFromFile),
            MenuItem::action(t("Apply"), app::ApplyChanges),
            line(),
            MenuItem::action(t("Close Window"), CloseWindow),
        ]),
        Menu::new(t("Edit")).items([
            MenuItem::os_action(t("Undo"), Undo, OsAction::Undo),
            MenuItem::os_action(t("Redo"), Redo, OsAction::Redo),
            line(),
            MenuItem::os_action(t("Cut"), Cut, OsAction::Cut),
            MenuItem::os_action(t("Copy"), Copy, OsAction::Copy),
            MenuItem::os_action(t("Paste"), Paste, OsAction::Paste),
            MenuItem::os_action(t("Select All"), input::SelectAll, OsAction::SelectAll),
            line(),
            MenuItem::action(t("Search Mods"), app::FocusSearch),
        ]),
        Menu::new(t("View")).items([
            MenuItem::action(t("Dashboard"), app::ShowDashboard),
            MenuItem::action(t("Mods"), app::ShowMods),
            MenuItem::action(t("Collections"), app::ShowCollections),
            MenuItem::action(t("Downloads"), app::ShowDownloads),
            MenuItem::action(t("Games"), app::ShowGames),
            line(),
            MenuItem::action(t("Next Page"), app::NextPage),
            MenuItem::action(t("Previous Page"), app::PrevPage),
            line(),
            MenuItem::action(t("Toggle Side Menu"), app::ToggleMenu),
        ]),
        // GPUI knows this one by its name: the system adds the open windows.
        Menu::new(t("Window")).items([MenuItem::action(t("Minimize"), Minimize), MenuItem::action(t("Zoom"), Zoom)]),
        Menu::new(t("Help")).items([MenuItem::action(t("Help centre"), HelpCentre), MenuItem::action(t("View logs"), ViewLogs)]),
    ]
}

/// Before the window opens.
pub fn start(cx: &mut App) {
    cx.bind_keys(key_bindings());
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &CloseWindow, cx| in_window(cx, |window| window.remove_window()));
    cx.on_action(|_: &Minimize, cx| in_window(cx, |window| window.minimize_window()));
    cx.on_action(|_: &Zoom, cx| in_window(cx, |window| window.zoom_window()));
    show(cx);
}

/// Put the menus up, again when the language changes.
pub fn show(cx: &App) {
    cx.set_menus(menus());
}

/// Once the action is through: it is still in the window it came from.
fn in_window(cx: &mut App, act: impl FnOnce(&mut Window) + 'static) {
    cx.defer(move |cx| {
        if let Some(window) = cx.active_window() {
            let _ = window.update(cx, |_, window, _| act(window));
        }
    });
}

/// What the menus open in the main window.
pub fn handle<E: InteractiveElement>(view: E, cx: &mut Context<MainView>) -> E {
    view.on_action(cx.listener(|this, _: &About, _, cx| {
        this.open_about_dialog(cx);
        cx.notify();
    }))
    .on_action(cx.listener(|this, _: &InstallFromFile, _, cx| this.pick_and_install(cx)))
    .on_action(cx.listener(|_, _: &HelpCentre, _, cx| cx.open_url(crate::pages::extras::WIKI_URL)))
    .on_action(cx.listener(|this, _: &ViewLogs, _, cx| {
        this.open_logs_dialog(cx);
        cx.notify();
    }))
}

#[cfg(test)]
mod tests {
    // Not `*`: GPUI has a `test` of its own.
    use super::{Keymap, MenuItem, OperatingSystem, app, key_bindings, menus};

    /// The menus as they show, with the shortcuts GPUI finds for them.
    fn shown() -> String {
        let keymap = Keymap::new(app::key_bindings().into_iter().chain(key_bindings()).collect());
        let mut out = String::new();
        for menu in menus() {
            out += &format!("[{}]\n", menu.name);
            for item in menu.items {
                match item {
                    MenuItem::Separator => out += "-\n",
                    MenuItem::SystemMenu(m) => out += &format!("{} >\n", m.name),
                    MenuItem::Submenu(m) => panic!("{}", m.name),
                    MenuItem::Action { name, action, .. } => {
                        let keys = keymap.bindings_for_action(action.as_ref()).next().map(|b| b.keystrokes()[0].inner().unparse(OperatingSystem::Mac));
                        out += &format!("{name} {}", keys.unwrap_or_default());
                        out = out.trim_end().to_string() + "\n";
                    }
                }
            }
        }
        out
    }

    #[test]
    fn the_menus_and_their_shortcuts() {
        assert_eq!(
            shown(),
            "[Vortex RS]\nAbout Vortex RS\n-\nSettings… cmd-,\n-\nServices >\n-\nHide Vortex RS cmd-h\nHide Others alt-cmd-h\nShow All\n-\nQuit Vortex RS cmd-q\n\
             [File]\nInstall From File… cmd-o\nApply cmd-d\n-\nClose Window cmd-w\n\
             [Edit]\nUndo\nRedo\n-\nCut\nCopy\nPaste\nSelect All\n-\nSearch Mods cmd-f\n\
             [View]\nDashboard cmd-1\nMods cmd-2\nCollections cmd-3\nDownloads cmd-4\nGames cmd-5\n-\nNext Page ctrl-tab\nPrevious Page ctrl-shift-tab\n-\nToggle Side Menu cmd-b\n\
             [Window]\nMinimize cmd-m\nZoom\n\
             [Help]\nHelp centre\nView logs\n"
        );
    }

    /// The Mac's own shortcuts mean what they do in every app.
    #[test]
    fn no_shortcut_means_two_things() {
        let mut seen = std::collections::HashMap::new();
        for binding in app::key_bindings().into_iter().chain(key_bindings()) {
            let keys = binding.keystrokes()[0].inner().unparse(OperatingSystem::Mac);
            if let Some(other) = seen.insert(keys.clone(), binding.action().name()) {
                panic!("{keys}: {other} and {}", binding.action().name());
            }
        }
        assert!(seen.contains_key("cmd-q") && seen.contains_key("cmd-backspace"), "{seen:?}");
    }
}
