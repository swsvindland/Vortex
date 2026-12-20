//! The import dialog's engine side: what each step reads and does.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Result, anyhow};
use chrono::Utc;
use serde_json::Value;

use super::vortex::{self, GameSummary, VortexData, VortexLocation};
use super::{
    ImportOption, ImportProgress, ImportRow, ImportSource, ImportSpace, ImportStep, ImportTool, ImportView, TraceLog,
    mo2, nmm, size_text,
};
use crate::engine::{Engine, Level};
use crate::games::{self, GameSupport};
use crate::question::Question;
use crate::state::{DownloadEntry, DownloadIndex, DownloadOrigin, GameState, NexusRef};

/// What the open import dialog has read, beside what it shows.
#[derive(Default)]
pub(crate) struct Session {
    /// Bumped whenever a dialog opens or closes: work for an older one
    /// leaves the new one alone.
    generation: u64,
    cancel: Arc<AtomicBool>,
    /// The game MO and NMM import into (the managed one when the dialog opened).
    game: Option<String>,
    vortex: Option<Arc<VortexData>>,
    mo_instances: Vec<mo2::Instance>,
    mo: Option<(mo2::MoConfig, Vec<mo2::MoMod>)>,
    nmm_instances: Vec<nmm::Instance>,
    nmm: Option<(nmm::Instance, Vec<nmm::NmmMod>)>,
    /// Downloads an NMM import added (installed on Finish when asked).
    imported: Vec<String>,
    /// Where Vortex's data is, when not where Vortex keeps it (tests).
    location: Option<VortexLocation>,
}

const VORTEX_EXE: &[&str] = &["Vortex.exe"];
const NMM_EXE: &[&str] = &["NexusClient.exe"];

fn intro(tool: ImportTool) -> (Vec<String>, Vec<String>) {
    let s = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    match tool {
        ImportTool::Vortex => (
            s(&[
                "Bring what Vortex manages over to Vortex RS: mods and collections, profiles with their enabled mods, load orders \
                 and plugin lists, downloads, game folders and tools.",
                "Before you continue, please take note of a few things:",
            ]),
            s(&[
                "Vortex isn't changed: its settings are read from a copy, its downloads are used where they are.",
                "Mods are hard linked into Vortex RS's staging folder when it is on the same drive as Vortex's, so they take no \
                 extra space. Otherwise they are copied, and you are asked first.",
                "Files Vortex has deployed can be taken over by Vortex RS, or purged in Vortex first.",
                "Please close Vortex before you start.",
            ]),
        ),
        ImportTool::ModOrganizer => (
            s(&[
                "This tool is an easy way of transferring your current MO configuration into Vortex RS.",
                "Before you continue, please take note of a few things:",
            ]),
            s(&[
                "Mods will be copied from MO to Vortex RS. This may take a while.",
                "Your original MO installation is not modified.",
                "Please make sure you have enough disk space to copy the selected mods.",
                "Imported mods are disabled: enable them on the Mods page.",
            ]),
        ),
        ImportTool::Nmm => (
            s(&[
                "This is an import tool that allows you to bring your mod archives over from an existing NMM installation.",
                "Please note that the process has some limitations:",
            ]),
            s(&[
                "The mod archives are copied into Vortex RS's download folder, with the mod information NMM had.",
                "Your mods are not installed by the import: install them after it, or let the import do it.",
                "The plugin load order and mod categories are not imported.",
                "Please disable all mods in NMM first: you don't have to uninstall them, just disable them.",
                "Your NMM installation is not modified.",
            ]),
        ),
    }
}

impl Engine {
    // ----- the dialog ---------------------------------------------------------------

    /// Open an import dialog.
    pub fn open_import(self: &Arc<Self>, tool: ImportTool) {
        let game = self.game().map(|g| g.id().to_string());
        {
            let mut s = self.import.lock();
            let generation = s.generation + 1;
            let location = s.location.take();
            *s = Session { generation, game: game.clone(), location, ..Default::default() };
        }
        let (intro, bullets) = intro(tool);
        let mut view = ImportView { tool, intro, bullets, ..Default::default() };
        let supported: &[&str] = match tool {
            ImportTool::Vortex => &[],
            ImportTool::ModOrganizer => mo2::SUPPORTED,
            ImportTool::Nmm => nmm::SUPPORTED,
        };
        if tool != ImportTool::Vortex {
            match &game {
                None => view.error = Some("Manage a game first: the import brings mods over for the game being managed.".into()),
                Some(id) if !supported.contains(&id.as_str()) => {
                    let name = games::by_id(id).map(|g| g.name().to_string()).unwrap_or_else(|| id.clone());
                    view.error = Some(format!("{} can't import mods for {name}.", tool.title()));
                }
                Some(_) => {}
            }
        }
        self.mutate(|s| s.import = Some(view));
    }

    fn import_generation(&self) -> u64 {
        self.import.lock().generation
    }

    /// Change the dialog, if it is still the one `generation` belongs to.
    fn import_update(&self, generation: u64, f: impl FnOnce(&mut ImportView)) -> bool {
        if self.import_generation() != generation {
            return false;
        }
        self.mutate(|s| s.import.as_mut().map(f).is_some())
    }

    fn import_view(&self) -> Option<ImportView> {
        self.snapshot().import.clone()
    }

    fn import_game(&self) -> Option<String> {
        self.import.lock().game.clone()
    }

    /// A game's mod list and downloads: the engine's for the managed game,
    /// from disk for another.
    fn import_game_data(&self, game: &str) -> (GameState, DownloadIndex) {
        {
            let s = self.snapshot();
            if s.game.as_ref().is_some_and(|g| g.id == game) {
                return (s.game_state.clone(), s.downloads.clone());
            }
        }
        (GameState::load(&self.paths, game), DownloadIndex::load(&self.paths, game))
    }

