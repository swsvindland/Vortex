//! Choosing files and folders where the system shows no dialog for it:
//! Gaming Mode on the Steam Deck has no file chooser. Made for a controller:
//! A opens a folder or picks a file, the places along the top go to the
//! usual folders and an SD card.

use std::path::{Path, PathBuf};

use futures::channel::oneshot;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::app::MainView;
use crate::i18n::{t, tr};
use crate::nav::{self, Nav as _};
use crate::pages::collection_dialogs::{footer, modal, scrim};
use crate::theme::palette;
use crate::widgets::icon;

/// More than this many in one folder are not listed.
const MAX_ENTRIES: usize = 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
}

/// What is in `dir`: folders first, then files if they are wanted; both by
/// name, without hidden ones.
pub(crate) fn entries(dir: &Path, files: bool) -> std::io::Result<Vec<Entry>> {
    let mut found: Vec<Entry> = std::fs::read_dir(dir)?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let is_dir = e.path().is_dir();
            (!name.starts_with('.') && (is_dir || files)).then(|| Entry { path: e.path(), name, is_dir })
        })
        .collect();
    found.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    Ok(found)
}

/// The usual folders, and removable drives such as the Steam Deck's SD card
/// (`/run/media/<card>` or `/run/media/<user>/<card>`).
fn places() -> Vec<(String, &'static str, PathBuf)> {
    let mut places: Vec<(String, &'static str, PathBuf)> = [
        (t("Home"), "house", dirs::home_dir()),
        (t("Downloads"), "download", dirs::download_dir()),
        (t("Documents"), "file", dirs::document_dir()),
    ]
    .into_iter()
    .filter_map(|(label, icon, dir)| Some((label, icon, dir?)))
    .collect();
    let user = std::env::var("USER").unwrap_or_default();
    let mounted = |dir: &Path| entries(dir, false).unwrap_or_default();
    for drive in mounted(Path::new("/run/media")) {
        let inside = if drive.name == user { mounted(&drive.path) } else { vec![drive] };
        places.extend(inside.into_iter().map(|d| (d.name, "hard-drive", d.path)));
    }
    places
}

/// Who waits for the answer.
enum Reply {
    Paths(oneshot::Sender<anyhow::Result<Option<Vec<PathBuf>>>>),
    /// A file to write, under this name.
    NewPath(oneshot::Sender<anyhow::Result<Option<PathBuf>>>, String),
}

pub struct FilePicker {
    dir: PathBuf,
    files: bool,
    directories: bool,
    multiple: bool,
    prompt: SharedString,
    chosen: Vec<PathBuf>,
    entries: Vec<Entry>,
    error: Option<String>,
    reply: Reply,
}

impl FilePicker {
    fn new(dir: PathBuf, options: &PathPromptOptions, reply: Reply) -> Self {
        let prompt = options.prompt.clone().unwrap_or_else(|| t("Select").into());
        let mut picker = FilePicker {
            dir: PathBuf::new(),
            files: options.files,
            directories: options.directories,
            multiple: options.multiple,
            prompt,
            chosen: Vec::new(),
            entries: Vec::new(),
            error: None,
            reply,
        };
        picker.go(dir);
        picker
    }

    fn go(&mut self, dir: PathBuf) {
        match entries(&dir, self.files) {
            Ok(found) => {
                self.entries = found;
                self.error = None;
            }
            Err(e) => {
                self.entries.clear();
                self.error = Some(format!("{}: {e}", dir.display()));
            }
        }
        self.chosen.clear();
        self.dir = dir;
    }

    /// What the main button gives, if anything yet.
    fn answer(&self) -> Option<Vec<PathBuf>> {
        match &self.reply {
            Reply::NewPath(_, name) => Some(vec![self.dir.join(name)]),
            Reply::Paths(_) if self.files && !self.chosen.is_empty() => Some(self.chosen.clone()),
            Reply::Paths(_) if self.directories && !self.files => Some(vec![self.dir.clone()]),
            Reply::Paths(_) => None,
        }
    }

    fn send(self, paths: Vec<PathBuf>) {
        match self.reply {
            Reply::Paths(tx) => {
                let _ = tx.send(Ok(Some(paths)));
            }
            Reply::NewPath(tx, _) => {
                let _ = tx.send(Ok(paths.into_iter().next()));
            }
        }
    }
}

/// Debug builds show ours when asked, to try it where the system has a dialog.
fn ours_wanted() -> bool {
    cfg!(debug_assertions) && std::env::var_os("VORTEX_RS_OWN_FILE_DIALOG").is_some()
}

/// Where the last folder was chosen: the next dialog starts there.
fn start_dir(last: Option<&PathBuf>) -> PathBuf {
    last.filter(|d| d.is_dir())
        .cloned()
        .or_else(dirs::download_dir)
        .filter(|d| d.is_dir())
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("/"))
}

