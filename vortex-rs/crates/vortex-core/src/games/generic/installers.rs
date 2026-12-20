//! The small game installers of upstream's bundled game extensions, one
//! function pair (test, install) per upstream `registerInstaller`. Each
//! game's list is a `fn() -> Vec<Arc<dyn Installer>>` the table points at.

use std::sync::Arc;

use anyhow::{Context, Result, bail};
use serde_json::json;

use super::{StopPatternInstaller, copy, data_files, ext_lower, installer, mod_folder, name_lower, node_extname, read_text, sanitize, segments};
use crate::install::{InstallContext, Installer, Instruction, paths};

/// Index where a file's name starts in its path (upstream
/// `file.indexOf(path.basename(file))`).
fn name_start(file: &str) -> usize {
    file.trim_end_matches('/').len() - paths::file_name(file).len()
}

/// The archive is a FOMOD (has a `fomod` folder); upstream's game installers
/// leave those to the FOMOD installer.
fn is_fomod(files: &[String]) -> bool {
    files.iter().any(|f| f.split('/').any(|s| s.eq_ignore_ascii_case("fomod")))
}

/// Files below the folder holding `marker`, with their path from there.
fn from_marker_dir(files: &[String], marker: &str) -> Vec<Instruction> {
    let idx = name_start(marker);
    let root = &marker[..idx];
    data_files(files).filter(|f| f.starts_with(root)).filter_map(|f| f.get(idx..).map(|d| copy(f, d))).collect()
}

/// A mod folder: the files around `marker`, in a folder named after the
/// marker's folder (or `fallback` for a marker at the top of the archive).
/// Upstream keeps files whose path contains the marker's folder name.
fn into_mod_folder(files: &[String], marker: &str, fallback: &str) -> Vec<Instruction> {
    let idx = name_start(marker);
    let root = marker[..idx].trim_end_matches('/');
    let name = if root.is_empty() { fallback.to_string() } else { root.to_string() };
    data_files(files)
        .filter(|f| f.contains(root))
        .filter_map(|f| f.get(idx..).map(|rest| copy(f, &paths::join(&name, rest))))
        .collect()
}

fn find_name<'a>(files: &'a [String], name: &str) -> Option<&'a String> {
    files.iter().find(|f| !paths::is_dir(f) && paths::file_name(f).eq_ignore_ascii_case(name))
}

fn find_ext<'a>(files: &'a [String], ext: &str) -> Option<&'a String> {
    files.iter().find(|f| !paths::is_dir(f) && ext_lower(f) == ext)
}

fn set_type(t: &str) -> Instruction {
    Instruction::SetModType(t.to_string())
}

fn attr(key: &str, value: serde_json::Value) -> Instruction {
    Instruction::Attribute { key: key.to_string(), value }
}

// ---------------------------------------------------------------------------
// A Hat in Time, Surviving Mars: a mod is the folder with its info file.

pub fn ahatintime() -> Vec<Arc<dyn Installer>> {
    vec![installer(
        "ahatintime-mod",
        25,
        |files, _| files.iter().any(|f| paths::file_name(f) == "modinfo.ini"),
        |files, ctx| {
            let marker = files.iter().find(|f| paths::file_name(f) == "modinfo.ini").context("no modinfo.ini")?;
            Ok(into_mod_folder(files, marker, &mod_folder(ctx)))
        },
    )]
}

pub fn survivingmars() -> Vec<Arc<dyn Installer>> {
    vec![installer(
        "survivingmars-mod",
        25,
        |files, _| find_name(files, "modcontent.hpk").is_some(),
        |files, ctx| {
            let marker = find_name(files, "modcontent.hpk").context("no ModContent.hpk")?;
            Ok(into_mod_folder(files, marker, &mod_folder(ctx)))
        },
    )]
}

/// Kenshi: the folder is named after the `.mod` file.
pub fn kenshi() -> Vec<Arc<dyn Installer>> {
    vec![installer(
        "kenshi-mod",
        25,
        |files, _| find_ext(files, ".mod").is_some(),
        |files, _| {
            let marker = find_ext(files, ".mod").context("no .mod file")?;
            let name = paths::file_name(marker);
            let stem = &name[..name.len() - node_extname(name).len()];
            let idx = name_start(marker);
            let root = marker[..idx].trim_end_matches('/');
            Ok(data_files(files)
                .filter(|f| f.contains(root))
                .filter_map(|f| f.get(idx..).map(|rest| copy(f, &paths::join(stem, rest))))
                .collect())
        },
    )]
}

// ---------------------------------------------------------------------------
// Dawn of Man.

fn letters_only(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_alphabetic()).collect()
}

pub fn dawnofman() -> Vec<Arc<dyn Installer>> {
    vec![
        installer(
            "dom-scene-installer",
            25,
            |files, _| files.iter().any(|f| f.ends_with(".scn.xml")),
            |files, ctx| {
                let scene = files.iter().find(|f| f.ends_with(".scn.xml")).context("no scene file")?;
                let idx = name_start(scene);
                let name = letters_only(&mod_folder(ctx));
                Ok(data_files(files).filter_map(|f| f.get(idx..).map(|r| copy(f, &paths::join(&name, r)))).collect())
            },
        ),
        installer(
            "dom-mod",
            25,
            |files, _| files.iter().any(|f| f.ends_with("Info.json")),
            |files, ctx| {
                let info = files.iter().find(|f| f.ends_with("Info.json")).context("no Info.json")?;
                let idx = name_start(info);
                let root = info[..idx].trim_end_matches('/');
                let name = letters_only(&mod_folder(ctx));
                Ok(data_files(files)
                    .filter(|f| f.contains(root))
                    .filter_map(|f| f.get(idx..).map(|r| copy(f, &paths::join(&name, r))))
                    .collect())
            },
        ),
    ]
}

