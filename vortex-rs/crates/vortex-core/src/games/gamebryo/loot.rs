//! LOOT: sorting plugins with the masterlist, the prelude and the user's own
//! rules (upstream `gamebryo_plugin_management/autosort.ts`, which drives the
//! same library through its Node binding), and taking in the rules a
//! collection brings (`collections/util/gameSupport/gamebryo.tsx` `parser`).
//!
//! The files are laid out as upstream lays them out in its own data folder,
//! but in Vortex RS's, so nothing here touches Vortex's or LOOT's files.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use libloot::metadata::{File, Group, MessageType, PluginCleaningData, PluginMetadata};
use libloot::{Database, EdgeType, EvalMode, Game, GameType, MergeMode, MetadataWriteOptions, Vertex};
use serde::{Deserialize, Serialize};

use crate::collections::types::{LootRef, PluginRules};

/// The masterlist branch (upstream `LOOT_LIST_REVISION`), the one matching
/// this libloot version.
pub const LIST_REVISION: &str = "v0.29";

pub fn masterlist_url(repo: &str) -> String {
    format!("https://raw.githubusercontent.com/loot/{repo}/{LIST_REVISION}/masterlist.yaml")
}

pub fn prelude_url() -> String {
    format!("https://raw.githubusercontent.com/loot/prelude/{LIST_REVISION}/prelude.yaml")
}

/// Where the LOOT metadata files of one game are kept.
#[derive(Debug, Clone)]
pub struct LootFiles {
    pub masterlist: PathBuf,
    pub prelude: PathBuf,
    pub userlist: PathBuf,
}

impl LootFiles {
    /// Upstream `metadataLists.ts`: `<game>/masterlist/masterlist.yaml`,
    /// `<game>/userlist.yaml` and `loot_prelude/prelude.yaml`.
    pub fn new(game_data: &Path, app_data: &Path) -> Self {
        LootFiles {
            masterlist: game_data.join("masterlist").join("masterlist.yaml"),
            prelude: app_data.join("loot_prelude").join("prelude.yaml"),
            userlist: game_data.join("userlist.yaml"),
        }
    }
}

/// A LOOT handle on a game install. `local` overrides where the plugin list
/// lives (tests); otherwise libloot finds it under `%LOCALAPPDATA%`.
pub fn open(game_type: GameType, game_dir: &Path, local: Option<&Path>) -> Result<Game> {
    let fallback = super::local_dir(game_type.into(), game_dir);
    let game = match local.or(fallback.as_deref()) {
        Some(local) => Game::with_local_path(game_type, game_dir, local),
        None => Game::new(game_type, game_dir),
    };
    game.map_err(anyhow::Error::new).context("opening the game for LOOT")
}

fn load_metadata(game: &Game, files: &LootFiles) -> Result<()> {
    let db = game.database();
    let mut db = db.write().map_err(|_| anyhow!("LOOT's database lock is poisoned"))?;
    if files.masterlist.is_file() {
        let loaded = if files.prelude.is_file() {
            db.load_masterlist_with_prelude(&files.masterlist, &files.prelude)
        } else {
            db.load_masterlist(&files.masterlist)
        };
        loaded.map_err(anyhow::Error::new).with_context(|| format!("reading {}", files.masterlist.display()))?;
    }
    if files.userlist.is_file() {
        db.load_userlist(&files.userlist)
            .map_err(anyhow::Error::new)
            .with_context(|| format!("reading {}", files.userlist.display()))?;
    }
    Ok(())
}

fn to_file(r: &LootRef) -> File {
    match r {
        LootRef::Name(name) => File::new(name.clone()),
        LootRef::Full { name, display, condition } => {
            let mut f = File::new(name.clone());
            if let Some(d) = display {
                f = f.with_display_name(d.clone());
            }
            if let Some(c) = condition {
                f = f.with_condition(c.clone());
            }
            f
        }
    }
}

/// `refs` added to `files` unless a file of the same name is there already.
fn with_added(files: &[File], refs: &[LootRef]) -> Option<Vec<File>> {
    let mut out = files.to_vec();
    for r in refs {
        if !out.iter().any(|f| f.name().as_str().eq_ignore_ascii_case(r.name())) {
            out.push(to_file(r));
        }
    }
    (out.len() != files.len()).then_some(out)
}

