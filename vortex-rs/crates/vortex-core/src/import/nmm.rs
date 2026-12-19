//! Import from Nexus Mod Manager (upstream `extensions/nmm-import-tool`):
//! the mod archives in NMM's mods folder are copied into the download
//! folder, with what NMM knew about them, and can be installed after.
//!
//! As upstream, NMM must have all its mods disabled (its virtual install
//! empty) and be closed: Vortex RS then installs the archives itself.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use regex::Regex;

/// Games upstream imports from NMM (`index.ts` `isSupported`).
pub const SUPPORTED: &[&str] = &[
    "skyrim",
    "skyrimse",
    "skyrimvr",
    "morrowind",
    "oblivion",
    "fallout3",
    "falloutnv",
    "fallout4",
    "fallout4vr",
    "enderal",
    "monsterhunterworld",
    "witcher2",
    "witcher3",
    "xrebirth",
    "xcom2",
    "worldoftanks",
    "warthunder",
    "teso",
    "stateofdecay",
    "starbound",
    "legendsofgrimrock",
    "dragonsdogma",
    "dragonage",
    "dragonage2",
    "darksouls",
    "darksouls2",
    "breakingwheel",
    "nomanssky",
];

/// Archive types NMM keeps (upstream `archiveExtLookup`).
const ARCHIVE_EXTS: &[&str] = &["zip", "7z", "rar", "bz2", "bzip2", "gz", "gzip", "xz", "z"];

/// Upstream keeps 500 MB free on the download drive.
pub const MIN_FREE_SPACE: u64 = 500_000_000;

/// `%LOCALAPPDATA%\Black_Tree_Gaming`, where NMM keeps its settings
/// (`VORTEX_RS_NMM_ROOT` overrides it, for tests).
pub fn settings_root() -> Option<PathBuf> {
    std::env::var_os("VORTEX_RS_NMM_ROOT").map(PathBuf::from).or_else(|| dirs::data_local_dir().map(|d| d.join("Black_Tree_Gaming")))
}

/// One NMM setup for a game: where it keeps its virtual install and mods.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instance {
    pub virtual_folder: PathBuf,
    pub link_folder: Option<PathBuf>,
    pub mods: PathBuf,
}

/// The value of `setting[name] item[modeId=game i] string` in a `user.config`.
fn setting(doc: &roxmltree::Document, name: &str, game: &str) -> Option<String> {
    let setting = doc.descendants().find(|n| n.has_tag_name("setting") && n.attribute("name") == Some(name))?;
    let item = setting
        .descendants()
        .find(|n| n.has_tag_name("item") && n.attribute("modeId").is_some_and(|m| m.eq_ignore_ascii_case(game)))?;
    let s = item.descendants().find(|n| n.has_tag_name("string"))?.text()?.trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// Read one `user.config` for `game` (upstream `getVirtualFolder`; NMM's
/// mode ids are Vortex's ids, compared without case).
pub fn read_user_config(text: &str, game: &str) -> Option<Instance> {
    let doc = roxmltree::Document::parse(text).ok()?;
    let virtual_folder = setting(&doc, "VirtualFolder", game)?;
    let mods = setting(&doc, "ModFolder", game)?;
    Some(Instance {
        virtual_folder: PathBuf::from(virtual_folder),
        link_folder: setting(&doc, "HDLinkFolder", game).map(PathBuf::from),
        mods: PathBuf::from(mods),
    })
}

/// NMM's setups for `game` under `root` (`<root>/<install>/<version>/user.config`),
/// one per virtual folder. Of two for the same virtual folder with
/// different mods folders, the newer mods folder wins (upstream: "most
/// recent mods folder MUST be the active one").
pub fn find_instances(root: &Path, game: &str) -> Vec<Instance> {
    let mut found: Vec<(Instance, Option<std::time::SystemTime>)> = Vec::new();
    let dirs = |p: &Path| -> Vec<PathBuf> {
        fs::read_dir(p).map(|rd| rd.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path()).collect()).unwrap_or_default()
    };
    for install in dirs(root) {
        for version in dirs(&install) {
            let Ok(bytes) = fs::read(version.join("user.config")) else { continue };
            let Some(instance) = read_user_config(&decode(&bytes), game) else { continue };
            let born = fs::metadata(&instance.mods).and_then(|m| m.created()).ok();
            let key = instance.virtual_folder.to_string_lossy().to_uppercase();
            match found.iter_mut().find(|(i, _)| i.virtual_folder.to_string_lossy().to_uppercase() == key) {
                Some((existing, existing_born)) => {
                    if existing.mods != instance.mods && *existing_born < born {
                        *existing = instance;
                        *existing_born = born;
                    }
                }
                None => found.push((instance, born)),
            }
        }
    }
    found.into_iter().map(|(i, _)| i).collect()
}