/// Scenario mods deploy to `Documents\DawnOfMan\Scenarios`.
pub fn dawnofman_types() -> Vec<crate::games::ModType> {
    vec![crate::games::ModType {
        id: "dom-scene-modtype",
        priority: 25,
        target: |dir| super::documents(dir, "DawnOfMan/Scenarios"),
        test: Some(|ins| ins.iter().any(|i| matches!(i, Instruction::Copy { destination, .. } if destination.ends_with(".scn.xml")))),
    }]
}

// ---------------------------------------------------------------------------
// Daggerfall Unity: the Windows build of each `.dfmod` goes to `Mods`.

pub fn daggerfallunity() -> Vec<Arc<dyn Installer>> {
    vec![installer(
        "dfmodmultiplatform",
        15,
        |files, _| files.iter().any(|f| node_extname(f) == ".dfmod"),
        |files, _| {
            let dfmods: Vec<&str> =
                files.iter().filter(|f| node_extname(f) == ".dfmod").map(|f| paths::file_name(f)).collect();
            Ok(data_files(files)
                .filter(|f| {
                    let dir = paths::parent(f).to_lowercase();
                    dir.contains("windows") || (!dir.contains("linux") && !dir.contains("osx"))
                })
                .map(|f| {
                    let name = paths::file_name(f);
                    if dfmods.contains(&name) { copy(f, &format!("Mods/{name}")) } else { copy(f, f) }
                })
                .collect())
        },
    )]
}

// ---------------------------------------------------------------------------
// Archive-format mods: the folder holding the archive file goes into the
// mod path (Elex `.pak`, Team Fortress 2 `.vpk`, Three Kingdoms `.pack`).

pub fn elex() -> Vec<Arc<dyn Installer>> {
    vec![installer(
        "elex-mod",
        25,
        |files, _| !is_fomod(files) && find_ext(files, ".pak").is_some(),
        |files, _| Ok(from_marker_dir(files, find_ext(files, ".pak").context("no .pak")?)),
    )]
}

pub fn teamfortress2() -> Vec<Arc<dyn Installer>> {
    vec![installer(
        "teamfortress2-mod",
        25,
        |files, _| !is_fomod(files) && find_ext(files, ".vpk").is_some(),
        |files, _| Ok(from_marker_dir(files, find_ext(files, ".vpk").context("no .vpk")?)),
    )]
}

pub fn totalwarthreekingdoms() -> Vec<Arc<dyn Installer>> {
    vec![installer(
        "tw3kingdoms-mod",
        25,
        |files, _| !is_fomod(files) && find_ext(files, ".pack").is_some(),
        |files, _| Ok(from_marker_dir(files, find_ext(files, ".pack").context("no .pack")?)),
    )]
}

/// Torchlight II: each `.mod` in a folder of its name.
pub fn torchlight2() -> Vec<Arc<dyn Installer>> {
    vec![installer(
        "torchlight2-mod",
        25,
        |files, _| find_ext(files, ".mod").is_some(),
        |files, _| {
            Ok(files
                .iter()
                .filter(|f| ext_lower(f) == ".mod")
                .map(|f| {
                    let name = paths::file_name(f);
                    let stem = &name[..name.len() - node_extname(name).len()];
                    copy(f, &format!("{stem}/{name}"))
                })
                .collect())
        },
    )]
}

/// Galactic Civilizations III: factions to `Factions`, the rest to `Mods`.
pub fn galciv3() -> Vec<Arc<dyn Installer>> {
    vec![installer("galciv3installer", 25, |_, _| true, |files, _| {
        let (factions, other): (Vec<&String>, Vec<&String>) = data_files(files).partition(|f| f.ends_with(".faction"));
        Ok(other.into_iter().map(|f| copy(f, &format!("Mods/{f}"))).chain(factions.into_iter().map(|f| copy(f, &format!("Factions/{f}")))).collect())
    })]
}

/// GreedFall: everything from below `datalocal`.
pub fn greedfall() -> Vec<Arc<dyn Installer>> {
    vec![installer("greedfall-mod", 25, |files, _| !is_fomod(files), |files, _| {
        Ok(files
            .iter()
            .filter_map(|f| {
                let segs: Vec<&str> = f.split('/').collect();
                let out = match segs.iter().position(|s| s.eq_ignore_ascii_case("datalocal")) {
                    Some(i) => segs[i + 1..].join("/"),
                    None => f.trim_end_matches('/').to_string(),
                };
                if out.trim_end_matches('/').is_empty() {
                    return None;
                }
                Some(if paths::is_dir(f) {
                    Instruction::MkDir { destination: out.trim_end_matches('/').to_string() }
                } else {
                    copy(f, &out)
                })
            })
            .collect())
    })]
}

