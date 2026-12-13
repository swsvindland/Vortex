//! Port of `installer.redmod.ts` (and the `REDmodInfo` decoder from
//! `installers.types.ts`): REDmods in `mods/<name>/` with an `info.json`.
//!
//! Each REDmod's `info.json` is read from disk to learn its name, which
//! decides the destination folder (`mods/<name>`, dots replaced by `_`).

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};

use super::super::filetree::{FILETREE_ROOT, FileTree, any};
use super::super::layouts::{
    ARCHIVE_MOD_XL_EXTENSION, REDMOD_ARCHIVES_DIRNAME, REDMOD_ARCHIVES_VALID_EXTENSIONS,
    REDMOD_BASEDIR, REDMOD_CUSTOMSOUNDS_DIRNAME, REDMOD_CUSTOMSOUNDS_VALID_EXTENSIONS,
    REDMOD_INFO_FILENAME, REDMOD_SCRIPTS_DIRNAME, REDMOD_SCRIPTS_MODDED_DIR,
    REDMOD_SCRIPTS_VALID_EXTENSIONS, REDMOD_SCRIPTS_VALID_SUBDIR_NAMES, REDMOD_SUBTYPE_DIRNAMES,
    REDMOD_TWEAKS_DIRNAME, REDMOD_TWEAKS_VALID_EXTENSIONS, REDMOD_TWEAKS_VALID_SUBDIRS,
};
use super::super::paths;
use super::super::shared::{
    Env, InstallerType, ModInfo, attribute, copy_moved, destination_of, mkdirs, warning,
};
use crate::install::Instruction;

const ME: InstallerType = InstallerType::Redmod;

/// `ModAttributeKey`.
pub(crate) const ATTR_MOD_TYPE: &str = "V2077_mod_attr_mod_type";
const ATTR_REDMOD_INFO: &str = "V2077_mod_attr_redmod_info";
pub(crate) const ATTR_REDMOD_INFO_ARRAY: &str = "V2077_mod_attr_redmod_info_array";
/// `ModType.REDmod`.
pub(crate) const MOD_TYPE_REDMOD: &str = "V2077_REDmod";

/// `REDmodAudioType`.
const AUDIO_TYPES: &[&str] = &[
    "mod_skip",
    "mod_sfx_2d",
    "mod_sfx_city",
    "mod_sfx_low_occlusion",
    "mod_sfx_occlusion",
    "mod_sfx_radio",
    "mod_sfx_room",
    "mod_sfx_street",
    "mod_sfx_ui",
];

/// The parts of a REDmod `info.json` the installer uses.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RedmodInfo {
    pub name: String,
    pub version: String,
    /// `type` of every `customSounds` entry.
    pub custom_sound_types: Vec<String>,
}

/// `decodeREDmodInfo` (io-ts `REDmodInfoType`): `name` and `version` are
/// required strings; `description` and `customSounds` are optional, but must
/// have the right shape when present.
pub(crate) fn decode_redmod_info(json: &Value) -> Result<RedmodInfo> {
    let object = json
        .as_object()
        .ok_or_else(|| anyhow!("Failed to decode REDmod info: not an object"))?;
    let string = |key: &str| object.get(key).and_then(Value::as_str).map(str::to_string);
    let name = string("name")
        .ok_or_else(|| anyhow!("Failed to decode REDmod info: `name` must be a string"))?;
    let version = string("version")
        .ok_or_else(|| anyhow!("Failed to decode REDmod info: `version` must be a string"))?;
    if object.get("description").is_some_and(|d| !d.is_string()) {
        bail!("Failed to decode REDmod info: `description` must be a string");
    }
    let mut custom_sound_types = Vec::new();
    if let Some(sounds) = object.get("customSounds") {
        let sounds = sounds.as_array().ok_or_else(|| {
            anyhow!("Failed to decode REDmod info: `customSounds` must be an array")
        })?;
        for sound in sounds {
            let valid = sound.get("name").is_some_and(Value::is_string)
                && sound
                    .get("type")
                    .and_then(Value::as_str)
                    .is_some_and(|t| AUDIO_TYPES.contains(&t))
                && sound.get("file").is_none_or(Value::is_string)
                && sound.get("gain").is_none_or(Value::is_number)
                && sound.get("pitch").is_none_or(Value::is_number);
            if !valid {
                bail!("Failed to decode REDmod info: invalid customSounds entry {sound}");
            }
            custom_sound_types.push(sound["type"].as_str().unwrap_or_default().to_string());
        }
    }
    Ok(RedmodInfo {
        name,
        version,
        custom_sound_types,
    })
}

//
// Matchers and detection
//