/// `<virtual folder>/VirtualInstall/VirtualModConfig.xml`.
pub fn virtual_config_path(virtual_folder: &Path) -> PathBuf {
    virtual_folder.join("VirtualInstall").join("VirtualModConfig.xml")
}

/// The mods NMM has enabled (its virtual install's `modInfo`s): their
/// archive file names. Upstream's sanity checks: a `virtualModActivator`
/// of file version 0.3.0.0.
pub fn virtual_mods(config: &Path) -> Result<Vec<String>> {
    let text = decode(&fs::read(config).context("The selected folder does not contain a VirtualModConfig.xml file.")?);
    let doc = roxmltree::Document::parse(&text)
        .context("The selected folder does not contain a valid VirtualModConfig.xml file.")?;
    let Some(root) = doc.descendants().find(|n| n.has_tag_name("virtualModActivator")) else {
        bail!("The selected folder does not contain a valid VirtualModConfig.xml file.");
    };
    if root.attribute("fileVersion") != Some("0.3.0.0") {
        bail!("The selected folder contains an older VirtualModConfig.xml file, you need to upgrade your NMM before proceeding with the mod import.");
    }
    Ok(doc.descendants().filter(|n| n.has_tag_name("modInfo")).filter_map(|n| n.attribute("modFileName").map(String::from)).collect())
}

/// NMM still has mods enabled: the user disables them in NMM first
/// (upstream `isConfigEmpty`; a config that can't be read counts as empty).
pub fn has_enabled_mods(virtual_folder: &Path) -> bool {
    virtual_mods(&virtual_config_path(virtual_folder)).is_ok_and(|m| !m.is_empty())
}

fn is_archive(name: &str) -> bool {
    Path::new(name).extension().is_some_and(|e| ARCHIVE_EXTS.contains(&e.to_string_lossy().to_lowercase().as_str()))
}

/// The archives in NMM's mods folder that aren't enabled in NMM (upstream
/// `getArchives`).
pub fn archives(mods: &Path, enabled: &[String]) -> Vec<String> {
    let enabled: BTreeSet<&str> = enabled.iter().map(String::as_str).collect();
    let Ok(rd) = fs::read_dir(mods) else { return Vec::new() };
    let mut out: Vec<String> = rd
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| is_archive(n) && !enabled.contains(n.as_str()))
        .collect();
    out.sort_by_key(|n| n.to_lowercase());
    out
}

/// What NMM knew about an archive (upstream `createModEntry`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NmmMod {
    pub file_name: String,
    pub name: String,
    pub version: Option<String>,
    pub nexus_id: Option<u64>,
    /// The Nexus file id (`DownloadId`).
    pub file_id: Option<u64>,
    pub size: u64,
}

/// NMM's cache for an archive: `cache/<name>/cacheInfo.txt` names the
/// folder holding `fomod/info.xml` (`-` for the cache folder itself).
fn cached_info(mods: &Path, file_name: &str) -> Option<String> {
    let stem = Path::new(file_name).file_stem()?.to_string_lossy().to_string();
    let cache = mods.join("cache").join(&stem);
    let info = fs::read_to_string(cache.join("cacheInfo.txt")).ok()?;
    let sub = info.split("@@").nth(1).map(str::trim).unwrap_or("-");
    let dir = if sub == "-" || sub.is_empty() { cache } else { cache.join(crate::fsops::confined_rel(sub)?) };
    let bytes = fs::read(dir.join("fomod").join("info.xml")).ok()?;
    Some(decode(&bytes))
}

/// NMM's XML files: UTF-8 or UTF-16, with or without a byte order mark.
fn decode(bytes: &[u8]) -> String {
    let (enc, rest) = match encoding_rs::Encoding::for_bom(bytes) {
        Some((enc, len)) => (enc, &bytes[len..]),
        None if bytes.len() >= 2 && bytes[1] == 0 => (encoding_rs::UTF_16LE, bytes),
        None if bytes.len() >= 2 && bytes[0] == 0 => (encoding_rs::UTF_16BE, bytes),
        None => (encoding_rs::UTF_8, bytes),
    };
    enc.decode_without_bom_handling(rest).0.into_owned()
}

