//! State backups and restore (port of the `recovery` extension and
//! `store.ts::createFullStateBackup`).
//!
//! Like upstream there are up to three backups, each one file in
//! `<data>/state_backups_full`: `startup` (written after a start whose state
//! loaded without problems), `hourly` (every hour while the app runs) and
//! `manual` (Settings → Workarounds → Create Backup). Each holds the settings
//! and every game's state and download list, but not the Nexus credentials
//! (upstream leaves the `confidential` hive out too). A backup is only
//! written when every file it takes parsed: a broken state never replaces a
//! good backup.
//!
//! Restoring replaces the settings and the state of each game in the backup.
//! It keeps the current staging folders, download folder and deployment
//! methods when the current settings can be read, because the files on disk
//! are where those say (upstream warns not to restore after moving them).
//! The files it replaces are kept in `state_backups_full/before_restore`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::fsops::{read_json, write_json_atomic, write_json_private};
use crate::state::{AppPaths, DownloadIndex, GameState, Settings};

/// Upstream `FULL_BACKUP_PATH`.
pub const FULL_BACKUP_DIR: &str = "state_backups_full";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BackupKind {
    Startup,
    Hourly,
    Manual,
}

impl BackupKind {
    pub const ALL: [BackupKind; 3] = [BackupKind::Startup, BackupKind::Hourly, BackupKind::Manual];

    pub fn file_stem(self) -> &'static str {
        match self {
            Self::Startup => "startup",
            Self::Hourly => "hourly",
            Self::Manual => "manual",
        }
    }
    /// Upstream's choice labels in "Select backup".
    pub fn label(self, time: &str) -> String {
        match self {
            Self::Startup => format!("Last successful startup ({time})"),
            Self::Hourly => format!("Last hourly backup ({time})"),
            Self::Manual => format!("Last manual backup ({time})"),
        }
    }
}

/// One backup file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StateBackup {
    pub created: DateTime<Utc>,
    #[serde(default)]
    pub app_version: String,
    pub settings: Value,
    /// By game id.
    pub games: BTreeMap<String, GameBackup>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameBackup {
    pub state: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub downloads: Option<Value>,
}

/// A backup on disk, for the restore dialog.
#[derive(Debug, Clone)]
pub struct BackupInfo {
    pub kind: BackupKind,
    pub path: PathBuf,
    pub created: DateTime<Utc>,
    pub games: Vec<String>,
}

pub fn backup_dir(paths: &AppPaths) -> PathBuf {
    paths.root.join(FULL_BACKUP_DIR)
}

pub fn backup_path(paths: &AppPaths, kind: BackupKind) -> PathBuf {
    backup_dir(paths).join(format!("{}.json", kind.file_stem()))
}

/// Games with a state file: the folders in the data folder holding `state.json`.
pub fn games_with_state(paths: &AppPaths) -> Vec<String> {
    let Ok(rd) = fs::read_dir(&paths.root) else { return Vec::new() };
    let mut games: Vec<String> = rd
        .flatten()
        .filter(|e| e.path().join("state.json").is_file())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    games.sort();
    games
}

/// Read one JSON file and check it parses as `T`; the raw value is what
/// gets stored, so fields this version doesn't know survive a round trip.
fn checked<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<Value>> {
    let Some(value) = read_json::<Value>(path)? else { return Ok(None) };
    serde_json::from_value::<T>(value.clone()).with_context(|| format!("parsing {}", path.display()))?;
    Ok(Some(value))
}

/// Snapshot the settings and every game's state. Fails, writing nothing,
/// when one of them can't be read.
pub fn snapshot(paths: &AppPaths) -> Result<StateBackup> {
    let settings = match checked::<Settings>(&paths.settings())? {
        Some(v) => v,
        None => serde_json::to_value(Settings::default())?,
    };
    let mut games = BTreeMap::new();
    for game in games_with_state(paths) {
        let Some(state) = checked::<GameState>(&paths.game_state(&game))? else { continue };
        // The download list is a convenience: a broken one is left out.
        let downloads = checked::<DownloadIndex>(&paths.downloads_index(&game)).ok().flatten();
        games.insert(game, GameBackup { state, downloads });
    }
    Ok(StateBackup { created: Utc::now(), app_version: env!("CARGO_PKG_VERSION").to_string(), settings, games })
}