fn is_info_json(file: &str) -> bool {
    paths::path_eq(REDMOD_INFO_FILENAME, paths::basename(file))
}

fn has_extension_in(file: &str, extensions: &[&str]) -> bool {
    paths::path_in(extensions, paths::extname(file))
}

fn has_any_subtype_dir(tree: &FileTree, dir: &str) -> bool {
    tree.subdir_names_in(dir)
        .iter()
        .any(|name| paths::path_in(REDMOD_SUBTYPE_DIRNAMES, name))
}

fn named_dirs(tree: &FileTree) -> Vec<String> {
    tree.find_direct_subdirs_with_some(FILETREE_ROOT, is_info_json)
        .into_iter()
        .filter(|dir| has_any_subtype_dir(tree, dir))
        .collect()
}

fn detect_canon_layout(tree: &FileTree) -> bool {
    tree.dir_in_tree(REDMOD_BASEDIR)
}

fn detect_named_layout(tree: &FileTree) -> bool {
    !named_dirs(tree).is_empty()
}

fn detect_toplevel_layout(tree: &FileTree) -> bool {
    tree.dir_with_some_in(FILETREE_ROOT, is_info_json) && has_any_subtype_dir(tree, FILETREE_ROOT)
}

/// `detectREDmodLayout`.
pub(super) fn detect_layout(tree: &FileTree) -> bool {
    detect_canon_layout(tree) || detect_named_layout(tree) || detect_toplevel_layout(tree)
}

/// Every folder under `mods/` must be a REDmod.
fn canon_mod_dirs(tree: &FileTree) -> Result<Vec<String>> {
    let valid = tree.find_direct_subdirs_with_some(REDMOD_BASEDIR, is_info_json);
    let valid_refs: Vec<&str> = valid.iter().map(String::as_str).collect();
    let invalid: Vec<String> = tree
        .subdirs_in(REDMOD_BASEDIR)
        .into_iter()
        .filter(|dir| !paths::path_in(&valid_refs, dir))
        .collect();
    if !invalid.is_empty() {
        bail!(
            "{ME}: Canon Layout: these directories don't look like valid REDmods: {}",
            invalid.join(", ")
        );
    }
    Ok(valid)
}

#[derive(Clone, Copy, PartialEq)]
enum Layout {
    Canon,
    Named,
    Toplevel,
}

fn mod_dirs(tree: &FileTree, layout: Layout) -> Result<Vec<String>> {
    match layout {
        Layout::Canon => canon_mod_dirs(tree),
        Layout::Named => Ok(named_dirs(tree)),
        Layout::Toplevel => Ok(vec![FILETREE_ROOT.to_string()]),
    }
}

fn detect(tree: &FileTree, layout: Layout) -> bool {
    match layout {
        Layout::Canon => detect_canon_layout(tree),
        Layout::Named => detect_named_layout(tree),
        Layout::Toplevel => detect_toplevel_layout(tree),
    }
}

//
// One REDmod
//

struct SingleMod<'a> {
    info: RedmodInfo,
    source_dir: &'a str,
    dest_dir: String,
    tree: &'a FileTree,
}

