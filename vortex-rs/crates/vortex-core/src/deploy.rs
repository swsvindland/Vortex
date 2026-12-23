//! Deployment (port of `mod_management` deployment, `LinkingDeployment.ts`
//! and the hardlink, symlink and move activators).
//!
//! Enabled mods are ordered by their before/after rules, every staged file is
//! mapped to a target path (later mods win conflicts, except over the files
//! they hand to others with file overrides), and the result is diffed against
//! the previous manifest so a
//! redeploy only touches what changed. Files are placed in parallel, by the
//! game's [`DeployMethod`]: a hard link, a symbolic link, or the staged file
//! itself moved into the game folder. There is no silent fallback: a method
//! that can't work here is reported by [`method_problem`] and the deploy
//! refuses, as upstream's "Deployment not possible".
//!
//! Files that already exist in the game folder and are not ours are renamed to
//! `<name>.vortex_backup` and restored on purge, like upstream.
//!
//! Nothing that isn't ours is ever deleted or overwritten, whatever the
//! method. A deployed file counts as ours only while it is still the one we
//! placed: a hard link to the staged file, a symlink to it, the very file we
//! moved there (same file id), or a file with the size and modification time
//! we recorded. Anything the game, the user or another tool replaced or edited
//! is left where it is (or, when a mod needs its place, moved aside under a
//! backup name) and reported in the warnings. Backups are only ever renamed
//! onto paths that are free.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsString;
use std::fs;
use std::io::{self, BufRead};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{Result, bail};
use chrono::{DateTime, Utc};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::fsops::{confined_rel, read_json, rename_no_clobber, write_json_atomic};
use crate::games::{self, GameSupport};
use crate::spelling::Spelling;
use crate::state::{ModEntry, RuleKind};

pub const BACKUP_SUFFIX: &str = ".vortex_backup";
/// Move deployment leaves this next to where a staged file was, recording
/// where it went (upstream `LNK_EXT`, same JSON: `{"target": …}`).
pub const LNK_EXT: &str = ".vortex_lnk";

/// How mod files get into the game folder (upstream deployment methods, in
/// their priority order: the first one that works is the default).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeployMethod {
    /// `hardlink_activator`, priority 5.
    #[default]
    Hardlink,
    /// `symlink_activator`, priority 10. The elevated variant
    /// (`symlink_activator_elevate`) is not ported: Vortex RS never runs as
    /// administrator; Windows' Developer Mode allows symlinks without it.
    Symlink,
    /// `move_activator`, priority 50.
    Move,
}

impl DeployMethod {
    /// Priority order.
    pub const ALL: [DeployMethod; 3] = [DeployMethod::Hardlink, DeployMethod::Symlink, DeployMethod::Move];

    /// Upstream's id, as stored in the settings.
    pub fn id(self) -> &'static str {
        match self {
            Self::Hardlink => "hardlink_activator",
            Self::Symlink => "symlink_activator",
            Self::Move => "move_activator",
        }
    }
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.id() == id)
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Hardlink => "Hardlink Deployment",
            Self::Symlink => "Symlink Deployment",
            Self::Move => "Move deployment (Experimental!)",
        }
    }
    /// The modern layout's one-line description.
    pub fn description(self) -> &'static str {
        match self {
            Self::Hardlink => "Uses hard links to deploy mod files to the game directory.",
            Self::Symlink => "Uses symlinks to deploy mod files to the game directory.",
            Self::Move => "Moves mod files into the game directory to deploy them.",
        }
    }
    /// Upstream's `detailedDescription`.
    pub fn detailed_description(self) -> &'static str {
        match self {
            Self::Hardlink => {
                "File Systems store files in two parts: \n - an index entry that contains the file name, access rights, \
                 change and creating times and so on\n - the actual file data\nHard Links work by creating a second index \
                 entry referencing the same data as the original. The second index is a full-fledged index, so there is no \
                 differentiation between \"original\" and \"link\" after the link was created.\nAdvantages:\n - perfect \
                 compatibility with all applications\n - no performance penalty\n - Wide OS and FS support\nDisadvantages:\n \
                 - mods have to be on the same partition as the game\n - Due to fact hard links are so \"compatible\", a lot \
                 of applications will act as if original and link were separate files. This includes some backup solutions, \
                 tools that measure used disk space and so on, so it will often look like the link was actually a copy."
            }
            Self::Symlink => {
                "Symbolic links are special files containing a reference to another file. They are supported directly by \
                 the low-level API of the operating system so any application trying to open a symbolic link will actually \
                 open the referenced file unless the application asks specifically to not be redirected.\nAdvantages:\n - \
                 good compatibility and availability\n - can link across partitions (unlike hard links)\n - an application \
                 that absolutely needs to know can recognize a symlink (unlike hard links)\nDisadvantages:\n - some games \
                 and applications refuse to work with symbolic links for no good reason.\n - On windows you need admin \
                 rights to create a symbolic link, even when your regular account has write access to source and \
                 destination."
            }
            Self::Move => {
                "This deployment method doesn't use links but actually moves files to the destination directory.\nFor \
                 every deployed file it creates a lnk file in the source location to allow clean undeployment.\n\
                 Advantages:\n - perfect game compatibility\n - no performance penalty\n - perfect OS/FS support\n\
                 Disadvantages:\n - if mods aren't on the same partition as the game this will be extremely slow\n - \
                 purging from a different vortex instance won't be possible\n - easier to break since the game directory \
                 contains real files."
            }
        }
    }
}

/// Why a deployment method can't be used here (upstream `IUnavailableReason`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unavailable {
    pub description: String,
    pub solution: Option<String>,
}

impl Unavailable {
    fn new(description: impl Into<String>) -> Self {
        Self { description: description.into(), solution: None }
    }
    fn solution(mut self, s: impl Into<String>) -> Self {
        self.solution = Some(s.into());
        self
    }
}

/// Games whose mods use file types that misbehave behind symbolic links
/// (upstream symlink activator's `isGamebryoGame` and `isUnsupportedGame`).
const NO_SYMLINK_GAMES: &[&str] = &[
    "morrowind", "oblivion", "skyrim", "enderal", "skyrimse", "skyrimvr", "fallout3", "fallout4", "fallout4vr", "falloutnv",
    "nomanssky", "stateofdecay", "factorio",
];

const CANARY: &str = "__vortex_canary.tmp";

/// The folders a canary has to be tried in: each deployment root, or its
/// nearest existing parent inside the game folder.
fn canary_dirs(game: &dyn GameSupport, game_dir: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = games::deployment_roots(game, game_dir)
        .iter()
        .filter_map(|r| crate::storage::nearest_existing(r))
        .filter(|d| d.starts_with(game_dir))
        .collect();
    dirs.sort();
    dirs.dedup();
    dirs
}

/// Can we create (and remove) a file in `dir`?
fn writable(dir: &Path) -> io::Result<()> {
    let probe = dir.join(CANARY);
    let _ = fs::remove_file(&probe);
    fs::write(&probe, "Should only exist temporarily, feel free to delete")?;
    fs::remove_file(&probe)
}

/// Is `method` usable for this game, game folder and staging folder?
/// `None` when it is (upstream `isSupported`; like upstream it tries a
/// short-lived `__vortex_canary.tmp` where it needs to know).
pub fn method_problem(method: DeployMethod, game: &dyn GameSupport, game_dir: &Path, staging: &Path) -> Option<Unavailable> {
    // Two checks at once would trip over each other's canary files.
    static CANARIES: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    let _one_at_a_time = CANARIES.lock();
    if !game_dir.is_dir() {
        return Some(Unavailable::new("Game not discovered."));
    }
    match method {
        DeployMethod::Symlink if NO_SYMLINK_GAMES.contains(&game.id()) || !game.supports_symlinks() => {
            return Some(Unavailable::new(format!("Incompatible with \"{}\".", game.name())));
        }
        DeployMethod::Move if !game.supports_move_deployment() => {
            return Some(Unavailable::new("Game doesn't support the move deployment method"));
        }
        _ => {}
    }
    // The staging folder is not created here: one that went missing must
    // stay missing, so the deploy refuses instead of seeing "no mods".
    if crate::storage::nearest_existing(staging).is_none() {
        return Some(Unavailable::new(format!("The drive of the mod staging folder {} is not there.", staging.display())));
    }
    for dir in canary_dirs(game, game_dir) {
        if writable(&dir).is_err() {
            return Some(Unavailable::new("Can't write to output directory.").solution(format!(
                "To resolve this problem, the current user account needs to be given write permission to \"{}\".",
                dir.display()
            )));
        }
        if matches!(method, DeployMethod::Hardlink | DeployMethod::Move) && !crate::storage::same_volume(staging, &dir) {
            let volume = crate::storage::volume_root(&dir).unwrap_or(dir.clone());
            return Some(Unavailable::new("Works only if mods are installed on the same drive as the game.").solution(format!(
                "Please go to Settings->Mods and set the mod staging folder to be on the same drive as the game ({}).",
                volume.display()
            )));
        }
        match method {
            // On the same volume as the staging folder (checked above), so a
            // link inside the output folder tells whether the drive can.
            DeployMethod::Hardlink => {
                let (src, link) = (dir.join(CANARY), dir.join(format!("{CANARY}.link")));
                let _ = fs::remove_file(&link);
                let made = fs::write(&src, "Should only exist temporarily, feel free to delete").and_then(|_| fs::hard_link(&src, &link));
                let _ = fs::remove_file(&link);
                let _ = fs::remove_file(&src);
                if made.is_err() {
                    return Some(Unavailable::new("Filesystem doesn't support hard links."));
                }
            }
            DeployMethod::Symlink => {
                let (src, link) = (dir.join(CANARY), dir.join(format!("{CANARY}.link")));
                let _ = fs::remove_file(&link);
                let made = fs::write(&src, "Should only exist temporarily, feel free to delete").and_then(|_| symlink_file(&src, &link));
                let _ = fs::remove_file(&link);
                let _ = fs::remove_file(&src);
                if let Err(e) = made {
                    // ERROR_PRIVILEGE_NOT_HELD: neither administrator nor Developer Mode.
                    if cfg!(windows) && e.raw_os_error() == Some(1314) {
                        return Some(Unavailable::new("Requires admin rights on windows.").solution(
                            "Vortex RS doesn't run as administrator. Turn on Developer Mode in Windows' settings \
                             (System → For developers) to allow symbolic links, or use another deployment method.",
                        ));
                    }
                    return Some(Unavailable::new(format!("Filesystem doesn't support symbolic links. Error: \"{e}\"")));
                }
            }
            DeployMethod::Move => {}
        }
    }
    None
}

/// Every method with its problem, if any, in priority order.
pub fn method_statuses(game: &dyn GameSupport, game_dir: &Path, staging: &Path) -> Vec<(DeployMethod, Option<Unavailable>)> {
    DeployMethod::ALL.into_iter().map(|m| (m, method_problem(m, game, game_dir, staging))).collect()
}

fn symlink_file(source: &Path, link: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_file(source, link)
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(source, link)
    }
}

/// `x.esp.vortex_lnk` → `x.esp`: the name a staged file has while move
/// deployment has it in the game folder. Other names are returned as they are.
pub fn staged_name(name: &str) -> &str {
    name.strip_suffix(LNK_EXT).unwrap_or(name)
}