    /// Change a game's mod list and downloads (see [`Self::import_game_data`]).
    fn change_game_data(&self, game: &str, f: impl FnOnce(&mut GameState, &mut DownloadIndex)) -> Result<()> {
        let active = self.snapshot().game.as_ref().is_some_and(|g| g.id == game);
        if active {
            self.mutate_persisted(|s| {
                let s = &mut *s;
                f(&mut s.game_state, &mut s.downloads)
            });
            return Ok(());
        }
        let mut state = GameState::try_load(&self.paths, game)?;
        let mut downloads = DownloadIndex::load(&self.paths, game);
        f(&mut state, &mut downloads);
        state.save(&self.paths, game)?;
        downloads.save(&self.paths, game)
    }

    /// The primary button: on to the next step.
    pub fn import_next(self: &Arc<Self>) {
        let Some(view) = self.import_view() else { return };
        let generation = self.import_generation();
        match view.step {
            ImportStep::Start => {
                if view.error.is_some() {
                    return;
                }
                self.import_update(generation, |v| v.step = ImportStep::Setup);
                self.import_scan(view.tool, generation);
            }
            ImportStep::Setup if view.can_next() => {
                self.import.lock().cancel.store(false, Ordering::Release);
                self.import_update(generation, |v| {
                    v.step = ImportStep::Working;
                    v.progress = Some(ImportProgress::default());
                });
                let this = self.clone();
                self.spawn(async move {
                    let result = match view.tool {
                        ImportTool::Vortex => this.run_vortex_import(generation, &view).await,
                        ImportTool::ModOrganizer => this.run_mo_import(generation, &view).await,
                        ImportTool::Nmm => this.run_nmm_import(generation, &view).await,
                    };
                    if let Err(e) = result {
                        this.import_update(generation, |v| {
                            v.step = ImportStep::Review;
                            v.progress = None;
                            v.failed.push(format!("{e:#}"));
                        });
                    }
                    Ok(())
                });
            }
            ImportStep::Review => {
                let install = view.tool == ImportTool::Nmm && view.option("install");
                let (ids, game) = {
                    let mut s = self.import.lock();
                    (std::mem::take(&mut s.imported), s.game.clone())
                };
                self.close_import();
                let active = self.game().map(|g| g.id().to_string());
                if install && game.is_some() && game == active {
                    for id in ids {
                        let this = self.clone();
                        self.spawn(async move { this.install_download(&id).await.map(|_| ()) });
                    }
                }
            }
            _ => {}
        }
    }

    /// Cancel: closes the dialog; while importing, stops after the current item.
    pub fn import_cancel(&self) {
        let working = self.snapshot().import.as_ref().is_some_and(|v| v.step == ImportStep::Working);
        if working {
            self.import.lock().cancel.store(true, Ordering::Release);
            let generation = self.import_generation();
            self.import_update(generation, |v| v.cancelling = true);
        } else {
            self.close_import();
        }
    }

    fn close_import(&self) {
        {
            let mut s = self.import.lock();
            let generation = s.generation + 1;
            let location = s.location.take();
            *s = Session { generation, location, ..Default::default() };
        }
        self.mutate(|s| s.import = None);
    }

    pub fn import_toggle_row(&self, id: &str) {
        let generation = self.import_generation();
        self.import_update(generation, |v| {
            if let Some(r) = v.rows.iter_mut().find(|r| r.id == id && r.selectable) {
                r.selected = !r.selected;
            }
        });
        self.update_import_space();
    }

    pub fn import_set_all(&self, on: bool) {
        let generation = self.import_generation();
        self.import_update(generation, |v| {
            for r in v.rows.iter_mut().filter(|r| r.selectable) {
                r.selected = on;
            }
        });
        self.update_import_space();
    }

    pub fn import_set_option(&self, id: &str, on: bool) {
        let generation = self.import_generation();
        self.import_update(generation, |v| {
            if let Some(o) = v.options.iter_mut().find(|o| o.id == id) {
                o.value = on;
            }
        });
    }

    /// Pick one of the listed instances (MO2, NMM).
    pub fn import_select_source(self: &Arc<Self>, id: &str) {
        let Some(view) = self.import_view() else { return };
        let generation = self.import_generation();
        let id = id.to_string();
        self.import_update(generation, |v| v.source = Some(id.clone()));
        match view.tool {
            ImportTool::ModOrganizer => {
                let instance = self.import.lock().mo_instances.iter().find(|i| i.path.to_string_lossy() == id).cloned();
                if let Some(i) = instance {
                    self.load_mo_mods(generation, i.config);
                }
            }
            ImportTool::Nmm => {
                let instance = self.import.lock().nmm_instances.iter().find(|i| i.mods.to_string_lossy() == id).cloned();
                if let Some(i) = instance {
                    self.load_nmm_archives(generation, i);
                }
            }
            ImportTool::Vortex => {}
        }
    }

    /// "Browse…": an MO1 or portable MO2 install.
    pub fn import_browse(self: &Arc<Self>, dir: PathBuf) {
        let generation = self.import_generation();
        let Some(game) = self.import_game() else { return };
        let paths = self.snapshot().settings.game_paths.clone();
        match mo2::read_config(&dir, &paths) {
            Ok(config) if config.game.as_deref() == Some(game.as_str()) => {
                self.import_update(generation, |v| v.source = Some(dir.to_string_lossy().to_string()));
                self.load_mo_mods(generation, config);
            }
            Ok(config) => {
                let other = config.game_name.or(config.game).unwrap_or_else(|| "unknown".into());
                self.import_update(generation, |v| {
                    v.error = Some(format!("Can't import mods from different game: {other}"));
                    v.rows.clear();
                });
            }
            Err(e) => {
                self.import_update(generation, |v| {
                    v.error = Some(format!("No valid MO installation found at this location: {e:#}"));
                    v.rows.clear();
                });
            }
        }
    }

