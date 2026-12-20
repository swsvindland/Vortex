//! Table-driven support for the many games upstream registers with little
//! more than `registerGame` (store ids, required files, executable, mod path)
//! plus, for some, a mod type or a small installer. Each game is one
//! [`GameDef`] in [`table::GAMES`]; the logic that does not fit a table
//! (installers, load order files, setup steps) lives in [`installers`] and
//! [`hooks`], one function per upstream function, and [`GenericGame`] turns a
//! definition into a [`GameSupport`].
//!
//! Upstream paths that start in the user's folders (`getVortexPath("documents")`,
//! `appData`, `LocalLow`) are [`Loc`]s, resolved through [`UserDirs`], which
//! `VORTEX_RS_USER_HOME` can point at a fake user folder for testing.

pub mod darkestdungeon;
pub mod hooks;
pub mod installers;
pub mod mcc;
pub mod palworld;
pub mod subnautica;
pub mod table;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use regex::{Regex, RegexBuilder};

use crate::engine::Level;
use crate::games::{DeployContext, GameSupport, ModType, PostDeploy, PurgeContext, ToolDef};
use crate::gamestore::{GameInstall, Store, StoreIds, has_required_files};
use crate::install::{InstallContext, Installer, Instruction, Supported, paths};
use crate::runtime::Runtime;

/// Something to tell the user (a notification).
pub type Notice = (Level, String);

/// A game's setup step, given the game folder and the user's folders.
pub type SetupFn = fn(&Path, &UserDirs) -> Result<Vec<Notice>>;

// ---------------------------------------------------------------------------
// User folders.

/// The user's folders games keep mods and settings in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserDirs {
    pub home: PathBuf,
    pub documents: PathBuf,
    /// `%APPDATA%` (Roaming).
    pub app_data: PathBuf,
    /// `%LOCALAPPDATA%`.
    pub local_app_data: PathBuf,
    /// `AppData\LocalLow` (Unity games).
    pub local_low: PathBuf,
    /// `Documents\My Games`, which `VORTEX_RS_MY_GAMES` replaces as it does
    /// for the Bethesda games' INIs.
    pub my_games: PathBuf,
}

impl UserDirs {
    /// The folders the game in `game_dir` uses: a Windows game on Linux has
    /// its own, in its Proton folder.
    pub fn of(game_dir: &Path) -> Self {
        let proton = match crate::runtime::of(game_dir) {
            Runtime::Windows(game) => game.user_home(),
            Runtime::Native => None,
        };
        Self::from_home(proton)
    }

    /// The user's own folders.
    pub fn current() -> Self {
        Self::from_home(None)
    }

    /// The folders below `windows_home`, else the user's own. The ones under
    /// `VORTEX_RS_USER_HOME` (a fake user folder with `Documents` and
    /// `AppData\{Roaming,Local,LocalLow}`) come before both.
    fn from_home(windows_home: Option<PathBuf>) -> Self {
        let home = std::env::var_os("VORTEX_RS_USER_HOME").filter(|v| !v.is_empty()).map(PathBuf::from).or(windows_home);
        let mut dirs = match home {
            Some(home) => Self::under(&home),
            None => {
                let home = dirs::home_dir().unwrap_or_default();
                let local = dirs::data_local_dir().unwrap_or_else(|| home.join("AppData/Local"));
                let documents = dirs::document_dir().unwrap_or_else(|| home.join("Documents"));
                UserDirs {
                    my_games: documents.join("My Games"),
                    documents,
                    home: home.clone(),
                    // `%APPDATA%`, and `~/.config` on Linux as upstream's `appData`.
                    app_data: dirs::config_dir().unwrap_or_else(|| home.join("AppData/Roaming")),
                    local_low: local.parent().map(|p| p.join("LocalLow")).unwrap_or_else(|| home.join("AppData/LocalLow")),
                    local_app_data: local,
                }
            }
        };
        if let Some(my_games) = std::env::var_os("VORTEX_RS_MY_GAMES").filter(|v| !v.is_empty()) {
            dirs.my_games = PathBuf::from(my_games);
        }
        dirs
    }

    /// The folders of a user whose profile folder is `home`.
    pub fn under(home: &Path) -> Self {
        let documents = home.join("Documents");
        UserDirs {
            home: home.to_path_buf(),
            my_games: documents.join("My Games"),
            documents,
            app_data: home.join("AppData").join("Roaming"),
            local_app_data: home.join("AppData").join("Local"),
            local_low: home.join("AppData").join("LocalLow"),
        }
    }
}

