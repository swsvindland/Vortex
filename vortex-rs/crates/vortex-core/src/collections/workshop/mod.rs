//! Collections the user makes: upstream's "Workshop" tab and the edit page
//! (`collections/util/{createCollection,createCollectionFromProfile,
//! profileLink,defaults}.ts`, `views/CollectionPageEdit/ModsEditPage.tsx`).
//!
//! Upstream keeps such a collection as an `editable` mod with a rule for each
//! member. Here it is a [`WorkshopCollection`] in its own file,
//! `<data>/<game>/workshop.json`. `export.rs` packs one into the archive
//! other people install, `upload.rs` sends it to Nexus Mods as a draft.

mod dialogs;
pub mod export;
pub mod upload;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod upload_tests;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use anyhow::{Result, anyhow, bail};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::collections::types::SourceType;
use crate::engine::Engine;
use crate::state::{AppPaths, ModEntry, RuleKind};

/// Upstream `MIN_COLLECTION_NAME_LENGTH`, `MAX_COLLECTION_NAME_LENGTH`.
pub const MIN_NAME: usize = 3;
pub const MAX_NAME: usize = 36;

/// "Version": which version of a mod the collection installs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VersionRule {
    /// The one the curator has.
    #[default]
    Exact,
    /// The curator's while it can be downloaded, else a newer one.
    Prefer,
    /// Whatever is current on the site.
    Latest,
}

impl VersionRule {
    pub const ALL: [VersionRule; 3] = [VersionRule::Exact, VersionRule::Prefer, VersionRule::Latest];

    /// Upstream's choice texts; the first two take `{{version}}`.
    pub fn text(self) -> &'static str {
        match self {
            VersionRule::Exact => "Exact only ({{version}})",
            VersionRule::Prefer => "Prefer exact ({{version}})",
            VersionRule::Latest => "Latest",
        }
    }

    /// `updatePolicy` in `collection.json`.
    pub fn policy(self) -> &'static str {
        match self {
            VersionRule::Exact => "exact",
            VersionRule::Prefer => "prefer",
            VersionRule::Latest => "latest",
        }
    }
}

/// "Install Type": how the user's Vortex installs a mod.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstallMode {
    #[default]
    Fresh,
    Choices,
    Clone,
}

impl InstallMode {
    pub const ALL: [InstallMode; 3] = [InstallMode::Fresh, InstallMode::Choices, InstallMode::Clone];

    pub fn text(self) -> &'static str {
        match self {
            InstallMode::Fresh => "Fresh Install",
            InstallMode::Choices => "Same Installer Options",
            InstallMode::Clone => "Replicate",
        }
    }
}

/// The sources the edit page offers (upstream `SOURCES`).
pub const SOURCES: [(SourceType, &str); 4] = [
    (SourceType::Nexus, "Nexus Mods"),
    (SourceType::Direct, "Direct download"),
    (SourceType::Browse, "Browse a website"),
    (SourceType::Bundle, "Bundle with collection"),
];

fn nexus() -> SourceType {
    SourceType::Nexus
}

/// One mod of a collection and how it goes into it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Member {
    /// Id of the installed mod.
    pub mod_id: String,
    /// Its name when it was added, to show if the mod is removed.
    pub name: String,
    /// "Required" is off: a recommendation the user may decline.
    #[serde(default)]
    pub optional: bool,
    #[serde(default)]
    pub version: VersionRule,
    #[serde(default = "nexus")]
    pub source: SourceType,
    /// Where to download it, for the website sources.
    #[serde(default)]
    pub url: String,
    /// What to do on that website.
    #[serde(default)]
    pub download_instructions: String,
    #[serde(default)]
    pub install: InstallMode,
    /// "Binary Patching": files edited since the install go along as patches.
    #[serde(default)]
    pub save_edits: bool,
    /// Shown to the user while the mod installs.
    #[serde(default)]
    pub instructions: String,
    #[serde(default)]
    pub phase: u32,
    /// The mod's file overrides go along.
    #[serde(default)]
    pub file_overrides: bool,
}