    /// "Check again": is what blocked the import gone?
    pub fn import_recheck(self: &Arc<Self>) {
        let Some(view) = self.import_view() else { return };
        let generation = self.import_generation();
        match view.tool {
            ImportTool::Vortex => {
                let blockers = vortex_blockers();
                self.import_update(generation, |v| v.blockers = blockers);
            }
            ImportTool::Nmm => {
                let instance = self.import.lock().nmm.as_ref().map(|(i, _)| i.clone());
                if let Some(i) = instance {
                    let blockers = nmm_blockers(&i);
                    self.import_update(generation, |v| v.blockers = blockers);
                }
            }
            ImportTool::ModOrganizer => {}
        }
    }

    // ----- Setup: what there is ---------------------------------------------------

    fn import_scan(self: &Arc<Self>, tool: ImportTool, generation: u64) {
        match tool {
            ImportTool::Vortex => self.scan_vortex(generation),
            ImportTool::ModOrganizer => self.scan_mo(generation),
            ImportTool::Nmm => self.scan_nmm(generation),
        }
    }

    fn scan_vortex(self: &Arc<Self>, generation: u64) {
        self.import_update(generation, |v| {
            v.busy = Some("Reading Vortex's data…".into());
            v.columns = ["Game", "Mods", "Collections", "Profiles", "Downloads", "Deployed files"].map(String::from).to_vec();
            v.setup_text = Some(
                "Pick the games to bring over. A game Vortex RS doesn't manage yet takes Vortex's profiles as they are; \
                 for one it manages already, Vortex's mods and profiles are added beside yours."
                    .into(),
            );
        });
        let this = self.clone();
        self.spawn(async move {
            let configured = this.import.lock().location.clone();
            let Some(location) = configured.or_else(VortexLocation::default_location) else {
                this.import_update(generation, |v| {
                    v.busy = None;
                    v.error = Some("Vortex's data folder can't be found.".into());
                });
                return Ok(());
            };
            if !location.exists() {
                let at = location.db().display().to_string();
                this.import_update(generation, |v| {
                    v.busy = None;
                    v.error = Some(format!("Vortex's data wasn't found ({at}). Is Vortex installed for this user?"));
                });
                return Ok(());
            }
            let scratch = this.paths.root.join("tmp");
            let read = tokio::task::spawn_blocking(move || -> Result<(VortexData, Vec<GameSummary>)> {
                let data = VortexData::load(&location, &scratch)?;
                let summary = vortex::summarize(&data);
                Ok((data, summary))
            })
            .await?;
            let (data, summary) = match read {
                Ok(r) => r,
                Err(e) => {
                    this.import_update(generation, |v| {
                        v.busy = None;
                        v.error = Some(format!("{e:#}"));
                    });
                    return Ok(());
                }
            };
            let rows: Vec<ImportRow> = summary.iter().map(|g| this.vortex_row(g)).collect();
            if this.import_generation() == generation {
                this.import.lock().vortex = Some(Arc::new(data));
            }
            let blockers = vortex_blockers();
            this.import_update(generation, |v| {
                v.busy = None;
                if rows.is_empty() {
                    v.error = Some("Vortex doesn't manage any games.".into());
                }
                v.rows = rows;
                v.blockers = blockers;
            });
            Ok(())
        });
    }

    fn vortex_row(&self, g: &GameSummary) -> ImportRow {
        let something = g.mods + g.collections + g.profiles + g.downloads > 0;
        let ours = if g.supported { self.import_game_data(&g.id).0 } else { GameState::default() };
        let note = if !g.supported {
            Some("Vortex RS doesn't support this game yet".to_string())
        } else if !something {
            Some("Nothing to import".to_string())
        } else if !ours.mods.is_empty() {
            Some("Vortex RS manages it too: Vortex's mods and profiles are added beside yours".to_string())
        } else if !g.adoptable && g.deployed > 0 {
            Some("Vortex moved its files into the game folder: purge them in Vortex first".to_string())
        } else {
            None
        };
        let selectable = g.supported && something;
        ImportRow {
            id: g.id.clone(),
            cells: vec![
                g.name.clone(),
                g.mods.to_string(),
                g.collections.to_string(),
                g.profiles.to_string(),
                g.downloads.to_string(),
                g.deployed.to_string(),
            ],
            selected: selectable,
            selectable,
            note,
        }
    }

    fn scan_mo(self: &Arc<Self>, generation: u64) {
        let Some(game) = self.import_game() else { return };
        let paths = self.snapshot().settings.game_paths.clone();
        let instances = mo2::instances_root().map(|root| mo2::find_instances(&root, &game, &paths)).unwrap_or_default();
        let sources: Vec<ImportSource> = instances
            .iter()
            .map(|i| ImportSource {
                id: i.path.to_string_lossy().to_string(),
                label: i.name.clone(),
                detail: i.config.base.display().to_string(),
            })
            .collect();
        let first = instances.first().cloned();
        self.import.lock().mo_instances = instances;
        self.import_update(generation, |v| {
            v.sources_label = "Select a MO2 instance...".into();
            v.browse = Some("... or browse for a MO1 or portable MO2 install".into());
            v.columns = ["Mod Id", "Mod Name", "Mod Version", "Mod Archive", "Duplicate"].map(String::from).to_vec();
            v.options = vec![ImportOption {
                id: "archives".into(),
                label: "Import archives".into(),
                hint: Some("Imports only the archives referenced by imported mods".into()),
                value: true,
                on_review: false,
            }];
            if sources.is_empty() {
                v.setup_text = Some("No global instances for this game".into());
            }
            v.source = first.as_ref().map(|i| i.path.to_string_lossy().to_string());
            v.sources = sources;
        });
        if let Some(i) = first {
            self.load_mo_mods(generation, i.config);
        }
    }