/// Take a collection's plugin rules into the userlist, the way upstream's
/// parser does: groups it doesn't have are added and get the collection's
/// "after" groups; a plugin gets the collection's group only if the user gave
/// it none, and every rule the user doesn't have yet. Nothing is removed.
/// Returns whether the userlist changed (and was written).
pub fn merge_rules(game: &Game, userlist: &Path, rules: &PluginRules) -> Result<bool> {
    let db = game.database();
    let mut db = db.write().map_err(|_| anyhow!("LOOT's database lock is poisoned"))?;
    if userlist.is_file() {
        db.load_userlist(userlist).map_err(anyhow::Error::new).with_context(|| format!("reading {}", userlist.display()))?;
    }
    let mut changed = false;

    let mut groups: Vec<Group> = db.user_groups().to_vec();
    for wanted in &rules.groups {
        let i = match groups.iter().position(|g| g.name().eq_ignore_ascii_case(&wanted.name)) {
            Some(i) => i,
            None => {
                groups.push(Group::new(wanted.name.clone()));
                changed = true;
                groups.len() - 1
            }
        };
        let mut after = groups[i].after_groups().to_vec();
        for a in &wanted.after {
            if !after.iter().any(|x| x.eq_ignore_ascii_case(a.name())) {
                after.push(a.name().to_string());
            }
        }
        if after.len() != groups[i].after_groups().len() {
            let g = &groups[i];
            let mut rebuilt = Group::new(g.name().to_string()).with_after_groups(after);
            if let Some(d) = g.description() {
                rebuilt = rebuilt.with_description(d.to_string());
            }
            groups[i] = rebuilt;
            changed = true;
        }
    }
    if changed {
        db.set_user_groups(groups);
    }

    for rule in &rules.plugins {
        let existing = db.plugin_user_metadata(&rule.name, EvalMode::DoNotEvaluate).map_err(anyhow::Error::new)?;
        let mut meta = match existing {
            Some(m) => m,
            None => PluginMetadata::new(&rule.name).map_err(|e| anyhow!("{}: {e}", rule.name))?,
        };
        let mut touched = false;
        if let Some(group) = &rule.group
            && meta.group().is_none()
        {
            meta.set_group(group.clone());
            touched = true;
        }
        if let Some(files) = with_added(meta.load_after_files(), &rule.after) {
            meta.set_load_after_files(files);
            touched = true;
        }
        if let Some(files) = with_added(meta.requirements(), &rule.requires) {
            meta.set_requirements(files);
            touched = true;
        }
        if let Some(files) = with_added(meta.incompatibilities(), &rule.incompatible) {
            meta.set_incompatibilities(files);
            touched = true;
        }
        if touched {
            db.set_plugin_user_metadata(meta);
            changed = true;
        }
    }

    if changed {
        write_userlist(&db, userlist)?;
    }
    Ok(changed)
}

fn write_userlist(db: &Database, userlist: &Path) -> Result<()> {
    if let Some(dir) = userlist.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let mut options = MetadataWriteOptions::new();
    options.set_truncate(true);
    db.write_user_metadata(userlist, &options)
        .map_err(anyhow::Error::new)
        .with_context(|| format!("writing {}", userlist.display()))
}

// ---------------------------------------------------------------------------
// What LOOT knows about each plugin (upstream `PluginList.tsx` details and
// flags: "LOOT Messages (only updates on sort)", "LOOT cleaning info").

/// How serious a LOOT message is (upstream's info, warning and danger).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MessageKind {
    Info,
    Warning,
    Danger,
}

/// One entry of LOOT's cleaning data for a plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cleaning {
    pub tool: String,
    pub itm: u32,
    pub deleted_references: u32,
    pub deleted_navmeshes: u32,
}

impl Cleaning {
    fn from(c: &PluginCleaningData) -> Self {
        Cleaning {
            tool: c.cleaning_utility().to_string(),
            itm: c.itm_count(),
            deleted_references: c.deleted_reference_count(),
            deleted_navmeshes: c.deleted_navmesh_count(),
        }
    }

    /// Upstream's "{{tool}} found {{things}}.": the counts that aren't zero,
    /// or "nothing! This plugin is clean".
    pub fn describe(&self) -> String {
        let mut things = Vec::new();
        for (count, what) in
            [(self.itm, "ITM record"), (self.deleted_navmeshes, "deleted navmesh"), (self.deleted_references, "deleted reference")]
        {
            if count > 0 {
                things.push(format!("{count} {what}{}", if count == 1 { "" } else { "s" }));
            }
        }
        let found = if things.is_empty() { "nothing! This plugin is clean".to_string() } else { things.join(" and ") };
        format!("{} found {found}.", self.tool)
    }
}

/// LOOT's metadata for one plugin, taken at the last sort.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PluginInfo {
    pub group: Option<String>,
    /// The group was assigned by the user, not by the masterlist.
    pub custom_group: bool,
    pub messages: Vec<(MessageKind, String)>,
    /// Needs cleaning.
    pub dirty: Vec<Cleaning>,
    /// Verified clean.
    pub clean: Vec<Cleaning>,
    /// Bash tags, `+Name` or `-Name`.
    pub tags: Vec<String>,
    pub version: Option<String>,
    pub masters: Vec<String>,
}

/// The group LOOT puts a plugin in, and whether the user chose it
/// (upstream autosort `getGroup`).
pub fn plugin_group(db: &Database, plugin: &str) -> (Option<String>, bool) {
    if let Ok(Some(m)) = db.plugin_user_metadata(plugin, EvalMode::DoNotEvaluate)
        && let Some(g) = m.group()
    {
        return (Some(g.to_string()), true);
    }
    if let Ok(Some(m)) = db.plugin_metadata(plugin, MergeMode::WithoutUserMetadata, EvalMode::DoNotEvaluate)
        && let Some(g) = m.group()
    {
        return (Some(g.to_string()), false);
    }
    (None, false)
}