impl Member {
    /// A mod just added, with upstream's defaults (`defaults.ts`).
    pub fn new(m: &ModEntry) -> Self {
        let choices = crate::mod_install::recorded_choices(m).is_some_and(|c| c.kind == "fomod" && !c.options.is_empty());
        let website = crate::mod_meta::source_id(m) == Some("website");
        let url = m.attributes.get("url").and_then(Value::as_str).filter(|_| website).unwrap_or_default();
        Self {
            mod_id: m.id.clone(),
            name: crate::mod_meta::display_name(m).to_string(),
            optional: false,
            version: VersionRule::Exact,
            source: if website { SourceType::Browse } else { SourceType::Nexus },
            url: url.to_string(),
            download_instructions: String::new(),
            install: if choices { InstallMode::Choices } else { InstallMode::Fresh },
            save_edits: false,
            instructions: String::new(),
            phase: 0,
            file_overrides: false,
        }
    }

    /// The installed mod, unless it was removed since.
    pub fn find<'a>(&self, mods: &'a BTreeMap<String, ModEntry>) -> Option<&'a ModEntry> {
        mods.get(&self.mod_id)
    }
}

/// What a collection became on Nexus Mods (upstream's `collectionId`,
/// `collectionSlug`, `revisionId`, `revisionNumber`, `revisionStatus`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Uploaded {
    pub collection_id: String,
    pub slug: String,
    pub revision_id: String,
    pub revision: u32,
    #[serde(default)]
    pub status: String,
    /// Nexus Mods user id of who uploaded it.
    #[serde(default)]
    pub uploader_id: Option<u64>,
    #[serde(default)]
    pub at: Option<DateTime<Utc>>,
}

/// A collection the user is making.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkshopCollection {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub author: String,
    /// Upstream `shortDescription`: `info.description` in the manifest.
    #[serde(default)]
    pub summary: String,
    /// "Collection Instructions", shown before it installs.
    #[serde(default)]
    pub instructions: String,
    /// The profile "Update Collection" takes its mods from, when the user
    /// linked one.
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub recommend_new_profile: bool,
    #[serde(default)]
    pub exclude_plugin_rules: bool,
    #[serde(default)]
    pub members: Vec<Member>,
    /// Mod rules left out, by [`rule_id`].
    #[serde(default)]
    pub disabled_rules: BTreeSet<String>,
    /// The user's own tools that go along, by id.
    #[serde(default)]
    pub included_tools: BTreeSet<String>,
    #[serde(default)]
    pub uploaded: Option<Uploaded>,
    pub created_at: DateTime<Utc>,
    pub modified_at: DateTime<Utc>,
}

impl WorkshopCollection {
    pub fn new(id: &str, name: &str, author: &str) -> Self {
        let now = Utc::now();
        Self {
            id: id.into(),
            name: name.into(),
            author: author.into(),
            summary: String::new(),
            instructions: String::new(),
            profile: None,
            recommend_new_profile: false,
            exclude_plugin_rules: false,
            members: Vec::new(),
            disabled_rules: BTreeSet::new(),
            included_tools: BTreeSet::new(),
            uploaded: None,
            created_at: now,
            modified_at: now,
        }
    }

    /// The collection's own version: the revision the next upload makes
    /// (upstream starts at "0").
    pub fn version(&self) -> u32 {
        self.uploaded.as_ref().map_or(0, |u| u.revision + 1)
    }

    pub fn member(&self, mod_id: &str) -> Option<&Member> {
        self.members.iter().find(|m| m.mod_id == mod_id)
    }

    pub fn member_mut(&mut self, mod_id: &str) -> Option<&mut Member> {
        self.members.iter_mut().find(|m| m.mod_id == mod_id)
    }
}

