//! Finding the newest version of an installed Nexus Mods file (port of
//! `nexus_integration/util/checkModsVersion.ts`, the update-list filter of
//! `nexus_integration/util.ts` and `mod_management/util/modUpdateState.ts`).
//!
//! The results are kept in the mod's attributes under upstream's names:
//! `newestFileId` (a file id, or `"unknown"` when there is a newer file but
//! not which one), `newestVersion`, `newestChangelog` and `lastUpdateTime`
//! (milliseconds since the epoch).

use std::collections::{BTreeMap, HashSet};

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{FileInfo, FileUpdate, ModFiles};
use crate::state::ModEntry;

pub const ONE_MINUTE: i64 = 60 * 1000;
pub const ONE_DAY: i64 = 24 * 60 * ONE_MINUTE;
pub const ONE_WEEK: i64 = 7 * ONE_DAY;
pub const ONE_MONTH: i64 = 30 * ONE_DAY;
/// A mod whose update was found less than this long ago isn't checked again.
pub const UPDATE_CHECK_DELAY: i64 = 60 * ONE_MINUTE;
/// How long a fetched list of recently updated mods is used.
pub const UPDATE_LIST_TIMEOUT: i64 = 5 * ONE_MINUTE;

/// Nexus Mods file categories (`category_id`).
const CATEGORY_OLD: u32 = 4;
const CATEGORY_DELETED: [u32; 2] = [6, 7];

/// One entry of `GET /v1/games/{game}/mods/updated.json` (upstream `IUpdateEntry`).
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct UpdatedMod {
    pub mod_id: u64,
    /// Seconds since the epoch.
    pub latest_file_update: i64,
    /// Seconds since the epoch.
    pub latest_mod_activity: i64,
}

/// The period to ask the update list for, and the time it covers, so it
/// reaches back to `min_age` (upstream `fetchRecentUpdates`).
pub fn update_period(now: i64, min_age: i64) -> (&'static str, i64) {
    let age = now - min_age;
    if age < ONE_DAY {
        ("1d", ONE_DAY)
    } else if age < ONE_WEEK {
        ("1w", ONE_WEEK)
    } else {
        ("1m", ONE_MONTH)
    }
}

/// A mod as the update check sees it.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub id: String,
    pub domain: String,
    pub mod_id: u64,
    /// `lastUpdateTime`, ms.
    pub last_update: Option<i64>,
}

/// The mods worth asking Nexus Mods about (upstream `filterByUpdateList`):
/// those it lists as changed since they were last checked, those not
/// checked for 28 days, and all mods of a game whose list is missing.
pub fn filter_by_update_list<'a>(
    mods: &'a [Candidate],
    lists: &BTreeMap<String, Vec<UpdatedMod>>,
    now: i64,
) -> HashSet<&'a str> {
    mods.iter()
        .filter(|m| {
            let Some(list) = lists.get(&m.domain) else { return true };
            let last = m.last_update.unwrap_or(0);
            let changed = list
                .iter()
                .find(|u| u.mod_id == m.mod_id)
                .map(|u| u.latest_file_update.max(u.latest_mod_activity) * 1000)
                .unwrap_or(1);
            last < changed || now - last > 28 * ONE_DAY
        })
        .map(|m| m.id.as_str())
        .collect()
}

/// The least recent `lastUpdateTime` of a game's mods (0 when one has none).
pub fn min_age<'a>(mods: impl IntoIterator<Item = &'a Candidate>) -> i64 {
    mods.into_iter().filter_map(|m| m.last_update).min().unwrap_or(0)
}

/// Follow the update chain from `file_id` (upstream `findLatestUpdate`).
pub fn find_latest_update(updates: &[FileUpdate], file_id: u64) -> Vec<FileUpdate> {
    let mut chain: Vec<FileUpdate> = Vec::new();
    let mut current = file_id;
    while let Some(u) = updates.iter().find(|u| u.old_file_id == current) {
        // Authors have made loops; upstream would recurse forever.
        if chain.iter().any(|c| c.old_file_id == u.new_file_id) || u.new_file_id == file_id {
            break;
        }
        chain.push(u.clone());
        current = u.new_file_id;
    }
    chain
}

