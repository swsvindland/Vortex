//! The shell's own state and the notification center (port of
//! `R/views/NotificationButton.tsx` and `R/views/Notification.tsx`):
//! the bell's list with grouping ("{{ count }} More"), "Dismiss" /
//! "Dismiss All", "Never show again" and the pop-ups' timing.

use std::time::Instant;

use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::engine::{Level, NoteCommand, Notification};
use vortex_core::notifications::{self, NoteEntry};

use crate::app::MainView;
use crate::i18n::{t, tr};
use crate::nav::{self, Nav as _};
use crate::theme::palette;
use crate::widgets::{icon, icon_button};

/// What the shell (notifications, dashboard, scan dialog, theme editor)
/// keeps between frames.
#[derive(Default)]
pub struct ShellUi {
    /// The notification group shown expanded ("{{ count }} More").
    pub expanded_group: Option<String>,
    /// The dashboard's "Customize your dashboard" mode.
    pub dashboard_edit: bool,
    /// "Add Dashlet" is open.
    pub add_dashlet_open: bool,
    /// "Select directories to scan" (`pages/scan.rs`).
    pub scan: Option<crate::pages::scan::ScanDialog>,
    /// The Theme tab (`pages/theme_settings.rs`).
    pub theme: crate::pages::theme_settings::ThemeUi,
    /// Feeds asked for since the game last changed: (feed key).
    pub feeds_requested: std::collections::BTreeSet<String>,
    /// The main window was attached to the tray.
    pub tray_attached: bool,
    /// "Recently Managed": for which active game, and the games.
    pub recent: Option<(Option<String>, Vec<String>)>,
}

fn level_icon(level: Level) -> (&'static str, Hsla) {
    let p = palette();
    match level {
        Level::Error => ("circle-alert", p.danger),
        Level::Warning => ("triangle-alert", p.warning),
        Level::Success => ("circle-check", p.success),
        Level::Info => ("info", p.info_strong),
    }
}

/// The bell's colour: the worst level shown.
pub fn worst_level(notes: &[Notification]) -> Option<Level> {
    notes.iter().map(|n| n.level).max_by_key(|l| match l {
        Level::Error => 3,
        Level::Warning => 2,
        _ => 1,
    })
}