    fn load_mo_mods(self: &Arc<Self>, generation: u64, config: mo2::MoConfig) {
        self.import_update(generation, |v| {
            v.busy = Some("Reading the mods…".into());
            v.error = None;
            v.rows.clear();
        });
        let this = self.clone();
        self.spawn(async move {
            let dir = config.mods.clone();
            let mods = tokio::task::spawn_blocking(move || mo2::read_mods(&dir)).await?;
            let game = this.import_game().unwrap_or_default();
            let managed: BTreeSet<String> = this.import_game_data(&game).0.mods.keys().map(|k| k.to_lowercase()).collect();
            let rows: Vec<ImportRow> = mods
                .iter()
                .map(|m| {
                    let duplicate = managed.contains(&m.id.to_lowercase()) || managed.contains(&m.folder.to_lowercase());
                    ImportRow {
                        id: m.folder.clone(),
                        cells: vec![
                            m.nexus_id.map(|n| n.to_string()).unwrap_or_default(),
                            m.folder.clone(),
                            m.version.clone().unwrap_or_default(),
                            m.archive.clone().unwrap_or_default(),
                            if duplicate { "Yes".into() } else { String::new() },
                        ],
                        selected: !duplicate,
                        selectable: true,
                        note: duplicate.then(|| "This mod is already managed by Vortex RS".to_string()),
                    }
                })
                .collect();
            if this.import_generation() == generation {
                this.import.lock().mo = Some((config, mods));
            }
            this.import_update(generation, |v| {
                v.busy = None;
                if rows.is_empty() {
                    v.error = Some("There are no mods in this MO install.".into());
                }
                v.rows = rows;
            });
            Ok(())
        });
    }

    fn scan_nmm(self: &Arc<Self>, generation: u64) {
        let Some(game) = self.import_game() else { return };
        let instances = nmm::settings_root().map(|root| nmm::find_instances(&root, &game)).unwrap_or_default();
        let sources: Vec<ImportSource> = instances
            .iter()
            .map(|i| ImportSource {
                id: i.mods.to_string_lossy().to_string(),
                label: i.mods.display().to_string(),
                detail: format!("Virtual install: {}", i.virtual_folder.display()),
            })
            .collect();
        let first = instances.first().cloned();
        self.import.lock().nmm_instances = instances;
        self.import_update(generation, |v| {
            v.sources_label = "Select the NMM install to import from".into();
            v.columns = ["Filename", "Mod Name", "Mod Version", "Mod Id", "Size", "Duplicate"].map(String::from).to_vec();
            v.options = vec![ImportOption {
                id: "install".into(),
                label: "Install imported mods".into(),
                hint: Some("Install the imported archives now, or do it yourself later from the Downloads page.".into()),
                value: false,
                on_review: true,
            }];
            if sources.is_empty() {
                v.error = Some(
                    "No NMM install found with mods for this game. Please note that only NMM >= 0.63 is supported.".into(),
                );
            }
            v.source = first.as_ref().map(|i| i.mods.to_string_lossy().to_string());
            v.sources = sources;
        });
        if let Some(i) = first {
            self.load_nmm_archives(generation, i);
        }
    }

    fn load_nmm_archives(self: &Arc<Self>, generation: u64, instance: nmm::Instance) {
        self.import_update(generation, |v| {
            v.busy = Some("Reading NMM's mods…".into());
            v.error = None;
            v.rows.clear();
            v.blockers = nmm_blockers(&instance);
        });
        let this = self.clone();
        self.spawn(async move {
            let i = instance.clone();
            let read = tokio::task::spawn_blocking(move || -> Vec<nmm::NmmMod> {
                let enabled = nmm::virtual_mods(&nmm::virtual_config_path(&i.virtual_folder)).unwrap_or_default();
                nmm::archives(&i.mods, &enabled).iter().map(|a| nmm::mod_entry(&i.mods, a)).collect()
            })
            .await?;
            let game = this.import_game().unwrap_or_default();
            let existing: BTreeSet<String> =
                this.import_game_data(&game).1.files.values().map(|d| d.file_name.to_lowercase()).collect();
            let rows: Vec<ImportRow> = read
                .iter()
                .map(|m| {
                    let duplicate = existing.contains(&m.file_name.to_lowercase());
                    ImportRow {
                        id: m.file_name.clone(),
                        cells: vec![
                            m.file_name.clone(),
                            m.name.clone(),
                            m.version.clone().unwrap_or_default(),
                            m.nexus_id.map(|n| n.to_string()).unwrap_or_default(),
                            size_text(m.size),
                            if duplicate { "Yes".into() } else { String::new() },
                        ],
                        selected: !duplicate,
                        selectable: true,
                        note: duplicate.then(|| "A download of this name exists already".to_string()),
                    }
                })
                .collect();
            if this.import_generation() == generation {
                this.import.lock().nmm = Some((instance, read));
            }
            this.import_update(generation, |v| {
                v.busy = None;
                if rows.is_empty() {
                    v.setup_text = Some("There are no mod archives to import in this NMM install.".into());
                }
                v.rows = rows;
            });
            this.update_import_space();
            Ok(())
        });
    }

    /// NMM: the selected archives against the free space where they go.
    fn update_import_space(&self) {
        let (generation, sizes, game) = {
            let s = self.import.lock();
            let Some((_, mods)) = &s.nmm else { return };
            let Some(game) = s.game.clone() else { return };
            (s.generation, mods.iter().map(|m| (m.file_name.clone(), m.size)).collect::<BTreeMap<_, _>>(), game)
        };
        let dir = self.paths.downloads(&game);
        let free = super::free_space(&dir).map(|f| f.saturating_sub(nmm::MIN_FREE_SPACE));
        let drive = crate::storage::volume_root(&dir).map(|r| r.display().to_string()).unwrap_or_default();
        self.import_update(generation, |v| {
            let needed = v.rows.iter().filter(|r| r.selected).filter_map(|r| sizes.get(&r.id)).sum();
            v.space = free.map(|free| ImportSpace { needed, free, drive });
        });
    }

    // ----- Working: Vortex ------------------------------------------------------------

    fn import_progress(&self, generation: u64, done: usize, total: usize, text: impl Into<String>) {
        let text = text.into();
        self.import_update(generation, |v| v.progress = Some(ImportProgress { done, total, text }));
    }

    fn import_cancelled(&self) -> bool {
        self.import.lock().cancel.load(Ordering::Acquire)
    }

