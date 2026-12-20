//! How an installed game runs on this system: as a program of its own, or as
//! a Windows program in Proton (Steam on Linux). Upstream's
//! `util/linux/proton.ts`, with two differences: the Proton version is the
//! one the game last ran with (its `compatdata` folder records it) before
//! guessing from Steam's settings, and a native game that once ran in Proton
//! still counts as native.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use parking_lot::Mutex;

use crate::gamestore::{Kv, parse_vdf, steam};

/// How a game runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Runtime {
    /// A program for this system.
    Native,
    /// A Windows game on Linux.
    Windows(WindowsGame),
}

/// A Windows game on Linux, and where Steam keeps its Windows folders.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WindowsGame {
    pub app_id: Option<String>,
    /// `steamapps/compatdata/<app id>`; it is there once the game ran.
    pub compat_data: Option<PathBuf>,
}

/// How long an answer about a game folder is used again: deploying asks for
/// every mod.
const REMEMBER: Duration = Duration::from_secs(5);
static KNOWN: LazyLock<Mutex<HashMap<PathBuf, (Instant, Runtime)>>> = LazyLock::new(Default::default);

/// How the game in `game_dir` runs on this system.
pub fn of(game_dir: &Path) -> Runtime {
    if !cfg!(target_os = "linux") {
        return Runtime::Native;
    }
    let mut known = KNOWN.lock();
    if let Some((at, runtime)) = known.get(game_dir)
        && at.elapsed() < REMEMBER
    {
        return runtime.clone();
    }
    let runtime = detect(game_dir);
    known.insert(game_dir.to_path_buf(), (Instant::now(), runtime.clone()));
    runtime
}

/// File names mean the same in any case: always on Windows and macOS, and for
/// Windows games on Linux.
pub fn ignores_case(game_dir: &Path) -> bool {
    cfg!(windows) || cfg!(target_os = "macos") || matches!(of(game_dir), Runtime::Windows(_))
}

/// A Windows game that never ran has no Windows folders to write to yet.
pub fn ensure_ready(game_dir: &Path, name: &str) -> Result<()> {
    match of(game_dir) {
        Runtime::Windows(w) if w.compat_data.is_some() && !w.has_run() => {
            bail!("{name} has no Proton folder yet. Start the game once from Steam, then try again.")
        }
        _ => Ok(()),
    }
}

/// [`of`] for Linux, from what is in the folder.
pub fn detect(game_dir: &Path) -> Runtime {
    if platform_of(game_dir) != Some(Platform::Windows) {
        return Runtime::Native;
    }
    let app_id = steam_app(game_dir);
    let compat_data = app_id.as_ref().and_then(|id| Some(steamapps(game_dir)?.join("compatdata").join(id)));
    Runtime::Windows(WindowsGame { app_id, compat_data })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Platform {
    Linux,
    Windows,
}

/// Which system the programs in `game_dir` are for: the first ones found,
/// nearest the top. Native games can ship an `.exe` or two as well, so a
/// Linux program at the same depth wins.
fn platform_of(game_dir: &Path) -> Option<Platform> {
    let mut level = vec![game_dir.to_path_buf()];
    for _ in 0..3 {
        let mut windows = false;
        let mut below = Vec::new();
        for dir in &level {
            let Ok(entries) = std::fs::read_dir(dir) else { continue };
            // Folders full of mod files hold no programs.
            for entry in entries.flatten().take(2000) {
                let path = entry.path();
                if path.is_dir() {
                    below.push(path);
                } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) {
                    windows = true;
                } else if is_linux_program(&path) {
                    return Some(Platform::Linux);
                }
            }
        }
        if windows {
            return Some(Platform::Windows);
        }
        level = below;
    }
    None
}

