//! Tools: finding a game's supported tools, the user's own tools, the
//! primary tool that Play starts, and running them. Ports
//! `gamemode_management/util/discovery.ts` (tool discovery), the
//! `starter_dashlet` state and `util/StarterInfo.ts` (how a tool is started).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::games::{GameSupport, ToolDef};
use crate::runtime::Runtime;

/// What happens to Vortex RS when a tool starts (upstream `onStart`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnStart {
    #[default]
    Nothing,
    /// Minimize the window.
    Hide,
    /// Minimize, and bring the window back when the tool ends (upstream `hide_recover`).
    HideRecover,
    /// Quit.
    Close,
}

/// A tool as the user has it (upstream `IDiscoveredTool`), stored per game.
/// For a supported tool only what was found or changed is kept; the rest
/// comes from its [`ToolDef`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolEntry {
    /// Set for the user's own tools and for renamed ones.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The executable. `None`: not found.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    /// Command line arguments; `None` keeps the tool's own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parameters: Option<Vec<String>>,
    /// Where it starts; `None` is the executable's folder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub working_directory: Option<PathBuf>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub environment: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    /// Added by the user.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub custom: bool,
    /// The user set the path or the options by hand: discovery leaves it alone.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub manual: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shell: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exclusive: Option<bool>,
    #[serde(skip_serializing_if = "is_default")]
    pub on_start: OnStart,
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// One game's tools: id → entry.
pub type GameTools = BTreeMap<String, ToolEntry>;

/// A tool as the UI lists it: its definition (if supported) and entry merged.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolView {
    pub id: String,
    pub name: String,
    pub short_name: String,
    pub path: Option<PathBuf>,
    pub parameters: Vec<String>,
    pub working_directory: Option<PathBuf>,
    pub environment: BTreeMap<String, String>,
    pub custom: bool,
    pub hidden: bool,
    pub exclusive: bool,
    pub shell: bool,
    pub on_start: OnStart,
    /// Play starts it.
    pub primary: bool,
    pub running: bool,
}

impl ToolView {
    pub fn found(&self) -> bool {
        self.path.is_some()
    }
}

/// The game's tools in upstream's order (supported tools, then the user's
/// own in the order added), with the primary one marked.
pub fn list(game: &dyn GameSupport, entries: &GameTools, primary: Option<&str>) -> Vec<ToolView> {
    let empty = ToolEntry::default();
    let mut views: Vec<ToolView> = game
        .tools()
        .iter()
        .map(|def| view(def.id, Some(def), entries.get(def.id).unwrap_or(&empty), primary))
        .collect();
    views.extend(
        entries
            .iter()
            .filter(|(id, entry)| entry.custom && !game.tools().iter().any(|d| d.id == id.as_str()))
            .map(|(id, entry)| view(id, None, entry, primary)),
    );
    views
}

fn view(id: &str, def: Option<&ToolDef>, entry: &ToolEntry, primary: Option<&str>) -> ToolView {
    let name = entry.name.clone().or_else(|| def.map(|d| d.name.to_string())).unwrap_or_else(|| id.to_string());
    ToolView {
        id: id.to_string(),
        short_name: entry.name.clone().or_else(|| def.map(|d| d.short().to_string())).unwrap_or_else(|| name.clone()),
        name,
        path: entry.path.clone(),
        parameters: entry
            .parameters
            .clone()
            .unwrap_or_else(|| def.map(|d| own_parameters(d, entry).iter().map(|p| p.to_string()).collect()).unwrap_or_default()),
        working_directory: entry.working_directory.clone(),
        environment: entry.environment.clone(),
        custom: entry.custom,
        hidden: entry.hidden,
        exclusive: entry.exclusive.unwrap_or_else(|| def.is_some_and(|d| d.exclusive)),
        shell: entry.shell.unwrap_or_else(|| def.is_some_and(|d| d.shell)),
        on_start: entry.on_start,
        primary: primary == Some(id),
        running: false,
    }
}

