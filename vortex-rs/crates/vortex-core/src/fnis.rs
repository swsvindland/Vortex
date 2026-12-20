//! FNIS integration (upstream `fnis-integration`), for Skyrim, Enderal,
//! Skyrim SE, Enderal SE and Skyrim VR:
//!
//! - "Run FNIS when applying changes (if necessary)" (Settings → Interface,
//!   and the dashboard's "FNIS Integration" item): after a deployment that
//!   changed the animation files (or when FNIS's output isn't there, or the
//!   profile's patches changed), FNIS for Users runs without its window
//!   (`InstantExecute=1`) and writes its output into the mod "FNIS Data
//!   (<profile>)" (`RedirectFiles=`), which is then deployed after the mods
//!   whose animations it handles.
//! - "Configure FNIS" (Mods page): which of FNIS's patches it applies, per
//!   profile.
//! - The check "fnis-integration": FNIS not installed, or older than 7.4.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use crate::deploy::{DeployMethod, Manifest};
use crate::engine::{Engine, Level};
use crate::games::GameSupport;
use crate::notifications::Note;
use crate::question::Question;
use crate::state::{ModEntry, ModRule, RuleKind};
use crate::test_runner::{Check, Event, Severity, TestResult};

/// The FNIS settings (upstream `settings.fnis`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FnisSettings {
    /// "Run FNIS when applying changes (if necessary)" (`autoRun`).
    pub auto_run: bool,
    /// The patches FNIS applies, by `<game>/<profile>` (`patches`).
    pub patches: BTreeMap<String, Vec<String>>,
    /// Profiles (`<game>/<profile>`) whose patches changed since FNIS ran (`needToRun`).
    pub need_to_run: BTreeSet<String>,
}

/// A game FNIS works with (upstream `gameSupport`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FnisGame {
    pub game_id: &'static str,
    pub nexus_section: &'static str,
    pub mod_id: u32,
    pub patch_list: &'static str,
}

pub const GAMES: &[FnisGame] = &[
    FnisGame { game_id: "skyrim", nexus_section: "skyrim", mod_id: 11811, patch_list: "PatchList.txt" },
    FnisGame { game_id: "enderal", nexus_section: "skyrim", mod_id: 11811, patch_list: "PatchList.txt" },
    FnisGame { game_id: "skyrimse", nexus_section: "skyrimspecialedition", mod_id: 3038, patch_list: "PatchListSE.txt" },
    FnisGame { game_id: "enderalspecialedition", nexus_section: "skyrimspecialedition", mod_id: 3038, patch_list: "PatchListSE.txt" },
    FnisGame { game_id: "skyrimvr", nexus_section: "skyrimspecialedition", mod_id: 3038, patch_list: "PatchListVR.txt" },
];

pub fn fnis_game(game_id: &str) -> Option<&'static FnisGame> {
    GAMES.iter().find(|g| g.game_id == game_id)
}

/// FNIS's page on Nexus Mods (upstream `nexusPageURL`).
pub fn nexus_page(game: &FnisGame) -> String {
    format!("https://www.nexusmods.com/{}/mods/{}", game.nexus_section, game.mod_id)
}

/// The key of a profile in [`FnisSettings`].
pub fn profile_key(game_id: &str, profile_id: &str) -> String {
    format!("{game_id}/{profile_id}")
}

/// The FNIS Data mod of a profile (upstream `fnisDataMod`).
pub fn data_mod_id(profile_name: &str) -> String {
    let clean: String = profile_name.chars().map(|c| if ":/\\*?\"<>|".contains(c) { '_' } else { c }).collect();
    format!("FNIS Data ({clean})")
}

const EXE_NAME: &str = "generatefnisforusers.exe";

/// The FNIS tool among the game's tools (upstream `fnisTool`: by its exe's name).
pub fn tool_path(s: &crate::engine::Snapshot) -> Option<PathBuf> {
    s.tools
        .iter()
        .filter_map(|t| t.path.clone())
        .find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(EXE_NAME)))
}

// ----- the check ---------------------------------------------------------------

pub const FNIS_CHECK: Check = Check { id: "fnis-integration", events: &[Event::GameActivated], run: check };

