//! Packing a workshop collection into the archive other people install:
//! `collection.json` with the bundled mods, patches and INI tweaks next to it
//! (`collections/collectionExport.ts`, `util/{modToCollection,
//! transformCollection,binaryPatching,checksumMatcher}.ts`, `tools.ts`,
//! `util/gameSupport/gamebryo.tsx` `generate` and the load order pages'
//! `generate`).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use anyhow::{Context, Result, anyhow, bail};
use rayon::prelude::*;
use serde_json::{Map, Value, json};

use super::{InstallMode, Job, Member, VersionRule, WorkshopCollection, rule_id, rule_verb, short_id, versioned_name};
use crate::categories::GameCategories;
use crate::collections::types::{CollectionPlugin, GroupRule, LootRef, PluginRule, PluginRules, SourceType};
use crate::engine::Engine;
use crate::games::GameSupport;
use crate::install::pipeline::InstallRequest;
use crate::install::replicate::FileListItem;
use crate::load_order::{DEFAULT_LOAD_ORDER_ID, LoadOrderEntry, StoredOrders, sorted_providers};
use crate::question::Question;
use crate::state::{ModEntry, RuleKind};
use crate::tools::{OnStart, ToolView};

/// Upstream `MAX_PATCH_SIZE`: a patch may be a fifth of the file's size…
const MAX_PATCH_SIZE: f64 = 0.2;
/// …not counting what every patch has (`PATCH_OVERHEAD`).
const PATCH_OVERHEAD: f64 = 130.;
/// Upstream `OPTIONAL_PHASE` (`rulePhase.ts`): optional mods install last.
const OPTIONAL_PHASE: u32 = 666;
/// Upstream `REFERENCE_TAG_SCHEME`.
const REFERENCE_TAG_SCHEME: &str = "v1";
/// Games whose load order upstream keeps as an object by mod
/// (`mod_load_order`, `registerLoadOrderPage`).
const OLD_LOAD_ORDER_PAGE: [&str; 3] = ["conanexiles", "microsoftflightsimulator", "bladeandsorcery"];
/// Games with plugins in their collections (upstream `gameSupport/index.ts`).
const PLUGIN_GAMES: [&str; 11] = [
    "skyrim",
    "skyrimse",
    "skyrimvr",
    "fallout3",
    "fallout4",
    "fallout4vr",
    "falloutnv",
    "starfield",
    "oblivion",
    "enderal",
    "enderalspecialedition",
];
/// How much goes into one solid block of the archive.
const SOLID_BLOCK: u64 = 256 * 1024 * 1024;

/// A Bethesda game's plugin list and the user's LOOT rules.
#[derive(Debug, Clone, Default)]
pub(crate) struct PluginData {
    /// Name and whether it is enabled, in load order.
    pub list: Vec<(String, bool)>,
    /// The userlist.
    pub rules: PluginRules,
}

/// Everything a build reads, taken from the engine up front.
pub(crate) struct Inputs {
    pub collection: WorkshopCollection,
    pub game: Arc<dyn GameSupport>,
    pub game_dir: Option<PathBuf>,
    pub staging: PathBuf,
    pub mods: BTreeMap<String, ModEntry>,
    /// The archives the mods were installed from, by mod id.
    pub archives: BTreeMap<String, PathBuf>,
    pub categories: Option<Arc<GameCategories>>,
    pub tools: Vec<ToolView>,
    /// The profile's load orders.
    pub orders: StoredOrders,
    pub plugins: Option<PluginData>,
}

/// A mod that could not be packed, or not entirely.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackProblem {
    pub text: String,
    /// The user may go on without it (upstream `mayIgnore`).
    pub may_ignore: bool,
}

/// A build: the folder holds what `manifest` refers to, but not the manifest.
#[derive(Debug)]
pub(crate) struct Built {
    pub manifest: Value,
    pub problems: Vec<PackProblem>,
}

/// What an export wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exported {
    pub path: PathBuf,
    /// What is missing from it.
    pub problems: Vec<String>,
}

/// An error that ends in the export failing however the user decides.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct NotIgnorable(String);

/// Upstream `coerceToSemver`.
pub(crate) fn coerce_to_semver(version: &str) -> Option<String> {
    let version = version.trim();
    let mut parts = version.splitn(3, '.');
    if let (Some(major), Some(minor), Some(rest)) = (parts.next(), parts.next(), parts.next()) {
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        let end = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digits(major) && digits(minor) && end > 0 {
            let (patch, pre) = rest.split_at(end);
            let pre = pre.trim();
            let pre = pre.strip_prefix(['.', '-', '+']).unwrap_or(pre);
            return Some(if pre.is_empty() { version[..version.len() - (rest.len() - end)].to_string() } else { format!("{major}.{minor}.{patch}-{pre}") });
        }
    }
    let plain = version.strip_prefix('v').unwrap_or(version);
    if plain.is_empty() || !plain.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    let numbers: Vec<u64> = plain.split('.').filter_map(|p| p.parse().ok()).take(3).collect();
    let at = |i: usize| numbers.get(i).copied().unwrap_or(0);
    (!numbers.is_empty()).then(|| format!("{}.{}.{}", at(0), at(1), at(2)))
}

