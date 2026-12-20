//! Script extender plugin errors (upstream `script-extender-error-check`):
//! when a game is activated and when the game and the tools started from
//! here have all stopped, the script extender's log is read; plugins it
//! couldn't load are reported ("Script extender plugin errors detected"),
//! with the mod each plugin comes from. "More" lists them, "Ignore" there
//! hides them until the game writes the log again.
//!
//! Only logs written since the game was last started from here count (or,
//! before that, any: upstream's launch time starts at 0).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use chrono::{DateTime, Utc};
use parking_lot::Mutex;

use crate::engine::{Engine, Level, NoteAction, NoteCommand};
use crate::notifications::Note;
use crate::question::Question;

/// The notification's id.
pub const NOTE_ID: &str = "script-extender-errors";

/// A button of the notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtenderAction {
    More,
    Dismiss,
}

/// A plugin the script extender didn't load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtenderError {
    pub dll: String,
    pub message: String,
    /// The mod the dll comes from, by name; `None`: not installed with Vortex RS.
    pub mod_name: Option<String>,
}

/// A log with errors.
#[derive(Debug, Clone)]
pub struct ErrorLog {
    pub path: PathBuf,
    pub time: DateTime<Utc>,
    pub errors: Vec<ExtenderError>,
}

#[derive(Default)]
pub(crate) struct ExtenderState {
    /// When the game or a tool was started from here, in seconds since 1970;
    /// older logs don't count.
    launch_time: AtomicI64,
    /// What the notice reports.
    logs: Mutex<Vec<ErrorLog>>,
}

/// Lines that say a plugin wasn't loaded (upstream `loadStatusMessages`).
const LOAD_STATUS_MESSAGES: &[&str] = &[
    "reported as incompatible during query",
    "reported as incompatible during load",
    "disabled, fatal error occurred while loading plugin",
    "disabled, no name specified",
    "disabled, fatal error occurred while checking plugin compatibility",
    "disabled, fatal error occurred while querying plugin",
];

fn message_from_code(code: &str) -> String {
    match code {
        "126" => "dependent dll not found (code 126)".into(),
        "193" => "not a valid dll (code 193)".into(),
        _ => format!("error code {code}"),
    }
}

fn base_name(path: &str) -> String {
    path.rsplit(['\\', '/']).next().unwrap_or(path).to_string()
}

/// The dll's path in `…plugin X:\….dll (…`: the last such "plugin ", as
/// upstream's greedy `/.*plugin (.:.*\.dll) \(.*/`.
fn plugin_path(line: &str) -> Option<&str> {
    let mut found = None;
    let mut from = 0;
    while let Some(i) = line[from..].find("plugin ") {
        let start = from + i + "plugin ".len();
        if line.as_bytes().get(start + 1) == Some(&b':')
            && let Some(end) = line[start..].rfind(".dll (")
        {
            found = Some(&line[start..start + end + ".dll".len()]);
        }
        from = start;
    }
    found
}

/// The plugins a log reports as not loaded (upstream `parseSELog`).
pub fn parse_log(text: &str) -> Vec<ExtenderError> {
    let mut out = Vec::new();
    for line in text.split('\n') {
        let line = line.trim_end_matches('\r');
        if let Some(message) = LOAD_STATUS_MESSAGES.iter().find(|m| line.contains(*m)) {
            // `plugin E:\…\Data\SKSE\Plugins\\Fuz Ro D'oh.dll (00000001 Fuz Ro D'oh 010513CC) reported as incompatible during query`
            match plugin_path(line) {
                Some(p) => out.push(ExtenderError { dll: base_name(p), message: message.to_string(), mod_name: None }),
                None => tracing::warn!("failed to parse script extender output: {line}"),
            }
        } else if let Some(i) = line.find("couldn't load plugin ")
            && let rest = &line[i + "couldn't load plugin ".len()..]
            && let Some(j) = rest.rfind(" (Error ")
            && let Some(code) = rest[j + " (Error ".len()..].strip_suffix(')')
            && code.chars().all(|c| c.is_ascii_digit())
        {
            out.push(ExtenderError { dll: base_name(&rest[..j]), message: message_from_code(code), mod_name: None });
        }
    }
    out
}

