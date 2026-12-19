//! The Saves page's engine side (upstream `gamebryo-savegame-management`):
//! the active profile's save games with what their headers say
//! (`refreshSavegames.ts`), screenshots and plugin lists read when shown,
//! "Delete", "Restore Save Game Plugins" (`restoreSavegamePlugins.ts` and
//! the `set-plugin-list` event), "Transfer Save Games" between profiles
//! (`transferSavegames.ts`) and where each profile's saves are
//! (`profileSavePath.ts`). The save format is in
//! `games/gamebryo/savegame.rs`.
//!
//! The games are upstream's (`gameSupport.ts`): Skyrim (LE, SE, VR),
//! Enderal (LE, SE), Fallout 3, New Vegas, Fallout 4 (and VR) and Oblivion.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use anyhow::{Result, anyhow};
use parking_lot::Mutex;

use crate::engine::{Engine, Level, NoteAction, NoteCommand};
use crate::game_settings::SettingsFiles;
use crate::games::gamebryo::plugins;
use crate::games::gamebryo::savegame::{self, SaveGame};
use crate::notifications::Note;
use crate::question::Question;

/// Only the newest saves are read (upstream `MAX_SAVEGAMES`).
pub const MAX_SAVEGAMES: usize = 200;
/// The name a save that couldn't be read is listed with.
pub const CORRUPTED_NAME: &str = "<Corrupted Savegame>";

/// The script extender's co-save extension of the games with a Saves page
/// (upstream `gameSupport`'s `saveFiles`); `None` for other games.
pub fn cosave_ext(game_id: &str) -> Option<&'static str> {
    Some(match game_id {
        "skyrim" | "skyrimse" | "skyrimvr" | "enderal" | "enderalspecialedition" => "skse",
        "fallout3" => "fose",
        "fallout4" | "fallout4vr" => "f4se",
        "falloutnv" => "nvse",
        "oblivion" => "obse",
        _ => return None,
    })
}

fn is_save(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".ess") || lower.ends_with(".fos")
}

/// A save's files: itself and its script extender co-save.
pub fn save_files(game_id: &str, file_name: &str) -> Vec<String> {
    let mut out = vec![file_name.to_string()];
    if let Some(ext) = cosave_ext(game_id) {
        let stem = Path::new(file_name).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        out.push(format!("{stem}.{ext}"));
    }
    out
}

/// `base` joined with a relative path given the Windows way, `..` included.
fn resolve(base: &Path, rel: &str) -> PathBuf {
    let mut out = base.to_path_buf();
    for part in rel.split(['\\', '/']) {
        match part {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            p => out.push(p),
        }
    }
    out
}

/// A profile's save folder (upstream `profileSavePath` under the game's My
/// Games folder): `Saves`, or `Saves\<profile>` with its own saves.
pub fn saves_dir(my_games: &Path, settings: &SettingsFiles, profile_id: &str, local_saves: bool) -> PathBuf {
    resolve(my_games, &format!("{}{}", settings.saves_prefix, crate::game_settings::save_path(profile_id, local_saves)))
}

/// One save in the list.
#[derive(Debug, Clone, PartialEq)]
pub struct SaveEntry {
    pub file_name: String,
    pub path: PathBuf,
    pub size: u64,
    /// Modification time, seconds since 1970.
    pub modified: i64,
    /// What its header says; `None` when it couldn't be read.
    pub save: Option<SaveGame>,
    pub error: Option<String>,
}

/// Upstream's "Savegame Type", from the file name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SaveKind {
    Autosave,
    Quicksave,
    Exitsave,
    Manual,
}

impl SaveKind {
    pub fn label(self) -> &'static str {
        match self {
            SaveKind::Autosave => "Autosave",
            SaveKind::Quicksave => "Quicksave",
            SaveKind::Exitsave => "Exitsave",
            SaveKind::Manual => "Manual save",
        }
    }
}

