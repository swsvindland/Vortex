//! "Create support bundle": one zip with what a bug report needs.
//!
//! Upstream's Feedback page (`extensions/feedback`) attaches the log files,
//! "Vortex Settings" (`dumpStateToFile("settings")`, "not including
//! confidential data like usernames and passwords") and "Vortex State"
//! (`dumpStateToFile("persistent")`) to a report it sends. Vortex RS sends
//! nothing: the bundle is written to the data folder for the user to attach
//! wherever they report the problem.
//!
//! In it: `system.txt`, the logs and crash reports, `settings.json` without
//! secrets, and per game a summary of the state (mods, profiles, collections,
//! deployment). Never in it: `credentials.json`, the API key (also scrubbed
//! from the logs), download keys from nxm links, tool environment values.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde_json::{Map, Value, json};

use crate::state::{AppPaths, Credentials, DownloadIndex, GameState};

/// Logs larger than this keep only their end.
const MAX_LOG_BYTES: usize = 16 << 20;
/// The newest crash reports included.
const MAX_CRASH_REPORTS: usize = 10;
const REDACTED: &str = "<redacted>";

/// Write a bundle into `<data>/support` and return its path. `extra` lines
/// go into `system.txt` (the app adds what only it knows).
pub fn create_bundle(paths: &AppPaths, extra: &[(String, String)]) -> Result<PathBuf> {
    let dir = paths.support();
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let name = format!("vortex-rs-support-{}.zip", chrono::Local::now().format("%Y%m%d-%H%M%S"));
    let path = dir.join(&name);
    let part = dir.join(format!("{name}.part"));
    let result = write_bundle(paths, extra, &part);
    if let Err(e) = result {
        let _ = std::fs::remove_file(&part);
        return Err(e);
    }
    std::fs::rename(&part, &path).with_context(|| format!("saving {}", path.display()))?;
    Ok(path)
}

fn write_bundle(paths: &AppPaths, extra: &[(String, String)], out: &Path) -> Result<()> {
    let secrets = Secrets::load(paths);
    let file = std::fs::File::create(out).with_context(|| format!("creating {}", out.display()))?;
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let mut add = |name: &str, bytes: &[u8]| -> Result<()> {
        zip.start_file(name, options)?;
        zip.write_all(bytes)?;
        Ok(())
    };

    add("README.txt", README.as_bytes())?;
    add("system.txt", system_info(paths, extra).as_bytes())?;

    let logs = paths.log_dir();
    for name in ["vortex-rs.log", "vortex-rs.previous.log", "vortex-cli.log"] {
        if let Some(text) = read_tail(&logs.join(name)) {
            add(&format!("logs/{name}"), secrets.scrub(&text).as_bytes())?;
        }
    }
    for report in crate::crash::list(&logs).into_iter().take(MAX_CRASH_REPORTS) {
        if let (Some(text), Some(file)) = (read_tail(&report), report.file_name()) {
            add(&format!("logs/{}", file.to_string_lossy()), secrets.scrub(&text).as_bytes())?;
        }
    }

    let settings = match crate::fsops::read_json::<Value>(&paths.settings()) {
        Ok(Some(v)) => redact_settings(v),
        Ok(None) => json!({ "note": "no settings.json yet" }),
        Err(e) => json!({ "error": format!("{e:#}") }),
    };
    add("settings.json", secrets.scrub(&serde_json::to_string_pretty(&settings)?).as_bytes())?;

    for game in games_with_state(paths) {
        let summary = summarize_game(paths, &game);
        add(&format!("state/{game}.json"), secrets.scrub(&serde_json::to_string_pretty(&summary)?).as_bytes())?;
    }
    zip.finish()?;
    Ok(())
}

const README: &str = "Vortex RS support bundle

Attach this file to your bug report. Nothing was sent anywhere.

system.txt      version, Windows version, folders, the active game
logs/           the logs of this run and the previous one, and crash reports
settings.json   your settings, without secrets
state/          per game: installed mods, profiles, collections, deployment

Left out: your Nexus Mods API key and login (credentials.json), download keys
in nxm:// links, and the values of tool environment variables. Mod names, game
folders and other paths on this computer are included.
";