/// What LOOT says about the loaded plugins, by lowercased name.
fn plugin_infos(game: &Game, names: &[String]) -> BTreeMap<String, PluginInfo> {
    let db = game.database();
    let Ok(db) = db.read() else { return BTreeMap::new() };
    let mut out = BTreeMap::new();
    for name in names {
        let (group, custom_group) = plugin_group(&db, name);
        let mut info = PluginInfo { group, custom_group, ..PluginInfo::default() };
        match db.plugin_metadata(name, MergeMode::WithUserMetadata, EvalMode::Evaluate) {
            Ok(Some(m)) => {
                for msg in m.messages() {
                    let Some(text) = libloot::metadata::select_message_content(msg.content(), "en") else { continue };
                    let kind = match msg.message_type() {
                        MessageType::Say => MessageKind::Info,
                        MessageType::Warn => MessageKind::Warning,
                        MessageType::Error => MessageKind::Danger,
                    };
                    info.messages.push((kind, text.text().replace("%1%", &format!("\"{name}\""))));
                }
                info.dirty = m.dirty_info().iter().map(Cleaning::from).collect();
                info.clean = m.clean_info().iter().map(Cleaning::from).collect();
                info.tags = m.tags().iter().map(|t| format!("{}{}", if t.is_addition() { "+" } else { "-" }, t.name())).collect();
            }
            Ok(None) => {}
            Err(e) => tracing::warn!("LOOT metadata of {name}: {e}"),
        }
        if let Some(p) = game.plugin(name) {
            info.version = p.version().map(str::to_string);
            info.masters = p.masters().unwrap_or_default();
            for tag in p.bash_tags() {
                let tag = format!("+{tag}");
                if !info.tags.iter().any(|t| t.eq_ignore_ascii_case(&tag)) {
                    info.tags.push(tag);
                }
            }
        }
        out.insert(name.to_lowercase(), info);
    }
    out
}

/// Where the LOOT information of the last sort is kept between sessions.
pub fn info_file(game_data: &Path) -> PathBuf {
    game_data.join("loot-info.json")
}

pub fn read_info(game_data: &Path) -> BTreeMap<String, PluginInfo> {
    std::fs::read(info_file(game_data)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn write_info(game_data: &Path, info: &BTreeMap<String, PluginInfo>) -> Result<()> {
    let file = info_file(game_data);
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    std::fs::write(&file, serde_json::to_vec(info)?).with_context(|| format!("writing {}", file.display()))
}

// ---------------------------------------------------------------------------
// Cycles (upstream autosort `reportCycle`, `getSolutions`, `applyFix`).

/// One plugin of a cycle and how it connects to the next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CycleStep {
    pub plugin: String,
    /// "default" when it has none.
    pub group: String,
    /// The user assigned the group ("This group was manually assigned").
    pub custom_group: bool,
    /// Why the next plugin has to load after this one.
    pub why: String,
}

/// A fix the cycle dialog offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CycleFix {
    /// Drop `reference` from `plugin`'s custom "after" (or "requires") rules.
    RemoveRule { plugin: String, reference: String, requirement: bool },
    /// Drop the group the user gave `plugin`.
    Unassign { plugin: String },
    /// Drop the user's group rules along the path between two groups.
    ResetGroups { first: String, first_group: String, second: String, second_group: String },
}

impl CycleFix {
    pub fn label(&self) -> String {
        match self {
            CycleFix::RemoveRule { plugin, reference, .. } => format!("Remove custom rule between \"{reference}\" and \"{plugin}\""),
            CycleFix::Unassign { plugin } => format!("Remove custom group assignment to \"{plugin}\""),
            CycleFix::ResetGroups { first, first_group, second, second_group } => {
                format!("Reset customized groups between \"{first}@{first_group}\" and \"{second}@{second_group}\"")
            }
        }
    }
}

/// A cycle LOOT found while sorting, with the fixes to offer. It is the
/// error a sort fails with, so callers can show the dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cycle {
    pub steps: Vec<CycleStep>,
    pub fixes: Vec<CycleFix>,
}

/// The text before the cycle in upstream's "Cyclic interaction" dialog.
pub const CYCLE_INTRO: &str = "LOOT reported a cyclic interaction between rules.\n\
     In the simplest case this is something like \"A needs to load after B\" and \"B needs to load after A\" \
     but it can be more complicated, involving multiple plugins and groups and their order.";

impl std::fmt::Display for Cycle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "cyclic rules: ")?;
        for s in &self.steps {
            write!(f, "{}@{} --> ", s.plugin, s.group)?;
        }
        match self.steps.first() {
            Some(s) => write!(f, "{}@{}", s.plugin, s.group),
            None => Ok(()),
        }
    }
}

impl std::error::Error for Cycle {}

fn is_user_edge(e: Option<EdgeType>) -> bool {
    matches!(e, Some(EdgeType::UserLoadAfter | EdgeType::UserRequirement))
}

/// Upstream `renderEdge`, for the steps of a path between groups.
fn edge_label(e: Option<EdgeType>) -> &'static str {
    match e {
        Some(EdgeType::MasterlistLoadAfter | EdgeType::MasterlistRequirement) => "masterlist",
        Some(EdgeType::UserLoadAfter | EdgeType::UserRequirement) => "custom",
        Some(EdgeType::Hardcoded) => "hardcoded",
        Some(EdgeType::AssetOverlap) => "overlap (asset)",
        Some(EdgeType::RecordOverlap) => "overlap (record)",
        Some(EdgeType::TieBreak) => "tie breaker",
        _ => "???",
    }
}

