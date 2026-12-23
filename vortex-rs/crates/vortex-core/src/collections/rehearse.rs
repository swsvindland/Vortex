//! `vortex-cli rehearse`: try a collection's installs without touching the game.
//!
//! Downloads the collection's mods into the game's download folder (as an
//! install would, so a real install later reuses them), then runs every mod's
//! installer into a scratch folder, phase by phase, and reports what each one
//! did. Nothing is deployed and no state but the download index changes. FOMOD
//! file conditions see a stand-in game folder holding empty copies of the base
//! game's files and of the files of the mods from earlier phases, as a real
//! install sees the earlier phases' deployed mods.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};
use chrono::Utc;
use serde::Serialize;

use super::types::{CollectionJson, CollectionMod, SourceType, UpdatePolicy};
use crate::engine::Engine;
use crate::games::GameSupport;
use crate::install::pipeline::{InstallRequest, install};
use crate::nexus::nxm::parse_collection_reference;
use crate::state::{DownloadEntry, DownloadIndex, DownloadOrigin, NexusRef};

#[derive(Debug, Clone)]
pub struct RehearseOptions {
    pub include_optional: bool,
    /// Download archives that aren't on disk yet (else they are reported missing).
    pub download: bool,
    /// Run the installers (else only download).
    pub install: bool,
    /// Scratch folder: stand-in game folder, install output, the report.
    pub work: PathBuf,
    /// Only the first n members (testing the rehearsal itself).
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct MemberResult {
    pub index: usize,
    pub name: String,
    pub phase: u32,
    pub optional: bool,
    pub source: String,
    /// installed, not usable (by this copy of the game), failed, manual,
    /// missing, download failed, bundled missing
    pub status: String,
    pub archive: Option<String>,
    pub installer: String,
    pub mod_type: String,
    pub files: usize,
    pub bytes: u64,
    pub plugins: Vec<String>,
    pub warnings: Vec<String>,
    pub error: Option<String>,
    /// A FOMOD without recorded choices: a real install shows the dialog.
    pub would_ask: bool,
    pub seconds: f64,
}

#[derive(Debug, Serialize, Default)]
pub struct Rehearsal {
    pub collection: String,
    pub revision: u32,
    pub members: Vec<MemberResult>,
    pub downloaded: usize,
    pub downloaded_bytes: u64,
    pub reused: usize,
    /// Files more than one mod provides (deploy conflicts, decided by rules).
    pub conflicting_files: usize,
    pub total_files: usize,
    pub total_bytes: u64,
    pub plugin_count: usize,
    pub seconds: f64,
}

impl Rehearsal {
    pub fn count(&self, status: &str) -> usize {
        self.members.iter().filter(|m| m.status == status).count()
    }
}

impl std::fmt::Display for Rehearsal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(f, "{} revision {} ({:.0} s)", self.collection, self.revision, self.seconds)?;
        writeln!(
            f,
            "  {} members: {} installed, {} not usable, {} failed, {} manual, {} missing, {} download failed",
            self.members.len(),
            self.count("installed"),
            self.count("not usable"),
            self.count("failed"),
            self.count("manual"),
            self.count("missing"),
            self.count("download failed")
        )?;
        writeln!(
            f,
            "  downloads: {} new ({:.1} GB), {} already here",
            self.downloaded,
            self.downloaded_bytes as f64 / 1e9,
            self.reused
        )?;
        writeln!(
            f,
            "  installed output: {} files, {:.1} GB, {} plugins, {} files provided by more than one mod",
            self.total_files,
            self.total_bytes as f64 / 1e9,
            self.plugin_count,
            self.conflicting_files
        )?;
        let mut by_installer: BTreeMap<&str, usize> = BTreeMap::new();
        for m in self.members.iter().filter(|m| m.status == "installed") {
            *by_installer.entry(m.installer.as_str()).or_default() += 1;
        }
        writeln!(
            f,
            "  installers: {}",
            by_installer.iter().map(|(k, n)| format!("{k} {n}")).collect::<Vec<_>>().join(", ")
        )?;
        let ask: Vec<&str> = self.members.iter().filter(|m| m.would_ask).map(|m| m.name.as_str()).collect();
        if !ask.is_empty() {
            writeln!(f, "  would show the FOMOD dialog ({}): {}", ask.len(), ask.join(", "))?;
        }
        let slow: Vec<String> = {
            let mut v: Vec<&MemberResult> = self.members.iter().filter(|m| m.seconds > 0.0).collect();
            v.sort_by(|a, b| b.seconds.total_cmp(&a.seconds));
            v.iter().take(5).map(|m| format!("{} {:.0}s", m.name, m.seconds)).collect()
        };
        if !slow.is_empty() {
            writeln!(f, "  slowest installs: {}", slow.join(", "))?;
        }
        for m in self.members.iter().filter(|m| !matches!(m.status.as_str(), "installed" | "skipped")) {
            writeln!(f, "  [{}] {} (phase {}): {}", m.status, m.name, m.phase, m.error.clone().unwrap_or_default())?;
        }
        let warned: Vec<&MemberResult> = self.members.iter().filter(|m| !m.warnings.is_empty()).collect();
        if !warned.is_empty() {
            writeln!(f, "  {} installs had warnings:", warned.len())?;
            for m in warned.iter().take(40) {
                writeln!(f, "    {}: {}", m.name, m.warnings.iter().take(2).cloned().collect::<Vec<_>>().join(" | "))?;
            }
        }
        Ok(())
    }
}

