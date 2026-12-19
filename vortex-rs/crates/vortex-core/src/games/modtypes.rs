//! Mod types and installers several games share, from upstream's own
//! extensions: `modtype-bepinex` (BepInEx plugins for Unity games),
//! `modtype-umm` (Unity Mod Manager) and `modtype-dazip` (Dragon Age
//! add-ins). A game opts in by listing these in its mod types and installers.
//!
//! Not ported: downloading BepInEx or Unity Mod Manager when the game is
//! managed (upstream fetches them from Nexus Mods or GitHub); the user
//! installs them like any other mod.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use serde_json::json;

use super::ModType;
use super::generic::{copy, installer, node_extname, segments};
use crate::install::{InstallContext, Installer, Instruction, paths};

// ---------------------------------------------------------------------------
// BepInEx (`modtype-bepinex`), for games that call `bepinexAddGame`.

/// BepInEx's own files; an archive with more than 8 of them is BepInEx itself.
const BEPINEX_INJECTOR_FILES: &[&str] = &[
    "0Harmony.dll",
    "0Harmony.xml",
    "0Harmony20.dll",
    "BepInEx.dll",
    "BepInEx.Core.dll",
    "BepInEx.Preloader.Core.dll",
    "BepInEx.Preloader.Unity.dll",
    "BepInEx.Harmony.dll",
    "BepInEx.Harmony.xml",
    "BepInEx.Preloader.dll",
    "BepInEx.Preloader.xml",
    "BepInEx.xml",
    "HarmonyXInterop.dll",
    "Mono.Cecil.dll",
    "Mono.Cecil.Mdb.dll",
    "Mono.Cecil.Pdb.dll",
    "Mono.Cecil.Rocks.dll",
    "MonoMod.RuntimeDetour.dll",
    "MonoMod.RuntimeDetour.xml",
    "MonoMod.Utils.dll",
    "MonoMod.Utils.xml",
];
const BEPINEX_ROOT_DIRS: &[&str] = &["plugins", "config", "patchers"];
pub const BEPINEX_CONFIG: &str = "BepInEx/config/BepInEx.cfg";

fn game_root(game_dir: &Path) -> PathBuf {
    game_dir.to_path_buf()
}

/// BepInEx's mod types, for a game whose BepInEx is in the game folder.
pub fn bepinex_mod_types() -> Vec<ModType> {
    vec![
        // Assigned by the injector installer.
        ModType { id: "bepinex-injector", priority: 10, target: game_root, test: None },
        // Patchers can't be told from plugins, so only set by hand.
        ModType { id: "bepinex-patcher", priority: 11, target: |g| g.join("BepInEx").join("patchers"), test: None },
        ModType { id: "bepinex-root", priority: 12, target: |g| g.join("BepInEx"), test: Some(bepinex_root_test) },
        ModType { id: "bepinex-plugin", priority: 13, target: |g| g.join("BepInEx").join("plugins"), test: Some(bepinex_plugin_test) },
    ]
}

/// Copy destinations that have an extension.
fn file_destinations(instructions: &[Instruction]) -> impl Iterator<Item = &str> {
    instructions.iter().filter_map(|i| match i {
        Instruction::Copy { destination, .. } if !node_extname(destination).is_empty() => Some(destination.as_str()),
        _ => None,
    })
}

/// A mod with `plugins`, `patchers` or `config` at its top.
fn bepinex_root_test(instructions: &[Instruction]) -> bool {
    file_destinations(instructions).any(|d| {
        let segs = segments(d);
        segs.iter().position(|s| BEPINEX_ROOT_DIRS.iter().any(|r| s.eq_ignore_ascii_case(r))) == Some(0)
    })
}

/// A mod with a dll.
fn bepinex_plugin_test(instructions: &[Instruction]) -> bool {
    file_destinations(instructions).any(|d| node_extname(d) == ".dll")
}

/// BepInEx's installers; `config` is the `BepInEx.cfg` the injector gets.
pub fn bepinex_installers(config: &'static str) -> Vec<Arc<dyn Installer>> {
    vec![Arc::new(BepInExInjector { config }), installer("bepinex-root", 10, bepinex_root_supported, bepinex_root_install)]
}

/// BepInEx itself ("Bepis Injector Extensible").
struct BepInExInjector {
    config: &'static str,
}