/// Upstream `describeEdge`.
fn describe_edge(db: &Database, edge: &Vertex, edge_group: &str, next: &Vertex, next_group: &str) -> String {
    match edge.out_edge_type() {
        Some(EdgeType::Master | EdgeType::MasterFlag) => format!("{} is a master and {} isn't", edge.name(), next.name()),
        Some(EdgeType::MasterlistLoadAfter | EdgeType::MasterlistRequirement) => "this is a masterlist rule".into(),
        Some(EdgeType::UserLoadAfter | EdgeType::UserRequirement) => "this is a custom rule".into(),
        Some(EdgeType::Hardcoded) => "hardcoded".into(),
        Some(EdgeType::AssetOverlap) => "assets (content of BSA/BA2) overlap".into(),
        Some(EdgeType::RecordOverlap) => "records (content of ESx) overlap".into(),
        Some(EdgeType::TieBreak) => "tie breaker".into(),
        Some(EdgeType::UserGroup | EdgeType::MasterlistGroup) => match db.groups_path(edge_group, next_group) {
            Ok(path) => {
                let steps: Vec<String> = path
                    .iter()
                    .map(|g| match g.out_edge_type() {
                        Some(EdgeType::Hardcoded) | None => g.name().to_string(),
                        e => format!("{} --({})->", g.name(), edge_label(e)),
                    })
                    .collect();
                format!("groups are connected like this: {}", steps.join(" "))
            }
            Err(e) => {
                tracing::warn!("failed to determine path between groups: {e}");
                "groups are connected".into()
            }
        },
        _ => String::new(),
    }
}

/// The cycle LOOT reported, with its explanation and fixes.
pub fn describe_cycle(game: &Game, cycle: &[Vertex]) -> Cycle {
    let db = game.database();
    let Ok(db) = db.read() else { return Cycle { steps: Vec::new(), fixes: Vec::new() } };
    let mut steps = Vec::new();
    let mut fixes: Vec<CycleFix> = Vec::new();
    let mut push = |fix: CycleFix| {
        if !fixes.contains(&fix) {
            fixes.push(fix);
        }
    };
    for (i, edge) in cycle.iter().enumerate() {
        let next = &cycle[(i + 1) % cycle.len()];
        let (edge_group, edge_custom) = plugin_group(&db, edge.name());
        let (next_group, next_custom) = plugin_group(&db, next.name());
        let edge_group = edge_group.unwrap_or_else(|| "default".into());
        let next_group = next_group.unwrap_or_else(|| "default".into());
        steps.push(CycleStep {
            plugin: edge.name().to_string(),
            group: edge_group.clone(),
            custom_group: edge_custom,
            why: describe_edge(&db, edge, &edge_group, next, &next_group),
        });
        match edge.out_edge_type() {
            Some(t @ (EdgeType::UserLoadAfter | EdgeType::UserRequirement)) => push(CycleFix::RemoveRule {
                plugin: next.name().to_string(),
                reference: edge.name().to_string(),
                requirement: t == EdgeType::UserRequirement,
            }),
            Some(EdgeType::UserGroup | EdgeType::MasterlistGroup) => {
                if edge_custom {
                    push(CycleFix::Unassign { plugin: edge.name().to_string() });
                }
                if next_custom {
                    push(CycleFix::Unassign { plugin: next.name().to_string() });
                }
                if db.groups_path(&edge_group, &next_group).is_ok_and(|p| p.iter().any(|v| is_user_edge(v.out_edge_type()))) {
                    push(CycleFix::ResetGroups {
                        first: edge.name().to_string(),
                        first_group: edge_group.clone(),
                        second: next.name().to_string(),
                        second_group: next_group.clone(),
                    });
                }
            }
            _ => {}
        }
    }
    Cycle { steps, fixes }
}

/// Apply the fixes the user picked in the cycle dialog to the userlist;
/// group resets first, as upstream (other fixes may change the groups).
pub fn apply_cycle_fixes(game: &Game, files: &LootFiles, fixes: &[CycleFix]) -> Result<()> {
    let mut ordered = fixes.to_vec();
    ordered.sort_by_key(|f| !matches!(f, CycleFix::ResetGroups { .. }));
    edit_userlist(game, files, |db| {
        for fix in &ordered {
            match fix {
                CycleFix::ResetGroups { first_group, second_group, .. } => {
                    let path = db.groups_path(first_group, second_group).map_err(anyhow::Error::new)?;
                    for (i, v) in path.iter().enumerate() {
                        if is_user_edge(v.out_edge_type()) {
                            let next = &path[(i + 1) % path.len()];
                            remove_group_rule(db, next.name(), v.name());
                        }
                    }
                }
                CycleFix::RemoveRule { plugin, reference, requirement } => {
                    let kind = if *requirement { RuleKind::Requires } else { RuleKind::After };
                    remove_rule(db, &UserRule { plugin: plugin.clone(), kind, reference: reference.clone() })?;
                }
                CycleFix::Unassign { plugin } => set_group(db, plugin, None)?,
            }
        }
        Ok(())
    })
}

// ---------------------------------------------------------------------------
// The userlist: the user's own rules and groups (upstream `UserlistEditor`,
// `GroupEditor`, the Group column and "Reset Plugin Rules").

