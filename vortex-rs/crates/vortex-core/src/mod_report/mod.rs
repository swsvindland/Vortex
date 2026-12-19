//! The mod report (upstream `extensions/mod-report`): for one mod, which of
//! its files are deployed (with the deployed file's checksum), overwritten
//! by another mod, missing or unreadable, and for Bethesda games its
//! plugins and the load order. "Create Report" builds it in the background;
//! the notification that follows offers "Save to file" and "Share".

pub mod format;
pub mod privatebin;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Result, anyhow};
use chrono::{DateTime, Local, Utc};
use parking_lot::Mutex;
use rayon::prelude::*;

use crate::deploy::Manifest;
use crate::engine::{Engine, Level, NoteAction, NoteCommand};
use crate::notifications::Note;
use crate::question::Question;
use crate::state::ModEntry;

/// Asking before checksumming more files than this (upstream `WARN_CHECKSUM_FILES`).
const WARN_CHECKSUM_FILES: usize = 100;

/// Upstream `IModMetaInfo`.
#[derive(Debug, Clone, PartialEq)]
pub struct ModInfo {
    pub name: String,
    pub version: String,
    pub mod_type: String,
    pub deployment_method: String,
    pub deployment_time: Option<DateTime<Utc>>,
    pub md5sum: String,
    pub archive_name: String,
    pub source: String,
    pub mod_id: i64,
    pub file_id: i64,
    pub managed_game: String,
    pub intended_game: String,
}

/// Upstream `IFileEntry`: a file of the mod, by its path in the mod.
#[derive(Debug, Clone, PartialEq)]
pub struct FileEntry {
    pub path: String,
    pub deployed: bool,
    /// The mod whose file is deployed in its place.
    pub overwritten_by: Option<String>,
    /// Of the deployed file; "Hash not calculated" when skipped.
    pub md5sum: Option<String>,
    /// "ENOENT" for a file that isn't there, else why it couldn't be read.
    pub error: Option<String>,
}

/// Upstream `IPluginEntry`.
#[derive(Debug, Clone, PartialEq)]
pub struct PluginEntry {
    pub name: String,
    pub enabled: bool,
    pub load_order: i64,
}

/// Upstream `ILoadOrderEntry` (with whether the entry is this mod's).
#[derive(Debug, Clone, PartialEq)]
pub struct LoadOrderLine {
    pub name: String,
    pub enabled: bool,
    pub locked: bool,
    pub external: bool,
    pub owned: bool,
}

impl LoadOrderLine {
    /// An enabled plugin of a Bethesda game's load order (lower case, as upstream lists them).
    pub fn plugin(name: &str) -> Self {
        Self { name: name.to_lowercase(), enabled: true, locked: false, external: false, owned: false }
    }
}

/// Upstream `IReport`.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub creation: DateTime<Utc>,
    pub mod_info: ModInfo,
    pub files: Vec<FileEntry>,
    pub plugins: Option<Vec<PluginEntry>>,
    pub load_order: Option<Vec<LoadOrderLine>>,
}

/// The reports created this session, by notification id, until saved or shared.
#[derive(Default)]
pub(crate) struct Reports {
    done: Mutex<HashMap<String, (String, Report)>>,
}

/// What a report reads, taken from the engine's state up front.
struct Inputs {
    mod_entry: ModEntry,
    name: String,
    game: String,
    staging: PathBuf,
    manifest: Option<Manifest>,
    download: Option<String>,
    /// Mod id → name, for "overwritten by".
    names: HashMap<String, String>,
    /// Bethesda games: the plugin list (name, enabled), in load order.
    plugins: Option<Vec<(String, bool)>>,
    /// Other games' load order page.
    load_order: Option<Vec<crate::load_order::LoadOrderEntry>>,
}

/// The mod's files, relative to its folder.
fn list_files(dir: &Path) -> Vec<PathBuf> {
    walkdir::WalkDir::new(dir)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
        .filter_map(|e| e.path().strip_prefix(dir).ok().map(Path::to_path_buf))
        .collect()
}

fn error_code(e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::NotFound => "ENOENT".into(),
        std::io::ErrorKind::PermissionDenied => "EACCES".into(),
        _ => e.raw_os_error().map(|c| format!("error {c}")).unwrap_or_else(|| e.to_string()),
    }
}

/// Paths compare without case, whichever separator they use.
fn lookup_key(path: &str) -> String {
    path.replace('\\', "/").to_uppercase()
}