/// Where a member's archive comes from.
#[derive(Debug, Clone)]
enum Source {
    Archive(PathBuf),
    Bundled(PathBuf),
}

/// The game's download index: the live one for the managed game, else the
/// file, saved as downloads finish.
struct Index {
    managed: bool,
    game_id: String,
    disk: parking_lot::Mutex<DownloadIndex>,
}

impl Index {
    fn find(&self, engine: &Engine, spec: &CollectionMod) -> Option<(PathBuf, Option<String>, u64)> {
        let pick = |idx: &DownloadIndex| {
            spec.source
                .md5
                .as_deref()
                .and_then(|m| idx.by_md5(m))
                .or_else(|| spec.nexus_ids().and_then(|(m, f)| idx.by_nexus(m, f)))
                .map(|d| (d.path.clone(), d.md5.clone(), d.size))
        };
        if self.managed { pick(&engine.snapshot().downloads) } else { pick(&self.disk.lock()) }
    }
    fn add(&self, engine: &Engine, entry: DownloadEntry) {
        if self.managed {
            engine.mutate_persisted(|s| {
                s.downloads.files.insert(entry.id.clone(), entry);
            });
        } else {
            let mut idx = self.disk.lock();
            idx.files.insert(entry.id.clone(), entry);
            if let Err(e) = idx.save(&engine.paths, &self.game_id) {
                tracing::error!(error = %e, "saving the download index");
            }
        }
    }
}