    async fn run_vortex_import(self: &Arc<Self>, generation: u64, view: &ImportView) -> Result<()> {
        let data = self.import.lock().vortex.clone().ok_or_else(|| anyhow!("Vortex's data was not read"))?;
        let chosen: Vec<String> = view.rows.iter().filter(|r| r.selected && r.selectable).map(|r| r.id.clone()).collect();
        let mut log = TraceLog::new(&self.paths.log_dir(), ImportTool::Vortex);
        log.log("info", format!("importing {} game(s) from Vortex", chosen.len()));
        let mut summary = Vec::new();
        let mut failed = Vec::new();
        let mut imported = Vec::new();
        for (n, id) in chosen.iter().enumerate() {
            if self.import_cancelled() {
                break;
            }
            let Some(game) = games::by_id(id) else { continue };
            self.import_progress(generation, n, chosen.len(), format!("{}: reading", game.name()));
            match self.import_vortex_game(generation, &data, game.clone(), n, chosen.len(), &mut log).await {
                Ok(Some(line)) => {
                    log.log("info", &line);
                    summary.push(line);
                    imported.push(id.clone());
                }
                Ok(None) => {
                    let line = format!("{}: skipped", game.name());
                    log.log("info", &line);
                    summary.push(line);
                }
                Err(e) => {
                    let line = format!("{}: {e:#}", game.name());
                    log.log("error", &line);
                    failed.push(line);
                }
            }
        }
        if self.import_cancelled() {
            summary.push("The import was cancelled.".into());
        }
        // Reload what changed for the managed game; manage the first one
        // imported when none is.
        let active = self.snapshot().settings.active_game.clone();
        let _ = match active {
            Some(a) if imported.contains(&a) => self.activate_game(&a),
            None if !imported.is_empty() => self.activate_game(&imported[0]),
            _ => true,
        };
        // The other imported games are managed now too.
        self.refresh_managed_games();
        let path = log.finish();
        self.import_update(generation, |v| {
            v.step = ImportStep::Review;
            v.progress = None;
            v.cancelling = false;
            v.summary = summary;
            v.failed = failed;
            v.log = path;
        });
        Ok(())
    }

