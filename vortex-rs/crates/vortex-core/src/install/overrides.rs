//! Port of upstream's `vortex_override_instructions.json` (InstallManager.ts,
//! `mod_management/constants.ts`): a mod author can put this file in an
//! archive to replace or add to the instructions its installer makes.
//!
//! - The basic installers then use only the universal stop pattern (a
//!   `fomod` folder) and keep a leading `Data/` (upstream passes the FOMOD
//!   installer `uniPatterns` and no `pluginPath`), so the archive installs
//!   as it is laid out.
//! - The file is never installed; its instructions replace the installer's
//!   with the same key (a copy's source, or the instruction's type) and the
//!   rest are added, except copies to a destination already written.
//! - Collection installs ignore it (upstream: while `installing_dependencies`).
//!
//! Like upstream, `generatefile`, `unsupported` and `error` instructions in
//! the file are dropped (they could do harm).

use std::collections::{HashMap, HashSet};
use std::path::Path;

use regex::{Regex, RegexBuilder};
use serde_json::Value;

use super::{Instruction, paths};
use crate::games::GameSupport;

/// Upstream `VORTEX_OVERRIDE_INSTRUCTIONS_FILENAME`.
pub const OVERRIDE_INSTRUCTIONS_FILENAME: &str = "vortex_override_instructions.json";

/// Is this archive path the override file (upstream compares the base name
/// as it is)?
fn is_override_file(path: &str) -> bool {
    !paths::is_dir(path) && paths::file_name(path) == OVERRIDE_INSTRUCTIONS_FILENAME
}

/// Does the archive hold the override file (upstream `hasInstructionsOverrideFile`)?
pub fn has_override_file(files: &[String]) -> bool {
    files.iter().any(|f| is_override_file(f))
}

/// Upstream `uniPatterns`: the only stop pattern when the override file is there.
pub fn universal_stop_patterns() -> Vec<Regex> {
    vec![RegexBuilder::new(r"(^|/)fomod(/|$)").case_insensitive(true).build().expect("valid stop pattern")]
}

/// Upstream `installInner`: an archive with the override file installs it
/// even when its installer left it out, so [`take`] finds it.
pub fn ensure_copied(files: &[String], instructions: &mut Vec<Instruction>) {
    let copied = instructions
        .iter()
        .any(|i| matches!(i, Instruction::Copy { source, .. } if source == OVERRIDE_INSTRUCTIONS_FILENAME));
    if has_override_file(files) && !copied {
        instructions.push(Instruction::Copy {
            source: OVERRIDE_INSTRUCTIONS_FILENAME.to_string(),
            destination: OVERRIDE_INSTRUCTIONS_FILENAME.to_string(),
        });
    }
}

/// Take the override file's copy out of `instructions` (it is never
/// installed) and read its instructions. A file that can't be read or
/// parsed gives none (upstream logs it and goes on).
pub fn take(extract_dir: &Path, instructions: &mut Vec<Instruction>) -> Vec<Instruction> {
    let found = instructions.iter().find_map(|i| match i {
        Instruction::Copy { source, .. } if is_override_file(source) => Some(source.clone()),
        _ => None,
    });
    let Some(source) = found else { return Vec::new() };
    instructions.retain(|i| !matches!(i, Instruction::Copy { source, .. } if is_override_file(source)));
    let Some(rel) = crate::fsops::confined_rel(&source) else { return Vec::new() };
    let parsed = std::fs::read_to_string(extract_dir.join(rel))
        .map_err(anyhow::Error::from)
        .and_then(|text| Ok(serde_json::from_str::<Vec<Value>>(text.trim_start_matches('\u{feff}'))?));
    match parsed {
        Ok(raw) => raw.iter().filter_map(parse).collect(),
        Err(e) => {
            tracing::warn!(file = source, "failed to read override instructions: {e:#}");
            Vec::new()
        }
    }
}