/// The kind of a custom plugin rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RuleKind {
    After,
    Requires,
    Incompatible,
}

impl RuleKind {
    pub const ALL: [RuleKind; 3] = [RuleKind::After, RuleKind::Requires, RuleKind::Incompatible];

    /// How the rule reads in the list ("A needs to load after B").
    pub fn verb(self) -> &'static str {
        match self {
            RuleKind::After => "needs to load after",
            RuleKind::Requires => "requires",
            RuleKind::Incompatible => "is incompatible with",
        }
    }

    /// The choice in the rule type picker.
    pub fn label(self) -> &'static str {
        match self {
            RuleKind::After => "Must Load After",
            RuleKind::Requires => "Requires",
            RuleKind::Incompatible => "Is Incompatible With",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct UserRule {
    pub plugin: String,
    pub kind: RuleKind,
    pub reference: String,
}

/// A group as the group editor shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupView {
    pub name: String,
    pub description: Option<String>,
    /// The groups it loads after (the masterlist's and the user's).
    pub after: Vec<String>,
    /// The ones of `after` the user added.
    pub user_after: Vec<String>,
    /// Defined by the user, not by the masterlist.
    pub custom: bool,
}

/// Change the userlist and save it: the masterlist is loaded too, for the
/// group paths.
pub fn edit_userlist(game: &Game, files: &LootFiles, edit: impl FnOnce(&mut Database) -> Result<()>) -> Result<()> {
    load_metadata(game, files)?;
    let db = game.database();
    let mut db = db.write().map_err(|_| anyhow!("LOOT's database lock is poisoned"))?;
    edit(&mut db)?;
    write_userlist(&db, &files.userlist)
}

/// Read the lists (to show the rules and groups).
pub fn read_lists<T>(game: &Game, files: &LootFiles, read: impl FnOnce(&Database) -> T) -> Result<T> {
    load_metadata(game, files)?;
    let db = game.database();
    let db = db.read().map_err(|_| anyhow!("LOOT's database lock is poisoned"))?;
    Ok(read(&db))
}

fn user_meta(db: &Database, plugin: &str) -> Result<PluginMetadata> {
    match db.plugin_user_metadata(plugin, EvalMode::DoNotEvaluate).map_err(anyhow::Error::new)? {
        Some(m) => Ok(m),
        None => PluginMetadata::new(plugin).map_err(|e| anyhow!("{plugin}: {e}")),
    }
}

fn store_meta(db: &mut Database, meta: PluginMetadata) {
    if meta.has_name_only() {
        db.discard_plugin_user_metadata(meta.name());
    } else {
        db.set_plugin_user_metadata(meta);
    }
}

fn files_of(meta: &PluginMetadata, kind: RuleKind) -> &[File] {
    match kind {
        RuleKind::After => meta.load_after_files(),
        RuleKind::Requires => meta.requirements(),
        RuleKind::Incompatible => meta.incompatibilities(),
    }
}

fn set_files(meta: &mut PluginMetadata, kind: RuleKind, files: Vec<File>) {
    match kind {
        RuleKind::After => meta.set_load_after_files(files),
        RuleKind::Requires => meta.set_requirements(files),
        RuleKind::Incompatible => meta.set_incompatibilities(files),
    }
}

/// The plugin names in a userlist file. libloot can't list the plugins it
/// has user metadata for, so they are read from the file it writes
/// (`plugins:` then `  - name: 'X.esp'` entries).
fn userlist_plugin_names(userlist: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(userlist) else { return Vec::new() };
    let mut in_plugins = false;
    let mut out = Vec::new();
    for line in text.lines() {
        if !line.starts_with([' ', '-', '#']) && !line.trim().is_empty() {
            in_plugins = line.trim_end() == "plugins:";
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        if let (true, Some(v)) = (in_plugins && indent < 4, line.trim_start().strip_prefix("- name:")) {
            let v = v.trim();
            let name = match v.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')) {
                Some(q) => q.replace("''", "'"),
                None => v.trim_matches('"').to_string(),
            };
            out.push(name);
        }
    }
    out
}

/// Every custom rule in the userlist (`db` has it loaded).
pub fn user_rules(db: &Database, userlist: &Path) -> Vec<UserRule> {
    let mut out = Vec::new();
    for name in userlist_plugin_names(userlist) {
        let Ok(Some(meta)) = db.plugin_user_metadata(&name, EvalMode::DoNotEvaluate) else { continue };
        for kind in RuleKind::ALL {
            for f in files_of(&meta, kind) {
                out.push(UserRule { plugin: name.clone(), kind, reference: f.name().as_str().to_string() });
            }
        }
    }
    out
}

/// Add a custom rule; `false` if the plugin has it already (upstream:
/// "Duplicate rule").
pub fn add_rule(db: &mut Database, rule: &UserRule) -> Result<bool> {
    let mut meta = user_meta(db, &rule.plugin)?;
    let files = files_of(&meta, rule.kind);
    if files.iter().any(|f| f.name().as_str().eq_ignore_ascii_case(&rule.reference)) {
        return Ok(false);
    }
    let mut files = files.to_vec();
    files.push(File::new(rule.reference.clone()));
    set_files(&mut meta, rule.kind, files);
    db.set_plugin_user_metadata(meta);
    Ok(true)
}

