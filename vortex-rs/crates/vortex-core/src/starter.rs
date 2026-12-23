//! Starting the game and its tools, and the tool settings the Tools page
//! edits. Ports `util/StarterInfo.ts` (how something is started), the
//! starter dashlet and Tools page state (primary tool, pins, the user's own
//! tools), `GameModeManager`'s tool discovery hooks and `ProcessMonitor`
//! (what is running, so nothing deploys under a running game).

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};

use crate::engine::{Engine, Level};
use crate::games::GameSupport;
use crate::gamestore::Store;
use crate::tools::{self, Launch, OnStart, ToolEntry};

/// Upstream's `MAX_PINNED_TOOLS`.
pub const MAX_PINNED_TOOLS: usize = 10;

/// Something started from here that may still be running.
pub(crate) struct Running {
    /// The tool's id; `None` for the game itself.
    id: Option<String>,
    exe: PathBuf,
    exclusive: bool,
    started: Instant,
    /// Counts as running this long even before its process shows up (a store
    /// or a loader starts the game a moment later).
    grace: Duration,
}

/// Something was started: the window minimizes or closes if the tool asks
/// for it (upstream `onStart`).
#[derive(Debug, Clone, PartialEq)]
pub struct Started {
    /// Counts up with each start.
    pub seq: u64,
    /// The tool's id; `None` for the game.
    pub tool: Option<String>,
    pub on_start: OnStart,
}

/// What the edit dialog saves (upstream `ToolEditDialog`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ToolEdit {
    pub name: String,
    pub path: Option<PathBuf>,
    pub parameters: Vec<String>,
    pub working_directory: Option<PathBuf>,
    pub environment: BTreeMap<String, String>,
    pub on_start: OnStart,
    pub shell: bool,
}

impl Engine {
    /// The active game's tools, from the settings and what is running.
    pub(crate) fn refresh_tools(&self) {
        let Some(game) = self.game() else { return };
        let running: HashSet<String> = self.running.lock().iter().filter_map(|r| r.id.clone()).collect();
        let game_running = self.running.lock().iter().any(|r| r.exclusive);
        self.mutate(|s| {
            let id = game.id();
            let entries = s.settings.tools.get(id).cloned().unwrap_or_default();
            let chosen = s.settings.primary_tool.get(id).cloned().flatten();
            let mut views = tools::list(game.as_ref(), &entries, chosen.as_deref());
            for view in &mut views {
                view.running = running.contains(&view.id);
            }
            s.primary_tool = chosen.filter(|c| views.iter().any(|v| &v.id == c && v.found() && !v.hidden));
            s.pinned_tools = s.settings.pinned_tools.get(id).cloned().unwrap_or_default();
            s.pinned_tools.retain(|p| views.iter().any(|v| &v.id == p && !v.hidden));
            s.tools = views;
            s.game_running = game_running;
        });
    }

    /// Look for the active game's tools (upstream on game activation and
    /// after every deployment and purge), then let a found tool that wants to
    /// be primary become it (SKSE), and drop a primary tool that is gone.
    pub(crate) fn discover_tools(self: &Arc<Self>) {
        let this = self.clone();
        self.spawn(async move {
            let Some(game) = this.game() else { return Ok(()) };
            let Some(game_dir) = this.game_dir() else {
                this.refresh_tools();
                return Ok(());
            };
            let id = game.id().to_string();
            let entries = this.snapshot().settings.tools.get(&id).cloned().unwrap_or_default();
            let g = game.clone();
            let changed = tokio::task::spawn_blocking(move || tools::discover(g.as_ref(), &game_dir, &entries)).await?;
            let (save, missing) = this.mutate(|s| {
                let mut dirty = !changed.is_empty();
                let entries = s.settings.tools.entry(id.clone()).or_default();
                entries.extend(changed);
                let entries = entries.clone();
                let current = s.settings.primary_tool.get(&id);
                let (setting, missing) = settle_primary(game.as_ref(), &entries, current);
                if setting.as_ref() != current {
                    match setting {
                        Some(setting) => s.settings.primary_tool.insert(id.clone(), setting),
                        None => s.settings.primary_tool.remove(&id),
                    };
                    dirty = true;
                }
                (dirty, missing)
            });
            if let Some(name) = missing {
                this.notify(Level::Warning, format!("{name} is missing"));
            }
            if save {
                this.snapshot().settings.save(&this.paths)?;
            }
            this.refresh_tools();
            this.refresh_tool_icons();
            Ok(())
        });
    }