impl SingleMod<'_> {
    fn moved(&self, files: &[String]) -> Vec<Instruction> {
        copy_moved(self.source_dir, &self.dest_dir, files)
    }

    fn archives(&self) -> Vec<Instruction> {
        let dir = paths::join(&[self.source_dir, REDMOD_ARCHIVES_DIRNAME]);
        let is_archive = |f: &str| has_extension_in(f, REDMOD_ARCHIVES_VALID_EXTENSIONS);
        let placed = self.tree.files_in(&dir, is_archive);
        let all = self.tree.files_under(&dir, is_archive);
        let in_subdirs = all.len() != placed.len();
        let multiple = placed.len() > 1;
        let has_xl = placed.iter().any(|f| f.ends_with(ARCHIVE_MOD_XL_EXTENSION));

        let mut instructions = self.moved(&all);
        if in_subdirs || (multiple && !has_xl) {
            // Upstream shows "Mod Installed But May Need Manual Adjustment!" and continues.
            let mut reasons = Vec::new();
            if in_subdirs {
                reasons.push("there are *.archive files in subdirectories, the game only reads mods/[mod name]/archives");
            }
            if multiple {
                reasons.push(
                    "there's more than one top-level *.archive, you might be expected to pick some",
                );
            }
            instructions.push(warning(format!(
                "Mod Installed But May Need Manual Adjustment! {}",
                reasons.join("; ")
            )));
        }
        instructions
    }

    fn custom_sounds(&self) -> Result<Vec<Instruction>> {
        let dir = paths::join(&[self.source_dir, REDMOD_CUSTOMSOUNDS_DIRNAME]);
        let files = self.tree.files_under(&dir, |f| {
            has_extension_in(f, REDMOD_CUSTOMSOUNDS_VALID_EXTENSIONS)
        });
        let declared = &self.info.custom_sound_types;
        let skipped = declared.iter().filter(|t| *t == "mod_skip").count();
        let requires_sound_files = skipped != declared.len();
        let has_sound_files = !files.is_empty();
        if requires_sound_files != has_sound_files {
            bail!(
                "customSounds sublayout: {{\"soundFilesRequiredPresent\": {requires_sound_files}, \"hasSoundFiles\": {has_sound_files}}}!"
            );
        }
        let instructions = self.moved(&files);
        // Only skipped sounds still need the folder to exist.
        if !declared.is_empty() && skipped == declared.len() && instructions.is_empty() {
            return Ok(mkdirs(&[&paths::join(&[
                &self.dest_dir,
                REDMOD_CUSTOMSOUNDS_DIRNAME,
            ])]));
        }
        Ok(instructions)
    }

    /// Files of one kind must sit in one of the folders the game reads.
    fn in_valid_subdirs(
        &self,
        dirname: &str,
        extensions: &[&str],
        valid_subdirs: &[&str],
        what: &str,
    ) -> Result<Vec<Instruction>> {
        let dir = paths::join(&[self.source_dir, dirname]);
        let matches = |f: &str| has_extension_in(f, extensions);
        let all = self.tree.files_under(&dir, matches);
        let valid: Vec<String> = valid_subdirs
            .iter()
            .flat_map(|sub| self.tree.files_under(&paths::join(&[&dir, sub]), matches))
            .collect();
        if all.len() != valid.len() {
            let valid_refs: Vec<&str> = valid.iter().map(String::as_str).collect();
            let invalid: Vec<&str> = all
                .iter()
                .map(String::as_str)
                .filter(|f| !paths::path_in(&valid_refs, f))
                .collect();
            bail!(
                "{what}: these files don't look like valid REDmod {}: {}",
                dirname,
                invalid.join(", ")
            );
        }
        Ok(self.moved(&all))
    }

    fn info_json(&self) -> Vec<Instruction> {
        self.moved(&[paths::join(&[self.source_dir, REDMOD_INFO_FILENAME])])
    }

    /// Anything else in the mod folder comes along.
    fn extra_files(&self) -> Vec<Instruction> {
        let mut files = self.tree.files_in(self.source_dir, |f| !is_info_json(f));
        for subdir in self.tree.subdir_names_in(self.source_dir) {
            if !paths::path_in(REDMOD_SUBTYPE_DIRNAMES, &subdir) {
                files.extend(
                    self.tree
                        .files_under(&paths::join(&[self.source_dir, &subdir]), any),
                );
            }
        }
        self.moved(&files)
    }

    fn info_attribute(&self, mod_info: &ModInfo) -> Instruction {
        attribute(
            ATTR_REDMOD_INFO,
            json!({
                "name": self.info.name,
                "version": self.info.version,
                // Upstream stores Windows paths here (`mods\Foo`); kept for collections.
                "relativePath": paths::strip_trailing_sep(&self.dest_dir).replace('/', "\\"),
                "vortexModId": mod_info.id,
            }),
        )
    }

    /// `validateCompleteSingleREDmodInstructions`: an info.json alone isn't a mod.
    fn validate(&self, instructions: Vec<Instruction>) -> Result<Vec<Instruction>> {
        let destinations: Vec<&str> = instructions.iter().filter_map(destination_of).collect();
        let installed = FileTree::from_paths(&destinations);
        let has_subtype_dir = has_any_subtype_dir(&installed, &self.dest_dir);
        let sounds_placeholder = paths::join(&[&self.dest_dir, REDMOD_CUSTOMSOUNDS_DIRNAME]);
        let has_placeholder = destinations
            .iter()
            .any(|d| paths::path_eq(d, &sounds_placeholder));
        if !(has_subtype_dir || has_placeholder) {
            bail!(
                "REDmods require at least one mod file or placeholder in addition to an info.json, mod seems invalid based on these final instructions: {instructions:?}"
            );
        }
        Ok(instructions)
    }
}

fn read_info_json(env: &Env, mod_dir: &str) -> Result<RedmodInfo> {
    let relative = paths::join(&[mod_dir, REDMOD_INFO_FILENAME]);
    let decoded = env
        .read_to_string(&relative)
        .and_then(|content| Ok(serde_json::from_str::<Value>(&content)?))
        .and_then(|json| decode_redmod_info(&json));
    let mut info = decoded.with_context(|| format!("Error decoding {relative}"))?;
    // `fixAnyInfoJsonProblems`: an empty version is replaced by the mod's.
    if info.version.is_empty() {
        info.version = env.mod_info.version.clone();
    }
    Ok(info)
}