/// Upstream `createReportImpl`, with the file list already read.
fn build(inputs: &Inputs, files: &[PathBuf], md5: bool, on_progress: &(dyn Fn(usize) + Sync)) -> Report {
    let m = &inputs.mod_entry;
    // The manifest by path in the mod: (mod that deployed it, deployed file).
    let mut lookup: HashMap<String, (&str, &Path)> = HashMap::new();
    if let Some(manifest) = &inputs.manifest {
        let staging = manifest.staging.as_deref().unwrap_or(&inputs.staging);
        for (target, f) in &manifest.files {
            let rel = f
                .source
                .strip_prefix(staging.join(&f.mod_id))
                .or_else(|_| f.source.strip_prefix(inputs.staging.join(&f.mod_id)))
                .or_else(|_| target.strip_prefix(&manifest.game_dir));
            if let Ok(rel) = rel {
                lookup.insert(lookup_key(&rel.to_string_lossy()), (f.mod_id.as_str(), target.as_path()));
            }
        }
    }
    let done = AtomicUsize::new(0);
    let files: Vec<FileEntry> = files
        .par_iter()
        .map(|rel| {
            let path = rel.to_string_lossy().into_owned();
            let entry = match lookup.get(&lookup_key(&path)) {
                None => FileEntry { path, deployed: false, overwritten_by: None, md5sum: None, error: Some("ENOENT".into()) },
                Some((owner, target)) => {
                    let (md5sum, error) = if !md5 {
                        (Some("Hash not calculated".to_string()), None)
                    } else {
                        match crate::archive::md5_file(target) {
                            Ok(sum) => (Some(sum), None),
                            Err(e) => {
                                let code = e.downcast_ref::<std::io::Error>().map(error_code).unwrap_or_else(|| format!("{e:#}"));
                                (None, Some(code))
                            }
                        }
                    };
                    let overwritten_by = (*owner != m.id).then(|| inputs.names.get(*owner).cloned().unwrap_or_else(|| owner.to_string()));
                    FileEntry { path, deployed: true, overwritten_by, md5sum, error }
                }
            };
            on_progress(done.fetch_add(1, Ordering::Relaxed) + 1);
            entry
        })
        .collect();

    let (plugins, load_order) = match (&inputs.plugins, &inputs.load_order) {
        (Some(rows), _) => {
            let position = |name: &str| rows.iter().position(|(n, _)| n.eq_ignore_ascii_case(name));
            let plugins = files
                .iter()
                .filter(|f| !f.path.contains(['/', '\\']))
                .filter(|f| {
                    let ext = Path::new(&f.path).extension().map(|e| e.to_string_lossy().to_lowercase());
                    matches!(ext.as_deref(), Some("esp" | "esm" | "esl"))
                })
                .map(|f| {
                    let at = position(&f.path);
                    PluginEntry {
                        name: f.path.clone(),
                        enabled: at.is_some_and(|i| rows[i].1),
                        load_order: at.map(|i| i as i64).unwrap_or(-1),
                    }
                })
                .collect();
            let order = rows.iter().filter(|(_, enabled)| *enabled).map(|(n, _)| LoadOrderLine::plugin(n)).collect();
            (Some(plugins), Some(order))
        }
        (None, Some(entries)) => {
            let order = entries
                .iter()
                .map(|e| LoadOrderLine {
                    name: e.name.clone(),
                    enabled: e.enabled,
                    locked: e.locked.as_ref().is_some_and(|l| l.is_locked()),
                    external: e.mod_id.is_none(),
                    owned: e.mod_id.as_deref() == Some(m.id.as_str()),
                })
                .collect();
            (None, Some(order))
        }
        (None, None) => (None, None),
    };

    let nexus = m.nexus.as_ref();
    let source = m.attributes.get("source").and_then(|v| v.as_str()).map(str::to_string);
    Report {
        creation: Utc::now(),
        mod_info: ModInfo {
            name: inputs.name.clone(),
            version: m.version.clone().filter(|v| !v.is_empty()).unwrap_or_else(|| "N/A".into()),
            mod_type: if m.mod_type.is_empty() { "default".into() } else { m.mod_type.clone() },
            deployment_method: inputs.manifest.as_ref().map(|man| man.method.id().to_string()).unwrap_or_else(|| "Default".into()),
            deployment_time: inputs.manifest.as_ref().and_then(|man| man.deployed_at),
            md5sum: m.archive_md5.clone().unwrap_or_else(|| "N/A".into()),
            archive_name: inputs.download.clone().or_else(|| m.archive_name.clone()).unwrap_or_else(|| "N/A".into()),
            source: source.or_else(|| nexus.map(|_| "nexus".to_string())).unwrap_or_else(|| "N/A".into()),
            mod_id: nexus.map(|n| n.mod_id as i64).unwrap_or(-1),
            file_id: nexus.map(|n| n.file_id as i64).unwrap_or(-1),
            managed_game: inputs.game.clone(),
            intended_game: if inputs.download.is_some() { inputs.game.clone() } else { "N/A".into() },
        },
        files,
        plugins,
        load_order,
    }
}

