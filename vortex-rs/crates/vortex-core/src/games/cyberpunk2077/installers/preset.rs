//! Port of `installer.preset.ts`: character presets for CyberCAT and the
//! Appearance Change Unlocker. Presets outside the canonical folders are
//! recognised by their content, read from disk.

use std::sync::LazyLock;

use anyhow::{Result, bail};
use regex::Regex;
use serde_json::Value;

use super::super::filetree::{FILETREE_ROOT, FileTree};
use super::super::layouts::{
    PRESET_MOD_CYBERCAT_BASEDIR, PRESET_MOD_CYBERCAT_REQUIRED_KEYS, PRESET_MOD_EXTENSION,
    PRESET_MOD_UNLOCKER_BASEDIR, PRESET_MOD_UNLOCKER_FEMDIR, PRESET_MOD_UNLOCKER_MASCDIR,
    PRESET_MOD_UNLOCKER_REQUIRED_MATCH_FEM, PRESET_MOD_UNLOCKER_REQUIRED_MATCH_MASC,
};
use super::super::paths;
use super::super::shared::{
    Env, InstallerType, Maybe, copy_pairs, copy_same, fallback_or_fail_on_unresolvable_layout,
};
use crate::install::Instruction;

const CYBERCAT: &str = "PresetLayout.CyberCAT";
const UNLOCKER: &str = "PresetLayout.Unlocker";
const AC_LEGACY: &str = "PresetLayout.ACLegacy";
const TOPLEVEL: &str = "PresetLayout.Toplevel";

static FEM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(PRESET_MOD_UNLOCKER_REQUIRED_MATCH_FEM).expect("valid regex"));
static MASC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(PRESET_MOD_UNLOCKER_REQUIRED_MATCH_MASC).expect("valid regex"));

fn is_preset(file: &str) -> bool {
    paths::extname(file) == PRESET_MOD_EXTENSION
}

/// `canonPrefixedPathByTypeIfActualPresetMod`. JSON with CyberCAT's keys is
/// a CyberCAT preset; anything else is an unlocker preset if its LocKeys
/// say so. Upstream only tries the female pattern when the file isn't JSON.
fn canon_dir_for_content(content: &str) -> Result<Option<&'static str>> {
    let by_json = match serde_json::from_str::<Value>(content) {
        Ok(json) => {
            let keys: Vec<String> = match json {
                Value::Object(object) => object.keys().cloned().collect(),
                Value::Null => bail!("Cannot convert undefined or null to object"),
                _ => Vec::new(),
            };
            let is_cybercat = keys.len() >= PRESET_MOD_CYBERCAT_REQUIRED_KEYS.len()
                && PRESET_MOD_CYBERCAT_REQUIRED_KEYS
                    .iter()
                    .all(|k| keys.iter().any(|key| key == k));
            is_cybercat.then_some(PRESET_MOD_CYBERCAT_BASEDIR)
        }
        Err(_) => FEM.is_match(content).then_some(PRESET_MOD_UNLOCKER_FEMDIR),
    };
    Ok(by_json.or_else(|| {
        MASC.is_match(content)
            .then_some(PRESET_MOD_UNLOCKER_MASCDIR)
    }))
}

/// `presetInstructionsFromDecodingUnknownPresets`: every preset in `dir` must decode.
fn decoded_layout(env: &Env, kind: &'static str, dir: &str) -> Result<Maybe> {
    let candidates = env.tree.files_in(dir, is_preset);
    let mut pairs = Vec::new();
    for file in &candidates {
        if let Some(target) = canon_dir_for_content(&env.read_to_string(file)?)? {
            pairs.push((file.clone(), paths::join(&[target, paths::basename(file)])));
        }
    }
    if pairs.is_empty() {
        return Ok(Maybe::NoMatch);
    }
    if pairs.len() != candidates.len() {
        return Ok(Maybe::Conflict);
    }
    Ok(Maybe::found(kind, copy_pairs(pairs)))
}

fn canon_layout(tree: &FileTree, kind: &'static str, dirs: &[&str]) -> Maybe {
    let files: Vec<String> = dirs
        .iter()
        .flat_map(|dir| tree.files_in(dir, is_preset))
        .collect();
    if files.is_empty() {
        return Maybe::NoMatch;
    }
    Maybe::found(kind, copy_same(&files))
}

pub(super) fn test(env: &Env) -> Result<bool> {
    Ok(env.tree.dir_with_some_under(FILETREE_ROOT, is_preset))
}

pub(super) fn install(env: &Env) -> Result<Vec<Instruction>> {
    let tree = env.tree;
    let mut selected = canon_layout(tree, CYBERCAT, &[PRESET_MOD_CYBERCAT_BASEDIR]);
    if selected == Maybe::NoMatch {
        selected = canon_layout(
            tree,
            UNLOCKER,
            &[PRESET_MOD_UNLOCKER_FEMDIR, PRESET_MOD_UNLOCKER_MASCDIR],
        );
    }
    if selected == Maybe::NoMatch {
        selected = decoded_layout(env, AC_LEGACY, PRESET_MOD_UNLOCKER_BASEDIR)?;
    }
    if selected == Maybe::NoMatch {
        selected = decoded_layout(env, TOPLEVEL, FILETREE_ROOT)?;
    }
    match selected {
        Maybe::Found(found) => Ok(found.instructions),
        Maybe::NoMatch | Maybe::Conflict => {
            fallback_or_fail_on_unresolvable_layout(InstallerType::Preset, tree)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{copies, env, mod_info, pair, tree, write_files};
    use super::*;

    const UNLOCKER_DIR: &str =
        "bin/x64/plugins/cyber_engine_tweaks/mods/AppearanceChangeUnlocker/character-presets";

    #[test]
    fn canonical_presets_install_as_is() {
        let info = mod_info();
        let file = format!("{UNLOCKER_DIR}/female/Valerie.preset");
        let t = tree(&[&file]);
        let e = env(&t, &info, std::path::Path::new("."));
        assert!(test(&e).unwrap());
        assert_eq!(copies(&install(&e).unwrap()), vec![pair(&file, &file)]);
    }

    #[test]
    fn loose_presets_are_placed_by_content() {
        let dir = tempfile::tempdir().unwrap();
        let cybercat = r#"{"DataExists":true,"Unknown1":0,"UnknownFirstBytes":"","FirstSection":{},"SecondSection":{},"ThirdSection":{},"StringTriples":[]}"#;
        write_files(
            dir.path(),
            &[
                ("Fem.preset", "x LocKey#14444638123505366956:1 y"),
                ("Masc.preset", "x LocKey#123:4 y"),
                ("Cat.preset", cybercat),
            ],
        );
        let info = mod_info();
        let t = tree(&["Fem.preset", "Masc.preset", "Cat.preset"]);
        let e = env(&t, &info, dir.path());
        assert!(test(&e).unwrap());
        assert_eq!(
            copies(&install(&e).unwrap()),
            vec![
                pair("Fem.preset", &format!("{UNLOCKER_DIR}/female/Fem.preset")),
                pair("Masc.preset", &format!("{UNLOCKER_DIR}/male/Masc.preset")),
                pair("Cat.preset", "V2077/presets/cybercat/Cat.preset"),
            ]
        );
    }
}