/// Upstream `validateName`.
pub fn check_name(name: &str) -> Result<()> {
    let len = name.chars().count();
    if !(MIN_NAME..=MAX_NAME).contains(&len) {
        bail!("Name must be between {MIN_NAME}-{MAX_NAME} characters long");
    }
    Ok(())
}

/// Something the edit page warns about (upstream `updateProblems`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Problem {
    pub kind: &'static str,
    pub summary: &'static str,
    pub message: &'static str,
}

const fn problem(kind: &'static str, summary: &'static str, message: &'static str) -> Problem {
    Problem { kind, summary, message }
}

/// What is wrong, or doubtful, with how `member` goes into the collection.
pub fn problems(member: &Member, m: &ModEntry) -> Vec<Problem> {
    let mut out = Vec::new();
    let fuzzy = member.version != VersionRule::Exact;
    let clone = member.install == InstallMode::Clone;
    if member.source == SourceType::Nexus && m.nexus.is_none() {
        out.push(problem(
            "invalid-ids",
            "Missing file identifiers",
            "When using \"Nexus Mods\" as a source, both the mod ID and file ID have to be known. If you didn't download the mod through Vortex they may not be set. To solve this you have to change the source of the mod to \"Nexus Mods\" and use the sidebar options below \"Nexus Mods IDs\" to fill in the missing data (the automated options should be quite reliable).",
        ));
    }
    if fuzzy && clone {
        out.push(problem(
            "replicate-fuzzy-version",
            "\"Replicate\" requires \"Exact only\" as the version",
            "\"Replicate\" install can only be used when installing an exact version of a mod. This will definitively break as soon as the mod gets updated.",
        ));
    }
    if member.version == VersionRule::Latest && member.install == InstallMode::Choices {
        out.push(problem(
            "choices-fuzzy-version",
            "\"Same Installer Options\" should not be used with \"Latest\" version",
            "Installing with \"Same Installer Options\" may break if the mod gets updated. You may want to switch to \"Exact only\" to be safe.",
        ));
    }
    match member.source {
        SourceType::Bundle if fuzzy => out.push(problem(
            "bundled-fuzzy-version",
            "Version choice has no effect on \"Bundled\" mod",
            "If you bundle a mod, the user gets exactly the version of the mod you have. The Version selection is pointless in this case.",
        )),
        SourceType::Browse | SourceType::Direct => {
            if member.version == VersionRule::Prefer {
                out.push(problem(
                    "web-fuzzy-version",
                    "Version choice has no effect on mods using generic download.",
                    "The option to \"prefer exact\" version only works with sources that support mod updates (Nexus Mods). For other sources your options are to use the exact same version you have locally or to accept whatever version the user downloads.",
                ));
            }
            if member.url.trim().is_empty() {
                out.push(problem(
                    "web-url-missing",
                    "No URL set",
                    "The sources \"Browse a website\" and \"Direct download\" require that you provide a URL to download from.",
                ));
            }
        }
        _ => {}
    }
    if member.save_edits {
        if fuzzy {
            out.push(problem(
                "local-edits-fuzzy-version",
                "Version choice incompatible with saving local edits.",
                "Local edits can only be applied if the user gets the exact same files as you have installed locally, meaning they have to use the exact same version of the mod.",
            ));
        }
        if member.source == SourceType::Bundle {
            out.push(problem(
                "local-edits-bundle",
                "Combining the option to save edits and bundling makes no sense.",
                "The option to \"bundle\" already bundles the edited files, storing the edits separately would not be useful as they can't and don't have to be applied.",
            ));
        }
        if clone {
            out.push(problem(
                "replicate-vs-binpatch",
                "\"Replicate\" installation can't be combined with \"Binary patching\"",
                "\"Replicate\" depends on files being unchanged from the originals in the archive. If you modified mod files (as Binary Patching implies), \"Replicate\" will fail.",
            ));
        }
    }
    match member.source {
        SourceType::Bundle => out.push(problem(
            "bundle-copyright",
            "Only bundle mods you have the right to do so",
            "Mods are copyright protected. Only bundle mods if you are sure you have the right to do so, e.g. if it's dynamically generated content or if it's your own mod.",
        )),
        SourceType::Direct => out.push(problem(
            "direct-download",
            "Please verify you are allowed to do direct downloads on this site",
            "Most websites don't allow direct downloads. Please make sure you are allowed to use direct links to the specified page.",
        )),
        _ => {}
    }
    if member.install == InstallMode::Choices && crate::mod_install::recorded_choices(m).is_none_or(|c| c.options.is_empty()) {
        out.push(problem(
            "installer-choices-not-saved",
            "No Installer Options saved for this mod",
            "The installer choices for this mod haven't been saved. This currently only works with xml-based fomods installed with Vortex 1.5.0 or later. You may have to reinstall the mod for this to work.",
        ));
    }
    if m.version.as_deref().is_none_or(|v| v.trim().is_empty()) {
        out.push(problem(
            "no-version-set",
            "No version set for this mod",
            "The mod has no version number set. This isn't strictly necessary; we use the file ID to identify the exact version but for the purpose of informing the user it would be nicer if a version was specified. (Please don't forget to update the collection.)",
        ));
    }
    out
}