    /// Import one game. `None`: the user skipped it.
    async fn import_vortex_game(
        self: &Arc<Self>,
        generation: u64,
        data: &Arc<VortexData>,
        game: Arc<dyn GameSupport>,
        n: usize,
        total: usize,
        log: &mut TraceLog,
    ) -> Result<Option<String>> {
        let id = game.id().to_string();
        let name = game.name().to_string();
        if self.game_state_broken(&id) {
            anyhow::bail!("Vortex RS can't read its own mod list for this game: restore a backup first (Settings → Workarounds)");
        }
        let active = self.snapshot().game.as_ref().is_some_and(|g| g.id == id);
        // A game Vortex RS manages for the first time gets the staging folder
        // suggested for its drive, as when it is managed by hand.
        let first_time = !self.paths.game_state(&id).exists();
        let game_dir = self
            .locate_game(&id)
            .dir
            .or_else(|| data.game_path(&id).filter(|d| crate::gamestore::has_required_files(d, game.required_files())));
        if first_time {
            self.suggest_import_staging(&id, game_dir.as_deref());
        }
        let staging = self.paths.staging(&id);
        let (state, downloads) = if active {
            self.flush();
            let s = self.snapshot();
            (s.game_state.clone(), s.downloads.clone())
        } else {
            (GameState::try_load(&self.paths, &id)?, DownloadIndex::load(&self.paths, &id))
        };
        let our_tools = self.snapshot().settings.tools.get(&id).cloned();
        let (d, g, st, sg) = (data.clone(), game.clone(), state.clone(), staging.clone());
        let mut c =
            tokio::task::spawn_blocking(move || vortex::convert(&d, g.as_ref(), &st, &downloads, our_tools.as_ref(), &sg)).await?;
        if let Some(dir) = &game_dir {
            c.game_dir = Some(dir.clone());
        }
        log.log("info", format!("{id}: {} new mods, {} already managed, {} missing", c.mods.len(), c.already.len(), c.missing.len()));

        // Vortex's deployment: take it over, or have it purged first.
        let mut adopt = false;
        if let Some(dir) = &game_dir {
            loop {
                let (g, d) = (game.clone(), dir.clone());
                let manifests = tokio::task::spawn_blocking(move || vortex::vortex_manifests(g.as_ref(), &d)).await?;
                let count = vortex::deployed_count(&manifests);
                if count == 0 {
                    break;
                }
                let can_adopt = vortex::adoptable(&manifests).is_some();
                let mut buttons = vec!["Skip this game", "Check again"];
                if can_adopt {
                    buttons.push("Take over");
                }
                let text = if can_adopt {
                    format!(
                        "Vortex has {count} files deployed in {name}'s folder. Vortex RS can take them over: they become \
                         Vortex RS's deployment, and its next deployment keeps the files that are unchanged. Or purge them \
                         in Vortex first (Mods → Purge), then check again."
                    )
                } else {
                    format!(
                        "Vortex has {count} files deployed in {name}'s folder by moving them there, so they can't be taken \
                         over. Purge them in Vortex first (Mods → Purge), then check again."
                    )
                };
                let answer = self.ask(Question::new(format!("Vortex has deployed {name}"), text, &buttons)).await;
                if answer.is("Take over") {
                    adopt = true;
                    break;
                }
                if !answer.is("Check again") {
                    return Ok(None);
                }
            }
        }

        // The staged mods: linked on the same drive, else copied (asked).
        let vortex_staging = data.staging(&id);
        let folders = c.folders.clone();
        let sizes = tokio::task::spawn_blocking(move || folders.iter().map(|(f, _)| vortex::folder_size(f).1).sum::<u64>()).await?;
        let mut staging = staging;
        let mut link = crate::storage::same_volume(&vortex_staging, &staging);
        if !link && sizes > 0 {
            // A game new to Vortex RS can stage on Vortex's drive instead.
            let empty = std::fs::read_dir(&staging).map_or(true, |mut d| d.next().is_none());
            let elsewhere = (first_time && empty && !self.snapshot().settings.staging_folders.contains_key(&id))
                .then(|| crate::storage::volume_root(&vortex_staging))
                .flatten()
                .map(|root| root.join(crate::storage::SUGGEST_DIRECTORY).join("{game}"));
            let free = super::free_space(&staging);
            let enough = free.is_none_or(|f| f > sizes);
            let mut text = format!(
                "Vortex's staging folder ({}) is on another drive than Vortex RS's ({}), so {name}'s mods can't be linked: \
                 they are copied, {}.",
                vortex_staging.display(),
                staging.display(),
                size_text(sizes)
            );
            if let Some(f) = free {
                text.push_str(&format!(" {} are free there.", size_text(f)));
            }
            text.push_str(
                " To link them instead, set Vortex RS's staging folder (Settings → Mods) to one on the same drive as Vortex's, \
                 then import again.",
            );
            let mut buttons = vec!["Skip this game"];
            if elsewhere.is_some() {
                text.push_str(" Or stage this game's mods on that drive, next to Vortex's.");
                buttons.push("Stage on that drive");
            }
            if enough {
                buttons.push("Copy");
            }
            let answer = self.ask(Question::new("Copy the mods?", text, &buttons)).await;
            if answer.is("Stage on that drive")
                && let Some(pattern) = elsewhere
            {
                self.update_settings(|s| {
                    s.staging_folders.insert(id.clone(), pattern.display().to_string());
                })?;
                staging = self.paths.staging(&id);
                link = crate::storage::same_volume(&vortex_staging, &staging);
                log.log("info", format!("staging folder set to {}", staging.display()));
            } else if !answer.is("Copy") {
                return Ok(None);
            }
        }
        std::fs::create_dir_all(&staging)?;
        let folders = c.folders.clone();
        let this = self.clone();
        let label = name.clone();
        let staging2 = staging.clone();
        let (done, errors) = tokio::task::spawn_blocking(move || {
            let mut done: BTreeSet<String> = BTreeSet::new();
            let mut errors: Vec<String> = Vec::new();
            for (i, (from, ours)) in folders.iter().enumerate() {
                if this.import_cancelled() {
                    break;
                }
                let verb = if link { "Linking" } else { "Copying" };
                this.import_progress(generation, n, total, format!("{label}: {verb} mods ({} of {})", i + 1, folders.len()));
                match vortex::transfer_folder(from, &staging2.join(ours), link, &mut |_| {}) {
                    Ok(_) => {
                        done.insert(ours.clone());
                    }
                    Err(e) => errors.push(format!("{ours}: {e:#}")),
                }
            }
            (done, errors)
        })
        .await?;
        for e in &errors {
            log.log("error", e);
        }
        c.mods.retain(|k, _| done.contains(k));
        c.collections.retain(|_, e| done.contains(&e.folder));

        // Into Vortex RS's state.
        let merged = if active {
            let merged = self.mutate_persisted(|s| {
                let merged = vortex::merge(&mut s.game_state, &c);
                for d in &c.downloads {
                    s.downloads.files.insert(d.id.clone(), d.clone());
                }
                merged
            });
            self.flush();
            merged
        } else {
            let mut state = state;
            let merged = vortex::merge(&mut state, &c);
            state.save(&self.paths, &id)?;
            let mut index = DownloadIndex::load(&self.paths, &id);
            for d in &c.downloads {
                index.files.insert(d.id.clone(), d.clone());
            }
            index.save(&self.paths, &id)?;
            merged
        };
        // Profiles' load orders and files (plugin lists, INIs).
        for cp in &c.profiles {
            let Some(ours) = merged.profiles.get(&cp.vortex_id) else { continue };
            let dir = self.paths.profile_dir(&id, ours);
            std::fs::create_dir_all(&dir)?;
            if !cp.load_orders.is_empty() {
                crate::load_order::write_stored(&dir, &cp.load_orders)?;
            }
            for (from, file) in &cp.files {
                if let Err(e) = std::fs::copy(from, dir.join(file)) {
                    log.log("warn", format!("{file} of profile {}: {e}", cp.profile.name));
                }
            }
        }
        // Game folder, tools, deployment method.
        if self.locate_game(&id).dir.is_none()
            && let Some(dir) = c.game_dir.clone()
            && let Err(e) = self.set_game_dir_for(&id, dir)
        {
            log.log("warn", format!("game folder: {e:#}"));
        }
        let method = c.method.as_deref().and_then(|m| vortex::vortex_method(Some(m)));
        self.update_settings(|s| {
            let tools = s.tools.entry(id.clone()).or_default();
            for (k, t) in &c.tools {
                tools.entry(k.clone()).or_insert_with(|| t.clone());
            }
            if let Some(p) = &c.primary_tool {
                s.primary_tool.entry(id.clone()).or_insert_with(|| p.clone());
            }
            if !c.pinned.is_empty() {
                s.pinned_tools.entry(id.clone()).or_insert_with(|| c.pinned.clone());
            }
            if let Some(m) = method {
                s.deploy_methods.entry(id.clone()).or_insert_with(|| m.id().to_string());
            }
        })?;

        // Vortex's deployed files.
        let mut adopted_line = String::new();
        if adopt && let Some(dir) = game_dir {
            let _lock = self.deploy_lock.lock().await;
            let (g, by_folder, manifest) = (game.clone(), c.by_folder.clone(), self.paths.deployment_manifest(&id));
            let staging3 = staging.clone();
            let result = tokio::task::spawn_blocking(move || {
                let manifests = vortex::vortex_manifests(g.as_ref(), &dir);
                vortex::adopt_deployment(&manifests, &dir, &staging3, &by_folder, &manifest)
            })
            .await?;
            match result {
                Ok(a) => {
                    adopted_line = format!("; {} deployed files taken over", a.files);
                    if a.changed > 0 {
                        adopted_line.push_str(&format!(" ({} changed since Vortex deployed them)", a.changed));
                    }
                }
                Err(e) => {
                    log.log("error", format!("taking over the deployment: {e:#}"));
                    adopted_line = format!("; Vortex's deployment wasn't taken over: {e:#}");
                }
            }
        }
        let mut line = format!(
            "{name}: {} mods, {} collections, {} profiles, {} downloads{adopted_line}",
            c.mods.len(),
            c.collections.len(),
            c.profiles.len(),
            c.downloads.len()
        );
        if !c.already.is_empty() {
            line.push_str(&format!("; {} already managed", c.already.len()));
        }
        if !c.missing.is_empty() {
            line.push_str(&format!("; {} not found in Vortex's staging folder", c.missing.len()));
        }
        if !errors.is_empty() {
            line.push_str(&format!("; {} failed (see the log)", errors.len()));
        }
        Ok(Some(line))
    }