fn text(raw: &Value, field: &str) -> Option<String> {
    raw.get(field).and_then(Value::as_str).map(str::to_string)
}

/// One instruction of the file (upstream `IInstruction`), or `None` for
/// what the port leaves out.
fn parse(raw: &Value) -> Option<Instruction> {
    let kind = raw.get("type").and_then(Value::as_str).unwrap_or_default();
    let instruction = match kind {
        // Upstream drops these as potentially malicious.
        "generatefile" | "unsupported" | "error" => return None,
        "copy" => Some(Instruction::Copy {
            source: paths::normalize(&text(raw, "source")?),
            destination: text(raw, "destination")?.replace('\\', "/"),
        }),
        "mkdir" => Some(Instruction::MkDir { destination: text(raw, "destination")?.replace('\\', "/") }),
        "setmodtype" => Some(Instruction::SetModType(text(raw, "value")?)),
        "attribute" => Some(Instruction::Attribute {
            key: text(raw, "key")?,
            value: raw.get("value").cloned().unwrap_or(Value::Null),
        }),
        "iniedit" => Some(Instruction::IniEdit {
            destination: text(raw, "destination")?,
            section: text(raw, "section")?,
            key: text(raw, "key")?,
            value: text(raw, "value").unwrap_or_default(),
        }),
        _ => None,
    };
    if instruction.is_none() {
        // `submodule`, `rule`, `enableallplugins` (or a field missing).
        tracing::warn!(kind, "override instruction not supported, ignored");
    }
    instruction
}

/// Upstream's instruction type names.
fn type_name(i: &Instruction) -> &'static str {
    match i {
        Instruction::Copy { .. } => "copy",
        Instruction::MkDir { .. } => "mkdir",
        Instruction::GenerateFile { .. } => "generatefile",
        Instruction::SetModType(_) => "setmodtype",
        Instruction::Attribute { .. } => "attribute",
        Instruction::Error { .. } => "error",
        Instruction::IniEdit { .. } => "iniedit",
        Instruction::Submodule { .. } => "submodule",
    }
}

/// Upstream's key, `(source ?? type).toUpperCase()` (an error's source is
/// its message); `\` and `/` alike.
fn key(i: &Instruction) -> String {
    match i {
        Instruction::Copy { source, .. } => paths::normalize(source),
        Instruction::Error { message, .. } => message.clone(),
        other => type_name(other).to_string(),
    }
    .to_uppercase()
}

/// Upstream `modTypeExists`.
fn mod_type_exists(game: &dyn GameSupport, id: &str) -> bool {
    !id.is_empty() && game.mod_types().iter().any(|t| t.id == id)
}

