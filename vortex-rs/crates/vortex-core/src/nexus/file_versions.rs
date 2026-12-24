//! Nexus Mods API v3's batch calls about mod file versions
//! (`@vortex/nexus-api-v3` `getModFileVersionDependencyCandidatesBatch`,
//! `getModFileVersionsBatch`, `getModsBatch`): which files a file needs, and
//! what they are. Ids are text: a game's number and the file's or mod's own
//! number put together ([`composite`]).

use anyhow::Result;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::NexusClient;
use super::community::id_string;

/// How many ids one request takes, and the page size (the endpoints' limits).
const MAX_SOURCES: usize = 5000;
const MAX_IDS: usize = 2000;
const PAGE_SIZE: usize = 5000;

/// One file that would satisfy one dependency of a file
/// (`ModFileVersionDependencyCandidate`). Rows with the same source and
/// definition are alternatives; rows with the same `mod_file_id` are versions
/// of one file (its update group).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct CandidateRow {
    pub source_version_id: String,
    pub definition_id: String,
    pub mod_file_id: String,
    pub version_id: String,
    /// Higher is newer, as decimal text.
    #[serde(deserialize_with = "id_string")]
    pub position: String,
    /// `main`, `update`, `optional`, `old_version`, `miscellaneous`, `removed`, `archived` or `unknown`.
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub mod_status: String,
    pub mod_id: String,
}

/// A mod file version (`ModFileVersionDetail`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct FileVersion {
    pub id: String,
    pub mod_id: String,
    pub mod_file_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub version: String,
}

/// What a mod is called and about (`ModDetail`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ModSummary {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub adult_content: bool,
}

/// `(game << 32) | id` as text (upstream `makeFileUID`, `makeModUID`).
pub fn composite(game: u64, id: u64) -> String {
    ((game << 32) | (id & 0xffff_ffff)).to_string()
}

/// The game's number and the id in a composite one (upstream `decodeUID`).
pub fn decompose(uid: &str) -> Option<(u64, u64)> {
    let value: u64 = uid.parse().ok()?;
    Some((value >> 32, value & 0xffff_ffff))
}

impl NexusClient {
    async fn batch<T: DeserializeOwned>(&self, path: &str, body: Value) -> Result<T> {
        let url = format!("{}/v3/{path}", self.api_base());
        self.send_json(|| Ok(self.request(reqwest::Method::POST, &url)?.json(&body))).await
    }

    /// The files that would satisfy the dependencies of `versions`, every page.
    pub async fn dependency_candidates(&self, versions: &[String]) -> Result<Vec<CandidateRow>> {
        #[derive(Deserialize)]
        struct Page {
            data: Data,
            meta: Meta,
        }
        #[derive(Deserialize)]
        struct Data {
            candidates: Vec<CandidateRow>,
        }
        #[derive(Deserialize)]
        struct Meta {
            total_count: usize,
        }
        let mut out = Vec::new();
        for ids in versions.chunks(MAX_SOURCES) {
            let mut fetched = 0;
            for page in 1.. {
                let body = json!({ "version_ids": ids, "page": page, "page_size": PAGE_SIZE });
                let got: Page = self.batch("mod-file-versions/dependencies/ranges/materialized/batch", body).await?;
                let rows = got.data.candidates.len();
                fetched += rows;
                out.extend(got.data.candidates);
                if rows == 0 || fetched >= got.meta.total_count {
                    break;
                }
            }
        }
        Ok(out)
    }

    /// Name, version and update group of file versions; those not visible are left out.
    pub async fn file_versions(&self, versions: &[String]) -> Result<Vec<FileVersion>> {
        #[derive(Deserialize)]
        struct Reply {
            data: Data,
        }
        #[derive(Deserialize)]
        struct Data {
            versions: Vec<FileVersion>,
        }
        let mut out = Vec::new();
        for ids in versions.chunks(MAX_IDS) {
            let got: Reply = self.batch("mod-file-versions/batch", json!({ "version_ids": ids })).await?;
            out.extend(got.data.versions);
        }
        Ok(out)
    }

    /// Names and summaries of mods; unknown ones are left out.
    pub async fn mod_summaries(&self, mods: &[String]) -> Result<Vec<ModSummary>> {
        #[derive(Deserialize)]
        struct Reply {
            data: Data,
        }
        #[derive(Deserialize)]
        struct Data {
            mods: Vec<ModSummary>,
        }
        let mut out = Vec::new();
        for ids in mods.chunks(MAX_IDS) {
            let got: Reply = self.batch("mods/batch", json!({ "mod_ids": ids })).await?;
            out.extend(got.data.mods);
        }
        Ok(out)
    }
}