/// Upstream `checkFailedResult`.
pub fn failed_result(game: &FnisGame, outdated: bool) -> TestResult {
    let url = nexus_page(game);
    if outdated {
        TestResult::new(
            Severity::Warning,
            "FNIS outdated",
            format!(
                "You have configured Vortex RS to run FNIS automatically but the installed version of FNIS is too old and \
                 doesn't support being embedded. Please download and install at least version 7.4 from {url}."
            ),
        )
    } else {
        TestResult::new(
            Severity::Warning,
            "FNIS not installed",
            format!(
                "You have configured Vortex RS to run FNIS automatically but it's not installed for this game. For the \
                 automation to work, FNIS has to be installed and configured for the current game. You can download it from {url}."
            ),
        )
    }
}

/// The version supports being run from here (7.4 or newer).
pub fn version_ok(version: &str) -> bool {
    let mut parts = version.split('.').map(|s| s.trim().parse::<u32>().unwrap_or(0));
    let (major, minor) = (parts.next().unwrap_or(0), parts.next().unwrap_or(0));
    major > 7 || (major == 7 && minor >= 4)
}

fn check(engine: &Arc<Engine>) -> Result<Option<TestResult>> {
    let (auto_run, game, tool) = {
        let s = engine.snapshot();
        let game = s.game.as_ref().and_then(|g| fnis_game(&g.id));
        (s.settings.fnis.auto_run, game, tool_path(&s))
    };
    let Some(game) = game.filter(|_| auto_run) else { return Ok(None) };
    let Some(tool) = tool.filter(|p| p.is_file()) else { return Ok(Some(failed_result(game, false))) };
    match crate::games::exe_product_version(&tool) {
        None => Ok(Some(failed_result(game, false))),
        Some(v) if !version_ok(&v) => Ok(Some(failed_result(game, true))),
        Some(_) => Ok(None),
    }
}

// ----- patches ----------------------------------------------------------------

/// A patch FNIS offers (upstream `IFNISPatch`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Patch {
    pub id: String,
    pub description: String,
}

/// The patches in FNIS's patch list that can be chosen (upstream
/// `readFNISPatches`): not hidden, no bones. The first line is a header.
pub fn parse_patch_list(text: &str) -> Vec<Patch> {
    text.split('\n')
        .skip(1)
        .filter(|line| !line.starts_with('\'') && !line.trim().is_empty())
        .filter_map(|line| {
            let f: Vec<&str> = line.split('#').take(6).collect();
            let hidden = f.get(1).is_some_and(|v| *v == "1");
            let bones = f.get(2).and_then(|v| v.trim().parse::<i64>().ok());
            (!hidden && bones == Some(0)).then(|| Patch {
                id: f[0].to_string(),
                description: f.get(4).map(|d| d.trim_end_matches('\r').to_string()).unwrap_or_default(),
            })
        })
        .collect()
}