/// Upstream `sanitizeExpression`: a file name without its extension and
/// without the `.1` or ` (1)` of a repeated download.
fn sanitize_expression(file: &str) -> String {
    let stem = Path::new(file).file_stem().map_or_else(|| file.to_string(), |s| s.to_string_lossy().into_owned());
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let stem = match stem.rsplit_once('.') {
        Some((head, tail)) if digits(tail) => head.to_string(),
        _ => stem,
    };
    match stem.strip_suffix(')').and_then(|s| s.rsplit_once(" (")) {
        Some((head, n)) if digits(n) => head.to_string(),
        _ => stem,
    }
}

/// The name of the file on Nexus Mods (`logicalFileName`).
fn logical_name(m: &ModEntry) -> Option<String> {
    let recorded = m.attributes.get("logicalFileName").and_then(Value::as_str).map(String::from);
    recorded.or_else(|| m.nexus.is_some().then(|| m.name.clone())).filter(|n| !n.is_empty())
}

/// An object without the keys that have no value (`undefined` upstream).
fn object<const N: usize>(entries: [(&str, Value); N]) -> Value {
    Value::Object(entries.into_iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k.to_string(), v)).collect())
}

/// The other rules of a mod that go along: requirements and recommendations
/// don't, the collection has those mods itself (upstream `extractModRules`).
pub(super) fn carried_rules<'a>(m: &'a ModEntry, mods: &'a BTreeMap<String, ModEntry>) -> impl Iterator<Item = (RuleKind, &'a ModEntry)> {
    m.rules
        .iter()
        .filter(|r| !matches!(r.kind, RuleKind::Requires | RuleKind::Recommends))
        .filter_map(|r| Some((r.kind, mods.get(&r.target)?)))
}

/// A patch from `old` to `new`, or `None` when it is too large to include
/// (upstream `validatePatch`).
pub(crate) fn patch_of(old: &[u8], new: &[u8]) -> Result<Option<Vec<u8>>> {
    let mut patch = Vec::new();
    qbsdiff::Bsdiff::new(old, new).compare(std::io::Cursor::new(&mut patch))?;
    let fits = patch.len() as f64 - PATCH_OVERHEAD <= old.len() as f64 * MAX_PATCH_SIZE;
    Ok(fits.then_some(patch))
}

fn crc(data: &[u8]) -> String {
    format!("{:08X}", crc32fast::hash(data))
}

/// The files in a mod's staging folder, `/` separated and sorted. A mod
/// deployed by moving its files has them in the game folder meanwhile.
fn staged_files(dir: &Path) -> Result<Vec<String>> {
    if !dir.is_dir() {
        bail!("its files are missing from the staging folder");
    }
    let mut files: Vec<String> = crate::conflicts::list_staged(dir).into_iter().map(|(rel, _)| rel.into()).collect();
    if files.iter().any(|f| crate::deploy::staged_name(f) != f) {
        return Err(NotIgnorable("its files are in the game folder (move deployment): purge the mods first".into()).into());
    }
    files.sort_unstable();
    Ok(files)
}

fn copy_file(from: &Path, to: &Path) -> Result<u64> {
    if let Some(dir) = to.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::copy(from, to).with_context(|| format!("copying {}", from.display()))
}

/// One member resolved to its mod.
struct Resolved<'a> {
    member: &'a Member,
    entry: &'a ModEntry,
    tag: String,
}

struct Builder<'a> {
    inputs: &'a Inputs,
    folder: &'a Path,
    members: Vec<Resolved<'a>>,
}