/// Where a [`Loc`] starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Base {
    Game,
    Documents,
    AppData,
    LocalAppData,
    LocalLow,
    /// The home folder (Linux builds).
    Home,
}

/// A folder given relative to the game folder or to one of the user's folders.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Loc {
    pub base: Base,
    /// `/`-separated; `""` for the base itself.
    pub rel: &'static str,
}

impl Loc {
    pub const fn game(rel: &'static str) -> Self {
        Loc { base: Base::Game, rel }
    }
    pub const fn documents(rel: &'static str) -> Self {
        Loc { base: Base::Documents, rel }
    }
    pub const fn app_data(rel: &'static str) -> Self {
        Loc { base: Base::AppData, rel }
    }
    pub const fn local_app_data(rel: &'static str) -> Self {
        Loc { base: Base::LocalAppData, rel }
    }
    pub const fn local_low(rel: &'static str) -> Self {
        Loc { base: Base::LocalLow, rel }
    }

    pub const fn home(rel: &'static str) -> Self {
        Loc { base: Base::Home, rel }
    }

    pub fn resolve(&self, game_dir: &Path) -> PathBuf {
        self.resolve_in(game_dir, &UserDirs::of(game_dir))
    }

    pub fn resolve_in(&self, game_dir: &Path, dirs: &UserDirs) -> PathBuf {
        let (base, rel) = match self.base {
            Base::Game => (game_dir, self.rel),
            Base::Documents => match self.rel.strip_prefix("My Games/") {
                Some(rest) => (dirs.my_games.as_path(), rest),
                None => (dirs.documents.as_path(), self.rel),
            },
            Base::AppData => (dirs.app_data.as_path(), self.rel),
            Base::LocalAppData => (dirs.local_app_data.as_path(), self.rel),
            Base::LocalLow => (dirs.local_low.as_path(), self.rel),
            Base::Home => (dirs.home.as_path(), self.rel),
        };
        join_rel(base, rel)
    }
}

/// `base` joined with a `/`-separated relative path, one component at a time
/// (so the result has the platform's separators throughout), spelled as on disk.
pub fn join_rel(base: &Path, rel: &str) -> PathBuf {
    crate::spelling::on_disk(base, rel)
}

/// `Documents\<rel>` of the game in `game_dir` (for mod type targets).
pub fn documents(game_dir: &Path, rel: &str) -> PathBuf {
    join_rel(&UserDirs::of(game_dir).documents, rel)
}

// ---------------------------------------------------------------------------
// The registry (upstream `winapi.RegGetValue`).

/// A string value under `HKEY_LOCAL_MACHINE` (or `HKEY_CURRENT_USER`).
pub fn registry_value(current_user: bool, key: &str, value: &str) -> Option<String> {
    #[cfg(windows)]
    {
        use winreg::RegKey;
        use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
        let hive = RegKey::predef(if current_user { HKEY_CURRENT_USER } else { HKEY_LOCAL_MACHINE });
        let v: String = hive.open_subkey(key).ok()?.get_value(value).ok()?;
        (!v.is_empty()).then_some(v)
    }
    #[cfg(not(windows))]
    {
        let _ = (current_user, key, value);
        None
    }
}

/// An install folder from a `HKEY_LOCAL_MACHINE` value, if it exists.
pub fn registry_dir(key: &str, value: &str) -> Option<PathBuf> {
    registry_value(false, key, value).map(PathBuf::from).filter(|p| p.is_dir())
}

// ---------------------------------------------------------------------------
// Game definitions.