/// A rule between two mods as the edit page's "Mod Rules" tab lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct RuleView {
    pub id: String,
    pub source: String,
    pub kind: RuleKind,
    pub reference: String,
    pub enabled: bool,
}

/// A mod's name with its version, as upstream's `renderReference` shows it.
pub(crate) fn versioned_name(m: &ModEntry) -> String {
    format!("{} (v{})", crate::mod_meta::display_name(m), m.version.as_deref().filter(|v| !v.is_empty()).unwrap_or("?"))
}

pub(crate) fn rule_verb(kind: RuleKind) -> &'static str {
    match kind {
        RuleKind::Before => "before",
        RuleKind::After => "after",
        RuleKind::Requires => "requires",
        RuleKind::Conflicts => "conflicts",
        RuleKind::Recommends => "recommends",
        RuleKind::Provides => "provides",
    }
}

/// Upstream `ruleId`.
pub(crate) fn rule_id(source: &str, kind: RuleKind, reference: &str) -> String {
    use md5::{Digest, Md5};
    hex::encode(Md5::digest(format!("{source}-{}-{reference}", rule_verb(kind)).as_bytes()))
}

/// Building or uploading under way.
#[derive(Debug, Clone)]
pub struct Job {
    pub collection: String,
    /// "Building Collection" or "Uploading Collection".
    pub title: &'static str,
    pub message: String,
    /// Done and total.
    pub progress: (u64, u64),
    pub cancel: Arc<AtomicBool>,
}

/// What the app shows of the active game's workshop.
#[derive(Debug, Clone, Default)]
pub struct WorkshopView {
    pub collections: BTreeMap<String, WorkshopCollection>,
    pub job: Option<Job>,
    /// A collection just made or updated, for the app to show.
    pub open: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct Stored {
    #[serde(default)]
    collections: BTreeMap<String, WorkshopCollection>,
}

fn file(paths: &AppPaths, game: &str) -> PathBuf {
    paths.game_root(game).join("workshop.json")
}

impl WorkshopView {
    /// A game's collections. A file that can't be read is kept as a copy.
    pub fn load(paths: &AppPaths, game: &str) -> Self {
        let path = file(paths, game);
        let stored: Stored = crate::fsops::read_json(&path)
            .unwrap_or_else(|e| {
                tracing::error!("workshop collections unreadable (copy kept as workshop.json.corrupt): {e:#}");
                let _ = std::fs::copy(&path, path.with_extension("json.corrupt"));
                None
            })
            .unwrap_or_default();
        Self { collections: stored.collections, ..Default::default() }
    }
}

/// What "New collection from profile" did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Made {
    pub id: String,
    pub name: String,
    /// The profile had a collection already: its mods were brought up to date.
    pub updated: bool,
}

