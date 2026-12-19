//! Executes a parsed [`ModuleConfig`] the way upstream's XmlScript engine
//! does: walk the install steps in order, skip invisible ones, pick plugins
//! per group (recorded collection choices or the defaults), let selected
//! plugins set condition flags, then add the conditional file installs.
//! [`plan`] turns the chosen file entries into instructions.

use std::cell::RefCell;
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::ops::Bound;
use std::path::{Path, PathBuf};

use super::script::{Condition, FileEntry, FileState, Group, GroupType, ModuleConfig, PluginType, TypeDescriptor};
use crate::install::{FomodChoices, FomodGroupChoice, FomodPluginChoice, FomodStepChoice, Instruction, paths};

/// Answers `fileDependency` questions from the game folder.
///
/// Upstream asks Vortex for the (active) plugin list. Without one, a file
/// that exists counts as `Active` and anything else as `Missing`, so
/// `Inactive` never matches. Paths are tried relative to the game folder and
/// to its `Data` folder (Bethesda games, whose FOMOD paths are relative to
/// `Data`), case-insensitively.
pub(super) struct FileProbe<'g> {
    game_dir: &'g Path,
    cache: RefCell<HashMap<String, FileState>>,
}

impl<'g> FileProbe<'g> {
    pub(super) fn new(game_dir: &'g Path) -> Self {
        FileProbe { game_dir, cache: RefCell::default() }
    }

    fn state(&self, path: &str) -> FileState {
        let key = path.to_lowercase();
        if let Some(state) = self.cache.borrow().get(&key) {
            return *state;
        }
        let exists = !self.game_dir.as_os_str().is_empty()
            && !path.is_empty()
            && (exists_ci(self.game_dir, path) || exists_ci(&self.game_dir.join("Data"), path));
        let state = if exists { FileState::Active } else { FileState::Missing };
        self.cache.borrow_mut().insert(key, state);
        state
    }
}

/// Does `base/rel` exist, ignoring case (matters on case-sensitive file systems)?
fn exists_ci(base: &Path, rel: &str) -> bool {
    if base.join(native(rel)).exists() {
        return true;
    }
    let mut dir = base.to_path_buf();
    for part in rel.split('/') {
        let wanted = part.to_lowercase();
        let Ok(entries) = fs::read_dir(&dir) else { return false };
        let found = entries.filter_map(Result::ok).find(|e| e.file_name().to_string_lossy().to_lowercase() == wanted);
        match found {
            Some(entry) => dir = entry.path(),
            None => return false,
        }
    }
    true
}

fn native(rel: &str) -> PathBuf {
    rel.split('/').filter(|p| !p.is_empty()).collect()
}

/// Condition flags plus the file probe: everything conditions are evaluated against.
pub(super) struct Env<'p, 'g> {
    pub flags: HashMap<String, String>,
    pub probe: &'p FileProbe<'g>,
}

impl Env<'_, '_> {
    pub(super) fn holds(&self, condition: &Condition) -> bool {
        match condition {
            Condition::All(parts) => parts.iter().all(|c| self.holds(c)),
            Condition::Any(parts) => parts.is_empty() || parts.iter().any(|c| self.holds(c)),
            // Flag names and values compare exactly, like upstream.
            Condition::Flag { name, value } => self.flags.get(name).map_or("", String::as_str) == value.as_str(),
            Condition::File { path, state } => self.probe.state(path) == *state,
            Condition::Satisfied => true,
        }
    }

    pub(super) fn plugin_type(&self, descriptor: &TypeDescriptor) -> PluginType {
        match descriptor {
            TypeDescriptor::Fixed(kind) => *kind,
            TypeDescriptor::Conditional { default, patterns } => {
                patterns.iter().find(|(condition, _)| self.holds(condition)).map_or(*default, |(_, kind)| *kind)
            }
        }
    }
}

/// The outcome of running the script.
pub(super) struct Decision<'c> {
    /// File entries to install: required files, then those of plugins in
    /// visible steps, then conditional installs (before priority ordering).
    pub files: Vec<&'c FileEntry>,
    /// The choices made, in upstream's `IChoices` shape (`installerChoices`).
    pub choices: Vec<FomodStepChoice>,
    pub warnings: Vec<String>,
}