/// One game, as upstream's `registerGame` call describes it.
pub struct GameDef {
    /// Vortex game id.
    pub id: &'static str,
    /// The name from the extension's `info.json`.
    pub name: &'static str,
    /// Nexus Mods domain: upstream's `details.nexusPageId`, else the game id.
    pub domain: &'static str,
    /// Store ids, every one the extension looks for (the first is the main one).
    pub steam: &'static [&'static str],
    pub gog: &'static [&'static str],
    pub epic: &'static [&'static str],
    /// Other places upstream's `queryPath` looks (registry keys, log files),
    /// tried after the stores.
    pub find: Option<fn() -> Option<PathBuf>>,
    /// Files that must exist in the game folder.
    pub required_files: &'static [&'static str],
    /// The executable; when there are several (one per store's build), the
    /// first one that exists, else the first.
    pub executables: &'static [&'static str],
    /// Where mods of the default type go (upstream `queryModPath`).
    pub mod_path: Loc,
    /// Folders upstream's `setup` creates (`ensureDirWritable`).
    pub ensure_dirs: &'static [Loc],
    pub mod_types: fn() -> Vec<ModType>,
    pub installers: fn() -> Vec<Arc<dyn Installer>>,
    pub tools: &'static [ToolDef],
    pub environment: &'static [(&'static str, &'static str)],
    pub parameters: &'static [&'static str],
    /// Stores whose copies start through the store's launcher (`requiresLauncher`).
    pub launcher: &'static [Store],
    /// The rest of upstream's `setup`, after the folders were created.
    pub setup: Option<SetupFn>,
    /// `modtype-dinput` and `modtype-enb` apply (all games but Factorio).
    pub dinput: bool,
    pub after_deploy: Option<fn(&DeployContext) -> Result<PostDeploy>>,
    pub after_purge: Option<fn(&PurgeContext) -> Result<PostDeploy>>,
    /// Mod types that are installed but not deployed.
    pub undeployed: &'static [&'static str],
    /// Upstream `getGameVersion`, when it isn't the executable's version.
    pub version: Option<fn(&Path) -> Option<String>>,
    /// A mod path that depends on what is installed (instead of `mod_path`).
    pub mod_dir: Option<fn(&Path, &UserDirs) -> PathBuf>,
    /// Each mod's own folder for games that don't merge mods
    /// (`mergeMods`), from the mod type and the mod's id.
    pub subdir: Option<fn(&str, &str) -> Option<String>>,
    /// The game's own Linux build, when upstream supports it.
    pub linux: Option<LinuxBuild>,
    /// How much of the upstream extension is ported (for the docs and tests).
    pub support: Support,
}

/// What is different in a game's Linux build.
#[derive(Debug, Clone, Copy)]
pub struct LinuxBuild {
    pub required_files: &'static [&'static str],
    pub executable: &'static str,
    /// Where mods go, when that is somewhere else.
    pub mod_path: Option<Loc>,
}