fn lnk_path(source: &Path) -> PathBuf {
    let mut s = OsString::from(source.as_os_str());
    s.push(LNK_EXT);
    PathBuf::from(s)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestFile {
    pub mod_id: String,
    pub source: PathBuf,
    pub size: u64,
    /// Modification time of the deployed file when we placed it, in
    /// nanoseconds since 1970. Manifests from before it was recorded lack it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mtime: Option<u64>,
    /// Move deployment: the moved file's id ([`crate::storage::file_id`]),
    /// which stays while the game edits the file in place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_id: Option<String>,
}

impl Manifest {
    /// Whether the game it belongs to ignores case in file names.
    fn fold(&self) -> bool {
        crate::runtime::ignores_case(&self.game_dir)
    }
}

impl ManifestFile {
    /// Does `md` still describe exactly the file we placed?
    fn matches(&self, md: &fs::Metadata) -> bool {
        self.mtime.is_some() && md.len() == self.size && mtime_ns(md) == self.mtime
    }

    /// [`ManifestFile::matches`] for a [`crate::fsops::PathStat`].
    fn matches_stat(&self, st: &crate::fsops::PathStat) -> bool {
        self.mtime.is_some() && st.size == self.size && st.mtime_ns == self.mtime
    }
}

fn mtime_ns(md: &fs::Metadata) -> Option<u64> {
    let since = md.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    u64::try_from(since.as_nanos()).ok()
}

/// The file at a target path, and whether it is the same file as `source`
/// (a hard link to it). Follows symlinks; `NotFound` when nothing is there.
struct Probe {
    md: fs::Metadata,
    linked: bool,
}

fn probe(target: &Path, source: &Path) -> io::Result<Probe> {
    let t = same_file::Handle::from_path(target)?;
    let md = t.as_file().metadata()?;
    let linked = md.is_file() && same_file::Handle::from_path(source).is_ok_and(|s| s == t);
    Ok(Probe { md, linked })
}

/// Byte-for-byte comparison; only used for manifests without recorded times.
fn same_content(a: &Path, b: &Path) -> bool {
    let (Ok(fa), Ok(fb)) = (fs::File::open(a), fs::File::open(b)) else { return false };
    let mut ra = io::BufReader::with_capacity(1 << 16, fa);
    let mut rb = io::BufReader::with_capacity(1 << 16, fb);
    loop {
        let (Ok(ba), Ok(bb)) = (ra.fill_buf(), rb.fill_buf()) else { return false };
        if ba.is_empty() || bb.is_empty() {
            return ba.is_empty() && bb.is_empty();
        }
        let n = ba.len().min(bb.len());
        if ba[..n] != bb[..n] {
            return false;
        }
        ra.consume(n);
        rb.consume(n);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OnDisk {
    Missing,
    /// Still the file we placed (or a link to the staged file, edited or not:
    /// the staged file holds the same data, so removing the link loses nothing).
    Ours,
    /// Replaced or edited outside Vortex RS, or we can't tell.
    Changed,
}

fn on_disk(method: DeployMethod, target: &Path, f: &ManifestFile) -> OnDisk {
    match method {
        DeployMethod::Hardlink => match probe(target, &f.source) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => OnDisk::Missing,
            Err(_) => OnDisk::Changed,
            Ok(p) if !p.md.is_file() => OnDisk::Changed,
            Ok(p) if p.linked || f.matches(&p.md) => OnDisk::Ours,
            Ok(p) if f.mtime.is_none() && p.md.len() == f.size && same_content(target, &f.source) => OnDisk::Ours,
            Ok(_) => OnDisk::Changed,
        },
        // Ours while it is a link to the staged file (upstream `isLink`: readlink == source).
        DeployMethod::Symlink => match fs::symlink_metadata(target) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => OnDisk::Missing,
            Ok(md) if md.file_type().is_symlink() && fs::read_link(target).is_ok_and(|to| to == f.source) => OnDisk::Ours,
            _ => OnDisk::Changed,
        },
        // Ours while it is the very file we moved there, edited in place or not.
        DeployMethod::Move => match fs::symlink_metadata(target) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => OnDisk::Missing,
            Ok(md) if md.is_file() => match &f.file_id {
                Some(id) if crate::storage::file_id(target).as_ref() == Some(id) => OnDisk::Ours,
                Some(_) => OnDisk::Changed,
                None if f.matches(&md) => OnDisk::Ours,
                None => OnDisk::Changed,
            },
            _ => OnDisk::Changed,
        },
    }
}

/// `target` is a link to the staged file `source`, whatever the manifest says.
fn links_to(method: DeployMethod, target: &Path, source: &Path) -> bool {
    match method {
        DeployMethod::Hardlink => probe(target, source).is_ok_and(|p| p.linked),
        DeployMethod::Symlink => fs::read_link(target).is_ok_and(|to| to == source),
        // A moved file has no tie to where it came from.
        DeployMethod::Move => false,
    }
}

/// [`on_disk`] for a whole deployment's worth of files: one stat when the
/// file is still the one we placed, the full check only when it isn't.
pub(crate) fn on_disk_quick(method: DeployMethod, target: &Path, f: &ManifestFile) -> OnDisk {
    match crate::fsops::stat_by_name(target) {
        Some(Err(e)) if e.kind() == io::ErrorKind::NotFound => return OnDisk::Missing,
        Some(Ok(st)) if st.plain_file && f.matches_stat(&st) => return OnDisk::Ours,
        _ => {}
    }
    match fs::symlink_metadata(target) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => OnDisk::Missing,
        Ok(md) if md.is_file() && f.matches(&md) => OnDisk::Ours,
        _ => on_disk(method, target, f),
    }
}

enum Removal {
    Removed,
    Gone,
    Changed,
    Failed(io::Error),
}

/// Take a file we deployed out of the game folder, but only while it is
/// still ours: links are deleted, a moved file goes back to the staging
/// folder (upstream `restoreLink`). A moved file whose staged place is taken
/// (the mod was reinstalled meanwhile) is an outdated copy and is deleted.
fn remove_if_ours(method: DeployMethod, target: &Path, f: &ManifestFile) -> Removal {
    match on_disk(method, target, f) {
        OnDisk::Missing => {
            if method == DeployMethod::Move {
                let _ = fs::remove_file(lnk_path(&f.source));
            }
            Removal::Gone
        }
        OnDisk::Changed => Removal::Changed,
        OnDisk::Ours => {
            let result = match method {
                DeployMethod::Hardlink | DeployMethod::Symlink => fs::remove_file(target),
                DeployMethod::Move => {
                    if let Some(parent) = f.source.parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                    match rename_no_clobber(target, &f.source) {
                        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => fs::remove_file(target),
                        other => other,
                    }
                    .map(|()| {
                        let _ = fs::remove_file(lnk_path(&f.source));
                    })
                }
            };
            match result {
                Ok(()) => Removal::Removed,
                Err(e) if e.kind() == io::ErrorKind::NotFound => Removal::Gone,
                Err(e) => Removal::Failed(e),
            }
        }
    }
}

/// The other name of a plugin when it is ghosted (`x.esp` ↔ `x.esp.ghost`,
/// upstream `util/ghost.ts`); `None` for files that aren't plugins.
fn toggled_ghost(name: &str) -> Option<String> {
    use crate::games::gamebryo::plugins::is_plugin;
    let lower = name.to_ascii_lowercase();
    match lower.strip_suffix(".ghost") {
        Some(_) if is_plugin(&name[..name.len() - 6]) => Some(name[..name.len() - 6].to_string()),
        Some(_) => None,
        None => is_plugin(name).then(|| format!("{name}.ghost")),
    }
}

/// Rename a staged file and what we deployed of it at `from` to the name of
/// `to` (ghosting a mod's plugin, upstream `renamePlugin`): the staged file
/// and the deployed one change together, so the next deployment finds both
/// where the manifest says. The deployed file must still be ours. Returns
/// `false` when `from` isn't a file we deployed.
pub fn rename_deployed(manifest_path: &Path, from: &Path, to: &Path) -> Result<bool> {
    let Some(mut manifest) = read_manifest(manifest_path)? else { return Ok(false) };
    let fold = manifest.fold();
    let Some(target) = manifest.files.keys().find(|t| key(t, fold) == key(from, fold)).cloned() else { return Ok(false) };
    let f = manifest.files[&target].clone();
    let method = manifest.method;
    if on_disk(method, &target, &f) != OnDisk::Ours {
        bail!("{} was changed outside Vortex RS", target.display());
    }
    let Some(to_name) = to.file_name() else { bail!("{}: not a file name", to.display()) };
    let source = f.source.with_file_name(to_name);
    if manifest.files.keys().any(|t| key(t, fold) == key(to, fold)) || fs::symlink_metadata(to).is_ok() {
        bail!("{} exists already", to.display());
    }
    if fs::symlink_metadata(&source).is_ok() {
        bail!("{} exists already", source.display());
    }
    match method {
        DeployMethod::Hardlink => {
            rename_no_clobber(&f.source, &source)?;
            if let Err(e) = rename_no_clobber(&target, to) {
                let _ = rename_no_clobber(&source, &f.source);
                return Err(e.into());
            }
        }
        DeployMethod::Symlink => {
            rename_no_clobber(&f.source, &source)?;
            if let Err(e) = symlink_file(&source, to) {
                let _ = rename_no_clobber(&source, &f.source);
                return Err(e.into());
            }
            let _ = fs::remove_file(&target);
        }
        DeployMethod::Move => {
            rename_no_clobber(&target, to)?;
            let _ = rename_no_clobber(&lnk_path(&f.source), &lnk_path(&source));
        }
    }
    manifest.files.remove(&target);
    manifest.files.insert(to.to_path_buf(), ManifestFile { source, ..f });
    write_json_atomic(manifest_path, &manifest)?;
    Ok(true)
}

/// Follow plugins that were ghosted or unghosted in the game folder alone
/// (libloadorder unghosts a plugin it activates): the staged file takes the
/// new name too, and the manifest the new place, so the deployment doesn't
/// take the renamed file for a foreign one and the old place for a lost
/// file. Returns how many were followed.
fn follow_plugin_renames(manifest: &mut Manifest) -> usize {
    let method = manifest.method;
    let renamed: Vec<(PathBuf, PathBuf)> = manifest
        .files
        .iter()
        .filter_map(|(t, f)| {
            let other = toggled_ghost(&t.file_name()?.to_string_lossy())?;
            if on_disk_quick(method, t, f) != OnDisk::Missing {
                return None;
            }
            let to = t.with_file_name(other);
            (on_disk(method, &to, f) == OnDisk::Ours).then(|| (t.clone(), to))
        })
        .collect();
    let mut followed = 0;
    let fold = manifest.fold();
    for (from, to) in renamed {
        if manifest.files.keys().any(|t| key(t, fold) == key(&to, fold)) {
            continue;
        }
        let Some(f) = manifest.files.get(&from).cloned() else { continue };
        let Some(name) = to.file_name() else { continue };
        let source = f.source.with_file_name(name);
        let result = match method {
            DeployMethod::Hardlink => rename_no_clobber(&f.source, &source),
            // The link was renamed and still points at the old name.
            DeployMethod::Symlink => rename_no_clobber(&f.source, &source).and_then(|()| {
                fs::remove_file(&to)?;
                symlink_file(&source, &to)
            }),
            DeployMethod::Move => match rename_no_clobber(&lnk_path(&f.source), &lnk_path(&source)) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                other => other,
            },
        };
        match result {
            Ok(()) => {
                manifest.files.remove(&from);
                manifest.files.insert(to, ManifestFile { source, ..f });
                followed += 1;
            }
            Err(e) => tracing::warn!("{}: not followed to {}: {e}", from.display(), to.display()),
        }
    }
    followed
}

/// [`follow_plugin_renames`] for the manifest at `path`, before anything
/// compares the game folder with it (the check for external changes).
pub fn follow_plugin_renames_at(path: &Path) -> Result<usize> {
    let Some(mut manifest) = read_manifest(path)? else { return Ok(0) };
    let followed = follow_plugin_renames(&mut manifest);
    if followed > 0 {
        write_json_atomic(path, &manifest)?;
    }
    Ok(followed)
}