/// Write the `kind` backup (upstream `createFullStateBackup`).
pub fn create(paths: &AppPaths, kind: BackupKind) -> Result<PathBuf> {
    let backup = snapshot(paths).context("Failed to create state backup")?;
    let path = backup_path(paths, kind);
    write_json_private(&path, &backup)?;
    tracing::info!(kind = kind.file_stem(), games = backup.games.len(), "state backup created");
    Ok(path)
}

/// Read and check a backup file (upstream `importBackup`'s "The state backup
/// file is invalid").
pub fn read(path: &Path) -> Result<StateBackup> {
    let backup: StateBackup = read_json(path)
        .map_err(|e| anyhow!("The state backup file is invalid: {e:#}"))?
        .ok_or_else(|| anyhow!("There is no backup at {}", path.display()))?;
    serde_json::from_value::<Settings>(backup.settings.clone()).map_err(|e| anyhow!("The state backup file is invalid: settings: {e}"))?;
    for (game, g) in &backup.games {
        serde_json::from_value::<GameState>(g.state.clone()).map_err(|e| anyhow!("The state backup file is invalid: {game}: {e}"))?;
    }
    Ok(backup)
}

/// The backups there are, newest first.
pub fn list(paths: &AppPaths) -> Vec<BackupInfo> {
    let mut out: Vec<BackupInfo> = BackupKind::ALL
        .into_iter()
        .filter_map(|kind| {
            let path = backup_path(paths, kind);
            let b: StateBackup = read_json(&path).ok().flatten()?;
            Some(BackupInfo { kind, path, created: b.created, games: b.games.keys().cloned().collect() })
        })
        .collect();
    out.sort_by_key(|b| std::cmp::Reverse(b.created));
    out
}

/// Put `backup` in place of the current settings and game states. The
/// replaced files are copied to `state_backups_full/before_restore` first.
/// `keep_locations`: the current settings are good, so their staging
/// folders, download folder and deployment methods stay.
pub fn restore(paths: &AppPaths, backup: &StateBackup, keep_locations: bool) -> Result<()> {
    let keep = backup_dir(paths).join("before_restore");
    let _ = fs::remove_dir_all(&keep);
    fs::create_dir_all(&keep)?;
    let save_copy = |from: &Path, name: &str| {
        if from.is_file() {
            let _ = fs::copy(from, keep.join(name));
        }
    };
    save_copy(&paths.settings(), "settings.json");
    for game in backup.games.keys() {
        save_copy(&paths.game_state(game), &format!("{game}.state.json"));
        save_copy(&paths.downloads_index(game), &format!("{game}.downloads.json"));
    }

    let mut settings: Settings = serde_json::from_value(backup.settings.clone())?;
    // Where things are on disk now wins over where they were then.
    if keep_locations && let Ok(Some(current)) = read_json::<Settings>(&paths.settings()) {
        settings.staging_folders = current.staging_folders;
        settings.download_folder = current.download_folder;
        settings.deploy_methods = current.deploy_methods;
    }
    let mut merged = backup.settings.clone();
    if let (Some(obj), Value::Object(kept)) = (merged.as_object_mut(), serde_json::to_value(&settings)?) {
        for k in ["staging_folders", "download_folder", "deploy_methods"] {
            if let Some(v) = kept.get(k) {
                obj.insert(k.to_string(), v.clone());
            }
        }
    }
    write_json_private(&paths.settings(), &merged)?;
    // The download folder of the restored settings decides where the lists go.
    crate::storage::apply_settings(paths, &settings);
    for (game, g) in &backup.games {
        write_json_atomic(&paths.game_state(game), &g.state)?;
        if let Some(d) = &g.downloads {
            write_json_atomic(&paths.downloads_index(game), d)?;
        }
        let _ = fs::remove_file(paths.game_state(game).with_extension("json.corrupt"));
    }
    tracing::info!(created = %backup.created, games = backup.games.len(), "state backup restored");
    Ok(())
}