/// An ELF program (not a library): `StardewValley`, `Grimrock.bin.x86`.
fn is_linux_program(path: &Path) -> bool {
    use std::io::Read;
    let named = match path.extension() {
        None => true,
        Some(e) => ["x86", "x86_64", "x64", "bin"].iter().any(|x| e.eq_ignore_ascii_case(x)),
    };
    let mut magic = [0u8; 4];
    named && std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut magic)).is_ok() && magic == *b"\x7fELF"
}

/// `<library>/steamapps` when the game is in a Steam library.
fn steamapps(game_dir: &Path) -> Option<&Path> {
    let common = game_dir.parent().filter(|p| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("common")))?;
    common.parent().filter(|p| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("steamapps")))
}

/// The Steam app installed in `game_dir`, from the library's manifests.
pub fn steam_app(game_dir: &Path) -> Option<String> {
    let folder = game_dir.file_name()?.to_string_lossy();
    std::fs::read_dir(steamapps(game_dir)?).ok()?.flatten().find_map(|e| {
        let name = e.file_name().to_string_lossy().into_owned();
        let id = name.strip_prefix("appmanifest_")?.strip_suffix(".acf")?;
        let manifest = parse_vdf(&std::fs::read_to_string(e.path()).ok()?);
        let installed = manifest.get("AppState")?.get("installdir")?.as_str()?;
        installed.eq_ignore_ascii_case(&folder).then(|| id.to_string())
    })
}

/// The Steam app that Steam would start for `game_dir`. Steam starts the
/// folder in its own library: a copy elsewhere (set by hand, a backup) with a
/// manifest beside it is not the one it starts.
pub fn steam_launches(game_dir: &Path, libraries: &[PathBuf]) -> Option<String> {
    let app = steam_app(game_dir)?;
    let installed = steam::find_app_in(&app, libraries)?;
    let same = match (std::fs::canonicalize(&installed), std::fs::canonicalize(game_dir)) {
        (Ok(a), Ok(b)) => a == b,
        _ => installed == game_dir,
    };
    same.then_some(app)
}

impl WindowsGame {
    /// Proton made the game's Windows folders.
    pub fn has_run(&self) -> bool {
        self.compat_data.as_ref().is_some_and(|c| c.join("pfx").join("drive_c").is_dir())
    }

    /// The Windows user's folder (`C:\Users\steamuser`).
    pub fn user_home(&self) -> Option<PathBuf> {
        Some(self.compat_data.as_ref()?.join("pfx").join("drive_c").join("users").join("steamuser"))
    }

    /// A path from inside: `C:` is in the Proton folder, `Z:` is `/`.
    fn host_path(&self, path: &str) -> Option<PathBuf> {
        let (drive, rest) = path.split_once(':').filter(|(d, _)| d.len() == 1)?;
        let prefix = self.compat_data.as_ref()?.join("pfx");
        let root = match drive.to_ascii_lowercase().as_str() {
            "z" => PathBuf::from("/"),
            "c" => prefix.join("drive_c"),
            other => prefix.join("dosdevices").join(format!("{other}:")),
        };
        Some(crate::spelling::on_disk(&root, rest))
    }

    /// Proton for this game, ready to start programs next to it.
    pub fn proton(&self) -> Result<Proton> {
        let roots = steam::steam_roots();
        self.proton_in(&roots, &steam::libraries())
    }

    fn proton_in(&self, steam_roots: &[PathBuf], libraries: &[PathBuf]) -> Result<Proton> {
        let (Some(app_id), Some(compat_data)) = (&self.app_id, &self.compat_data) else {
            bail!("Only Windows games installed through Steam can be started from here");
        };
        if !self.has_run() {
            bail!("The game has no Proton folder yet. Start it once from Steam, then try again.");
        }
        let steam_root = steam_roots.first().ok_or_else(|| anyhow!("Steam was not found"))?;
        let dir = recorded_proton(compat_data)
            .or_else(|| configured_proton(app_id, steam_root, libraries))
            .or_else(|| newest_proton(libraries))
            .ok_or_else(|| anyhow!("Proton was not found. Start the game once from Steam to install it."))?;
        Ok(Proton {
            runtime: required_tool(&dir, libraries),
            dir,
            app_id: app_id.clone(),
            compat_data: compat_data.clone(),
            steam_root: steam_root.clone(),
            libraries: libraries.to_vec(),
        })
    }
}