impl Engine {
    /// Rehearse installing a collection (see the module docs). `log` gets a
    /// line per member as it is done.
    pub async fn rehearse_collection(
        self: &Arc<Self>,
        input: &str,
        opts: RehearseOptions,
        log: Arc<dyn Fn(String) + Send + Sync>,
    ) -> Result<Rehearsal> {
        let started = Instant::now();
        let (domain, slug, revision) = parse_collection_reference(input)?;
        let game: Arc<dyn GameSupport> = crate::games::by_nexus_domain(&domain)
            .ok_or_else(|| anyhow!("This collection is for \"{domain}\", a game Vortex RS doesn't support yet"))?;
        if !self.nexus.has_api_key() {
            bail!("Log in to Nexus Mods first, collection downloads need it");
        }
        let premium = self.snapshot().user.as_ref().is_some_and(|u| u.is_premium) || self.validate_premium().await;
        let (meta, folder, _) = self.fetch_collection(game.id(), &slug, revision).await?;
        let manifest = folder.join("collection.json");
        let collection: CollectionJson =
            serde_json::from_slice(&fs::read(&manifest).with_context(|| format!("reading {}", manifest.display()))?)
                .context("parsing collection.json")?;

        let managed = self.snapshot().game.as_ref().is_some_and(|g| g.id == game.id());
        let index = Arc::new(Index {
            managed,
            game_id: game.id().to_string(),
            disk: parking_lot::Mutex::new(if managed { DownloadIndex::default() } else { DownloadIndex::load(&self.paths, game.id()) }),
        });

        let mut members: Vec<(usize, CollectionMod)> = collection
            .mods
            .iter()
            .cloned()
            .enumerate()
            .filter(|(_, m)| opts.include_optional || !m.optional)
            .collect();
        if let Some(n) = opts.limit {
            members.truncate(n);
        }
        let mut results: Vec<MemberResult> = members
            .iter()
            .map(|(i, m)| MemberResult {
                index: *i,
                name: m.name.clone(),
                phase: m.phase(),
                optional: m.optional,
                source: format!("{:?}", m.source.kind).to_lowercase(),
                ..Default::default()
            })
            .collect();

        // 1. Archives: ours, Vortex's, or download them.
        let vortex_files = {
            let engine = self.clone();
            let id = game.id().to_string();
            tokio::task::spawn_blocking(move || engine.vortex_download_files(&id)).await?
        };
        let mut sources: Vec<Option<Source>> = vec![None; members.len()];
        let mut to_download = Vec::new();
        let mut reused = 0;
        for (k, (_, spec)) in members.iter().enumerate() {
            match spec.source.kind {
                SourceType::Bundle => {
                    let expr = spec.source.file_expression.clone().unwrap_or_default();
                    let dir = folder.join("bundled").join(&expr);
                    if dir.exists() {
                        sources[k] = Some(Source::Bundled(dir));
                    } else {
                        results[k].status = "bundled missing".into();
                        results[k].error = Some(format!("bundled folder \"{expr}\" missing"));
                    }
                }
                SourceType::Browse | SourceType::Manual => {
                    results[k].status = "manual".into();
                    results[k].error = spec.source.url.clone().or(spec.source.instructions.clone());
                }
                _ => {
                    if let Some((path, _, _)) = index.find(self, spec) {
                        sources[k] = Some(Source::Archive(path));
                        reused += 1;
                        continue;
                    }
                    let vortex = spec.source.md5.as_deref().and_then(|md5| {
                        let size = spec.source.file_size?;
                        vortex_files.iter().filter(|(_, s)| *s == size).find_map(|(p, _)| {
                            self.cached_md5(p).ok().filter(|h| h.eq_ignore_ascii_case(md5)).map(|_| p.clone())
                        })
                    });
                    if let Some(p) = vortex {
                        sources[k] = Some(Source::Archive(p));
                        reused += 1;
                    } else if opts.download {
                        to_download.push(k);
                    } else {
                        results[k].status = "missing".into();
                    }
                }
            }
        }
        log(format!(
            "{}: {} members, {} archives here, {} to download",
            collection.info.name,
            members.len(),
            reused,
            to_download.len()
        ));
        let downloaded = Arc::new(AtomicUsize::new(0));
        let downloaded_bytes = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let total = to_download.len();
        let mut tasks = tokio::task::JoinSet::new();
        for k in to_download {
            let engine = self.clone();
            let spec = members[k].1.clone();
            let domain = domain.clone();
            let index = index.clone();
            let game_id = game.id().to_string();
            let log = log.clone();
            let downloaded = downloaded.clone();
            let downloaded_bytes = downloaded_bytes.clone();
            tasks.spawn(async move {
                let r = download(&engine, &spec, &domain, &game_id, premium, &index).await;
                if let Ok((_, size)) = &r {
                    let n = downloaded.fetch_add(1, Ordering::Relaxed) + 1;
                    downloaded_bytes.fetch_add(*size, Ordering::Relaxed);
                    log(format!("downloaded {n}/{total}: {} ({:.1} MB)", spec.name, *size as f64 / 1e6));
                } else if let Err(e) = &r {
                    log(format!("download failed: {}: {e:#}", spec.name));
                }
                (k, r)
            });
        }
        while let Some(joined) = tasks.join_next().await {
            let (k, r) = joined?;
            match r {
                Ok((path, _)) => sources[k] = Some(Source::Archive(path)),
                Err(e) => {
                    results[k].status = "download failed".into();
                    results[k].error = Some(format!("{e:#}"));
                }
            }
        }
        self.flush();

        let mut report = Rehearsal {
            collection: meta.name.clone(),
            revision: meta.revision,
            downloaded: downloaded.load(Ordering::Relaxed),
            downloaded_bytes: downloaded_bytes.load(Ordering::Relaxed),
            reused,
            ..Default::default()
        };

        // 2. Installs, phase by phase, into scratch folders.
        if opts.install {
            let stand_in = opts.work.join("game");
            let staging = opts.work.join("staging");
            let _ = fs::remove_dir_all(&stand_in);
            let _ = fs::remove_dir_all(&staging);
            fs::create_dir_all(&staging)?;
            seed_stand_in(game.as_ref(), &stand_in, self.game_dir_for(game.id()).as_deref())?;
            let mut provided: HashMap<String, u32> = HashMap::new();
            let phases: std::collections::BTreeSet<u32> = members.iter().map(|(_, m)| m.phase()).collect();
            let parallel = self.snapshot().settings.max_parallel_installs.max(1);
            for phase in phases {
                let ks: Vec<usize> =
                    (0..members.len()).filter(|&k| members[k].1.phase() == phase && sources[k].is_some()).collect();
                log(format!("phase {phase}: installing {} mods", ks.len()));
                let jobs: Vec<(usize, CollectionMod, Source)> =
                    ks.iter().map(|&k| (k, members[k].1.clone(), sources[k].clone().unwrap())).collect();
                let game2 = game.clone();
                let stand_in2 = stand_in.clone();
                let staging2 = staging.clone();
                let folder2 = folder.clone();
                let log2 = log.clone();
                let done: Vec<(usize, MemberResult, Vec<String>)> = tokio::task::spawn_blocking(move || {
                    use rayon::prelude::*;
                    let pool = rayon::ThreadPoolBuilder::new().num_threads(parallel).build().expect("thread pool");
                    pool.install(|| {
                        jobs.par_iter()
                            .map(|(k, spec, source)| {
                                let (r, files) = rehearse_one(game2.as_ref(), &stand_in2, &staging2, &folder2, *k, spec, source);
                                log2(format!(
                                    "[{}] {} ({} files, {}{})",
                                    r.status,
                                    spec.name,
                                    r.files,
                                    r.installer,
                                    r.error.as_ref().map(|e| format!(": {e}")).unwrap_or_default()
                                ));
                                (*k, r, files)
                            })
                            .collect()
                    })
                })
                .await?;
                // What the next phases' FOMODs see as installed.
                for (k, r, files) in done {
                    let target = crate::games::mod_type_target(game.as_ref(), &r.mod_type, &stand_in);
                    for f in &files {
                        *provided.entry(format!("{}|{}", target.display(), f.to_lowercase())).or_default() += 1;
                        let p = target.join(f);
                        if let Some(parent) = p.parent() {
                            let _ = fs::create_dir_all(parent);
                        }
                        let _ = fs::File::create(&p);
                    }
                    let keep_index = results[k].index;
                    let keep_source = results[k].source.clone();
                    results[k] = MemberResult { index: keep_index, source: keep_source, ..r };
                }
            }
            report.conflicting_files = provided.values().filter(|&&n| n > 1).count();
            let _ = fs::remove_dir_all(&staging);
        }
        for r in results.iter_mut() {
            if r.status.is_empty() {
                r.status = if opts.install { "not installed".into() } else { "downloaded".into() };
            }
        }
        report.total_files = results.iter().map(|r| r.files).sum();
        report.total_bytes = results.iter().map(|r| r.bytes).sum();
        report.plugin_count = results.iter().map(|r| r.plugins.len()).sum();
        report.members = results;
        report.seconds = started.elapsed().as_secs_f64();
        fs::create_dir_all(&opts.work)?;
        crate::fsops::write_json_atomic(&opts.work.join("rehearsal.json"), &report)?;
        Ok(report)
    }