/// Upstream `makeCollectionId`.
fn collection_id(base: &str) -> String {
    format!("vortex_collection_{base}")
}

/// Upstream `freshCollectionId`: an id no other collection has.
fn fresh_id(base: &str) -> String {
    collection_id(&format!("{base}_{}", short_id()))
}

/// A random id like upstream's `shortid`.
pub(crate) fn short_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..10].to_string()
}

/// Upstream `findLinkedCollection`: the collection the user linked to a
/// profile, else the one made from it unless that is linked elsewhere.
pub fn collection_of_profile<'a>(all: &'a BTreeMap<String, WorkshopCollection>, profile: &str) -> Option<&'a WorkshopCollection> {
    all.values()
        .find(|c| c.profile.as_deref() == Some(profile))
        .or_else(|| all.get(&collection_id(profile)).filter(|c| c.profile.is_none()))
}

impl Engine {
    fn curator(&self) -> String {
        self.snapshot().user.as_ref().map_or_else(|| "Anonymous".to_string(), |u| u.name.clone())
    }

    /// Change the workshop's collections and save them. Nothing changes when
    /// `change` fails or the file can't be written.
    fn change_workshop<R>(&self, change: impl FnOnce(&mut BTreeMap<String, WorkshopCollection>) -> Result<R>) -> Result<R> {
        self.mutate(|s| {
            let game = s.game.as_ref().map(|g| g.id.clone()).ok_or_else(|| anyhow!("no game selected"))?;
            let mut collections = s.workshop.collections.clone();
            let result = change(&mut collections)?;
            let stored = Stored { collections };
            crate::fsops::write_json_atomic(&file(&self.paths, &game), &stored)?;
            s.workshop.collections = stored.collections;
            Ok(result)
        })
    }

    /// "Create a collection → From Profile" and the Profiles page's "Init
    /// Collection"/"Update Collection": the mods enabled in `profile`. A
    /// profile that has a collection gets that one updated; mods it had keep
    /// their settings.
    pub fn create_collection_from_profile(&self, profile: &str, name: &str) -> Result<Made> {
        let author = self.curator();
        let (mods, linked) = {
            let s = self.snapshot();
            if !s.game_state.profiles.contains_key(profile) {
                bail!("unknown profile {profile}");
            }
            let enabled = s.game_state.enabled_in(profile);
            let mods: Vec<ModEntry> =
                enabled.iter().filter_map(|id| s.game_state.mods.get(id)).filter(|m| m.mod_type != "collection").cloned().collect();
            (mods, collection_of_profile(&s.workshop.collections, profile).map(|c| c.id.clone()))
        };
        if linked.is_none() {
            check_name(name)?;
        }
        self.change_workshop(|all| {
            let updated = linked.is_some();
            let id = linked.unwrap_or_else(|| {
                let own = collection_id(profile);
                if all.contains_key(&own) { fresh_id(profile) } else { own }
            });
            let c = all.entry(id.clone()).or_insert_with(|| WorkshopCollection::new(&id, name, &author));
            let old = std::mem::take(&mut c.members);
            c.members = mods.iter().map(|m| old.iter().find(|o| o.mod_id == m.id).cloned().unwrap_or_else(|| Member::new(m))).collect();
            c.modified_at = Utc::now();
            Ok(Made { id, name: c.name.clone(), updated })
        })
    }

    /// "Create a collection → Empty".
    pub fn create_empty_collection(&self, name: &str) -> Result<String> {
        check_name(name)?;
        let author = self.curator();
        self.change_workshop(|all| {
            let id = collection_id(&short_id());
            all.insert(id.clone(), WorkshopCollection::new(&id, name, &author));
            Ok(id)
        })
    }