impl LinuxBuild {
    pub const fn new(executable: &'static str, required_files: &'static [&'static str]) -> Self {
        LinuxBuild { required_files, executable, mod_path: None }
    }
}

/// How much of a game's upstream extension the port covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Support {
    /// Everything that changes where files go.
    Full,
    /// Detection and installs work; the reason says what is left out.
    Basic(&'static str),
}

fn no_mod_types() -> Vec<ModType> {
    Vec::new()
}

fn no_installers() -> Vec<Arc<dyn Installer>> {
    Vec::new()
}

impl GameDef {
    /// For `..GameDef::DEFAULT` in the table.
    pub const DEFAULT: GameDef = GameDef {
        id: "",
        name: "",
        domain: "",
        steam: &[],
        gog: &[],
        epic: &[],
        find: None,
        required_files: &[],
        executables: &[],
        mod_path: Loc::game(""),
        ensure_dirs: &[],
        mod_types: no_mod_types,
        installers: no_installers,
        tools: &[],
        environment: &[],
        parameters: &[],
        launcher: &[],
        setup: None,
        dinput: true,
        after_deploy: None,
        after_purge: None,
        undeployed: &[],
        version: None,
        mod_dir: None,
        subdir: None,
        linux: None,
        support: Support::Full,
    };
}

/// A [`GameDef`] as a [`GameSupport`].
pub struct GenericGame(pub &'static GameDef);

/// Every table game.
pub fn all() -> Vec<Arc<dyn GameSupport>> {
    table::GAMES.iter().map(|d| Arc::new(GenericGame(d)) as Arc<dyn GameSupport>).collect()
}

impl GenericGame {
    /// The Linux build, when that is what `game_dir` holds.
    pub fn linux_build(&self, game_dir: &Path) -> Option<&'static LinuxBuild> {
        let there = |exe: &&str| join_rel(game_dir, exe).is_file();
        self.0.linux.as_ref().filter(|l| there(&l.executable) && !self.0.executables.iter().any(there))
    }

    /// Folders `setup` creates: the Linux build's mod folder instead of the table's.
    fn folders(&self, game_dir: &Path) -> Vec<Loc> {
        match self.linux_build(game_dir).and_then(|l| l.mod_path) {
            Some(mods) => vec![mods],
            None => self.0.ensure_dirs.to_vec(),
        }
    }

    /// `setup` with the user's folders given (tests use fake ones).
    pub fn setup_in(&self, game_dir: &Path, dirs: &UserDirs) -> Result<Vec<Notice>> {
        for dir in self.folders(game_dir) {
            let path = dir.resolve_in(game_dir, dirs);
            std::fs::create_dir_all(&path).map_err(|e| anyhow::anyhow!("creating {}: {e}", path.display()))?;
        }
        match self.0.setup {
            Some(f) => f(game_dir, dirs),
            None => Ok(Vec::new()),
        }
    }
}

impl GameSupport for GenericGame {
    fn id(&self) -> &'static str {
        self.0.id
    }
    fn name(&self) -> &'static str {
        self.0.name
    }
    fn nexus_domain(&self) -> &'static str {
        self.0.domain
    }
    fn store_ids(&self) -> StoreIds {
        StoreIds {
            steam_app_id: self.0.steam.first().copied(),
            gog_id: self.0.gog.first().copied(),
            epic_app_name: self.0.epic.first().copied(),
        }
    }
    fn required_files(&self) -> &'static [&'static str] {
        self.0.required_files
    }
    fn is_installed_in(&self, dir: &Path) -> bool {
        has_required_files(dir, self.0.required_files)
            || cfg!(target_os = "linux") && self.0.linux.is_some_and(|l| has_required_files(dir, l.required_files))
    }
    fn files_to_search(&self) -> Vec<&'static str> {
        let linux = self.0.linux.as_ref().filter(|_| cfg!(target_os = "linux")).map_or(&[][..], |l| l.required_files);
        [self.0.required_files, linux].concat()
    }
    fn executable(&self) -> &'static str {
        self.0.executables.first().copied().unwrap_or("")
    }
    fn executable_in(&self, game_dir: &Path) -> PathBuf {
        if let Some(linux) = self.linux_build(game_dir) {
            return join_rel(game_dir, linux.executable);
        }
        let exes = self.0.executables;
        let exe = exes.iter().find(|e| join_rel(game_dir, e).is_file()).or(exes.first()).copied().unwrap_or("");
        join_rel(game_dir, exe)
    }
    fn mod_path(&self) -> &'static str {
        match self.0.mod_path.base {
            Base::Game => self.0.mod_path.rel,
            _ => "",
        }
    }
    fn mod_dir(&self, game_dir: &Path) -> PathBuf {
        if let Some(mods) = self.linux_build(game_dir).and_then(|l| l.mod_path) {
            return mods.resolve(game_dir);
        }
        match self.0.mod_dir {
            Some(f) => f(game_dir, &UserDirs::of(game_dir)),
            None => self.0.mod_path.resolve(game_dir),
        }
    }
    fn mod_subdir(&self, mod_type: &str, mod_id: &str) -> Option<String> {
        self.0.subdir.and_then(|f| f(mod_type, mod_id))
    }
    fn installers(&self) -> Vec<Arc<dyn Installer>> {
        let mut all = (self.0.installers)();
        if self.0.dinput {
            let exe = self.executable();
            let exe_dir = exe.rfind('/').map_or("", |i| &exe[..i]);
            all.push(Arc::new(crate::games::gamebryo::DinputInstaller { exe_dir }));
        }
        all
    }
    fn mod_types(&self) -> Vec<ModType> {
        let mut all = (self.0.mod_types)();
        if self.0.dinput {
            all.extend(crate::games::gamebryo::mod_types());
        }
        all
    }
    fn after_deploy(&self, ctx: &DeployContext) -> Result<PostDeploy> {
        self.0.after_deploy.map_or_else(|| Ok(PostDeploy::default()), |f| f(ctx))
    }
    fn after_purge(&self, ctx: &PurgeContext) -> Result<PostDeploy> {
        self.0.after_purge.map_or_else(|| Ok(PostDeploy::default()), |f| f(ctx))
    }
    fn parameters(&self) -> &'static [&'static str] {
        self.0.parameters
    }
    fn environment(&self) -> &'static [(&'static str, &'static str)] {
        self.0.environment
    }
    fn requires_launcher(&self, store: &Store) -> bool {
        self.0.launcher.contains(store)
    }
    fn tools(&self) -> &'static [ToolDef] {
        self.0.tools
    }
    fn installed_version(&self, game_dir: &Path) -> Option<String> {
        match self.0.version {
            Some(f) => f(game_dir),
            None => crate::games::exe_product_version(&self.executable_in(game_dir)),
        }
    }
    fn discover(&self) -> Option<GameInstall> {
        let d = self.0;
        let one = |steam: Option<&'static str>, gog: Option<&'static str>, epic: Option<&'static str>| {
            crate::gamestore::discover(&StoreIds { steam_app_id: steam, gog_id: gog, epic_app_name: epic })
        };
        d.steam
            .iter()
            .find_map(|s| one(Some(s), None, None))
            .or_else(|| d.gog.iter().find_map(|g| one(None, Some(g), None)))
            .or_else(|| d.epic.iter().find_map(|e| one(None, None, Some(e))))
            .or_else(|| d.find.and_then(|f| f()).map(|path| GameInstall { path, store: Store::Manual }))
    }
    fn setup(&self, game_dir: &Path) -> Result<Vec<Notice>> {
        self.setup_in(game_dir, &UserDirs::of(game_dir))
    }
    fn deploys(&self, mod_type: &str) -> bool {
        !self.0.undeployed.contains(&mod_type)
    }
}

