//! Port of `installer.amm.ts`: Appearance Menu Mod add-ons (custom
//! appearances, entities, poses, props, decor, locations, scripts, themes).
//!
//! Loose top-level `.lua`/`.json` files are recognised by their content,
//! so this installer reads them from disk, in its test as well.

use std::sync::LazyLock;

use anyhow::{Result, bail};
use regex::Regex;
use serde_json::Value;

use super::super::filetree::{FILETREE_ROOT, FileTree, any};
use super::super::layouts::{
    AMM_BASEDIR_PATH, AMM_MOD_APPEARANCES_REQUIRED_MATCHES, AMM_MOD_CUSTOM_APPEARANCES_CANON_DIR,
    AMM_MOD_CUSTOM_ENTITIES_CANON_DIR, AMM_MOD_CUSTOM_POSES_CANON_DIR,
    AMM_MOD_CUSTOM_PROPS_CANON_DIR, AMM_MOD_CUSTOMS_CANON_DIR, AMM_MOD_CUSTOMS_DIRNAME,
    AMM_MOD_DECOR_CANON_DIR, AMM_MOD_DECOR_REQUIRED_KEYS, AMM_MOD_ENTITIES_REQUIRED_MATCHES,
    AMM_MOD_LOCATION_REQUIRED_KEYS, AMM_MOD_LOCATIONS_CANON_DIR, AMM_MOD_POSES_REQUIRED_MATCHES,
    AMM_MOD_PROPS_REQUIRED_MATCHES, AMM_MOD_SCRIPT_REQUIRED_KEYS, AMM_MOD_SCRIPTS_CANON_DIR,
    AMM_MOD_THEME_REQUIRED_KEYS, AMM_MOD_THEMES_CANON_DIR, AMM_MOD_USERMOD_CANON_DIR,
    AMM_MOD_USERMOD_DIRNAME,
};
use super::super::paths;
use super::super::shared::{
    Env, InstallerType, Maybe, copy_moved, copy_pairs, copy_same,
    fallback_or_fail_on_unresolvable_layout, first_matching_layout,
};
use super::archive;
use crate::install::Instruction;

const CANON: &str = "AmmLayout.Canon";
const TOPLEVEL_CANON_SUBDIR: &str = "AmmLayout.ToplevelCanonSubdir";
const TOPLEVEL: &str = "AmmLayout.Toplevel";

fn is_lua(file: &str) -> bool {
    paths::extname(file) == ".lua"
}

fn is_json(file: &str) -> bool {
    paths::extname(file) == ".json"
}

fn is_amm_candidate(file: &str) -> bool {
    is_lua(file) || is_json(file)
}

/// Lua files are recognised by all of a set of patterns, JSON by keys.
static LUA_CONTENT_TO_PATH: LazyLock<Vec<(Vec<Regex>, &'static str)>> = LazyLock::new(|| {
    let compile = |patterns: &[&str]| {
        patterns
            .iter()
            .map(|p| Regex::new(p).expect("valid regex"))
            .collect()
    };
    vec![
        (
            compile(AMM_MOD_APPEARANCES_REQUIRED_MATCHES),
            AMM_MOD_CUSTOM_APPEARANCES_CANON_DIR,
        ),
        (
            compile(AMM_MOD_ENTITIES_REQUIRED_MATCHES),
            AMM_MOD_CUSTOM_ENTITIES_CANON_DIR,
        ),
        (
            compile(AMM_MOD_POSES_REQUIRED_MATCHES),
            AMM_MOD_CUSTOM_POSES_CANON_DIR,
        ),
        (
            compile(AMM_MOD_PROPS_REQUIRED_MATCHES),
            AMM_MOD_CUSTOM_PROPS_CANON_DIR,
        ),
    ]
});