pub fn remove_rule(db: &mut Database, rule: &UserRule) -> Result<()> {
    let mut meta = user_meta(db, &rule.plugin)?;
    let files: Vec<File> =
        files_of(&meta, rule.kind).iter().filter(|f| !f.name().as_str().eq_ignore_ascii_case(&rule.reference)).cloned().collect();
    set_files(&mut meta, rule.kind, files);
    store_meta(db, meta);
    Ok(())
}

/// Assign a plugin to a group, or (`None`) drop the user's assignment.
pub fn set_group(db: &mut Database, plugin: &str, group: Option<&str>) -> Result<()> {
    let mut meta = user_meta(db, plugin)?;
    match group {
        Some(g) => meta.set_group(g.to_string()),
        None => meta.unset_group(),
    }
    store_meta(db, meta);
    Ok(())
}

fn rebuild_group(g: &Group, after: Vec<String>) -> Group {
    let mut out = Group::new(g.name().to_string()).with_after_groups(after);
    if let Some(d) = g.description() {
        out = out.with_description(d.to_string());
    }
    out
}

/// Make `group` load after `after` (upstream `addGroupRule`).
pub fn add_group_rule(db: &mut Database, group: &str, after: &str) {
    let mut groups = db.user_groups().to_vec();
    match groups.iter().position(|g| g.name().eq_ignore_ascii_case(group)) {
        Some(i) => {
            if groups[i].after_groups().iter().any(|a| a.eq_ignore_ascii_case(after)) {
                return;
            }
            let mut list = groups[i].after_groups().to_vec();
            list.push(after.to_string());
            groups[i] = rebuild_group(&groups[i], list);
        }
        None => groups.push(Group::new(group.to_string()).with_after_groups(vec![after.to_string()])),
    }
    db.set_user_groups(groups);
}

/// Drop the user's rule that `group` loads after `after` (upstream `removeGroupRule`).
pub fn remove_group_rule(db: &mut Database, group: &str, after: &str) {
    let mut groups = db.user_groups().to_vec();
    if let Some(i) = groups.iter().position(|g| g.name().eq_ignore_ascii_case(group)) {
        let list: Vec<String> = groups[i].after_groups().iter().filter(|a| !a.eq_ignore_ascii_case(after)).cloned().collect();
        groups[i] = rebuild_group(&groups[i], list);
        db.set_user_groups(groups);
    }
}

/// Add a group of the user's; it loads after "default", as a group made in
/// upstream's Group column does. `false` if a group of that name exists.
pub fn add_group(db: &mut Database, name: &str) -> bool {
    if db.groups(MergeMode::WithUserMetadata).iter().any(|g| g.name().eq_ignore_ascii_case(name)) {
        return false;
    }
    let mut groups = db.user_groups().to_vec();
    groups.push(Group::new(name.to_string()).with_after_groups(vec!["default".to_string()]));
    db.set_user_groups(groups);
    true
}

/// Remove a group the user made, and the rules pointing at it.
pub fn remove_group(db: &mut Database, name: &str) {
    let groups: Vec<Group> = db
        .user_groups()
        .iter()
        .filter(|g| !g.name().eq_ignore_ascii_case(name))
        .map(|g| rebuild_group(g, g.after_groups().iter().filter(|a| !a.eq_ignore_ascii_case(name)).cloned().collect()))
        .collect();
    db.set_user_groups(groups);
}

/// Every group, the masterlist's and the user's, by name.
pub fn group_views(db: &Database) -> Vec<GroupView> {
    let user = db.user_groups();
    let mut out: Vec<GroupView> = db
        .groups(MergeMode::WithUserMetadata)
        .iter()
        .map(|g| {
            let mine = user.iter().find(|u| u.name().eq_ignore_ascii_case(g.name()));
            let master = db.groups(MergeMode::WithoutUserMetadata).iter().any(|m| m.name().eq_ignore_ascii_case(g.name()));
            GroupView {
                name: g.name().to_string(),
                description: g.description().map(str::to_string),
                after: g.after_groups().to_vec(),
                user_after: mine.map(|u| u.after_groups().to_vec()).unwrap_or_default(),
                custom: !master,
            }
        })
        .collect();
    out.sort_by_key(|g| g.name.to_lowercase());
    out
}

