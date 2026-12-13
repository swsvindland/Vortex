//! "Replicate" installs (port of `mod_management/listInstaller.tsx`): when a
//! collection records the exact file list of a mod (`hashes`), every extracted
//! file is hashed and copied to the recorded path whose hash matches. No
//! installer logic runs at all.

use std::collections::HashMap;
use std::path::Path;

use anyhow::Result;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use super::Instruction;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileListItem {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub md5: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub xxh64: Option<String>,
}

/// Build copy instructions from a file list. `files` are the extracted files
/// (relative, `/`-separated, directories ending in `/`).
pub fn instructions(extracted: &Path, files: &[String], list: &[FileListItem]) -> Result<Vec<Instruction>> {
    if list.iter().all(|i| i.md5.is_none()) && list.iter().any(|i| i.xxh64.is_some()) {
        anyhow::bail!("xxh64-only file lists are not supported yet");
    }
    let hashed: Vec<(String, String)> = files
        .par_iter()
        .filter(|f| !f.ends_with('/'))
        .filter_map(|f| {
            let full = extracted.join(f);
            crate::archive::md5_file(&full).ok().map(|h| (h, f.clone()))
        })
        .collect();
    // On duplicate hashes the last file wins, like upstream.
    let lookup: HashMap<String, String> = hashed.into_iter().collect();
    let mut out = Vec::with_capacity(list.len());
    for item in list {
        let destination = super::paths::normalize(&item.path);
        match item.md5.as_ref().and_then(|h| lookup.get(&h.to_ascii_lowercase())) {
            Some(source) => out.push(Instruction::Copy { source: source.clone(), destination }),
            None => out.push(Instruction::Error {
                message: format!(
                    "{} (checksum: {}) missing",
                    item.path,
                    item.md5.as_deref().unwrap_or("?")
                ),
                fatal: false,
            }),
        }
    }
    Ok(out)
}