/// The patches of the game's FNIS; none when it has no list.
pub fn read_patches(tool: &Path, game: &FnisGame) -> Result<Vec<Patch>> {
    let path = tool.parent().unwrap_or(Path::new("")).join(game.patch_list);
    match std::fs::read(&path) {
        Ok(bytes) => Ok(parse_patch_list(&String::from_utf8_lossy(&bytes))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(anyhow!(e).context(format!("reading {}", path.display()))),
    }
}

// ----- running FNIS ---------------------------------------------------------------

/// What decides whether FNIS runs: the animation files deployed (upstream
/// `calcChecksum`'s expressions), relative to the data folder.
pub fn is_animation_file(rel: &str) -> bool {
    let l = rel.replace('/', "\\").to_lowercase();
    let name = l.rsplit('\\').next().unwrap_or(&l);
    let has_dir = l.contains('\\');
    (has_dir && name.starts_with("fnis_") && name.ends_with("_list.txt"))
        || (has_dir && name.starts_with("fnis") && name.ends_with("behavior.txt"))
        || (has_dir && name == "patchlist.txt")
        || (has_dir && name.starts_with("skeleton") && name.ends_with(".hkx"))
        || (l.contains("\\animations\\") && name.ends_with(".hkx"))
}

/// A checksum of the deployed animation files and the mods they come from
/// (FNIS Data's own files left out).
pub fn checksum(manifest: &Manifest, data: &Path, data_mod: &str) -> (String, BTreeSet<String>) {
    use md5::{Digest, Md5};
    let mut hasher = Md5::new();
    let mut mods = BTreeSet::new();
    for (target, f) in &manifest.files {
        if f.mod_id == data_mod {
            continue;
        }
        let Ok(rel) = target.strip_prefix(data) else { continue };
        let rel = rel.to_string_lossy();
        if !is_animation_file(&rel) {
            continue;
        }
        mods.insert(f.mod_id.clone());
        // A file that is gone (an uninstalled mod's) counts as empty.
        let sum = crate::archive::md5_file(target).unwrap_or_default();
        hasher.update(rel.to_lowercase().as_bytes());
        hasher.update([0]);
        hasher.update(sum.as_bytes());
        hasher.update([0]);
    }
    (hex::encode(hasher.finalize()), mods)
}

/// What a deployment needs to know to run FNIS after it.
#[derive(Debug, Clone)]
pub struct FnisRun {
    pub data_mod: String,
    pub profile_key: String,
    pub profile_name: String,
    /// The checksum before the deployment.
    pub before: String,
}

/// The FNIS Data mod's entry (upstream `createFNISMod`, `ensureFNISMod`).
pub fn data_mod_entry(id: &str, profile_name: &str, old: Option<&ModEntry>) -> ModEntry {
    let variant = data_mod_id(profile_name);
    let variant = variant.trim_start_matches("FNIS Data (").trim_end_matches(')').to_string();
    let mut attributes = old.map(|m| m.attributes.clone()).unwrap_or_default();
    for (k, v) in [
        ("name", serde_json::json!("FNIS Data")),
        ("logicalFileName", serde_json::json!("FNIS Data")),
        ("source", serde_json::json!("user-generated")),
        // Any id: it groups the profiles' FNIS Data mods (upstream's 42).
        ("modId", serde_json::json!(42)),
        ("version", serde_json::json!("1.0.0")),
        ("variant", serde_json::json!(variant)),
    ] {
        attributes.insert(k.into(), v);
    }
    ModEntry {
        version: Some("1.0.0".into()),
        enabled: old.is_some_and(|m| m.enabled),
        category: old.and_then(|m| m.category.clone()),
        file_overrides: old.map(|m| m.file_overrides.clone()).unwrap_or_default(),
        attributes,
        ..new_mod(id, "FNIS Data")
    }
}

/// A mod made here (FNIS Data, BSA redirection): disabled, of the default
/// type, installed now.
pub(crate) fn new_mod(id: &str, name: &str) -> ModEntry {
    ModEntry {
        id: id.to_string(),
        name: name.to_string(),
        version: None,
        mod_type: String::new(),
        enabled: false,
        installed_at: chrono::Utc::now(),
        archive_name: None,
        archive_md5: None,
        archive_size: None,
        nexus: None,
        collection: None,
        tag: None,
        author: None,
        category: None,
        installer: String::new(),
        installer_choices: None,
        patches: None,
        file_list_hash: None,
        file_overrides: Vec::new(),
        rules: Vec::new(),
        attributes: Default::default(),
    }
}

/// The file in FNIS Data that holds the patches (upstream creates it empty).
const MY_PATCHES: &[&str] = &["tools", "GenerateFNIS_for_Users", "MyPatches.txt"];

/// Run FNIS for Users into `mod_dir` and wait for it (upstream `runFNIS`):
/// its patches go into `MyPatches.txt` next to it while it runs, and into
/// the mod.
pub fn run_fnis(game_dir: &Path, tool: &Path, mod_dir: &Path, patches: &[String]) -> Result<()> {
    if !tool.is_file() {
        bail!(SetupError);
    }
    let tool_dir = tool.parent().ok_or_else(|| anyhow!("{} has no folder", tool.display()))?;
    let in_mod = MY_PATCHES.iter().fold(mod_dir.to_path_buf(), |p, s| p.join(s));
    std::fs::create_dir_all(in_mod.parent().unwrap_or(mod_dir)).with_context(|| format!("creating {}", mod_dir.display()))?;
    std::fs::write(&in_mod, patches.join("\n")).with_context(|| format!("writing {}", in_mod.display()))?;
    let beside = tool_dir.join("MyPatches.txt");
    if patches.is_empty() {
        match std::fs::remove_file(&beside) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(anyhow!(e).context(format!("removing {}", beside.display()))),
            _ => {}
        }
    } else {
        // A deployed copy is a link to FNIS Data's file: replace, don't write through it.
        let _ = std::fs::remove_file(&beside);
        std::fs::write(&beside, patches.join("\n")).with_context(|| format!("writing {}", beside.display()))?;
    }
    let args = [format!("RedirectFiles=\"{}\"", crate::runtime::shown_to(game_dir, mod_dir)), "InstantExecute=1".into()];
    let status = crate::runtime::program(game_dir, tool, &args, tool_dir)
        .and_then(|mut command| command.status().with_context(|| format!("starting {}", tool.display())));
    // FNIS Data has the file; the next deployment puts it back.
    let _ = std::fs::remove_file(&beside);
    let status = status?;
    if !status.success() {
        bail!("FNIS exited with {status}");
    }
    Ok(())
}