    /// Premium, asking Nexus when the login hasn't been validated yet.
    async fn validate_premium(&self) -> bool {
        self.nexus.validate().await.map(|u| u.is_premium).unwrap_or(false)
    }

    /// Where a game was found (or set), managed or not.
    fn game_dir_for(&self, id: &str) -> Option<PathBuf> {
        self.locate_game(id).dir
    }
}

/// Empty stand-ins for the base game's files in the folders FOMOD conditions
/// look at (the game folder and `Data`). Only names are read from the real
/// game folder.
fn seed_stand_in(game: &dyn GameSupport, stand_in: &Path, real: Option<&Path>) -> Result<()> {
    fs::create_dir_all(stand_in.join(game.mod_path()))?;
    let Some(real) = real else { return Ok(()) };
    // Its program tells which copy it is (`GameSupport::port`).
    if let Ok(program) = game.executable_in(real).strip_prefix(real)
        && real.join(program).is_file()
    {
        let program = stand_in.join(program);
        fs::create_dir_all(program.parent().unwrap_or(stand_in))?;
        fs::File::create(program)?;
    }
    for dir in [PathBuf::new(), PathBuf::from(game.mod_path())] {
        let Ok(entries) = fs::read_dir(real.join(&dir)) else { continue };
        for e in entries.flatten() {
            if e.file_type().is_ok_and(|t| t.is_file()) {
                let _ = fs::File::create(stand_in.join(&dir).join(e.file_name()));
            }
        }
    }
    Ok(())
}