/// Drop every custom rule, group assignment and group (upstream "Reset
/// Plugin Rules").
pub fn reset_userlist(db: &mut Database) {
    db.discard_all_user_metadata();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fake Skyrim SE with `plugins` (name, master) active, and its LOOT files.
    fn fake_game(tmp: &Path, plugins: &[(&str, bool)]) -> (PathBuf, PathBuf, LootFiles) {
        let game_dir = tmp.join("game");
        std::fs::create_dir_all(game_dir.join("Data")).unwrap();
        std::fs::write(game_dir.join("SkyrimSE.exe"), b"").unwrap();
        for (name, master) in plugins {
            crate::games::gamebryo::plugins::tests::plugin(&game_dir.join("Data").join(name), *master);
        }
        let local = tmp.join("local");
        std::fs::create_dir_all(&local).unwrap();
        let active: String = plugins.iter().filter(|(_, m)| !m).map(|(n, _)| format!("*{n}\n")).collect();
        std::fs::write(local.join("Plugins.txt"), active).unwrap();
        (game_dir, local, LootFiles::new(&tmp.join("skyrimse"), tmp))
    }

    fn rule(plugin: &str, kind: RuleKind, reference: &str) -> UserRule {
        UserRule { plugin: plugin.into(), kind, reference: reference.into() }
    }

    #[test]
    fn a_cycle_of_custom_rules_is_explained_and_fixed() {
        let tmp = tempfile::tempdir().unwrap();
        let (game_dir, local, files) = fake_game(tmp.path(), &[("Skyrim.esm", true), ("A.esp", false), ("B.esp", false)]);
        let game = open(GameType::SkyrimSE, &game_dir, Some(&local)).unwrap();
        edit_userlist(&game, &files, |db| {
            assert!(add_rule(db, &rule("A.esp", RuleKind::After, "B.esp"))?);
            assert!(add_rule(db, &rule("B.esp", RuleKind::After, "A.esp"))?);
            // Upstream: "Duplicate rule".
            assert!(!add_rule(db, &rule("b.esp", RuleKind::After, "a.esp"))?);
            Ok(())
        })
        .unwrap();
        let rules = read_lists(&game, &files, |db| user_rules(db, &files.userlist)).unwrap();
        assert_eq!(rules.len(), 2, "{rules:?}");

        let mut game = open(GameType::SkyrimSE, &game_dir, Some(&local)).unwrap();
        let err = sort(&mut game, &files, "Skyrim.esm").unwrap_err();
        let cycle = err.downcast_ref::<Cycle>().unwrap_or_else(|| panic!("{err:#}")).clone();
        assert_eq!(cycle.steps.len(), 2, "{cycle:?}");
        assert!(cycle.steps.iter().all(|s| s.why == "this is a custom rule" && s.group == "default"), "{cycle:?}");
        assert_eq!(cycle.fixes.len(), 2, "{cycle:?}");
        assert!(cycle.fixes[0].label().starts_with("Remove custom rule between"), "{:?}", cycle.fixes);
        assert!(cycle.to_string().contains("A.esp@default --> "), "{cycle}");

        apply_cycle_fixes(&game, &files, &cycle.fixes[..1]).unwrap();
        let rules = read_lists(&game, &files, |db| user_rules(db, &files.userlist)).unwrap();
        assert_eq!(rules.len(), 1, "{rules:?}");
        let mut game = open(GameType::SkyrimSE, &game_dir, Some(&local)).unwrap();
        let sorted = sort(&mut game, &files, "Skyrim.esm").unwrap();
        assert_eq!(sorted.order.len(), 3, "{sorted:?}");
        assert!(sorted.info.contains_key("a.esp"), "{:?}", sorted.info);
    }

    #[test]
    fn groups_and_assignments_go_to_the_userlist() {
        let tmp = tempfile::tempdir().unwrap();
        let (game_dir, local, files) = fake_game(tmp.path(), &[("Skyrim.esm", true), ("A.esp", false)]);
        let game = open(GameType::SkyrimSE, &game_dir, Some(&local)).unwrap();
        edit_userlist(&game, &files, |db| {
            assert!(add_group(db, "Mine"));
            assert!(!add_group(db, "mine"));
            add_group_rule(db, "Late", "Mine");
            set_group(db, "A.esp", Some("Mine"))
        })
        .unwrap();
        let groups = read_lists(&game, &files, group_views).unwrap();
        let mine = groups.iter().find(|g| g.name == "Mine").unwrap();
        assert!(mine.custom && mine.after == ["default"], "{groups:?}");
        assert!(groups.iter().any(|g| g.name == "Late" && g.user_after == ["Mine"]), "{groups:?}");
        let group = read_lists(&game, &files, |db| plugin_group(db, "A.esp")).unwrap();
        assert_eq!(group, (Some("Mine".to_string()), true));

        edit_userlist(&game, &files, |db| {
            remove_group_rule(db, "Late", "Mine");
            set_group(db, "A.esp", None)?;
            remove_group(db, "Mine");
            Ok(())
        })
        .unwrap();
        let groups = read_lists(&game, &files, group_views).unwrap();
        assert!(groups.iter().all(|g| g.name != "Mine" && g.user_after.is_empty()), "{groups:?}");
        assert_eq!(read_lists(&game, &files, |db| plugin_group(db, "A.esp")).unwrap(), (None, false));

        edit_userlist(&game, &files, |db| {
            add_rule(db, &rule("A.esp", RuleKind::Incompatible, "X.esp"))?;
            reset_userlist(db);
            Ok(())
        })
        .unwrap();
        assert!(read_lists(&game, &files, |db| user_rules(db, &files.userlist)).unwrap().is_empty());
    }

    #[test]
    fn userlist_plugin_names_are_read_from_the_file() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("userlist.yaml");
        std::fs::write(
            &f,
            "groups:\n  - name: Mine\n    after:\n      - default\n\nplugins:\n  - name: 'A.esp'\n    after:\n      - 'B.esp'\n\n  - name: 'It''s.esp'\n    group: Mine\n  - name: \"C.esp\"\n",
        )
        .unwrap();
        assert_eq!(userlist_plugin_names(&f), ["A.esp", "It's.esp", "C.esp"]);
    }

    #[test]
    fn cleaning_reads_like_upstream() {
        let c = Cleaning { tool: "SSEEdit v4.0.4".into(), itm: 1, deleted_references: 3, deleted_navmeshes: 0 };
        assert_eq!(c.describe(), "SSEEdit v4.0.4 found 1 ITM record and 3 deleted references.");
        let clean = Cleaning { tool: "SSEEdit".into(), itm: 0, deleted_references: 0, deleted_navmeshes: 0 };
        assert_eq!(clean.describe(), "SSEEdit found nothing! This plugin is clean.");
    }

    /// LOOT's real lists parse with this libloot (network; run with `--ignored`).
    #[test]
    #[ignore]
    fn the_real_masterlist_parses() {
        let tmp = tempfile::tempdir().unwrap();
        let files = LootFiles::new(&tmp.path().join("skyrimse"), tmp.path());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dl = crate::download::Downloader::new().unwrap();
        for (url, path) in [(masterlist_url("skyrimse"), &files.masterlist), (prelude_url(), &files.prelude)] {
            let bytes = rt.block_on(dl.fetch(&url)).unwrap();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
        let game_dir = tmp.path().join("game");
        std::fs::create_dir_all(game_dir.join("Data")).unwrap();
        std::fs::write(game_dir.join("SkyrimSE.exe"), b"").unwrap();
        let local = tmp.path().join("local");
        std::fs::create_dir_all(&local).unwrap();
        let game = open(GameType::SkyrimSE, &game_dir, Some(&local)).unwrap();
        load_metadata(&game, &files).unwrap();
        let groups = game.database().read().unwrap().groups(libloot::MergeMode::WithUserMetadata);
        assert!(groups.len() > 5, "{} groups", groups.len());
        drop(game);

        // A sort with the real lists, on plugins the masterlist knows.
        for (name, master) in [("Skyrim.esm", true), ("Update.esm", true), ("SkyUI_SE.esp", false), ("RaceMenu.esp", false)] {
            crate::games::gamebryo::plugins::tests::plugin(&game_dir.join("Data").join(name), master);
        }
        std::fs::write(local.join("Plugins.txt"), "*RaceMenu.esp\n*SkyUI_SE.esp\n").unwrap();
        let mut game = open(GameType::SkyrimSE, &game_dir, Some(&local)).unwrap();
        let sorted = sort(&mut game, &files, "Skyrim.esm").map_err(|e| format!("{e:?}")).unwrap();
        assert_eq!(sorted.order.len(), 4, "{:?}", sorted.order);
    }
}