/// [`follow_plugin_renames_at`] after libloadorder touched the plugins: it
/// only unghosts plugins we ghosted, whose names in the manifest end in
/// `.ghost`. Without one, the manifest (172k files for a big collection) isn't
/// parsed. Deploy and purge still follow every rename.
pub fn follow_unghosted_plugins_at(path: &Path) -> Result<usize> {
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e.into()),
    };
    if !bytes.windows(6).any(|w| w.eq_ignore_ascii_case(b".ghost")) {
        return Ok(0);
    }
    follow_plugin_renames_at(path)
}

/// Manifest backup keys by [`key`], so lookups match the way the file system does.
fn backup_index(manifest: &Manifest) -> HashMap<String, PathBuf> {
    let fold = manifest.fold();
    manifest.backups.keys().map(|t| (key(t, fold), t.clone())).collect()
}

/// Where the original of `target` is kept, for messages.
fn original_note(manifest: &Manifest, index: &HashMap<String, PathBuf>, target: &Path) -> String {
    index
        .get(&key(target, manifest.fold()))
        .and_then(|t| manifest.backups.get(t))
        .map(|b| format!("; the original is in {}", b.display()))
        .unwrap_or_default()
}

/// Put the backup of `target` back, if it has one. Never replaces a file: if
/// something is at `target` the backup stays where it is, still tracked.
fn restore_backup(manifest: &mut Manifest, index: &mut HashMap<String, PathBuf>, target: &Path) -> Option<String> {
    let k = key(target, manifest.fold());
    let tracked = index.get(&k)?.clone();
    let backup = manifest.backups.get(&tracked)?.clone();
    let warning = match rename_no_clobber(&backup, &tracked) {
        Ok(()) => None,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            Some(format!("{}: its backup {} is gone, nothing to restore", tracked.display(), backup.display()))
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            return Some(format!(
                "{}: another file is there now, so the original stays in {}",
                tracked.display(),
                backup.display()
            ));
        }
        Err(e) => return Some(format!("{}: could not restore it from {}: {e}", tracked.display(), backup.display())),
    };
    manifest.backups.remove(&tracked);
    index.remove(&k);
    warning
}

/// Move a file that isn't ours out of a mod's way. The first file moved from a
/// target is the game's original: it is tracked and restored on purge. A file
/// we deployed that was changed since (`was_ours`), or anything there while an
/// original is already tracked, is kept under the next free name, untracked,
/// and the returned warning says where.
fn back_up(
    manifest: &mut Manifest,
    index: &mut HashMap<String, PathBuf>,
    target: &Path,
    was_ours: bool,
) -> io::Result<Option<String>> {
    let k = key(target, manifest.fold());
    let tracked = was_ours || index.contains_key(&k);
    let mut base = OsString::from(target.as_os_str());
    base.push(BACKUP_SUFFIX);
    for n in 0..1000 {
        let mut name = base.clone();
        if n > 0 {
            name.push(format!(".{n}"));
        }
        let candidate = PathBuf::from(name);
        match rename_no_clobber(target, &candidate) {
            Ok(()) if tracked => {
                return Ok(Some(format!(
                    "{}: changed outside Vortex RS; that version was moved to {}",
                    target.display(),
                    candidate.display()
                )));
            }
            Ok(()) => {
                manifest.backups.insert(target.to_path_buf(), candidate);
                index.insert(k, target.to_path_buf());
                return Ok(None);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("no free backup name"))
}

/// What to do with one planned file.
enum Decision {
    /// Deployed and current. `Some` carries a refreshed size and time.
    Unchanged(Option<(u64, Option<u64>)>),
    /// Place it: nothing is there, or only our own file.
    Place,
    /// A file that isn't ours (any more) is in the way: move it aside first.
    BackUp { was_ours: bool },
    /// Our link, but the manifest doesn't know it: an earlier deployment
    /// couldn't save it (a full disk). It must not pass for the game's file.
    Adopt,
    /// The file we placed was changed outside Vortex RS: leave it.
    KeepChanged,
    /// Move deployment: the moved file is gone from the game folder, so the
    /// mod no longer has it anywhere. Forget it and say so.
    Lost,
    /// Can't deploy here.
    Blocked(String),
}

/// `current`: what the manifest says we deployed at this target, if anything.
fn decide(method: DeployMethod, p: &Planned, current: Option<&ManifestFile>) -> Decision {
    let Some(f) = current else {
        return match fs::symlink_metadata(&p.target) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Decision::Place,
            Err(e) => Decision::Blocked(e.to_string()),
            Ok(md) if md.is_dir() => Decision::Blocked("a folder is in the way".into()),
            Ok(_) if links_to(method, &p.target, &p.source) => Decision::Adopt,
            Ok(_) => Decision::BackUp { was_ours: false },
        };
    };
    if f.source != p.source {
        // Another mod's file that step 3 left (changed, or removing it failed):
        // replace it only while it is still ours.
        return match on_disk(method, &p.target, f) {
            OnDisk::Missing | OnDisk::Ours => Decision::Place,
            OnDisk::Changed => Decision::BackUp { was_ours: true },
        };
    }
    match method {
        DeployMethod::Hardlink => {}
        // A link reads whatever is staged now, so it stays current.
        DeployMethod::Symlink => {
            return match on_disk(method, &p.target, f) {
                OnDisk::Missing => Decision::Place,
                OnDisk::Ours => Decision::Unchanged(None),
                OnDisk::Changed => Decision::KeepChanged,
            };
        }
        // The staged file is the deployed one. A staged file present again
        // means the mod was reinstalled: the deployed copy is outdated.
        DeployMethod::Move => {
            let restaged = fs::symlink_metadata(&p.source).is_ok();
            return match on_disk(method, &p.target, f) {
                OnDisk::Missing if restaged => Decision::Place,
                OnDisk::Missing => Decision::Lost,
                OnDisk::Ours if restaged => Decision::Place,
                OnDisk::Ours => match fs::metadata(&p.target) {
                    Ok(md) if !f.matches(&md) => Decision::Unchanged(Some((md.len(), mtime_ns(&md)))),
                    _ => Decision::Unchanged(None),
                },
                OnDisk::Changed => Decision::KeepChanged,
            };
        }
    }
    // Still our link, told by the paths alone: no file is opened, which
    // matters with a few hundred thousand files. Anything else takes the
    // full check below.
    if let Some(Ok(t)) = crate::fsops::stat_by_name(&p.target)
        && t.plain_file
        && let Some(Ok(s)) = crate::fsops::stat_by_name(&p.source)
        && s.same_file(&t)
    {
        return Decision::Unchanged((!f.matches_stat(&t)).then_some((t.size, t.mtime_ns)));
    }
    match probe(&p.target, &p.source) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Decision::Place,
        Err(e) => Decision::Blocked(e.to_string()),
        Ok(pr) if pr.md.is_dir() => Decision::Blocked("a folder is in the way".into()),
        // A link to the staged file: current (if it was edited in place, the
        // staged file was too).
        Ok(pr) if pr.linked => Decision::Unchanged((!f.matches(&pr.md)).then(|| (pr.md.len(), mtime_ns(&pr.md)))),
        // Our copy, or a link whose staged file was replaced since (reinstall):
        // current only while the staged file is the one we placed.
        Ok(pr) if f.matches(&pr.md) => {
            if fs::metadata(&p.source).is_ok_and(|s| f.matches(&s)) {
                Decision::Unchanged(None)
            } else {
                Decision::Place
            }
        }
        Ok(pr) if f.mtime.is_none() && pr.md.len() == f.size && same_content(&p.target, &p.source) => {
            Decision::Unchanged(Some((pr.md.len(), mtime_ns(&pr.md))))
        }
        Ok(_) => Decision::KeepChanged,
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Manifest {
    pub game_dir: PathBuf,
    /// How the files were placed (manifests from before methods existed are
    /// hard links). Upstream records `deploymentMethod` the same way.
    pub method: DeployMethod,
    /// The staging folder the files came from (upstream `stagingPath`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub staging: Option<PathBuf>,
    /// Target path → what was deployed there.
    pub files: BTreeMap<PathBuf, ManifestFile>,
    /// Target path → backup of the file that was there before.
    pub backups: BTreeMap<PathBuf, PathBuf>,
    /// Folders that did not exist before we deployed (only these are ever removed).
    pub created_dirs: BTreeSet<PathBuf>,
    pub deployed_at: Option<DateTime<Utc>>,
    /// Vortex's deployment manifests whose files were taken over
    /// ("Import from Vortex"), as they were then.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub adopted: Vec<AdoptedManifest>,
}

/// A `vortex.deployment*.json` whose files Vortex RS took over: its size and
/// modification time then. While it stays so, its files are not Vortex's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdoptedManifest {
    pub path: PathBuf,
    pub size: u64,
    #[serde(default)]
    pub modified: Option<u64>,
}

/// The manifest at `path`, if there is one (for the method it was deployed with).
pub fn read_manifest(path: &Path) -> Result<Option<Manifest>> {
    read_json(path)
}

/// Remove folders we created that are now empty, deepest first.
fn remove_created_empty_dirs(manifest: &mut Manifest) {
    let mut dirs: Vec<PathBuf> = manifest.created_dirs.iter().cloned().collect();
    dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
    for d in dirs {
        let empty = fs::read_dir(&d).map(|mut it| it.next().is_none()).unwrap_or(false);
        if (empty && fs::remove_dir(&d).is_ok()) || !d.exists() {
            manifest.created_dirs.remove(&d);
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct DeployReport {
    pub linked: usize,
    pub removed: usize,
    pub unchanged: usize,
    /// Files provided by more than one mod.
    pub conflicts: usize,
    pub warnings: Vec<String>,
}

/// A path as the game sees it: with `fold` (`runtime::ignores_case`), names
/// that only differ in case are the same.
fn key(p: &Path, fold: bool) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    if fold { s.to_lowercase() } else { s }
}

/// Order mods so that every mod comes after the mods it must load after.
/// Base order (no rules): install time, then id. Cycles are broken in base order.
pub fn deployment_order<'a>(mods: &[&'a ModEntry], warnings: &mut Vec<String>) -> Vec<&'a ModEntry> {
    let index: HashMap<&str, usize> = mods.iter().enumerate().map(|(i, m)| (m.id.as_str(), i)).collect();
    let mut succ: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); mods.len()];
    let mut indeg = vec![0usize; mods.len()];
    let add_edge = |from: usize, to: usize, succ: &mut Vec<BTreeSet<usize>>, indeg: &mut Vec<usize>| {
        if from != to && succ[from].insert(to) {
            indeg[to] += 1;
        }
    };
    for (i, m) in mods.iter().enumerate() {
        for rule in &m.rules {
            let Some(&j) = index.get(rule.target.as_str()) else { continue };
            match rule.kind {
                RuleKind::After => add_edge(j, i, &mut succ, &mut indeg),
                RuleKind::Before => add_edge(i, j, &mut succ, &mut indeg),
                _ => {}
            }
        }
    }
    let rank = |i: usize| (mods[i].installed_at, mods[i].id.clone(), i);
    let mut ready: BTreeSet<(DateTime<Utc>, String, usize)> =
        (0..mods.len()).filter(|&i| indeg[i] == 0).map(rank).collect();
    let mut out = Vec::with_capacity(mods.len());
    let mut done = vec![false; mods.len()];
    while out.len() < mods.len() {
        let next = match ready.pop_first() {
            Some((_, _, i)) => i,
            None => {
                // cycle: take the earliest remaining mod
                let i = (0..mods.len()).filter(|&i| !done[i]).min_by_key(|&i| rank(i)).expect("remaining");
                warnings.push(format!("mod rules form a cycle around \"{}\"; order is a best guess", mods[i].name));
                i
            }
        };
        if done[next] {
            continue;
        }
        done[next] = true;
        out.push(mods[next]);
        for &s in &succ[next] {
            indeg[s] = indeg[s].saturating_sub(1);
            if indeg[s] == 0 && !done[s] {
                ready.insert(rank(s));
            }
        }
    }
    out
}