/// FNIS isn't there (upstream `SetupError`).
#[derive(Debug)]
pub struct SetupError;

impl std::fmt::Display for SetupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FNIS not installed or not configured correctly")
    }
}

impl std::error::Error for SetupError {}

impl Engine {
    /// Turn "Run FNIS when applying changes" on or off.
    pub fn set_fnis_auto_run(self: &Arc<Self>, on: bool) {
        if let Err(e) = self.update_settings(|s| s.fnis.auto_run = on) {
            self.notify(Level::Error, format!("{e:#}"));
        }
        self.trigger_checks(Event::GameActivated);
    }

    /// "Configure FNIS": choose the active profile's patches (upstream's dialog).
    pub fn configure_fnis(self: &Arc<Self>) {
        let this = self.clone();
        self.spawn(async move {
            let (game, tool, key, chosen) = {
                let s = this.snapshot();
                let Some(game) = s.game.as_ref().and_then(|g| fnis_game(&g.id)) else { return Ok(()) };
                let Some(tool) = tool_path(&s) else { return Ok(()) };
                let key = profile_key(game.game_id, &s.game_state.active_profile);
                let chosen: BTreeSet<String> = s.settings.fnis.patches.get(&key).cloned().unwrap_or_default().into_iter().collect();
                (game, tool, key, chosen)
            };
            let patches = match tokio::task::spawn_blocking(move || read_patches(&tool, game)).await? {
                Ok(p) => p,
                Err(e) => {
                    this.send_note(Note::new(Level::Error, format!("{e:#}")).title("Failed to read list of available patches"));
                    return Ok(());
                }
            };
            let mut q = Question::new(
                "Select patches for this profile",
                "Please select the patches to activate in FNIS (when run automatically!).\nOnly select patches you have the \
                 corresponding mod for!\nThis list is stored separately for each profile.",
                &["Cancel", "Save"],
            );
            for p in &patches {
                q = q.checkbox(&p.id, &p.description, chosen.contains(&p.id));
            }
            let answer = this.ask(q).await;
            if answer.is("Save") {
                let on: Vec<String> = patches.iter().filter(|p| answer.checked(&p.id)).map(|p| p.id.clone()).collect();
                this.update_settings(|s| {
                    s.fnis.patches.insert(key.clone(), on);
                    s.fnis.need_to_run.insert(key.clone());
                })?;
            }
            Ok(())
        });
    }

    /// Before a deployment (upstream `will-deploy`): whether FNIS may run
    /// after it, and the animations' checksum now. FNIS Data isn't deployed
    /// with the other mods (its output must not count); `mods` loses it.
    pub(crate) async fn fnis_before_deploy(
        self: &Arc<Self>,
        game: Arc<dyn GameSupport>,
        game_dir: &Path,
        mods: &mut BTreeMap<String, ModEntry>,
    ) -> Option<FnisRun> {
        let (profile_key, profile_name) = {
            let s = self.snapshot();
            if !s.settings.fnis.auto_run {
                return None;
            }
            fnis_game(game.id())?;
            let p = s.game_state.active_profile()?;
            (profile_key(game.id(), &p.id), p.name.clone())
        };
        let data_mod = data_mod_id(&profile_name);
        if mods.get(&data_mod).is_some_and(|m| !m.enabled) {
            // Turned off by the user: left alone, not turned back on.
            return None;
        }
        if let Some(m) = mods.get_mut(&data_mod) {
            m.enabled = false;
        }
        let manifest_path = self.paths.deployment_manifest(game.id());
        let (data, id) = (game.mod_dir(game_dir), data_mod.clone());
        let before = tokio::task::spawn_blocking(move || {
            let manifest = crate::deploy::read_manifest(&manifest_path).ok().flatten().unwrap_or_default();
            checksum(&manifest, &data, &id).0
        })
        .await
        .ok()?;
        Some(FnisRun { data_mod, profile_key, profile_name, before })
    }