/// The tool's own arguments: those of the program that was found.
fn own_parameters(def: &ToolDef, entry: &ToolEntry) -> &'static [&'static str] {
    match def.linux {
        Some((program, parameters)) if entry.path.as_ref().is_some_and(|p| p.ends_with(program)) => parameters,
        _ => def.parameters,
    }
}

/// The primary tool: the user's pick, else the first found tool that wants
/// to be (upstream `defaultPrimary`, applied when it is discovered).
pub fn primary<'v>(views: &'v [ToolView], chosen: Option<&str>, game: &dyn GameSupport) -> Option<&'v ToolView> {
    match chosen {
        Some(id) => views.iter().find(|v| v.id == id && v.found()),
        None => game
            .tools()
            .iter()
            .filter(|d| d.default_primary)
            .find_map(|d| views.iter().find(|v| v.id == d.id && v.found() && !v.hidden)),
    }
}

/// Look for the supported tools that are installed in the game folder
/// (upstream `discoverRelativeTools`): a tool is found where all its required
/// files are, at the game folder or below it (FNIS sits deep in `Data`).
/// Tools found by hand or by the user stay as they are; one whose executable
/// is gone is looked for again. Returns the entries that changed.
pub fn discover(game: &dyn GameSupport, game_dir: &Path, entries: &GameTools) -> Vec<(String, ToolEntry)> {
    let wanted: Vec<&ToolDef> = game
        .tools()
        .iter()
        .filter(|def| def.relative)
        .filter(|def| {
            let entry = entries.get(def.id);
            !entry.is_some_and(|e| e.manual) && !entry.and_then(|e| e.path.as_ref()).is_some_and(|p| p.is_file())
        })
        .collect();
    if wanted.is_empty() || !game_dir.is_dir() {
        return Vec::new();
    }
    let mut found: BTreeMap<&str, PathBuf> = BTreeMap::new();
    // Usually right at the game folder: no need to walk it.
    for def in &wanted {
        if let Some(exe) = tool_at(def, game_dir) {
            found.insert(def.id, exe);
        }
    }
    let missing: Vec<&ToolDef> = wanted.iter().copied().filter(|d| !found.contains_key(d.id)).collect();
    if !missing.is_empty() {
        for file in walkdir::WalkDir::new(game_dir).min_depth(1).into_iter().filter_map(Result::ok) {
            if !file.file_type().is_file() {
                continue;
            }
            let Ok(relative) = file.path().strip_prefix(game_dir) else { continue };
            let relative = relative.to_string_lossy().replace('\\', "/").to_lowercase();
            for def in &missing {
                if found.contains_key(def.id) {
                    continue;
                }
                let Some(first) = def.required_files.first() else { continue };
                let suffix = first.to_lowercase();
                let Some(prefix) = relative.strip_suffix(&suffix) else { continue };
                if !(prefix.is_empty() || prefix.ends_with('/')) {
                    continue;
                }
                // The folder the required file's path starts from, as it is on disk.
                let Some(root) = file.path().ancestors().nth(first.split('/').count()) else { continue };
                if let Some(exe) = tool_at(def, root) {
                    found.insert(def.id, exe);
                }
            }
            if found.len() == wanted.len() {
                break;
            }
        }
    }
    wanted
        .iter()
        .filter_map(|def| {
            let path = found.remove(def.id);
            let mut entry = entries.get(def.id).cloned().unwrap_or_default();
            if entry.path == path {
                return None;
            }
            entry.path = path;
            Some((def.id.to_string(), entry))
        })
        .collect()
}

/// The tool's executable if all its required files are under `root`.
fn tool_at(def: &ToolDef, root: &Path) -> Option<PathBuf> {
    let under = |rel: &str| crate::spelling::on_disk(root, rel);
    if let Some(program) = def.linux.filter(|_| cfg!(target_os = "linux")).map(|(program, _)| under(program)).filter(|p| p.is_file()) {
        return Some(program);
    }
    if !def.required_files.iter().all(|f| under(f).exists()) {
        return None;
    }
    def.executables.iter().map(|e| under(e)).find(|p| p.is_file())
}