    fn change_tool_settings(&self, change: impl FnOnce(&mut crate::state::Settings, &str)) {
        let Some(game) = self.game() else { return };
        self.mutate(|s| change(&mut s.settings, game.id()));
        if let Err(e) = self.snapshot().settings.save(&self.paths) {
            tracing::error!("saving settings: {e:#}");
        }
        self.refresh_tools();
    }

    /// "Set as default launcher" (`Some`) or "Remove default launcher" (`None`:
    /// Play starts the game).
    pub fn set_primary_tool(&self, id: Option<&str>) {
        self.change_tool_settings(|s, game| {
            s.primary_tool.insert(game.to_string(), id.map(str::to_string));
            if let Some(id) = id
                && let Some(pins) = s.pinned_tools.get_mut(game)
            {
                pins.retain(|p| p != id);
            }
        });
    }

    /// "Pin tool" / "Unpin tool": at most [`MAX_PINNED_TOOLS`].
    pub fn toggle_pinned_tool(&self, id: &str) {
        self.change_tool_settings(|s, game| {
            let pins = s.pinned_tools.entry(game.to_string()).or_default();
            if let Some(at) = pins.iter().position(|p| p == id) {
                pins.remove(at);
            } else if pins.len() < MAX_PINNED_TOOLS {
                pins.push(id.to_string());
            }
        });
    }

    /// "Move up" / "Move down" among the pinned tools.
    pub fn move_pinned_tool(&self, id: &str, up: bool) {
        self.change_tool_settings(|s, game| {
            let Some(pins) = s.pinned_tools.get_mut(game) else { return };
            let Some(at) = pins.iter().position(|p| p == id) else { return };
            let to = if up { at.checked_sub(1) } else { (at + 1 < pins.len()).then_some(at + 1) };
            if let Some(to) = to {
                pins.swap(at, to);
            }
        });
    }

    /// "Delete": the user's own tools are deleted, supported ones hidden
    /// (upstream `setToolVisible(false)`).
    pub fn remove_tool(&self, id: &str) {
        self.change_tool_settings(|s, game| {
            let entries = s.tools.entry(game.to_string()).or_default();
            match entries.get_mut(id) {
                Some(entry) if entry.custom => {
                    entries.remove(id);
                }
                Some(entry) => entry.hidden = true,
                None => {
                    entries.insert(id.to_string(), ToolEntry { hidden: true, ..Default::default() });
                }
            }
            if let Some(pins) = s.pinned_tools.get_mut(game) {
                pins.retain(|p| p != id);
            }
            if s.primary_tool.get(game).is_some_and(|p| p.as_deref() == Some(id)) {
                s.primary_tool.insert(game.to_string(), None);
            }
        });
    }

    /// Bring a deleted supported tool back (upstream's "Add Tool" menu lists them).
    pub fn show_tool(&self, id: &str) {
        self.change_tool_settings(|s, game| {
            if let Some(entry) = s.tools.get_mut(game).and_then(|t| t.get_mut(id)) {
                entry.hidden = false;
            }
        });
    }