fn single_mod_instructions(env: &Env, mod_dir: &str) -> Result<Vec<Instruction>> {
    let info = read_info_json(env, mod_dir)?;
    // REDmod can't handle dots in folder names.
    let dest_dir = paths::join(&[REDMOD_BASEDIR, &info.name]).replace('.', "_");
    let single = SingleMod {
        info,
        source_dir: mod_dir,
        dest_dir,
        tree: env.tree,
    };

    let mut instructions = single.archives();
    instructions.extend(single.custom_sounds()?);
    instructions.extend(single.in_valid_subdirs(
        REDMOD_SCRIPTS_DIRNAME,
        REDMOD_SCRIPTS_VALID_EXTENSIONS,
        REDMOD_SCRIPTS_VALID_SUBDIR_NAMES,
        "Script sublayout",
    )?);
    instructions.extend(single.in_valid_subdirs(
        REDMOD_TWEAKS_DIRNAME,
        REDMOD_TWEAKS_VALID_EXTENSIONS,
        REDMOD_TWEAKS_VALID_SUBDIRS,
        "Tweak Layout",
    )?);
    instructions.extend(single.info_json());
    instructions.extend(single.extra_files());
    instructions.push(single.info_attribute(env.mod_info));
    single.validate(instructions)
}

/// `instructionsForLayoutsPipeline`: every REDmod of the first matching
/// layout, then the `r6/cache/modded` folder and the mod's attributes.
fn instructions_for_layouts(env: &Env, allowed: &[Layout]) -> Result<Vec<Instruction>> {
    let layout = allowed
        .iter()
        .copied()
        .find(|layout| detect(env.tree, *layout))
        .ok_or_else(|| anyhow!("{ME}: No REDmod layout found! This shouldn't happen, we already tested we should handle this!"))?;

    let mut instructions = Vec::new();
    for dir in mod_dirs(env.tree, layout)? {
        instructions.extend(single_mod_instructions(env, &dir)?);
    }
    instructions.extend(mkdirs(&[REDMOD_SCRIPTS_MODDED_DIR]));
    instructions.push(attribute(ATTR_MOD_TYPE, json!(MOD_TYPE_REDMOD)));

    // Gather every REDmod's info into one attribute.
    let (infos, mut others): (Vec<Instruction>, Vec<Instruction>) = instructions
        .into_iter()
        .partition(|i| matches!(i, Instruction::Attribute { key, .. } if key == ATTR_REDMOD_INFO));
    let infos: Vec<Value> = infos
        .into_iter()
        .filter_map(|i| match i {
            Instruction::Attribute { mut value, .. } => Some(value["data"].take()),
            _ => None,
        })
        .collect();
    others.push(attribute(ATTR_REDMOD_INFO_ARRAY, Value::Array(infos)));
    Ok(others)
}

pub(super) fn test(env: &Env) -> Result<bool> {
    Ok(detect_layout(env.tree))
}

pub(super) fn install(env: &Env) -> Result<Vec<Instruction>> {
    instructions_for_layouts(env, &[Layout::Canon, Layout::Named, Layout::Toplevel]).map_err(
        |err| {
            tracing::error!("{ME}: Didn't Find Expected REDmod Installation! Error: {err:#}");
            anyhow!("Didn't Find Expected REDmod Installation!")
        },
    )
}

//
// MultiType
//

/// `detectAllowedREDmodLayoutsForMultitype`: only `mods/<name>/`.
pub(super) fn detect_allowed_layouts_for_multitype(tree: &FileTree) -> bool {
    detect_canon_layout(tree)
}