impl SaveEntry {
    pub fn corrupted(&self) -> bool {
        self.save.is_none()
    }
    pub fn character(&self) -> &str {
        self.save.as_ref().map_or(CORRUPTED_NAME, |s| s.character_name.as_str())
    }
    pub fn level(&self) -> i64 {
        self.save.as_ref().map_or(0, |s| s.character_level)
    }
    pub fn location(&self) -> &str {
        self.save.as_ref().map_or("N/A", |s| s.location.as_str())
    }
    pub fn play_time(&self) -> &str {
        self.save.as_ref().map_or("N/A", |s| s.play_time.as_str())
    }
    pub fn save_number(&self) -> u32 {
        self.save.as_ref().map_or(0, |s| s.save_number)
    }
    /// When the save was made: what it says, else the file's time.
    pub fn created(&self) -> Option<i64> {
        self.save.as_ref().map(|s| s.created.unwrap_or(self.modified))
    }
    pub fn kind(&self) -> SaveKind {
        let lower = self.file_name.to_lowercase();
        if lower.starts_with("autosave") {
            SaveKind::Autosave
        } else if lower.starts_with("quicksave") {
            SaveKind::Quicksave
        } else if lower.starts_with("exitsave") {
            SaveKind::Exitsave
        } else {
            SaveKind::Manual
        }
    }
}

/// The saves of a folder.
#[derive(Debug, Clone, Default)]
pub struct Listing {
    /// Newest first.
    pub saves: Vec<SaveEntry>,
    /// There were more than [`MAX_SAVEGAMES`].
    pub truncated: bool,
    /// `file - error` of those that couldn't be read.
    pub failed: Vec<String>,
}

/// Read the saves in `dir`, newest first, the headers only; with
/// `truncate` only the [`MAX_SAVEGAMES`] newest (upstream
/// `refreshSavegames`). A folder that doesn't exist has none.
pub fn read_saves(dir: &Path, truncate: bool) -> Result<Listing> {
    let rd = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Listing::default()),
        Err(e) => return Err(anyhow!("reading {}: {e}", dir.display())),
    };
    let mut files: Vec<(String, PathBuf, u64, i64)> = rd
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if !is_save(&name) {
                return None;
            }
            let md = e.metadata().ok()?;
            let modified = md
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs() as i64);
            Some((name, e.path(), md.len(), modified))
        })
        .collect();
    files.sort_by(|a, b| b.3.cmp(&a.3).then_with(|| a.0.cmp(&b.0)));
    let truncated = truncate && files.len() > MAX_SAVEGAMES;
    files.truncate(if truncate { MAX_SAVEGAMES } else { usize::MAX });
    use rayon::prelude::*;
    let saves: Vec<SaveEntry> = files
        .into_par_iter()
        .map(|(file_name, path, size, modified)| {
            let (save, error) = match savegame::read(&path, false) {
                Ok(s) => (Some(s), None),
                Err(e) => (None, Some(format!("{e:#}"))),
            };
            SaveEntry { file_name, path, size, modified, save, error }
        })
        .collect();
    let failed = saves.iter().filter_map(|s| s.error.as_ref().map(|e| format!("{} - {e}", s.file_name))).collect();
    Ok(Listing { saves, truncated, failed })
}

/// What a full read adds: the screenshot (as a PNG file's bytes) and the
/// plugins.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SaveDetails {
    pub screenshot: Option<Arc<Vec<u8>>>,
    pub width: u32,
    pub height: u32,
    pub plugins: Vec<String>,
}

pub fn read_details(path: &Path) -> Result<SaveDetails> {
    let save = savegame::read(path, true)?;
    let mut out = SaveDetails { plugins: save.plugins, ..Default::default() };
    if let Some(shot) = save.screenshot.filter(|s| s.width > 0 && s.height > 0) {
        out.width = shot.width;
        out.height = shot.height;
        out.screenshot = Some(Arc::new(shot.to_png()?));
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq)]
pub enum Details {
    Loading,
    Ready(Arc<SaveDetails>),
    Failed(String),
}