/// How to start a tool (upstream `StarterInfo`).
#[derive(Debug, Clone, PartialEq)]
pub struct Launch {
    pub exe: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
    pub shell: bool,
}

impl Launch {
    pub fn of(view: &ToolView) -> Option<Launch> {
        let exe = view.path.clone()?;
        let cwd = view
            .working_directory
            .clone()
            .filter(|d| !d.as_os_str().is_empty())
            .or_else(|| exe.parent().map(Path::to_path_buf))
            .unwrap_or_default();
        Some(Launch { exe, args: view.parameters.clone(), cwd, env: view.environment.clone(), shell: view.shell })
    }

    pub fn command(&self) -> std::process::Command {
        let mut command = if self.shell && cfg!(windows) {
            // Upstream's `shell: true`: the command line goes through cmd.exe.
            let mut c = std::process::Command::new("cmd");
            c.arg("/C").arg(&self.exe);
            c
        } else {
            std::process::Command::new(&self.exe)
        };
        command.args(&self.args).current_dir(&self.cwd).envs(&self.env);
        command
    }
}

/// The command that starts a tool of the game in `game_dir`, and the program
/// to watch for: a script with its interpreter, a Windows program on Linux in
/// the game's Proton.
pub fn command(launch: &Launch, game_dir: &Path) -> Result<(std::process::Command, PathBuf)> {
    if !cfg!(windows)
        && let Some((program, args)) = windows_program(launch)
    {
        let command = crate::runtime::windows_command(game_dir, &program, &args, &launch.cwd, &launch.env)?;
        return Ok((command, launch.exe.clone()));
    }
    let (mut command, program) = crate::interpreters::command(launch)?;
    if let Runtime::Native = crate::runtime::of(game_dir) {
        crate::runtime::prepare_native(&mut command, game_dir, &launch.exe, &launch.env);
    }
    Ok((command, program))
}

/// What to run in Wine for a Windows tool: itself, or its interpreter.
fn windows_program(launch: &Launch) -> Option<(PathBuf, Vec<String>)> {
    let script = |program: &str, first: &[&str]| {
        let args = first.iter().map(|a| a.to_string()).chain([crate::runtime::windows_path(&launch.exe)]).chain(launch.args.iter().cloned());
        Some((PathBuf::from(program), args.collect()))
    };
    match launch.exe.extension()?.to_string_lossy().to_lowercase().as_str() {
        "exe" => Some((launch.exe.clone(), launch.args.clone())),
        "bat" | "cmd" => script("cmd.exe", &["/C"]),
        "vbs" => script("cscript.exe", &[]),
        _ => None,
    }
}

/// Split a command line the way Windows programs read it: spaces separate
/// arguments, double quotes group them.
pub fn split_command_line(line: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut started = false;
    for c in line.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            c if c.is_whitespace() && !quoted => {
                if started {
                    args.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            c => {
                current.push(c);
                started = true;
            }
        }
    }
    if started {
        args.push(current);
    }
    args
}