struct Planned {
    target: PathBuf,
    source: PathBuf,
    mod_id: String,
}

/// The files of one staged mod as (relative path, staged path). While move
/// deployment has a file in the game folder, its `.vortex_lnk` stands in
/// for it; other methods ignore those.
fn staged_files(root: &Path, method: DeployMethod) -> Vec<(PathBuf, PathBuf)> {
    walkdir::WalkDir::new(root)
        .min_depth(1)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy();
            let source = if name.ends_with(LNK_EXT) {
                let staged = e.path().with_file_name(staged_name(&name));
                // The staged file is back (a reinstall): it is listed by itself.
                if method != DeployMethod::Move || fs::symlink_metadata(&staged).is_ok() {
                    return None;
                }
                staged
            } else {
                e.path().to_path_buf()
            };
            Some((source.strip_prefix(root).ok()?.to_path_buf(), source))
        })
        .filter(|(rel, _)| !deploy_blacklisted(rel))
        .collect()
}

/// Files never deployed (upstream `DEPLOY_BLACKLIST`, matched without regard
/// to case): version control files, macOS metadata, MO2's `meta.ini` and
/// the installer override file (`vortex_override_instructions.json`).
fn deploy_blacklisted(rel: &Path) -> bool {
    let parts: Vec<String> = rel.iter().map(|p| p.to_string_lossy().to_lowercase()).collect();
    let Some((name, dirs)) = parts.split_last() else { return false };
    dirs.iter().any(|d| matches!(d.as_str(), ".git" | "_macosx" | "__macosx"))
        || matches!(name.as_str(), ".gitignore" | ".hgignore" | ".gitattributes" | "meta.ini")
        || name == crate::install::overrides::OVERRIDE_INSTRUCTIONS_FILENAME
}

/// Deploy all enabled mods by hard links. `mods` is every mod of the game.
pub fn deploy(
    game: &dyn GameSupport,
    game_dir: &Path,
    staging_root: &Path,
    mods: &BTreeMap<String, ModEntry>,
    manifest_path: &Path,
) -> Result<DeployReport> {
    deploy_full(game, game_dir, staging_root, mods, manifest_path, DeployMethod::Hardlink, &HashMap::new(), &Default::default())
}

/// Deploy all enabled mods with `method`. `mods` is every mod of the game.
/// When the manifest was deployed with another method, that deployment is
/// purged first (upstream purges when the method changes).
pub fn deploy_with_method(
    game: &dyn GameSupport,
    game_dir: &Path,
    staging_root: &Path,
    mods: &BTreeMap<String, ModEntry>,
    manifest_path: &Path,
    method: DeployMethod,
) -> Result<DeployReport> {
    deploy_full(game, game_dir, staging_root, mods, manifest_path, method, &HashMap::new(), &Default::default())
}

/// [`deploy`], with some mods in their own folder below their type's root
/// (mod id → folder, `GameSupport::mod_folder`).
pub fn deploy_into(
    game: &dyn GameSupport,
    game_dir: &Path,
    staging_root: &Path,
    mods: &BTreeMap<String, ModEntry>,
    manifest_path: &Path,
    folders: &HashMap<String, String>,
) -> Result<DeployReport> {
    deploy_full(game, game_dir, staging_root, mods, manifest_path, DeployMethod::Hardlink, folders, &Default::default())
}

/// Deploy all enabled mods with `method`, those in `folders` (mod id →
/// folder, `GameSupport::mod_folder`) into their own folder below their
/// type's root. A deployment made with another method is purged first.
/// `progress` counts the files taken out of and put into the game folder.
#[allow(clippy::too_many_arguments)]
pub fn deploy_full(
    game: &dyn GameSupport,
    game_dir: &Path,
    staging_root: &Path,
    mods: &BTreeMap<String, ModEntry>,
    manifest_path: &Path,
    method: DeployMethod,
    folders: &HashMap<String, String>,
    progress: &crate::progress::WorkProgress,
) -> Result<DeployReport> {
    let target_of = |m: &ModEntry| {
        let root = games::mod_deploy_root(game, &m.mod_type, &m.id, game_dir);
        match folders.get(&m.id) {
            Some(folder) => root.join(folder),
            None => root,
        }
    };
    let mut report = DeployReport::default();
    let started = std::time::Instant::now();
    let mut manifest: Manifest = read_json(manifest_path)?.unwrap_or_default();
    follow_plugin_renames(&mut manifest);
    let fold = crate::runtime::ignores_case(game_dir);
    let key = |p: &Path| key(p, fold);
    // A staging folder that is gone (a disconnected drive, a typo in the
    // settings) would look like "no mods": every deployed file would go.
    if !manifest.files.is_empty() && !staging_root.is_dir() {
        bail!(
            "The mod staging folder {} is missing. Nothing was deployed or removed: reconnect its drive, \
             or set the folder in Settings → Mods.",
            staging_root.display()
        );
    }
    let enabled: Vec<&ModEntry> = mods.values().filter(|m| m.enabled && m.mod_type != "collection" && game.deploys(&m.mod_type)).collect();
    // An enabled mod without its staging folder keeps what it has deployed.
    let missing: BTreeSet<&str> = enabled.iter().filter(|m| !staging_root.join(&m.id).is_dir()).map(|m| m.id.as_str()).collect();
    for m in enabled.iter().filter(|m| missing.contains(m.id.as_str())) {
        report.warnings.push(format!(
            "{}: its staging folder {} is missing; its deployed files are left as they are",
            m.name,
            staging_root.join(&m.id).display()
        ));
    }
    let enabled: Vec<&ModEntry> = enabled.into_iter().filter(|m| !missing.contains(m.id.as_str())).collect();
    let ordered = deployment_order(&enabled, &mut report.warnings);

    if !manifest.files.is_empty() && manifest.method != method {
        let purged = purge_manifest(&mut manifest);
        report.removed += purged.removed;
        report.warnings.extend(purged.warnings);
    }
    manifest.method = method;
    manifest.staging = Some(staging_root.to_path_buf());

    // File overrides (upstream `fileOverrides`): files a mod leaves to the
    // other mods that deploy them, whatever the load order says.
    let skips: Vec<std::collections::HashSet<String>> = ordered
        .iter()
        .map(|m| {
            m.file_overrides
                .iter()
                .filter_map(|rel| {
                    // Overrides come from collections: never let one point outside the mod.
                    match confined_rel(rel).filter(|r| !r.as_os_str().is_empty()) {
                        Some(rel_path) => Some(key(&rel_path)),
                        None => {
                            report.warnings.push(format!("{}: file override \"{rel}\" ignored, it points outside the mod", m.name));
                            None
                        }
                    }
                })
                .collect()
        })
        .collect();

    // 1. Plan: target key → winning file.
    let port = game.port(game_dir);
    let per_mod: Vec<Vec<(Planned, bool)>> = ordered
        .par_iter()
        .zip(skips.par_iter())
        .map(|(m, skips)| {
            let root = staging_root.join(&m.id);
            let target_root = target_of(m);
            let mut files = staged_files(&root, method);
            // Of two files that only differ in case, the same one every time.
            files.sort();
            files
                .into_iter()
                .filter_map(|(rel, source)| {
                    let skipped = !skips.is_empty() && skips.contains(&key(&rel));
                    // A file the game's other build has no use for stays in the mod's folder.
                    let place = port.map_or(Some(rel.clone()), |p| p.place(&rel))?;
                    Some((Planned { target: target_root.join(place), source, mod_id: m.id.clone() }, skipped))
                })
                .collect()
        })
        .collect();

    // Later mods win, except over files they skip; a file every provider
    // skips still comes from the last one (an override only steps aside
    // for another mod, it never takes a file out of the game).
    let mut plan: HashMap<String, Planned> = HashMap::new();
    let mut skipped: HashMap<String, Planned> = HashMap::new();
    let mut planned = 0usize;
    for files in per_mod {
        for (f, skip) in files {
            planned += 1;
            if skip {
                skipped.insert(key(&f.target), f);
            } else {
                plan.insert(key(&f.target), f);
            }
        }
    }
    for (k, f) in skipped {
        plan.entry(k).or_insert(f);
    }
    report.conflicts = planned - plan.len();

    // One spelling for folders and files that only differ in case: the one in
    // the game folder, else the one that comes first.
    if fold && cfg!(target_os = "linux") {
        let mut targets: Vec<&mut PathBuf> = plan.values_mut().map(|p| &mut p.target).collect();
        targets.sort();
        let mut spelling = Spelling::default();
        for target in targets {
            *target = spelling.of(target);
        }
    }

    // A mod whose staging folder is missing may have its only copy deployed:
    // no other mod takes those places meanwhile.
    for (t, f) in &manifest.files {
        if missing.contains(f.mod_id.as_str()) && plan.remove(&key(t)).is_some() {
            report.warnings.push(format!("{}: kept, its mod's staging folder is missing", t.display()));
        }
    }

    tracing::debug!(files = planned, elapsed = ?started.elapsed(), "deploy: planned");
    // 2. Diff against the previous deployment.
    manifest.game_dir = game_dir.to_path_buf();
    let mut backups = backup_index(&manifest);
    let to_remove: Vec<(PathBuf, ManifestFile)> = manifest
        .files
        .iter()
        .filter(|(_, f)| !missing.contains(f.mod_id.as_str()))
        .filter(|(t, f)| plan.get(&key(t)).is_none_or(|p| p.source != f.source))
        .map(|(t, f)| (t.clone(), f.clone()))
        .collect();

    // 3. Remove files we no longer deploy, as long as they are still ours.
    progress.plan(to_remove.len());
    let removals: Vec<(PathBuf, Removal)> = to_remove
        .par_iter()
        .map(|(t, f)| {
            let removal = remove_if_ours(method, t, f);
            progress.step();
            (t.clone(), removal)
        })
        .collect();
    for (target, removal) in removals {
        // When another mod takes this place, the original stays backed up.
        let replanned = plan.contains_key(&key(&target));
        match removal {
            Removal::Failed(e) => {
                // Still deployed: it stays in the manifest so the next run retries.
                report.warnings.push(format!("{}: could not remove it: {e}", target.display()));
                continue;
            }
            Removal::Changed if !replanned => {
                let note = original_note(&manifest, &backups, &target);
                report.warnings.push(format!("{}: changed outside Vortex RS, left in place{note}", target.display()));
                manifest.files.remove(&target);
                continue;
            }
            // Another mod provides this file now: the entry stays so step 4
            // knows it was ours, and moves it aside rather than treating it
            // as the game's original.
            Removal::Changed => continue,
            Removal::Removed => report.removed += 1,
            Removal::Gone => {}
        }
        manifest.files.remove(&target);
        if !replanned {
            report.warnings.extend(restore_backup(&mut manifest, &mut backups, &target));
        }
    }

    tracing::debug!(removed = report.removed, elapsed = ?started.elapsed(), "deploy: removed");
    // 4. Decide for every planned file, then place what needs it.
    let current: HashMap<String, PathBuf> = manifest.files.keys().map(|t| (key(t), t.clone())).collect();
    let decisions: Vec<(&Planned, Decision)> = plan
        .par_iter()
        .map(|(k, p)| (p, decide(method, p, current.get(k).and_then(|t| manifest.files.get(t)))))
        .collect();
    let mut work: Vec<&Planned> = Vec::new();
    let mut in_the_way: Vec<(&Planned, bool)> = Vec::new();
    for (p, decision) in decisions {
        match decision {
            Decision::Unchanged(refresh) => {
                report.unchanged += 1;
                let entry = current.get(&key(&p.target)).and_then(|t| manifest.files.get_mut(t));
                if let (Some((size, mtime)), Some(e)) = (refresh, entry) {
                    e.size = size;
                    e.mtime = mtime;
                }
            }
            Decision::Place => work.push(p),
            Decision::Adopt => match fs::metadata(&p.target) {
                Ok(md) => {
                    report.unchanged += 1;
                    manifest.files.insert(
                        p.target.clone(),
                        ManifestFile {
                            mod_id: p.mod_id.clone(),
                            source: p.source.clone(),
                            size: md.len(),
                            mtime: mtime_ns(&md),
                            file_id: None,
                        },
                    );
                }
                Err(e) => report.warnings.push(format!("{}: not deployed, {e}", p.target.display())),
            },
            Decision::BackUp { was_ours } => in_the_way.push((p, was_ours)),
            Decision::KeepChanged => report
                .warnings
                .push(format!("{}: changed outside Vortex RS, left as it is", p.target.display())),
            Decision::Lost => {
                report.warnings.push(format!(
                    "{}: deleted outside Vortex RS. With move deployment this was the mod's only copy; reinstall the mod to get it back",
                    p.target.display()
                ));
                if let Some(t) = current.get(&key(&p.target)) {
                    manifest.files.remove(t);
                }
                let _ = fs::remove_file(lnk_path(&p.source));
            }
            Decision::Blocked(why) => report.warnings.push(format!("{}: not deployed, {why}", p.target.display())),
        }
    }
    tracing::debug!(unchanged = report.unchanged, elapsed = ?started.elapsed(), "deploy: decided");
    // Back up foreign files (sequential: renames are cheap and rare).
    for (p, was_ours) in in_the_way {
        match back_up(&mut manifest, &mut backups, &p.target, was_ours) {
            Ok(note) => {
                report.warnings.extend(note);
                work.push(p);
            }
            Err(e) => report.warnings.push(format!(
                "{}: not deployed, could not move the existing file aside: {e}",
                p.target.display()
            )),
        }
    }
    // Create missing folders up front, remembering which ones are ours.
    let mut new_dirs: BTreeSet<PathBuf> = BTreeSet::new();
    for p in &work {
        let mut cur = p.target.parent();
        while let Some(d) = cur {
            if d == game_dir || d.exists() || !d.starts_with(game_dir) || !new_dirs.insert(d.to_path_buf()) {
                break;
            }
            cur = d.parent();
        }
    }
    let mut ordered_dirs: Vec<PathBuf> = new_dirs.into_iter().collect();
    ordered_dirs.sort_by_key(|d| d.components().count());
    for d in ordered_dirs {
        // Not fatal: files have been moved already, so the manifest must still
        // be written. Linking into a missing folder fails with a warning.
        match fs::create_dir(&d) {
            Ok(()) => {
                manifest.created_dirs.insert(d);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => report.warnings.push(format!("creating {}: {e}", d.display())),
        }
    }

    progress.plan(work.len());
    let results: Vec<io::Result<(fs::Metadata, Option<String>)>> = work
        .par_iter()
        .inspect(|_| progress.step())
        .map(|p| {
            // Whatever is still at the target is ours (callers decide, and
            // move foreign files aside): take it out the method's way first.
            if let Some(f) = current.get(&key(&p.target)).and_then(|t| manifest.files.get(t))
                && let Removal::Failed(e) = remove_if_ours(method, &p.target, f)
            {
                return Err(e);
            }
            place(method, &p.source, &p.target)?;
            let md = fs::metadata(&p.target)?;
            let id = (method == DeployMethod::Move).then(|| crate::storage::file_id(&p.target)).flatten();
            Ok((md, id))
        })
        .collect();
    for (p, r) in work.iter().zip(results) {
        match r {
            Ok((md, file_id)) => {
                report.linked += 1;
                // The same target may be recorded under different letter case.
                if let Some(old) = current.get(&key(&p.target)) {
                    manifest.files.remove(old);
                }
                manifest.files.insert(
                    p.target.clone(),
                    ManifestFile {
                        mod_id: p.mod_id.clone(),
                        source: p.source.clone(),
                        size: md.len(),
                        mtime: mtime_ns(&md),
                        file_id,
                    },
                );
            }
            Err(e) => {
                // Not ours any more if it was replaced meanwhile; still ours otherwise.
                report.warnings.push(format!("{}: not deployed, {e}", p.target.display()));
            }
        }
    }

    // 5. Clean up folders we created that removals left empty.
    if report.removed > 0 {
        remove_created_empty_dirs(&mut manifest);
    }

    manifest.deployed_at = Some(Utc::now());
    write_json_atomic(manifest_path, &manifest)?;
    tracing::debug!(elapsed = ?started.elapsed(), "deploy: done");
    Ok(report)
}

/// Put one staged file in place. The target is free by now. Never copies:
/// a method that can't work here fails, and the file is reported.
fn place(method: DeployMethod, source: &Path, target: &Path) -> io::Result<()> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    match method {
        DeployMethod::Hardlink => fs::hard_link(source, target),
        DeployMethod::Symlink => symlink_file(source, target),
        DeployMethod::Move => {
            // Upstream `createLink`: the lnk first, so a crash never leaves a
            // moved file without the note saying where it went.
            let lnk = lnk_path(source);
            let note = serde_json::json!({ "target": target }).to_string();
            fs::write(&lnk, note)?;
            rename_no_clobber(source, target).inspect_err(|_| {
                let _ = fs::remove_file(&lnk);
            })
        }
    }
}