impl Builder<'_> {
    /// Upstream `makeModReference`, with what `extractModRules` changes.
    fn reference(&self, m: &ModEntry) -> Value {
        let own = self.members.iter().find(|r| r.entry.id == m.id);
        let bundled = own.is_some_and(|r| r.member.source == SourceType::Bundle);
        let logical = logical_name(m);
        let mut out = if m.archive_md5.is_none() && logical.is_none() && m.archive_name.is_none() {
            object([("fileExpression", json!(crate::mod_meta::display_name(m)))])
        } else {
            let version = m.version.as_deref().map(|v| coerce_to_semver(v).unwrap_or_else(|| v.to_string()));
            object([
                ("fileExpression", json!(m.archive_name.as_deref().map(sanitize_expression))),
                ("fileMD5", json!(m.archive_md5.as_deref().filter(|_| !bundled))),
                ("versionMatch", json!(version)),
                ("logicalFileName", json!(logical)),
            ])
        };
        if let (Some(r), Some(o)) = (own, out.as_object_mut()) {
            // The rule also holds for the version an updated mod has.
            if r.member.version != VersionRule::Exact {
                o.insert("versionMatch".into(), json!("*"));
            }
            if bundled {
                o.insert("tag".into(), json!(r.tag));
            }
        }
        out
    }

    fn rules(&self) -> Vec<Value> {
        let mut out = Vec::new();
        for r in &self.members {
            for (kind, other) in carried_rules(r.entry, &self.inputs.mods) {
                let id = rule_id(&versioned_name(r.entry), kind, &versioned_name(other));
                if !self.inputs.collection.disabled_rules.contains(&id) {
                    out.push(json!({ "type": rule_verb(kind), "source": self.reference(r.entry), "reference": self.reference(other) }));
                }
            }
        }
        out
    }

    /// Upstream `deduceSource`.
    fn source(&self, r: &Resolved) -> Result<Map<String, Value>> {
        let (member, m) = (r.member, r.entry);
        let mut out = Map::new();
        let kind = match member.source {
            // "manual" with a URL is functionally identical to "browse".
            SourceType::Manual if !member.url.trim().is_empty() => SourceType::Browse,
            k => k,
        };
        out.insert("type".into(), serde_json::to_value(kind)?);
        match kind {
            SourceType::Nexus => {
                let name = versioned_name(m);
                let n = m.nexus.as_ref().ok_or_else(|| anyhow!("\"{name}\" doesn't have Nexus as its source"))?;
                if n.mod_id == 0 || n.file_id == 0 {
                    bail!("\"{name}\" is missing mod id or file id");
                }
                out.insert("modId".into(), json!(n.mod_id));
                out.insert("fileId".into(), json!(n.file_id));
            }
            SourceType::Browse | SourceType::Direct if member.url.trim().is_empty() => {
                bail!("\"{}\" has no URL set", crate::mod_meta::display_name(m));
            }
            _ => {}
        }
        if matches!(kind, SourceType::Browse | SourceType::Direct) {
            out.insert("url".into(), json!(member.url.trim()));
        }
        if !matches!(kind, SourceType::Nexus | SourceType::Bundle) && !member.download_instructions.trim().is_empty() {
            out.insert("instructions".into(), json!(member.download_instructions));
        }
        let bundled = kind == SourceType::Bundle;
        let md5 = m.archive_md5.clone().filter(|_| !bundled);
        let logical = logical_name(m);
        if md5.is_none() && logical.is_none() && let Some(name) = &m.archive_name {
            out.insert("fileExpression".into(), json!(sanitize_expression(name)));
        }
        if let Some(md5) = md5 {
            out.insert("md5".into(), json!(md5));
        }
        if let Some(size) = m.archive_size {
            out.insert("fileSize".into(), json!(size));
        }
        if let Some(logical) = logical {
            out.insert("logicalFilename".into(), json!(logical));
        }
        out.insert("updatePolicy".into(), json!(if bundled { "exact" } else { member.version.policy() }));
        out.insert("tag".into(), json!(r.tag));
        Ok(out)
    }

    fn archive(&self, m: &ModEntry) -> Result<&Path> {
        self.inputs.archives.get(&m.id).map(PathBuf::as_path).ok_or_else(|| anyhow!("Archive not found"))
    }

    /// "Replicate": the staged files and their checksums. Each has to be in
    /// the archive as it is (upstream `matchChecksums`).
    fn hashes(&self, m: &ModEntry, dir: &Path) -> Result<Vec<FileListItem>> {
        let scratch = scratch_in(self.folder)?;
        crate::archive::extract(self.archive(m)?, scratch.path())?;
        let md5_of = |root: &Path, files: Vec<String>| -> Result<Vec<(String, String)>> {
            files.into_par_iter().map(|f| Ok((crate::archive::md5_file(&root.join(&f))?, f))).collect()
        };
        let known: HashSet<String> =
            md5_of(scratch.path(), crate::conflicts::list_staged(scratch.path()).into_iter().map(|(f, _)| f.into()).collect())?
                .into_iter()
                .map(|(md5, _)| md5)
                .collect();
        let staged = md5_of(dir, staged_files(dir)?)?;
        if staged.iter().any(|(md5, _)| !known.contains(md5)) {
            return Err(NotIgnorable(
                "it cannot be exported using the replicate install mode. The hashes of some of the files in your staging folder do not match the hashes of the files in the mod's archive, which is guaranteed to cause issues for the end user. Please consider using binary patching or bundle your changes instead.".into(),
            )
            .into());
        }
        Ok(staged.into_iter().map(|(md5, path)| FileListItem { path, md5: Some(md5), xxh64: None }).collect())
    }

    /// "Binary Patching" (upstream `scanForDiffs`): the archive is installed
    /// again, and every file that differs from the staged one becomes a patch.
    /// Returns the originals' checksums by path, and what had to be left out.
    fn patches(&self, m: &ModEntry, dir: &Path, name: &str) -> Result<(BTreeMap<String, String>, Vec<String>)> {
        let scratch = scratch_in(self.folder)?;
        let game_dir = self.inputs.game_dir.clone().ok_or_else(|| anyhow!("{} installation not found", self.inputs.game.name()))?;
        let choices = crate::mod_install::recorded_choices(m);
        let outcome = crate::install::pipeline::install(&InstallRequest {
            archive: self.archive(m)?,
            game: self.inputs.game.as_ref(),
            game_dir: &game_dir,
            staging_root: scratch.path(),
            folder: "original",
            mod_name: &m.name,
            choices: choices.as_ref(),
            file_list: None,
            unattended: true,
            prompt: None,
            nexus_mod_id: m.nexus.as_ref().map(|n| n.mod_id),
        })?;
        let original = scratch.path().join(outcome.folder);
        let edited: HashSet<String> = staged_files(dir)?.into_iter().collect();
        let mut patches = BTreeMap::new();
        let mut left_out = Vec::new();
        for file in staged_files(&original)? {
            if !edited.contains(&file) {
                left_out.push(format!("\"{file}\" was removed from \"{name}\"; the collection installs it"));
                continue;
            }
            let (old, new) = (fs::read(original.join(&file))?, fs::read(dir.join(&file))?);
            if old == new {
                continue;
            }
            match patch_of(&old, &new)? {
                Some(patch) => {
                    let to = self.folder.join("patches").join(name).join(format!("{file}.diff"));
                    fs::create_dir_all(to.parent().unwrap_or(self.folder))?;
                    fs::write(&to, patch).with_context(|| format!("writing {}", to.display()))?;
                    patches.insert(file, crc(&old));
                }
                None => left_out.push(format!(
                    "The local modifications to file \"{file}\" can not be included in the collection. We don't allow edits that exceed a certain percentage of the original file size. If you continue anyway this file will be installed unmodified for users."
                )),
            }
        }
        Ok((patches, left_out))
    }

    /// Copy a mod into the collection. Returns its size.
    fn bundle(&self, dir: &Path, name: &str) -> Result<u64> {
        let to = self.folder.join("bundled").join(name);
        let mut size = 0;
        for file in staged_files(dir)? {
            size += copy_file(&dir.join(&file), &to.join(&file))?;
        }
        Ok(size)
    }

    /// Upstream `rulesToCollectionMods`, one mod.
    fn pack(&self, r: &Resolved, name: &str, bundle_name: &str) -> Result<(Value, Vec<String>)> {
        let (member, m) = (r.member, r.entry);
        // Likely to fail, so before the slow parts.
        let mut source = self.source(r)?;
        let dir = self.inputs.staging.join(&m.id);
        let hashes = match member.install {
            InstallMode::Clone => Some(self.hashes(m, &dir)?),
            _ => None,
        };
        let choices = (member.install == InstallMode::Choices).then(|| crate::mod_install::recorded_choices(m)).flatten();
        let (patches, left_out) = match member.save_edits {
            true => self.patches(m, &dir, name).map(|(p, l)| (Some(p), l))?,
            false => (None, Vec::new()),
        };
        if member.source == SourceType::Bundle {
            let size = self.bundle(&dir, bundle_name)?;
            source.insert("fileExpression".into(), json!(bundle_name));
            source.insert("fileSize".into(), json!(size));
        }
        let domain = m.nexus.as_ref().map(|n| n.domain.as_str()).filter(|d| !d.is_empty()).unwrap_or(self.inputs.game.nexus_domain());
        let category = crate::categories::mod_category_name(m, self.inputs.categories.as_deref().map(|c| &c.categories));
        let text = |t: &str| (!t.trim().is_empty()).then(|| t.to_string());
        let out = object([
            ("name", json!(name)),
            ("version", json!(m.version.as_deref().filter(|v| !v.is_empty()).unwrap_or("1.0.0"))),
            ("optional", json!(member.optional)),
            ("domainName", json!(domain)),
            ("source", Value::Object(source)),
            ("hashes", json!(hashes)),
            ("choices", json!(choices)),
            ("patches", json!(patches)),
            ("instructions", json!(text(&member.instructions))),
            ("author", json!(m.author)),
            ("details", object([("category", json!(text(&category))), ("type", json!(m.mod_type))])),
            ("phase", json!(if member.optional { OPTIONAL_PHASE } else { member.phase })),
            // Upstream writes the curator's own absolute paths; these are
            // relative to the mod, which tells nobody the curator's folders.
            ("fileOverrides", json!(Some(&m.file_overrides).filter(|o| member.file_overrides && !o.is_empty()))),
        ]);
        Ok((out, left_out))
    }

    /// The enabled tweaks of the collection's mods (upstream `importTweaks`).
    fn ini_tweaks(&self) -> Result<()> {
        for r in &self.members {
            let on = crate::ini_tweaks::enabled(&r.entry.attributes);
            let Some(dir) = crate::ini_tweaks::tweaks_dir(&self.inputs.staging.join(&r.entry.id)) else { continue };
            for tweak in on.iter().filter(|t| dir.join(t).is_file()) {
                copy_file(&dir.join(tweak), &self.folder.join("INI Tweaks").join(tweak))?;
            }
        }
        Ok(())
    }

    /// The load orders' entries that come from the collection's mods.
    fn load_orders(&self, out: &mut Map<String, Value>) {
        let providers = sorted_providers(self.inputs.game.load_orders());
        if providers.is_empty() {
            return;
        }
        let ids: BTreeSet<&str> = self.members.iter().map(|r| r.entry.id.as_str()).collect();
        let entries = |id: &str| -> Vec<LoadOrderEntry> {
            let stored = self.inputs.orders.get(id).into_iter().flatten();
            stored.filter(|e| e.mod_id.as_deref().is_some_and(|m| ids.contains(m))).cloned().collect()
        };
        if OLD_LOAD_ORDER_PAGE.contains(&self.inputs.game.id()) {
            let order = entries(DEFAULT_LOAD_ORDER_ID);
            let by_mod = order.iter().enumerate().filter_map(|(pos, e)| {
                let mut o = json!({ "pos": pos, "enabled": e.enabled });
                if let Some(prefix) = e.data.as_ref().and_then(|d| d.get("prefix")) {
                    o["prefix"] = prefix.clone();
                }
                Some((e.mod_id.clone()?, o))
            });
            out.insert("loadOrder".into(), Value::Object(by_mod.collect()));
            return;
        }
        let primary = providers.iter().find(|p| p.id() == DEFAULT_LOAD_ORDER_ID).or_else(|| providers.iter().find(|p| p.adopts_legacy_order()));
        out.insert("loadOrder".into(), json!(primary.map(|p| entries(p.id())).unwrap_or_default()));
        let named: Vec<Value> = providers
            .iter()
            .filter(|p| p.id() != DEFAULT_LOAD_ORDER_ID)
            .map(|p| json!({ "id": p.id(), "entries": entries(p.id()) }))
            .collect();
        if !named.is_empty() {
            out.insert("fbLoadOrders".into(), Value::Array(named));
        }
    }

    /// `gamebryo.tsx` `generate`.
    fn plugins(&self, out: &mut Map<String, Value>) {
        let Some(data) = self.inputs.plugins.as_ref().filter(|_| PLUGIN_GAMES.contains(&self.inputs.game.id())) else { return };
        let light = ["fallout4", "skyrimse"].contains(&self.inputs.game.id());
        let is_plugin = |n: &str| {
            let n = n.to_lowercase();
            n.ends_with(".esp") || n.ends_with(".esm") || (light && n.ends_with(".esl"))
        };
        // Lowercased name → as the mod has it.
        let mut included: BTreeMap<String, String> = BTreeMap::new();
        for r in &self.members {
            let Ok(files) = fs::read_dir(self.inputs.staging.join(&r.entry.id)) else { continue };
            for name in files.flatten().map(|f| f.file_name().to_string_lossy().into_owned()).filter(|n| is_plugin(n)) {
                included.insert(name.to_lowercase(), name);
            }
        }
        let list: Vec<CollectionPlugin> = data
            .list
            .iter()
            .filter(|(_, on)| *on)
            .filter_map(|(name, _)| included.get(&name.to_lowercase()))
            .map(|name| CollectionPlugin { name: name.clone(), enabled: Some(true) })
            .collect();
        out.insert("plugins".into(), json!(list));
        if self.inputs.collection.exclude_plugin_rules {
            return;
        }
        let plugins: Vec<&PluginRule> = data
            .rules
            .plugins
            .iter()
            .filter(|p| included.contains_key(&p.name.to_lowercase()) && (!p.after.is_empty() || p.group.is_some()))
            .collect();
        out.insert("pluginRules".into(), json!({ "plugins": plugins, "groups": data.rules.groups }));
    }

    /// Upstream `convertTools`: the user's own tools that were picked.
    fn tools(&self) -> Vec<Value> {
        picked_tools(&self.inputs.tools, &self.inputs.collection, self.inputs.game_dir.as_deref())
            .map(|(t, exe)| {
                let on_start = match t.on_start {
                    OnStart::Nothing => None,
                    OnStart::Hide => Some("hide"),
                    OnStart::HideRecover => Some("hide_recover"),
                    OnStart::Close => Some("close"),
                };
                object([
                    ("name", json!(t.name)),
                    ("exe", json!(exe.to_string_lossy())),
                    ("args", json!(t.parameters)),
                    ("env", json!(t.environment)),
                    ("cwd", json!(t.working_directory.as_ref().map(|w| w.to_string_lossy()))),
                    ("shell", json!(t.shell)),
                    ("onStart", json!(on_start)),
                ])
            })
            .collect()
    }
}