impl Installer for BepInExInjector {
    fn id(&self) -> &str {
        "bepis-injector-extensible"
    }
    fn priority(&self) -> i32 {
        10
    }
    fn test(&self, files: &[String], _ctx: &InstallContext) -> Result<crate::install::Supported> {
        let matched = files
            .iter()
            .filter(|f| BEPINEX_INJECTOR_FILES.iter().any(|i| paths::file_name(f).eq_ignore_ascii_case(i)))
            .count();
        Ok(if matched > 8 { crate::install::Supported::yes() } else { crate::install::Supported::no() })
    }
    fn install(&self, files: &[String], _ctx: &InstallContext) -> Result<Vec<Instruction>> {
        // Files keep their path from the `BepInEx` folder's parent.
        let idx = files.iter().find_map(|f| f.split('/').position(|s| s == "BepInEx")).unwrap_or(0);
        let mut out = vec![
            Instruction::SetModType("bepinex-injector".into()),
            Instruction::Attribute { key: "customFileName".into(), value: json!("Bepis Injector Extensible") },
            Instruction::GenerateFile { destination: BEPINEX_CONFIG.into(), data: self.config.as_bytes().to_vec() },
        ];
        for f in files.iter().filter(|f| !paths::is_dir(f) && !node_extname(f).is_empty()) {
            let segs: Vec<&str> = f.split('/').collect();
            let destination = if idx > 0 && idx < segs.len() { segs[idx..].join("/") } else { f.clone() };
            // Upstream writes the config itself; the archive's copy would replace it.
            if destination.eq_ignore_ascii_case(BEPINEX_CONFIG) {
                continue;
            }
            out.push(copy(f, &destination));
        }
        Ok(out)
    }
}

fn bepinex_root_supported(files: &[String], _ctx: &InstallContext) -> bool {
    files.iter().any(|f| f.split('/').next().is_some_and(|s| BEPINEX_ROOT_DIRS.contains(&s)))
}

fn bepinex_root_install(files: &[String], _ctx: &InstallContext) -> Result<Vec<Instruction>> {
    let mut out: Vec<Instruction> = files.iter().filter(|f| !paths::is_dir(f)).map(|f| copy(f, f)).collect();
    out.push(Instruction::SetModType("bepinex-root".into()));
    Ok(out)
}

// ---------------------------------------------------------------------------
// Unity Mod Manager (`modtype-umm`), for games that call `ummAddGame`.

const UMM_EXE: &str = "UnityModManager.exe";

/// Unity Mod Manager runs from where it is installed; its mods are not
/// deployed (upstream's mod type has no path).
pub fn umm_mod_types() -> Vec<ModType> {
    vec![ModType { id: "umm", priority: 15, target: game_root, test: None }]
}

pub fn umm_installers() -> Vec<Arc<dyn Installer>> {
    vec![installer("umm-installer", 15, umm_supported, umm_install)]
}

fn umm_supported(files: &[String], _ctx: &InstallContext) -> bool {
    files.iter().any(|f| paths::file_name(f).eq_ignore_ascii_case(UMM_EXE))
}

fn umm_install(files: &[String], _ctx: &InstallContext) -> Result<Vec<Instruction>> {
    let exe = files.iter().find(|f| paths::file_name(f).eq_ignore_ascii_case(UMM_EXE)).context("no UnityModManager.exe")?;
    let idx = exe.len() - paths::file_name(exe).len();
    let mut out: Vec<Instruction> =
        files.iter().filter_map(|f| f.get(idx..).filter(|d| !d.is_empty()).map(|d| copy(f, d))).collect();
    out.push(Instruction::SetModType("umm".into()));
    out.push(Instruction::Attribute { key: "customFileName".into(), value: json!("Unity Mod Manager") });
    Ok(out)
}

/// Upstream's `findUnityModManager`: Unity Mod Manager's own installer
/// records where it is in the registry.
pub fn umm_installed() -> bool {
    super::generic::registry_value(true, "Software\\UnityModManager", "Path")
        .is_some_and(|p| Path::new(&p).join("UnityModManager.dll").is_file())
}

// ---------------------------------------------------------------------------
// Dragon Age add-ins (`modtype-dazip`).

const DA_MODULE_ERF_SUFFIX: &str = "_module.erf";

pub fn dazip_installers() -> Vec<Arc<dyn Installer>> {
    vec![installer("dazipOuter", 15, dazip_outer_supported, dazip_outer_install), installer("dazipInner", 15, dazip_inner_supported, dazip_inner_install)]
}

fn dazips(files: &[String]) -> impl Iterator<Item = &String> {
    files.iter().filter(|f| !paths::is_dir(f) && node_extname(f) == ".dazip")
}

fn dazip_outer_supported(files: &[String], _ctx: &InstallContext) -> bool {
    dazips(files).next().is_some()
}

