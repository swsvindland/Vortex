//! Installing downloads as mods with the questions upstream's
//! `InstallManager` asks on the way: replace the mod or add a variant when
//! the archive is already installed (this is also "Reinstall"), and which
//! profiles get a newer version of an installed mod (`userVersionChoice`).
//! Removing mods, optionally with their archives (`ModList.tsx` "Remove").

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use chrono::Utc;
use serde_json::Value;

use crate::engine::{Engine, Level, NoteAction, NoteCommand};
use crate::install::{Cancelled, FomodChoices};
use crate::question::Question;
use crate::state::{DownloadEntry, ModEntry, QueueState};

/// Upstream `REPLACE_ACTION`.
pub const REPLACE_ACTION: &str = "Update all profiles";
/// Upstream `INSTALL_ACTION`.
pub const INSTALL_ACTION: &str = "Update current profile";

/// What an install does to the mods there are.
#[derive(Debug, Clone)]
enum Target {
    /// A new mod, optionally a variant of an installed one.
    New { variant: Option<String> },
    /// Replace `old` in place: same id, rules and enabled state in every profile.
    Replace { old: Box<ModEntry>, keep_choices: bool },
    /// Install next to `old` and take its place in the active profile only.
    Alongside { old: Box<ModEntry> },
}

/// Attributes of a replaced mod that describe the old file (upstream drops
/// these and keeps the rest).
const FILE_ATTRIBUTES: [&str; 3] = ["version", "fileName", "fileVersion"];

/// The installed mod a download is a newer version of (upstream
/// `findPreviousVersionMod`): one whose update check named this file, else
/// another file of the same Nexus mod with the same name.
pub fn previous_version<'a>(mods: impl IntoIterator<Item = &'a ModEntry>, download: &DownloadEntry) -> Option<&'a ModEntry> {
    let n = download.nexus.as_ref()?;
    let mods: Vec<&ModEntry> = mods.into_iter().filter(|m| m.mod_type != "collection").collect();
    let same_mod = |m: &&&ModEntry| m.nexus.as_ref().is_some_and(|o| o.mod_id == n.mod_id && o.domain.eq_ignore_ascii_case(&n.domain));
    mods.iter()
        .filter(same_mod)
        .find(|m| m.attributes.get("newestFileId").and_then(Value::as_u64) == Some(n.file_id) && m.nexus.as_ref().is_some_and(|o| o.file_id != n.file_id))
        .or_else(|| {
            let name = download.name.as_deref()?;
            mods.iter()
                .filter(same_mod)
                .find(|m| m.nexus.as_ref().is_some_and(|o| o.file_id != n.file_id) && m.name.eq_ignore_ascii_case(name))
        })
        .copied()
}

/// The FOMOD choices a mod was installed with.
pub fn recorded_choices(m: &ModEntry) -> Option<FomodChoices> {
    m.attributes
        .get("installerChoices")
        .and_then(|v| serde_json::from_value::<FomodChoices>(v.clone()).ok())
        .filter(|c| !c.options.is_empty())
        .or_else(|| m.installer_choices.clone())
}

impl Engine {
    fn finished_download(&self, id: &str) -> Result<DownloadEntry> {
        let entry = self.snapshot().downloads.files.get(id).cloned().ok_or_else(|| {
            anyhow!(
                "Vortex attempted to install a mod archive which is no longer available in its internal state - this usually happens if the archive was scheduled to be installed but was removed before the installation was able to start."
            )
        })?;
        if !entry.path.is_file() {
            bail!("The archive {} is missing", entry.path.display());
        }
        Ok(entry)
    }

    /// Install a finished download (upstream `start-install-download`).
    /// When its archive is installed already, asks whether to replace that
    /// mod or add a variant; when it is a newer file of an installed mod,
    /// which profiles to update. Returns the mod's id.
    pub async fn install_download(self: &Arc<Self>, download_id: &str) -> Result<Option<String>> {
        let entry = self.finished_download(download_id)?;
        let (installed, previous) = {
            let s = self.snapshot();
            let installed = s.game_state.mods.values().find(|m| entry.installed_as(m)).cloned();
            let previous = previous_version(s.game_state.mods.values(), &entry).cloned();
            (installed, previous)
        };
        if let Some(old) = installed {
            return self.reinstall_from(entry, old).await;
        }
        if let Some(old) = previous {
            return self.update_from(entry, old).await;
        }
        self.install_as(entry, Target::New { variant: None }, None).await.map(Some)
    }