/// The tools that go along with `collection`, each with its program's path as
/// it is written there: relative inside the game folder.
pub(super) fn picked_tools<'a>(
    tools: &'a [ToolView],
    collection: &'a WorkshopCollection,
    game_dir: Option<&'a Path>,
) -> impl Iterator<Item = (&'a ToolView, &'a Path)> {
    tools.iter().filter(|t| t.custom && !t.hidden && collection.included_tools.contains(&t.id)).filter_map(move |t| {
        let path = t.path.as_deref()?;
        Some((t, game_dir.and_then(|d| path.strip_prefix(d).ok()).unwrap_or(path)))
    })
}

/// A scratch folder, removed when it is dropped.
pub(crate) struct Scratch(PathBuf);

impl Scratch {
    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        crate::fsops::discard_tree(&self.0);
    }
}

/// A new folder next to `folder`, named after it.
pub(crate) fn scratch_in(folder: &Path) -> Result<Scratch> {
    let mut name = folder.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".tmp-{}", short_id()));
    let dir = folder.with_file_name(name);
    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    Ok(Scratch(dir))
}

/// Upstream `modToCollection`: collect everything the collection needs in
/// `folder` and make its manifest. `progress` gets the mods done, their
/// number and the one being packed.
pub(crate) fn build(
    inputs: &Inputs,
    folder: &Path,
    progress: &(dyn Fn(usize, usize, &str) + Sync),
    stopped: &(dyn Fn() -> bool + Sync),
) -> Result<Built> {
    let c = &inputs.collection;
    let missing: Vec<&str> = c.members.iter().filter(|m| m.find(&inputs.mods).is_none()).map(|m| m.name.as_str()).collect();
    if !missing.is_empty() {
        bail!("Can only export collections that are fully installed. Not installed: {}", missing.join(", "));
    }
    crate::fsops::remove_tree(folder).with_context(|| format!("emptying {}", folder.display()))?;
    fs::create_dir_all(folder).with_context(|| format!("creating {}", folder.display()))?;
    let members = c
        .members
        .iter()
        .filter_map(|member| Some(Resolved { member, entry: member.find(&inputs.mods)?, tag: short_id() }))
        .filter(|r| r.entry.mod_type != "collection")
        .collect();
    let builder = Builder { inputs, folder, members };

    let mut problems = Vec::new();
    let mut mods = Vec::new();
    let mut names: HashSet<String> = HashSet::new();
    let mut unique = |wanted: String| {
        let mut name = wanted.clone();
        let mut n = 2;
        while !names.insert(name.to_lowercase()) {
            name = format!("{wanted} ({n})");
            n += 1;
        }
        name
    };
    let total = builder.members.len();
    for (i, r) in builder.members.iter().enumerate() {
        if stopped() {
            bail!(crate::install::Cancelled);
        }
        let shown = crate::mod_meta::display_name(r.entry);
        progress(i, total, shown);
        // Patches are found by the mod's name, so it has to work as a folder.
        let name = if r.member.save_edits { unique(crate::fsops::sanitize_file_name(shown)) } else { shown.to_string() };
        let bundled = match r.member.source {
            SourceType::Bundle => unique(format!("Bundled - {}", crate::fsops::sanitize_file_name(&versioned_name(r.entry)))),
            _ => String::new(),
        };
        match builder.pack(r, &name, &bundled) {
            Ok((packed, left_out)) => {
                mods.push(packed);
                problems.extend(left_out.into_iter().map(|text| PackProblem { text, may_ignore: true }));
            }
            Err(e) if crate::fsops::DiskFull::caused(&e) => return Err(e),
            Err(e) => {
                let may_ignore = e.downcast_ref::<NotIgnorable>().is_none();
                problems.push(PackProblem { text: format!("failed to pack \"{shown}\": {e:#}"), may_ignore });
            }
        }
    }
    progress(total, total, "");
    builder.ini_tweaks()?;

    let version = inputs.game_dir.as_deref().and_then(|d| inputs.game.installed_version(d));
    let mut manifest = Map::new();
    manifest.insert(
        "info".into(),
        json!({
            "author": c.author,
            "authorUrl": "",
            "name": c.name,
            "description": c.summary,
            "installInstructions": c.instructions,
            "domainName": inputs.game.nexus_domain(),
            "gameVersions": version.into_iter().collect::<Vec<_>>(),
        }),
    );
    manifest.insert("mods".into(), Value::Array(mods));
    manifest.insert("modRules".into(), Value::Array(builder.rules()));
    manifest.insert("tools".into(), Value::Array(builder.tools()));
    builder.load_orders(&mut manifest);
    builder.plugins(&mut manifest);
    manifest.insert(
        "collectionConfig".into(),
        json!({
            "recommendNewProfile": c.recommend_new_profile,
            "excludePluginRules": c.exclude_plugin_rules,
            "referenceTagScheme": REFERENCE_TAG_SCHEME,
        }),
    );
    Ok(Built { manifest: Value::Object(manifest), problems })
}