/// The arguments as one line, quoting those with spaces.
pub fn join_command_line(args: &[String]) -> String {
    args.iter()
        .map(|a| if a.is_empty() || a.contains(char::is_whitespace) { format!("\"{a}\"") } else { a.clone() })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::games::skyrimse::SkyrimSE;

    fn touch(root: &Path, rel: &str) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"x").unwrap();
    }

    #[test]
    fn finds_skyrim_tools_in_the_game_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let game = tmp.path();
        touch(game, "SkyrimSE.exe");
        touch(game, "skse64_loader.exe");
        touch(game, "Data/tools/GenerateFNIS_for_Users/GenerateFNISForUsers.exe");
        touch(game, "Data/CalienteTools/BodySlide/BodySlide.exe");
        touch(game, "Data/CalienteTools/BodySlide/BodySlide x64.exe");
        let mut entries = GameTools::new();
        entries.extend(discover(&SkyrimSE, game, &entries));
        let path = |id: &str| entries.get(id).and_then(|e| e.path.clone());
        assert_eq!(path("skse64"), Some(game.join("skse64_loader.exe")));
        assert_eq!(path("FNIS"), Some(game.join("Data/tools/GenerateFNIS_for_Users").join("GenerateFNISForUsers.exe")));
        assert_eq!(path("bodyslide"), Some(game.join("Data/CalienteTools/BodySlide/BodySlide x64.exe")), "64-bit first");
        assert_eq!(path("creation-kit-64"), None);
        assert!(!entries.contains_key("SSEEdit"), "installed elsewhere: not looked for");

        // Found ones are not looked for again; a removed one is dropped.
        assert!(discover(&SkyrimSE, game, &entries).is_empty());
        std::fs::remove_file(game.join("skse64_loader.exe")).unwrap();
        let changed = discover(&SkyrimSE, game, &entries);
        assert_eq!(changed, [("skse64".to_string(), ToolEntry::default())]);
    }

    #[test]
    fn skse_is_primary_unless_the_user_picked_another() {
        let mut entries = GameTools::new();
        entries.insert("skse64".into(), ToolEntry { path: Some("G/skse64_loader.exe".into()), ..Default::default() });
        entries.insert(
            "mine".into(),
            ToolEntry { name: Some("My Tool".into()), path: Some("C/my.exe".into()), custom: true, ..Default::default() },
        );
        let views = list(&SkyrimSE, &entries, None);
        assert_eq!(views.iter().map(|v| v.id.as_str()).collect::<Vec<_>>(), [
            "SSEEdit",
            "WryeBash",
            "FNIS",
            "skse64",
            "bodyslide",
            "creation-kit-64",
            "mine"
        ]);
        assert_eq!(views[3].short_name, "SKSE64");
        assert!(views[3].exclusive && !views[0].found());
        assert_eq!(primary(&views, None, &SkyrimSE).map(|v| v.id.as_str()), Some("skse64"));
        assert_eq!(primary(&views, Some("mine"), &SkyrimSE).map(|v| v.id.as_str()), Some("mine"));
        // A pick that is not found starts the game itself.
        assert_eq!(primary(&views, Some("SSEEdit"), &SkyrimSE), None);
    }

    #[test]
    fn launch_uses_the_tools_folder_and_arguments() {
        let view = ToolView {
            parameters: vec!["-modded".into()],
            ..list(&crate::games::cyberpunk2077::Cyberpunk2077, &GameTools::new(), None).remove(0)
        };
        assert!(Launch::of(&view).is_none(), "not found");
        let view = ToolView { path: Some(PathBuf::from("G").join("bin").join("x64").join("Cyberpunk2077.exe")), ..view };
        let launch = Launch::of(&view).unwrap();
        assert_eq!(launch.cwd, PathBuf::from("G").join("bin").join("x64"));
        assert_eq!(launch.args, ["-modded"]);
    }

    #[test]
    fn windows_tools_and_scripts_run_in_wine() {
        let launch = |exe: &str| Launch { exe: exe.into(), args: vec!["-x".into()], cwd: "/g".into(), env: Default::default(), shell: false };
        assert_eq!(windows_program(&launch("/g/Tool.EXE")).unwrap(), ("/g/Tool.EXE".into(), vec!["-x".to_string()]));
        assert_eq!(
            windows_program(&launch("/g/run it.bat")).unwrap(),
            ("cmd.exe".into(), ["/C", "Z:\\g\\run it.bat", "-x"].map(String::from).to_vec())
        );
        assert_eq!(windows_program(&launch("/g/a.vbs")).unwrap().0, Path::new("cscript.exe"));
        assert!(windows_program(&launch("/g/StardewModdingAPI")).is_none() && windows_program(&launch("/g/a.py")).is_none());
    }

    #[test]
    fn command_lines_split_and_join() {
        assert_eq!(split_command_line(r#"-a  "two words" -b"#), ["-a", "two words", "-b"]);
        assert_eq!(split_command_line(r#""" x"#), ["", "x"]);
        assert!(split_command_line("   ").is_empty());
        let args = vec!["-a".to_string(), "two words".to_string()];
        assert_eq!(split_command_line(&join_command_line(&args)), args);
    }
}