// ---------------------------------------------------------------------------
// RimWorld: a mod with one `About/About.xml`, in a folder named after its
// package id.

const RIMWORLD_ROOT_FILES: &[&str] = &["README.MD", "LICENSE", "CONTRIBUTING.MD"];
const GIT_FILES: &[&str] = &[".gitignore", ".gitattributes"];

pub fn rimworld() -> Vec<Arc<dyn Installer>> {
    vec![installer(
        "rimworld-steam-mod",
        25,
        |files, _| files.iter().filter(|f| name_lower(f) == "about.xml").count() == 1,
        |files, ctx| {
            let about = files.iter().find(|f| name_lower(f) == "about.xml").context("no About.xml")?;
            let root_file = files.iter().find(|f| RIMWORLD_ROOT_FILES.contains(&paths::file_name(f))).unwrap_or(about);
            let first = root_file.split('/').next().unwrap_or("");
            let package_id = read_text(&ctx.extracted.join(about)).and_then(|xml| {
                let doc = roxmltree::Document::parse(&xml).ok()?;
                let id = doc
                    .descendants()
                    .find(|n| n.has_tag_name("packageId") && n.parent().is_some_and(|p| p.has_tag_name("ModMetaData")))?
                    .text()?
                    .trim()
                    .to_string();
                (!id.is_empty()).then_some(id)
            });
            let name = sanitize(&package_id.unwrap_or_else(|| mod_folder(ctx))).replace('.', "_");
            Ok(data_files(files)
                .filter(|f| !node_extname(f).is_empty() && !GIT_FILES.contains(&paths::file_name(f)))
                .map(|f| {
                    let segs: Vec<&str> = f.split('/').collect();
                    if segs.len() > 1 && segs[0] == first { copy(f, &paths::join(&name, &segs[1..].join("/"))) } else { copy(f, f) }
                })
                .collect())
        },
    )]
}

// ---------------------------------------------------------------------------
// Sekiro: `.partsbnd.dcx` files go into `parts`.

const PARTS_DCX: &str = ".partsbnd.dcx";

fn has_loose_parts(files: &[String]) -> bool {
    files.iter().find(|f| f.ends_with(PARTS_DCX)).is_some_and(|f| !f.contains("/parts/"))
}

pub fn sekiro() -> Vec<Arc<dyn Installer>> {
    vec![
        installer("sek-loose-files", 25, |files, _| has_loose_parts(files), |files, _| {
            Ok(files.iter().filter(|f| f.ends_with(PARTS_DCX)).map(|f| copy(f, &format!("parts/{}", paths::file_name(f)))).collect())
        }),
        installer(
            "sek-root-mod",
            20,
            |files, _| {
                if !has_loose_parts(files) {
                    return false;
                }
                let Some(dcx) = files.iter().find(|f| f.ends_with(PARTS_DCX)) else { return false };
                let Some(idx) = dcx.to_lowercase().split('/').position(|s| s == "parts") else { return false };
                files.iter().any(|f| {
                    let segs: Vec<String> = f.to_lowercase().split('/').map(str::to_string).collect();
                    segs.len() > idx + 1 && segs[idx] != "parts"
                })
            },
            |files, _| {
                let dcx = files.iter().find(|f| f.ends_with(PARTS_DCX)).context("no parts file")?;
                let idx = dcx.to_lowercase().split('/').position(|s| s == "parts").unwrap_or(0);
                Ok(files
                    .iter()
                    .filter(|f| !node_extname(f).is_empty())
                    .filter_map(|f| {
                        let segs: Vec<&str> = f.split('/').collect();
                        segs.get(idx..).map(|rest| copy(f, &rest.join("/")))
                    })
                    .collect())
            },
        ),
    ]
}

// ---------------------------------------------------------------------------
// Mount & Blade: a module folder, or loose textures and resources for the
// native module.

fn mab_dest_folder(ext: &str) -> Option<&'static str> {
    match ext {
        ".dds" => Some("textures"),
        ".brf" => Some("resource"),
        ".sco" => Some("sceneobj"),
        ".txt" => Some(""),
        _ => None,
    }
}

fn mab_native(game_id: &str) -> &'static str {
    if game_id == "mbwithfireandsword" { "Ogniem i Mieczem" } else { "native" }
}

pub fn mountandblade() -> Vec<Arc<dyn Installer>> {
    vec![installer(
        "mount-and-blade-mod",
        25,
        |files, _| find_name(files, "module.ini").is_some() || files.iter().any(|f| mab_dest_folder(&ext_lower(f)).is_some()),
        |files, ctx| {
            if let Some(ini) = find_name(files, "module.ini") {
                let module = mod_folder(ctx);
                let trim = name_start(ini);
                return Ok(files
                    .iter()
                    .filter(|f| !node_extname(f).is_empty())
                    .filter_map(|f| {
                        let rest = if trim != 0 { f.get(trim..)? } else { f.as_str() };
                        (!rest.is_empty()).then(|| copy(f, &paths::join(&module, rest)))
                    })
                    .collect());
            }
            let native = mab_native(ctx.game_id);
            Ok(files
                .iter()
                .filter_map(|f| {
                    let folder = mab_dest_folder(&ext_lower(f))?;
                    let dest = [native, folder, paths::file_name(f)].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join("/");
                    Some(copy(f, &dest))
                })
                .collect())
        },
    )]
}