/// Whose saves: the active profile's, the shared ones (`Saves`), or
/// another profile's own (upstream's profile id or `__global`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SaveSource {
    Active,
    Global,
    Profile(String),
}

/// The saves of the profile "Transfer Save Games" imports from.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportList {
    pub source: SaveSource,
    pub dir: PathBuf,
    /// `None` while they are read.
    pub saves: Option<Arc<Vec<SaveEntry>>>,
}

/// The Saves page's state, in the snapshot.
#[derive(Debug, Clone, Default)]
pub struct SavesState {
    /// The active profile's saves, newest first; `None` until read.
    pub saves: Option<Arc<Vec<SaveEntry>>>,
    /// Only the newest [`MAX_SAVEGAMES`] were read.
    pub truncated: bool,
    pub loading: bool,
    /// The folder they are from.
    pub dir: Option<PathBuf>,
    pub import: Option<ImportList>,
    /// Full reads by file, with the modification time they are of.
    pub details: HashMap<PathBuf, (i64, Details)>,
    /// The installed plugins (lowercased, ghosted ones too), for the
    /// details' plugin list.
    pub installed: Option<Arc<BTreeSet<String>>>,
    /// The saves that couldn't be read at the last refresh.
    failed: Vec<String>,
    generation: u64,
}

/// Saves being read in full, so a redraw doesn't start another read.
static READING: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Default::default);

/// Copy or move saves with their co-saves (upstream `transferSavegames`).
/// A co-save that isn't there is no error; a save of the same name in the
/// destination is never replaced. Returns `file - error` for what failed.
pub fn transfer(game_id: &str, files: &[String], from: &Path, to: &Path, copy: bool) -> Vec<String> {
    let mut failed = Vec::new();
    for name in files.iter().flat_map(|f| save_files(game_id, f)) {
        let (src, dst) = (from.join(&name), to.join(&name));
        let result = if fs::symlink_metadata(&dst).is_ok() {
            Err(std::io::Error::new(ErrorKind::AlreadyExists, "a file of this name is there already"))
        } else if copy {
            fs::copy(&src, &dst).map(|_| ())
        } else {
            crate::fsops::rename_no_clobber(&src, &dst).or_else(|e| match e.kind() {
                // Another drive: copy, then remove.
                ErrorKind::CrossesDevices => fs::copy(&src, &dst).and_then(|_| fs::remove_file(&src)),
                _ => Err(e),
            })
        };
        match result {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => failed.push(format!("{name} - {e}")),
        }
    }
    failed
}