/// Run the script. With `preset`, recorded choices are replayed as
/// upstream's headless executor does ([`select_replay`], [`match_choices`]);
/// without, every group gets its defaults.
pub(super) fn run<'c>(config: &'c ModuleConfig, preset: Option<&FomodChoices>, probe: &FileProbe) -> Decision<'c> {
    let mut env = Env { flags: HashMap::new(), probe };
    let mut decision =
        Decision { files: config.required_files.iter().collect(), choices: Vec::new(), warnings: Vec::new() };

    if !env.holds(&config.module_dependencies) {
        decision.warnings.push(format!(
            "the requirements of \"{}\" (moduleDependencies) are not met; installing anyway",
            config.module_name
        ));
    }

    let preset_steps = preset.map(|p| by_occurrence(&p.options, |s| s.name.as_str())).unwrap_or_default();
    let mut seen_steps = HashMap::new();
    for step in &config.steps {
        let preset_step = preset_steps.get(&occurrence(&mut seen_steps, &step.name)).copied();
        if !env.holds(&step.visible) {
            decision.choices.push(FomodStepChoice { name: step.name.clone(), groups: Vec::new() });
            continue;
        }
        // Attended installs got here through the dialog (`dialog.rs`), which
        // records every group of the steps it showed, so this replays them.
        let preset_groups = preset_step.map(|s| by_occurrence(&s.groups, |g| g.name.as_str())).unwrap_or_default();
        let mut seen_groups = HashMap::new();
        let mut groups = Vec::with_capacity(step.groups.len());
        for group in &step.groups {
            let preset_group = preset_groups.get(&occurrence(&mut seen_groups, &group.name)).copied();
            let mut types: Vec<PluginType> =
                group.plugins.iter().map(|p| env.plugin_type(&p.type_descriptor)).collect();
            let selected = if preset.is_some() {
                select_replay(group, &mut types, preset_group, &mut decision.warnings)
            } else {
                select(group, &types, None, &mut decision.warnings)
            };
            let mut choices = Vec::new();
            for (idx, plugin) in group.plugins.iter().enumerate() {
                if selected[idx] {
                    decision.files.extend(&plugin.files);
                    env.flags.extend(plugin.flags.iter().cloned());
                    choices.push(FomodPluginChoice { name: plugin.name.clone(), idx: idx as i64 });
                } else {
                    let usable = types[idx] != PluginType::NotUsable;
                    decision
                        .files
                        .extend(plugin.files.iter().filter(|f| f.always_install || (f.install_if_usable && usable)));
                }
            }
            groups.push(FomodGroupChoice { name: group.name.clone(), choices });
        }
        decision.choices.push(FomodStepChoice { name: step.name.clone(), groups });
    }

    for set in &config.conditional_files {
        if env.holds(&set.condition) {
            decision.files.extend(&set.files);
        }
    }
    decision
}

/// Names are matched trimmed and case-insensitively.
fn normalize_name(name: &str) -> String {
    name.trim().to_lowercase()
}

/// Key of the next item called `name`: (normalized name, how many came before).
/// Pairs the n-th step (group) of a name in the preset with the n-th one in
/// the script, which keeps duplicate names apart.
pub(super) fn occurrence(seen: &mut HashMap<String, usize>, name: &str) -> (String, usize) {
    let key = normalize_name(name);
    let count = seen.entry(key.clone()).or_default();
    *count += 1;
    (key, *count - 1)
}

pub(super) fn by_occurrence<T>(items: &[T], name: impl Fn(&T) -> &str) -> HashMap<(String, usize), &T> {
    let mut seen = HashMap::new();
    items.iter().map(|item| (occurrence(&mut seen, name(item)), item)).collect()
}

/// Select the plugins of one group.
///
/// Recorded choices (or, without them, the Required and Recommended
/// plugins) are selected, Required plugins always are, `NotUsable` ones
/// never. Then the group type is enforced: at most one keeps the first
/// Required or else the first selected plugin, and a group that needs one
/// but has none gets the first Recommended or else the first usable plugin.
pub(super) fn select(
    group: &Group,
    types: &[PluginType],
    preset: Option<&FomodGroupChoice>,
    warnings: &mut Vec<String>,
) -> Vec<bool> {
    let usable = |i: usize| types[i] != PluginType::NotUsable;
    let count = group.plugins.len();
    if group.kind == GroupType::All {
        return (0..count).map(usable).collect();
    }

    let mut selected = match preset {
        Some(recorded) => {
            let mut selected = vec![false; count];
            for i in match_choices(group, recorded, warnings) {
                if usable(i) {
                    selected[i] = true;
                } else {
                    warnings.push(format!(
                        "recorded choice \"{}\" in group \"{}\" is not usable on this system; skipped",
                        group.plugins[i].name, group.name
                    ));
                }
            }
            selected
        }
        None => types.iter().map(|t| *t == PluginType::Recommended).collect(),
    };
    for (slot, kind) in selected.iter_mut().zip(types) {
        *slot |= *kind == PluginType::Required;
    }

    if matches!(group.kind, GroupType::ExactlyOne | GroupType::AtMostOne) {
        let keep = (0..count)
            .find(|&i| selected[i] && types[i] == PluginType::Required)
            .or_else(|| selected.iter().position(|&s| s));
        selected.fill(false);
        if let Some(i) = keep {
            selected[i] = true;
        }
    }
    if matches!(group.kind, GroupType::ExactlyOne | GroupType::AtLeastOne) && !selected.contains(&true) {
        let fallback =
            types.iter().position(|t| *t == PluginType::Recommended).or_else(|| (0..count).find(|&i| usable(i)));
        if let Some(i) = fallback {
            selected[i] = true;
        }
    }
    selected
}