/// Upstream `getGameVersion`: the version line of the native module's
/// `module.ini`.
pub fn mountandblade_version(game_dir: &std::path::Path, native: &str, key: &str) -> Option<String> {
    let ini = read_text(&game_dir.join("Modules").join(native).join("module.ini"))?;
    let line = ini.lines().find(|l| l.starts_with(key) && l.trim_end().ends_with(|c: char| c.is_ascii_digit()))?;
    let v: String = line.chars().filter(|c| c.is_ascii_digit() || *c == '.').collect();
    (!v.is_empty()).then_some(v)
}

// ---------------------------------------------------------------------------
// Neverwinter Nights: loose files by type into the game's folders.

fn nwn_folder(ext: &str) -> Option<&'static str> {
    Some(match ext {
        ".mod" => "modules",
        ".tga" => "portraits",
        ".erf" => "erf",
        ".hak" | ".exe" | ".hif" => "hak",
        ".tlk" => "tlk",
        ".bmu" => "music",
        ".wav" => "ambient",
        ".cdx" | ".dbf" | ".fpt" => "database",
        ".nbm" | ".bik" => "movies",
        ".2da" | ".uti" | ".txi" | ".mdl" | ".ncs" | ".dlg" | ".utp" => "override",
        _ => return None,
    })
}

/// The folders `setup` creates in the mod path.
pub const NWN_FOLDERS: &[&str] =
    &["modules", "portraits", "erf", "hak", "tlk", "music", "ambient", "database", "movies", "override"];

const NWN_GAME_FOLDERS: &[&str] = &[
    "ambient",
    "database",
    "development",
    "dmvault",
    "hak",
    "localvault",
    "logs",
    "modules",
    "movies",
    "music",
    "nwsync",
    "override",
    "portraits",
    "servervault",
    "tempclient",
    "tlk",
];

/// The archive already has the game's folders (then the basic installer
/// keeps its layout).
fn nwn_has_folder_structure(files: &[String]) -> bool {
    files.iter().any(|f| {
        let lower = f.to_lowercase();
        let segs = segments(&lower);
        segs.last().is_some_and(|l| node_extname(l).is_empty()) && segs.iter().any(|s| NWN_GAME_FOLDERS.contains(s))
    })
}

pub fn nwn() -> Vec<Arc<dyn Installer>> {
    vec![
        installer(
            "nwn-mod",
            25,
            |files, _| files.iter().any(|f| nwn_folder(&ext_lower(f)).is_some()) && !nwn_has_folder_structure(files),
            |files, _| {
                Ok(files
                    .iter()
                    .filter_map(|f| {
                        let folder = nwn_folder(&ext_lower(f))?;
                        Some(if f.contains("override") { copy(f, f) } else { copy(f, &format!("{folder}/{}", paths::file_name(f))) })
                    })
                    .collect())
            },
        ),
        StopPatternInstaller::words(NWN_GAME_FOLDERS, &[]),
    ]
}

// ---------------------------------------------------------------------------
// Neverwinter Nights 2: modules into `modules`.

pub fn neverwinter2() -> Vec<Arc<dyn Installer>> {
    vec![
        installer(
            "moduleinstaller",
            25,
            |files, _| {
                let data: Vec<&String> = data_files(files).collect();
                !data.is_empty()
                    && data.iter().all(|f| matches!(ext_lower(f).as_str(), ".txt" | ".doc" | ".mod"))
                    && data.iter().any(|f| ext_lower(f) == ".mod")
            },
            |files, _| {
                Ok(data_files(files)
                    .filter(|f| ext_lower(f) == ".mod")
                    .map(|f| copy(f, &format!("modules/{}", paths::file_name(f))))
                    .collect())
            },
        ),
        StopPatternInstaller::words(
            &[
                "ambient", "ambient_X1", "ambient_X2", "Campaigns", "data", "database", "dmvault", "hak", "localvault",
                "modules", "movies", "music", "music_X1", "music_X2", "nwm", "override", "patch", "portraits", "pwc",
                "saves", "servervault", "texturepacks", "tlk", "ui",
            ],
            &[],
        ),
    ]
}

pub fn neverwinter2_types() -> Vec<crate::games::ModType> {
    vec![crate::games::ModType { id: "nwn2-override-mod", priority: 25, target: |dir| super::documents(dir, "Neverwinter Nights 2/override"), test: None }]
}

// ---------------------------------------------------------------------------
// Star Wars: Knights of the Old Republic.

const KOTOR_GAME_FOLDERS: &[&str] = &[
    "data",
    "lips",
    "miles",
    "modules",
    "movies",
    "override",
    "rims",
    "saves",
    "streammusic",
    "streamsounds",
    "streamvoice",
    "streamwaves",
    "texturepack",
];