fn system_info(paths: &AppPaths, extra: &[(String, String)]) -> String {
    let settings = crate::fsops::read_json::<Value>(&paths.settings()).ok().flatten().unwrap_or(Value::Null);
    let mut lines = vec![
        ("Vortex RS".to_string(), crate::updater::CURRENT_VERSION.to_string()),
        ("Created".into(), chrono::Local::now().to_rfc3339()),
        ("OS".into(), crate::crash::os_description()),
        ("CPUs".into(), std::thread::available_parallelism().map(|n| n.get().to_string()).unwrap_or_default()),
        ("Program".into(), std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default()),
        (
            "Installed".into(),
            match crate::updater::install_dir() {
                Some(_) => "yes (with the installer)".into(),
                None => "no (portable or development build)".into(),
            },
        ),
        ("Data folder".into(), paths.root.display().to_string()),
        ("Active game".into(), settings.get("active_game").and_then(Value::as_str).unwrap_or("none").to_string()),
        ("Update channel".into(), settings.get("update_channel").and_then(Value::as_str).unwrap_or("stable").to_string()),
    ];
    lines.extend(extra.iter().cloned());
    let width = lines.iter().map(|(k, _)| k.len()).max().unwrap_or(0) + 2;
    lines.into_iter().map(|(k, v)| format!("{:<width$}{v}\n", format!("{k}:"))).collect()
}

/// The end of a text file, lossily decoded.
fn read_tail(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    let start = bytes.len().saturating_sub(MAX_LOG_BYTES);
    let text = String::from_utf8_lossy(&bytes[start..]).into_owned();
    Some(if start > 0 { format!("[… first {start} bytes left out …]\n{text}") } else { text })
}