    /// Save the edit dialog: `id` `None` adds a new tool. Returns its id.
    pub fn save_tool(&self, id: Option<&str>, edit: ToolEdit) -> String {
        let id = id.map(str::to_string).unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string()[..12].to_string());
        let supported = self.game().is_some_and(|g| g.tools().iter().any(|d| d.id == id));
        // A new program gets its own icon (upstream extracts it on picking the exe).
        if self.snapshot().tools.iter().any(|t| t.id == id && t.path != edit.path) {
            self.forget_tool_icon(&id);
        }
        self.change_tool_settings(|s, game| {
            let entry = s.tools.entry(game.to_string()).or_default().entry(id.clone()).or_default();
            *entry = ToolEntry {
                name: Some(edit.name.trim().to_string()).filter(|n| !n.is_empty()),
                path: edit.path,
                parameters: Some(edit.parameters),
                working_directory: edit.working_directory,
                environment: edit.environment,
                hidden: false,
                custom: !supported,
                manual: true,
                shell: Some(edit.shell),
                exclusive: entry.exclusive,
                on_start: edit.on_start,
            };
        });
        id
    }

    /// Play: the primary tool, or the game. With `deploy_first`, pending
    /// changes are applied before (the "Pending deployment" question's Deploy).
    pub fn play(self: &Arc<Self>, deploy_first: bool) {
        let primary = self.snapshot().primary_tool.clone();
        self.start(primary, deploy_first);
    }

    /// Run a tool ("Launch tool").
    pub fn start_tool(self: &Arc<Self>, id: &str, deploy_first: bool) {
        self.start(Some(id.to_string()), deploy_first);
    }

    fn start(self: &Arc<Self>, tool: Option<String>, deploy_first: bool) {
        let this = self.clone();
        self.spawn(async move {
            if deploy_first {
                this.deploy_now().await?;
            }
            let game = this.game().ok_or_else(|| anyhow!("no game selected"))?;
            let (dir, store) = {
                let s = this.snapshot();
                let g = s.game.as_ref().ok_or_else(|| anyhow!("no game"))?;
                (g.dir.clone().ok_or_else(|| anyhow!("{} installation not found", game.name()))?, g.store.clone())
            };
            let game_exe = game.executable_in(&dir);
            let on_start = match &tool {
                None => {
                    this.start_game(game.as_ref(), &dir, store)?;
                    // A store starts it a moment later.
                    this.track(None, game_exe, true, Duration::from_secs(30));
                    OnStart::Nothing
                }
                Some(id) => {
                    let view = this.snapshot().tools.iter().find(|v| &v.id == id).cloned().ok_or_else(|| anyhow!("unknown tool {id}"))?;
                    let mut launch = Launch::of(&view).ok_or_else(|| anyhow!("{} is not set up: edit it to choose its program", view.name))?;
                    // `{PROFILE_PATH}` and the like (upstream `tool_variables_base`).
                    let vars = this.tool_variables(&launch, &dir);
                    launch.args = launch.args.iter().map(|a| crate::tool_variables::apply(a, &vars)).collect();
                    // Scripts run with their interpreter (`interpreters.rs`).
                    let (mut command, program) = match tools::command(&launch, &dir) {
                        Ok(c) => c,
                        Err(e) => match e.downcast_ref() {
                            Some(missing) => {
                                this.missing_interpreter(missing);
                                return Ok(());
                            }
                            None => return Err(e.context(format!("Failed to run tool {}", view.name))),
                        },
                    };
                    command.spawn().with_context(|| format!("Failed to run tool {}", view.name))?;
                    tracing::info!(tool = view.id, exe = %launch.exe.display(), args = ?launch.args, "started tool");
                    this.track(Some(view.id.clone()), program, view.exclusive, Duration::from_secs(3));
                    if view.exclusive {
                        // Loaders such as SKSE start the game and exit.
                        this.track(None, game_exe, true, Duration::from_secs(20));
                    }
                    view.on_start
                }
            };
            this.mutate(|s| {
                let seq = s.started.as_ref().map_or(1, |st| st.seq + 1);
                s.started = Some(Started { seq, tool, on_start });
            });
            Ok(())
        });
    }

    /// The game itself (upstream `StarterInfo` for the game): through its
    /// store's launcher when the game requires it (`requiresLauncher`: Epic
    /// for Skyrim), else its exe with the game's arguments and environment,
    /// as upstream does for Steam and GOG copies too.
    ///
    /// On Linux and the Mac Steam starts the games in its libraries, so they
    /// get its overlay, controller layout and cloud saves; any other folder
    /// is run as it is.
    fn start_game(&self, game: &dyn GameSupport, dir: &std::path::Path, store: Option<Store>) -> Result<()> {
        let ids = game.store_ids();
        let steam_url = |app: &str| match game.parameters_in(dir) {
            [] => format!("steam://run/{app}"),
            args => format!("steam://run/{app}//{}/", args.join(" ")),
        };
        if cfg!(any(target_os = "linux", target_os = "macos")) {
            let exe = game.executable_in(dir);
            let cwd = exe.parent().unwrap_or(dir);
            let args: Vec<String> = game.parameters_in(dir).iter().map(|p| p.to_string()).collect();
            // Steam doesn't pass on which of the game's libraries Wine has to take.
            let direct = cfg!(target_os = "linux") && !crate::runtime::dll_overrides(&exe).is_empty();
            let libraries = crate::gamestore::steam::libraries();
            match crate::runtime::steam_launches(dir, &libraries).filter(|_| !direct) {
                Some(app) => crate::ipc::open_url(&steam_url(&app)).context("Steam could not be started")?,
                None => {
                    let mut command = crate::runtime::game_program(dir, &exe, &args, cwd)?;
                    command.envs(game.environment().iter().copied());
                    command.spawn().with_context(|| format!("starting {}", exe.display()))?;
                }
            }
            self.notify(Level::Info, format!("Starting {}", game.name()));
            return Ok(());
        }
        let launcher = store.filter(|s| game.requires_launcher(s));
        let epic = ids.epic_app_name.filter(|_| launcher == Some(Store::Epic));
        // Steam's launcher (upstream `{ launcher: "steam" }`: Dark Souls, Kenshi, RimWorld…).
        let steam = ids.steam_app_id.filter(|_| launcher == Some(Store::Steam));
        // Xbox copies start through the Xbox app (upstream `launcher: "xbox"`).
        let xbox = game.xbox().filter(|_| launcher == Some(Store::Xbox));
        if let Some(id) = xbox {
            crate::gamestore::xbox::launch(id)?;
        } else if let Some(app) = epic {
            crate::ipc::open_url(&format!("com.epicgames.launcher://apps/{app}?action=launch&silent=true"))?;
        } else if let Some(app) = steam {
            crate::ipc::open_url(&steam_url(app))?;
        } else {
            let exe = game.executable_in(dir);
            std::process::Command::new(&exe)
                .args(game.parameters_in(dir))
                .envs(game.environment().iter().copied())
                .current_dir(exe.parent().unwrap_or(dir))
                .spawn()
                .with_context(|| format!("starting {}", exe.display()))?;
        }
        self.notify(Level::Info, format!("Starting {}", game.name()));
        Ok(())
    }

    /// Note something as running and watch it until its process is gone.
    fn track(self: &Arc<Self>, id: Option<String>, exe: PathBuf, exclusive: bool, grace: Duration) {
        {
            let mut running = self.running.lock();
            if running.is_empty() {
                // Script extender logs from before don't count.
                self.extender_launched();
            }
            running.retain(|r| !(r.id == id && same_path(&r.exe, &exe)));
            running.push(Running { id, exe, exclusive, started: Instant::now(), grace });
        }
        self.refresh_tools();
        if self.monitoring.swap(true, Ordering::AcqRel) {
            return;
        }
        let this = self.clone();
        self.spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(2)).await;
                let processes = tokio::task::spawn_blocking(running_executables).await.unwrap_or_default();
                let (changed, empty) = {
                    let mut running = this.running.lock();
                    let before = running.len();
                    // Upstream's ProcessMonitor: the game is looked for among all
                    // processes, a tool among those started from here.
                    running.retain(|r| {
                        let seen = if r.id.is_some() { &processes.ours } else { &processes.all };
                        r.started.elapsed() < r.grace || seen.contains(&path_key(&r.exe))
                    });
                    (running.len() != before, running.is_empty())
                };
                if changed {
                    this.refresh_tools();
                }
                if changed && empty {
                    // Everything started from here has stopped: what did the script extender say?
                    this.check_extender_errors();
                }
                if empty {
                    this.monitoring.store(false, Ordering::Release);
                    // Something may have been started in between.
                    if this.running.lock().is_empty() || this.monitoring.swap(true, Ordering::AcqRel) {
                        return Ok(());
                    }
                }
            }
        });
    }

    /// Upstream refuses to deploy or purge while the game or an exclusive tool runs.
    pub(crate) fn refuse_while_running(&self) -> Result<()> {
        if self.running.lock().iter().any(|r| r.exclusive) {
            bail!("Can't deploy while the game or a tool is running");
        }
        Ok(())
    }
}