pub fn kotor() -> Vec<Arc<dyn Installer>> {
    vec![
        installer("kotor-tslpatcher", 10, |files, _| files.iter().any(|f| name_lower(f) == "tslpatcher.exe"), |_, _| {
            bail!("Vortex cannot install TSLPatcher as a mod - this is a separate utility application which should be installed and used separately.")
        }),
        installer(
            "kotor-tslpatcher-mod",
            10,
            |files, _| files.iter().any(|f| f.to_lowercase().split('/').any(|s| s == "tslpatchdata")),
            |_, _| bail!("The mod you're installing is meant to be installed/run with the TSLPatcher tool - Vortex cannot install this mod"),
        ),
        installer(
            "kotor-root-mod",
            15,
            |files, _| files.iter().any(|f| f.to_lowercase().split('/').any(|s| KOTOR_GAME_FOLDERS.contains(&s))),
            |files, _| {
                let mut out = vec![set_type("kotor-root")];
                for f in files.iter().filter(|f| !node_extname(f).is_empty()) {
                    let segs: Vec<&str> = f.split('/').collect();
                    if let Some(i) = segs.iter().position(|s| KOTOR_GAME_FOLDERS.contains(&s.to_lowercase().as_str())) {
                        out.push(copy(f, &segs[i..].join("/")));
                    }
                }
                Ok(out)
            },
        ),
        installer("kotor-override-mod", 25, |_, _| true, |files, _| {
            Ok(files.iter().filter(|f| !node_extname(f).is_empty()).map(|f| copy(f, f)).collect())
        }),
    ]
}

pub fn kotor_types() -> Vec<crate::games::ModType> {
    vec![crate::games::ModType { id: "kotor-root", priority: 10, target: |g| g.to_path_buf(), test: None }]
}

// ---------------------------------------------------------------------------
// Monster Hunter: World.

const STRACKER_FILES: &[&str] = &["loader-config.json", "loader.dll"];

fn in_native_pc(f: &str) -> bool {
    f.to_lowercase().contains("nativepc")
}

pub fn monsterhunterworld() -> Vec<Arc<dyn Installer>> {
    vec![
        installer(
            "monster-hunter-mod",
            25,
            |files, _| !STRACKER_FILES.iter().any(|s| files.iter().any(|f| f == s)) && files.iter().any(|f| in_native_pc(f)),
            |files, _| {
                let first = files.iter().find(|f| in_native_pc(f)).context("no nativePC folder")?;
                let idx = first.to_lowercase().find("nativepc").unwrap_or(0) + "nativePC".len() + 1;
                Ok(files
                    .iter()
                    .filter(|f| !node_extname(f).is_empty() && in_native_pc(paths::parent(f)))
                    .filter_map(|f| f.get(idx..).filter(|d| !d.is_empty()).map(|d| copy(f, d)))
                    .collect())
            },
        ),
        installer(
            "mhwreshadeinstaller",
            24,
            |files, _| files.iter().any(|f| !f.to_lowercase().split('/').any(|s| s == "nativepc") && node_extname(f) == ".ini"),
            |files, _| Ok(files.iter().filter(|f| node_extname(f) == ".ini").map(|f| copy(f, paths::file_name(f))).collect()),
        ),
    ]
}

pub fn monsterhunterworld_types() -> Vec<crate::games::ModType> {
    vec![
        crate::games::ModType {
            id: "mhwstrackermodloader",
            priority: 25,
            target: |g| g.to_path_buf(),
            test: Some(|ins| {
                ins.iter()
                    .filter(|i| matches!(i, Instruction::Copy { source, .. } if STRACKER_FILES.contains(&name_lower(source).as_str())))
                    .count()
                    == STRACKER_FILES.len()
            }),
        },
        crate::games::ModType {
            id: "mhwreshade",
            priority: 25,
            target: |g| g.to_path_buf(),
            test: Some(|ins| {
                ins.iter().any(|i| matches!(i, Instruction::Copy { source, .. } if node_extname(source) == ".ini" && !in_native_pc(source)))
            }),
        },
    ]
}

// ---------------------------------------------------------------------------
// Dragon's Dogma: an archive without the game's folders probably won't
// work; upstream asks before copying it as-is.

const DDDA_FOLDERS: &[&str] = &["movie", "rom", "sa", "sound", "system", "tgs", "usershader", "usertexture"];

pub fn dragonsdogma() -> Vec<Arc<dyn Installer>> {
    vec![
        installer(
            "dddainvalidmod",
            25,
            |files, _| !files.iter().any(|f| f.split('/').any(|s| DDDA_FOLDERS.contains(&s))),
            |files, ctx| {
                let mut out: Vec<Instruction> = files.iter().filter(|f| !node_extname(f).is_empty()).map(|f| copy(f, f)).collect();
                out.push(Instruction::Error {
                    message: format!(
                        "The archive \"{}\" does not fit the expected packaging pattern for this game, and probably will not install correctly.",
                        ctx.archive_name
                    ),
                    fatal: false,
                });
                Ok(out)
            },
        ),
        StopPatternInstaller::words(DDDA_FOLDERS, &[]),
    ]
}

// ---------------------------------------------------------------------------
// Dark Souls II.

const DS2_PROXY_MARKERS: &[&str] = &["dxgi.dll", "d3d11.dll", "d3d9.dll", "d3d12.dll", "winmm.dll", "version.dll", "ds2sc_launcher.exe"];
const DS2_DOCS: &[&str] = &[".txt", ".md", ".pdf", ".jpg", ".jpeg", ".bmp", ".rtf", ".webp", ".gif"];

fn ds2_marker(files: &[String]) -> Option<&String> {
    data_files(files).find(|f| DS2_PROXY_MARKERS.contains(&name_lower(f).as_str()))
}