/// The result of a sort.
#[derive(Debug, Clone, PartialEq)]
pub struct Sorted {
    /// Every installed plugin, in the new order.
    pub order: Vec<String>,
    /// Whether the order differs from the one before (and was saved).
    pub changed: bool,
    /// What LOOT says about each plugin it sorted, by lowercased name.
    pub info: BTreeMap<String, PluginInfo>,
}

/// Sort every installed plugin, active or not, and save the new order
/// (upstream's autosort: `loot.sortPlugins` then writing the load order).
/// Plugins are loaded fully, as LOOT needs their records to find overlaps,
/// except the main master, whose header is enough (as upstream does). A
/// plugin LOOT can't read keeps its place at the end.
pub fn sort(game: &mut Game, files: &LootFiles, main_master: &str) -> Result<Sorted> {
    load_metadata(game, files)?;
    game.load_current_load_order_state().map_err(anyhow::Error::new).context("reading the load order")?;
    let names: Vec<String> = game.load_order().iter().map(|s| s.to_string()).collect();
    let (main, rest): (Vec<&String>, Vec<&String>) = names.iter().partition(|n| n.eq_ignore_ascii_case(main_master));
    let as_paths = |v: &[&String]| v.iter().map(PathBuf::from).collect::<Vec<_>>();
    let (main_paths, rest_paths) = (as_paths(&main), as_paths(&rest));
    if !main_paths.is_empty() {
        let refs: Vec<&Path> = main_paths.iter().map(PathBuf::as_path).collect();
        game.load_plugin_headers(&refs).map_err(anyhow::Error::new).context("reading the main master")?;
    }
    let refs: Vec<&Path> = rest_paths.iter().map(PathBuf::as_path).collect();
    game.load_plugins(&refs).map_err(anyhow::Error::new).context("reading the plugins")?;
    let (readable, unreadable): (Vec<&String>, Vec<&String>) = names.iter().partition(|n| game.plugin(n).is_some());
    let name_refs: Vec<&str> = readable.iter().map(|s| s.as_str()).collect();
    let mut order = match game.sort_plugins(&name_refs) {
        Ok(order) => order,
        // Upstream's "Plugins not sorted because of cyclic rules", with its fixes.
        Err(libloot::error::SortPluginsError::CycleFound(cycle)) => return Err(anyhow::Error::new(describe_cycle(game, &cycle))),
        Err(e) => return Err(anyhow::Error::new(e)),
    };
    order.extend(unreadable.into_iter().cloned());
    let changed = order != names;
    if changed {
        let refs: Vec<&str> = order.iter().map(String::as_str).collect();
        game.set_load_order(&refs).map_err(anyhow::Error::new).context("saving the sorted load order")?;
    }
    let info = plugin_infos(game, &readable.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    Ok(Sorted { order, changed, info })
}