/// The primary tool setting after discovery (`current` is the stored one:
/// no entry, `None` for the game by the user's choice, or a tool), and the
/// name of a primary tool that went missing.
///
/// Upstream's "primary-tool" check forgets a primary tool that can't be
/// started; then, while the user has not chosen, the first found tool that
/// wants to be primary (`defaultPrimary`: SKSE) becomes it.
fn settle_primary(
    game: &dyn GameSupport,
    entries: &tools::GameTools,
    current: Option<&Option<String>>,
) -> (Option<Option<String>>, Option<String>) {
    let views = tools::list(game, entries, None);
    let mut setting = current.cloned();
    let mut missing = None;
    if let Some(Some(id)) = &setting
        && let Some(view) = views.iter().find(|v| &v.id == id)
        && !view.path.as_ref().is_some_and(|p| p.is_file())
    {
        missing = Some(view.name.clone());
        setting = None;
    }
    if setting.is_none()
        && let Some(default) = tools::primary(&views, None, game)
    {
        setting = Some(Some(default.id.clone()));
    }
    (setting, missing)
}

fn path_key(path: &std::path::Path) -> String {
    path.to_string_lossy().replace('/', "\\").to_lowercase()
}

fn same_path(a: &std::path::Path, b: &std::path::Path) -> bool {
    path_key(a) == path_key(b)
}