/// What the check found out about one installed file.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Newest {
    /// `None`: nothing known (upstream clears the attributes).
    pub file: Option<NewestFile>,
    pub changelog: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NewestFile {
    /// `None` for `"unknown"`: the newest file is an old version or
    /// archived, so the update has to be picked on the website.
    pub file_id: Option<u64>,
    pub version: Option<String>,
}

fn is_deleted(files: &[FileInfo], id: u64) -> bool {
    files.iter().find(|f| f.file_id == id).is_none_or(|f| f.category_id.is_some_and(|c| CATEGORY_DELETED.contains(&c)))
}

/// The newest version of installed file `file_id` (upstream `updateFileAttributes`).
pub fn newest_file(files: &ModFiles, file_id: u64, version: Option<&str>, is_primary: bool) -> Newest {
    let mut chain = find_latest_update(&files.file_updates, file_id);
    while chain.last().is_some_and(|u| is_deleted(&files.files, u.new_file_id)) {
        chain.pop();
    }
    if chain.is_empty() {
        let not_old: Vec<&FileInfo> = files
            .files
            .iter()
            .filter(|f| !f.category_id.is_some_and(|c| c == CATEGORY_OLD || CATEGORY_DELETED.contains(&c)))
            .collect();
        if not_old.len() == 1 && not_old[0].file_id != file_id {
            // The only current file is the update, whether or not the author
            // said so.
            let fallback = FileUpdate {
                new_file_id: not_old[0].file_id,
                new_file_name: not_old[0].file_name.clone(),
                old_file_id: file_id,
                old_file_name: String::new(),
                uploaded_timestamp: not_old[0].uploaded_timestamp,
            };
            let candidates: Vec<FileUpdate> = files
                .file_updates
                .iter()
                .filter(|u| !is_deleted(&files.files, u.new_file_id) && u.old_file_id == file_id)
                .cloned()
                .collect();
            // As upstream: with one direct successor, its chain is looked
            // up among the direct successors only.
            chain = if candidates.len() == 1 { find_latest_update(&candidates, candidates[0].new_file_id) } else { vec![fallback] };
        } else if is_primary && let Some(primary) = not_old.iter().find(|f| f.is_primary == Some(true)) {
            let candidates: Vec<FileUpdate> = files
                .file_updates
                .iter()
                .filter(|u| !is_deleted(&files.files, u.new_file_id) && u.old_file_id == primary.file_id)
                .cloned()
                .collect();
            if candidates.len() == 1 {
                chain = find_latest_update(&candidates, candidates[0].new_file_id);
            }
        }
    }

    let changelog: Vec<&str> = chain
        .iter()
        .filter_map(|u| files.files.iter().find(|f| f.file_id == u.new_file_id))
        .filter_map(|f| f.changelog_html.as_deref())
        .collect();
    let changelog = (!changelog.is_empty()).then(|| changelog.join("</br>"));

    let mut updated = match chain.last() {
        Some(u) => files.files.iter().find(|f| f.file_id == u.new_file_id),
        None => files.files.iter().find(|f| f.file_id == file_id),
    };
    if updated.is_none()
        && let Some(v) = version.filter(|v| !v.is_empty())
    {
        let want = version_clean(v);
        updated = files.files.iter().find(|f| f.mod_version.as_deref().is_some_and(|mv| version_clean(mv) == want));
    }
    let file = updated.map(|f| {
        let current = f.category_name.as_deref().is_some_and(|c| !c.is_empty() && c != "OLD_VERSION" && c != "ARCHIVED");
        NewestFile { file_id: current.then_some(f.file_id), version: f.version.clone() }
    });
    Newest { file, changelog }
}