/// Without a backup: a state for `game` made from what is on disk (upstream
/// `refreshMods`, which adds every folder in the staging folder as a mod, and
/// "Reset to last deployment", which enables what the last deployment
/// deployed). Mods keep their folder names; collections, rules and versions
/// are lost. Mods deployed last time come back enabled, so the next deploy
/// leaves the game folder as it is.
pub fn rebuild_from_staging(
    game: &dyn crate::games::GameSupport,
    game_dir: Option<&Path>,
    staging: &Path,
    manifest: Option<&crate::deploy::Manifest>,
) -> Result<GameState> {
    let rd = fs::read_dir(staging).with_context(|| format!("reading {}", staging.display()))?;
    let mut state = GameState::default();
    for e in rd.flatten() {
        if !e.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let id = e.file_name().to_string_lossy().to_string();
        // Collection folders hold the collection's own files, not a mod.
        if e.path().join("collection.json").is_file() {
            continue;
        }
        let deployed: Vec<&PathBuf> = manifest
            .map(|m| m.files.iter().filter(|(_, f)| f.mod_id == id).map(|(t, _)| t).collect())
            .unwrap_or_default();
        let mod_type = match (game_dir, deployed.first()) {
            (Some(dir), Some(target)) => mod_type_of(game, dir, target),
            _ => String::new(),
        };
        let mut m: crate::state::ModEntry = serde_json::from_value(serde_json::json!({
            "id": id, "name": id, "enabled": !deployed.is_empty(), "installed_at": Utc::now(),
        }))?;
        m.mod_type = mod_type;
        m.installer = "rebuilt".into();
        state.mods.insert(id, m);
    }
    state.ensure_profiles();
    Ok(state)
}