/// Select the plugins of one group when replaying recorded choices without a
/// dialog, as upstream's headless executor does (fomod-installer
/// `XmlScriptExecutor.preselectOptions` then `fixSelected`, preset given and
/// not preselect):
///
/// - every recorded option is selected, even one whose conditions fail here:
///   upstream turns it into `CouldBeUsable` ("force preset options to be
///   selectable"), so `types` is updated too. During a collection install
///   the curator's plugins aren't all deployed or active yet, so these
///   conditions fail far more often than on the curator's system;
/// - Required options always are, and nothing else is: Recommended defaults
///   don't apply while replaying, and group limits aren't enforced on
///   recorded choices;
/// - SelectAll selects everything, or only the recorded and Required options
///   when the group has recorded choices; a SelectExactlyOne group left empty
///   gets its first option;
/// - finally options still `NotUsable` are dropped.
pub(super) fn select_replay(
    group: &Group,
    types: &mut [PluginType],
    recorded: Option<&FomodGroupChoice>,
    warnings: &mut Vec<String>,
) -> Vec<bool> {
    let count = group.plugins.len();
    let mut selected = vec![false; count];
    let mut any_recorded = false;
    if let Some(recorded) = recorded {
        for i in match_choices(group, recorded, warnings) {
            if types[i] == PluginType::NotUsable {
                tracing::debug!(option = group.plugins[i].name, group = group.name, "recorded choice forced usable");
                types[i] = PluginType::CouldBeUsable;
            }
            selected[i] = true;
            any_recorded = true;
        }
    }
    for i in 0..count {
        if types[i] == PluginType::Required || (group.kind == GroupType::All && !any_recorded) {
            selected[i] = true;
        }
    }
    if group.kind == GroupType::ExactlyOne && count > 0 && !selected.contains(&true) {
        selected[0] = true;
    }
    for i in 0..count {
        if types[i] == PluginType::NotUsable {
            selected[i] = false;
        }
    }
    selected
}

/// Map recorded choices onto plugin indices. For each choice: the plugin at
/// the recorded `idx` if its name agrees (this also tells duplicate names
/// apart), else the first not yet matched plugin with that name, else the
/// plugin at `idx` (the option was renamed). Unmatched choices are reported.
pub(super) fn match_choices(group: &Group, recorded: &FomodGroupChoice, warnings: &mut Vec<String>) -> Vec<usize> {
    let names: Vec<String> = group.plugins.iter().map(|p| normalize_name(&p.name)).collect();
    let mut taken = vec![false; names.len()];
    let mut matched = Vec::with_capacity(recorded.choices.len());
    for choice in &recorded.choices {
        let wanted = normalize_name(&choice.name);
        let at_idx = usize::try_from(choice.idx).ok().filter(|&i| i < names.len() && !taken[i]);
        let found = at_idx
            .filter(|&i| names[i] == wanted)
            .or_else(|| (0..names.len()).find(|&i| !taken[i] && names[i] == wanted))
            .or(at_idx);
        match found {
            Some(i) => {
                taken[i] = true;
                matched.push(i);
            }
            None => warnings.push(format!(
                "recorded choice \"{}\" (#{}) does not exist in group \"{}\"; ignored",
                choice.name, choice.idx, group.name
            )),
        }
    }
    matched
}

/// Case-insensitive view of the archive's file list.
pub(super) struct ArchiveIndex<'f> {
    /// The FOMOD root (folder containing `fomod/`): `""` or e.g. `Wrapper/`.
    root: &'f str,
    /// Lowercased path → original path, files only.
    files: BTreeMap<String, &'f str>,
    /// Lowercased path with trailing `/` → original path, directories only.
    dirs: BTreeMap<String, &'f str>,
}

enum Found<'f> {
    File(&'f str),
    /// A directory, as its lowercased key with trailing `/` (`""` is the archive root).
    Folder(String),
}

impl<'f> ArchiveIndex<'f> {
    pub(super) fn new(files: &'f [String], root: &'f str) -> Self {
        let mut index = ArchiveIndex { root, files: BTreeMap::new(), dirs: BTreeMap::new() };
        for path in files {
            let key = paths::normalize(path).to_lowercase();
            let map = if paths::is_dir(&key) { &mut index.dirs } else { &mut index.files };
            map.insert(key, path.as_str());
        }
        index
    }