    /// Install a downloaded newer file of `mod_id` (the "Update" action).
    pub async fn install_mod_update(self: &Arc<Self>, download_id: &str, mod_id: &str) -> Result<Option<String>> {
        let entry = self.finished_download(download_id)?;
        let old = self.snapshot().game_state.mods.get(mod_id).cloned();
        let result = match old {
            Some(old) if entry.installed_as(&old) => self.reinstall_from(entry, old).await,
            Some(old) => self.update_from(entry, old).await,
            None => self.install_as(entry, Target::New { variant: None }, None).await.map(Some),
        };
        // "Remember my choice" lasts for the updates started together.
        let more = self.snapshot().downloads.queue.values().any(|q| {
            matches!(q.then, crate::state::AfterDownload::Update { .. }) && q.state != QueueState::Failed
        });
        if !more {
            *self.remembered_version_choice.lock() = None;
        }
        result
    }

    /// "Reinstall": run the installer again on the mod's archive, offering
    /// the choices it was installed with (upstream `ModList.reinstall`).
    pub async fn reinstall_mod(self: &Arc<Self>, mod_id: &str) -> Result<Option<String>> {
        let (m, entry) = {
            let s = self.snapshot();
            let m = s.game_state.mods.get(mod_id).cloned().ok_or_else(|| anyhow!("unknown mod {mod_id}"))?;
            let entry = s.downloads.archive_of(&m).cloned();
            (m, entry)
        };
        let entry = entry.ok_or_else(|| anyhow!("Failed to reinstall mod: No associated archive."))?;
        self.reinstall_from(entry, m).await
    }

    /// Whether a mod can be reinstalled ("No associated archive." otherwise).
    pub fn can_reinstall(&self, mod_id: &str) -> bool {
        let s = self.snapshot();
        s.game_state.mods.get(mod_id).is_some_and(|m| s.downloads.archive_of(m).is_some())
    }

    /// The archive is installed already: replace that mod, or install a
    /// variant of it (upstream `queryUserReplace`).
    async fn reinstall_from(self: &Arc<Self>, entry: DownloadEntry, old: ModEntry) -> Result<Option<String>> {
        let choices = recorded_choices(&old);
        let mut q = Question::new(
            "Install options",
            format!("\"{}\" is already installed on your system.\n\nWould you like to:", old.name),
            &["Cancel", "Continue"],
        )
        .choice("replace", "Replace the existing mod", Some("This will replace the existing mod on all your profiles."))
        .choice(
            "variant",
            "Install as variant of the existing mod",
            Some(
                "This will allow you to install variants of the same mod and easily switch between them from the version drop-down in the mods table. This can be useful if you want to install the same mod but with different options in different profiles.",
            ),
        );
        if choices.is_some() {
            q = q.checkbox("preset", "Pre-populate installer options from existing mod", true);
        }
        let answer = self.ask(q).await;
        if !answer.is("Continue") {
            bail!(Cancelled);
        }
        let preset = if answer.checked("preset") { choices } else { None };
        if answer.choice.as_deref() == Some("variant") {
            let named = self
                .ask(
                    Question::new(
                        "Install options - Name mod variant",
                        format!("Enter a variant name for \"{}\" to differentiate it from the original", old.name),
                        &["Cancel", "Continue"],
                    )
                    .input("Variant", "2")
                    .require_input("Continue"),
                )
                .await;
            let variant = named.input.as_deref().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
            if !named.is("Continue") || variant.is_none() {
                bail!(Cancelled);
            }
            return self.install_as(entry, Target::New { variant }, preset).await.map(Some);
        }
        let keep_choices = preset.is_some();
        self.install_as(entry, Target::Replace { old: Box::new(old), keep_choices }, preset).await.map(Some)
    }