    /// "Quick Collection": the active profile's mods from Nexus Mods, each in
    /// exactly its version.
    pub fn create_quick_collection(&self, name: &str) -> Result<String> {
        check_name(name)?;
        let author = self.curator();
        let (mods, profile) = {
            let s = self.snapshot();
            let wanted = |m: &&ModEntry| {
                m.enabled && m.mod_type != "collection" && m.nexus.is_some() && m.attributes.get("generated") != Some(&Value::Bool(true))
            };
            (s.game_state.mods.values().filter(wanted).cloned().collect::<Vec<_>>(), s.game_state.active_profile.clone())
        };
        if mods.is_empty() {
            bail!("Collection is empty");
        }
        self.change_workshop(|all| {
            let id = fresh_id(&profile);
            let mut c = WorkshopCollection::new(&id, name, &author);
            c.members = mods.iter().map(Member::new).collect();
            all.insert(id.clone(), c);
            Ok(id)
        })
    }

    /// Change a collection's name, texts or members.
    pub fn edit_collection(&self, id: &str, edit: impl FnOnce(&mut WorkshopCollection)) -> Result<()> {
        self.change_workshop(|all| {
            let c = all.get_mut(id).ok_or_else(|| anyhow!("unknown collection {id}"))?;
            let before = c.name.clone();
            edit(c);
            if c.name != before {
                check_name(&c.name)?;
            }
            c.modified_at = Utc::now();
            Ok(())
        })
    }

    /// "Add Selection", "Add Mods to Collection".
    pub fn add_to_collection(&self, id: &str, mods: &[String]) -> Result<()> {
        let new: Vec<Member> = {
            let s = self.snapshot();
            mods.iter().filter_map(|m| s.game_state.mods.get(m)).filter(|m| m.mod_type != "collection").map(Member::new).collect()
        };
        self.edit_collection(id, |c| {
            for m in new {
                if c.member(&m.mod_id).is_none() {
                    c.members.push(m);
                }
            }
        })
    }

    /// "Remove Mods from Collection": the mods stay installed.
    pub fn remove_from_collection(&self, id: &str, mods: &[String]) -> Result<()> {
        self.edit_collection(id, |c| c.members.retain(|m| !mods.contains(&m.mod_id)))
    }

    /// Forget a collection in the making. What was uploaded stays on the site.
    pub fn remove_workshop_collection(&self, id: &str) -> Result<()> {
        self.change_workshop(|all| all.remove(id).map(|_| ()).ok_or_else(|| anyhow!("unknown collection {id}")))
    }

    /// "Link Collection to Profile": `None` unlinks.
    pub fn link_profile(&self, profile: &str, collection: Option<&str>) -> Result<()> {
        self.change_workshop(|all| {
            for c in all.values_mut().filter(|c| c.profile.as_deref() == Some(profile)) {
                c.profile = None;
            }
            if let Some(id) = collection {
                all.get_mut(id).ok_or_else(|| anyhow!("unknown collection {id}"))?.profile = Some(profile.to_string());
            }
            Ok(())
        })
    }

    /// The rules of the collection's mods that go along, for "Mod Rules".
    pub fn collection_rules(&self, id: &str) -> Vec<RuleView> {
        let s = self.snapshot();
        let Some(c) = s.workshop.collections.get(id) else { return Vec::new() };
        let mods = &s.game_state.mods;
        let mut out: Vec<RuleView> = c
            .members
            .iter()
            .filter_map(|m| m.find(mods))
            .flat_map(|m| export::carried_rules(m, mods).map(move |(kind, other)| (m, kind, other)))
            .map(|(m, kind, other)| {
                let (source, reference) = (versioned_name(m), versioned_name(other));
                let id = rule_id(&source, kind, &reference);
                RuleView { enabled: !c.disabled_rules.contains(&id), id, source, kind, reference }
            })
            .collect();
        out.sort_by_key(|r| (r.source.to_lowercase(), r.reference.to_lowercase()));
        out
    }

    /// Stop building or uploading.
    pub fn cancel_workshop_job(&self) {
        if let Some(job) = &self.snapshot().workshop.job {
            job.cancel.store(true, std::sync::atomic::Ordering::Release);
        }
    }
}