/// Delete saves and their co-saves from `dir`.
pub fn delete(game_id: &str, files: &[String], dir: &Path) -> std::io::Result<()> {
    for name in files.iter().flat_map(|f| save_files(game_id, f)) {
        match fs::remove_file(dir.join(&name)) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    Ok(())
}

struct SavesSetup {
    game_id: &'static str,
    settings: SettingsFiles,
    my_games: PathBuf,
}

impl Engine {
    fn saves_setup(&self) -> Option<SavesSetup> {
        let game = self.game()?;
        cosave_ext(game.id())?;
        let (settings, my_games, _) = self.local_settings(game.as_ref())?;
        settings.saves_ini?;
        Some(SavesSetup { game_id: game.id(), settings, my_games })
    }

    /// The active game has a Saves page (upstream `gameSupported`).
    pub fn has_saves(&self) -> bool {
        self.saves_setup().is_some()
    }

    /// The folder of these saves; `None` for games without a Saves page
    /// and profiles that don't exist.
    pub fn saves_dir_of(&self, source: &SaveSource) -> Option<PathBuf> {
        let setup = self.saves_setup()?;
        let s = self.snapshot();
        let (id, local) = match source {
            SaveSource::Active => s.game_state.active_profile().map(|p| (p.id.clone(), p.local_saves))?,
            SaveSource::Global => (String::new(), false),
            SaveSource::Profile(id) => s.game_state.profiles.get(id).map(|p| (p.id.clone(), p.local_saves))?,
        };
        Some(saves_dir(&setup.my_games, &setup.settings, &id, local))
    }

    /// Where "Open Save Games" goes for a profile (its own saves or the
    /// shared ones).
    pub fn profile_saves_dir(&self, profile_id: &str) -> Option<PathBuf> {
        self.saves_dir_of(&SaveSource::Profile(profile_id.to_string()))
    }

    /// The profiles "Transfer Save Games" can import from, with their
    /// labels: "Global" when the active profile has its own saves, and the
    /// other profiles that have theirs.
    pub fn save_sources(&self) -> Vec<(SaveSource, String)> {
        let s = self.snapshot();
        let Some(active) = s.game_state.active_profile() else { return Vec::new() };
        let mut out = Vec::new();
        if active.local_saves {
            out.push((SaveSource::Global, "Global".to_string()));
        }
        for p in s.game_state.profiles_sorted() {
            if p.local_saves && p.id != active.id {
                out.push((SaveSource::Profile(p.id.clone()), format!("Profile: {}", p.name)));
            }
        }
        out
    }

    /// Read the active profile's saves again (the page, "Refresh", the
    /// window getting focus, a profile switch).
    pub fn refresh_saves(self: &Arc<Self>) {
        let this = self.clone();
        self.spawn(async move {
            let Some(dir) = this.saves_dir_of(&SaveSource::Active) else {
                this.mutate(|s| s.saves = Default::default());
                return Ok(());
            };
            let generation = this.mutate(|s| {
                s.saves.loading = true;
                s.saves.generation += 1;
                s.saves.generation
            });
            let installed = this.installed_plugins();
            let read_dir = dir.clone();
            let listing = tokio::task::spawn_blocking(move || read_saves(&read_dir, true)).await?;
            let new_failures = this.mutate(|s| {
                if s.saves.generation != generation {
                    return None;
                }
                s.saves.loading = false;
                let listing = match listing {
                    Ok(l) => l,
                    Err(e) => {
                        s.saves.saves = Some(Arc::new(Vec::new()));
                        s.saves.dir = Some(dir.clone());
                        return Some(Err(e));
                    }
                };
                let changed = listing.failed != s.saves.failed;
                s.saves.failed = listing.failed.clone();
                s.saves.truncated = listing.truncated;
                s.saves.saves = Some(Arc::new(listing.saves));
                s.saves.dir = Some(dir.clone());
                s.saves.installed = installed.map(Arc::new);
                let keep: HashSet<&PathBuf> = s
                    .saves
                    .saves
                    .iter()
                    .chain(s.saves.import.iter().filter_map(|i| i.saves.as_ref()))
                    .flat_map(|l| l.iter().map(|e| &e.path))
                    .collect();
                let gone: Vec<PathBuf> = s.saves.details.keys().filter(|p| !keep.contains(p)).cloned().collect();
                for p in gone {
                    s.saves.details.remove(&p);
                }
                (changed && !listing.failed.is_empty()).then_some(Ok(listing.failed))
            });
            match new_failures {
                Some(Ok(failed)) => {
                    for f in &failed {
                        tracing::warn!("save not read: {f}");
                    }
                    this.send_note(Note::new(Level::Error, "Some saves couldn't be read").id("saves-not-read").actions(vec![
                        NoteAction { label: "Show".into(), command: NoteCommand::ShowSaves },
                    ]));
                }
                Some(Err(e)) => {
                    this.send_note(Note::new(Level::Error, format!("Failed to read save games: {e:#}")).id("saves-not-read"));
                }
                None => {}
            }
            Ok(())
        });
    }

    /// The installed plugins, for the saves' plugin lists.
    fn installed_plugins(&self) -> Option<BTreeSet<String>> {
        let game = self.game()?;
        let lg = game.loot()?;
        let game_dir = self.game_dir()?;
        plugins::installed(&lg, &game_dir, None).ok()
    }

    /// Read a save's screenshot and plugins, unless they are read or being
    /// read (a row or the details coming into view). Safe to call while
    /// drawing: the snapshot is only written by the task.
    pub fn load_save_details(self: &Arc<Self>, path: &Path, modified: i64) {
        if self.snapshot().saves.details.get(path).is_some_and(|(m, _)| *m == modified) {
            return;
        }
        if !READING.lock().insert(path.to_path_buf()) {
            return;
        }
        let this = self.clone();
        let path = path.to_path_buf();
        self.spawn(async move {
            this.mutate(|s| s.saves.details.insert(path.clone(), (modified, Details::Loading)));
            let read = path.clone();
            let result = tokio::task::spawn_blocking(move || read_details(&read)).await;
            READING.lock().remove(&path);
            let details = match result {
                Ok(Ok(d)) => Details::Ready(Arc::new(d)),
                Ok(Err(e)) => {
                    this.notify(Level::Error, format!("Failed to load screenshot\n{}: {e:#}", path.display()));
                    Details::Failed(format!("{e:#}"))
                }
                Err(e) => Details::Failed(e.to_string()),
            };
            this.mutate(|s| s.saves.details.insert(path, (modified, details)));
            Ok(())
        });
    }

    /// "Transfer Save Games": read the saves of the profile to import from.
    pub fn load_import_saves(self: &Arc<Self>, source: SaveSource) {
        let Some(dir) = self.saves_dir_of(&source) else {
            self.notify(Level::Error, "The profile you're trying to import from doesn't exist, did you recently delete it?");
            return;
        };
        let this = self.clone();
        self.spawn(async move {
            let list = ImportList { source: source.clone(), dir: dir.clone(), saves: None };
            this.mutate(|s| s.saves.import = Some(list));
            let read_dir = dir.clone();
            let listing = tokio::task::spawn_blocking(move || read_saves(&read_dir, false)).await?;
            let saves = match listing {
                Ok(l) => l.saves,
                Err(e) => {
                    this.notify(Level::Error, format!("Failed to load savegames: {e:#}"));
                    Vec::new()
                }
            };
            this.mutate(|s| {
                if let Some(i) = s.saves.import.as_mut().filter(|i| i.source == source) {
                    i.saves = Some(Arc::new(saves));
                }
            });
            Ok(())
        });
    }

    /// Leave "Transfer Save Games" and read the active profile's saves again.
    /// Safe to call while rendering.
    pub fn close_import_saves(self: &Arc<Self>) {
        let this = self.clone();
        self.spawn(async move {
            this.mutate(|s| s.saves.import = None);
            this.refresh_saves();
            Ok(())
        });
    }

    /// "Delete": the saves and their co-saves, after asking (upstream
    /// `onRemoveSavegames`).
    pub fn delete_saves(self: &Arc<Self>, source: SaveSource, files: Vec<String>) {
        let this = self.clone();
        self.spawn(async move {
            let Some(setup) = this.saves_setup() else { return Ok(()) };
            let Some(dir) = this.saves_dir_of(&source) else {
                this.send_note(
                    Note::new(
                        Level::Error,
                        "The profile attached to the savegame you're trying to remove no longer exists. Please delete the file manually.",
                    )
                    .title("Failed to delete savegame"),
                );
                return Ok(());
            };
            let question = Question::new("Confirm Deletion", "Do you really want to remove these files?", &["Cancel", "Delete"])
                .message(files.clone());
            if !this.ask(question).await.is("Delete") {
                return Ok(());
            }
            let game_id = setup.game_id;
            let result = tokio::task::spawn_blocking(move || delete(game_id, &files, &dir)).await?;
            match result {
                Ok(()) => {}
                Err(e) if e.kind() == ErrorKind::PermissionDenied => {
                    this.send_note(Note::new(Level::Error, "The file is write protected.").title("Failed to delete savegame"));
                }
                Err(e) => {
                    this.send_note(
                        Note::new(Level::Error, e.to_string())
                            .title("Failed to delete savegame(s), this is probably a permission problem"),
                    );
                }
            }
            this.reload_save_lists();
            Ok(())
        });
    }

    fn reload_save_lists(self: &Arc<Self>) {
        self.refresh_saves();
        let import = self.snapshot().saves.import.as_ref().map(|i| i.source.clone());
        if let Some(source) = import {
            self.load_import_saves(source);
        }
    }

    /// "Import": move or copy saves from another profile into the active
    /// one's, after asking which (upstream `importSaves`).
    pub fn import_saves(self: &Arc<Self>, source: SaveSource, files: Vec<String>) {
        let this = self.clone();
        self.spawn(async move {
            let Some(setup) = this.saves_setup() else { return Ok(()) };
            let (Some(from), Some(to)) = (this.saves_dir_of(&source), this.saves_dir_of(&SaveSource::Active)) else {
                this.ask(
                    Question::new(
                        "Profile doesn't exist",
                        "The profile you're trying to import from doesn't exist, did you recently delete it?",
                        &["Continue"],
                    ),
                )
                .await;
                return Ok(());
            };
            if from == to {
                return Ok(());
            }
            let question = Question::new("Import Savegames", "The following files will be imported", &["Cancel", "Move", "Copy"])
                .message(files.clone());
            let answer = this.ask(question).await;
            if !answer.is("Move") && !answer.is("Copy") {
                return Ok(());
            }
            let copy = answer.is("Copy");
            if let Err(e) = fs::create_dir_all(&to) {
                tracing::warn!("creating {}: {e}", to.display());
                this.notify(
                    Level::Error,
                    format!(
                        "Unable to create save game directory: {}\\ (Please ensure you have enough space and/or full write permissions to the destination folder)",
                        to.display()
                    ),
                );
                return Ok(());
            }
            let count = files.len();
            let game_id = setup.game_id;
            let failed = tokio::task::spawn_blocking(move || transfer(game_id, &files, &from, &to, copy)).await?;
            if failed.is_empty() {
                let text = if count == 1 { "1 savegame imported".to_string() } else { format!("{count} savegames imported") };
                this.send_note(Note::new(Level::Success, text).display(std::time::Duration::from_secs(2)));
            } else {
                this.notify(Level::Error, format!("Not all savegames could be imported\n{}", failed.join("\n")));
            }
            this.reload_save_lists();
            Ok(())
        });
    }

    /// "Restore Save Game Plugins": the plugins the save was made with, on
    /// and in its order; the rest off (upstream `onRestorePlugins`).
    pub fn restore_save_plugins(self: &Arc<Self>, path: PathBuf) {
        let this = self.clone();
        self.spawn(async move {
            let Some(game) = this.game() else { return Ok(()) };
            let Some(lg) = game.loot() else { return Ok(()) };
            let Some(game_dir) = this.game_dir() else {
                this.send_note(
                    Note::new(
                        Level::Error,
                        "Your active game is no longer discovered by Vortex; please manually add your game, or run the \
                         discovery scan on the games page.",
                    )
                    .title("Failed to restore plugins"),
                );
                return Ok(());
            };
            let key = "restore-plugins-id";
            this.send_note(Note::new(Level::Info, "Restoring plugins").id(key).no_dismiss());
            let read = path.clone();
            let (dir, read_lg) = (game_dir.clone(), lg);
            let found = tokio::task::spawn_blocking(move || -> Result<(Vec<String>, BTreeSet<String>)> {
                let save = savegame::read(&read, true)?;
                Ok((save.plugins, plugins::installed(&read_lg, &dir, None)?))
            })
            .await?;
            let (list, installed) = match found {
                Ok(f) => f,
                Err(e) => {
                    this.send_note(Note::new(Level::Error, format!("Failed to restore plugins: {e:#}")).id(key));
                    return Ok(());
                }
            };
            let missing: Vec<String> = list.iter().filter(|p| !installed.contains(&p.to_lowercase())).cloned().collect();
            if !missing.is_empty() {
                let question =
                    Question::new("Restore plugins", "Some plugins are missing and can't be enabled.", &["Cancel", "Continue"])
                        .message(missing.clone());
                if !this.ask(question).await.is("Continue") {
                    this.dismiss_note_key(key);
                    return Ok(());
                }
            }
            let result = {
                let _guard = this.deploy_lock.lock().await;
                let manifest = this.paths.deployment_manifest(game.id());
                let result = tokio::task::spawn_blocking(move || -> Result<Vec<String>> {
                    let warnings = plugins::set_plugin_list(&lg, &game_dir, None, &list)?;
                    // Plugins it enabled were unghosted.
                    crate::deploy::follow_unghosted_plugins_at(&manifest)?;
                    Ok(warnings)
                })
                .await?;
                this.remember_plugin_list();
                this.refresh_plugins_now().await;
                result
            };
            match result {
                Ok(warnings) => {
                    let text = if missing.is_empty() { "Restoring plugins complete" } else { "Restored plugins for savegame" };
                    this.send_note(Note::new(Level::Success, text).id(key));
                    for w in warnings {
                        this.notify(Level::Warning, w);
                    }
                }
                Err(e) => {
                    this.send_note(Note::new(Level::Error, format!("Failed to restore plugins: {e:#}")).id(key));
                }
            }
            Ok(())
        });
    }

    /// Dismiss the notifications with this upstream id.
    pub(crate) fn dismiss_note_key(&self, key: &str) {
        let ids: Vec<u64> =
            self.snapshot().notifications.iter().filter(|n| n.extra.key.as_deref() == Some(key)).map(|n| n.id).collect();
        for id in ids {
            self.dismiss_notification(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::games::gamebryo::savegame::testing::skyrim_se;

    const SKYRIM_SE: SettingsFiles = SettingsFiles {
        my_games: "Skyrim Special Edition",
        files: &[],
        saves_ini: Some("Skyrim.ini"),
        saves_prefix: "",
        invalidation: None,
    };

    #[test]
    fn save_folders_follow_upstream() {
        let my_games = Path::new("C:/My Games/Enderal");
        assert_eq!(saves_dir(Path::new("C:/My Games/Skyrim Special Edition"), &SKYRIM_SE, "p1", false), Path::new("C:/My Games/Skyrim Special Edition/Saves"));
        assert_eq!(saves_dir(Path::new("C:/My Games/Skyrim Special Edition"), &SKYRIM_SE, "p1", true), Path::new("C:/My Games/Skyrim Special Edition/Saves/p1"));
        let enderal = SettingsFiles { saves_prefix: "..\\Enderal\\", ..SKYRIM_SE };
        assert_eq!(saves_dir(my_games, &enderal, "p1", true), Path::new("C:/My Games/Enderal/Saves/p1"));
        assert_eq!(save_files("fallout4", "Save1.fos"), ["Save1.fos", "Save1.f4se"]);
        assert_eq!(save_files("skyrimse", "Quicksave0.ess"), ["Quicksave0.ess", "Quicksave0.skse"]);
        assert_eq!(cosave_ext("morrowind"), None);
        assert_eq!(cosave_ext("starfield"), None);
    }

    fn write_save(dir: &Path, name: &str, secs: u64) {
        fs::create_dir_all(dir).unwrap();
        let path = dir.join(name);
        fs::write(&path, skyrim_se(2, &["Skyrim.esm", "Mine.esp"], &[])).unwrap();
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
        fs::File::options().write(true).open(&path).unwrap().set_modified(t).unwrap();
    }

    #[test]
    fn saves_are_listed_newest_first_with_broken_ones() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("Saves");
        assert!(read_saves(&dir, true).unwrap().saves.is_empty(), "no folder, no saves");
        write_save(&dir, "Save 1 - Prisoner.ess", 1_600_000_000);
        write_save(&dir, "Autosave1.ess", 1_700_000_000);
        fs::write(dir.join("Broken.ess"), b"TESV_SAVEGAME").unwrap();
        fs::write(dir.join("Save 1 - Prisoner.skse"), b"cosave").unwrap();
        fs::write(dir.join("notes.txt"), b"").unwrap();
        let listing = read_saves(&dir, true).unwrap();
        let names: Vec<&str> = listing.saves.iter().map(|s| s.file_name.as_str()).collect();
        assert_eq!(names[1..], ["Autosave1.ess", "Save 1 - Prisoner.ess"], "{names:?}");
        assert_eq!(names[0], "Broken.ess", "written last");
        let broken = &listing.saves[0];
        assert!(broken.corrupted());
        assert_eq!((broken.character(), broken.location(), broken.play_time()), (CORRUPTED_NAME, "N/A", "N/A"));
        assert_eq!(listing.failed.len(), 1);
        assert!(listing.failed[0].starts_with("Broken.ess - "), "{:?}", listing.failed);
        let auto = &listing.saves[1];
        assert_eq!((auto.character(), auto.level(), auto.kind()), ("Prisoner", 7, SaveKind::Autosave));
        assert_eq!(listing.saves[2].kind(), SaveKind::Manual);
        assert!(!listing.truncated);

        let details = read_details(&dir.join("Autosave1.ess")).unwrap();
        assert_eq!(details.plugins, ["Skyrim.esm", "Mine.esp"]);
        assert_eq!((details.width, details.height), (2, 1));
        assert!(details.screenshot.unwrap().starts_with(b"\x89PNG"));
    }

    #[test]
    fn only_the_newest_saves_are_read() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("Saves");
        for i in 0..MAX_SAVEGAMES + 2 {
            write_save(&dir, &format!("Save {i}.ess"), 1_600_000_000 + i as u64);
        }
        let listing = read_saves(&dir, true).unwrap();
        assert!(listing.truncated);
        assert_eq!(listing.saves.len(), MAX_SAVEGAMES);
        assert_eq!(listing.saves[0].file_name, format!("Save {}.ess", MAX_SAVEGAMES + 1));
        assert_eq!(read_saves(&dir, false).unwrap().saves.len(), MAX_SAVEGAMES + 2, "an import list has them all");
    }

    #[test]
    fn transfers_take_co_saves_and_never_replace() {
        let tmp = tempfile::tempdir().unwrap();
        let (from, to) = (tmp.path().join("Saves/p1"), tmp.path().join("Saves"));
        write_save(&from, "A.ess", 1);
        fs::write(from.join("A.skse"), b"co").unwrap();
        write_save(&from, "B.ess", 2);
        write_save(&to, "C.ess", 3);
        let files = vec!["A.ess".to_string(), "B.ess".to_string()];
        assert!(transfer("skyrimse", &files, &from, &to, true).is_empty());
        assert!(to.join("A.ess").is_file() && to.join("A.skse").is_file() && from.join("A.ess").is_file());
        // Again: they are there now, nothing is replaced.
        let failed = transfer("skyrimse", &files, &from, &to, false);
        assert_eq!(failed.len(), 3, "{failed:?}");
        assert!(from.join("A.ess").is_file(), "a failed move keeps the source");
        assert!(transfer("skyrimse", &["C.ess".to_string()], &to, &from, false).is_empty());
        assert!(from.join("C.ess").is_file() && !to.join("C.ess").exists());

        delete("skyrimse", &files, &from).unwrap();
        assert!(!from.join("A.ess").exists() && !from.join("A.skse").exists() && !from.join("B.ess").exists());
        assert!(from.join("C.ess").is_file());
    }
}