    /// A newer version of an installed mod: replace it in every profile, or
    /// install it next to it for the active profile (upstream
    /// `userVersionChoice`). With one profile there is nothing to ask.
    async fn update_from(self: &Arc<Self>, entry: DownloadEntry, old: ModEntry) -> Result<Option<String>> {
        let profiles = self.snapshot().game_state.profiles.len();
        let remembered = self.remembered_version_choice.lock().clone();
        let action = match remembered {
            Some(a) => a,
            None if profiles <= 1 && old.mod_type != "collection" => REPLACE_ACTION.to_string(),
            None => {
                let answer = self
                    .ask(
                        Question::new(
                            old.name.clone(),
                            "An older version of this mod is already installed. You can replace the existing one - which will update all profiles - or install this one alongside it. In the latter case both versions will be available and only the active profile will be updated. ",
                            &["Cancel", REPLACE_ACTION, INSTALL_ACTION],
                        )
                        .checkbox("remember", "Remember my choice", false),
                    )
                    .await;
                if answer.checked("remember") && !answer.is("Cancel") {
                    *self.remembered_version_choice.lock() = Some(answer.button.clone());
                }
                answer.button
            }
        };
        let target = match action.as_str() {
            REPLACE_ACTION => Target::Replace { old: Box::new(old), keep_choices: false },
            INSTALL_ACTION => Target::Alongside { old: Box::new(old) },
            _ => bail!(Cancelled),
        };
        self.install_as(entry, target, None).await.map(Some)
    }

    /// What an install of a download does when the archive was the problem:
    /// "Delete" in the "Archive damaged" dialog deletes the download
    /// (upstream `queryContinue`), and a damaged archive is marked and
    /// reported with Delete and "Delete & Redownload" (upstream's
    /// `ArchiveBrokenError` notification). Returns the error to pass on,
    /// a [`Cancelled`] one once reported.
    pub(crate) fn archive_install_failed(self: &Arc<Self>, e: anyhow::Error, entry: Option<&DownloadEntry>) -> anyhow::Error {
        use crate::install::pipeline::{ArchiveBroken, DeleteArchive};
        // (Context types: found by `downcast_ref`, not in `chain()`.)
        if e.downcast_ref::<DeleteArchive>().is_some() {
            if let Some(entry) = entry {
                tracing::info!(archive = %entry.path.display(), "deleting the damaged archive");
                if let Err(err) = self.delete_downloads(std::slice::from_ref(&entry.id)) {
                    self.notify(Level::Error, format!("Failed to remove archive\n{err:#}"));
                }
            }
            return e;
        }
        let Some(entry) = entry.filter(|_| e.downcast_ref::<ArchiveBroken>().is_some()) else { return e };
        tracing::warn!(archive = %entry.path.display(), error = %format!("{e:#}"), "archive is damaged");
        self.mutate_persisted(|s| {
            s.downloads.broken.insert(entry.id.clone(), format!("{e:#}"));
        });
        let mut actions = vec![NoteAction { label: "Delete".into(), command: NoteCommand::DeleteDownload(entry.id.clone()) }];
        let source_known = entry.nexus.is_some() || self.snapshot().downloads.sources.contains_key(&entry.id);
        if source_known {
            actions.push(NoteAction { label: "Delete & Redownload".into(), command: NoteCommand::Redownload(entry.id.clone()) });
        }
        self.notify_with(Level::Error, format!("Installation failed, archive is damaged\n{}", entry.file_name), actions);
        // Reported: the caller has nothing to add.
        anyhow::Error::from(Cancelled).context(format!("{} is damaged", entry.file_name))
    }

    /// Run the installer on a download and add or replace the mod.
    async fn install_as(self: &Arc<Self>, entry: DownloadEntry, target: Target, choices: Option<FomodChoices>) -> Result<String> {
        let game = self.game().ok_or_else(|| anyhow!("no game selected"))?;
        let game_dir = self.game_dir().ok_or_else(|| anyhow!("{} installation not found", game.name()))?;
        let staging = self.paths.staging(game.id());
        std::fs::create_dir_all(&staging)?;
        let base_name = entry
            .name
            .clone()
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| entry.path.file_stem().unwrap_or_default().to_string_lossy().to_string());
        let (folder, mod_name) = {
            let s = self.snapshot();
            match &target {
                Target::New { variant } => {
                    let wanted = match variant {
                        Some(v) => format!("{base_name}+{v}"),
                        None => base_name.clone(),
                    };
                    (crate::state::unique_folder(&s.game_state.mods, &staging, &wanted), base_name.clone())
                }
                Target::Replace { old, .. } => (old.id.clone(), old.name.clone()),
                Target::Alongside { .. } => (crate::state::unique_folder(&s.game_state.mods, &staging, &base_name), base_name.clone()),
            }
        };