/// What must never leave the computer.
struct Secrets {
    values: Vec<String>,
    patterns: Vec<(regex::Regex, &'static str)>,
}

impl Secrets {
    fn load(paths: &AppPaths) -> Self {
        let mut values = Vec::new();
        if let Some(key) = Credentials::load(paths).nexus_api_key.filter(|k| k.trim().len() >= 8) {
            values.push(key.trim().to_string());
        }
        // Anything else in credentials.json too, whatever its shape.
        if let Ok(Some(v)) = crate::fsops::read_json::<Value>(&paths.credentials()) {
            collect_strings(&v, &mut values);
        }
        values.retain(|v| v.len() >= 8);
        values.sort_by_key(|v| std::cmp::Reverse(v.len()));
        values.dedup();
        let patterns = vec![
            // nxm links and download URLs: key=…&expires=…&user_id=…
            (regex::Regex::new(r"(?i)([?&](?:key|expires|user_id)=)[^&\s\x22']+").unwrap(), "${1}<redacted>"),
            // A key as a header or JSON field: apikey: …, "apikey":"…"
            (regex::Regex::new(r#"(?i)((?:api[_-]?key|authorization|token)["']?\s*[:=]\s*["']?)(?:Bearer\s+)?[A-Za-z0-9+/=._-]{8,}"#).unwrap(), "${1}<redacted>"),
        ];
        Self { values, patterns }
    }

    fn scrub(&self, text: &str) -> String {
        let mut out = text.to_string();
        for v in &self.values {
            out = out.replace(v.as_str(), REDACTED);
        }
        for (re, with) in &self.patterns {
            out = re.replace_all(&out, *with).into_owned();
        }
        out
    }
}

fn collect_strings(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::String(s) => out.push(s.trim().to_string()),
        Value::Array(a) => a.iter().for_each(|v| collect_strings(v, out)),
        Value::Object(o) => o.values().for_each(|v| collect_strings(v, out)),
        _ => {}
    }
}

/// Settings minus anything secret-looking, and tool environment values
/// (they often hold tokens).
fn redact_settings(mut v: Value) -> Value {
    fn walk(v: &mut Value, parent: &str) {
        match v {
            Value::Object(map) => {
                for (k, child) in map.iter_mut() {
                    let key = k.to_ascii_lowercase();
                    let secret = ["apikey", "api_key", "token", "secret", "password", "credential", "oauth"].iter().any(|s| key.contains(s));
                    if secret || parent == "environment" {
                        if !child.is_null() {
                            *child = Value::String(REDACTED.into());
                        }
                    } else {
                        walk(child, &key);
                    }
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|c| walk(c, parent)),
            _ => {}
        }
    }
    walk(&mut v, "");
    v
}

/// Games that have state in the data folder.
fn games_with_state(paths: &AppPaths) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(&paths.root) else { return Vec::new() };
    let mut games: Vec<String> = entries
        .flatten()
        .filter(|e| e.path().join("state.json").is_file())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    games.sort();
    games
}

/// The parts of a game's state that explain a problem, read without
/// changing anything (no `.corrupt` copies, no profile set-up).
fn summarize_game(paths: &AppPaths, game: &str) -> Value {
    let state = match crate::fsops::read_json::<GameState>(&paths.game_state(game)) {
        Ok(Some(s)) => s,
        Ok(None) => return json!({ "game": game, "note": "no state" }),
        Err(e) => return json!({ "game": game, "error": format!("state.json could not be read: {e:#}") }),
    };
    let mods: Vec<Value> = state
        .mods
        .values()
        .map(|m| {
            json!({
                "id": m.id,
                "name": m.name,
                "version": m.version,
                "type": m.mod_type,
                "enabled": m.enabled,
                "installer": m.installer,
                "installed_at": m.installed_at,
                "archive": m.archive_name,
                "nexus": m.nexus.as_ref().map(|n| json!({ "domain": n.domain, "mod_id": n.mod_id, "file_id": n.file_id })),
                "collection": m.collection,
                "rules": m.rules.len(),
                "file_overrides": m.file_overrides.len(),
            })
        })
        .collect();
    let profiles: Vec<Value> = state
        .profiles
        .values()
        .map(|p| {
            json!({
                "id": p.id,
                "name": p.name,
                "active": p.id == state.active_profile,
                "enabled_mods": state.enabled_in(&p.id).len(),
                "collection": p.collection,
                "local_game_settings": p.local_game_settings,
                "local_saves": p.local_saves,
                "last_activated": p.last_activated,
            })
        })
        .collect();
    let collections: Vec<Value> = state
        .collections
        .values()
        .map(|c| {
            json!({
                "slug": c.slug,
                "name": c.name,
                "revision": c.revision,
                "installed_at": c.installed_at,
                "completed_at": c.completed_at,
                "required": c.required,
                "optional": c.optional,
                "failed": c.failed,
                "skip_plugin_rules": c.skip_plugin_rules,
            })
        })
        .collect();
    let deployment = match crate::fsops::read_json::<Value>(&paths.deployment_manifest(game)) {
        Ok(Some(m)) => {
            let count = |k: &str| m.get(k).map(|v| v.as_object().map_or_else(|| v.as_array().map_or(0, Vec::len), Map::len)).unwrap_or(0);
            json!({
                "game_dir": m.get("game_dir"),
                "deployed_at": m.get("deployed_at"),
                "files": count("files"),
                "backups": count("backups"),
                "created_dirs": count("created_dirs"),
            })
        }
        Ok(None) => json!("never deployed"),
        Err(e) => json!({ "error": format!("{e:#}") }),
    };
    let downloads = DownloadIndex::load(paths, game).files.len();
    json!({
        "game": game,
        "active_profile": state.active_profile,
        "mods_installed": state.mods.len(),
        "mods_enabled": state.mods.values().filter(|m| m.enabled).count(),
        "downloads": downloads,
        "deployment": deployment,
        "profiles": profiles,
        "collections": collections,
        "mods": mods,
    })
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;

    use super::*;
    use crate::state::{ModEntry, NexusRef};

    const KEY: &str = "Zm9vYmFyLXNlY3JldC1hcGkta2V5LTEyMzQ1Ng==";

    fn data_folder() -> (tempfile::TempDir, AppPaths) {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths { root: dir.path().to_path_buf() };
        std::fs::write(paths.credentials(), format!("{{\"nexus_api_key\":\"{KEY}\"}}")).unwrap();
        std::fs::write(
            paths.settings(),
            r#"{"active_game":"skyrimse","game_paths":{"skyrimse":"D:\\Games\\Skyrim"},"update_channel":"beta",
               "tools":{"skyrimse":{"tools":{"x":{"environment":{"GH_TOKEN":"ghp_abcdefghijklmnop","PATH_EXTRA":"C:\\x"}}}}},
               "some_oauth_thing":{"refresh":"abc"}}"#,
        )
        .unwrap();
        std::fs::create_dir_all(paths.log_dir()).unwrap();
        std::fs::write(
            paths.log_dir().join("vortex-rs.log"),
            format!(
                "INFO starting\nINFO nxm link nxm://skyrimspecialedition/mods/1/files/2?key=AbCdEf123456&expires=1797712817&user_id=42\nDEBUG apikey: {KEY}\nINFO header {{\"apikey\":\"{KEY}\"}}\nINFO done\n"
            ),
        )
        .unwrap();
        crate::crash::write_report(
            &paths.log_dir(),
            &crate::crash::PanicReport {
                program: "vortex-rs".into(),
                version: "0.1.0".into(),
                os: "Windows".into(),
                time: chrono::Utc::now(),
                thread: "main".into(),
                message: "boom".into(),
                location: None,
                backtrace: String::new(),
            },
        )
        .unwrap();
        let mut state = GameState::default();
        let mut m = ModEntry::new_for_test("skse");
        m.name = "SKSE64".into();
        m.nexus = Some(NexusRef { domain: "skyrimspecialedition".into(), mod_id: 30379, file_id: 1 });
        state.mods.insert(m.id.clone(), m);
        state.ensure_profiles();
        state.save(&paths, "skyrimse").unwrap();
        (dir, paths)
    }