/// The executables of the running processes, as [`path_key`]s.
#[derive(Default)]
struct Processes {
    all: HashSet<String>,
    /// Those of this process's descendants.
    ours: HashSet<String>,
}

#[cfg(windows)]
fn running_executables() -> Processes {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };

    // pid → (parent pid, executable)
    let mut table: std::collections::HashMap<u32, (u32, Option<String>)> = std::collections::HashMap::new();
    // SAFETY: plain Win32 calls on owned buffers; every handle opened is closed.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return Processes::default();
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snapshot, &mut entry) != 0;
        while more {
            let mut exe = None;
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, entry.th32ProcessID);
            if !process.is_null() {
                let mut buffer = [0u16; 1024];
                let mut size = buffer.len() as u32;
                if QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, buffer.as_mut_ptr(), &mut size) != 0 {
                    let path = String::from_utf16_lossy(&buffer[..size as usize]);
                    exe = Some(path_key(std::path::Path::new(&path)));
                }
                CloseHandle(process);
            }
            table.insert(entry.th32ProcessID, (entry.th32ParentProcessID, exe));
            more = Process32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
    }
    let me = std::process::id();
    let descends = |mut pid: u32| {
        // Bounded: parent ids can be reused and form a loop.
        for _ in 0..64 {
            match table.get(&pid) {
                Some(&(parent, _)) if parent == me => return true,
                Some(&(parent, _)) if parent != 0 && parent != pid => pid = parent,
                _ => return false,
            }
        }
        false
    };
    let mut processes = Processes::default();
    for (&pid, (_, exe)) in &table {
        let Some(exe) = exe else { continue };
        if descends(pid) {
            processes.ours.insert(exe.clone());
        }
        processes.all.insert(exe.clone());
    }
    processes
}

/// From `/proc`: each process's program, and the files its command line names
/// (a script's interpreter, Proton and Wine name the program they run; Wine
/// as `Z:\...`). Programs in Proton aren't descendants of this process.
#[cfg(target_os = "linux")]
fn running_executables() -> Processes {
    let mut all = HashSet::new();
    for process in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let dir = process.path();
        if !process.file_name().to_string_lossy().bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        if let Ok(exe) = std::fs::read_link(dir.join("exe")) {
            all.insert(path_key(&exe));
        }
        let Ok(line) = std::fs::read(dir.join("cmdline")) else { continue };
        for (i, arg) in line.split(|b| *b == 0).enumerate() {
            all.extend(named_in(&String::from_utf8_lossy(arg), i == 0, || std::fs::read_link(dir.join("cwd")).ok()));
        }
    }
    Processes { ours: all.clone(), all }
}

/// On the Mac, each process by its executable.
#[cfg(target_os = "macos")]
fn running_executables() -> Processes {
    let mut all = HashSet::new();
    // SAFETY: plain libproc calls that write into buffers owned here, of the
    // size they are given.
    unsafe {
        let count = libc::proc_listallpids(std::ptr::null_mut(), 0);
        // Room for programs that start in between.
        let mut pids = vec![0 as libc::pid_t; usize::try_from(count).unwrap_or(0) + 64];
        let size = (pids.len() * size_of::<libc::pid_t>()) as libc::c_int;
        let count = libc::proc_listallpids(pids.as_mut_ptr().cast(), size);
        pids.truncate(usize::try_from(count).unwrap_or(0));
        let mut path = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        for pid in pids {
            let len = libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32);
            if let Some(name) = usize::try_from(len).ok().filter(|l| *l > 0).and_then(|l| path.get(..l)) {
                all.insert(path_key(std::path::Path::new(&*String::from_utf8_lossy(name))));
            }
        }
    }
    Processes { ours: all.clone(), all }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn running_executables() -> Processes {
    Processes::default()
}