/// An archive of `.dazip` files: each is unpacked and installed as an add-in
/// (upstream installs them as sub-modules of the mod).
fn dazip_outer_install(files: &[String], ctx: &InstallContext) -> Result<Vec<Instruction>> {
    let mut out = Vec::new();
    for (n, dazip) in dazips(files).enumerate() {
        let dir = format!("__vortex_dazip_{n}");
        crate::archive::extract(&ctx.extracted.join(dazip), &ctx.extracted.join(&dir))
            .with_context(|| format!("unpacking {dazip}"))?;
        let inner: Vec<String> = crate::install::pipeline::list_files(&ctx.extracted.join(&dir));
        if !dazip_inner_test(&inner) {
            anyhow::bail!("{dazip} is not a valid Dragon Age add-in");
        }
        for i in dazip_inner_instructions(&inner) {
            out.push(match i {
                Instruction::Copy { source, destination } => Instruction::Copy { source: format!("{dir}/{source}"), destination },
                other => other,
            });
        }
    }
    Ok(out)
}

/// By depth, shallowest first.
fn manifests(files: &[String]) -> Vec<&String> {
    let mut m: Vec<&String> = files.iter().filter(|f| paths::file_name(f).eq_ignore_ascii_case("manifest.xml")).collect();
    m.sort_by_key(|f| f.split('/').count());
    m
}

fn dazip_inner_test(files: &[String]) -> bool {
    if !files.iter().any(|f| f.to_lowercase().split('/').any(|s| s == "contents")) {
        return false;
    }
    let Some(shortest) = manifests(files).first().copied() else { return false };
    let base = paths::parent(shortest);
    base.is_empty() || files.iter().all(|f| f.starts_with(base) || f == base.trim_end_matches('/'))
}

fn dazip_inner_supported(files: &[String], ctx: &InstallContext) -> bool {
    matches!(ctx.game_id, "dragonage" | "dragonage2") && dazip_inner_test(files)
}

fn dazip_inner_install(files: &[String], _ctx: &InstallContext) -> Result<Vec<Instruction>> {
    Ok(dazip_inner_instructions(files))
}

