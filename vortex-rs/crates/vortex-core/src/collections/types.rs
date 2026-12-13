//! `collection.json` schema (port of `collections/types/ICollection.ts`).

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

use crate::install::FomodChoices;
use crate::install::replicate::FileListItem;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectionJson {
    pub info: CollectionInfo,
    #[serde(default)]
    pub mods: Vec<CollectionMod>,
    #[serde(default)]
    pub mod_rules: Vec<CollectionModRule>,
    #[serde(default)]
    pub collection_config: Option<Value>,
    /// The primary load order (feature data), applied after deploy.
    #[serde(default)]
    pub load_order: Option<Value>,
    /// The game's other load orders, `[{ id, entries }]`, next to `loadOrder`
    /// (upstream `file_based_loadorder/collections/loadOrder.ts`).
    #[serde(default)]
    pub fb_load_orders: Option<Value>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl CollectionJson {
    /// Every load order the collection carries, as one value: `loadOrder`
    /// alone, or `{ loadOrder, fbLoadOrders }` when there are named ones.
    pub fn load_orders(&self) -> Option<Value> {
        let Some(named) = self.fb_load_orders.clone().filter(|v| !v.is_null()) else {
            return self.load_order.clone();
        };
        let mut combined = match self.load_order.clone() {
            // Already an object keyed by order: add the named ones beside them.
            Some(Value::Object(object)) => object,
            primary => {
                let mut object = Map::new();
                object.insert("loadOrder".into(), primary.unwrap_or_else(|| Value::Array(Vec::new())));
                object
            }
        };
        combined.entry("fbLoadOrders").or_insert(named);
        Some(Value::Object(combined))
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectionInfo {
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub author_url: Option<String>,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub install_instructions: Option<String>,
    #[serde(default)]
    pub domain_name: String,
    #[serde(default)]
    pub game_versions: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceType {
    Nexus,
    Bundle,
    Direct,
    Browse,
    Manual,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UpdatePolicy {
    #[default]
    Exact,
    Latest,
    Prefer,
}

impl<'de> Deserialize<'de> for UpdatePolicy {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = Option::<String>::deserialize(d)?;
        Ok(match s.as_deref() {
            Some("latest") => UpdatePolicy::Latest,
            Some("prefer") => UpdatePolicy::Prefer,
            _ => UpdatePolicy::Exact,
        })
    }
}

/// Accept numbers or numeric strings.
fn lenient_u64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
    let v = Option::<Value>::deserialize(d)?;
    Ok(match v {
        Some(Value::Number(n)) => n.as_u64(),
        Some(Value::String(s)) => s.trim().parse().ok(),
        _ => None,
    })
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceInfo {
    #[serde(rename = "type")]
    pub kind: SourceType,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub instructions: Option<String>,
    #[serde(default, deserialize_with = "lenient_u64")]
    pub mod_id: Option<u64>,
    #[serde(default, deserialize_with = "lenient_u64")]
    pub file_id: Option<u64>,
    #[serde(default)]
    pub update_policy: UpdatePolicy,
    #[serde(default)]
    pub adult_content: Option<bool>,
    #[serde(default)]
    pub md5: Option<String>,
    #[serde(default, deserialize_with = "lenient_u64")]
    pub file_size: Option<u64>,
    #[serde(default)]
    pub logical_filename: Option<String>,
    #[serde(default)]
    pub file_expression: Option<String>,
    #[serde(default)]
    pub tag: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ModDetails {
    #[serde(rename = "type", default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectionMod {
    pub name: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub optional: bool,
    #[serde(default)]
    pub domain_name: String,
    pub source: SourceInfo,
    #[serde(default)]
    pub hashes: Option<Vec<FileListItem>>,
    #[serde(default)]
    pub choices: Option<FomodChoices>,
    #[serde(default)]
    pub patches: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub instructions: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub details: Option<ModDetails>,
    #[serde(default)]
    pub phase: Option<u32>,
    #[serde(default)]
    pub file_overrides: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoRef {
    #[serde(default)]
    pub repository: Option<String>,
    #[serde(default)]
    pub game_id: Option<String>,
    #[serde(default, deserialize_with = "lenient_u64")]
    pub mod_id: Option<u64>,
    #[serde(default, deserialize_with = "lenient_u64")]
    pub file_id: Option<u64>,
}

/// Upstream `IModReference`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModReference {
    #[serde(default, rename = "fileMD5")]
    pub file_md5: Option<String>,
    #[serde(default)]
    pub file_size: Option<u64>,
    #[serde(default)]
    pub version_match: Option<String>,
    #[serde(default)]
    pub logical_file_name: Option<String>,
    #[serde(default)]
    pub file_expression: Option<String>,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub repo: Option<RepoRef>,
    #[serde(default)]
    pub description: Option<String>,
}

impl ModReference {
    pub fn is_fuzzy(&self) -> bool {
        self.version_match.as_deref().is_some_and(|v| v == "*" || v.ends_with("+prefer"))
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct CollectionModRule {
    pub source: ModReference,
    #[serde(rename = "type")]
    pub kind: String,
    pub reference: ModReference,
}

impl CollectionMod {
    pub fn phase(&self) -> u32 {
        self.phase.unwrap_or(0)
    }
    pub fn nexus_ids(&self) -> Option<(u64, u64)> {
        match (self.source.kind, self.source.mod_id, self.source.file_id) {
            (SourceType::Nexus, Some(m), Some(f)) => Some((m, f)),
            _ => None,
        }
    }
    /// Stable identity of the install spec, to tell "same file, different options" apart.
    pub fn spec_hash(&self) -> Option<String> {
        let spec = serde_json::json!({
            "choices": self.choices,
            "hashes": self.hashes,
            "patches": self.patches,
        });
        if self.choices.is_none() && self.hashes.is_none() && self.patches.is_none() {
            return None;
        }
        use md5::{Digest, Md5};
        Some(hex::encode(Md5::digest(spec.to_string().as_bytes())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_realistic_collection() {
        let json = r#"{
          "info": { "author": "someone", "authorUrl": "", "name": "Test", "description": "",
                    "installInstructions": "read me", "domainName": "cyberpunk2077",
                    "gameVersions": ["2.3"] },
          "mods": [
            { "name": "Cyber Engine Tweaks", "version": "1.35.0", "optional": false,
              "domainName": "cyberpunk2077",
              "source": { "type": "nexus", "modId": 107, "fileId": 123456, "md5": "abc",
                          "fileSize": 1234, "updatePolicy": "prefer", "logicalFilename": "CET",
                          "tag": "t1" },
              "phase": 0 },
            { "name": "Bundled thing", "version": "1.0.0", "optional": true, "domainName": "cyberpunk2077",
              "source": { "type": "bundle", "fileExpression": "Bundled - thing", "tag": "t2" },
              "hashes": [ { "path": "archive/pc/mod/x.archive", "md5": "def" } ],
              "choices": { "type": "fomod", "options": [ { "name": "Main", "groups": [
                  { "name": "Pick", "choices": [ { "name": "A", "idx": 0 } ] } ] } ] },
              "patches": { "archive/pc/mod/x.archive": "0A1B2C3D" },
              "fileOverrides": ["C:\\Games\\Cyberpunk 2077\\archive\\pc\\mod\\x.archive"],
              "phase": 2 }
          ],
          "modRules": [
            { "source": { "fileMD5": "abc", "repo": { "repository": "nexus", "modId": "107", "fileId": "123456" } },
              "type": "before",
              "reference": { "tag": "t2", "versionMatch": "*" } }
          ],
          "loadOrder": []
        }"#;
        let c: CollectionJson = serde_json::from_str(json).unwrap();
        assert_eq!(c.mods.len(), 2);
        assert_eq!(c.mods[0].nexus_ids(), Some((107, 123456)));
        assert_eq!(c.mods[0].source.update_policy, UpdatePolicy::Prefer);
        assert_eq!(c.mods[1].source.kind, SourceType::Bundle);
        assert_eq!(c.mods[1].phase(), 2);
        assert!(c.mods[1].spec_hash().is_some());
        assert_eq!(c.mod_rules[0].source.repo.as_ref().unwrap().mod_id, Some(107));
        assert!(c.mod_rules[0].reference.is_fuzzy());
    }
}