// ---------------------------------------------------------------------------
// Installer building blocks.

/// An installer made of two functions, as most upstream game installers are
/// (`registerInstaller(id, priority, testSupported, install)`).
pub struct FnInstaller {
    pub id: &'static str,
    pub priority: i32,
    pub test: fn(&[String], &InstallContext) -> bool,
    pub install: fn(&[String], &InstallContext) -> Result<Vec<Instruction>>,
}

impl Installer for FnInstaller {
    fn id(&self) -> &str {
        self.id
    }
    fn priority(&self) -> i32 {
        self.priority
    }
    fn test(&self, files: &[String], ctx: &InstallContext) -> Result<Supported> {
        Ok(if (self.test)(files, ctx) { Supported::yes() } else { Supported::no() })
    }
    fn install(&self, files: &[String], ctx: &InstallContext) -> Result<Vec<Instruction>> {
        (self.install)(files, ctx)
    }
}

/// Shorthand for an [`FnInstaller`] in an installer list.
pub fn installer(
    id: &'static str,
    priority: i32,
    test: fn(&[String], &InstallContext) -> bool,
    install: fn(&[String], &InstallContext) -> Result<Vec<Instruction>>,
) -> Arc<dyn Installer> {
    Arc::new(FnInstaller { id, priority, test, install })
}

/// `toWordExp`: a whole path segment.
pub fn word(input: &str) -> String {
    format!("(^|/){input}(/|$)")
}

/// Upstream's "basic" installer (`installer_fomod_native` at priority 100)
/// for a game with stop patterns (`installer_fomod_shared/utils/gameSupport.ts`
/// or the game's `details.stopPatterns`): content starts at the shallowest
/// place a pattern matches, and files outside it are left out.
pub struct StopPatternInstaller {
    patterns: Vec<Regex>,
}

impl StopPatternInstaller {
    /// `patterns` are regular expressions over `/`-separated paths, matched
    /// without regard to case.
    pub fn new(patterns: &[String]) -> Self {
        let patterns = patterns
            .iter()
            .map(|p| RegexBuilder::new(p).case_insensitive(true).build().expect("valid stop pattern"))
            .collect();
        Self { patterns }
    }

    /// Whole-segment patterns (`toWordExp`) plus raw ones.
    pub fn words(words: &[&str], raw: &[&str]) -> Arc<dyn Installer> {
        let mut all: Vec<String> = raw.iter().map(|s| s.to_string()).collect();
        all.extend(words.iter().map(|w| word(w)));
        Arc::new(Self::new(&all))
    }
}