/// Write the result into the mod's attributes; `true` when it newly names
/// an update (upstream sets `lastUpdateTime` then).
pub fn apply(attributes: &mut Map<String, Value>, newest: &Newest, current_version: Option<&str>, current_file: Option<u64>) -> bool {
    let before = (attributes.get("newestVersion").cloned(), attributes.get("newestFileId").cloned());
    match &newest.file {
        Some(f) => {
            match &f.version {
                Some(v) => attributes.insert("newestVersion".into(), json!(v)),
                None => attributes.remove("newestVersion"),
            };
            let id = f.file_id.map_or(json!("unknown"), |id| json!(id));
            attributes.insert("newestFileId".into(), id);
        }
        None => {
            attributes.remove("newestVersion");
            attributes.remove("newestFileId");
            attributes.remove("lastUpdateTime");
        }
    }
    match &newest.changelog {
        Some(c) => attributes.insert("newestChangelog".into(), json!({ "format": "html", "content": c })),
        None => attributes.remove("newestChangelog"),
    };
    let newest_version = attributes.get("newestVersion").cloned();
    let newest_id = attributes.get("newestFileId").cloned();
    let version_changed = newest_version != before.0 && newest_version.as_ref().and_then(Value::as_str) != current_version;
    let file_changed = newest_id != before.1 && newest_id != current_file.map(|f| json!(f));
    version_changed || file_changed
}

/// Upstream `UpdateState`, without the bug-report states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateState {
    Current,
    /// A newer file is known.
    Update,
    /// There is a newer file, but it has to be picked on the website.
    UpdateSite,
}

/// Upstream `updateState`: any change of version counts, downgrades too.
pub fn update_state(m: &ModEntry) -> UpdateState {
    let Some(nexus) = &m.nexus else { return UpdateState::Current };
    let newest_id = m.attributes.get("newestFileId");
    if newest_id.and_then(Value::as_str) == Some("unknown") {
        return UpdateState::UpdateSite;
    }
    let newest_version = m.attributes.get("newestVersion").and_then(Value::as_str);
    let file_differs = newest_id.and_then(Value::as_u64).is_some_and(|id| id != nexus.file_id);
    let version_differs = match (newest_version, m.version.as_deref()) {
        (Some(n), Some(v)) => version_clean(n) != version_clean(v),
        _ => false,
    };
    if file_differs || version_differs { UpdateState::Update } else { UpdateState::Current }
}

/// The newest file id an update check found (`newestFileId`).
pub fn newest_file_id(m: &ModEntry) -> Option<u64> {
    m.attributes.get("newestFileId").and_then(Value::as_u64)
}

/// Upstream `versionClean`: `semver.coerce` (prereleases kept) then
/// `semver.clean`; text without a number becomes `0.0.0-<text>`.
pub fn version_clean(input: &str) -> String {
    let b = input.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_digit() && (i == 0 || !b[i - 1].is_ascii_digit()) {
            let mut parts = [0u64; 3];
            let mut n = 0;
            let mut j = i;
            loop {
                let start = j;
                while j < b.len() && b[j].is_ascii_digit() {
                    j += 1;
                }
                if j - start > 16 {
                    break;
                }
                parts[n] = input[start..j].parse().unwrap_or(0);
                n += 1;
                if n == 3 || j + 1 >= b.len() || b[j] != b'.' || !b[j + 1].is_ascii_digit() {
                    break;
                }
                j += 1;
            }
            if n == 0 {
                i = j.max(i + 1);
                continue;
            }
            let mut out = format!("{}.{}.{}", parts[0], parts[1], parts[2]);
            if j < b.len() && b[j] == b'-' {
                let pre: String = input[j + 1..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-').collect();
                let pre = pre.trim_end_matches(['.', '-']);
                if !pre.is_empty() {
                    out.push('-');
                    out.push_str(pre);
                }
            }
            return out;
        }
        i += 1;
    }
    format!("0.0.0-{input}")
}

#[cfg(test)]
mod tests;