/// An unpacked `.dazip`: `Contents/...` goes to the add-ins folder's top,
/// the manifest to `addins/<add-in>/`.
fn dazip_inner_instructions(files: &[String]) -> Vec<Instruction> {
    let mut out = vec![Instruction::SetModType("dazip".into())];
    let Some(shortest) = manifests(files).first().map(|s| s.to_string()) else { return out };
    let base = paths::parent(&shortest).to_string();
    let addins_re = regex::RegexBuilder::new(r"contents/addins/[^/]+/").case_insensitive(true).build().expect("valid regex");
    let mod_name = match files.iter().find(|f| addins_re.is_match(f)) {
        Some(f) => {
            let segs: Vec<&str> = f.split('/').collect();
            segs.iter().position(|s| s.eq_ignore_ascii_case("addins")).and_then(|i| segs.get(i + 1)).map(|s| s.to_string())
        }
        None => files
            .iter()
            .map(|f| paths::file_name(f))
            .find(|n| n.contains(DA_MODULE_ERF_SUFFIX))
            .map(|n| n.replace(DA_MODULE_ERF_SUFFIX, "")),
    };
    for f in files.iter().filter(|f| !paths::is_dir(f)) {
        if *f == shortest {
            let destination = match &mod_name {
                Some(name) => format!("addins/{name}/{shortest}"),
                None => f.clone(),
            };
            out.push(copy(f, &destination));
            continue;
        }
        let mut rel = f.as_str();
        if !base.is_empty() && paths::starts_with_ci(rel, &base) {
            rel = &rel[base.len()..];
        }
        let mut segs: Vec<&str> = rel.split('/').collect();
        if segs.first().is_some_and(|s| s.eq_ignore_ascii_case("contents")) {
            segs.remove(0);
        }
        out.push(copy(f, &segs.join("/")));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    fn ctx<'a>(game_id: &'a str, dir: &'a Path) -> InstallContext<'a> {
        InstallContext {
            game_id,
            game_dir: dir,
            extracted: dir,
            archive_name: "a.zip",
            mod_name: "A Mod",
            choices: None,
            unattended: true,
            prompt: None,
        }
    }

    fn copies(instructions: &[Instruction]) -> Vec<(String, String)> {
        instructions
            .iter()
            .filter_map(|i| match i {
                Instruction::Copy { source, destination } => Some((source.clone(), destination.clone())),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn bepinex_itself_installs_into_the_game_folder() {
        let mut files = list(&["BepInExPack/", "BepInExPack/winhttp.dll", "BepInExPack/doorstop_config.ini"]);
        for f in BEPINEX_INJECTOR_FILES.iter().take(9) {
            files.push(format!("BepInExPack/BepInEx/core/{f}"));
        }
        let tmp = tempfile::tempdir().unwrap();
        let inj = BepInExInjector { config: "[Caching]" };
        assert!(inj.test(&files, &ctx("untitledgoosegame", tmp.path())).unwrap().supported);
        let out = inj.install(&files, &ctx("untitledgoosegame", tmp.path())).unwrap();
        let c = copies(&out);
        assert!(c.contains(&("BepInExPack/BepInEx/core/0Harmony.dll".into(), "BepInEx/core/0Harmony.dll".into())));
        // Files above the BepInEx folder keep the part from that level.
        assert!(c.contains(&("BepInExPack/winhttp.dll".into(), "winhttp.dll".into())));
        assert!(out.contains(&Instruction::SetModType("bepinex-injector".into())));
        assert!(out.iter().any(|i| matches!(i, Instruction::GenerateFile { destination, .. } if destination == BEPINEX_CONFIG)));
    }

    #[test]
    fn bepinex_plugins_and_root_mods_get_their_types() {
        let plugin = vec![copy("Goose.dll", "Goose.dll")];
        let root = vec![copy("plugins/Goose.dll", "plugins/Goose.dll")];
        let types = bepinex_mod_types();
        let detect = |ins: &[Instruction]| {
            let mut t: Vec<&ModType> = types.iter().filter(|t| t.test.is_some_and(|f| f(ins))).collect();
            t.sort_by_key(|t| t.priority);
            t.first().map(|t| t.id)
        };
        assert_eq!(detect(&plugin), Some("bepinex-plugin"));
        assert_eq!(detect(&root), Some("bepinex-root"));
        let tmp = tempfile::tempdir().unwrap();
        assert!(bepinex_root_supported(&list(&["plugins/", "plugins/a.dll"]), &ctx("g", tmp.path())));
        assert!(!bepinex_root_supported(&list(&["a.dll"]), &ctx("g", tmp.path())));
        assert_eq!((types[3].target)(Path::new("G")), Path::new("G").join("BepInEx").join("plugins"));
    }

    #[test]
    fn umm_keeps_its_folder_layout_from_the_exe() {
        let tmp = tempfile::tempdir().unwrap();
        let files = list(&["UMM/", "UMM/UnityModManager.exe", "UMM/UnityModManager.dll", "UMM/Lib/a.dll"]);
        assert!(umm_supported(&files, &ctx("pathfinderwrathoftherighteous", tmp.path())));
        let out = umm_install(&files, &ctx("pathfinderwrathoftherighteous", tmp.path())).unwrap();
        assert_eq!(
            copies(&out),
            [
                ("UMM/UnityModManager.exe".to_string(), "UnityModManager.exe".to_string()),
                ("UMM/UnityModManager.dll".into(), "UnityModManager.dll".into()),
                ("UMM/Lib/a.dll".into(), "Lib/a.dll".into()),
            ]
        );
        assert!(out.contains(&Instruction::SetModType("umm".into())));
    }

    #[test]
    fn dazip_contents_go_to_the_addins_folder() {
        let files = list(&[
            "Manifest.xml",
            "Contents/",
            "Contents/addins/",
            "Contents/addins/CoolAddin/",
            "Contents/addins/CoolAddin/module/data/cool.erf",
        ]);
        assert!(dazip_inner_test(&files));
        let out = dazip_inner_instructions(&files);
        assert_eq!(
            copies(&out),
            [
                ("Manifest.xml".to_string(), "addins/CoolAddin/Manifest.xml".to_string()),
                ("Contents/addins/CoolAddin/module/data/cool.erf".into(), "addins/CoolAddin/module/data/cool.erf".into()),
            ]
        );
        assert!(!dazip_inner_test(&list(&["Manifest.xml", "data/a.erf"])));
    }

    #[test]
    fn dazip_archives_are_unpacked() {
        use std::io::Write;
        let tmp = tempfile::tempdir().unwrap();
        let f = std::fs::File::create(tmp.path().join("Cool.dazip")).unwrap();
        let mut w = zip::ZipWriter::new(f);
        let opts: zip::write::SimpleFileOptions = Default::default();
        for name in ["Manifest.xml", "Contents/addins/Cool/core/cool.erf"] {
            w.start_file(name, opts).unwrap();
            w.write_all(b"x").unwrap();
        }
        w.finish().unwrap();
        let files = list(&["Cool.dazip"]);
        let c = ctx("dragonage", tmp.path());
        assert!(dazip_outer_supported(&files, &c));
        let out = dazip_outer_install(&files, &c).unwrap();
        let c = copies(&out);
        assert!(c.contains(&("__vortex_dazip_0/Manifest.xml".into(), "addins/Cool/Manifest.xml".into())));
        assert!(c.contains(&("__vortex_dazip_0/Contents/addins/Cool/core/cool.erf".into(), "addins/Cool/core/cool.erf".into())));
    }
}
