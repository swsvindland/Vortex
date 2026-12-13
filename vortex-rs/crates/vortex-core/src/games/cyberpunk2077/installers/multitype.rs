//! Port of `installer.multitype.ts`: mods combining two or more kinds of
//! files in their canonical places (say CET + Redscript + archives).

use anyhow::{Result, bail};

use super::super::shared::{Env, InstallerType, Maybe, fallback_or_fail_on_unresolvable_layout};
use super::{
    archive, audioware, cet, config_json, config_xml, red4ext, redmod, redscript, tweak_xl,
};
use crate::install::Instruction;

const ME: InstallerType = InstallerType::MultiType;

pub(super) fn test(env: &Env) -> Result<bool> {
    let tree = env.tree;
    let kinds = [
        archive::detect_canon_layouts_allowed_externally(tree),
        audioware::detect_canon_layout(tree),
        config_json::detect_protected_layout(tree),
        config_xml::detect_allowed_layouts(tree),
        cet::detect_canon_layout(tree),
        redmod::detect_allowed_layouts_for_multitype(tree),
        redscript::detect_allowed_layouts(tree),
        red4ext::detect_canon_only_layout(tree),
        red4ext::detect_basedir_layout(tree),
        tweak_xl::detect_canon_layout(tree),
    ];
    Ok(kinds.iter().filter(|found| **found).count() > 1)
}

pub(super) fn install(env: &Env) -> Result<Vec<Instruction>> {
    let (tree, name) = (env.tree, env.mod_info.name.as_str());

    // The parts that may ask the user go first: a cancel stops everything.
    let mut instructions = Vec::new();
    for prompted in [
        config_json::allowed_in_multi_instructions(tree),
        config_xml::allowed_in_multi_instructions(tree),
    ] {
        let Some(prompted) = prompted else {
            bail!(
                "{ME}: user has canceled installation for some part of this mod. Can't proceed safely, canceling entirely."
            );
        };
        instructions.extend(prompted.instructions);
    }

    // Every matching one of these.
    for layout in [
        cet::lazy_layout(tree),
        red4ext::basedir_layout(name, tree),
        red4ext::canon_layout(tree),
    ] {
        if let Maybe::Found(found) = layout {
            instructions.extend(found.instructions);
        }
    }

    instructions.extend(tweak_xl::canon_instructions(tree));
    instructions.extend(audioware::canon_instructions(tree));
    instructions.extend(redscript::allowed_in_multi_instructions(name, tree));

    let redmod_instructions = match redmod::allowed_instructions_for_multitype(env) {
        Ok(found) => found,
        // `${err}` of a JS Error reads "Error: <message>".
        Err(err) => bail!("{ME}: REDmod instructions failed, canceling installation: Error: {err}"),
    };
    instructions.extend(archive::canon_instructions_allowed_in_other_types(tree));
    instructions.extend(redmod_instructions);

    if instructions.is_empty() {
        return fallback_or_fail_on_unresolvable_layout(ME, tree);
    }
    Ok(instructions)
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{copies, env, mod_info, pair, tree};
    use super::*;

    #[test]
    fn installs_every_part() {
        let info = mod_info();
        let t = tree(&[
            "bin/x64/plugins/cyber_engine_tweaks/mods/Foo/init.lua",
            "r6/scripts/Foo/foo.reds",
            "archive/pc/mod/Foo.archive",
            "r6/tweaks/Foo.yaml",
        ]);
        let e = env(&t, &info, std::path::Path::new("."));
        assert!(test(&e).unwrap());
        assert_eq!(
            copies(&install(&e).unwrap()),
            vec![
                pair(
                    "bin/x64/plugins/cyber_engine_tweaks/mods/Foo/init.lua",
                    "bin/x64/plugins/cyber_engine_tweaks/mods/Foo/init.lua"
                ),
                pair("r6/tweaks/Foo.yaml", "r6/tweaks/Foo.yaml"),
                pair("r6/scripts/Foo/foo.reds", "r6/scripts/Foo/foo.reds"),
                pair("archive/pc/mod/Foo.archive", "archive/pc/mod/Foo.archive"),
            ]
        );
    }

    #[test]
    fn one_kind_is_not_multitype() {
        let info = mod_info();
        let t = tree(&["r6/scripts/Foo/foo.reds"]);
        assert!(!test(&env(&t, &info, std::path::Path::new("."))).unwrap());
    }
}