/// The script extender's logs for a game (upstream `compatibleGames`).
/// `my_games` is the game's own folder in My Games.
pub fn log_paths(game_id: &str, game_dir: &Path, my_games_root: Option<&Path>, my_games: Option<&Path>) -> Vec<PathBuf> {
    let in_my_games = |rel: &[&str]| -> Vec<PathBuf> {
        match my_games {
            Some(dir) => vec![rel.iter().fold(dir.to_path_buf(), |p, s| p.join(s))],
            None => Vec::new(),
        }
    };
    match game_id {
        // Upstream reads Skyrim's folder for Enderal too.
        "skyrim" | "enderal" => my_games_root.map(|r| vec![r.join("Skyrim").join("SKSE").join("skse.log")]).unwrap_or_default(),
        "skyrimse" => in_my_games(&["SKSE", "skse64.log"]),
        "skyrimvr" => in_my_games(&["SKSE", "sksevr.log"]),
        "fallout4" => in_my_games(&["F4SE", "f4se.log"]),
        "oblivion" => vec![game_dir.join("obse.log"), game_dir.join("obse_editor.log")],
        "falloutnv" => vec![game_dir.join("nvse.log"), game_dir.join("nvse_editor.log")],
        "fallout3" => vec![game_dir.join("fose.log"), game_dir.join("fose_editor.log")],
        _ => Vec::new(),
    }
}

/// The logs written after `since` (seconds since 1970) with errors.
pub fn read_logs(paths: &[PathBuf], since: i64) -> Vec<ErrorLog> {
    let mut out = Vec::new();
    for path in paths {
        let Ok(md) = std::fs::metadata(path) else { continue };
        let Ok(modified) = md.modified() else { continue };
        let time: DateTime<Utc> = modified.into();
        if time.timestamp() <= since {
            tracing::debug!("script extender log not updated this session: {}", path.display());
            continue;
        }
        match std::fs::read(path) {
            Ok(bytes) => {
                let errors = parse_log(&String::from_utf8_lossy(&bytes));
                if !errors.is_empty() {
                    out.push(ErrorLog { path: path.clone(), time, errors });
                }
            }
            Err(e) => tracing::warn!("Failed to check for script extender errors: {e}"),
        }
    }
    out
}

/// "x minutes ago" (upstream `relativeTime`).
fn relative_time(t: DateTime<Utc>) -> String {
    let s = Utc::now().signed_duration_since(t).num_seconds().max(0);
    let plural = |n: i64, unit: &str| format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" });
    match s {
        0..=59 => "just now".into(),
        60..=3599 => plural(s / 60, "minute"),
        3600..=86_399 => plural(s / 3600, "hour"),
        _ => plural(s / 86_400, "day"),
    }
}

/// The text of "More" (upstream's dialog, as plain text).
pub fn describe(logs: &[ErrorLog]) -> String {
    let mut text = String::from(
        "Last time you ran the game or Creation kit, one or more script extender plugins failed to load; this is according to:",
    );
    for log in logs {
        let dir = log.path.parent().map(|d| d.display().to_string()).unwrap_or_default();
        let name = log.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        text.push_str(&format!("\n{dir}{}{name}\nReported {}.", std::path::MAIN_SEPARATOR, relative_time(log.time)));
    }
    text.push_str(
        "\n\nThis normally happens when you try to load mods which are not compatible with the installed version of the \
         script extender.\nTo fix this problem you can check for an update on the mod page of the failed plugin or \
         disable the mod until it is updated.\n\nError(s) reported:",
    );
    for e in logs.iter().flat_map(|l| &l.errors) {
        let m = e.mod_name.as_deref().unwrap_or("<manually installed>");
        text.push_str(&format!("\n- \"{}\" ({m}): {}", e.dll, e.message));
    }
    text
}

/// The mod (by name) a deployed dll comes from: a file `…\plugins\<dll>`
/// in the deployment (upstream looks in `skse\plugins` only).
fn mod_of(manifest: &crate::deploy::Manifest, mods: &std::collections::BTreeMap<String, crate::state::ModEntry>, dll: &str) -> Option<String> {
    manifest
        .files
        .iter()
        .find(|(target, _)| {
            target.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(dll))
                && target.parent().and_then(Path::file_name).is_some_and(|p| p.to_string_lossy().eq_ignore_ascii_case("plugins"))
        })
        .and_then(|(_, f)| mods.get(&f.mod_id))
        .map(|m| m.name.clone())
}