impl MainView {
    /// The system's dialog for choosing files or folders, or ours where it
    /// has none. Answers as `cx.prompt_for_paths` does.
    pub fn prompt_for_paths(&mut self, options: PathPromptOptions, cx: &mut Context<Self>) -> oneshot::Receiver<anyhow::Result<Option<Vec<PathBuf>>>> {
        let (tx, rx) = oneshot::channel();
        if ours_wanted() {
            self.show_picker(start_dir(self.file_picker_dir.as_ref()), &options, Reply::Paths(tx), cx);
            return rx;
        }
        let system = cx.prompt_for_paths(options.clone());
        cx.spawn(async move |this, cx| match system.await {
            Ok(Err(e)) => {
                tracing::info!("no file dialog from the system ({e:#}); showing our own");
                let _ = this.update(cx, |this, cx| {
                    let dir = start_dir(this.file_picker_dir.as_ref());
                    this.show_picker(dir, &options, Reply::Paths(tx), cx);
                });
            }
            Ok(answer) => {
                let _ = tx.send(answer);
            }
            Err(_) => {}
        })
        .detach();
        rx
    }

    /// The system's dialog for a file to write, or ours (a folder for
    /// `name`) where it has none. Answers as `cx.prompt_for_new_path` does.
    pub fn prompt_for_new_path(&mut self, dir: &Path, name: Option<&str>, cx: &mut Context<Self>) -> oneshot::Receiver<anyhow::Result<Option<PathBuf>>> {
        let (tx, rx) = oneshot::channel();
        let options = PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some(t("Save here").into()) };
        let (dir, name) = (dir.to_path_buf(), name.unwrap_or("file").to_string());
        if ours_wanted() {
            self.show_picker(start_dir(Some(&dir)), &options, Reply::NewPath(tx, name), cx);
            return rx;
        }
        let system = cx.prompt_for_new_path(&dir, Some(&name));
        cx.spawn(async move |this, cx| match system.await {
            Ok(Err(e)) => {
                tracing::info!("no file dialog from the system ({e:#}); showing our own");
                let _ = this.update(cx, |this, cx| this.show_picker(start_dir(Some(&dir)), &options, Reply::NewPath(tx, name), cx));
            }
            Ok(answer) => {
                let _ = tx.send(answer);
            }
            Err(_) => {}
        })
        .detach();
        rx
    }

    fn show_picker(&mut self, dir: PathBuf, options: &PathPromptOptions, reply: Reply, cx: &mut Context<Self>) {
        self.file_picker = Some(FilePicker::new(dir, options, reply));
        nav::restart();
        cx.notify();
    }

    fn picker_go(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        if let Some(picker) = self.file_picker.as_mut() {
            picker.go(dir);
            nav::restart();
            cx.notify();
        }
    }

    fn picker_done(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if let Some(picker) = self.file_picker.take() {
            self.file_picker_dir = Some(picker.dir.clone());
            picker.send(paths);
            cx.notify();
        }
    }

    fn picker_entry(&mut self, entry: Entry, cx: &mut Context<Self>) {
        let Some(picker) = self.file_picker.as_mut() else { return };
        if entry.is_dir {
            return self.picker_go(entry.path, cx);
        }
        if !picker.multiple {
            return self.picker_done(vec![entry.path], cx);
        }
        match picker.chosen.iter().position(|p| *p == entry.path) {
            Some(i) => {
                picker.chosen.remove(i);
            }
            None => picker.chosen.push(entry.path),
        }
        cx.notify();
    }

    pub(crate) fn render_file_picker(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let Some(picker) = self.file_picker.as_ref() else { return div().into_any_element() };
        let title = match &picker.reply {
            Reply::NewPath(_, name) => tr("Save \"{{name}}\" in", &[("name", name.clone())]),
            Reply::Paths(_) if picker.files && picker.multiple => t("Choose files"),
            Reply::Paths(_) if picker.files => t("Choose a file"),
            Reply::Paths(_) => t("Choose a folder"),
        };
        let parent = picker.dir.parent().map(Path::to_path_buf);
        let places = places().into_iter().enumerate().map(|(i, (label, ic, dir))| {
            nav::button(SharedString::from(format!("picker-place-{i}"))).small().ghost().icon(icon(ic)).label(label).on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| this.picker_go(dir.clone(), cx),
            ))
        });
        let shown = picker.entries.len().min(MAX_ENTRIES);
        let rows = picker.entries.iter().take(MAX_ENTRIES).enumerate().map(|(i, entry)| {
            let chosen = picker.chosen.contains(&entry.path);
            let ic = match (entry.is_dir, picker.multiple && !entry.is_dir, chosen) {
                (true, _, _) => "folder",
                (false, true, true) => "square-check",
                (false, true, false) => "square",
                _ => "file",
            };
            let entry = entry.clone();
            div()
                .id(SharedString::from(format!("picker-entry-{i}")))
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                // A long folder scrolls: the rows keep their height.
                .flex_none()
                .h(px(30.))
                .px_2()
                .rounded(px(4.))
                .cursor_pointer()
                .text_size(px(13.))
                .when(chosen, |d| d.bg(p.surface_mid))
                .hover(|s| s.bg(p.surface_mid))
                .child(div().flex_none().text_color(if entry.is_dir { p.primary } else { p.text_subdued }).child(icon(ic).with_size(px(16.))))
                .child(div().flex_1().min_w_0().truncate().child(entry.name.clone()))
                .nav()
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.picker_entry(entry.clone(), cx)))
        });
        let answer = picker.answer();
        let main_label = match (&picker.reply, picker.files && picker.multiple) {
            (Reply::Paths(_), true) if !picker.chosen.is_empty() => format!("{} ({})", picker.prompt, picker.chosen.len()),
            _ => picker.prompt.to_string(),
        };
        let note = picker.error.clone().or_else(|| {
            (picker.entries.len() > MAX_ENTRIES).then(|| tr("Only the first {{count}} are listed.", &[("count", shown.to_string())]))
        });
        let empty = picker.entries.is_empty() && picker.error.is_none();
        let dialog = modal("file-picker", 760., title)
            .h(relative(0.9))
            .child(div().flex().flex_row().flex_wrap().gap_1().children(places))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        nav::button("picker-up")
                            .small()
                            .outline()
                            .icon(icon("corner-left-up"))
                            .label(t("Up"))
                            .disabled(parent.is_none())
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                if let Some(parent) = parent.clone() {
                                    this.picker_go(parent, cx);
                                }
                            })),
                    )
                    .child(div().flex_1().min_w_0().truncate().text_size(px(13.)).text_color(p.text_moderate).child(picker.dir.display().to_string())),
            )
            .child(
                div()
                    .id("picker-list")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .nav_scroll()
                    .nav_start()
                    .border_1()
                    .border_color(p.stroke_weak)
                    .rounded(px(4.))
                    .p_1()
                    .flex()
                    .flex_col()
                    .children(rows)
                    .when(empty, |d| d.child(div().p_2().text_size(px(13.)).text_color(p.text_subdued).child(t("This folder is empty")))),
            )
            .when_some(note, |d, note| d.child(div().text_size(px(12.)).text_color(p.text_subdued).child(note)))
            .child(
                footer()
                    .child(nav::button("picker-cancel").label(t("Cancel")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.file_picker = None;
                        cx.notify();
                    })))
                    .child(nav::button("picker-ok").primary().label(main_label).disabled(answer.is_none()).on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            if let Some(paths) = answer.clone() {
                                this.picker_done(paths, cx);
                            }
                        },
                    ))),
            );
        scrim("file-picker-scrim", dialog).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use futures::channel::oneshot;

    use super::{FilePicker, Reply, entries};

    fn folder() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        for d in ["b-mods", "A-saves", ".hidden"] {
            fs::create_dir(tmp.path().join(d)).unwrap();
        }
        for f in ["z.7z", "Readme.txt", ".config"] {
            fs::write(tmp.path().join(f), "x").unwrap();
        }
        tmp
    }

    #[test]
    fn folders_first_without_hidden_ones() {
        let tmp = folder();
        let names = |files| entries(tmp.path(), files).unwrap().into_iter().map(|e| e.name).collect::<Vec<_>>();
        assert_eq!(names(true), ["A-saves", "b-mods", "Readme.txt", "z.7z"]);
        assert_eq!(names(false), ["A-saves", "b-mods"]);
    }

    fn options(files: bool, multiple: bool) -> gpui_kit::PathPromptOptions {
        gpui_kit::PathPromptOptions { files, directories: !files, multiple, prompt: None }
    }

    #[test]
    fn what_each_kind_of_dialog_answers() {
        let tmp = folder();
        let dir = tmp.path().to_path_buf();
        let (tx, _rx) = oneshot::channel();
        let folder = FilePicker::new(dir.clone(), &options(false, false), Reply::Paths(tx));
        assert_eq!(folder.answer(), Some(vec![dir.clone()]), "a folder: the one shown");
        assert!(folder.entries.iter().all(|e| e.is_dir));

        let (tx, _rx) = oneshot::channel();
        let mut files = FilePicker::new(dir.clone(), &options(true, true), Reply::Paths(tx));
        assert_eq!(files.answer(), None, "files: none chosen yet");
        files.chosen.push(dir.join("z.7z"));
        assert_eq!(files.answer(), Some(vec![dir.join("z.7z")]));
        files.go(dir.join("b-mods"));
        assert_eq!(files.answer(), None, "another folder starts over");

        let (tx, _rx) = oneshot::channel();
        let save = FilePicker::new(dir.clone(), &options(false, false), Reply::NewPath(tx, "order.txt".into()));
        assert_eq!(save.answer(), Some(vec![dir.join("order.txt")]));
    }

    #[test]
    fn a_folder_that_cant_be_read_says_so() {
        let (tx, _rx) = oneshot::channel();
        let missing = PathBuf::from("/no/such/folder");
        let picker = FilePicker::new(missing, &options(true, false), Reply::Paths(tx));
        assert!(picker.entries.is_empty());
        assert!(picker.error.is_some());
    }
}