    /// Upstream's suggested staging folder (on the game's drive) for a game
    /// managed for the first time, as `load_game_state` does.
    fn suggest_import_staging(&self, id: &str, game_dir: Option<&Path>) {
        let s = self.snapshot().settings.clone();
        let Some(dir) = game_dir else { return };
        if !s.suggest_staging_path || s.staging_folders.contains_key(id) {
            return;
        }
        if std::fs::read_dir(self.paths.default_staging(id)).is_ok_and(|mut d| d.next().is_some()) {
            return;
        }
        let suggestion = crate::storage::suggest_staging(dir, &self.paths.root);
        if suggestion != crate::storage::default_staging_pattern() {
            let _ = self.update_settings(|s| {
                s.staging_folders.insert(id.to_string(), suggestion);
            });
        }
    }

    // ----- Working: Mod Organizer -------------------------------------------------

    async fn run_mo_import(self: &Arc<Self>, generation: u64, view: &ImportView) -> Result<()> {
        let (config, mods, game) = {
            let s = self.import.lock();
            let (config, mods) = s.mo.clone().ok_or_else(|| anyhow!("no MO install was read"))?;
            (config, mods, s.game.clone().ok_or_else(|| anyhow!("no game"))?)
        };
        let game_support = games::by_id(&game).ok_or_else(|| anyhow!("unknown game {game}"))?;
        let with_archives = view.option("archives");
        let chosen: BTreeSet<&str> = view.rows.iter().filter(|r| r.selected).map(|r| r.id.as_str()).collect();
        let mods: Vec<mo2::MoMod> = mods.into_iter().filter(|m| chosen.contains(m.folder.as_str())).collect();
        let categories = mo2::read_categories(&config.base);
        let staging = self.paths.staging(&game);
        let downloads_dir = self.paths.downloads(&game);
        std::fs::create_dir_all(&staging)?;
        let mut log = TraceLog::new(&self.paths.log_dir(), ImportTool::ModOrganizer);
        log.log("info", format!("importing {} mods from {}", mods.len(), config.base.display()));
        let (mut ok, mut failed) = (0usize, Vec::new());
        for (i, m) in mods.iter().enumerate() {
            if self.import_cancelled() {
                break;
            }
            self.import_progress(generation, i, mods.len(), format!("Currently importing: {}", m.folder));
            let target = MoTarget { game: game_support.as_ref(), staging: &staging, downloads: &downloads_dir, with_archives };
            match self.import_mo_mod(&target, &config, m, &categories).await {
                Ok(()) => {
                    ok += 1;
                    log.log("info", format!("imported {}", m.folder));
                }
                Err(e) => {
                    log.log("error", format!("{}: {e:#}", m.folder));
                    failed.push(format!("{}: {e:#}", m.folder));
                }
            }
        }
        self.flush();
        let path = log.finish();
        let cancelled = self.import_cancelled();
        self.import_update(generation, |v| {
            v.step = ImportStep::Review;
            v.progress = None;
            v.cancelling = false;
            v.summary = vec![if failed.is_empty() { "Import successful".into() } else { "There were errors".into() }];
            v.summary.push(format!("{ok} mods imported, disabled: enable them on the Mods page."));
            if cancelled {
                v.summary.push("The import was cancelled.".into());
            }
            v.failed = failed;
            v.log = path;
        });
        Ok(())
    }

    async fn import_mo_mod(
        self: &Arc<Self>,
        target: &MoTarget<'_>,
        config: &mo2::MoConfig,
        m: &mo2::MoMod,
        categories: &BTreeMap<u64, String>,
    ) -> Result<()> {
        let game = target.game.id();
        let ours = {
            let (state, _) = self.import_game_data(game);
            crate::state::unique_folder(&state.mods, target.staging, &crate::fsops::sanitize_file_name(&m.id))
        };
        let (from, to) = (config.mods.join(&m.folder), target.staging.join(&ours));
        tokio::task::spawn_blocking(move || -> Result<()> {
            vortex::transfer_folder(&from, &to, false, &mut |_| {})?;
            // Upstream deletes MO's metadata from the copy.
            let _ = std::fs::remove_file(to.join("meta.ini"));
            Ok(())
        })
        .await??;
        let domain = target.game.nexus_domain().to_string();
        let mut entry = vortex::placeholder(&ours);
        entry.name = m.folder.clone();
        entry.installed_at = Utc::now();
        entry.version = m.version.clone();
        entry.nexus = m.nexus_id.zip(m.file_id).map(|(mod_id, file_id)| NexusRef { domain: domain.clone(), mod_id, file_id });
        entry.category = m.category.and_then(|c| categories.get(&c).cloned());
        let a = &mut entry.attributes;
        a.insert("notes".into(), Value::String("Imported from MO".into()));
        a.insert("importedFrom".into(), Value::String("Mod Organizer".into()));
        if let Some(id) = m.nexus_id {
            a.insert("source".into(), Value::String("nexus".into()));
            a.insert("modId".into(), Value::from(id));
        }
        if let Some(f) = m.file_id {
            a.insert("fileId".into(), Value::from(f));
        }
        if let Some(c) = m.category {
            a.insert("category".into(), Value::from(c));
        }
        let mut download = None;
        if target.with_archives
            && let Some(archive) = mo2::archive_path(config, m)
        {
            let d = self
                .import_archive(game, &archive, target.downloads, entry.nexus.clone(), Some(m.folder.clone()), m.version.clone())
                .await?;
            entry.archive_name = Some(d.file_name.clone());
            entry.archive_md5 = d.md5.clone();
            entry.archive_size = Some(d.size);
            download = Some(d);
        }
        self.change_game_data(game, |state, downloads| {
            state.mods.insert(ours.clone(), entry);
            if let Some(d) = download {
                downloads.files.insert(d.id.clone(), d);
            }
        })
    }