impl Engine {
    /// The game or a tool was started from here: older logs don't count.
    pub(crate) fn extender_launched(&self) {
        self.extender.launch_time.store(Utc::now().timestamp(), Ordering::Release);
    }

    /// Look for script extender errors (upstream `checkForErrors`).
    pub(crate) fn check_extender_errors(self: &Arc<Self>) {
        let this = self.clone();
        self.spawn(async move {
            let found = tokio::task::spawn_blocking({
                let this = this.clone();
                move || this.find_extender_errors()
            })
            .await
            .unwrap_or_default();
            this.mutate(|s| s.notifications.retain(|n| n.extra.key.as_deref() != Some(NOTE_ID)));
            *this.extender.logs.lock() = found.clone();
            if found.is_empty() {
                return Ok(());
            }
            let actions = vec![
                NoteAction { label: "More".into(), command: NoteCommand::ExtenderErrors(ExtenderAction::More) },
                NoteAction { label: "Dismiss".into(), command: NoteCommand::ExtenderErrors(ExtenderAction::Dismiss) },
            ];
            this.send_note(Note::new(Level::Warning, "Script extender plugin errors detected").id(NOTE_ID).no_dismiss().actions(actions));
            Ok(())
        });
    }

    fn find_extender_errors(&self) -> Vec<ErrorLog> {
        let (Some(game), Some(game_dir)) = (self.game(), self.game_dir()) else { return Vec::new() };
        let root = crate::game_settings::my_games_root(&game_dir);
        let my_games = self.local_settings(game.as_ref()).map(|(_, dir, _)| dir);
        let paths = log_paths(game.id(), &game_dir, Some(&root), my_games.as_deref());
        if paths.is_empty() {
            return Vec::new();
        }
        let mut logs = read_logs(&paths, self.extender.launch_time.load(Ordering::Acquire));
        if logs.is_empty() {
            return logs;
        }
        let manifest = match crate::deploy::read_manifest(&self.paths.deployment_manifest(game.id())) {
            Ok(m) => m.unwrap_or_default(),
            Err(e) => {
                tracing::info!("Failed to retrieve manifest information: {e:#}");
                return Vec::new();
            }
        };
        let mods = self.snapshot().game_state.mods.clone();
        for e in logs.iter_mut().flat_map(|l| l.errors.iter_mut()) {
            e.mod_name = mod_of(&manifest, &mods, &e.dll);
        }
        logs
    }