/// The Proton the game last ran with: `config_info` lists folders inside it
/// (`…/Proton 9.0/files/share/fonts/`).
fn recorded_proton(compat_data: &Path) -> Option<PathBuf> {
    let info = std::fs::read_to_string(compat_data.join("config_info")).ok()?;
    info.lines()
        .filter_map(|l| ["/files/", "/dist/"].iter().find_map(|part| l.find(part)).map(|at| PathBuf::from(&l[..at])))
        .find(|dir| dir.join("proton").is_file())
}

/// The Proton chosen for the game in Steam, or for every game (app id 0).
fn configured_proton(app_id: &str, steam_root: &Path, libraries: &[PathBuf]) -> Option<PathBuf> {
    let config = parse_vdf(&std::fs::read_to_string(steam_root.join("config").join("config.vdf")).ok()?);
    let mapping = ["InstallConfigStore", "Software", "Valve", "Steam", "CompatToolMapping"]
        .iter()
        .try_fold(&config, |at, key| at.get(key))?;
    let name = [app_id, "0"]
        .iter()
        .find_map(|id| mapping.get(id)?.get("name")?.as_str().filter(|n| !n.is_empty()))?;
    // GE-Proton and the like: the folder has the tool's name, or says it.
    let custom = steam_root.join("compatibilitytools.d");
    let has_proton = |d: &PathBuf| d.join("proton").is_file();
    if let Some(dir) = Some(custom.join(name)).filter(has_proton) {
        return Some(dir);
    }
    let named = |d: &PathBuf| {
        let Ok(text) = std::fs::read_to_string(d.join("compatibilitytool.vdf")) else { return false };
        let tools = parse_vdf(&text);
        tools.get("compatibilitytools").and_then(|t| t.get("compat_tools")).is_some_and(|t| t.get(name).is_some())
    };
    if let Some(dir) = folders_in(&custom).into_iter().filter(has_proton).find(named) {
        return Some(dir);
    }
    // Valve's: "proton_9" is "Proton 9.0 (Beta)", "proton_experimental" is "Proton - Experimental".
    let plain = |s: &str| s.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_lowercase();
    let wanted = plain(name);
    protons(libraries).into_iter().find(|d| d.file_name().is_some_and(|n| plain(&n.to_string_lossy()).starts_with(&wanted)))
}

fn folders_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    dirs
}

/// Every Proton installed through Steam.
fn protons(libraries: &[PathBuf]) -> Vec<PathBuf> {
    libraries
        .iter()
        .flat_map(|l| folders_in(&l.join("steamapps").join("common")))
        .filter(|d| d.file_name().is_some_and(|n| n.to_string_lossy().starts_with("Proton")) && d.join("proton").is_file())
        .collect()
}

/// The one with the highest version number; names without one are older.
fn newest_proton(libraries: &[PathBuf]) -> Option<PathBuf> {
    let version = |d: &PathBuf| -> Vec<u32> {
        let name = d.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let number: String = name.chars().skip_while(|c| !c.is_ascii_digit()).take_while(|c| c.is_ascii_digit() || *c == '.').collect();
        number.split('.').filter_map(|n| n.parse().ok()).collect()
    };
    protons(libraries).into_iter().max_by_key(version)
}

/// The tool this one runs in (`require_tool_appid` in `toolmanifest.vdf`):
/// Proton needs a Steam Linux Runtime.
fn required_tool(dir: &Path, libraries: &[PathBuf]) -> Option<PathBuf> {
    let manifest = parse_vdf(&std::fs::read_to_string(dir.join("toolmanifest.vdf")).ok()?);
    let id = manifest.get("manifest")?.get("require_tool_appid")?.as_str()?.to_string();
    steam::find_app_in(&id, libraries)
}