    /// Copy an archive into the download folder (kept when it is there
    /// already) and describe it as a download of Vortex RS's own.
    async fn import_archive(
        self: &Arc<Self>,
        game: &str,
        archive: &Path,
        dir: &Path,
        nexus: Option<NexusRef>,
        name: Option<String>,
        version: Option<String>,
    ) -> Result<DownloadEntry> {
        let file_name = archive.file_name().ok_or_else(|| anyhow!("no file name"))?.to_string_lossy().to_string();
        let dest = dir.join(&file_name);
        let (from, to) = (archive.to_path_buf(), dest.clone());
        tokio::task::spawn_blocking(move || -> Result<()> {
            std::fs::create_dir_all(to.parent().expect("in a folder"))?;
            if !to.exists() {
                let partial = to.with_extension("import-part");
                std::fs::copy(&from, &partial)?;
                std::fs::rename(&partial, &to)?;
            }
            Ok(())
        })
        .await??;
        let (this, path) = (self.clone(), dest.clone());
        let md5 = tokio::task::spawn_blocking(move || this.cached_md5(&path)).await??;
        let size = std::fs::metadata(&dest)?.len();
        let existing = self.import_game_data(game).1.files.values().find(|d| d.path == dest).map(|d| d.id.clone());
        Ok(DownloadEntry {
            id: existing.unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string()),
            file_name,
            path: dest,
            size,
            md5: Some(md5),
            nexus,
            origin: DownloadOrigin::Own,
            finished_at: Utc::now(),
            name,
            version,
        })
    }

    // ----- Working: NMM ---------------------------------------------------------------

    async fn run_nmm_import(self: &Arc<Self>, generation: u64, view: &ImportView) -> Result<()> {
        let (instance, mods, game) = {
            let s = self.import.lock();
            let (instance, mods) = s.nmm.clone().ok_or_else(|| anyhow!("no NMM install was read"))?;
            (instance, mods, s.game.clone().ok_or_else(|| anyhow!("no game"))?)
        };
        let game_support = games::by_id(&game).ok_or_else(|| anyhow!("unknown game {game}"))?;
        let chosen: BTreeSet<&str> = view.rows.iter().filter(|r| r.selected).map(|r| r.id.as_str()).collect();
        let mods: Vec<nmm::NmmMod> = mods.into_iter().filter(|m| chosen.contains(m.file_name.as_str())).collect();
        let dir = self.paths.downloads(&game);
        let mut log = TraceLog::new(&self.paths.log_dir(), ImportTool::Nmm);
        log.log("info", format!("importing {} archives from {}", mods.len(), instance.mods.display()));
        let (mut ids, mut failed) = (Vec::new(), Vec::new());
        for (i, m) in mods.iter().enumerate() {
            if self.import_cancelled() {
                break;
            }
            self.import_progress(generation, i, mods.len(), format!("Currently importing: {}", m.name));
            let nexus = m.nexus_id.zip(m.file_id).map(|(mod_id, file_id)| NexusRef {
                domain: game_support.nexus_domain().to_string(),
                mod_id,
                file_id,
            });
            let source = instance.mods.join(&m.file_name);
            match self.import_archive(&game, &source, &dir, nexus, Some(m.name.clone()), m.version.clone()).await {
                Ok(d) => {
                    log.log("info", format!("imported {}", m.file_name));
                    ids.push(d.id.clone());
                    self.change_game_data(&game, |_, downloads| {
                        downloads.files.insert(d.id.clone(), d);
                    })?;
                }
                Err(e) => {
                    log.log("error", format!("Failed to import mod archive {} - {e:#}", m.file_name));
                    failed.push(m.file_name.clone());
                }
            }
        }
        self.flush();
        let path = log.finish();
        let cancelled = self.import_cancelled();
        let count = ids.len();
        self.import.lock().imported = ids;
        self.import_update(generation, |v| {
            v.step = ImportStep::Review;
            v.progress = None;
            v.cancelling = false;
            v.summary = vec![
                if failed.is_empty() {
                    "Your selected mods have been imported successfully.".into()
                } else {
                    "There were errors".into()
                },
                format!("{count} archives copied into the download folder."),
                "You can install them now, or yourself at a later time from the Downloads page.".into(),
            ];
            if cancelled {
                v.summary.push("The import was cancelled.".into());
            }
            v.failed = failed.into_iter().map(|f| format!("{f}: not imported")).collect();
            v.log = path;
        });
        if count > 0 {
            self.notify(Level::Success, format!("{count} archives imported from NMM"));
        }
        Ok(())
    }
}

/// Where an MO import puts things.
struct MoTarget<'a> {
    game: &'a dyn GameSupport,
    staging: &'a Path,
    downloads: &'a Path,
    with_archives: bool,
}

fn vortex_blockers() -> Vec<String> {
    if super::running(VORTEX_EXE) {
        vec![
            "Please close Vortex: what it hasn't saved yet would be missed, and it must not deploy while its files are taken \
             over."
                .into(),
        ]
    } else {
        Vec::new()
    }
}

fn nmm_blockers(instance: &nmm::Instance) -> Vec<String> {
    let mut out = Vec::new();
    if nmm::has_enabled_mods(&instance.virtual_folder) {
        out.push("Please disable all mods in NMM: you don't have to uninstall them, just disable them.".into());
    }
    if super::running(NMM_EXE) {
        out.push("Please close NMM.".into());
    }
    out
}

#[cfg(test)]
mod tests;