/// Upstream `formatTime` (with the month and day upstream meant).
fn file_time(t: DateTime<Local>) -> String {
    t.format("%Y-%m-%d-%H-%M").to_string()
}

impl Engine {
    fn report_inputs(&self, mod_id: &str) -> Result<Inputs> {
        let s = self.snapshot();
        let game = s.game.as_ref().ok_or_else(|| anyhow!("no game selected"))?;
        let m = s.game_state.mods.get(mod_id).ok_or_else(|| anyhow!("Cannot create report - mod no longer installed"))?.clone();
        let manifest = crate::deploy::read_manifest(&self.paths.deployment_manifest(&game.id)).ok().flatten();
        let has_plugins = self.game().is_some_and(|g| g.loot().is_some());
        Ok(Inputs {
            name: crate::mod_meta::display_name(&m).to_string(),
            download: s.downloads.archive_of(&m).map(|d| d.file_name.clone()),
            names: s.game_state.mods.values().map(|o| (o.id.clone(), crate::mod_meta::display_name(o).to_string())).collect(),
            plugins: if has_plugins {
                s.plugins.as_ref().map(|rows| rows.iter().map(|r| (r.name.clone(), r.enabled)).collect())
            } else {
                None
            },
            load_order: if has_plugins {
                None
            } else {
                s.load_orders.as_ref().and_then(|v| v.orders.first()).map(|o| o.entries.clone())
            },
            staging: self.paths.staging(&game.id),
            game: game.id.clone(),
            mod_entry: m,
            manifest,
        })
    }

    /// The Mods page's "Create Report" (upstream `createReport`).
    pub fn create_mod_report(self: &Arc<Self>, mod_id: &str) {
        let (this, mod_id) = (self.clone(), mod_id.to_string());
        let key = format!("mod-report-creation-{mod_id}");
        self.spawn(async move {
            let inputs = match this.report_inputs(&mod_id) {
                Ok(i) => i,
                Err(e) => {
                    let note = Note::new(Level::Info, format!("{e:#}")).display(std::time::Duration::from_secs(3));
                    this.send_note(note);
                    return Ok(());
                }
            };
            let name: String = inputs.name.chars().take(64).collect();
            let progress = {
                let (name, key) = (name.clone(), key.clone());
                move |percent: usize| {
                    let text = if percent == 0 { name.clone() } else { format!("{name} ({percent}%)") };
                    Note::new(Level::Info, text).title("Creating report...").id(key.clone()).no_dismiss()
                }
            };
            this.send_note(progress(0));
            let dir = inputs.staging.join(&inputs.mod_entry.id);
            let files = tokio::task::spawn_blocking(move || list_files(&dir)).await?;
            let mut md5 = true;
            if files.len() > WARN_CHECKSUM_FILES && this.interactive.load(Ordering::Acquire) {
                let answer = this
                    .ask(
                        Question::new(
                            "Large number of files",
                            "This mod contains a large number of files, calculating checksums for each \
                             may take a while, but without them the report is slightly less useful.",
                            &["Continue"],
                        )
                        .checkbox("checksums", "Generate checksums", true),
                    )
                    .await;
                md5 = answer.checked.get("checksums").copied().unwrap_or(true);
            }
            let built = {
                let this = this.clone();
                let progress_note = progress.clone();
                tokio::task::spawn_blocking(move || {
                    let total = files.len().max(1);
                    let last = AtomicUsize::new(0);
                    build(&inputs, &files, md5, &|done| {
                        // Every tenth, as upstream's progress bar would move.
                        let percent = done * 100 / total / 10 * 10;
                        if percent > last.fetch_max(percent, Ordering::Relaxed) {
                            this.send_note(progress_note(percent));
                        }
                    })
                })
                .await
            };
            let report = match built {
                Ok(r) => r,
                Err(e) => {
                    this.dismiss_note_key(&key);
                    this.notify(Level::Error, format!("Failed to create mod report: {e}"));
                    return Ok(());
                }
            };
            this.mod_reports.done.lock().insert(key.clone(), (name.clone(), report));
            let note = Note::new(Level::Success, name)
                .title("Report created")
                .id(key.clone())
                .actions(vec![
                    NoteAction { label: "Save to file".into(), command: NoteCommand::SaveModReport(key.clone()) },
                    NoteAction { label: "Share".into(), command: NoteCommand::ShareModReport(key.clone()) },
                ]);
            this.send_note(note);
            Ok(())
        });
    }

    /// "Save to file": the readable report in `<data>/temp/mod reports`; its path.
    pub fn save_mod_report(&self, key: &str) -> Result<PathBuf> {
        let (name, report) = self.mod_reports.done.lock().get(key).cloned().ok_or_else(|| anyhow!("The report is gone; create it again"))?;
        let dir = self.paths.root.join("temp").join("mod reports");
        std::fs::create_dir_all(&dir)?;
        let local: DateTime<Local> = report.creation.into();
        let path = dir.join(format!("{}__{}.txt", crate::fsops::sanitize_file_name(&name), file_time(local)));
        std::fs::write(&path, format::readable(&report))?;
        Ok(path)
    }