fn ds2_has_dinput(files: &[String]) -> bool {
    data_files(files).any(|f| name_lower(f) == "dinput8.dll")
}

fn ds2_payload(files: &[String]) -> Vec<&String> {
    data_files(files).filter(|f| !DS2_DOCS.contains(&ext_lower(f).as_str())).collect()
}

fn is_texture_file(f: &str) -> bool {
    matches!(ext_lower(f).as_str(), ".dds" | ".png")
}

fn ds2_textures(files: &[String]) -> bool {
    if data_files(files).next().is_none() {
        return false;
    }
    if files.iter().all(|f| paths::is_dir(f) || is_texture_file(f)) {
        return true;
    }
    let payload = ds2_payload(files);
    !payload.is_empty() && payload.iter().all(|f| is_texture_file(f)) && payload.iter().any(|f| ext_lower(f) == ".dds")
}

/// GeDoSaTo's folder (`modtype-gedosato`), when it is installed.
pub fn gedosato_dir() -> Option<std::path::PathBuf> {
    super::registry_dir("Software\\Wow6432Node\\Durante\\GeDoSaTo", "InstallPath")
}

pub fn darksouls2() -> Vec<Arc<dyn Installer>> {
    vec![
        installer("darksouls2-gamedir", 15, |files, _| !ds2_has_dinput(files) && ds2_marker(files).is_some(), |files, _| {
            let marker = ds2_marker(files).context("no game-directory marker found in archive")?;
            let base = paths::parent(marker);
            let mut out: Vec<Instruction> = data_files(files)
                .filter(|f| f.starts_with(base))
                .map(|f| copy(f, &format!("Game/{}", &f[base.len()..])))
                .collect();
            out.push(set_type(""));
            Ok(out)
        }),
        installer(
            "darksouls2-replacement",
            20,
            |files, _| {
                let payload = ds2_payload(files);
                !ds2_has_dinput(files)
                    && ds2_marker(files).is_none()
                    && !payload.is_empty()
                    && payload.iter().all(|f| name_lower(f) == "enc_regulation.bnd.dcx")
            },
            |files, _| {
                let mut out: Vec<Instruction> =
                    ds2_payload(files).into_iter().map(|f| copy(f, &format!("Game/{}", paths::file_name(f)))).collect();
                out.push(set_type(""));
                Ok(out)
            },
        ),
        installer("darksouls2-textures", 25, |files, _| gedosato_dir().is_none() && ds2_textures(files), |files, _| {
            let mut out: Vec<Instruction> =
                ds2_payload(files).into_iter().map(|f| copy(f, &format!("Game/tex_override/{}", paths::file_name(f)))).collect();
            out.push(set_type(""));
            Ok(out)
        }),
        // `modtype-gedosato`: texture packs into GeDoSaTo's folder.
        installer(
            "gedosato",
            50,
            |files, _| gedosato_dir().is_some() && files.iter().all(|f| paths::is_dir(f) || is_texture_file(f)),
            |files, _| {
                let first = files.iter().find(|f| is_texture_file(f)).context("no textures")?;
                let base = paths::parent(first);
                Ok(data_files(files).filter(|f| f.starts_with(base)).map(|f| copy(f, &f[base.len()..])).collect())
            },
        ),
    ]
}

pub fn darksouls2_types() -> Vec<crate::games::ModType> {
    vec![crate::games::ModType {
        id: "gedosato",
        priority: 50,
        target: |g| gedosato_dir().map(|d| d.join("textures").join("DarkSoulsII")).unwrap_or_else(|| g.to_path_buf()),
        test: Some(|ins| {
            gedosato_dir().is_some()
                && ins.iter().filter_map(|i| match i {
                    Instruction::Copy { destination, .. } => Some(destination),
                    _ => None,
                })
                .all(|d| is_texture_file(d))
        }),
    }]
}

// ---------------------------------------------------------------------------
// Egosoft's `content.xml` extensions (X4: Foundations, X Rebirth).

struct ContentXml {
    id: String,
    attrs: std::collections::HashMap<String, String>,
}

fn read_content_xml(ctx: &InstallContext, file: &str) -> Result<ContentXml> {
    let text = read_text(&ctx.extracted.join(file)).context("content.xml unreadable")?;
    let doc = roxmltree::Document::parse(&text).map_err(|e| anyhow::anyhow!("content.xml invalid: {e}"))?;
    let root = doc.root_element();
    let attrs: std::collections::HashMap<String, String> =
        if root.has_tag_name("content") { root.attributes().map(|a| (a.name().to_string(), a.value().to_string())).collect() } else { Default::default() };
    let id = attrs.get("id").cloned().context("invalid or unsupported content.xml")?;
    Ok(ContentXml { id, attrs })
}

fn content_xml(files: &[String]) -> Option<&String> {
    files.iter().find(|f| paths::file_name(f) == "content.xml")
}

/// Files below the content.xml's folder, into `out`.
fn content_files(files: &[String], content: &str, out: &str) -> Vec<Instruction> {
    let base = paths::parent(content);
    data_files(files)
        .filter(|f| f.starts_with(base))
        .map(|f| copy(f, &paths::join(out, &f[base.len()..])))
        .collect()
}