    fn read_zip(path: &Path) -> std::collections::BTreeMap<String, String> {
        let mut zip = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
        (0..zip.len())
            .map(|i| {
                let mut f = zip.by_index(i).unwrap();
                let mut s = String::new();
                f.read_to_string(&mut s).unwrap();
                (f.name().unwrap().to_string(), s)
            })
            .collect()
    }

    #[test]
    fn bundles_logs_settings_and_state_without_secrets() {
        let (_dir, paths) = data_folder();
        let path = create_bundle(&paths, &[("Window".into(), "1360x860".into())]).unwrap();
        assert!(path.starts_with(paths.support()));
        assert!(path.file_name().unwrap().to_string_lossy().starts_with("vortex-rs-support-"));
        let files = read_zip(&path);
        let names: Vec<&str> = files.keys().map(String::as_str).collect();
        assert!(names.contains(&"README.txt"));
        assert!(names.contains(&"system.txt"));
        assert!(names.contains(&"logs/vortex-rs.log"));
        assert!(names.contains(&"settings.json"));
        assert!(names.contains(&"state/skyrimse.json"));
        assert!(names.iter().any(|n| n.starts_with("logs/crash-")), "{names:?}");
        assert!(!names.iter().any(|n| n.contains("credentials")));

        for (name, text) in &files {
            assert!(!text.contains(KEY), "{name} leaks the API key");
            assert!(!text.contains("AbCdEf123456"), "{name} leaks a download key");
            assert!(!text.contains("ghp_abcdefghijklmnop"), "{name} leaks a tool environment value");
        }
        let log = &files["logs/vortex-rs.log"];
        assert!(log.contains("?key=<redacted>&expires=<redacted>&user_id=<redacted>"), "{log}");
        assert!(log.contains("INFO done"));

        let settings: Value = serde_json::from_str(&files["settings.json"]).unwrap();
        assert_eq!(settings["active_game"], "skyrimse");
        assert_eq!(settings["tools"]["skyrimse"]["tools"]["x"]["environment"]["GH_TOKEN"], REDACTED);
        assert_eq!(settings["some_oauth_thing"], REDACTED);

        let state: Value = serde_json::from_str(&files["state/skyrimse.json"]).unwrap();
        assert_eq!(state["mods_installed"], 1);
        assert_eq!(state["mods"][0]["name"], "SKSE64");
        assert_eq!(state["mods"][0]["nexus"]["mod_id"], 30379);
        assert_eq!(state["profiles"][0]["enabled_mods"], 1);
        assert_eq!(state["deployment"], "never deployed");

        let system = &files["system.txt"];
        assert!(system.contains(&format!("Vortex RS:      {}", crate::updater::CURRENT_VERSION)), "{system}");
        assert!(system.contains("Active game:    skyrimse"), "{system}");
        assert!(system.contains("Update channel: beta"), "{system}");
        assert!(system.contains("Window:         1360x860"), "{system}");
        // Nothing half-written left next to it.
        assert_eq!(std::fs::read_dir(paths.support()).unwrap().count(), 1);
    }

    #[test]
    fn an_empty_data_folder_still_makes_a_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths { root: dir.path().to_path_buf() };
        let files = read_zip(&create_bundle(&paths, &[]).unwrap());
        assert!(files.contains_key("system.txt"));
        assert!(files["settings.json"].contains("no settings.json yet"));
    }

    #[test]
    fn a_broken_state_file_is_reported_not_repaired() {
        let (_dir, paths) = data_folder();
        std::fs::create_dir_all(paths.game_root("cyberpunk2077")).unwrap();
        std::fs::write(paths.game_state("cyberpunk2077"), "{ not json").unwrap();
        let files = read_zip(&create_bundle(&paths, &[]).unwrap());
        assert!(files["state/cyberpunk2077.json"].contains("could not be read"));
        assert!(!paths.game_root("cyberpunk2077").join("state.json.corrupt").exists());
    }
}