/// Install one member into `staging/<k>`, measure it, delete it.
fn rehearse_one(
    game: &dyn GameSupport,
    stand_in: &Path,
    staging: &Path,
    collection_folder: &Path,
    k: usize,
    spec: &CollectionMod,
    source: &Source,
) -> (MemberResult, Vec<String>) {
    let started = Instant::now();
    let mut r = MemberResult {
        name: spec.name.clone(),
        phase: spec.phase(),
        optional: spec.optional,
        ..Default::default()
    };
    let archive = match source {
        Source::Archive(p) | Source::Bundled(p) => p.clone(),
    };
    r.archive = archive.file_name().map(|n| n.to_string_lossy().to_string());
    let folder = format!("m{k}");
    let req = InstallRequest {
        archive: &archive,
        game,
        game_dir: stand_in,
        staging_root: staging,
        folder: &folder,
        mod_name: &spec.name,
        choices: spec.choices.as_ref(),
        file_list: spec.hashes.as_deref(),
        unattended: true,
        prompt: None,
        nexus_mod_id: spec.nexus_ids().map(|(m, _)| m),
    };
    let mut files = Vec::new();
    match install(&req) {
        Ok(mut outcome) => {
            let dir = staging.join(&folder);
            if let Some(patches) = spec.patches.as_ref().filter(|p| !p.is_empty()) {
                let patch_dir = collection_folder.join("patches").join(&spec.name);
                match super::install::apply_patches(&dir, &patch_dir, patches) {
                    Ok(warnings) => outcome.warnings.extend(warnings),
                    Err(e) => outcome.warnings.push(format!("{e:#}")),
                }
            }
            r.status = "installed".into();
            r.installer = outcome.installer.clone();
            r.mod_type = spec
                .details
                .as_ref()
                .and_then(|d| d.kind.clone())
                .filter(|t| !t.is_empty() && outcome.mod_type.is_empty())
                .unwrap_or(outcome.mod_type.clone());
            r.warnings = outcome.warnings.clone();
            r.warnings.extend(outcome.attributes.get(crate::install::PARTLY_USABLE).and_then(|v| v.as_str()).map(String::from));
            r.would_ask = spec.choices.is_none() && outcome.installer.to_lowercase().contains("fomod");
            for entry in walkdir::WalkDir::new(&dir).into_iter().flatten() {
                if entry.file_type().is_file() {
                    r.bytes += entry.metadata().map(|m| m.len()).unwrap_or(0);
                    if let Ok(rel) = entry.path().strip_prefix(&dir) {
                        let rel = rel.to_string_lossy().replace('\\', "/");
                        let lower = rel.to_lowercase();
                        if !rel.contains('/') && [".esp", ".esm", ".esl"].iter().any(|x| lower.ends_with(x)) {
                            r.plugins.push(rel.clone());
                        }
                        files.push(rel);
                    }
                }
            }
            r.files = files.len();
            let _ = fs::remove_dir_all(&dir);
        }
        Err(e) => {
            let unusable = crate::install::NotForThisGame::reason(&e).is_some();
            r.status = if unusable { "not usable" } else { "failed" }.into();
            r.error = Some(format!("{e:#}"));
        }
    }
    let _ = fs::remove_dir_all(staging.join(format!("{folder}.extract")));
    let _ = fs::remove_dir_all(staging.join(format!("{folder}.installing")));
    r.seconds = started.elapsed().as_secs_f64();
    (r, files)
}