    /// Find a script source path: relative to the FOMOD root, or else to the
    /// archive root (some scripts in wrapper folders include the wrapper).
    fn lookup(&self, source: &str) -> Option<Found<'f>> {
        let mut candidates = vec![paths::join(self.root, source)];
        if !self.root.is_empty() {
            candidates.push(source.to_string());
        }
        candidates.into_iter().find_map(|path| {
            let key = path.trim_end_matches('/').to_lowercase();
            if let Some(file) = self.files.get(&key) {
                return Some(Found::File(file));
            }
            let dir = if key.is_empty() { key } else { format!("{key}/") };
            self.dir_exists(&dir).then_some(Found::Folder(dir))
        })
    }

    fn dir_exists(&self, dir: &str) -> bool {
        dir.is_empty() || self.dirs.contains_key(dir) || under(&self.files, dir).next().is_some()
    }

    fn has_children(&self, dir: &str) -> bool {
        under(&self.files, dir).next().is_some() || under(&self.dirs, dir).any(|(key, _)| key.len() > dir.len())
    }
}

/// Entries whose key starts with `prefix` (they are contiguous in key order).
fn under<'m, 'f>(map: &'m BTreeMap<String, &'f str>, prefix: &'m str) -> impl Iterator<Item = (&'m str, &'f str)> {
    map.range::<str, _>((Bound::Included(prefix), Bound::Unbounded))
        .take_while(move |(key, _)| key.starts_with(prefix))
        .map(|(key, path)| (key.as_str(), *path))
}

/// `path` without its first `n` components.
fn strip_components(path: &str, n: usize) -> &str {
    (0..n).fold(path, |rest, _| rest.split_once('/').map_or("", |(_, tail)| tail))
}

/// Turn file entries into instructions: one `Copy` per file (folders
/// expanded with the archive's file list) and `MkDir` for empty folders.
/// Entries apply in ascending priority, so when two write the same
/// destination (compared case-insensitively) the higher priority wins and,
/// among equal priorities, the later entry.
pub(super) fn plan(entries: &[&FileEntry], archive: &ArchiveIndex, warnings: &mut Vec<String>) -> Vec<Instruction> {
    let mut ordered = entries.to_vec();
    ordered.sort_by_key(|entry| entry.priority); // stable
    let mut planned = Planned::default();
    for entry in ordered {
        match archive.lookup(&entry.source) {
            Some(Found::File(source)) => {
                // A `<folder>` naming a file puts it inside the destination folder.
                let destination = if entry.is_folder {
                    paths::join(&entry.destination, paths::file_name(source))
                } else {
                    entry.destination.clone()
                };
                planned.copy(source, destination);
            }
            Some(Found::Folder(dir)) => {
                // A `<file>` naming a folder is installed as that folder.
                let depth = dir.matches('/').count();
                for (_, source) in under(&archive.files, &dir) {
                    planned.copy(source, paths::join(&entry.destination, strip_components(source, depth)));
                }
                for (key, path) in under(&archive.dirs, &dir) {
                    if key.len() > dir.len() && !archive.has_children(key) {
                        let relative = strip_components(path, depth).trim_end_matches('/');
                        planned.mkdir(paths::join(&entry.destination, relative));
                    }
                }
                if !archive.has_children(&dir) {
                    planned.mkdir(entry.destination.clone());
                }
            }
            None => warnings.push(format!(
                "{} \"{}\" listed in ModuleConfig.xml does not exist in the archive",
                if entry.is_folder { "folder" } else { "file" },
                entry.source
            )),
        }
    }
    planned.instructions
}

/// Instructions deduplicated by destination.
#[derive(Default)]
struct Planned {
    instructions: Vec<Instruction>,
    /// Lowercased destination (directories with a trailing `/`) → index in `instructions`.
    slots: HashMap<String, usize>,
}

impl Planned {
    fn copy(&mut self, source: &str, destination: String) {
        let key = destination.to_lowercase();
        self.put(key, Instruction::Copy { source: source.to_string(), destination });
    }

    fn mkdir(&mut self, destination: String) {
        if !destination.is_empty() {
            let key = format!("{}/", destination.to_lowercase());
            self.put(key, Instruction::MkDir { destination });
        }
    }

    fn put(&mut self, key: String, instruction: Instruction) {
        match self.slots.entry(key) {
            Entry::Occupied(slot) => self.instructions[*slot.get()] = instruction,
            Entry::Vacant(slot) => {
                slot.insert(self.instructions.len());
                self.instructions.push(instruction);
            }
        }
    }
}