impl MainView {
    /// One notification (or collapsed group) as upstream's `Notification`.
    fn render_note(&self, note: &Notification, count: usize, in_list: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = palette();
        let id = note.id;
        let (ic, color) = level_icon(note.level);
        let group = note.extra.group.clone().filter(|_| count > 1);
        // A collapsed group reads "<Multiple>" (upstream).
        let text = if group.is_some() { t("<Multiple>") } else { note.text.clone() };
        let title = note.extra.title.clone();
        let suppressible = note.extra.allow_suppress && note.extra.key.is_some();
        let dismissable = !note.extra.no_dismiss;
        let actions: Vec<(String, NoteCommand)> = note.actions.iter().map(|a| (a.label.clone(), a.command.clone())).collect();
        let at = note.at;

        let buttons = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_1()
            .children(actions.into_iter().enumerate().map(|(i, (label, command))| {
                let grouped = group.is_some();
                nav::button(SharedString::from(format!("note-{id}-{i}"))).outline().xsmall().label(t(&label)).on_click(cx.listener(
                    move |this, _: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        // Buttons that open a page or a dialog are the app's.
                        let handled = this.run_app_note_command(&command, window, cx);
                        if !handled && grouped {
                            this.engine.run_group_action(id, i);
                        } else if !handled {
                            this.engine.run_note_action(id, i);
                        }
                        cx.notify();
                    },
                ))
            }))
            .when_some(group.clone(), |d, g| {
                d.child(
                    nav::button(("note-more", id)).ghost().xsmall().label(tr("{{ count }} More", &[("count", (count - 1).to_string())])).on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            this.shell.expanded_group = Some(g.clone());
                            cx.notify();
                        }),
                    ),
                )
            })
            .when(suppressible, |d| {
                d.child(nav::button(("note-never", id)).ghost().xsmall().label(t("Never show again")).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        this.engine.suppress_notification(id);
                        cx.notify();
                    },
                )))
            });

        let dismiss_label = if group.is_some() { t("Dismiss All") } else { t("Dismiss") };
        div()
            .id(("note", id))
            .flex()
            .flex_row()
            .items_start()
            .gap_3()
            .p_2()
            .when(in_list, |d| d.border_b_1().border_color(p.stroke_weak))
            .child(icon(ic).with_size(px(16.)).text_color(color))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .when_some(title, |d, title| d.child(div().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(p.text_strong).child(t(&title))))
                    .child(div().text_size(px(12.)).text_color(p.text_moderate).child(text))
                    .child(buttons)
                    .when(in_list, |d| {
                        d.child(div().text_size(px(10.)).text_color(p.text_weak).child(tr("{{ time }} ago", &[("time", crate::fmt::duration(at.elapsed()))])))
                    }),
            )
            .when(dismissable, |d| {
                d.child(
                    icon_button(("dismiss", id), "x", 20.)
                        .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(dismiss_label.clone()).build(window, cx))
                        .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            this.engine.dismiss_notification_group(id);
                            cx.notify();
                        })),
                )
            })
    }

    /// The list under the bell: every notification, oldest first, groups
    /// collapsed (upstream `NotificationButton`'s popover).
    pub fn render_note_center(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        let notes = self.engine.snapshot().notifications.clone();
        // A group that is gone or down to one is collapsed again.
        if let Some(g) = &self.shell.expanded_group
            && notes.iter().filter(|n| n.extra.group.as_ref() == Some(g)).count() < 2
        {
            self.shell.expanded_group = None;
        }
        let entries: Vec<NoteEntry> = notifications::entries(&notes, self.shell.expanded_group.as_deref());
        let any_dismissable = notes.iter().any(|n| !n.extra.no_dismiss);
        div()
            .id("note-center")
            .occlude()
            .nav_layer()
            .absolute()
            .left(px(80.))
            .bottom(px(64.))
            .w(px(380.))
            .max_h(px(520.))
            .flex()
            .flex_col()
            .rounded(px(4.))
            .bg(p.surface_mid)
            .border_1()
            .border_color(p.surface_high)
            .shadow_lg()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(p.stroke_weak)
                    .child(div().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).child(t("Notifications")))
                    .when(any_dismissable, |d| {
                        d.child(nav::button("dismiss-all").ghost().xsmall().label(t("Dismiss All")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.engine.dismiss_all_notifications();
                            this.shell.expanded_group = None;
                            this.tray_open = false;
                            cx.notify();
                        })))
                    }),
            )
            .child(
                div()
                    .id("tray-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll().nav_scroll()
                    .when(entries.is_empty(), |d| d.child(div().p_3().text_size(px(12.)).text_color(p.text_subdued).child(t("No Notifications"))))
                    .children(entries.iter().map(|e| self.render_note(&notes[e.index], e.count, true, cx))),
            )
    }

    /// The notifications that still pop up (upstream `notificationHideAt`),
    /// newest at the bottom, at most four.
    pub fn render_note_popups(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        let now = Instant::now();
        let notes: Vec<Notification> = self.engine.snapshot().notifications.iter().filter(|n| notifications::is_popup(n, now)).cloned().collect();
        let entries = notifications::entries(&notes, None);
        let shown: Vec<NoteEntry> = entries.iter().rev().take(4).rev().copied().collect();
        div()
            .absolute()
            .bottom(px(24.))
            .left_0()
            .right_0()
            .flex()
            .flex_col()
            .items_center()
            .gap_2()
            .children(shown.into_iter().map(|e| {
                let id = notes[e.index].id;
                self.render_note(&notes[e.index], e.count, false, cx)
                    .max_w(px(640.))
                    .min_w(px(320.))
                    .px_3()
                    .rounded(px(8.))
                    .bg(p.surface_high)
                    .shadow_lg()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.engine.dismiss_notification_group(id);
                        cx.notify();
                    }))
            }))
    }

    /// The bell's badge: how many notifications there are (upstream's
    /// classic badge), coloured by the worst.
    pub fn render_bell_badge(&self) -> Option<Div> {
        let p = palette();
        let s = self.engine.snapshot();
        let count = s.notifications.len();
        let color = match worst_level(&s.notifications)? {
            Level::Error => p.danger,
            Level::Warning => p.warning,
            _ => p.info,
        };
        Some(
            div()
                .absolute()
                .top(px(-2.))
                .right(px(-2.))
                .min_w(px(18.))
                .h(px(18.))
                .px(px(4.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_2()
                .border_color(p.surface_base)
                .bg(color)
                .text_size(px(10.))
                .font_weight(FontWeight::BOLD)
                .text_color(p.text_inverted)
                .child(if count > 99 { "99+".to_string() } else { count.to_string() }),
        )
    }

    /// Open a folder without making it: the fallback when it is missing
    /// (upstream `open-directory`'s `openPath`, which then does nothing;
    /// this says the folder doesn't exist).
    pub fn open_folder(&self, folder: &vortex_core::interface::OpenFolder, cx: &mut Context<Self>) {
        if folder.path.exists() {
            cx.open_with_system(&folder.path);
        } else if let Some(fallback) = folder.fallback.as_ref().filter(|f| f.exists()) {
            cx.open_with_system(fallback);
        } else {
            self.engine.notify(Level::Warning, tr("{{ path }} doesn't exist", &[("path", folder.path.display().to_string())]));
        }
    }

    /// The Mods page's "Open" menu (upstream's `open-ext` actions).
    pub fn render_open_menu(&mut self, cx: &mut Context<Self>) -> AnyElement {
        use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
        let folders = self.engine.open_folders();
        let view = cx.entity().downgrade();
        nav::button("open-folders")
            .ghost()
            .small()
            .icon(icon("folder-open"))
            .label(t("Open"))
            .disabled(folders.is_empty())
            .dropdown_menu(move |mut menu, _, _| {
                for folder in &folders {
                    let (view, folder) = (view.clone(), folder.clone());
                    menu = menu.item(PopupMenuItem::new(t(folder.label)).icon(icon("folder-open")).on_click(move |_, _, cx| {
                        let _ = view.update(cx, |this, cx| this.open_folder(&folder, cx));
                    }));
                }
                menu
            })
            .into_any_element()
    }

    /// A mod's "Open Archive": its archive in the program that opens it.
    pub fn render_open_archive(&mut self, m: &vortex_core::state::ModEntry, cx: &mut Context<Self>) -> AnyElement {
        let archive = self.engine.snapshot().downloads.archive_of(m).map(|d| d.path.clone());
        nav::button("details-archive")
            .small()
            .ghost()
            .icon(icon("archive"))
            .label(t("Open Archive"))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| match archive.as_ref().filter(|a| a.is_file()) {
                Some(path) => cx.open_with_system(path),
                None => {
                    this.engine.send_note(vortex_core::notifications::Note::new(Level::Error, t("The mod archive could not be found.")).title(t("Failed to open mod archive")));
                }
            }))
            .into_any_element()
    }

    /// Every tick: notifications whose own time is over go (upstream's
    /// `displayMS` timer), and the window is attached to the tray once.
    pub fn shell_tick(&mut self, window: &mut Window) {
        self.engine.expire_notifications();
        if !self.shell.tray_attached {
            self.shell.tray_attached = true;
            crate::tray::attach(window);
        }
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui_kit's glob brings its own `test` attribute.
    use std::time::Instant;

    use vortex_core::engine::{Level, Notification};

    use super::worst_level;

    #[test]
    fn bell_colour_is_the_worst_level() {
        let note = |id, level| Notification { id, level, text: String::new(), at: Instant::now(), actions: Vec::new(), extra: Default::default() };
        assert_eq!(worst_level(&[]), None);
        assert_eq!(worst_level(&[note(1, Level::Info), note(2, Level::Warning), note(3, Level::Success)]), Some(Level::Warning));
        assert_eq!(worst_level(&[note(1, Level::Error), note(2, Level::Warning)]), Some(Level::Error));
    }
}