/// Files upstream Vortex currently has deployed in `dir`, from its
/// `vortex.deployment*.json` manifests (`files: []` after a purge there).
/// Deploying over them would make the two managers fight over the folder.
pub fn vortex_deployed_files(dir: &Path) -> usize {
    vortex_manifest_paths(dir).iter().map(|p| vortex_manifest_len(p)).sum()
}

/// Files listed in one of Vortex's deployment manifests.
fn vortex_manifest_len(path: &Path) -> usize {
    #[derive(Deserialize)]
    struct VortexManifest {
        #[serde(default)]
        files: Vec<serde_json::Value>,
    }
    read_json::<VortexManifest>(path).ok().flatten().map(|m| m.files.len()).unwrap_or(0)
}

/// Vortex's deployment manifests in `dir` (`vortex.deployment*.json`).
pub fn vortex_manifest_paths(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = fs::read_dir(dir) else { return Vec::new() };
    let mut paths: Vec<PathBuf> = rd
        .flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().to_ascii_lowercase();
            n.starts_with("vortex.deployment") && n.ends_with(".json")
        })
        .map(|e| e.path())
        .collect();
    paths.sort();
    paths
}

/// Files Vortex has deployed in `dirs` that Vortex RS has not taken over:
/// a manifest taken over by an import (recorded in ours at
/// `manifest_path`) counts while it is unchanged; once Vortex writes it
/// again (it deployed since), its files are Vortex's again.
pub fn vortex_deployed_not_adopted(dirs: &[PathBuf], manifest_path: &Path) -> usize {
    let adopted: Vec<AdoptedManifest> =
        read_json::<Manifest>(manifest_path).ok().flatten().map(|m| m.adopted).unwrap_or_default();
    dirs.iter()
        .flat_map(|d| vortex_manifest_paths(d))
        .filter(|p| {
            let Ok(md) = fs::metadata(p) else { return false };
            let modified = md.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).and_then(|d| u64::try_from(d.as_nanos()).ok());
            !adopted.iter().any(|a| a.path == *p && a.size == md.len() && a.modified == modified)
        })
        .map(|p| vortex_manifest_len(&p))
        .sum()
}

#[derive(Debug, Clone, Default)]
pub struct PurgeReport {
    pub removed: usize,
    /// Files left in place (changed outside Vortex RS, or in use) and backups
    /// that could not be restored.
    pub warnings: Vec<String>,
}

/// Remove everything we deployed that is still ours, and restore backups,
/// with the method the files were deployed with.
pub fn purge(manifest_path: &Path) -> Result<PurgeReport> {
    let Some(mut manifest): Option<Manifest> = read_json(manifest_path)? else {
        return Ok(PurgeReport::default());
    };
    let report = purge_manifest(&mut manifest);
    write_json_atomic(manifest_path, &manifest)?;
    Ok(report)
}