/// The mod type whose deployment root holds `target` (the deepest one).
fn mod_type_of(game: &dyn crate::games::GameSupport, game_dir: &Path, target: &Path) -> String {
    let mut best: Option<(usize, String)> = None;
    for t in game.mod_types() {
        let root = (t.target)(game_dir);
        if target.starts_with(&root) {
            let depth = root.components().count();
            if best.as_ref().is_none_or(|(d, _)| depth > *d) {
                best = Some((depth, t.id.to_string()));
            }
        }
    }
    let default_root = crate::games::mod_root(game, game_dir);
    match best {
        Some((depth, id)) if depth > default_root.components().count() || !target.starts_with(&default_root) => id,
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::ModEntry;

    fn setup() -> (tempfile::TempDir, AppPaths) {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths { root: dir.path().to_path_buf() };
        (dir, paths)
    }

    fn state_with(mods: &[&str]) -> GameState {
        let mut s = GameState::default();
        for m in mods {
            s.mods.insert(m.to_string(), ModEntry::new_for_test(m));
        }
        s.ensure_profiles();
        s
    }

    #[test]
    fn backups_rotate_by_kind_and_restore() {
        let (_d, paths) = setup();
        let mut settings = Settings { active_game: Some("skyrimse".into()), ..Default::default() };
        settings.save(&paths).unwrap();
        state_with(&["a", "b"]).save(&paths, "skyrimse").unwrap();
        state_with(&["c"]).save(&paths, "cyberpunk2077").unwrap();

        let first = create(&paths, BackupKind::Hourly).unwrap();
        assert!(first.ends_with("state_backups_full/hourly.json") || first.ends_with(r"state_backups_full\hourly.json"));
        create(&paths, BackupKind::Manual).unwrap();
        // The next hourly backup replaces the last one: one file per kind.
        state_with(&["a", "b", "new"]).save(&paths, "skyrimse").unwrap();
        create(&paths, BackupKind::Hourly).unwrap();
        let listed = list(&paths);
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].kind, BackupKind::Hourly, "newest first");
        assert_eq!(listed[0].games, ["cyberpunk2077", "skyrimse"]);
        assert_eq!(read(&first).unwrap().games["skyrimse"].state["mods"].as_object().unwrap().len(), 3);

        // Things go wrong: a mod removed, settings changed, staging moved since.
        state_with(&["a"]).save(&paths, "skyrimse").unwrap();
        settings.plugins_auto_sort = false;
        settings.staging_folders.insert("skyrimse".into(), "D:\\mods\\{game}".into());
        settings.save(&paths).unwrap();

        let manual = read(&backup_path(&paths, BackupKind::Manual)).unwrap();
        restore(&paths, &manual, true).unwrap();
        let s = GameState::try_load(&paths, "skyrimse").unwrap();
        assert_eq!(s.mods.keys().collect::<Vec<_>>(), ["a", "b"]);
        let restored = Settings::try_load(&paths).unwrap();
        assert!(restored.plugins_auto_sort, "settings come back");
        assert_eq!(restored.staging_folders["skyrimse"], "D:\\mods\\{game}", "but the staging folder stays where it is now");
        // What was replaced is kept.
        let kept = backup_dir(&paths).join("before_restore");
        assert!(kept.join("skyrimse.state.json").is_file());
        assert!(kept.join("settings.json").is_file());
    }

    /// They hold the settings, and those may hold secrets.
    #[cfg(unix)]
    #[test]
    fn backups_are_the_users_only() {
        use crate::fsops::mode_of;
        let (_d, paths) = setup();
        Settings::default().save(&paths).unwrap();
        let path = create(&paths, BackupKind::Manual).unwrap();
        assert_eq!(mode_of(&path), 0o600);
        restore(&paths, &read(&path).unwrap(), true).unwrap();
        assert_eq!(mode_of(&paths.settings()), 0o600);
        assert_eq!(mode_of(&backup_dir(&paths).join("before_restore/settings.json")), 0o600);
    }

    #[test]
    fn a_broken_state_never_replaces_a_backup() {
        let (_d, paths) = setup();
        state_with(&["a"]).save(&paths, "skyrimse").unwrap();
        create(&paths, BackupKind::Hourly).unwrap();
        fs::write(paths.game_state("skyrimse"), b"{\"mods\": {\"a\": tru").unwrap();
        assert!(create(&paths, BackupKind::Hourly).is_err());
        let b = read(&backup_path(&paths, BackupKind::Hourly)).unwrap();
        assert!(b.games["skyrimse"].state["mods"]["a"].is_object(), "the good backup is still there");
        // And it repairs the broken file.
        restore(&paths, &b, true).unwrap();
        assert_eq!(GameState::try_load(&paths, "skyrimse").unwrap().mods.len(), 1);
    }

    #[test]
    fn invalid_backups_are_refused() {
        let (_d, paths) = setup();
        let p = paths.root.join("bad.json");
        fs::write(&p, b"not json").unwrap();
        assert!(read(&p).unwrap_err().to_string().contains("invalid"));
        fs::write(&p, serde_json::to_vec(&serde_json::json!({
            "created": Utc::now(), "settings": {}, "games": { "g": { "state": { "mods": { "x": { "id": 1 } } } } }
        })).unwrap()).unwrap();
        assert!(read(&p).unwrap_err().to_string().contains("invalid"));
    }

    #[test]
    fn rebuilding_keeps_deployed_mods_enabled() {
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path().join("mods");
        let game_dir = dir.path().join("game");
        for m in ["deployed", "idle", "a collection"] {
            fs::create_dir_all(staging.join(m)).unwrap();
        }
        fs::write(staging.join("a collection/collection.json"), "{}").unwrap();
        let mut manifest = crate::deploy::Manifest::default();
        manifest.files.insert(
            game_dir.join("Data/x.esp"),
            crate::deploy::ManifestFile { mod_id: "deployed".into(), source: staging.join("deployed/x.esp"), size: 1, mtime: None, file_id: None },
        );
        let game = crate::games::skyrimse::SkyrimSE;
        let s = rebuild_from_staging(&game, Some(&game_dir), &staging, Some(&manifest)).unwrap();
        assert_eq!(s.mods.keys().collect::<Vec<_>>(), ["deployed", "idle"]);
        assert!(s.mods["deployed"].enabled);
        assert!(!s.mods["idle"].enabled);
        assert_eq!(s.mods["deployed"].mod_type, "");
        assert_eq!(s.enabled_in(&s.active_profile).len(), 1);
    }
}