/// Download one member's archive into the game's download folder and record it.
async fn download(
    engine: &Arc<Engine>,
    spec: &CollectionMod,
    domain: &str,
    game_id: &str,
    premium: bool,
    index: &Index,
) -> Result<(PathBuf, u64)> {
    let name = spec.source.logical_filename.clone().unwrap_or_else(|| spec.name.clone());
    // One of the parallel download slots, for the link request and the transfer.
    let _permit = engine.dl_sem.clone().acquire_owned().await?;
    let (urls, nexus) = if spec.source.kind == SourceType::Direct {
        (vec![spec.source.url.clone().ok_or_else(|| anyhow!("direct download without a URL"))?], None)
    } else {
        if !premium {
            bail!("free accounts download by hand on the website: not rehearsed");
        }
        let (mod_id, file_id) = spec.nexus_ids().ok_or_else(|| anyhow!("no Nexus mod/file id"))?;
        let mut fid = file_id;
        if spec.source.update_policy == UpdatePolicy::Latest {
            if let Ok(files) = engine.nexus.mod_files(domain, mod_id).await {
                for _ in 0..64 {
                    match files.file_updates.iter().filter(|u| u.old_file_id == fid).max_by_key(|u| u.uploaded_timestamp.unwrap_or(0)) {
                        Some(u) if u.new_file_id != fid => fid = u.new_file_id,
                        _ => break,
                    }
                }
            }
        }
        let links = match engine.nexus.download_links(domain, mod_id, fid, None).await {
            Ok(l) => l,
            Err(e) if spec.source.update_policy == UpdatePolicy::Prefer => {
                let files = engine.nexus.mod_files(domain, mod_id).await?;
                let newer = files
                    .file_updates
                    .iter()
                    .filter(|u| u.old_file_id == fid)
                    .max_by_key(|u| u.uploaded_timestamp.unwrap_or(0))
                    .map(|u| u.new_file_id)
                    .ok_or(e)?;
                fid = newer;
                engine.nexus.download_links(domain, mod_id, fid, None).await?
            }
            Err(e) => return Err(e),
        };
        (links.into_iter().map(|l| l.uri).collect(), Some(NexusRef { domain: domain.to_string(), mod_id, file_id: fid }))
    };
    let (dl_id, progress) = engine.register_active_download(&name, None);
    let dest = engine.paths.downloads(game_id);
    let finished = match engine.downloader.download(&urls, &dest, Some(&name), progress).await {
        Ok(f) => f,
        Err(e) => {
            engine.finish_active_download(&dl_id, None);
            return Err(e);
        }
    };
    engine.finish_active_download(&dl_id, None);
    let path = finished.path.clone();
    let md5 = tokio::task::spawn_blocking(move || crate::archive::md5_file(&path)).await??;
    index.add(
        engine,
        DownloadEntry {
            id: dl_id,
            file_name: finished.path.file_name().unwrap_or_default().to_string_lossy().to_string(),
            path: finished.path.clone(),
            size: finished.size,
            md5: Some(md5),
            nexus,
            origin: DownloadOrigin::Own,
            finished_at: Utc::now(),
            name: Some(name),
            version: spec.version.clone(),
        },
    );
    Ok((finished.path, finished.size))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A rehearsal for the Mac version tells what it can't use, as the real
    /// install does.
    #[test]
    fn the_stand_in_is_the_same_copy_of_the_game() {
        let tmp = tempfile::tempdir().unwrap();
        let program = "Cyberpunk2077.app/Contents/MacOS/Cyberpunk2077";
        let (real, stand_in) = (tmp.path().join("real"), tmp.path().join("stand-in"));
        fs::create_dir_all(real.join(program).parent().unwrap()).unwrap();
        fs::write(real.join(program), "program").unwrap();
        let game = crate::games::cyberpunk2077::Cyberpunk2077;
        seed_stand_in(&game, &stand_in, Some(&real)).unwrap();
        assert!(game.port(&stand_in).is_some());
        assert_eq!(fs::metadata(stand_in.join(program)).unwrap().len(), 0, "only the name");
    }
}