/// A file of the archive, opened when it is its turn.
struct Lazy {
    path: PathBuf,
    file: Option<fs::File>,
    done: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
}

impl Read for Lazy {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.stop.load(Ordering::Acquire) {
            return Err(std::io::Error::other("cancelled"));
        }
        if self.file.is_none() {
            self.file = Some(fs::File::open(&self.path)?);
        }
        let n = self.file.as_mut().map_or(Ok(0), |f| f.read(buf))?;
        if n == 0 {
            self.file = None;
            self.path = PathBuf::new();
        }
        self.done.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

/// Pack `folder` as a 7z archive. `done` counts the bytes read.
pub(crate) fn pack_folder(folder: &Path, archive: &Path, done: &Arc<AtomicU64>, stop: &Arc<AtomicBool>) -> Result<()> {
    if let Some(dir) = archive.parent() {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let mut part = archive.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    let write = || -> Result<()> {
        let mut writer = sevenz_rust2::ArchiveWriter::create(&part).with_context(|| format!("creating {}", part.display()))?;
        let mut files: Vec<(PathBuf, String, u64)> = Vec::new();
        for entry in walkdir::WalkDir::new(folder).min_depth(1).sort_by_file_name() {
            let entry = entry?;
            let name = entry.path().strip_prefix(folder)?.to_string_lossy().replace('\\', "/");
            if entry.file_type().is_file() {
                files.push((entry.path().to_path_buf(), name, entry.metadata()?.len()));
            }
        }
        // Empty files have no data in the archive: one in a solid block breaks it.
        let (empty, mut rest): (Vec<_>, Vec<_>) = files.into_iter().partition(|(_, _, size)| *size == 0);
        for (path, name, _) in empty {
            let mut entry = sevenz_rust2::ArchiveEntry::from_path(&path, name);
            entry.has_stream = false;
            writer.push_archive_entry::<fs::File>(entry, None)?;
        }
        while !rest.is_empty() {
            let mut before = 0;
            let n = rest
                .iter()
                .take_while(|(_, _, size)| {
                    let fits = before < SOLID_BLOCK;
                    before += size;
                    fits
                })
                .count();
            let (mut entries, mut readers) = (Vec::with_capacity(n), Vec::with_capacity(n));
            for (path, name, _) in rest.drain(..n) {
                entries.push(sevenz_rust2::ArchiveEntry::from_path(&path, name));
                readers.push(sevenz_rust2::SourceReader::new(Lazy { path, file: None, done: done.clone(), stop: stop.clone() }));
            }
            writer.push_archive_entries(entries, readers)?;
        }
        writer.finish()?;
        Ok(())
    };
    let result = write().and_then(|()| fs::rename(&part, archive).with_context(|| format!("writing {}", archive.display())));
    if let Err(e) = result {
        let _ = fs::remove_file(&part);
        if stop.load(Ordering::Acquire) {
            bail!(crate::install::Cancelled);
        }
        return Err(e.context("Failed to write the collection archive"));
    }
    Ok(())
}

fn folder_size(folder: &Path) -> u64 {
    walkdir::WalkDir::new(folder).into_iter().flatten().filter(|e| e.file_type().is_file()).filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum()
}

/// The job on screen, gone when this is.
pub(super) struct JobGuard(Arc<Engine>);

impl Drop for JobGuard {
    fn drop(&mut self) {
        self.0.mutate(|s| {
            s.workshop.job = None;
            s.activity = None;
        });
    }
}

/// A built and packed collection, removed from the disk with this.
pub(super) struct Packed {
    scratch: Scratch,
    pub manifest: Value,
    pub problems: Vec<String>,
}

impl Packed {
    pub fn archive(&self) -> PathBuf {
        self.scratch.path().join("collection.7z")
    }
}

impl Engine {
    /// The userlist and the plugin list as they are now.
    fn plugin_data(&self, game: &dyn GameSupport, game_dir: &Path) -> Result<Option<PluginData>> {
        use crate::games::gamebryo::{loot, plugins};
        let Some(lg) = game.loot().filter(|_| PLUGIN_GAMES.contains(&game.id())) else { return Ok(None) };
        let list = plugins::list(&lg, game_dir, None, &BTreeMap::new())?.into_iter().map(|r| (r.name, r.enabled)).collect::<Vec<_>>();
        let files = loot::LootFiles::new(&self.paths.game_root(game.id()), &self.paths.root);
        let names: Vec<String> = list.iter().map(|(n, _)| n.clone()).collect();
        let handle = loot::open(lg.game_type, game_dir, None)?;
        let rules = loot::read_lists(&handle, &files, |db| userlist(db, &files.userlist, &names))?;
        Ok(Some(PluginData { list, rules }))
    }

    /// What building `id` needs. Slow for a Bethesda game (LOOT).
    fn workshop_inputs(&self, id: &str) -> Result<Inputs> {
        let game = self.game().ok_or_else(|| anyhow!("no game selected"))?;
        let game_dir = self.game_dir();
        let plugins = match &game_dir {
            Some(d) => self.plugin_data(game.as_ref(), d).context("reading the plugin list")?,
            None => None,
        };
        let s = self.snapshot();
        let mut collection = s.workshop.collections.get(id).cloned().ok_or_else(|| anyhow!("unknown collection {id}"))?;
        if collection.members.is_empty() {
            bail!("Collection is empty");
        }
        if collection.author.is_empty() || collection.author == "Anonymous" {
            collection.author = s.user.as_ref().map_or_else(|| "Anonymous".into(), |u| u.name.clone());
        }
        let mut mods = s.game_state.mods.clone();
        let mut archives = BTreeMap::new();
        for m in collection.members.iter().filter_map(|m| mods.get(&m.mod_id)) {
            if let Some(d) = s.downloads.archive_of(m) {
                archives.insert(m.id.clone(), d.clone());
            }
        }
        for (id, d) in &archives {
            let Some(m) = mods.get_mut(id) else { continue };
            // Of the download, for mods installed before they were recorded.
            m.archive_md5 = m.archive_md5.take().or_else(|| d.md5.clone());
            m.archive_size = m.archive_size.or(Some(d.size));
            if m.nexus.is_some() && let Some(name) = &d.name {
                m.attributes.entry("logicalFileName").or_insert_with(|| json!(name));
            }
        }
        let profile_dir = self.paths.profile_dir(game.id(), &s.game_state.active_profile);
        let entries = s.settings.tools.get(game.id()).cloned().unwrap_or_default();
        Ok(Inputs {
            collection,
            staging: self.paths.staging(game.id()),
            mods,
            archives: archives.into_iter().map(|(id, d)| (id, d.path)).collect(),
            categories: s.categories.clone(),
            tools: crate::tools::list(game.as_ref(), &entries, None),
            orders: crate::load_order::read_stored(&profile_dir)?,
            plugins,
            game_dir,
            game,
        })
    }

    /// Show a job for `id`; only one runs at a time.
    pub(super) fn start_workshop_job(self: &Arc<Self>, id: &str) -> Result<(JobGuard, Arc<AtomicBool>)> {
        let cancel = Arc::new(AtomicBool::new(false));
        self.mutate(|s| {
            if s.workshop.job.is_some() {
                bail!("Another collection is being built or uploaded");
            }
            let job = Job {
                collection: id.to_string(),
                title: "Building Collection",
                message: String::new(),
                progress: (0, 0),
                cancel: cancel.clone(),
            };
            s.activity = Some(job.title.into());
            s.workshop.job = Some(job);
            Ok(())
        })?;
        Ok((JobGuard(self.clone()), cancel))
    }

    pub(super) fn update_workshop_job(&self, change: impl FnOnce(&mut Job)) {
        self.mutate(|s| {
            if let Some(job) = s.workshop.job.as_mut() {
                change(job);
            }
        });
    }

    /// Build and pack a collection. Problems the user may ignore are asked
    /// about in the app; elsewhere they end it unless `proceed`.
    pub(super) async fn pack_collection(self: &Arc<Self>, id: &str, cancel: &Arc<AtomicBool>, proceed: bool) -> Result<Packed> {
        // Not while a deployment moves the mods' files.
        let deploying = self.deploy_lock.lock().await;
        let (engine, id, stop) = (self.clone(), id.to_string(), cancel.clone());
        let (scratch, built) = tokio::task::spawn_blocking(move || -> Result<(Scratch, Built)> {
            let inputs = engine.workshop_inputs(&id)?;
            let root = engine.paths.game_root(inputs.game.id()).join("workshop");
            let scratch = scratch_in(&root.join("build"))?;
            let progress = |done: usize, total: usize, name: &str| {
                engine.update_workshop_job(|j| {
                    j.progress = (done as u64, total as u64);
                    j.message = name.to_string();
                });
            };
            let folder = scratch.path().join("collection");
            let built = build(&inputs, &folder, &progress, &|| stop.load(Ordering::Acquire))?;
            fs::write(folder.join("collection.json"), serde_json::to_vec_pretty(&built.manifest)?)?;
            Ok((scratch, built))
        })
        .await??;
        drop(deploying);

        let texts: Vec<String> = built.problems.iter().map(|p| p.text.clone()).collect();
        if !texts.is_empty() {
            if built.problems.iter().any(|p| !p.may_ignore) || (!proceed && !self.is_interactive()) {
                bail!("Collection export failed\n{}", texts.join("\n"));
            }
            if !proceed {
                let text = "There were errors creating the collection, do you want to proceed anyway?";
                let q = Question::new("Errors creating collection", text, &["Cancel", "Continue"]).message(texts.clone());
                if !self.ask(q).await.is("Continue") {
                    bail!(crate::install::Cancelled);
                }
            }
        }

        let (engine, stop) = (self.clone(), cancel.clone());
        tokio::task::spawn_blocking(move || -> Result<Packed> {
            let folder = scratch.path().join("collection");
            let total = folder_size(&folder);
            let done = Arc::new(AtomicU64::new(0));
            engine.update_workshop_job(|j| (j.message, j.progress) = ("Packing collection".into(), (0, total)));
            let packed = Packed { scratch, manifest: built.manifest, problems: texts };
            let finished = AtomicBool::new(false);
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    while !finished.load(Ordering::Acquire) {
                        std::thread::sleep(std::time::Duration::from_millis(100));
                        engine.update_workshop_job(|j| j.progress = (done.load(Ordering::Relaxed), total));
                    }
                });
                let result = pack_folder(&folder, &packed.archive(), &done, &stop);
                finished.store(true, Ordering::Release);
                result
            })?;
            Ok(packed)
        })
        .await?
    }

    /// Write the collection to `to`, a `.7z` file that Vortex, Vortex RS and
    /// `vortex-cli install-local` install.
    pub async fn export_collection_now(self: &Arc<Self>, id: &str, to: &Path, proceed: bool) -> Result<Exported> {
        let (_job, cancel) = self.start_workshop_job(id)?;
        let packed = self.pack_collection(id, &cancel, proceed).await?;
        let to = to.to_path_buf();
        tokio::task::spawn_blocking(move || {
            if let Some(dir) = to.parent() {
                fs::create_dir_all(dir)?;
            }
            crate::fsops::move_file(&packed.archive(), &to).with_context(|| format!("writing {}", to.display()))?;
            Ok(Exported { path: to, problems: packed.problems.clone() })
        })
        .await?
    }

    /// The edit page's "Export".
    pub fn export_collection(self: &Arc<Self>, id: &str, to: PathBuf) {
        let (this, id) = (self.clone(), id.to_string());
        self.spawn(async move {
            let done = this.export_collection_now(&id, &to, false).await?;
            this.notify(crate::engine::Level::Success, format!("Collection exported to {}", done.path.display()));
            Ok(())
        });
    }
}

