//! Port of `installer.config.ini-reshade.ts`: plain INI tweaks and Reshade
//! presets (with their shaders).

use anyhow::{Result, bail};

use super::super::layouts::{
    CET_GLOBAL_INI, CET_MOD_CANONICAL_INIT_FILE, CONFIG_INI_MOD_BASEDIR, CONFIG_INI_MOD_EXTENSION,
    CONFIG_RESHADE_MOD_BASEDIR, CONFIG_RESHADE_MOD_SHADER_DIRNAME, REDS_MOD_CANONICAL_EXTENSION,
};
use super::super::paths;
use super::super::shared::{Env, copy_pairs};
use crate::install::Instruction;

/// Upstream treats a file as a Reshade preset unless `/^[\[#].+/` matches,
/// i.e. unless it starts with `[` or `#` and something else on that line.
/// Node keeps a UTF-8 BOM, so a BOM also means Reshade.
fn looks_like_reshade(content: &str) -> bool {
    let mut chars = content.chars();
    let starts_like_ini = matches!(chars.next(), Some('[' | '#'))
        && chars
            .next()
            .is_some_and(|c| !matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}'));
    !starts_like_ini
}

/// `testForReshadeFile`: only the first INI is examined.
fn is_reshade(env: &Env, ini_files: &[&String]) -> Result<bool> {
    let Some(first) = ini_files.first() else {
        // Upstream crashes joining an undefined path here (only `.INI` files, say).
        bail!(
            "{}: no {CONFIG_INI_MOD_EXTENSION} file to examine",
            super::super::shared::InstallerType::Ini
        );
    };
    Ok(looks_like_reshade(&env.read_to_string(first)?))
}

/// Everything up to the last `reshade-shaders` becomes `reshade-shaders`
/// (upstream's greedy `/.*reshade-shaders/`).
fn shader_relative_path(file: &str) -> String {
    match file.rfind(CONFIG_RESHADE_MOD_SHADER_DIRNAME) {
        Some(i) => file[i..].to_string(),
        None => file.to_string(),
    }
}

pub(super) fn test(env: &Env) -> Result<bool> {
    let files = env.tree.source_paths();
    if !files
        .iter()
        .any(|f| paths::extname(f).to_lowercase() == CONFIG_INI_MOD_EXTENSION)
    {
        return Ok(false);
    }
    // INI files inside a CET or Redscript mod are not ours.
    let in_cet_or_redscript_mod = files.iter().any(|f| {
        paths::basename(f).contains(CET_MOD_CANONICAL_INIT_FILE)
            || paths::extname(f) == REDS_MOD_CANONICAL_EXTENSION
    });
    let has_cet_global_ini = files.iter().any(|f| f == CET_GLOBAL_INI);
    Ok(!in_cet_or_redscript_mod && !has_cet_global_ini)
}

pub(super) fn install(env: &Env) -> Result<Vec<Instruction>> {
    let files = env.tree.source_paths();
    let ini_files: Vec<&String> = files
        .iter()
        .filter(|f| paths::extname(f) == CONFIG_INI_MOD_EXTENSION)
        .collect();
    let reshade = is_reshade(env, &ini_files)?;

    let base = if reshade {
        CONFIG_RESHADE_MOD_BASEDIR
    } else {
        CONFIG_INI_MOD_BASEDIR
    };
    let mut instructions = copy_pairs(
        ini_files
            .iter()
            .map(|f| ((*f).clone(), paths::join(&[base, paths::basename(f)]))),
    );

    if reshade {
        let shaders = files
            .iter()
            .filter(|f| f.contains(CONFIG_RESHADE_MOD_SHADER_DIRNAME) && !f.ends_with('/'));
        instructions.extend(copy_pairs(shaders.map(|f| {
            (
                f.clone(),
                paths::join(&[CONFIG_RESHADE_MOD_BASEDIR, &shader_relative_path(f)]),
            )
        })));
    }
    Ok(instructions)
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{copies, env, mod_info, pair, tree, write_files};
    use super::*;

    #[test]
    fn plain_ini_goes_to_engine_config() {
        let dir = tempfile::tempdir().unwrap();
        write_files(dir.path(), &[("Foo.ini", "[Rendering]\nFoo=1\n")]);
        let info = mod_info();
        let t = tree(&["Foo.ini"]);
        let e = env(&t, &info, dir.path());
        assert!(test(&e).unwrap());
        assert_eq!(
            copies(&install(&e).unwrap()),
            vec![pair("Foo.ini", "engine/config/platform/pc/Foo.ini")]
        );
    }

    #[test]
    fn reshade_preset_goes_to_bin_with_shaders() {
        let dir = tempfile::tempdir().unwrap();
        write_files(dir.path(), &[("Preset/Look.ini", "Techniques=SMAA\n")]);
        let info = mod_info();
        let t = tree(&["Preset/Look.ini", "Preset/reshade-shaders/Shaders/SMAA.fx"]);
        let e = env(&t, &info, dir.path());
        assert!(test(&e).unwrap());
        assert_eq!(
            copies(&install(&e).unwrap()),
            vec![
                pair("Preset/Look.ini", "bin/x64/Look.ini"),
                pair(
                    "Preset/reshade-shaders/Shaders/SMAA.fx",
                    "bin/x64/reshade-shaders/Shaders/SMAA.fx"
                ),
            ]
        );
    }

    #[test]
    fn not_for_cet_or_redscript_mods() {
        let info = mod_info();
        let t = tree(&[
            "bin/x64/plugins/cyber_engine_tweaks/mods/Foo/init.lua",
            "bin/x64/plugins/cyber_engine_tweaks/mods/Foo/x.ini",
        ]);
        assert!(!test(&env(&t, &info, std::path::Path::new("."))).unwrap());
        assert!(looks_like_reshade("\u{feff}[x]"));
        assert!(looks_like_reshade("[\n"));
        assert!(!looks_like_reshade("# comment"));
    }
}