/// Read what NMM knew about `file_name` in its mods folder.
pub fn mod_entry(mods: &Path, file_name: &str) -> NmmMod {
    let stem = Path::new(file_name).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| file_name.to_string());
    let size = fs::metadata(mods.join(file_name)).map(|m| m.len()).unwrap_or(0);
    let mut m = NmmMod { file_name: file_name.to_string(), name: stem, size, ..Default::default() };
    if let Some(xml) = cached_info(mods, file_name)
        && let Ok(doc) = roxmltree::Document::parse(&xml)
    {
        let inner = |tag: &str| {
            doc.descendants().find(|n| n.has_tag_name(tag)).and_then(|n| n.text()).map(|t| t.trim().to_string()).filter(|t| !t.is_empty())
        };
        if let Some(name) = inner("Name") {
            m.name = name;
        }
        m.version = inner("Version");
        m.nexus_id = inner("Id").and_then(|s| s.parse().ok()).filter(|n| *n > 0);
        m.file_id = inner("DownloadId").and_then(|s| s.parse().ok()).filter(|n| *n > 0);
    }
    if m.nexus_id.is_none() {
        // Upstream `addMetaData`: a mod added to NMM by hand has no id; a
        // Nexus file name carries it.
        m.nexus_id = Regex::new(r"-([0-9]+)-").ok().and_then(|re| re.captures(file_name)).and_then(|c| c[1].parse().ok());
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn user_config(virtual_folder: &Path, mods: &Path) -> String {
        format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
<configuration><userSettings><Nexus.Client.Properties.Settings>
<setting name="VirtualFolder" serializeAs="Xml"><value><ArrayOfPerGameModeSettingsOfString>
  <item modeId="SkyrimSE"><string>{}</string></item>
</ArrayOfPerGameModeSettingsOfString></value></setting>
<setting name="ModFolder" serializeAs="Xml"><value><ArrayOfPerGameModeSettingsOfString>
  <item modeId="SkyrimSE"><string>{}</string></item>
  <item modeId="Fallout4"><string>C:\NMM\Fallout4\Mods</string></item>
</ArrayOfPerGameModeSettingsOfString></value></setting>
</Nexus.Client.Properties.Settings></userSettings></configuration>"#,
            virtual_folder.display(),
            mods.display()
        )
    }

    #[test]
    fn finds_setups_and_archives() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Black_Tree_Gaming");
        let virt = tmp.path().join("NMM").join("SkyrimSE").join("VirtualInstall-root");
        let mods = tmp.path().join("NMM").join("SkyrimSE").join("Mods");
        fs::create_dir_all(&mods).unwrap();
        write(&root.join("NexusClient.exe_Url_x").join("0.65.0.0").join("user.config"), &user_config(&virt, &mods));
        write(&root.join("NexusClient.exe_Url_x").join("0.63.0.0").join("user.config"), &user_config(&virt, &mods));
        let found = find_instances(&root, "skyrimse");
        assert_eq!(found, [Instance { virtual_folder: virt.clone(), link_folder: None, mods: mods.clone() }], "one per virtual folder");
        assert!(find_instances(&root, "fallout4").is_empty(), "no virtual folder");
        assert!(find_instances(&tmp.path().join("missing"), "skyrimse").is_empty());

        write(&mods.join("SkyUI-12604-5-2-1573062284.7z"), "archive");
        write(&mods.join("Enabled-1-1.zip"), "archive");
        write(&mods.join("readme.txt"), "");
        write(&mods.join("cache").join("SkyUI-12604-5-2-1573062284").join("cacheInfo.txt"), "something@@-@@more");
        write(
            &mods.join("cache").join("SkyUI-12604-5-2-1573062284").join("fomod").join("info.xml"),
            "<fomod><Name>SkyUI</Name><Version>5.2</Version><Id>12604</Id><DownloadId>35407</DownloadId></fomod>",
        );
        let config = virtual_config_path(&virt);
        write(&config, r#"<virtualModActivator fileVersion="0.3.0.0"><modList><modInfo modId="1" modFileName="Enabled-1-1.zip" /></modList></virtualModActivator>"#);
        assert!(has_enabled_mods(&virt));
        let enabled = virtual_mods(&config).unwrap();
        assert_eq!(archives(&mods, &enabled), ["SkyUI-12604-5-2-1573062284.7z"]);

        let m = mod_entry(&mods, "SkyUI-12604-5-2-1573062284.7z");
        assert_eq!((m.name.as_str(), m.version.as_deref(), m.nexus_id, m.file_id, m.size), ("SkyUI", Some("5.2"), Some(12604), Some(35407), 7));
        let plain = mod_entry(&mods, "Enabled-1-1.zip");
        assert_eq!((plain.name.as_str(), plain.nexus_id, plain.file_id), ("Enabled-1-1", Some(1), None), "the id from the name");

        write(&config, r#"<virtualModActivator fileVersion="0.3.0.0"><modList /></virtualModActivator>"#);
        assert!(!has_enabled_mods(&virt));
        write(&config, r#"<virtualModActivator fileVersion="0.2.0.0"></virtualModActivator>"#);
        assert!(virtual_mods(&config).is_err(), "an old NMM");
    }
}