/// The user's rules and groups in the form a collection carries them.
fn userlist(db: &libloot::Database, file: &Path, plugins: &[String]) -> PluginRules {
    use crate::games::gamebryo::loot;
    let mut by_name: BTreeMap<String, PluginRule> = BTreeMap::new();
    for rule in loot::user_rules(db, file) {
        let entry = by_name.entry(rule.plugin.to_lowercase()).or_insert_with(|| PluginRule { name: rule.plugin.clone(), ..Default::default() });
        // Requirements and incompatibilities are named differently in a
        // userlist than what upstream reads back, so only these arrive.
        if rule.kind == loot::RuleKind::After {
            entry.after.push(LootRef::Name(rule.reference));
        }
    }
    for name in plugins {
        if let (Some(group), true) = loot::plugin_group(db, name) {
            by_name.entry(name.to_lowercase()).or_insert_with(|| PluginRule { name: name.clone(), ..Default::default() }).group = Some(group);
        }
    }
    let groups = loot::group_views(db)
        .into_iter()
        .filter(|g| g.custom || !g.user_after.is_empty())
        .map(|g| GroupRule { name: g.name, after: g.user_after.into_iter().map(LootRef::Name).collect() })
        .collect();
    PluginRules { plugins: by_name.into_values().collect(), groups }
}