const JSON_CONTENT_TO_PATH: &[(&[&str], &str)] = &[
    (AMM_MOD_DECOR_REQUIRED_KEYS, AMM_MOD_DECOR_CANON_DIR),
    (AMM_MOD_LOCATION_REQUIRED_KEYS, AMM_MOD_LOCATIONS_CANON_DIR),
    (AMM_MOD_SCRIPT_REQUIRED_KEYS, AMM_MOD_SCRIPTS_CANON_DIR),
    (AMM_MOD_THEME_REQUIRED_KEYS, AMM_MOD_THEMES_CANON_DIR),
];

/// `findAmmFiles`: everything in folders below `dir` that hold a match.
fn find_amm_files(tree: &FileTree, dir: &str, matcher: fn(&str) -> bool) -> Vec<String> {
    tree.find_all_subdirs_with_some(dir, matcher)
        .iter()
        .flat_map(|d| tree.files_under(d, any))
        .collect()
}

fn detect_toplevel_canon_subdir_layout(tree: &FileTree) -> bool {
    !tree
        .find_direct_subdirs_with_some(AMM_MOD_CUSTOMS_DIRNAME, is_lua)
        .is_empty()
        || !tree
            .find_direct_subdirs_with_some(AMM_MOD_USERMOD_DIRNAME, is_json)
            .is_empty()
}

/// `canonPrefixedPathByTypeIfActualAmmMod`: where a loose file belongs, if
/// it is an AMM file. Invalid JSON fails, as `JSON.parse` does upstream.
fn canon_dir_for_content(file: &str, content: &str) -> Result<Option<&'static str>> {
    if is_json(file) {
        let keys: Vec<String> = match serde_json::from_str::<Value>(content)? {
            Value::Object(object) => object.keys().cloned().collect(),
            Value::Null => bail!("Cannot convert undefined or null to object ({file})"),
            _ => Vec::new(),
        };
        let found = JSON_CONTENT_TO_PATH.iter().find(|(required, _)| {
            keys.len() >= required.len() && required.iter().all(|k| keys.iter().any(|key| key == k))
        });
        return Ok(found.map(|(_, dir)| *dir));
    }
    if is_lua(file) {
        let found = LUA_CONTENT_TO_PATH
            .iter()
            .find(|(required, _)| required.iter().all(|r| r.is_match(content)));
        return Ok(found.map(|(_, dir)| *dir));
    }
    Ok(None)
}

fn canon_layout(tree: &FileTree) -> Maybe {
    let mut files = find_amm_files(tree, AMM_MOD_CUSTOMS_CANON_DIR, is_lua);
    files.extend(find_amm_files(tree, AMM_MOD_USERMOD_CANON_DIR, is_json));
    if files.is_empty() {
        return Maybe::NoMatch;
    }
    // Unknown files in the AMM folder make the layout ambiguous.
    if files.len() != tree.subtree_from(AMM_BASEDIR_PATH).file_count() {
        return Maybe::Conflict;
    }
    let mut instructions = copy_same(&files);
    instructions.extend(archive::canon_instructions_allowed_in_other_types(tree));
    Maybe::found(CANON, instructions)
}

/// `Collabs/` and `User/` at the top move under the AMM folder.
fn toplevel_canon_subdir_layout(tree: &FileTree) -> Maybe {
    let mut files = find_amm_files(tree, AMM_MOD_CUSTOMS_DIRNAME, is_lua);
    files.extend(find_amm_files(tree, AMM_MOD_USERMOD_DIRNAME, is_json));
    if files.is_empty() {
        return Maybe::NoMatch;
    }
    let mut instructions = copy_moved(FILETREE_ROOT, AMM_BASEDIR_PATH, &files);
    instructions.extend(archive::extra_toplevel_instructions(tree));
    Maybe::found(TOPLEVEL_CANON_SUBDIR, instructions)
}

/// Loose top-level files, placed by what they contain. All must be AMM files.
fn toplevel_layout(env: &Env) -> Result<Maybe> {
    let candidates = env.tree.files_in(FILETREE_ROOT, is_amm_candidate);
    let mut pairs = Vec::new();
    for file in &candidates {
        let content = env.read_to_string(file)?;
        if let Some(dir) = canon_dir_for_content(file, &content)? {
            pairs.push((file.clone(), paths::join(&[dir, paths::basename(file)])));
        }
    }
    if pairs.is_empty() {
        return Ok(Maybe::NoMatch);
    }
    if pairs.len() != candidates.len() {
        return Ok(Maybe::Conflict);
    }
    let mut instructions = copy_pairs(pairs);
    instructions.extend(archive::extra_toplevel_instructions(env.tree));
    Ok(Maybe::found(TOPLEVEL, instructions))
}