/// The file one word of a command line names, as a [`path_key`]. A program
/// (the first word) can be given by its name alone, in the folder it runs in.
#[cfg(any(target_os = "linux", test))]
fn named_in(word: &str, program: bool, cwd: impl Fn() -> Option<PathBuf>) -> Option<String> {
    let unix = match word.get(..2) {
        Some(drive) if drive.eq_ignore_ascii_case("z:") => word[2..].replace('\\', "/"),
        _ => word.to_string(),
    };
    if unix.starts_with('/') {
        return Some(path_key(std::path::Path::new(&unix)));
    }
    let name = unix.trim_start_matches("./").trim_start_matches(".\\");
    (program && !name.is_empty() && !name.contains(['/', '\\', ':'])).then(|| cwd().map(|d| path_key(&d.join(name)))).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::games::skyrimse::SkyrimSE;
    use crate::state::{AppPaths, Settings};
    use crate::tools::GameTools;

    #[test]
    fn sees_its_own_process() {
        let me = std::env::current_exe().unwrap();
        let processes = running_executables();
        assert!(processes.all.contains(&path_key(&me)));
        assert!(!cfg!(windows) || !processes.ours.contains(&path_key(&me)), "itself is not its own child");
    }

    #[test]
    fn programs_in_proton_are_recognised_by_their_command_line() {
        let exe = path_key(std::path::Path::new("/home/deck/common/Skyrim Special Edition/SkyrimSE.exe"));
        let cwd = || Some(PathBuf::from("/home/deck/common/Skyrim Special Edition"));
        assert_eq!(named_in("Z:\\home\\deck\\common\\Skyrim Special Edition\\SkyrimSE.exe", true, cwd), Some(exe.clone()));
        assert_eq!(named_in("/home/deck/common/Skyrim Special Edition/skyrimse.exe", false, cwd), Some(exe.clone()));
        assert_eq!(named_in("SkyrimSE.exe", true, cwd), Some(exe.clone()));
        assert_eq!(named_in(".\\SkyrimSE.exe", true, cwd), Some(exe));
        assert_eq!(named_in("SkyrimSE.exe", false, cwd), None, "a name among the arguments says nothing");
        assert_eq!(named_in("C:\\windows\\system32\\services.exe", true, cwd), None);
        assert_eq!(named_in("", true, cwd), None);
    }

    #[test]
    fn skse_becomes_primary_until_the_user_chooses_and_a_missing_one_is_dropped() {
        let tmp = tempfile::tempdir().unwrap();
        let skse = tmp.path().join("skse64_loader.exe");
        let fnis = tmp.path().join("GenerateFNISForUsers.exe");
        std::fs::write(&skse, b"x").unwrap();
        let mut entries = GameTools::new();
        entries.insert("skse64".into(), ToolEntry { path: Some(skse.clone()), ..Default::default() });
        entries.insert("FNIS".into(), ToolEntry { path: Some(fnis), ..Default::default() });

        // Nothing chosen: SKSE (`defaultPrimary`).
        assert_eq!(settle_primary(&SkyrimSE, &entries, None), (Some(Some("skse64".into())), None));
        // The user chose the game, or SKSE: kept.
        assert_eq!(settle_primary(&SkyrimSE, &entries, Some(&None)), (Some(None), None));
        assert_eq!(settle_primary(&SkyrimSE, &entries, Some(&Some("skse64".into()))), (Some(Some("skse64".into())), None));
        // A chosen tool whose program is gone is forgotten, so SKSE takes over.
        assert_eq!(
            settle_primary(&SkyrimSE, &entries, Some(&Some("FNIS".into()))),
            (Some(Some("skse64".into())), Some("Fores New Idles in Skyrim".into()))
        );
        // No SKSE either: no setting, Play starts the game.
        std::fs::remove_file(&skse).unwrap();
        entries.get_mut("skse64").unwrap().path = None;
        assert_eq!(settle_primary(&SkyrimSE, &entries, None), (None, None));
    }

    fn wait_for(engine: &Engine, what: &str, ok: impl Fn(&crate::engine::Snapshot) -> bool) {
        let until = Instant::now() + Duration::from_secs(20);
        while !ok(&engine.snapshot()) {
            assert!(Instant::now() < until, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// The Tools page's actions on a fake Cyberpunk folder: discovery, pins,
    /// the default launcher, editing, deleting, and running a harmless tool.
    #[test]
    fn tools_page_actions() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("data");
        let game_dir = tmp.path().join("game");
        for file in ["bin/x64/Cyberpunk2077.exe", "REDprelauncher.exe"] {
            let path = game_dir.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"exe").unwrap();
        }
        let paths = AppPaths { root: root.clone() };
        let mut settings = Settings { active_game: Some("cyberpunk2077".into()), ..Default::default() };
        settings.game_paths.insert("cyberpunk2077".into(), game_dir.clone());
        std::fs::create_dir_all(&root).unwrap();
        settings.save(&paths).unwrap();
        let engine = Engine::with_paths(paths.clone()).unwrap();
        assert_eq!(engine.game_dir().as_deref(), Some(game_dir.as_path()), "must never touch the real game");

        wait_for(&engine, "discovery", |s| s.tools.iter().filter(|t| t.found()).count() == 2);
        let s = engine.snapshot();
        assert_eq!(s.tools.iter().map(|t| (t.id.as_str(), t.found())).collect::<Vec<_>>(), [
            ("V2077-game-exe-modded", true),
            ("REDprelauncher.exe", true),
            ("CyberCat", false)
        ]);
        assert_eq!(s.primary_tool, None, "no tool wants to be primary");
        drop(s);

        // Pins, in order, and moving them.
        engine.toggle_pinned_tool("REDprelauncher.exe");
        engine.toggle_pinned_tool("CyberCat");
        engine.move_pinned_tool("CyberCat", true);
        assert_eq!(engine.snapshot().pinned_tools, ["CyberCat", "REDprelauncher.exe"]);

        // The default launcher leaves the pins.
        engine.set_primary_tool(Some("REDprelauncher.exe"));
        let s = engine.snapshot();
        assert_eq!(s.primary_tool.as_deref(), Some("REDprelauncher.exe"));
        assert_eq!(s.pinned_tools, ["CyberCat"]);
        assert!(s.tools.iter().find(|t| t.id == "REDprelauncher.exe").unwrap().primary);
        drop(s);

        // A supported tool deleted is hidden (and stops being the launcher);
        // it can come back.
        engine.remove_tool("REDprelauncher.exe");
        let s = engine.snapshot();
        assert!(s.tools.iter().find(|t| t.id == "REDprelauncher.exe").unwrap().hidden);
        assert_eq!(s.primary_tool, None);
        assert_eq!(s.settings.primary_tool.get("cyberpunk2077"), Some(&None), "the user's choice: the game");
        drop(s);
        engine.show_tool("REDprelauncher.exe");
        assert!(!engine.snapshot().tools.iter().find(|t| t.id == "REDprelauncher.exe").unwrap().hidden);

        // A tool of the user's own: a harmless program that ends at once.
        let (cmd, parameters) = if cfg!(windows) {
            (std::env::var_os("ComSpec").unwrap_or_else(|| "C:\\Windows\\System32\\cmd.exe".into()), ["/C", "exit"])
        } else {
            ("/bin/sh".into(), ["-c", "exit"])
        };
        let cmd = PathBuf::from(cmd);
        let id = engine.save_tool(None, ToolEdit {
            name: "Quick exit".into(),
            path: Some(cmd.clone()),
            parameters: parameters.map(String::from).to_vec(),
            ..Default::default()
        });
        let mine = engine.snapshot().tools.iter().find(|t| t.id == id).cloned().unwrap();
        assert!(mine.custom && mine.found() && mine.name == "Quick exit");
        assert_eq!(crate::tools::split_command_line(&crate::tools::join_command_line(&mine.parameters)), parameters);

        engine.start_tool(&id, false);
        wait_for(&engine, "the start", |s| s.started.as_ref().is_some_and(|st| st.tool.as_deref() == Some(id.as_str())));
        assert!(engine.snapshot().tools.iter().find(|t| t.id == id).unwrap().running, "counts as running at first");
        wait_for(&engine, "the end", |s| !s.tools.iter().find(|t| t.id == id).unwrap().running);
        assert!(!engine.snapshot().game_running);

        // Saved, and read back by the next run.
        engine.remove_tool(&id);
        assert!(!engine.snapshot().tools.iter().any(|t| t.id == id), "the user's own tool is deleted");
        let saved = Settings::load(&paths);
        assert_eq!(saved.pinned_tools.get("cyberpunk2077").unwrap(), &["CyberCat".to_string()]);
        assert!(saved.tools["cyberpunk2077"]["V2077-game-exe-modded"].path.is_some());
    }
}