impl Installer for StopPatternInstaller {
    fn id(&self) -> &str {
        "basic"
    }
    /// Upstream registers it at 100 like the generic fallback; it must win
    /// over that one for these games, so it sorts just before it.
    fn priority(&self) -> i32 {
        99
    }
    fn test(&self, _files: &[String], _ctx: &InstallContext) -> Result<Supported> {
        Ok(Supported::yes())
    }
    fn install(&self, files: &[String], _ctx: &InstallContext) -> Result<Vec<Instruction>> {
        // With `vortex_override_instructions.json` only a `fomod` folder
        // stops the search (upstream `uniPatterns`).
        let prefix = match crate::install::overrides::has_override_file(files) {
            true => crate::games::gamebryo::find_path_prefix(files, &crate::install::overrides::universal_stop_patterns()),
            false => crate::games::gamebryo::find_path_prefix(files, &self.patterns),
        };
        Ok(files
            .iter()
            .filter(|f| !paths::is_dir(f) && starts_ci(f, &prefix) && f.len() > prefix.len())
            .map(|f| copy(f, &f[prefix.len()..]))
            .collect())
    }
}

/// A copy instruction.
pub fn copy(source: &str, destination: &str) -> Instruction {
    Instruction::Copy { source: source.to_string(), destination: destination.to_string() }
}

/// The files (not folders) of an archive listing.
pub fn data_files(files: &[String]) -> impl Iterator<Item = &String> {
    files.iter().filter(|f| !paths::is_dir(f))
}

/// Lowercased file name of an archive path.
pub fn name_lower(f: &str) -> String {
    paths::file_name(f).to_ascii_lowercase()
}

/// Lowercased extension with its dot (`.pak`), as node's `path.extname`
/// gives it; empty for none.
pub fn ext_lower(f: &str) -> String {
    node_extname(f).to_ascii_lowercase()
}

/// Node's `path.extname`: the extension with its dot, `""` for none or for
/// a name that only starts with a dot.
pub fn node_extname(file: &str) -> &str {
    let name = paths::file_name(file);
    match name.rfind('.') {
        Some(i) if i > 0 => &name[i..],
        _ => "",
    }
}

/// `starts_with` without regard to ASCII case, safe on any string.
pub fn starts_ci(s: &str, prefix: &str) -> bool {
    s.get(..prefix.len()).is_some_and(|p| p.eq_ignore_ascii_case(prefix))
}

/// Path segments of an archive path (no empty ones).
pub fn segments(f: &str) -> Vec<&str> {
    f.split('/').filter(|s| !s.is_empty()).collect()
}

/// A name usable as a folder name (upstream `util.sanitizeFilename`).
pub fn sanitize(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control() { '_' } else { c })
        .collect();
    let s = s.trim().trim_end_matches(['.', ' ']).to_string();
    if s.is_empty() { "mod".to_string() } else { s }
}

/// The name upstream derives from the install folder
/// (`path.basename(destinationPath, ".installing")`): here the mod's name.
pub fn mod_folder(ctx: &InstallContext) -> String {
    sanitize(ctx.mod_name)
}

/// JSON with comments and trailing commas, as `relaxed-json` and many mod
/// authors' `manifest.json` files have it.
pub fn parse_relaxed_json(text: &str) -> Option<serde_json::Value> {
    let text = text.trim_start_matches('\u{feff}');
    if let Ok(v) = serde_json::from_str(text) {
        return Some(v);
    }
    // Drop comments outside strings, then trailing commas.
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_str = false;
    while let Some(c) = chars.next() {
        if in_str {
            out.push(c);
            if c == '\\' {
                if let Some(n) = chars.next() {
                    out.push(n);
                }
            } else if c == '"' {
                in_str = false;
            }
            continue;
        }
        match c {
            '"' => {
                in_str = true;
                out.push(c);
            }
            '/' if chars.peek() == Some(&'/') => {
                for n in chars.by_ref() {
                    if n == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut prev = ' ';
                for n in chars.by_ref() {
                    if prev == '*' && n == '/' {
                        break;
                    }
                    prev = n;
                }
            }
            _ => out.push(c),
        }
    }
    let re = Regex::new(r",(\s*[}\]])").expect("valid regex");
    let cleaned = re.replace_all(&out, "$1");
    serde_json::from_str(&cleaned).ok()
}

/// A value of a JSON object, the key matched without regard to case.
pub fn get_ci<'v>(v: &'v serde_json::Value, key: &str) -> Option<&'v serde_json::Value> {
    v.as_object()?.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v)
}

/// Read a text file, without a byte order mark.
pub fn read_text(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    Some(text.trim_start_matches('\u{feff}').to_string())
}

#[cfg(test)]
mod tests;