/// `redmodAllowedInstructionsForMultitype`.
pub(super) fn allowed_instructions_for_multitype(env: &Env) -> Result<Vec<Instruction>> {
    if !detect_allowed_layouts_for_multitype(env.tree) {
        return Ok(Vec::new());
    }
    instructions_for_layouts(env, &[Layout::Canon])
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{copies, env, mod_info, pair, tree, write_files};
    use super::*;

    const INFO: &str = r#"{ "name": "Foo.Bar", "version": "1.2", "customSounds": [] }"#;

    #[test]
    fn canon_redmod_with_archives_and_scripts() {
        let dir = tempfile::tempdir().unwrap();
        write_files(dir.path(), &[("mods/FooRedmod/info.json", INFO)]);
        let info = mod_info();
        let t = tree(&[
            "mods/FooRedmod/info.json",
            "mods/FooRedmod/archives/Foo.archive",
            "mods/FooRedmod/scripts/exec/foo.script",
            "mods/FooRedmod/readme.txt",
        ]);
        let e = env(&t, &info, dir.path());
        assert!(test(&e).unwrap());
        let instructions = install(&e).unwrap();
        assert_eq!(
            copies(&instructions),
            vec![
                pair(
                    "mods/FooRedmod/archives/Foo.archive",
                    "mods/Foo_Bar/archives/Foo.archive"
                ),
                pair(
                    "mods/FooRedmod/scripts/exec/foo.script",
                    "mods/Foo_Bar/scripts/exec/foo.script"
                ),
                pair("mods/FooRedmod/info.json", "mods/Foo_Bar/info.json"),
                pair("mods/FooRedmod/readme.txt", "mods/Foo_Bar/readme.txt"),
            ]
        );
        let tail = &instructions[instructions.len() - 3..];
        assert_eq!(
            tail[0],
            Instruction::MkDir {
                destination: "r6/cache/modded".into()
            }
        );
        assert_eq!(tail[1], attribute(ATTR_MOD_TYPE, json!("V2077_REDmod")));
        assert_eq!(
            tail[2],
            attribute(
                ATTR_REDMOD_INFO_ARRAY,
                json!([{ "name": "Foo.Bar", "version": "1.2", "relativePath": "mods\\Foo_Bar", "vortexModId": "Foo (V2077)" }])
            )
        );
    }

    #[test]
    fn named_and_toplevel_layouts() {
        let dir = tempfile::tempdir().unwrap();
        write_files(
            dir.path(),
            &[
                ("Foo/info.json", r#"{"name":"Foo","version":""}"#),
                ("info.json", r#"{"name":"Top","version":"2"}"#),
            ],
        );
        let info = mod_info();

        let named = tree(&[
            "Foo/info.json",
            "Foo/tweaks/base/gameplay/static_data/foo.tweak",
        ]);
        let instructions = install(&env(&named, &info, dir.path())).unwrap();
        assert!(copies(&instructions).contains(&pair(
            "Foo/tweaks/base/gameplay/static_data/foo.tweak",
            "mods/Foo/tweaks/base/gameplay/static_data/foo.tweak"
        )));
        let Some(Instruction::Attribute { value, .. }) = instructions.last() else {
            panic!()
        };
        assert_eq!(value["data"][0]["version"], "0.0.1-V2077");

        let toplevel = tree(&["info.json", "archives/Top.archive"]);
        let instructions = install(&env(&toplevel, &info, dir.path())).unwrap();
        assert!(copies(&instructions).contains(&pair(
            "archives/Top.archive",
            "mods/Top/archives/Top.archive"
        )));
    }

    #[test]
    fn rejects_invalid_redmods() {
        let dir = tempfile::tempdir().unwrap();
        write_files(dir.path(), &[("mods/Foo/info.json", INFO)]);
        let info = mod_info();

        let info_only = tree(&["mods/Foo/info.json"]);
        assert_eq!(
            install(&env(&info_only, &info, dir.path()))
                .unwrap_err()
                .to_string(),
            "Didn't Find Expected REDmod Installation!"
        );

        let bad_script = tree(&["mods/Foo/info.json", "mods/Foo/scripts/foo.script"]);
        assert!(
            instructions_for_layouts(&env(&bad_script, &info, dir.path()), &[Layout::Canon])
                .is_err()
        );

        let stray_dir = tree(&[
            "mods/Foo/info.json",
            "mods/Foo/archives/a.archive",
            "mods/Bar/x.archive",
        ]);
        let err = instructions_for_layouts(&env(&stray_dir, &info, dir.path()), &[Layout::Canon])
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("don't look like valid REDmods: mods/Bar")
        );
    }

    #[test]
    fn decodes_info_json_strictly() {
        assert!(decode_redmod_info(&json!({ "name": "a", "version": "1" })).is_ok());
        assert!(decode_redmod_info(&json!({ "name": "a" })).is_err());
        assert!(
            decode_redmod_info(&json!({ "name": "a", "version": "1", "description": null }))
                .is_err()
        );
        assert!(decode_redmod_info(&json!({ "name": "a", "version": "1", "customSounds": [{ "name": "x", "type": "bogus" }] })).is_err());
        let skipped = decode_redmod_info(&json!({ "name": "a", "version": "1", "customSounds": [{ "name": "x", "type": "mod_skip" }] })).unwrap();
        assert_eq!(skipped.custom_sound_types, vec!["mod_skip"]);
    }
}