fn purge_manifest(manifest: &mut Manifest) -> PurgeReport {
    let mut report = PurgeReport::default();
    follow_plugin_renames(manifest);
    let method = manifest.method;
    let mut backups = backup_index(manifest);
    let removals: Vec<(PathBuf, Removal)> =
        manifest.files.par_iter().map(|(t, f)| (t.clone(), remove_if_ours(method, t, f))).collect();
    let fold = manifest.fold();
    let mut handled: BTreeSet<String> = BTreeSet::new();
    for (target, removal) in removals {
        handled.insert(key(&target, fold));
        match removal {
            Removal::Failed(e) => {
                // Still deployed: kept in the manifest so the next purge retries.
                report.warnings.push(format!("{}: could not remove it: {e}", target.display()));
                continue;
            }
            Removal::Changed => {
                let note = original_note(manifest, &backups, &target);
                let lost = if method == DeployMethod::Move {
                    "; with move deployment the mod's own copy was there, reinstall the mod to get it back"
                } else {
                    ""
                };
                report.warnings.push(format!("{}: changed outside Vortex RS, left in place{note}{lost}", target.display()));
                if let Some(f) = manifest.files.remove(&target)
                    && method == DeployMethod::Move
                {
                    let _ = fs::remove_file(lnk_path(&f.source));
                }
                continue;
            }
            Removal::Removed => report.removed += 1,
            Removal::Gone => {}
        }
        manifest.files.remove(&target);
        report.warnings.extend(restore_backup(manifest, &mut backups, &target));
    }
    // Backups left from earlier runs (their target was changed then).
    let leftover: Vec<PathBuf> = manifest.backups.keys().filter(|t| !handled.contains(&key(t, fold))).cloned().collect();
    for target in leftover {
        report.warnings.extend(restore_backup(manifest, &mut backups, &target));
    }
    remove_created_empty_dirs(manifest);
    if manifest.files.is_empty() {
        manifest.deployed_at = None;
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::ModRule;

    fn m(id: &str, secs: i64, rules: Vec<ModRule>) -> ModEntry {
        ModEntry {
            id: id.into(),
            name: id.into(),
            version: None,
            mod_type: String::new(),
            enabled: true,
            installed_at: DateTime::from_timestamp(secs, 0).unwrap(),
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
            file_overrides: vec![],
            rules,
            attributes: Default::default(),
        }
    }

    #[test]
    fn detects_files_vortex_deployed() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(vortex_deployed_files(dir.path()), 0);
        fs::write(dir.path().join("vortex.deployment.json"), r#"{"version":1,"files":[{"relPath":"a"},{"relPath":"b"}]}"#).unwrap();
        fs::write(dir.path().join("vortex.deployment.dinput.json"), r#"{"version":1,"files":[{"relPath":"c"}]}"#).unwrap();
        assert_eq!(vortex_deployed_files(dir.path()), 3);
        // After a purge in Vortex the manifest stays, with no files.
        fs::write(dir.path().join("vortex.deployment.json"), r#"{"version":1,"files":[]}"#).unwrap();
        fs::write(dir.path().join("vortex.deployment.dinput.json"), r#"{"version":1,"files":[]}"#).unwrap();
        assert_eq!(vortex_deployed_files(dir.path()), 0);
    }

    #[test]
    fn blacklisted_files_are_not_deployed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("mod");
        for f in [
            "archive/pc/mod/a.archive",
            "vortex_override_instructions.json",
            "sub/Vortex_Override_Instructions.json",
            "meta.ini",
            ".gitignore",
            "x/.git/HEAD",
            "__MACOSX/archive/._a.archive",
            "r6/.gitattributes",
            "git/readme.txt",
        ] {
            let p = root.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, f).unwrap();
        }
        let mut deployed: Vec<String> = staged_files(&root, DeployMethod::Hardlink)
            .into_iter()
            .map(|(rel, _)| rel.to_string_lossy().replace('\\', "/"))
            .collect();
        deployed.sort();
        assert_eq!(deployed, ["archive/pc/mod/a.archive", "git/readme.txt"]);
    }

    #[test]
    fn rules_order_mods() {
        // a installed first, but a must load after b
        let a = m("a", 1, vec![ModRule { kind: RuleKind::After, target: "b".into() }]);
        let b = m("b", 2, vec![]);
        let c = m("c", 3, vec![ModRule { kind: RuleKind::Before, target: "b".into() }]);
        let mut w = vec![];
        let order: Vec<_> = deployment_order(&[&a, &b, &c], &mut w).iter().map(|m| m.id.clone()).collect();
        assert_eq!(order, vec!["c", "b", "a"]);
        assert!(w.is_empty());
    }

    #[test]
    fn deploy_redeploy_purge() {
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path().join("staging");
        let game_dir = dir.path().join("game");
        fs::create_dir_all(game_dir.join("archive/pc/mod")).unwrap();
        fs::write(game_dir.join("vanilla.ini"), b"original").unwrap();
        for (id, content) in [("m1", "one"), ("m2", "two")] {
            let p = staging.join(id).join("archive/pc/mod");
            fs::create_dir_all(&p).unwrap();
            fs::write(p.join("shared.archive"), content).unwrap();
        }
        fs::write(staging.join("m2").join("vanilla.ini"), b"modded").unwrap();
        let mut mods = BTreeMap::new();
        mods.insert("m1".to_string(), m("m1", 1, vec![]));
        mods.insert("m2".to_string(), m("m2", 2, vec![]));
        let game = crate::games::cyberpunk2077::Cyberpunk2077;
        let manifest = dir.path().join("deployment.json");

        let r = deploy(&game, &game_dir, &staging, &mods, &manifest).unwrap();
        assert_eq!(r.conflicts, 1);
        assert_eq!(fs::read_to_string(game_dir.join("archive/pc/mod/shared.archive")).unwrap(), "two");
        assert_eq!(fs::read_to_string(game_dir.join("vanilla.ini")).unwrap(), "modded");
        assert!(game_dir.join("vanilla.ini.vortex_backup").exists());

        // m1 must now win
        mods.get_mut("m1").unwrap().rules.push(ModRule { kind: RuleKind::After, target: "m2".into() });
        let r = deploy(&game, &game_dir, &staging, &mods, &manifest).unwrap();
        assert_eq!(r.linked, 1);
        assert_eq!(fs::read_to_string(game_dir.join("archive/pc/mod/shared.archive")).unwrap(), "one");

        let r = purge(&manifest).unwrap();
        assert_eq!(r.removed, 2);
        assert!(r.warnings.is_empty(), "{:?}", r.warnings);
        assert!(!game_dir.join("archive/pc/mod/shared.archive").exists());
        assert_eq!(fs::read_to_string(game_dir.join("vanilla.ini")).unwrap(), "original");
        // the vanilla archive/pc/mod folder existed before and must survive
        assert!(game_dir.join("archive/pc/mod").is_dir());
    }

    struct Setup {
        _dir: tempfile::TempDir,
        staging: PathBuf,
        game_dir: PathBuf,
        manifest: PathBuf,
        mods: BTreeMap<String, ModEntry>,
    }

    /// Mods `(id, relative file, content)`, all enabled.
    fn setup(files: &[(&str, &str, &str)]) -> Setup {
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path().join("staging");
        let game_dir = dir.path().join("game");
        fs::create_dir_all(&game_dir).unwrap();
        let mut mods = BTreeMap::new();
        for (i, (id, rel, content)) in files.iter().enumerate() {
            let p = staging.join(id).join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, content).unwrap();
            mods.entry(id.to_string()).or_insert_with(|| m(id, i as i64, vec![]));
        }
        let manifest = dir.path().join("deployment.json");
        Setup { _dir: dir, staging, game_dir, manifest, mods }
    }

    impl Setup {
        fn deploy(&self) -> DeployReport {
            let game = crate::games::cyberpunk2077::Cyberpunk2077;
            deploy(&game, &self.game_dir, &self.staging, &self.mods, &self.manifest).unwrap()
        }
        fn read(&self, rel: &str) -> Option<String> {
            fs::read_to_string(self.game_dir.join(rel)).ok()
        }
        fn enable(&mut self, id: &str, on: bool) {
            self.mods.get_mut(id).unwrap().enabled = on;
        }
    }

    /// Replace a file with a new one, the way games and editors save
    /// (a different file, not an edit of the hard link).
    fn replace(path: &Path, content: &str) {
        fs::remove_file(path).unwrap();
        fs::write(path, content).unwrap();
    }

    fn set_mtime(path: &Path, secs: u64) {
        let t = UNIX_EPOCH + std::time::Duration::from_secs(secs);
        fs::File::options().write(true).open(path).unwrap().set_modified(t).unwrap();
    }

    #[test]
    fn changed_files_are_never_deleted() {
        let mut s = setup(&[("m1", "cfg/user.ini", "from m1"), ("m2", "cfg/user.ini", "from m2")]);
        fs::create_dir_all(s.game_dir.join("cfg")).unwrap();
        fs::write(s.game_dir.join("cfg/user.ini"), "original").unwrap();
        s.enable("m2", false);
        s.deploy();
        assert_eq!(s.read("cfg/user.ini").unwrap(), "from m1");
        assert_eq!(s.read("cfg/user.ini.vortex_backup").unwrap(), "original");

        // The game saves its own version over the deployed file.
        replace(&s.game_dir.join("cfg/user.ini"), "edited in game");

        // Disabling the mod leaves the changed file and says so.
        s.enable("m1", false);
        let r = s.deploy();
        assert_eq!(r.removed, 0);
        assert!(r.warnings.iter().any(|w| w.contains("changed outside Vortex RS")), "{:?}", r.warnings);
        assert_eq!(s.read("cfg/user.ini").unwrap(), "edited in game");
        assert_eq!(s.read("cfg/user.ini.vortex_backup").unwrap(), "original");

        // Another mod needs the place: the changed file is moved aside, never
        // deleted, and the game's original stays the tracked backup.
        s.enable("m2", true);
        let r = s.deploy();
        assert_eq!(s.read("cfg/user.ini").unwrap(), "from m2");
        assert_eq!(s.read("cfg/user.ini.vortex_backup.1").unwrap(), "edited in game");
        assert!(r.warnings.iter().any(|w| w.contains("user.ini.vortex_backup.1")), "{:?}", r.warnings);

        let p = purge(&s.manifest).unwrap();
        assert_eq!(p.removed, 1);
        assert!(p.warnings.is_empty(), "{:?}", p.warnings);
        assert_eq!(s.read("cfg/user.ini").unwrap(), "original");
        assert!(s.read("cfg/user.ini.vortex_backup").is_none());
        assert_eq!(s.read("cfg/user.ini.vortex_backup.1").unwrap(), "edited in game");
    }

    #[test]
    fn a_same_size_replacement_is_not_ours() {
        let mut s = setup(&[("m1", "data.txt", "aaaa")]);
        set_mtime(&s.staging.join("m1/data.txt"), 1_600_000_000);
        s.deploy();
        replace(&s.game_dir.join("data.txt"), "bbbb");

        // Size alone said "ours" and deleted it; now it stays.
        s.enable("m1", false);
        let r = s.deploy();
        assert_eq!(r.removed, 0);
        assert_eq!(s.read("data.txt").unwrap(), "bbbb");
        assert_eq!(purge(&s.manifest).unwrap().removed, 0);
        assert_eq!(s.read("data.txt").unwrap(), "bbbb");
    }

    #[test]
    fn a_changed_file_of_an_enabled_mod_is_left_alone() {
        let s = setup(&[("m1", "data.txt", "mod")]);
        s.deploy();
        replace(&s.game_dir.join("data.txt"), "the user's");
        let r = s.deploy();
        assert_eq!(r.linked, 0);
        assert!(r.warnings.iter().any(|w| w.contains("left as it is")), "{:?}", r.warnings);
        assert_eq!(s.read("data.txt").unwrap(), "the user's");
    }

    #[test]
    fn an_in_place_edit_of_a_link_is_still_ours() {
        let mut s = setup(&[("m1", "data.txt", "mod")]);
        s.deploy();
        // Writing through the hard link edits the staged file too.
        fs::write(s.game_dir.join("data.txt"), "edited through the link").unwrap();
        let r = s.deploy();
        assert_eq!((r.unchanged, r.linked), (1, 0));
        assert!(r.warnings.is_empty(), "{:?}", r.warnings);
        s.enable("m1", false);
        assert_eq!(s.deploy().removed, 1);
        assert!(s.read("data.txt").is_none());
        assert_eq!(fs::read_to_string(s.staging.join("m1/data.txt")).unwrap(), "edited through the link");
    }

    #[test]
    fn a_reinstalled_mod_is_redeployed() {
        let s = setup(&[("m1", "data.txt", "version 1")]);
        s.deploy();
        let staged = s.staging.join("m1/data.txt");
        replace(&staged, "version 2");
        set_mtime(&staged, 1_700_000_000);
        let r = s.deploy();
        assert_eq!(r.linked, 1);
        assert_eq!(s.read("data.txt").unwrap(), "version 2");
    }

    #[test]
    fn manifests_without_times_still_work() {
        let mut s = setup(&[("m1", "data.txt", "mod"), ("m2", "other.txt", "other")]);
        s.deploy();
        let mut manifest: Manifest = read_json(&s.manifest).unwrap().unwrap();
        for f in manifest.files.values_mut() {
            f.mtime = None;
        }
        write_json_atomic(&s.manifest, &manifest).unwrap();
        // m2's file was replaced while the manifest had no times.
        replace(&s.game_dir.join("other.txt"), "users");

        let r = s.deploy();
        assert_eq!(r.unchanged, 1);
        let manifest: Manifest = read_json(&s.manifest).unwrap().unwrap();
        assert!(manifest.files.values().filter(|f| f.mod_id == "m1").all(|f| f.mtime.is_some()));

        s.enable("m1", false);
        s.enable("m2", false);
        let r = s.deploy();
        assert_eq!(r.removed, 1);
        assert!(s.read("data.txt").is_none());
        assert_eq!(s.read("other.txt").unwrap(), "users");
    }

    /// The disk was full when the list of deployed files was saved: our links
    /// were then taken for the game's own files and "backed up", and a purge
    /// put them back.
    #[test]
    fn links_the_manifest_does_not_know_are_still_ours() {
        let mut s = setup(&[("m1", "cfg/a.ini", "from m1")]);
        s.deploy();
        fs::remove_file(&s.manifest).unwrap();

        let r = s.deploy();
        assert_eq!((r.linked, r.unchanged), (0, 1), "{r:?}");
        assert_eq!(s.read("cfg/a.ini.vortex_backup"), None);
        s.enable("m1", false);
        s.deploy();
        assert_eq!(s.read("cfg/a.ini"), None, "taken out of the game");
    }

    #[test]
    fn a_stray_backup_file_is_not_taken_for_ours() {
        // A `.vortex_backup` the manifest doesn't know (left by Vortex, or a crash).
        let s = setup(&[("m1", "data.txt", "mod")]);
        fs::write(s.game_dir.join("data.txt"), "original").unwrap();
        fs::write(s.game_dir.join("data.txt.vortex_backup"), "stray").unwrap();
        s.deploy();
        assert_eq!(s.read("data.txt").unwrap(), "mod");
        assert_eq!(s.read("data.txt.vortex_backup").unwrap(), "stray");
        assert_eq!(s.read("data.txt.vortex_backup.1").unwrap(), "original");
        purge(&s.manifest).unwrap();
        assert_eq!(s.read("data.txt").unwrap(), "original");
        assert_eq!(s.read("data.txt.vortex_backup").unwrap(), "stray");
    }

    /// On Linux the game folder is a Windows game's once it has its program.
    fn windows_game(s: &Setup) {
        fs::create_dir_all(s.game_dir.join("bin/x64")).unwrap();
        fs::write(s.game_dir.join("bin/x64/Cyberpunk2077.exe"), "MZ").unwrap();
    }

    /// What is in `dir`, in lower case: two spellings of one name show up twice.
    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_lowercase()).collect();
        names.sort();
        names
    }

    #[test]
    fn folders_that_only_differ_in_case_are_one_folder() {
        let mut s = setup(&[
            ("m1", "Textures/Rock/a.dds", "m1 a"),
            ("m1", "Textures/Rock/shared.dds", "m1 shared"),
            ("m2", "textures/rock/b.dds", "m2 b"),
            ("m2", "textures/rock/SHARED.dds", "m2 shared"),
        ]);
        windows_game(&s);
        let r = s.deploy();
        assert_eq!((r.linked, r.conflicts, r.warnings), (3, 1, vec![]));
        assert_eq!(names(&s.game_dir), ["bin", "textures"]);
        assert_eq!(names(&s.game_dir.join("Textures")), ["rock"]);
        let rock = s.game_dir.join("Textures/Rock");
        assert_eq!(names(&rock), ["a.dds", "b.dds", "shared.dds"]);
        let shared = || fs::read_dir(&rock).unwrap().flatten().find(|e| e.file_name().to_string_lossy().to_lowercase() == "shared.dds").map(|e| fs::read_to_string(e.path()).unwrap());
        assert_eq!(shared().unwrap(), "m2 shared", "the later mod wins");

        // Nothing to do the second time.
        let r = s.deploy();
        assert_eq!((r.linked, r.removed, r.unchanged), (0, 0, 3));

        // Without one mod the other's files are all there, in the same folder.
        s.enable("m2", false);
        let r = s.deploy();
        assert!(r.warnings.is_empty(), "{:?}", r.warnings);
        assert_eq!(names(&s.game_dir.join("Textures")), ["rock"]);
        assert_eq!(names(&rock), ["a.dds", "shared.dds"]);
        assert_eq!(shared().unwrap(), "m1 shared");
        s.enable("m1", false);
        s.deploy();
        assert_eq!(names(&s.game_dir), ["bin"]);
    }

    #[test]
    fn a_game_file_spelled_differently_is_replaced_and_comes_back() {
        let s = setup(&[("m1", "data/interface/MAP.txt", "mod")]);
        windows_game(&s);
        fs::create_dir_all(s.game_dir.join("Data/Interface")).unwrap();
        fs::write(s.game_dir.join("Data/Interface/map.txt"), "game").unwrap();
        s.deploy();
        assert_eq!(names(&s.game_dir), ["bin", "data"]);
        assert_eq!(names(&s.game_dir.join("Data")), ["interface"]);
        assert_eq!(s.read("Data/Interface/map.txt").unwrap(), "mod");
        assert_eq!(names(&s.game_dir.join("Data/Interface")), ["map.txt", "map.txt.vortex_backup"]);
        purge(&s.manifest).unwrap();
        assert_eq!(names(&s.game_dir.join("Data/Interface")), ["map.txt"]);
        assert_eq!(s.read("Data/Interface/map.txt").unwrap(), "game");
    }

    /// A native Linux game tells the two apart.
    #[cfg(target_os = "linux")]
    #[test]
    fn native_games_keep_exact_names() {
        let s = setup(&[("m1", "Mods/A/x.txt", "upper"), ("m2", "Mods/a/x.txt", "lower")]);
        let r = s.deploy();
        assert_eq!((r.linked, r.conflicts), (2, 0));
        assert_eq!(names(&s.game_dir.join("Mods")), ["a", "a"]);
        purge(&s.manifest).unwrap();
        assert!(names(&s.game_dir).is_empty());
    }

    /// The Mac version of Cyberpunk: mods keep their Windows paths in staging
    /// and get their place when they are deployed.
    #[test]
    fn windows_mods_get_their_place_in_the_mac_version() {
        let s = setup(&[
            ("a", "archive/pc/mod/shared.archive", "from a"),
            ("a", "archive/pc/mod/a.archive", "a"),
            ("a", "archive/pc/mod/a.archive.xl", "needs ArchiveXL"),
            ("a", "bin/x64/plugins/cyber_engine_tweaks/mods/A/init.lua", "needs CET"),
            ("b", "archive/pc/mod/shared.archive", "from b"),
            ("b", "mods/B/archives/b.archive", "redmod"),
            ("b", "r6/scripts/B/b.reds", "script"),
        ]);
        let program = s.game_dir.join("Cyberpunk2077.app/Contents/MacOS/Cyberpunk2077");
        fs::create_dir_all(program.parent().unwrap()).unwrap();
        fs::write(&program, "").unwrap();
        let mut mods = s.mods.clone();
        // A collection's override names the Windows path.
        mods.get_mut("b").unwrap().file_overrides = vec!["archive/pc/mod/shared.archive".into()];
        let game = crate::games::cyberpunk2077::Cyberpunk2077;
        let r = super::deploy(&game, &s.game_dir, &s.staging, &mods, &s.manifest).unwrap();
        assert!(r.warnings.is_empty(), "{:?}", r.warnings);
        assert_eq!(r.linked, 4);
        assert_eq!(s.read("archive/Mac/mod/shared.archive").as_deref(), Some("from a"));
        assert_eq!(s.read("archive/Mac/mod/a.archive").as_deref(), Some("a"));
        assert_eq!(s.read("archive/Mac/mod/zz_redmod_B_b.archive").as_deref(), Some("redmod"));
        assert_eq!(s.read("r6/scripts/B/b.reds").as_deref(), Some("script"));
        for windows in ["archive/pc", "bin", "mods"] {
            assert!(!s.game_dir.join(windows).exists(), "{windows}");
        }
        assert!(s.staging.join("a/archive/pc/mod/a.archive.xl").is_file(), "kept in the mod's folder");

        // Nothing to do the second time, and nothing left after a purge.
        let again = super::deploy(&game, &s.game_dir, &s.staging, &mods, &s.manifest).unwrap();
        assert_eq!((again.linked, again.removed, again.unchanged), (0, 0, 4));
        super::purge(&s.manifest).unwrap();
        assert!(!s.game_dir.join("archive").exists() && !s.game_dir.join("r6").exists());
        assert!(program.is_file());
    }

    #[test]
    fn a_file_override_hands_the_file_to_another_mod() {
        // m2 loads last and would win both files; it overrides (skips) one.
        let mut s = setup(&[("m1", "Data/a.txt", "m1 a"), ("m1", "b.txt", "m1 b"), ("m2", "Data/a.txt", "m2 a"), ("m2", "b.txt", "m2 b")]);
        // A Windows game: case and separators don't matter.
        windows_game(&s);
        s.mods.get_mut("m2").unwrap().file_overrides = vec!["data\\A.txt".into()];
        let r = s.deploy();
        assert_eq!(r.conflicts, 2);
        assert_eq!(s.read("Data/a.txt").unwrap(), "m1 a");
        assert_eq!(s.read("b.txt").unwrap(), "m2 b");
        // Disabling the mod the file was handed to: the override has nobody
        // to step aside for, so the file still comes from m2.
        s.enable("m1", false);
        s.deploy();
        assert_eq!(s.read("Data/a.txt").unwrap(), "m2 a");
        // Dropping the override: the load order decides again.
        s.enable("m1", true);
        s.mods.get_mut("m2").unwrap().file_overrides.clear();
        s.deploy();
        assert_eq!(s.read("Data/a.txt").unwrap(), "m2 a");
        assert_eq!(s.read("b.txt").unwrap(), "m2 b");
    }

    #[test]
    fn file_overrides_cannot_leave_the_game_folder() {
        let mut s = setup(&[("m1", "data.txt", "mod")]);
        s.mods.get_mut("m1").unwrap().file_overrides = vec!["../../outside.txt".into(), "C:\\evil.txt".into()];
        let r = s.deploy();
        assert_eq!(r.warnings.iter().filter(|w| w.contains("points outside the mod")).count(), 2);
        assert!(!s.game_dir.parent().unwrap().join("outside.txt").exists());
        assert_eq!(s.read("data.txt").unwrap(), "mod");
    }

    impl Setup {
        fn deploy_by(&self, method: DeployMethod) -> DeployReport {
            let game = crate::games::cyberpunk2077::Cyberpunk2077;
            deploy_with_method(&game, &self.game_dir, &self.staging, &self.mods, &self.manifest, method).unwrap()
        }
        fn staged(&self, id: &str, rel: &str) -> Option<String> {
            fs::read_to_string(self.staging.join(id).join(rel)).ok()
        }
        fn lnks(&self) -> usize {
            walkdir::WalkDir::new(&self.staging)
                .into_iter()
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().ends_with(LNK_EXT))
                .count()
        }
    }

    /// The methods this machine can do (symlinks need Developer Mode or
    /// administrator rights on Windows).
    fn usable_methods(s: &Setup) -> Vec<DeployMethod> {
        let game = crate::games::cyberpunk2077::Cyberpunk2077;
        method_statuses(&game, &s.game_dir, &s.staging)
            .into_iter()
            .filter_map(|(m, problem)| match problem {
                None => Some(m),
                Some(p) => {
                    eprintln!("skipping {}: {}", m.name(), p.description);
                    None
                }
            })
            .collect()
    }

    #[test]
    fn every_method_deploys_and_purges_without_touching_foreign_files() {
        for method in usable_methods(&setup(&[("x", "x", "x")])) {
            let mut s = setup(&[
                ("m1", "data/a.txt", "a1"),
                ("m1", "data/shared.txt", "s1"),
                ("m1", "vanilla.txt", "modded"),
                ("m2", "data/shared.txt", "s2"),
                ("m2", "cfg/new.ini", "new"),
            ]);
            fs::write(s.game_dir.join("vanilla.txt"), "orig").unwrap();
            fs::create_dir_all(s.game_dir.join("data")).unwrap();
            fs::write(s.game_dir.join("data/user.txt"), "the user's").unwrap();

            let r = s.deploy_by(method);
            assert!(r.warnings.is_empty(), "{method:?}: {:?}", r.warnings);
            assert_eq!(r.linked, 4, "{method:?}");
            assert_eq!(s.read("data/shared.txt").unwrap(), "s2", "{method:?}");
            assert_eq!(s.read("vanilla.txt").unwrap(), "modded", "{method:?}");
            assert_eq!(s.read("vanilla.txt.vortex_backup").unwrap(), "orig", "{method:?}");
            match method {
                DeployMethod::Hardlink => assert!(!fs::symlink_metadata(s.game_dir.join("data/a.txt")).unwrap().is_symlink()),
                DeployMethod::Symlink => assert!(fs::symlink_metadata(s.game_dir.join("data/a.txt")).unwrap().is_symlink()),
                DeployMethod::Move => {
                    assert_eq!(s.staged("m1", "data/a.txt"), None, "moved, not copied");
                    assert_eq!(s.lnks(), 4);
                    // The losing m1 copy of shared.txt stays staged.
                    assert_eq!(s.staged("m1", "data/shared.txt").unwrap(), "s1");
                }
            }
            let manifest = read_manifest(&s.manifest).unwrap().unwrap();
            assert_eq!(manifest.method, method);

            // Nothing changed: nothing is touched.
            let r = s.deploy_by(method);
            assert_eq!((r.linked, r.unchanged, r.removed), (0, 4, 0), "{method:?}: {:?}", r.warnings);

            // m2 off: m1's shared.txt takes its place, m2's file goes back.
            s.enable("m2", false);
            let r = s.deploy_by(method);
            assert!(r.warnings.is_empty(), "{method:?}: {:?}", r.warnings);
            assert_eq!(s.read("data/shared.txt").unwrap(), "s1", "{method:?}");
            assert_eq!(s.read("cfg/new.ini"), None, "{method:?}");
            assert!(!s.game_dir.join("cfg").exists(), "{method:?}: the folder we made is gone");
            assert_eq!(s.staged("m2", "data/shared.txt").unwrap(), "s2", "{method:?}");
            assert_eq!(s.staged("m2", "cfg/new.ini").unwrap(), "new", "{method:?}");

            // The user replaces a deployed file: it is theirs now.
            replace(&s.game_dir.join("data/a.txt"), "user edit");
            let r = purge(&s.manifest).unwrap();
            assert_eq!(r.removed, 2, "{method:?}: {:?}", r.warnings);
            assert_eq!(r.warnings.len(), 1, "{method:?}: {:?}", r.warnings);
            assert!(r.warnings[0].contains("changed outside Vortex RS"), "{:?}", r.warnings);
            assert_eq!(s.read("data/a.txt").unwrap(), "user edit", "{method:?}");
            assert_eq!(s.read("data/user.txt").unwrap(), "the user's", "{method:?}");
            assert_eq!(s.read("vanilla.txt").unwrap(), "orig", "{method:?}");
            assert_eq!(s.read("data/shared.txt"), None, "{method:?}");
            assert_eq!(s.staged("m1", "data/shared.txt").unwrap(), "s1", "{method:?}");
            assert_eq!(s.staged("m1", "vanilla.txt").unwrap(), "modded", "{method:?}");
            assert_eq!(s.lnks(), 0, "{method:?}");
            assert!(read_manifest(&s.manifest).unwrap().unwrap().files.is_empty());
        }
    }

    #[test]
    fn ghosted_plugins_stay_deployed_by_every_method() {
        for method in usable_methods(&setup(&[("x", "x", "x")])) {
            let s = setup(&[("m1", "Data/a.esp", "plugin"), ("m1", "Data/b.txt", "b")]);
            assert!(s.deploy_by(method).warnings.is_empty());
            let data = s.game_dir.join("Data");
            let staged_name = |rel: &str| match method {
                DeployMethod::Move => s.staging.join("m1").join(format!("{rel}{LNK_EXT}")).is_file(),
                _ => s.staged("m1", rel).is_some(),
            };

            // Ghosted from the plugins page: the staged file is renamed too.
            assert!(rename_deployed(&s.manifest, &data.join("a.esp"), &data.join("a.esp.ghost")).unwrap());
            assert_eq!((s.read("Data/a.esp"), s.read("Data/a.esp.ghost").as_deref()), (None, Some("plugin")), "{method:?}");
            assert!(staged_name("Data/a.esp.ghost") && !staged_name("Data/a.esp"), "{method:?}");
            let r = s.deploy_by(method);
            assert_eq!((r.linked, r.removed, r.unchanged), (0, 0, 2), "{method:?}: {:?}", r.warnings);
            assert!(r.warnings.is_empty(), "{method:?}: {:?}", r.warnings);

            // Unghosted in the game folder alone (libloadorder activating
            // it): followed, nothing redeployed or reported.
            fs::rename(data.join("a.esp.ghost"), data.join("a.esp")).unwrap();
            let r = s.deploy_by(method);
            assert_eq!((r.linked, r.removed, r.unchanged), (0, 0, 2), "{method:?}: {:?}", r.warnings);
            assert!(r.warnings.is_empty(), "{method:?}: {:?}", r.warnings);
            assert!(staged_name("Data/a.esp") && !staged_name("Data/a.esp.ghost"), "{method:?}");
            assert_eq!(s.read("Data/a.esp").as_deref(), Some("plugin"), "{method:?}");

            // Files that aren't ours aren't renamed this way.
            fs::write(data.join("c.esp"), "the user's").unwrap();
            assert!(!rename_deployed(&s.manifest, &data.join("c.esp"), &data.join("c.esp.ghost")).unwrap());
            assert!(rename_deployed(&s.manifest, &data.join("a.esp"), &data.join("c.esp")).is_err(), "never onto a file");

            // Ghosted again, then unghosted outside: a purge still takes it out.
            assert!(rename_deployed(&s.manifest, &data.join("a.esp"), &data.join("a.esp.ghost")).unwrap());
            fs::rename(data.join("a.esp.ghost"), data.join("a.esp")).unwrap();
            let r = purge(&s.manifest).unwrap();
            assert!(r.warnings.is_empty(), "{method:?}: {:?}", r.warnings);
            assert_eq!((s.read("Data/a.esp"), s.read("Data/a.esp.ghost")), (None, None), "{method:?}");
            assert_eq!(s.staged("m1", "Data/a.esp").as_deref(), Some("plugin"), "{method:?}");
            assert_eq!(s.read("Data/c.esp").as_deref(), Some("the user's"));
        }
    }

    #[test]
    fn unghosting_is_followed_without_parsing_manifests_with_no_ghost() {
        let s = setup(&[("m1", "Data/a.esp", "plugin")]);
        assert!(s.deploy_by(DeployMethod::Hardlink).warnings.is_empty());
        let data = s.game_dir.join("Data");
        assert!(rename_deployed(&s.manifest, &data.join("a.esp"), &data.join("a.esp.ghost")).unwrap());
        // libloadorder activates it: the manifest's ghost is followed.
        fs::rename(data.join("a.esp.ghost"), data.join("a.esp")).unwrap();
        assert_eq!(follow_unghosted_plugins_at(&s.manifest).unwrap(), 1);
        assert_eq!(s.staged("m1", "Data/a.esp").as_deref(), Some("plugin"));
        assert_eq!(follow_unghosted_plugins_at(&s.manifest).unwrap(), 0);

        // No ".ghost" anywhere: the file isn't even parsed.
        let junk = s.game_dir.join("junk.json");
        fs::write(&junk, "not json").unwrap();
        assert_eq!(follow_unghosted_plugins_at(&junk).unwrap(), 0);
        assert!(follow_plugin_renames_at(&junk).is_err());
        assert_eq!(follow_unghosted_plugins_at(&s.game_dir.join("missing.json")).unwrap(), 0);
    }

    #[test]
    fn plugin_names_toggle_their_ghost() {
        assert_eq!(toggled_ghost("A.esp").as_deref(), Some("A.esp.ghost"));
        assert_eq!(toggled_ghost("A.ESM.GHOST").as_deref(), Some("A.ESM"));
        assert_eq!(toggled_ghost("readme.txt"), None);
        assert_eq!(toggled_ghost("readme.txt.ghost"), None);
    }

    #[test]
    fn a_foreign_file_is_never_overwritten_by_any_method() {
        for method in usable_methods(&setup(&[("x", "x", "x")])) {
            let s = setup(&[("m1", "data/a.txt", "mod")]);
            let r = s.deploy_by(method);
            assert!(r.warnings.is_empty());
            // Something else replaces our file, then the mod changes.
            replace(&s.game_dir.join("data/a.txt"), "theirs");
            if method != DeployMethod::Move {
                replace(&s.staging.join("m1/data/a.txt"), "mod v2");
            }
            let r = s.deploy_by(method);
            assert_eq!(s.read("data/a.txt").unwrap(), "theirs", "{method:?}");
            assert!(r.warnings.iter().any(|w| w.contains("changed outside")), "{method:?}: {:?}", r.warnings);
            purge(&s.manifest).unwrap();
            assert_eq!(s.read("data/a.txt").unwrap(), "theirs", "{method:?}");
        }
    }

    #[test]
    fn switching_methods_purges_the_old_deployment_first() {
        let s = setup(&[("m1", "data/a.txt", "a"), ("m1", "b.txt", "b")]);
        let methods = usable_methods(&s);
        assert!(methods.contains(&DeployMethod::Hardlink) && methods.contains(&DeployMethod::Move));
        s.deploy_by(DeployMethod::Hardlink);
        let r = s.deploy_by(DeployMethod::Move);
        assert!(r.warnings.is_empty(), "{:?}", r.warnings);
        assert_eq!((r.removed, r.linked), (2, 2));
        assert_eq!(s.staged("m1", "b.txt"), None);
        assert_eq!(s.lnks(), 2);
        let r = s.deploy_by(DeployMethod::Hardlink);
        assert!(r.warnings.is_empty(), "{:?}", r.warnings);
        assert_eq!(s.staged("m1", "b.txt").unwrap(), "b");
        assert_eq!(s.read("b.txt").unwrap(), "b");
        assert_eq!(s.lnks(), 0);
        assert_eq!(read_manifest(&s.manifest).unwrap().unwrap().method, DeployMethod::Hardlink);
    }

    #[test]
    fn move_deployment_reports_a_deleted_file() {
        let s = setup(&[("m1", "a.txt", "a"), ("m1", "b.txt", "b")]);
        s.deploy_by(DeployMethod::Move);
        fs::remove_file(s.game_dir.join("a.txt")).unwrap();
        let r = s.deploy_by(DeployMethod::Move);
        assert!(r.warnings.iter().any(|w| w.contains("deleted outside")), "{:?}", r.warnings);
        assert_eq!(s.lnks(), 1, "only b.txt is still out");
        let r = purge(&s.manifest).unwrap();
        assert!(r.warnings.is_empty(), "{:?}", r.warnings);
        assert_eq!(s.staged("m1", "b.txt").unwrap(), "b");
        assert_eq!(s.lnks(), 0);
    }

    #[test]
    fn a_missing_staging_folder_removes_nothing() {
        let mut s = setup(&[("m1", "a.txt", "a"), ("m2", "b.txt", "b"), ("m3", "c.txt", "c")]);
        s.deploy_by(DeployMethod::Hardlink);
        // The whole staging folder is gone (a disconnected drive).
        let away = s.staging.with_file_name("elsewhere");
        fs::rename(&s.staging, &away).unwrap();
        let game = crate::games::cyberpunk2077::Cyberpunk2077;
        let e = deploy(&game, &s.game_dir, &s.staging, &s.mods, &s.manifest).unwrap_err();
        assert!(e.to_string().contains("staging folder"), "{e}");
        assert_eq!(s.read("a.txt").unwrap(), "a");
        fs::rename(&away, &s.staging).unwrap();
        // One enabled mod's folder is gone: its files stay, the rest deploys.
        fs::remove_dir_all(s.staging.join("m1")).unwrap();
        s.enable("m3", false);
        let r = s.deploy_by(DeployMethod::Hardlink);
        assert!(r.warnings.iter().any(|w| w.contains("m1") && w.contains("missing")), "{:?}", r.warnings);
        assert_eq!(s.read("a.txt").unwrap(), "a");
        assert_eq!(s.read("c.txt"), None);
        assert!(read_manifest(&s.manifest).unwrap().unwrap().files.contains_key(&s.game_dir.join("a.txt")));
    }

    #[test]
    fn method_checks() {
        let s = setup(&[("m1", "a.txt", "a")]);
        let cp = crate::games::cyberpunk2077::Cyberpunk2077;
        let sky = crate::games::skyrimse::SkyrimSE;
        assert_eq!(method_problem(DeployMethod::Hardlink, &cp, &s.game_dir, &s.staging), None);
        assert_eq!(method_problem(DeployMethod::Move, &cp, &s.game_dir, &s.staging), None);
        let p = method_problem(DeployMethod::Symlink, &sky, &s.game_dir, &s.staging).unwrap();
        assert_eq!(p.description, "Incompatible with \"Skyrim Special Edition\".");
        let missing = s.game_dir.join("nope");
        assert_eq!(method_problem(DeployMethod::Hardlink, &cp, &missing, &s.staging).unwrap().description, "Game not discovered.");
        // No canary is left behind.
        assert!(fs::read_dir(&s.game_dir).unwrap().next().is_none());
        assert!(!s.staging.join(CANARY).exists());
        assert_eq!(DeployMethod::from_id("move_activator"), Some(DeployMethod::Move));
        assert_eq!(staged_name("x.esp.vortex_lnk"), "x.esp");
    }
}