    /// "Share": upload the report (Markdown, encrypted); the link.
    pub async fn upload_mod_report(&self, key: &str) -> Result<String> {
        let (_, report) = self.mod_reports.done.lock().get(key).cloned().ok_or_else(|| anyhow!("The report is gone; create it again"))?;
        privatebin::upload(&format::markdown(&report)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deploy::{DeployMethod, ManifestFile};

    fn manifest_file(mod_id: &str, source: PathBuf) -> ManifestFile {
        ManifestFile { mod_id: mod_id.into(), source, size: 1, mtime: None, file_id: None }
    }

    #[test]
    fn files_are_sorted_into_upstreams_sections() {
        let tmp = tempfile::tempdir().unwrap();
        let (staging, game) = (tmp.path().join("mods"), tmp.path().join("game"));
        let mine = staging.join("mine");
        for f in ["a.esp", "textures/b.dds", "c.txt", "d.nif", "Sub/e.esp"] {
            let p = mine.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, f).unwrap();
        }
        std::fs::create_dir_all(game.join("Data/textures")).unwrap();
        std::fs::write(game.join("Data/a.esp"), "deployed a").unwrap();
        std::fs::write(game.join("Data/textures/b.dds"), "theirs").unwrap();
        let mut manifest = Manifest {
            game_dir: game.clone(),
            method: DeployMethod::Hardlink,
            staging: Some(staging.clone()),
            files: Default::default(),
            backups: Default::default(),
            created_dirs: Default::default(),
            deployed_at: None,
            adopted: Vec::new(),
        };
        manifest.files.insert(game.join("Data/a.esp"), manifest_file("mine", mine.join("a.esp")));
        manifest.files.insert(game.join("Data/textures/b.dds"), manifest_file("other", staging.join("other/textures/b.dds")));
        // Deployed, then deleted from the game folder.
        manifest.files.insert(game.join("Data/d.nif"), manifest_file("mine", mine.join("d.nif")));
        let mut m = ModEntry::new_for_test("mine");
        m.version = Some("2.0".into());
        let inputs = Inputs {
            name: "Mine".into(),
            game: "skyrimse".into(),
            staging: staging.clone(),
            manifest: Some(manifest),
            download: Some("Mine-1-2-0.7z".into()),
            names: [("other".to_string(), "Other Mod".to_string())].into(),
            plugins: Some(vec![("Skyrim.esm".into(), true), ("a.esp".into(), true), ("x.esp".into(), false)]),
            load_order: None,
            mod_entry: m,
        };
        let files = list_files(&mine);
        let seen = AtomicUsize::new(0);
        let report = build(&inputs, &files, true, &|n| {
            seen.fetch_max(n, Ordering::Relaxed);
        });
        assert_eq!(seen.load(Ordering::Relaxed), 5);
        let get = |p: &str| report.files.iter().find(|f| f.path.replace('\\', "/") == p).unwrap().clone();
        assert_eq!(get("a.esp").md5sum, Some(crate::archive::md5_file(&game.join("Data/a.esp")).unwrap()));
        assert_eq!(get("a.esp").overwritten_by, None);
        assert_eq!(get("textures/b.dds").overwritten_by.as_deref(), Some("Other Mod"));
        assert!(!get("c.txt").deployed);
        assert_eq!((get("d.nif").deployed, get("d.nif").error.as_deref()), (true, Some("ENOENT")));
        // Plugins at the mod's top only.
        assert_eq!(report.plugins, Some(vec![PluginEntry { name: "a.esp".into(), enabled: true, load_order: 1 }]));
        assert_eq!(report.load_order.as_ref().unwrap().iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["skyrim.esm", "a.esp"]);
        assert_eq!(report.mod_info.version, "2.0");
        assert_eq!(report.mod_info.deployment_method, "hardlink_activator");
        assert_eq!(report.mod_info.intended_game, "skyrimse");
        assert_eq!(report.mod_info.mod_id, -1);
        // Without checksums.
        let report = build(&inputs, &files, false, &|_| {});
        let a = report.files.iter().find(|f| f.path == "a.esp").unwrap();
        assert_eq!(a.md5sum.as_deref(), Some("Hash not calculated"));
        let text = format::readable(&report);
        assert!(text.contains("* Files that are supposed to be deployed but weren't found"), "{text}");
    }

    #[test]
    fn report_file_names() {
        let t = chrono::TimeZone::with_ymd_and_hms(&Local, 2026, 3, 4, 5, 6, 7).unwrap();
        assert_eq!(file_time(t), "2026-03-04-05-06");
    }
}