    pub(crate) fn run_extender_action(self: &Arc<Self>, action: ExtenderAction) {
        match action {
            ExtenderAction::Dismiss => self.mutate(|s| s.notifications.retain(|n| n.extra.key.as_deref() != Some(NOTE_ID))),
            ExtenderAction::More => {
                let logs = self.extender.logs.lock().clone();
                if logs.is_empty() {
                    return;
                }
                let this = self.clone();
                self.spawn(async move {
                    let q = Question::new("Script extender plugin errors", describe(&logs), &["Close", "Ignore"]);
                    if this.ask(q).await.is("Ignore") {
                        // Until the game writes the log again.
                        this.extender_launched();
                        this.extender.logs.lock().clear();
                        this.mutate(|s| s.notifications.retain(|n| n.extra.key.as_deref() != Some(NOTE_ID)));
                    }
                    Ok(())
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOG: &str = "SKSE64 runtime: initialize (version = 2.2.6 01061400 01DA2D2B6F2C4B30, os = 6.2 (9200))\r\n\
        plugin E:\\SteamLibrary\\steamapps\\common\\Skyrim Special Edition\\Data\\SKSE\\Plugins\\\\Fuz Ro D'oh.dll (00000001 Fuz Ro D'oh 010513CC) reported as incompatible during query\r\n\
        plugin C:\\Games\\SSE\\Data\\SKSE\\Plugins\\\\Good.dll (00000001 Good 00000001) loaded correctly\r\n\
        couldn't load plugin C:\\Games\\SSE\\Data\\SKSE\\Plugins\\\\Missing Dep.dll (Error 126)\r\n\
        couldn't load plugin C:\\Games\\SSE\\Data\\SKSE\\Plugins\\\\Odd.dll (Error 5)\r\n\
        plugin C:\\Games\\SSE\\Data\\SKSE\\Plugins\\\\Broken.dll (00000001 Broken 00000001) disabled, fatal error occurred while loading plugin\r\n";

    #[test]
    fn logs_are_parsed_like_upstream() {
        let errors = parse_log(LOG);
        let got: Vec<(&str, &str)> = errors.iter().map(|e| (e.dll.as_str(), e.message.as_str())).collect();
        assert_eq!(
            got,
            [
                ("Fuz Ro D'oh.dll", "reported as incompatible during query"),
                ("Missing Dep.dll", "dependent dll not found (code 126)"),
                ("Odd.dll", "error code 5"),
                ("Broken.dll", "disabled, fatal error occurred while loading plugin"),
            ]
        );
    }

    #[test]
    fn log_paths_by_game() {
        let game = Path::new("C:/Games/FNV");
        let root = Path::new("D:/Docs/My Games");
        let sse = root.join("Skyrim Special Edition GOG");
        assert_eq!(log_paths("skyrimse", game, Some(root), Some(&sse)), [sse.join("SKSE").join("skse64.log")]);
        assert_eq!(log_paths("enderal", game, Some(root), Some(&root.join("Enderal"))), [root.join("Skyrim").join("SKSE").join("skse.log")]);
        assert_eq!(log_paths("fallout4", game, Some(root), Some(&root.join("Fallout4"))), [root.join("Fallout4").join("F4SE").join("f4se.log")]);
        assert_eq!(log_paths("falloutnv", game, Some(root), None), [game.join("nvse.log"), game.join("nvse_editor.log")]);
        assert!(log_paths("cyberpunk2077", game, Some(root), None).is_empty());
    }

    #[test]
    fn only_new_logs_with_errors_count() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("skse64.log");
        let clean = dir.path().join("clean.log");
        std::fs::write(&log, LOG).unwrap();
        std::fs::write(&clean, "plugin C:\\x\\Good.dll (1) loaded correctly\n").unwrap();
        let paths = vec![log.clone(), clean, dir.path().join("missing.log")];
        let found = read_logs(&paths, 0);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, log);
        assert_eq!(found[0].errors.len(), 4);
        assert!(read_logs(&paths, Utc::now().timestamp() + 60).is_empty(), "written before the launch");
        let mut logs = found;
        logs[0].errors[0].mod_name = Some("Fuz Ro D'oh".into());
        let text = describe(&logs);
        assert!(text.starts_with("Last time you ran the game or Creation kit, one or more script extender plugins failed to load"));
        assert!(text.contains(&format!("{}{}skse64.log\nReported just now.", dir.path().display(), std::path::MAIN_SEPARATOR)));
        assert!(text.contains("\n- \"Fuz Ro D'oh.dll\" (Fuz Ro D'oh): reported as incompatible during query"));
        assert!(text.ends_with("\n- \"Broken.dll\" (<manually installed>): disabled, fatal error occurred while loading plugin"));
    }

    #[test]
    fn dlls_map_to_their_mods() {
        let mut manifest = crate::deploy::Manifest::default();
        let file = |mod_id: &str| crate::deploy::ManifestFile {
            mod_id: mod_id.into(),
            source: PathBuf::new(),
            size: 0,
            mtime: None,
            file_id: None,
        };
        manifest.files.insert(PathBuf::from("C:/G/Data/SKSE/Plugins/Fuz Ro D'oh.dll"), file("fuz"));
        manifest.files.insert(PathBuf::from("C:/G/Data/NVSE/plugins/jip.dll"), file("jip"));
        let mut mods = std::collections::BTreeMap::new();
        let mut m = crate::state::ModEntry::new_for_test("fuz");
        m.name = "Fuz Ro D'oh".into();
        mods.insert("fuz".to_string(), m);
        mods.insert("jip".to_string(), crate::state::ModEntry::new_for_test("jip"));
        assert_eq!(mod_of(&manifest, &mods, "fuz ro d'oh.dll").as_deref(), Some("Fuz Ro D'oh"));
        assert_eq!(mod_of(&manifest, &mods, "JIP.dll").as_deref(), Some("jip"));
        assert_eq!(mod_of(&manifest, &mods, "other.dll"), None);
    }
}