/// X4: Foundations: the extension's folder keeps its name, else takes the
/// extension's id.
pub fn x4foundations() -> Vec<Arc<dyn Installer>> {
    vec![installer("x4foundations", 50, |files, _| content_xml(files).is_some(), |files, ctx| {
        let content = content_xml(files).context("no content.xml")?;
        let xml = read_content_xml(ctx, content)?;
        let parent = paths::parent(content).trim_end_matches('/');
        let out = if parent.is_empty() { xml.id.clone() } else { paths::file_name(parent).to_string() };
        let name = xml.attrs.get("name").cloned().unwrap_or_else(|| xml.id.clone());
        let mut ins = vec![
            attr("customFileName", json!(name.trim())),
            attr("sticky", json!(xml.attrs.get("save").is_some_and(|s| s == "true"))),
            attr("author", json!(xml.attrs.get("author"))),
        ];
        ins.extend(content_files(files, content, &out));
        Ok(ins)
    })]
}

pub fn x4foundations_types() -> Vec<crate::games::ModType> {
    // Upstream adds the Steam user's id to this path; it is only used when
    // set by hand.
    vec![crate::games::ModType { id: "x4-documents-modtype", priority: 15, target: |dir| super::documents(dir, "Egosoft/X4/extensions"), test: None }]
}

/// X Rebirth: the extension's folder is its id.
pub fn xrebirth() -> Vec<Arc<dyn Installer>> {
    vec![
        installer("xrebirth", 50, |files, _| content_xml(files).is_some(), |files, ctx| {
            let content = content_xml(files).context("no content.xml")?;
            let xml = read_content_xml(ctx, content)?;
            let a = |k: &str| json!(xml.attrs.get(k));
            let mut ins = vec![
                attr("customFileName", json!(xml.attrs.get("name").map(|n| n.trim()))),
                attr("description", a("description")),
                attr("sticky", json!(xml.attrs.get("save").is_some_and(|s| s == "true"))),
                attr("author", a("author")),
                attr("version", a("version")),
            ];
            ins.extend(content_files(files, content, &xml.id));
            Ok(ins)
        }),
        Arc::new(StopPatternInstaller::new(&XREBIRTH_STOP_PATTERNS.iter().map(|s| s.to_string()).collect::<Vec<_>>())),
    ]
}

const XREBIRTH_STOP_PATTERNS: &[&str] = &[
    r"[^/]*\.cat$",
    r"[^/]*\.dat$",
    r"(^|/)t/[^/]+\.xml$",
    r"(^|/)lang\.dat$",
    r"(^|/)assets/.+",
    r"(^|/)libraries/.+\.xml$",
    r"(^|/)maps/.+\.xml$",
    r"(^|/)md/.+\.xml$",
    r"(^|/)cinematics/.+",
    r"(^|/)aiscripts/.+\.xml$",
    r"(^|/)voice-[^/]+/.+\.(ogg|wav)$",
    r"(^|/)ui/.+",
    r"(^|/)sfx/.+",
    r"[^/]*\.cur$",
    r"[^/]*\.(ogg|mp3|wav)$",
    r"[^/]*\.(mkv|mp4|webm)$",
    r"[^/]*\.ini$",
];

// ---------------------------------------------------------------------------
// Mount & Blade II: Bannerlord: each module (`SubModule.xml`) into
// `Modules/<its id>`.

pub fn bannerlord() -> Vec<Arc<dyn Installer>> {
    vec![installer(
        "bannerlord-module-installer",
        25,
        |files, _| find_name(files, "SubModule.xml").is_some(),
        |files, ctx| {
            let mut out = Vec::new();
            for sub in files.iter().filter(|f| !paths::is_dir(f) && name_lower(f) == "submodule.xml") {
                let id = read_text(&ctx.extracted.join(sub)).and_then(|xml| {
                    let doc = roxmltree::Document::parse(&xml).ok()?;
                    let module = doc.root_element();
                    let id = module.children().find(|n| n.has_tag_name("Id"))?.attribute("value")?.trim().to_string();
                    (!id.is_empty()).then_some(id)
                });
                let id = id.with_context(|| format!("{sub} has no module id"))?;
                let base = paths::parent(sub);
                out.extend(
                    data_files(files).filter(|f| f.starts_with(base)).map(|f| copy(f, &format!("Modules/{id}/{}", &f[base.len()..]))),
                );
            }
            Ok(out)
        },
    )]
}

// ---------------------------------------------------------------------------
// RE Engine games (Devil May Cry 5, Resident Evil 2 and 3): loose files
// under `natives`, lowercased as the game looks them up.

fn natives_index(f: &str) -> Option<usize> {
    let lower = f.to_lowercase();
    if lower.starts_with("natives/") {
        return Some(0);
    }
    lower.find("/natives/").map(|i| i + 1)
}

pub fn re_engine() -> Vec<Arc<dyn Installer>> {
    vec![installer("reengine-natives", 25, |files, _| files.iter().any(|f| natives_index(f).is_some()), |files, _| {
        Ok(data_files(files).filter_map(|f| natives_index(f).map(|i| copy(f, &f[i..].to_lowercase()))).collect())
    })]
}

// ---------------------------------------------------------------------------
// Basic installers with upstream's stop patterns
// (`installer_fomod_shared/utils/gameSupport.ts`).