/// How a tool is started, from its `toolmanifest.vdf`: `/proton %verb%`,
/// `/_v2-entry-point --verb=%verb% --`.
fn tool_command(dir: &Path, verb: &str) -> Option<Vec<OsString>> {
    let manifest = parse_vdf(&std::fs::read_to_string(dir.join("toolmanifest.vdf")).ok()?);
    let line = manifest.get("manifest")?.get("commandline").and_then(Kv::as_str)?.replace("%verb%", verb);
    let mut words = line.split_whitespace();
    let program = dir.join(words.next()?.trim_start_matches('/'));
    Some(std::iter::once(program.into_os_string()).chain(words.map(OsString::from)).collect())
}

/// A Proton install, set up for one game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proton {
    pub dir: PathBuf,
    /// The Steam Linux Runtime it runs in.
    pub runtime: Option<PathBuf>,
    pub app_id: String,
    pub compat_data: PathBuf,
    pub steam_root: PathBuf,
    pub libraries: Vec<PathBuf>,
}

impl Proton {
    /// `exe` in the game's Windows folders. `wait` starts it as Steam starts
    /// a game (after what ran before it ended); tools start next to whatever
    /// runs.
    pub fn command(&self, exe: &Path, args: &[String], cwd: &Path, game_dir: &Path, env: &BTreeMap<String, String>, wait: bool) -> Command {
        let verb = if wait { "waitforexitandrun" } else { "run" };
        let mut line: Vec<OsString> = Vec::new();
        line.extend(self.runtime.as_ref().and_then(|r| tool_command(r, verb)).unwrap_or_default());
        line.extend(
            tool_command(&self.dir, verb).unwrap_or_else(|| vec![self.dir.join("proton").into_os_string(), verb.into()]),
        );
        let mut words = line.into_iter();
        let mut command = Command::new(words.next().expect("proton's own command"));
        command.args(words).arg(exe).args(args).current_dir(cwd);
        let join = |paths: &[PathBuf]| std::env::join_paths(paths).unwrap_or_default();
        command
            .env("STEAM_COMPAT_DATA_PATH", &self.compat_data)
            .env("STEAM_COMPAT_CLIENT_INSTALL_PATH", &self.steam_root)
            .env("STEAM_COMPAT_INSTALL_PATH", game_dir)
            .env("STEAM_COMPAT_LIBRARY_PATHS", join(&self.libraries))
            .env("STEAM_COMPAT_TOOL_PATHS", join(&std::iter::once(self.dir.clone()).chain(self.runtime.clone()).collect::<Vec<_>>()))
            .env("STEAM_COMPAT_APP_ID", &self.app_id)
            .env("SteamAppId", &self.app_id)
            .env("SteamGameId", &self.app_id);
        let overrides = dll_overrides(exe);
        if !overrides.is_empty() {
            command.env("WINEDLLOVERRIDES", overrides);
        }
        command.envs(env);
        command
    }
}

/// Loaders that stand in for a Windows library next to the game's program:
/// Cyber Engine Tweaks, RED4ext, ASI loaders, ReShade, ENB.
const PROXY_DLLS: &[&str] =
    &["d3d11", "d3d9", "d3dcompiler_46e", "dinput8", "dsound", "dxgi", "version", "winhttp", "wininet", "winmm", "xinput1_3"];

/// `WINEDLLOVERRIDES` for the loaders next to `exe`: Wine uses its own copy of
/// these libraries unless it is told to take the game's first.
pub fn dll_overrides(exe: &Path) -> String {
    let Some(Ok(entries)) = exe.parent().map(std::fs::read_dir) else { return String::new() };
    let mut found: Vec<String> = entries
        .flatten()
        .filter_map(|e| Some(e.file_name().to_string_lossy().to_lowercase().strip_suffix(".dll")?.to_string()))
        .filter(|n| PROXY_DLLS.contains(&n.as_str()))
        .collect();
    found.sort();
    if found.is_empty() { String::new() } else { format!("{}=n,b", found.join(",")) }
}

