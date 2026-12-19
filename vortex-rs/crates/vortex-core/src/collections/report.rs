//! What a collection's manifest asks for, and which parts of it Vortex RS
//! handles, before anything is installed (`vortex-cli inspect`).

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;

use super::types::{CollectionJson, SourceType};
use crate::engine::Engine;
use crate::nexus::nxm::parse_collection_reference;

/// Rule types the installer applies (see `apply_collection_rules`).
const KNOWN_RULE_KINDS: [&str; 5] = ["before", "after", "requires", "conflicts", "recommends"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// Handled; listed so the reader knows it is there.
    Info,
    /// Handled, but needs the user (a manual download, instructions to read).
    Attention,
    /// Vortex RS ignores it or can't do it.
    Unsupported,
}

#[derive(Debug, Clone)]
pub struct Finding {
    pub severity: Severity,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct CollectionReport {
    pub name: String,
    pub author: String,
    pub revision: Option<u32>,
    pub domain: String,
    pub game_versions: Vec<String>,
    pub required: usize,
    pub optional: usize,
    pub findings: Vec<Finding>,
    /// Where the unpacked manifest is (staging), when it came from Nexus.
    pub folder: Option<std::path::PathBuf>,
}

impl CollectionReport {
    pub fn unsupported(&self) -> impl Iterator<Item = &Finding> {
        self.findings.iter().filter(|f| f.severity == Severity::Unsupported)
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Describe a manifest. Pure: reads nothing but `c`.
pub fn analyze(c: &CollectionJson) -> CollectionReport {
    let mut findings = Vec::new();
    let mut add = |severity, text: String| findings.push(Finding { severity, text });

    // Sources.
    let mut by_source: BTreeMap<&str, usize> = BTreeMap::new();
    for m in &c.mods {
        let k = match m.source.kind {
            SourceType::Nexus => "Nexus Mods",
            SourceType::Bundle => "bundled",
            SourceType::Direct => "direct link",
            SourceType::Browse => "browse",
            SourceType::Manual => "manual",
            SourceType::Unknown => "unknown",
        };
        *by_source.entry(k).or_default() += 1;
    }
    add(
        Severity::Info,
        format!(
            "Sources: {}",
            by_source.iter().map(|(k, n)| format!("{k} {n}")).collect::<Vec<_>>().join(", ")
        ),
    );
    let by_hand: Vec<&str> = c
        .mods
        .iter()
        .filter(|m| matches!(m.source.kind, SourceType::Browse | SourceType::Manual))
        .map(|m| m.name.as_str())
        .collect();
    if !by_hand.is_empty() {
        add(
            Severity::Attention,
            format!(
                "{} must be downloaded by hand from another site: {}",
                plural(by_hand.len(), "mod", "mods"),
                by_hand.join(", ")
            ),
        );
    }
    let unknown: Vec<&str> =
        c.mods.iter().filter(|m| m.source.kind == SourceType::Unknown).map(|m| m.name.as_str()).collect();
    if !unknown.is_empty() {
        add(Severity::Unsupported, format!("Unknown source type for: {}", unknown.join(", ")));
    }
    let nexus_without_ids: Vec<&str> = c
        .mods
        .iter()
        .filter(|m| m.source.kind == SourceType::Nexus && m.nexus_ids().is_none())
        .map(|m| m.name.as_str())
        .collect();
    if !nexus_without_ids.is_empty() {
        add(
            Severity::Unsupported,
            format!("Nexus mods without a mod or file id: {}", nexus_without_ids.join(", ")),
        );
    }
    let other_domain: Vec<String> = c
        .mods
        .iter()
        .filter(|m| !m.domain_name.is_empty() && m.domain_name != c.info.domain_name)
        .map(|m| format!("{} ({})", m.name, m.domain_name))
        .collect();
    if !other_domain.is_empty() {
        add(Severity::Info, format!("Mods from another game's page: {}", other_domain.join(", ")));
    }

    // How each member is installed.
    let fomod = c.mods.iter().filter(|m| m.choices.as_ref().is_some_and(|ch| ch.kind == "fomod")).count();
    if fomod > 0 {
        add(
            Severity::Info,
            format!("{} with saved FOMOD choices (replayed without asking)", plural(fomod, "mod", "mods")),
        );
    }
    let other_choices: Vec<String> = c
        .mods
        .iter()
        .filter_map(|m| m.choices.as_ref().filter(|ch| ch.kind != "fomod").map(|ch| format!("{} ({})", m.name, ch.kind)))
        .collect();
    if !other_choices.is_empty() {
        add(Severity::Unsupported, format!("Installer choices that aren't FOMOD: {}", other_choices.join(", ")));
    }
    let hashes = c.mods.iter().filter(|m| m.hashes.as_ref().is_some_and(|h| !h.is_empty())).count();
    if hashes > 0 {
        add(
            Severity::Info,
            format!("{} with an exact file list (installed as the curator had them)", plural(hashes, "mod", "mods")),
        );
    }
    let patches = c.mods.iter().filter(|m| m.patches.as_ref().is_some_and(|p| !p.is_empty())).count();
    if patches > 0 {
        add(Severity::Info, format!("{} with binary patches", plural(patches, "mod", "mods")));
    }
    let overrides = c.mods.iter().filter(|m| m.file_overrides.as_ref().is_some_and(|o| !o.is_empty())).count();
    if overrides > 0 {
        add(Severity::Info, format!("{} with file overrides", plural(overrides, "mod", "mods")));
    }

    // Phases.
    let mut phases: BTreeMap<u32, usize> = BTreeMap::new();
    for m in &c.mods {
        *phases.entry(m.phase()).or_default() += 1;
    }
    if phases.len() > 1 {
        add(
            Severity::Info,
            format!(
                "Installs in {} phases ({}), deploying between them",
                phases.len(),
                phases.iter().map(|(p, n)| format!("phase {p}: {n}")).collect::<Vec<_>>().join(", ")
            ),
        );
    }

    // Instructions.
    if c.info.install_instructions.as_deref().is_some_and(|s| !s.trim().is_empty()) {
        add(Severity::Attention, "The collection has install instructions to read".to_string());
    }
    let with_instructions: Vec<&str> = c
        .mods
        .iter()
        .filter(|m| {
            m.instructions.as_deref().is_some_and(|s| !s.trim().is_empty())
                || m.source.instructions.as_deref().is_some_and(|s| !s.trim().is_empty())
        })
        .map(|m| m.name.as_str())
        .collect();
    if !with_instructions.is_empty() {
        add(
            Severity::Attention,
            format!(
                "Instructions to read for {}: {}",
                plural(with_instructions.len(), "mod", "mods"),
                with_instructions.join(", ")
            ),
        );
    }

    // Rules.
    if !c.mod_rules.is_empty() {
        let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
        for r in &c.mod_rules {
            *kinds.entry(r.kind.as_str()).or_default() += 1;
        }
        add(
            Severity::Info,
            format!(
                "{}: {}",
                plural(c.mod_rules.len(), "mod rule", "mod rules"),
                kinds.iter().map(|(k, n)| format!("{k} {n}")).collect::<Vec<_>>().join(", ")
            ),
        );
        let ignored: Vec<String> = kinds
            .iter()
            .filter(|(k, _)| !KNOWN_RULE_KINDS.contains(k))
            .map(|(k, n)| format!("{k} ({n})"))
            .collect();
        if !ignored.is_empty() {
            add(Severity::Unsupported, format!("Rule types that are ignored: {}", ignored.join(", ")));
        }
    }

    // Load order.
    if let Some(text) = c.load_orders().as_ref().and_then(describe_load_order) {
        add(Severity::Info, text);
    }

    // Profile recommendation.
    if c.collection_config.as_ref().and_then(|v| v.get("recommendNewProfile")).and_then(Value::as_bool) == Some(true) {
        add(
            Severity::Info,
            "The curator recommends installing into a new profile (the install dialog preselects one)".to_string(),
        );
    }

    // The curator's tools, added to the game's tools after the install.
    if !c.tools.is_empty() {
        add(
            Severity::Info,
            format!(
                "{} the curator set up (added to the game's tools): {}",
                plural(c.tools.len(), "tool", "tools"),
                c.tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>().join(", ")
            ),
        );
    }

    // Everything else in the manifest is read by nothing.
    for (key, value) in &c.extra {
        let empty = match value {
            Value::Null => true,
            Value::Array(a) => a.is_empty(),
            Value::Object(o) => o.is_empty(),
            _ => false,
        };
        if empty {
            continue;
        }
        let text = match (key.as_str(), value) {
            (k, Value::Array(a)) => format!("\"{k}\" ({} entries) is ignored", a.len()),
            (k, _) => format!("\"{k}\" is ignored"),
        };
        add(Severity::Unsupported, text);
    }

    let optional = c.mods.iter().filter(|m| m.optional).count();
    CollectionReport {
        name: c.info.name.clone(),
        author: c.info.author.clone(),
        revision: None,
        domain: c.info.domain_name.clone(),
        game_versions: c.info.game_versions.clone().unwrap_or_default(),
        required: c.mods.len() - optional,
        optional,
        findings,
        folder: None,
    }
}

/// Entry counts for each order in `loadOrder`, whatever shape it has.
fn describe_load_order(lo: &Value) -> Option<String> {
    fn entries(list: &[Value]) -> String {
        let redmods = list.iter().filter(|e| e.pointer("/data/redmodInfo").is_some()).count();
        let archives = list
            .iter()
            .filter(|e| e.get("id").and_then(Value::as_str).is_some_and(|id| id.to_ascii_lowercase().ends_with(".archive")))
            .count();
        let mut parts = vec![plural(list.len(), "entry", "entries")];
        if redmods > 0 {
            parts.push(format!("{redmods} REDmod"));
        }
        if archives > 0 {
            parts.push(format!("{archives} archive"));
        }
        parts.join(", ")
    }
    let mut orders = Vec::new();
    match lo {
        Value::Array(list) if !list.is_empty() => orders.push(format!("main ({})", entries(list))),
        Value::Object(o) => {
            for (k, v) in o {
                match (k.as_str(), v) {
                    ("fbLoadOrders", Value::Array(named)) => {
                        for order in named {
                            if let (Some(id), Some(Value::Array(list))) =
                                (order.get("id").and_then(Value::as_str), order.get("entries"))
                                && !list.is_empty()
                            {
                                orders.push(format!("{id} ({})", entries(list)));
                            }
                        }
                    }
                    (k, Value::Array(list)) if !list.is_empty() => orders.push(format!("{k} ({})", entries(list))),
                    _ => {}
                }
            }
        }
        _ => {}
    }
    (!orders.is_empty()).then(|| format!("Load order: {} (applied on deploy)", orders.join("; ")))
}

impl fmt::Display for CollectionReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.name)?;
        if !self.author.is_empty() {
            write!(f, " by {}", self.author)?;
        }
        if let Some(r) = self.revision {
            write!(f, ", revision {r}")?;
        }
        writeln!(f)?;
        writeln!(
            f,
            "  {} ({}), {} required, {} optional",
            self.domain,
            if self.game_versions.is_empty() {
                "any game version".to_string()
            } else {
                format!("game version {}", self.game_versions.join(", "))
            },
            self.required,
            self.optional
        )?;
        for (severity, heading) in [
            (Severity::Unsupported, "Not handled by Vortex RS"),
            (Severity::Attention, "Needs you"),
            (Severity::Info, "Handled"),
        ] {
            let items: Vec<&Finding> = self.findings.iter().filter(|x| x.severity == severity).collect();
            if items.is_empty() {
                continue;
            }
            writeln!(f, "\n{heading}:")?;
            for x in items {
                writeln!(f, "  - {}", x.text)?;
            }
        }
        if let Some(folder) = &self.folder {
            writeln!(f, "\nManifest: {}", folder.join("collection.json").display())?;
        }
        Ok(())
    }
}