/// Upstream `processInstructions`: each instruction with an override's key
/// is replaced by it; overrides with a new key are added after, except a
/// copy to a destination already written (its source is likely wrong) and
/// a mod type the game doesn't have.
pub fn merge(instructions: Vec<Instruction>, overrides: Vec<Instruction>, game: &dyn GameSupport) -> Vec<Instruction> {
    if overrides.is_empty() {
        return instructions;
    }
    let known_type = |i: &Instruction| match i {
        Instruction::SetModType(t) => mod_type_exists(game, t),
        _ => true,
    };
    let mut by_key: HashMap<String, &Instruction> = HashMap::new();
    for o in &overrides {
        if known_type(o) {
            by_key.insert(key(o), o);
        } else {
            tracing::warn!(instruction = ?o, "mod type does not exist");
        }
    }
    let mut out: Vec<Instruction> = instructions
        .into_iter()
        .map(|i| match by_key.get(&key(&i)) {
            Some(o) => {
                tracing::debug!(key = key(&i), "overriding instruction");
                (*o).clone()
            }
            None => i,
        })
        .collect();
    let existing: HashSet<String> = out.iter().map(key).collect();
    for o in overrides {
        if let Instruction::Copy { destination, .. } = &o {
            let written = out
                .iter()
                .any(|i| matches!(i, Instruction::Copy { destination: d, .. } if d.replace('\\', "/") == *destination));
            if written {
                continue;
            }
        }
        if !existing.contains(&key(&o)) && known_type(&o) {
            out.push(o);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn copy(source: &str, destination: &str) -> Instruction {
        Instruction::Copy { source: source.into(), destination: destination.into() }
    }

    #[test]
    fn the_file_is_found_by_its_exact_name() {
        let files = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(has_override_file(&files(&["a.esp", "sub/vortex_override_instructions.json"])));
        assert!(!has_override_file(&files(&["Vortex_Override_Instructions.json", "vortex_override_instructions.json/"])));

        let mut instructions = vec![copy("Data/a.esp", "a.esp")];
        ensure_copied(&files(&["Data/a.esp", OVERRIDE_INSTRUCTIONS_FILENAME]), &mut instructions);
        assert_eq!(instructions[1], copy(OVERRIDE_INSTRUCTIONS_FILENAME, OVERRIDE_INSTRUCTIONS_FILENAME));
        // Not twice.
        ensure_copied(&files(&["Data/a.esp", OVERRIDE_INSTRUCTIONS_FILENAME]), &mut instructions);
        assert_eq!(instructions.len(), 2);
    }

    #[test]
    fn the_file_is_read_and_not_installed() {
        let tmp = tempfile::tempdir().unwrap();
        let file = json!([
            {"type": "copy", "source": "Data\\a.esp", "destination": "Data/a.esp"},
            {"type": "generatefile", "destination": "evil.bat", "data": "x"},
            {"type": "error", "source": "no"},
            {"type": "setmodtype", "value": "dinput"},
            {"type": "rule", "rule": {}},
        ]);
        std::fs::write(tmp.path().join(OVERRIDE_INSTRUCTIONS_FILENAME), file.to_string()).unwrap();
        let mut instructions = vec![copy("Data/a.esp", "a.esp"), copy(OVERRIDE_INSTRUCTIONS_FILENAME, OVERRIDE_INSTRUCTIONS_FILENAME)];
        let overrides = take(tmp.path(), &mut instructions);
        assert_eq!(instructions, [copy("Data/a.esp", "a.esp")]);
        assert_eq!(overrides, [copy("Data/a.esp", "Data/a.esp"), Instruction::SetModType("dinput".into())]);

        // A broken file: no overrides, still not installed.
        std::fs::write(tmp.path().join(OVERRIDE_INSTRUCTIONS_FILENAME), "{ not json").unwrap();
        let mut instructions = vec![copy(OVERRIDE_INSTRUCTIONS_FILENAME, OVERRIDE_INSTRUCTIONS_FILENAME)];
        assert!(take(tmp.path(), &mut instructions).is_empty());
        assert!(instructions.is_empty());
    }

    #[test]
    fn overrides_replace_and_add() {
        let game = crate::games::by_id("skyrimse").unwrap();
        let instructions = vec![
            copy("Data/a.esp", "a.esp"),
            copy("Data/b.esp", "b.esp"),
            Instruction::MkDir { destination: "x".into() },
        ];
        let overrides = vec![
            // Same source (any case, either slash): replaces.
            copy("DATA\\A.ESP", "Data/a.esp"),
            // A new source to a destination already written: skipped.
            copy("other/b.esp", "b.esp"),
            // New: added.
            copy("extra/c.txt", "c.txt"),
            Instruction::SetModType("no-such-type".into()),
            Instruction::SetModType("dinput".into()),
        ];
        let merged = merge(instructions, overrides, game.as_ref());
        assert_eq!(
            merged,
            [
                copy("DATA\\A.ESP", "Data/a.esp"),
                copy("Data/b.esp", "b.esp"),
                Instruction::MkDir { destination: "x".into() },
                copy("extra/c.txt", "c.txt"),
                Instruction::SetModType("dinput".into()),
            ]
        );
    }
}