        let _permit = self.install_sem.clone().acquire_owned().await?;
        self.set_activity(Some(format!("Installing {mod_name}…")));
        let (g, archive, f, n) = (game.clone(), entry.path.clone(), folder.clone(), mod_name.clone());
        let prompt = self.install_prompt();
        let nexus_mod_id = entry.nexus.as_ref().map(|n| n.mod_id);
        let preset = choices.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            crate::install::pipeline::install(&crate::install::pipeline::InstallRequest {
                archive: &archive,
                game: g.as_ref(),
                game_dir: &game_dir,
                staging_root: &staging,
                folder: &f,
                mod_name: &n,
                choices: preset.as_ref(),
                file_list: None,
                unattended: false,
                prompt: prompt.as_deref(),
                nexus_mod_id,
            })
        })
        .await;
        self.set_activity(None);
        let outcome = outcome?.map_err(|e| match crate::install::NotForThisGame::reason(&e) {
            Some(why) => {
                self.notify(Level::Warning, format!("{mod_name} was not installed\n{why}"));
                // Reported: the caller has nothing to add.
                anyhow::Error::from(Cancelled).context(format!("{mod_name}: {why}"))
            }
            None => self.archive_install_failed(e, Some(&entry)),
        })?;
        if let Some(what) = outcome.attributes.get(crate::install::PARTLY_USABLE).and_then(|v| v.as_str()) {
            self.notify(Level::Warning, format!("{mod_name}\n{what}"));
        }

        let fresh = ModEntry {
            id: folder.clone(),
            name: mod_name.clone(),
            version: entry.version.clone(),
            mod_type: outcome.mod_type.clone(),
            enabled: true,
            installed_at: Utc::now(),
            archive_name: Some(entry.file_name.clone()),
            archive_md5: entry.md5.clone(),
            archive_size: Some(entry.size),
            nexus: entry.nexus.clone(),
            collection: None,
            tag: None,
            author: None,
            category: None,
            installer: outcome.installer.clone(),
            installer_choices: None,
            patches: None,
            file_list_hash: None,
            file_overrides: Vec::new(),
            rules: Vec::new(),
            attributes: outcome.attributes.clone(),
        };
        let (verb, entry_mod) = match &target {
            Target::New { variant } => {
                let mut m = fresh;
                if let Some(v) = variant {
                    m.attributes.insert("variant".into(), Value::String(v.clone()));
                }
                ("Installed", m)
            }
            Target::Replace { old, keep_choices } => {
                let same_file = entry.installed_as(old)
                    || old.nexus.as_ref().zip(entry.nexus.as_ref()).is_some_and(|(a, b)| a.file_id == b.file_id);
                let mut attributes = old.attributes.clone();
                for k in FILE_ATTRIBUTES {
                    attributes.remove(k);
                }
                if !keep_choices {
                    attributes.remove("installerChoices");
                }
                attributes.extend(outcome.attributes.clone());
                let m = ModEntry {
                    version: fresh.version.clone().or_else(|| old.version.clone().filter(|_| same_file)),
                    enabled: old.enabled,
                    nexus: fresh.nexus.clone().or_else(|| old.nexus.clone()),
                    collection: old.collection.clone(),
                    tag: old.tag.clone(),
                    author: old.author.clone(),
                    category: old.category.clone(),
                    installer_choices: old.installer_choices.clone().filter(|_| same_file),
                    patches: old.patches.clone(),
                    file_list_hash: old.file_list_hash.clone(),
                    file_overrides: old.file_overrides.clone(),
                    rules: old.rules.clone(),
                    attributes,
                    ..fresh
                };
                (if same_file { "Reinstalled" } else { "Updated" }, m)
            }
            Target::Alongside { old } => {
                let m = ModEntry {
                    enabled: old.enabled,
                    rules: old.rules.clone(),
                    file_overrides: old.file_overrides.clone(),
                    author: old.author.clone(),
                    category: old.category.clone(),
                    ..fresh
                };
                ("Updated", m)
            }
        };
        let old_alongside = match &target {
            Target::Alongside { old } => Some(old.id.clone()),
            _ => None,
        };
        self.mutate_persisted(|s| {
            s.downloads.broken.remove(&entry.id);
            if let Some(old) = &old_alongside
                && let Some(m) = s.game_state.mods.get_mut(old)
            {
                m.enabled = false;
            }
            s.game_state.mods.insert(folder.clone(), entry_mod);
            s.needs_deploy = true;
        });
        self.deploy_now().await?;
        self.notify(Level::Success, format!("{verb} {mod_name}"));
        Ok(folder)
    }

    // ----- removing mods ------------------------------------------------------

    /// Remove mods from every profile and delete their staged files, and/or
    /// delete the archives they came from.
    pub async fn remove_mods(self: &Arc<Self>, ids: &[String], remove_mod: bool, delete_archive: bool) -> Result<()> {
        let game = self.game().ok_or_else(|| anyhow!("no game"))?;
        let archives: Vec<String> = if delete_archive {
            let s = self.snapshot();
            ids.iter()
                .filter_map(|id| match s.game_state.mods.get(id) {
                    Some(m) => s.downloads.archive_of(m).map(|d| d.id.clone()),
                    // An archive that isn't installed.
                    None => s.downloads.files.contains_key(id).then(|| id.clone()),
                })
                .collect()
        } else {
            Vec::new()
        };
        if remove_mod {
            let removed: Vec<String> = self.mutate_persisted(|s| {
                let mut removed = Vec::new();
                for id in ids {
                    if s.game_state.mods.remove(id).is_some() {
                        s.game_state.forget_mod(id);
                        removed.push(id.clone());
                    }
                }
                removed
            });
            if !removed.is_empty() {
                // Undeploy their files first, then delete the staging folders.
                self.deploy_now().await?;
                let staging = self.paths.staging(game.id());
                let folders: Vec<PathBuf> = removed.iter().map(|id| staging.join(id)).collect();
                tokio::task::spawn_blocking(move || {
                    let mut failed = Vec::new();
                    for f in folders {
                        if let Err(e) = crate::fsops::remove_tree(&f) {
                            failed.push(format!("{}: {e}", f.display()));
                        }
                    }
                    if failed.is_empty() { Ok(()) } else { Err(anyhow!("Some mod folders could not be deleted:\n{}", failed.join("\n"))) }
                })
                .await??;
            }
        }
        if !archives.is_empty() {
            self.delete_downloads(&archives)?;
        }
        Ok(())
    }

    /// Ask (upstream "Confirm removal"), then remove.
    pub fn confirm_remove_mods(self: &Arc<Self>, ids: Vec<String>) {
        let this = self.clone();
        self.spawn(async move {
            let (names, archives_only) = {
                let s = this.snapshot();
                let names: Vec<String> = ids
                    .iter()
                    .filter_map(|id| match s.game_state.mods.get(id) {
                        Some(m) => Some(m.name.clone()),
                        None => s.downloads.files.get(id).map(|d| format!("{} (Archive only)", d.file_name)),
                    })
                    .collect();
                (names, ids.iter().all(|id| !s.game_state.mods.contains_key(id)))
            };
            if names.is_empty() {
                return Ok(());
            }
            let text = if ids.len() == 1 {
                "Do you really want to remove this mod from all profiles?"
            } else {
                "Do you really want to remove these mods from all profiles?"
            };
            let q = Question::new("Confirm removal", text, &["Cancel", "Remove"]).message(names);
            let q = if archives_only {
                q.checkbox("archive", "Delete Archive", true)
            } else {
                q.checkbox("mod", "Remove Mod", true).checkbox("archive", "Delete Archive", false)
            };
            let answer = this.ask(q).await;
            if answer.is("Remove") {
                this.remove_mods(&ids, answer.checked("mod"), answer.checked("archive")).await?;
            }
            Ok(())
        });
    }
}

#[cfg(test)]
mod tests;