/// What a Windows program is asked to open: Wine shows `/` as drive `Z:`.
pub fn windows_path(path: &Path) -> String {
    format!("Z:{}", path.to_string_lossy().replace('/', "\\"))
}

/// `path` as the programs of the game in `game_dir` have to be given it.
pub fn shown_to(game_dir: &Path, path: &Path) -> String {
    match of(game_dir) {
        Runtime::Windows(_) => windows_path(path),
        Runtime::Native => path.display().to_string(),
    }
}

/// A path the game in `game_dir` wrote down, on this system.
pub fn host_path(game_dir: &Path, path: &str) -> PathBuf {
    match of(game_dir) {
        Runtime::Windows(game) => game.host_path(path).unwrap_or_else(|| PathBuf::from(path)),
        Runtime::Native => PathBuf::from(path),
    }
}

/// A Windows program in the Proton of the game in `game_dir`.
pub fn windows_command(game_dir: &Path, exe: &Path, args: &[String], cwd: &Path, env: &BTreeMap<String, String>) -> Result<Command> {
    match of(game_dir) {
        Runtime::Windows(game) => Ok(game.proton()?.command(exe, args, cwd, game_dir, env, false)),
        Runtime::Native => bail!("{} is a Windows program. It needs the Windows version of the game.", exe.display()),
    }
}

/// `exe`, one of the programs in or for the game in `game_dir`.
pub fn program(game_dir: &Path, exe: &Path, args: &[String], cwd: &Path) -> Result<Command> {
    if let Runtime::Windows(_) = of(game_dir) {
        return windows_command(game_dir, exe, args, cwd, &BTreeMap::new());
    }
    let mut command = Command::new(exe);
    command.args(args).current_dir(cwd);
    Ok(command)
}

/// The game itself, without Steam.
pub fn game_program(game_dir: &Path, exe: &Path, args: &[String], cwd: &Path) -> Result<Command> {
    if let Runtime::Windows(game) = of(game_dir) {
        return Ok(game.proton()?.command(exe, args, cwd, game_dir, &BTreeMap::new(), true));
    }
    let mut command = Command::new(exe);
    command.args(args).current_dir(cwd);
    prepare_native(&mut command, game_dir, exe, &BTreeMap::new());
    Ok(command)
}

/// On Linux a program started next to a Steam game is told which game it
/// belongs to (the Steam library in it asks), and can be run at all: an
/// archive made on Windows doesn't say which of its files are programs.
pub fn prepare_native(command: &mut Command, game_dir: &Path, exe: &Path, env: &BTreeMap<String, String>) {
    if !cfg!(target_os = "linux") {
        return;
    }
    if let Err(e) = make_executable(exe) {
        tracing::warn!("{}: {e}", exe.display());
    }
    if let Some(app) = steam_app(game_dir) {
        for name in ["SteamAppId", "SteamGameId"].into_iter().filter(|n| !env.contains_key(*n)) {
            command.env(name, &app);
        }
    }
}