    /// After a deployment (upstream `did-deploy`): run FNIS if the
    /// animations changed, then deploy FNIS Data after the mods it covers.
    pub(crate) async fn fnis_after_deploy(
        self: &Arc<Self>,
        run: FnisRun,
        game: Arc<dyn GameSupport>,
        game_dir: PathBuf,
        method: DeployMethod,
    ) -> Result<Option<crate::deploy::DeployReport>> {
        let manifest_path = self.paths.deployment_manifest(game.id());
        let staging = self.paths.staging(game.id());
        let data = game.mod_dir(&game_dir);
        let data_mod = run.data_mod.clone();
        let (after, dependents) = tokio::task::spawn_blocking({
            let manifest_path = manifest_path.clone();
            move || {
                let manifest = crate::deploy::read_manifest(&manifest_path).ok().flatten().unwrap_or_default();
                checksum(&manifest, &data, &data_mod)
            }
        })
        .await?;
        let (exists, need_to_run, patches, tool) = {
            let s = self.snapshot();
            let exists = s.game_state.mods.contains_key(&run.data_mod) && staging.join(&run.data_mod).is_dir();
            let need = s.settings.fnis.need_to_run.contains(&run.profile_key);
            let patches = s.settings.fnis.patches.get(&run.profile_key).cloned().unwrap_or_default();
            (exists, need, patches, tool_path(&s))
        };
        let mut failed = None;
        if after != run.before || !exists || need_to_run {
            self.set_activity(Some("Updating animations (FNIS)".into()));
            let mod_dir = staging.join(&run.data_mod);
            let ran = match tool {
                None => Err(anyhow!(SetupError)),
                Some(tool) => {
                    // The mod exists before FNIS writes into it.
                    let old = self.snapshot().game_state.mods.get(&run.data_mod).cloned();
                    let entry = data_mod_entry(&run.data_mod, &run.profile_name, old.as_ref());
                    self.mutate_persisted(|s| {
                        s.game_state.mods.insert(entry.id.clone(), entry);
                    });
                    let dir = game_dir.clone();
                    tokio::task::spawn_blocking(move || run_fnis(&dir, &tool, &mod_dir, &patches)).await?
                }
            };
            self.set_activity(None);
            failed = ran.err();
        }
        let Some(_) = self.snapshot().game_state.mods.get(&run.data_mod) else {
            if let Some(e) = failed {
                self.fnis_failed(&e);
            }
            return Ok(None);
        };
        if let Some(e) = &failed {
            self.fnis_failed(e);
        } else {
            let data_mod = run.data_mod.clone();
            let key = run.profile_key.clone();
            self.mutate_persisted(|s| {
                if let Some(m) = s.game_state.mods.get_mut(&data_mod) {
                    m.rules.clear();
                    m.rules.extend(
                        dependents.iter().filter(|d| **d != data_mod).map(|d| ModRule { kind: RuleKind::After, target: d.clone() }),
                    );
                    m.enabled = true;
                }
                s.settings.fnis.need_to_run.remove(&key);
            });
            let _ = self.snapshot().settings.save(&self.paths);
        }
        // Deploy it (upstream `deploy-single-mod`).
        let mods = self.snapshot().game_state.mods.clone();
        let report = tokio::task::spawn_blocking(move || {
            crate::deploy::deploy_full(game.as_ref(), &game_dir, &staging, &mods, &manifest_path, method, &HashMap::new(), &Default::default())
        })
        .await??;
        Ok(Some(report))
    }