impl Engine {
    /// Fetch a collection's manifest (no mods) and describe it. An install of
    /// the same revision afterwards reuses the download.
    pub async fn inspect_collection(self: &Arc<Self>, input: &str) -> Result<CollectionReport> {
        if !self.nexus.has_api_key() {
            bail!("Log in to Nexus Mods first (Settings → Nexus Mods), collection downloads need it");
        }
        let (domain, slug, revision) = parse_collection_reference(input)?;
        // Inspecting needs no game folder, so any supported game will do,
        // managed or not.
        let game = match self.game() {
            Some(g) if g.nexus_domain() == domain => g,
            _ => crate::games::by_nexus_domain(&domain)
                .ok_or_else(|| anyhow!("This collection is for \"{domain}\", a game Vortex RS doesn't support yet"))?,
        };
        let (meta, folder, _) = self.fetch_collection(game.id(), &slug, revision).await?;
        let manifest = folder.join("collection.json");
        let collection: CollectionJson = serde_json::from_slice(
            &std::fs::read(&manifest).with_context(|| format!("reading {}", manifest.display()))?,
        )
        .context("parsing collection.json")?;
        let mut report = analyze(&collection);
        report.revision = Some(meta.revision);
        if report.author.is_empty() {
            report.author = meta.author;
        }
        report.folder = Some(folder);
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_what_the_port_ignores() {
        let json = r#"{
          "info": { "name": "Test", "author": "me", "domainName": "cyberpunk2077",
                    "gameVersions": ["2.5.0.0"], "installInstructions": "Read me" },
          "mods": [
            { "name": "A", "domainName": "cyberpunk2077",
              "source": { "type": "nexus", "modId": 1, "fileId": 2 },
              "choices": { "type": "fomod", "options": [] } },
            { "name": "B", "domainName": "cyberpunk2077", "optional": true, "phase": 1,
              "source": { "type": "browse", "url": "https://example.com" } },
            { "name": "C", "domainName": "cyberpunk2077",
              "source": { "type": "nexus", "modId": 3, "fileId": 4 },
              "hashes": [ { "path": "archive/pc/mod/c.archive", "md5": "x" } ] }
          ],
          "modRules": [
            { "source": { "tag": "a" }, "type": "after", "reference": { "tag": "c" } },
            { "source": { "tag": "a" }, "type": "provides", "reference": { "tag": "c" } }
          ],
          "loadOrder": [ { "id": "c.archive", "enabled": true } ],
          "tools": [ { "name": "REDprelauncher", "exe": "x.exe" } ],
          "collectionConfig": { "recommendNewProfile": true }
        }"#;
        let c: CollectionJson = serde_json::from_str(json).unwrap();
        let r = analyze(&c);
        assert_eq!((r.required, r.optional), (2, 1));
        assert_eq!(r.game_versions, ["2.5.0.0"]);
        let has = |sev: Severity, needle: &str| r.findings.iter().any(|f| f.severity == sev && f.text.contains(needle));
        assert!(has(Severity::Info, "Nexus Mods 2"), "{r}");
        assert!(has(Severity::Attention, "downloaded by hand from another site: B"), "{r}");
        assert!(has(Severity::Info, "1 mod with saved FOMOD choices"), "{r}");
        assert!(has(Severity::Info, "1 mod with an exact file list"), "{r}");
        assert!(has(Severity::Info, "2 phases"), "{r}");
        assert!(has(Severity::Attention, "install instructions"), "{r}");
        assert!(has(Severity::Unsupported, "provides (1)"), "{r}");
        assert!(has(Severity::Info, "Load order: main (1 entry, 1 archive)"), "{r}");
        assert!(has(Severity::Info, "1 tool the curator set up (added to the game's tools): REDprelauncher"), "{r}");
        assert!(has(Severity::Info, "recommends installing into a new profile"), "{r}");
        assert_eq!(r.unsupported().count(), 1, "{r}");
    }
}