/// Whoever may read the file may run it.
pub fn make_executable(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path)?.permissions().mode();
        let wanted = mode | (mode & 0o444) >> 2;
        if wanted != mode {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(wanted))?;
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Leave Steam's libraries out of a program that isn't a game: started from
/// Steam, this process has them in its environment.
pub fn leave_steam(command: &mut Command) {
    command.env_remove("LD_PRELOAD").env_remove("LD_LIBRARY_PATH");
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::fs;

    fn write(path: PathBuf, text: impl AsRef<[u8]>) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// A Steam library with one game; returns the game's folder.
    pub(crate) fn library(root: &Path, app_id: &str, folder: &str) -> PathBuf {
        let apps = root.join("steamapps");
        write(
            apps.join(format!("appmanifest_{app_id}.acf")),
            format!("\"AppState\"\n{{\n\t\"appid\"\t\"{app_id}\"\n\t\"installdir\"\t\"{folder}\"\n}}\n"),
        );
        let dir = apps.join("common").join(folder);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn proton(root: &Path, name: &str, needs: Option<&str>) -> PathBuf {
        let dir = root.join("steamapps/common").join(name);
        write(dir.join("proton"), "#!/usr/bin/env python3\n");
        let needs = needs.map(|id| format!("\"require_tool_appid\" \"{id}\"")).unwrap_or_default();
        write(dir.join("toolmanifest.vdf"), format!("\"manifest\" {{ \"version\" \"2\" \"commandline\" \"/proton %verb%\" {needs} }}"));
        dir
    }

    fn windows(dir: &Path) -> WindowsGame {
        match detect(dir) {
            Runtime::Windows(w) => w,
            Runtime::Native => panic!("{} counts as native", dir.display()),
        }
    }

    /// A copy of a Steam game, with its manifest beside it (as on the Deck
    /// for tests): Steam would start the copy in its own library instead.
    #[test]
    fn steam_starts_only_the_folder_in_its_own_library() {
        let tmp = tempfile::tempdir().unwrap();
        let steam_lib = tmp.path().join("Steam");
        let real = library(&steam_lib, "413150", "Stardew Valley");
        let copy = library(&tmp.path().join("copies"), "413150", "Stardew Valley");
        let libraries = vec![steam_lib];
        assert_eq!(steam_launches(&real, &libraries).as_deref(), Some("413150"));
        assert_eq!(steam_app(&copy).as_deref(), Some("413150"), "its Proton folder is still found by it");
        assert_eq!(steam_launches(&copy, &libraries), None);
    }

    #[test]
    fn a_windows_game_has_its_own_windows_folders() {
        let tmp = tempfile::tempdir().unwrap();
        library(tmp.path(), "292030", "The Witcher 3");
        let dir = library(tmp.path(), "489830", "Skyrim Special Edition");
        write(dir.join("SkyrimSE.exe"), "MZ");
        let game = windows(&dir);
        let compat = tmp.path().join("steamapps/compatdata/489830");
        assert_eq!(game, WindowsGame { app_id: Some("489830".into()), compat_data: Some(compat.clone()) });
        // It has folders once it ran.
        assert!(!game.has_run());
        fs::create_dir_all(compat.join("pfx/drive_c")).unwrap();
        assert!(game.has_run());
        assert_eq!(game.user_home().unwrap(), compat.join("pfx/drive_c/users/steamuser"));
    }

    #[test]
    fn programs_deep_in_the_folder_count_and_a_library_is_not_a_program() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = library(tmp.path(), "1091500", "Cyberpunk 2077");
        write(dir.join("engine/libsomething.so"), b"\x7fELF....");
        write(dir.join("bin/x64/Cyberpunk2077.exe"), "MZ");
        assert_eq!(windows(&dir).app_id.as_deref(), Some("1091500"));
    }

    #[test]
    fn a_native_game_stays_native_after_it_ran_in_proton() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = library(tmp.path(), "413150", "Stardew Valley");
        write(dir.join("Stardew Valley"), b"\x7fELF....");
        write(dir.join("createdump.exe"), "MZ");
        fs::create_dir_all(tmp.path().join("steamapps/compatdata/413150/pfx/drive_c")).unwrap();
        assert_eq!(detect(&dir), Runtime::Native);
        // An empty folder has nothing to run in Proton.
        assert_eq!(detect(&library(tmp.path(), "1", "Empty")), Runtime::Native);
    }

    #[test]
    fn outside_a_steam_library_there_is_no_proton_folder() {
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path().join("SkyrimSE.exe"), "MZ");
        let game = windows(tmp.path());
        assert_eq!(game, WindowsGame::default());
        let error = game.proton_in(&[tmp.path().into()], &[tmp.path().into()]).unwrap_err();
        assert!(error.to_string().contains("installed through Steam"), "{error}");
    }

    #[test]
    fn proton_is_the_one_the_game_last_ran_with() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let libraries = [root.clone()];
        let dir = library(&root, "489830", "Skyrim Special Edition");
        write(dir.join("SkyrimSE.exe"), "MZ");
        let game = windows(&dir);
        let compat = game.compat_data.clone().unwrap();

        // It never ran: that comes first, whatever is installed.
        proton(&root, "Proton 9.0 (Beta)", Some("1628350"));
        let error = game.proton_in(&libraries, &libraries).unwrap_err();
        assert!(error.to_string().contains("Start it once from Steam"), "{error}");
        fs::create_dir_all(compat.join("pfx/drive_c")).unwrap();

        // Nothing is recorded or chosen: the newest, by number.
        proton(&root, "Proton 8.0", None);
        let ten = proton(&root, "Proton 10.0", Some("4183110"));
        proton(&root, "Proton - Experimental", None);
        assert_eq!(game.proton_in(&libraries, &libraries).unwrap().dir, ten);

        // Chosen for every game, then for this one.
        let config = |text: &str| {
            write(
                root.join("config/config.vdf"),
                format!("\"InstallConfigStore\" {{ \"Software\" {{ \"Valve\" {{ \"Steam\" {{ \"CompatToolMapping\" {{ {text} }} }} }} }} }}"),
            );
        };
        config("\"0\" { \"name\" \"proton_experimental\" }");
        assert!(game.proton_in(&libraries, &libraries).unwrap().dir.ends_with("Proton - Experimental"));
        config("\"0\" { \"name\" \"proton_experimental\" } \"489830\" { \"name\" \"proton_9\" }");
        assert!(game.proton_in(&libraries, &libraries).unwrap().dir.ends_with("Proton 9.0 (Beta)"));
        write(root.join("compatibilitytools.d/ge/proton"), "");
        write(
            root.join("compatibilitytools.d/ge/compatibilitytool.vdf"),
            "\"compatibilitytools\" { \"compat_tools\" { \"GE-Proton10-28\" { \"install_path\" \".\" } } }",
        );
        config("\"489830\" { \"name\" \"GE-Proton10-28\" }");
        assert!(game.proton_in(&libraries, &libraries).unwrap().dir.ends_with("ge"));

        // What it ran with wins, unless that version is gone.
        let recorded = |dir: &Path| {
            let p = dir.to_string_lossy().replace('\\', "/");
            write(compat.join("config_info"), format!("10.0-100\n{p}/files/share/fonts/\n{p}/files/lib/\n"));
        };
        recorded(&root.join("steamapps/common/Proton 8.0"));
        assert!(game.proton_in(&libraries, &libraries).unwrap().dir.ends_with("Proton 8.0"));
        recorded(&root.join("steamapps/common/Proton 7.0"));
        assert!(game.proton_in(&libraries, &libraries).unwrap().dir.ends_with("ge"));
    }

    #[test]
    fn tools_start_in_the_games_proton_and_its_runtime() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let libraries = [root.clone()];
        let dir = library(&root, "489830", "Skyrim Special Edition");
        write(dir.join("SkyrimSE.exe"), "MZ");
        write(dir.join("skse64_loader.exe"), "MZ");
        write(dir.join("Version.dll"), "MZ");
        write(dir.join("winhttp.dll"), "MZ");
        write(dir.join("bink2w64.dll"), "MZ");
        let sniper = library(&root, "1628350", "SteamLinuxRuntime_sniper");
        write(sniper.join("toolmanifest.vdf"), "\"manifest\" { \"commandline\" \"/_v2-entry-point --verb=%verb% --\" }");
        let nine = proton(&root, "Proton 9.0", Some("1628350"));
        let game = windows(&dir);
        fs::create_dir_all(game.compat_data.as_ref().unwrap().join("pfx/drive_c")).unwrap();
        let proton = game.proton_in(&libraries, &libraries).unwrap();

        let exe = dir.join("skse64_loader.exe");
        let env = BTreeMap::from([("SOME_VAR".to_string(), "1".to_string())]);
        let command = proton.command(&exe, &["-forcesteamloader".into()], &dir, &dir, &env, false);
        assert_eq!(command.get_program(), sniper.join("_v2-entry-point"));
        let args: Vec<PathBuf> = command.get_args().map(PathBuf::from).collect();
        let expected: Vec<PathBuf> =
            vec!["--verb=run".into(), "--".into(), nine.join("proton"), "run".into(), exe.clone(), "-forcesteamloader".into()];
        assert_eq!(args, expected);
        let vars: HashMap<String, PathBuf> =
            command.get_envs().filter_map(|(k, v)| Some((k.to_string_lossy().into_owned(), PathBuf::from(v?)))).collect();
        assert_eq!(vars["STEAM_COMPAT_DATA_PATH"], root.join("steamapps/compatdata/489830"));
        assert_eq!(vars["STEAM_COMPAT_CLIENT_INSTALL_PATH"], root);
        assert_eq!(vars["SteamAppId"], PathBuf::from("489830"));
        assert_eq!(vars["SOME_VAR"], PathBuf::from("1"));
        // Loaders next to the program are used instead of Wine's own libraries.
        assert_eq!(vars["WINEDLLOVERRIDES"], PathBuf::from("version,winhttp=n,b"));

        // The game itself waits for what ran before.
        let command = proton.command(&dir.join("SkyrimSE.exe"), &[], &dir, &dir, &BTreeMap::new(), true);
        assert_eq!(command.get_args().next().unwrap(), "--verb=waitforexitandrun");
    }

    #[test]
    fn paths_from_inside_the_game_lead_to_its_proton_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let game = WindowsGame { app_id: Some("1".into()), compat_data: Some(tmp.path().to_path_buf()) };
        let users = tmp.path().join("pfx/drive_c/users");
        fs::create_dir_all(&users).unwrap();
        assert_eq!(game.host_path("C:\\users\\steamuser\\x.txt").unwrap(), users.join("steamuser").join("x.txt"));
        assert_eq!(game.host_path("z:\\home\\deck").unwrap(), Path::new("/").join("home").join("deck"));
        assert_eq!(game.host_path("D:\\Packages").unwrap(), tmp.path().join("pfx").join("dosdevices").join("d:").join("Packages"));
        assert_eq!(game.host_path("Packages"), None);
        assert_eq!(windows_path(Path::new("/home/deck/My Games")), "Z:\\home\\deck\\My Games");
    }

    #[cfg(unix)]
    #[test]
    fn programs_from_archives_can_be_run() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("StardewModdingAPI");
        fs::write(&file, b"\x7fELF").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
        make_executable(&file).unwrap();
        assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o750);
    }

    #[test]
    fn only_linux_runs_windows_games_in_proton() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = library(tmp.path(), "489830", "Skyrim Special Edition");
        write(dir.join("SkyrimSE.exe"), "MZ");
        assert_eq!(matches!(of(&dir), Runtime::Windows(_)), cfg!(target_os = "linux"));
        // Its folders are missing until it ran, and that is said.
        assert_eq!(ensure_ready(&dir, "Skyrim").is_err(), cfg!(target_os = "linux"));
        fs::create_dir_all(tmp.path().join("steamapps/compatdata/489830/pfx/drive_c")).unwrap();
        assert!(ensure_ready(&dir, "Skyrim").is_ok());
    }
}