    fn fnis_failed(&self, e: &anyhow::Error) {
        let text = if e.downcast_ref::<SetupError>().is_some() {
            "Please install FNIS and add it as a tool inside Vortex RS".to_string()
        } else {
            format!("{e:#}")
        };
        self.send_note(Note::new(Level::Error, text).title("Failed to run FNIS").id("fnis-failed-to-run"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn games_and_names() {
        assert_eq!(nexus_page(fnis_game("skyrimse").unwrap()), "https://www.nexusmods.com/skyrimspecialedition/mods/3038");
        assert_eq!(fnis_game("skyrimvr").unwrap().patch_list, "PatchListVR.txt");
        assert!(fnis_game("fallout4").is_none());
        assert_eq!(data_mod_id("My: Profile?"), "FNIS Data (My_ Profile_)");
        assert!(version_ok("7.6.0.0") && version_ok("8.0") && !version_ok("7.3.9") && !version_ok("6.2"));
        let r = failed_result(fnis_game("skyrim").unwrap(), true);
        assert_eq!(r.short, "FNIS outdated");
        assert!(r.long.unwrap().ends_with("at least version 7.4 from https://www.nexusmods.com/skyrim/mods/11811."));
    }

    #[test]
    fn patch_lists_are_parsed_like_upstream() {
        let text = "' header line\r\n' comment\r\nGENDER#0#0#gender#Gender Specific Animations#\r\nHIDDEN#1#0#x#Hidden#\r\nBONES#0#2#x#With bones#\r\n\r\nSKELETON#0#0##Skeleton Arm Fix#file.esp\r\n";
        let p = parse_patch_list(text);
        assert_eq!(
            p,
            [
                Patch { id: "GENDER".into(), description: "Gender Specific Animations".into() },
                Patch { id: "SKELETON".into(), description: "Skeleton Arm Fix".into() },
            ]
        );
        let dir = tempfile::tempdir().unwrap();
        let tool = dir.path().join("GenerateFNISforUsers.exe");
        assert!(read_patches(&tool, fnis_game("skyrimse").unwrap()).unwrap().is_empty(), "no list");
        std::fs::write(dir.path().join("PatchListSE.txt"), text).unwrap();
        assert_eq!(read_patches(&tool, fnis_game("skyrimse").unwrap()).unwrap().len(), 2);
    }

    #[test]
    fn animation_files_and_their_checksum() {
        for yes in [
            "\\meshes\\actors\\character\\animations\\FNIS_MyMod_List.txt",
            "\\meshes\\actors\\character\\animations\\mymod\\walk.HKX",
            "\\meshes\\actors\\character\\behaviors\\FNIS_MyMod_Behavior.txt",
            "\\tools\\GenerateFNIS_for_Users\\PatchList.txt",
            "\\meshes\\actors\\character\\character assets\\skeleton_female.hkx",
        ] {
            assert!(is_animation_file(yes), "{yes}");
        }
        for no in ["\\meshes\\armor\\a.nif", "\\meshes\\actors\\character\\behaviors\\0_master.hkx", "\\SKSE\\Plugins\\x.dll"] {
            assert!(!is_animation_file(no), "{no}");
        }
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("Data");
        let anim = data.join("meshes/actors/character/animations/mymod/walk.hkx");
        std::fs::create_dir_all(anim.parent().unwrap()).unwrap();
        std::fs::write(&anim, "v1").unwrap();
        let mut manifest = Manifest::default();
        let file = |m: &str| crate::deploy::ManifestFile { mod_id: m.into(), source: PathBuf::new(), size: 0, mtime: None, file_id: None };
        manifest.files.insert(anim.clone(), file("walker"));
        manifest.files.insert(data.join("meshes/a.nif"), file("other"));
        manifest.files.insert(data.join("meshes/actors/character/animations/fnis/x.hkx"), file("FNIS Data (Default)"));
        let (one, mods) = checksum(&manifest, &data, "FNIS Data (Default)");
        assert_eq!(mods.into_iter().collect::<Vec<_>>(), ["walker"]);
        assert_eq!(checksum(&manifest, &data, "FNIS Data (Default)").0, one, "stable");
        std::fs::write(&anim, "v2").unwrap();
        assert_ne!(checksum(&manifest, &data, "FNIS Data (Default)").0, one, "changes with the files");
    }

    #[test]
    fn data_mod_entry_keeps_what_the_user_set() {
        let mut old = data_mod_entry("FNIS Data (Default)", "Default", None);
        assert_eq!(old.attributes["source"], "user-generated");
        assert_eq!(old.attributes["variant"], "Default");
        assert!(!old.enabled);
        old.enabled = true;
        old.category = Some("5".into());
        let again = data_mod_entry("FNIS Data (Default)", "Default", Some(&old));
        assert!(again.enabled);
        assert_eq!(again.category.as_deref(), Some("5"));
    }

    #[test]
    fn a_missing_tool_is_a_setup_error() {
        let dir = tempfile::tempdir().unwrap();
        let e = run_fnis(dir.path(), &dir.path().join("GenerateFNISForUsers.exe"), &dir.path().join("mod"), &[]).unwrap_err();
        assert!(e.downcast_ref::<SetupError>().is_some());
    }
}