pub(super) fn test(env: &Env) -> Result<bool> {
    let tree = env.tree;
    if tree.dir_in_tree(AMM_BASEDIR_PATH) || detect_toplevel_canon_subdir_layout(tree) {
        return Ok(true);
    }
    if tree.files_in(FILETREE_ROOT, is_amm_candidate).is_empty() {
        return Ok(false);
    }
    // Other mods have top-level .lua and .json files too, so look inside.
    Ok(matches!(toplevel_layout(env)?, Maybe::Found(_)))
}

pub(super) fn install(env: &Env) -> Result<Vec<Instruction>> {
    let tree = env.tree;
    let by_path = first_matching_layout(&[&|| canon_layout(tree), &|| {
        toplevel_canon_subdir_layout(tree)
    }]);
    let selected = match by_path {
        Maybe::Found(found) => Maybe::Found(found),
        Maybe::NoMatch | Maybe::Conflict => toplevel_layout(env)?,
    };
    match selected {
        Maybe::Found(found) => Ok(found.instructions),
        Maybe::NoMatch | Maybe::Conflict => {
            fallback_or_fail_on_unresolvable_layout(InstallerType::Amm, tree)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{copies, env, mod_info, pair, tree, write_files};
    use super::*;

    const AMM: &str = "bin/x64/plugins/cyber_engine_tweaks/mods/AppearanceMenuMod";

    #[test]
    fn canon_and_toplevel_subdir_layouts() {
        let info = mod_info();
        let canon_file = format!("{AMM}/Collabs/Custom Appearances/Foo.lua");
        let t = tree(&[&canon_file, "archive/pc/mod/Foo.archive"]);
        let e = env(&t, &info, std::path::Path::new("."));
        assert!(test(&e).unwrap());
        assert_eq!(
            copies(&install(&e).unwrap()),
            vec![
                pair(&canon_file, &canon_file),
                pair("archive/pc/mod/Foo.archive", "archive/pc/mod/Foo.archive")
            ]
        );

        let t = tree(&["User/Decor/Foo.json", "Foo.archive"]);
        let e = env(&t, &info, std::path::Path::new("."));
        assert!(test(&e).unwrap());
        assert_eq!(
            copies(&install(&e).unwrap()),
            vec![
                pair("User/Decor/Foo.json", &format!("{AMM}/User/Decor/Foo.json")),
                pair("Foo.archive", "archive/pc/mod/Foo.archive")
            ]
        );
    }

    #[test]
    fn loose_files_are_placed_by_content() {
        let dir = tempfile::tempdir().unwrap();
        write_files(
            dir.path(),
            &[
                (
                    "Npc.lua",
                    "return { modder = \"me\", unique_identifier = \"x\", entity_id = \"y\", appearances = {} }",
                ),
                ("Spot.json", r#"{ "x": 1, "y": 2, "z": 3, "yaw": 0 }"#),
                ("other.json", r#"{ "version": 1 }"#),
            ],
        );
        let info = mod_info();
        let t = tree(&["Npc.lua", "Spot.json"]);
        let e = env(&t, &info, dir.path());
        assert!(test(&e).unwrap());
        assert_eq!(
            copies(&install(&e).unwrap()),
            vec![
                pair(
                    "Npc.lua",
                    &format!("{AMM}/Collabs/Custom Appearances/Npc.lua")
                ),
                pair("Spot.json", &format!("{AMM}/User/Locations/Spot.json")),
            ]
        );

        let unrelated = tree(&["other.json"]);
        assert!(!test(&env(&unrelated, &info, dir.path())).unwrap());
    }
}
