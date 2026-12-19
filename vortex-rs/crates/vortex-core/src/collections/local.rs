//! Installing a collection from an unpacked collection folder, without Nexus
//! Mods (`vortex-cli install-local`). Vortex RS only: it lets a big
//! collection be installed again offline, e.g. into a test copy of a game,
//! once its archives are in the download folder. Nothing is downloaded and
//! the collection is not looked up on the site; members whose archive is
//! missing end up as manual downloads.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use anyhow::{Context, Result, anyhow};

use super::install::CollectionMeta;
use super::types::CollectionJson;
use crate::engine::{CollectionInstall, Engine, InstallStage};
use crate::profiles::ProfileTarget;

/// `collection-<slug>-rev<n>`, the folder name a collection is unpacked to.
fn slug_and_revision(folder: &Path) -> (String, u32) {
    let name = folder.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    name.strip_prefix("collection-")
        .and_then(|rest| rest.rsplit_once("-rev"))
        .and_then(|(slug, rev)| Some((slug.to_string(), rev.parse().ok()?)))
        .unwrap_or_else(|| ("local".to_string(), 0))
}

fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    for entry in walkdir::WalkDir::new(from) {
        let entry = entry?;
        let rel = entry.path().strip_prefix(from)?;
        let dest = to.join(rel);
        if entry.file_type().is_dir() {
            fs::create_dir_all(&dest)?;
        } else {
            fs::copy(entry.path(), &dest).with_context(|| format!("copying {}", entry.path().display()))?;
        }
    }
    Ok(())
}

impl Engine {
    /// Install the collection unpacked in `folder` (it holds `collection.json`)
    /// into the profile `target` picks, as a normal install does after its
    /// download step.
    pub async fn install_collection_from_folder(
        self: &Arc<Self>,
        folder: PathBuf,
        include_optional: bool,
        target: ProfileTarget,
    ) -> Result<()> {
        let game = self.game().ok_or_else(|| anyhow!("no game selected"))?;
        let game_dir = self
            .game_dir()
            .ok_or_else(|| anyhow!("{} installation not found; set its folder in Settings", game.name()))?;
        let bytes = fs::read(folder.join("collection.json")).context("reading collection.json")?;
        let collection: CollectionJson = serde_json::from_slice(&bytes).context("parsing collection.json")?;
        let recommends_new = serde_json::from_slice::<serde_json::Value>(&bytes)
            .ok()
            .and_then(|v| v.pointer("/collectionConfig/recommendNewProfile").and_then(serde_json::Value::as_bool))
            .unwrap_or(false);
        let (slug, revision) = slug_and_revision(&folder);

        // The collection's own folder (patches, INI tweaks) lives in staging.
        let folder_name = format!("collection-{slug}-rev{revision}");
        let staged = self.paths.staging(game.id()).join(&folder_name);
        if !staged.join("collection.json").is_file() {
            let (from, to) = (folder.clone(), staged.clone());
            tokio::task::spawn_blocking(move || copy_tree(&from, &to)).await??;
        }

        let cancel = Arc::new(AtomicBool::new(false));
        let name = collection.info.name.clone();
        self.mutate(|s| {
            s.installs.retain(|i| i.slug != slug);
            let mut v = CollectionInstall::new(&slug, revision, cancel.clone());
            v.name = name.clone();
            v.author = collection.info.author.clone();
            v.recommend_new_profile = recommends_new;
            s.installs.push(v);
        });
        self.profile_for_collection(&slug, &name, target, recommends_new).await?;
        let profile = self.snapshot().game_state.active_profile.clone();
        let started = Instant::now();
        self.mutate(|s| {
            if let Some(v) = s.installs.iter_mut().find(|i| i.slug == slug) {
                v.stage = InstallStage::Resolving;
                v.profile = Some(profile.clone());
            }
        });
        let meta = CollectionMeta {
            slug: slug.clone(),
            revision,
            name,
            author: collection.info.author.clone(),
            summary: None,
            tile_image: None,
        };
        let domain = game.nexus_domain().to_string();
        let result = self
            .install_from_folder(game, game_dir, domain, meta, staged, folder_name, include_optional, cancel, false, profile)
            .await;
        self.mutate(|s| {
            if let Some(v) = s.installs.iter_mut().find(|i| i.slug == slug) {
                v.elapsed = Some(started.elapsed());
                v.current_phase = None;
                match &result {
                    Ok(()) => v.stage = InstallStage::Done,
                    Err(e) => {
                        v.stage = InstallStage::Failed;
                        v.error = Some(format!("{e:#}"));
                    }
                }
            }
        });
        self.flush();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_names() {
        assert_eq!(slug_and_revision(Path::new("x/collection-qdurkx-rev120")), ("qdurkx".to_string(), 120));
        assert_eq!(slug_and_revision(Path::new("x/collection-a-rev-b-rev3")), ("a-rev-b".to_string(), 3));
        assert_eq!(slug_and_revision(Path::new("x/whatever")), ("local".to_string(), 0));
    }
}