macro_rules! stop_words {
    ($name:ident, [$($w:expr),* $(,)?], [$($r:expr),* $(,)?]) => {
        pub fn $name() -> Vec<Arc<dyn Installer>> {
            vec![StopPatternInstaller::words(&[$($w),*], &[$($r),*])]
        }
    };
}

stop_words!(stateofdecay, ["characters", "dialog", "Entities", "languages", "levels", "libs", "objects", "scripts", "sounds"], []);
stop_words!(
    witcher2,
    [
        "abilities", "characters", "combat", "cutscenes", "engine", "environment", "environment_levels", "fx", "game",
        "globals", "items", "junk", "levels", "reactions", "speedtree", "templates", "tests"
    ],
    []
);
stop_words!(pillarsofeternity2, ["manifest.json", "thumb.png", "localized", "conversations", "atlases"], []);
stop_words!(
    vampirebloodlines,
    [
        "cfg", "cl_dlls", "dlg", "dlls", "maps", "materials", "models", "particles", "python", "resource", "save",
        "scripts", "sound", "vdata"
    ],
    [r"[^/]*\.vpk$"]
);
stop_words!(
    darkestdungeon_basic,
    [
        "audio", "campaign", "colours", "curios", "cursors", "dlc", "dungeons", "effects", "fe_flow", "fonts", "fx",
        "heroes", "inventory", "loading_screen", "localization", "loot", "maps", "modes", "monsters", "overlays",
        "panels", "props", "raid", "raid_results", "scripts", "scrolls", "shaders", "shared", "trinkets", "upgrades",
        "video"
    ],
    []
);
stop_words!(shadowrunreturns, ["data", "project.cpack.txt", "project.cpack.bytes"], []);
stop_words!(
    daggerfallunity_basic,
    ["factions", "fonts", "mods", "questpacks", "quests", "soundfonts", "spellicons", "tables", "text", "textures"],
    []
);
stop_words!(kingdomcomedeliverance, ["mod.manifest"], [r"[^/]*\.pak$"]);
stop_words!(wolcen, ["levels", "Lib", "Loot", "Objects", "Umbra"], []);

/// Sekiro's basic installer (its stop patterns), after its own installers.
pub fn sekiro_all() -> Vec<Arc<dyn Installer>> {
    let mut all = sekiro();
    all.push(StopPatternInstaller::words(
        &[
            "action", "Artwork_MiniSoundtrack", "chr", "cutscene", "event", "facegen", "font", "map", "menu", "movie", "msg",
            "mtd", "obj", "other", "param", "parts", "script", "sfx", "shader", "sound",
        ],
        &[],
    ));
    all
}

pub fn daggerfallunity_all() -> Vec<Arc<dyn Installer>> {
    let mut all = daggerfallunity();
    all.extend(daggerfallunity_basic());
    all
}

// ---------------------------------------------------------------------------
// The Sims 4: archives with tray items (lots, households, rooms) as well as
// mods. Upstream `installMixed`.

const SIMS4_TRAY: &[&str] =
    &[".bpi", ".blueprint", ".trayitem", ".sfx", ".ion", ".householdbinary", ".sgi", ".hhi", ".room", ".midi", ".rmi"];
const SIMS4_MODS: &[&str] = &[".package", ".ts4script", ".py", ".pyc", ".pyo"];

/// Whether `file` or a folder above it is in `bases` (lowercased folders,
/// "" for the archive's top).
fn has_parent(file: &str, bases: &std::collections::BTreeSet<String>) -> bool {
    let mut dir = paths::parent(file).trim_end_matches('/').to_lowercase();
    loop {
        if bases.contains(&dir) {
            return true;
        }
        if dir.is_empty() {
            return false;
        }
        dir = paths::parent(&dir).trim_end_matches('/').to_string();
    }
}

pub fn thesims4() -> Vec<Arc<dyn Installer>> {
    vec![installer(
        "sims4mixed",
        25,
        |files, ctx| ctx.game_id == "thesims4" && files.iter().any(|f| SIMS4_TRAY.contains(&ext_lower(f).as_str())),
        |files, _| {
            let bases = |exts: &[&str]| -> std::collections::BTreeSet<String> {
                data_files(files)
                    .filter(|f| exts.contains(&ext_lower(f).as_str()))
                    .map(|f| paths::parent(f).trim_end_matches('/').to_lowercase())
                    .collect()
            };
            let (tray, mods) = (bases(SIMS4_TRAY), bases(SIMS4_MODS));
            let mut out = vec![set_type("sims4mixed")];
            for f in data_files(files) {
                let name = paths::file_name(f);
                let is_tray = SIMS4_TRAY.contains(&ext_lower(f).as_str());
                let dest = if has_parent(f, &mods) && !is_tray {
                    format!("Mods/Vortex Mods/{name}")
                } else if has_parent(f, &tray) {
                    format!("Tray/{name}")
                } else {
                    format!("Mods/Vortex Mods/{name}")
                };
                out.push(copy(f, &dest));
            }
            Ok(out)
        },
    )]
}

/// The Sims 4 stop patterns, for archives the mixed installer leaves.
pub fn thesims4_basic() -> Arc<dyn Installer> {
    Arc::new(StopPatternInstaller::new(&[r"[^/]*\.package$".to_string(), r"[^/]*\.ts4script$".to_string(), r"[^/]*\.py[co]?$".to_string()]))
}
