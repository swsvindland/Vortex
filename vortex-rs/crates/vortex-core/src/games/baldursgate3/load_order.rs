//! Baldur's Gate 3's load order (upstream `game-baldursgate3/src/loadOrder.ts`):
//! the paks in the game's Mods folder, ordered here and written to the
//! player profile's `modsettings.lsx`.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use serde_json::Value;

use super::lspk::Package;
use super::lsx::{self, Format, Listed, PakInfo};
use crate::load_order::{
    ActionInput, ActionOutcome, LoadOrderAction, LoadOrderContext, LoadOrderEntry, LoadOrderProvider, Locked,
};

/// Where the game keeps its mods and profiles (`%LOCALAPPDATA%\Larian Studios\Baldur's Gate 3`).
#[derive(Debug, Clone)]
pub struct Bg3Dirs {
    pub local: PathBuf,
}

impl Bg3Dirs {
    pub fn mods(&self) -> PathBuf {
        self.local.join("Mods")
    }
    /// The game's own profile: "Public" since patch 4.1.1 (`getActivePlayerProfile`).
    pub fn mod_settings(&self) -> PathBuf {
        self.local.join("PlayerProfiles").join("Public").join("modsettings.lsx")
    }
}

/// A pak in the Mods folder.
#[derive(Debug, Clone)]
pub struct Pak {
    pub file_name: String,
    pub info: PakInfo,
    pub mod_id: Option<String>,
}

/// `extractPakInfoImpl` over a pak on disk: its meta.lsx, if it has one.
pub fn read_pak_info(path: &Path) -> Result<PakInfo> {
    let package = Package::open(path)?;
    let meta = match package.find_file_named("meta.lsx") {
        Some(file) => Some(String::from_utf8_lossy(&package.read(file)?).to_string()),
        None => None,
    };
    let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    lsx::pak_info(&stem, meta.as_deref())
}

/// `readPAKs`: the paks in the Mods folder with what their meta.lsx says and
/// the installed mod that deployed them. Paks that can't be read are left
/// out (upstream logs them).
pub fn read_paks(mods_dir: &Path, ctx: &LoadOrderContext) -> Vec<Pak> {
    let Ok(dir) = std::fs::read_dir(mods_dir) else { return Vec::new() };
    let mut names: Vec<String> = dir
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| Path::new(n).extension().is_some_and(|x| x.eq_ignore_ascii_case("pak")))
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names
        .into_iter()
        .filter_map(|file_name| {
            let path = mods_dir.join(&file_name);
            match read_pak_info(&path) {
                Ok(info) => {
                    let mod_id = ctx.deployed_by(&path).filter(|id| ctx.mods.contains_key(*id)).map(String::from);
                    Some(Pak { file_name, info, mod_id })
                }
                Err(e) => {
                    tracing::warn!(pak = %file_name, "pak is invalid: {e:#}");
                    None
                }
            }
        })
        .collect()
}

fn entry_for(pak: &Pak) -> LoadOrderEntry {
    let mut e = LoadOrderEntry::new(pak.file_name.clone(), if pak.info.name.is_empty() { stem(&pak.file_name) } else { pak.info.name.clone() });
    e.mod_id = pak.mod_id.clone();
    e.data = serde_json::to_value(&pak.info).ok();
    e.locked = Some(Locked::Bool(pak.info.is_listed));
    e
}

fn stem(file_name: &str) -> String {
    Path::new(file_name).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()
}

fn info_of(entry: &LoadOrderEntry) -> Option<PakInfo> {
    entry.data.clone().and_then(|d| serde_json::from_value(d).ok())
}

/// Locked entries first, the rest in order (upstream sorts by `locked`).
fn locked_first(mut order: Vec<LoadOrderEntry>) -> Vec<LoadOrderEntry> {
    order.sort_by_key(|e| !e.is_locked());
    order
}

/// `deserialize`: the profile's order, less paks that are gone, plus new
/// paks at the end. Kept entries take the pak's current meta.lsx (upstream
/// keeps what it read when the entry was made).
pub fn order_from(paks: &[Pak], stored: &[LoadOrderEntry]) -> Vec<LoadOrderEntry> {
    let mut out: Vec<LoadOrderEntry> = stored
        .iter()
        .filter_map(|entry| {
            let pak = paks.iter().find(|p| p.file_name == entry.id)?;
            let mut entry = entry.clone();
            if entry.mod_id.is_none() {
                entry.mod_id = pak.mod_id.clone();
            }
            entry.data = serde_json::to_value(&pak.info).ok();
            entry.locked = Some(Locked::Bool(pak.info.is_listed));
            Some(entry)
        })
        .collect();
    for pak in paks {
        if !out.iter().any(|e| e.id == pak.file_name) {
            out.push(entry_for(pak));
        }
    }
    locked_first(out)
}

/// The modsettings.lsx format of the installed game: `bin/bg3.exe`'s file
/// version (`getOwnGameFileVersion`), v8 when unknown.
pub fn format_for(game_dir: &Path) -> Format {
    Format::for_version(exe_file_version(&game_dir.join("bin").join("bg3.exe")).as_deref())
}

/// The file version in an executable's version resource.
pub fn exe_file_version(path: &Path) -> Option<String> {
    let map = pelite::FileMap::open(path).ok()?;
    let bytes = map.as_ref();
    let info = match pelite::pe64::PeFile::from_bytes(bytes) {
        Ok(file) => {
            use pelite::pe64::Pe;
            file.resources().ok()?.version_info().ok()?
        }
        Err(_) => {
            use pelite::pe32::Pe;
            pelite::pe32::PeFile::from_bytes(bytes).ok()?.resources().ok()?.version_info().ok()?
        }
    };
    let v = info.fixed()?.dwFileVersion;
    Some(format!("{}.{}.{}.{}", v.Major, v.Minor, v.Build, v.Patch))
}

/// `exportTo`: list `order`'s enabled mods with a meta.lsx in the
/// modsettings.lsx at `from` (the game's), written to `to`. A missing file
/// starts from the game's default (what upstream's setup writes).
pub fn export(order: &[LoadOrderEntry], format: Format, from: &Path, to: &Path) -> Result<()> {
    let mut doc = lsx::read_file(from)?.unwrap_or_else(|| format.default_document());
    let infos: Vec<PakInfo> = order
        .iter()
        .filter(|e| e.enabled)
        .filter_map(info_of)
        .filter(|i| !i.uuid.is_empty() && !i.is_listed)
        .collect();
    let listed: Vec<Listed> = infos.iter().map(|info| Listed { info }).collect();
    lsx::write_mod_list(&mut doc, format, &listed)?;
    lsx::write_file(to, &doc)
}

/// `processLsxFile`: the order a modsettings.lsx gives the paks there are,
/// then managed paks it doesn't list. Warns of duplicate entries.
pub fn import(lsx_path: &Path, format: Format, paks: &[Pak]) -> Result<(Vec<LoadOrderEntry>, Vec<String>)> {
    let doc = lsx::read_file(lsx_path)?.ok_or_else(|| anyhow!("{} doesn't exist", lsx_path.display()))?;
    let (listed, duplicates) = lsx::read_mod_list(&doc, format)?;
    let mut warnings = Vec::new();
    if duplicates {
        warnings.push(
            "Duplicate Entries\nDuplicate UUIDs found in the ModOrder section of the .lsx file being imported. \
             This sometimes can cause issues with the load order."
                .to_string(),
        );
    }
    let mut order: Vec<LoadOrderEntry> = Vec::new();
    for m in &listed {
        if let Some(pak) = paks.iter().find(|p| p.info.name == m.name)
            && !order.iter().any(|e| e.id == pak.file_name)
        {
            order.push(entry_for(pak));
        }
    }
    for pak in paks.iter().filter(|p| p.mod_id.is_some()) {
        if !listed.iter().any(|m| m.name == pak.info.name) {
            order.push(entry_for(pak));
        }
    }
    Ok((locked_first(order), warnings))
}

/// `importFromBG3MM`: the current order sorted by a BG3 Mod Manager export
/// (a JSON list of `{ "UUID": … }`); mods it doesn't list go last.
pub fn import_bg3mm(json: &str, current: &[LoadOrderEntry]) -> Result<Vec<LoadOrderEntry>> {
    let list: Vec<Value> = serde_json::from_str(json.strip_prefix('\u{feff}').unwrap_or(json))?;
    let index = |uuid: Option<String>| {
        uuid.and_then(|u| list.iter().position(|e| e.get("UUID").and_then(Value::as_str) == Some(u.as_str()))).unwrap_or(usize::MAX)
    };
    let mut order = current.to_vec();
    order.sort_by_key(|e| index(info_of(e).map(|i| i.uuid)));
    Ok(order)
}

pub const EXPORT_TO_GAME: &str = "export-game";
pub const EXPORT_TO_FILE: &str = "export-file";
pub const IMPORT_FROM_GAME: &str = "import-game";
pub const IMPORT_FROM_FILE: &str = "import-file";
pub const IMPORT_FROM_BG3MM: &str = "import-bg3mm";

/// The provider. `local` stands in for the game's folder under
/// `%LOCALAPPDATA%` (tests); `None` asks [`super::local_dir`].
pub struct Bg3LoadOrder {
    pub local: Option<PathBuf>,
}

impl Bg3LoadOrder {
    fn dirs(&self, game_dir: &Path) -> Bg3Dirs {
        Bg3Dirs { local: self.local.clone().unwrap_or_else(|| super::local_dir(game_dir)) }
    }
}

impl LoadOrderProvider for Bg3LoadOrder {
    fn usage_instructions(&self) -> &'static str {
        "Drag and drop the mods on the left to reorder them. Baldur's Gate 3 loads mods in the order you set here, \
         from top to bottom; mods lower in the list win conflicts. Vortex writes the order to the game's \
         modsettings.lsx after every change and deployment. Paks without a meta.lsx are loaded by the game itself \
         and are locked in place."
    }

    fn deserialize(&self, ctx: &LoadOrderContext) -> Result<Vec<LoadOrderEntry>> {
        let dirs = self.dirs(ctx.game_dir);
        let paks = read_paks(&dirs.mods(), ctx);
        Ok(order_from(&paks, ctx.stored.unwrap_or_default()))
    }

    /// The profile's order is stored by the engine; the game gets it at once
    /// (upstream's "Auto export load order", on by default).
    fn serialize(&self, ctx: &LoadOrderContext, order: &[LoadOrderEntry], _prev: &[LoadOrderEntry]) -> Result<()> {
        let dirs = self.dirs(ctx.game_dir);
        let target = dirs.mod_settings();
        export(order, format_for(ctx.game_dir), &target, &target)
            .context("Failed to write load order. Please run the game at least once and create a profile in-game")
    }

    fn collection_key(&self, entry: &LoadOrderEntry) -> Option<String> {
        info_of(entry).filter(|i| !i.is_listed).map(|i| i.uuid)
    }

    fn actions(&self) -> Vec<LoadOrderAction> {
        vec![
            LoadOrderAction { id: EXPORT_TO_GAME, label: "Export to Game", icon: "upload", input: ActionInput::None },
            LoadOrderAction {
                id: EXPORT_TO_FILE,
                label: "Export to File...",
                icon: "file-output",
                input: ActionInput::SaveFile("modsettings.lsx", &["lsx"]),
            },
            LoadOrderAction { id: IMPORT_FROM_GAME, label: "Import from Game", icon: "download", input: ActionInput::None },
            LoadOrderAction {
                id: IMPORT_FROM_FILE,
                label: "Import from File...",
                icon: "file-input",
                input: ActionInput::OpenFile(&["lsx"]),
            },
            LoadOrderAction {
                id: IMPORT_FROM_BG3MM,
                label: "Import from BG3MM...",
                icon: "file-input",
                input: ActionInput::OpenFile(&["json"]),
            },
        ]
    }

    fn run_action(&self, ctx: &LoadOrderContext, id: &str, order: &[LoadOrderEntry], path: Option<&Path>) -> Result<ActionOutcome> {
        let dirs = self.dirs(ctx.game_dir);
        let format = format_for(ctx.game_dir);
        let game_file = dirs.mod_settings();
        let mut outcome = ActionOutcome::default();
        match id {
            EXPORT_TO_GAME | EXPORT_TO_FILE => {
                let to = if id == EXPORT_TO_GAME { game_file.clone() } else { path.ok_or_else(|| anyhow!("no file chosen"))?.to_path_buf() };
                export(order, format, &game_file, &to).context("Failed to write load order. Please run the game at least once and create a profile in-game")?;
                outcome.notice = Some(format!("Load Order Exported\n{}", to.display()));
            }
            IMPORT_FROM_GAME | IMPORT_FROM_FILE => {
                let from = if id == IMPORT_FROM_GAME { game_file } else { path.ok_or_else(|| anyhow!("no file chosen"))?.to_path_buf() };
                if id == IMPORT_FROM_GAME && !from.exists() {
                    // The game writes it on its first run: nothing to import yet.
                    return Ok(outcome);
                }
                let paks = read_paks(&dirs.mods(), ctx);
                let (imported, warnings) = import(&from, format, &paks).context("Failed to import load order")?;
                outcome.order = Some(imported);
                outcome.warnings = warnings;
                outcome.notice = Some(format!("Load Order Imported\n{}", from.display()));
            }
            IMPORT_FROM_BG3MM => {
                let from = path.ok_or_else(|| anyhow!("no file chosen"))?;
                let json = std::fs::read_to_string(from).context("Failed to import BG3MM load order file")?;
                outcome.order = Some(import_bg3mm(&json, order).context("Failed to import BG3MM load order file")?);
            }
            other => anyhow::bail!("unknown action {other}"),
        }
        Ok(outcome)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};

    use super::super::lspk::testing::{Method, write_v18};
    use super::*;
    use crate::load_order::deployed_key;
    use crate::state::ModEntry;

    fn meta(name: &str, uuid: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<save>
    <version major="4" minor="0" revision="9" build="331"/>
    <region id="Config">
        <node id="root">
            <children>
                <node id="ModuleInfo">
                    <attribute id="Author" type="LSWString" value="Tester"/>
                    <attribute id="Description" type="LSWString" value="Test mod"/>
                    <attribute id="Folder" type="LSWString" value="{name}"/>
                    <attribute id="MD5" type="LSString" value=""/>
                    <attribute id="Name" type="FixedString" value="{name}"/>
                    <attribute id="Type" type="FixedString" value="Add-on"/>
                    <attribute id="UUID" type="FixedString" value="{uuid}"/>
                    <attribute id="Version64" type="int64" value="36028797018963968"/>
                </node>
            </children>
        </node>
    </region>
</save>"#
        )
    }

    /// A pak as mods ship them: a v18 package with `Mods/<name>/meta.lsx`.
    pub(crate) fn make_pak(dir: &Path, file: &str, name: &str, uuid: &str) {
        std::fs::create_dir_all(dir).unwrap();
        let meta = meta(name, uuid);
        write_v18(
            &dir.join(file),
            &[
                (&format!("Mods/{name}/meta.lsx"), meta.as_bytes(), Method::Lz4),
                (&format!("Public/{name}/Stats/Generated/Data/Spells.txt"), b"new entry \"X\"", Method::Zlib),
            ],
        );
    }

    /// A fake `%LOCALAPPDATA%\Larian Studios\Baldur's Gate 3` for a live
    /// check of the page: `BG3_FAKE_LOCAL=<dir> cargo test -- --ignored
    /// write_fake_local`, then run the app with `VORTEX_RS_GAME_LOCAL=<dir>`.
    #[test]
    #[ignore = "writes a fixture folder for manual checks"]
    fn write_fake_local() {
        let Some(dir) = std::env::var_os("BG3_FAKE_LOCAL").map(PathBuf::from) else { return };
        let mods_dir = dir.join("Mods");
        for (i, name) in ["Alpha", "Beta", "Gamma", "Delta"].iter().enumerate() {
            make_pak(&mods_dir, &format!("{name}.pak"), name, &format!("11111111-0000-0000-0000-00000000000{}", i + 1));
        }
        // An override pak: no meta.lsx, so it isn't listed in modsettings.
        write_v18(&mods_dir.join("Override.pak"), &[("Public/Shared/Override.txt", b"x", Method::Stored)]);
        std::fs::create_dir_all(dir.join("PlayerProfiles/Public")).unwrap();
    }

    struct Fixture {
        _tmp: tempfile::TempDir,
        local: PathBuf,
        game: PathBuf,
        profile: PathBuf,
        mods: BTreeMap<String, ModEntry>,
        deployed: HashMap<String, String>,
    }

    fn fixture() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let local = tmp.path().join("local");
        let mods_dir = local.join("Mods");
        make_pak(&mods_dir, "Alpha.pak", "Alpha", "11111111-0000-0000-0000-000000000001");
        make_pak(&mods_dir, "Beta.pak", "Beta", "11111111-0000-0000-0000-000000000002");
        // A pak without meta.lsx: the game loads it on its own.
        write_v18(&mods_dir.join("Override.pak"), &[("Public/Game/x.txt", b"x", Method::Stored)]);
        let mut mods = BTreeMap::new();
        for id in ["alpha-mod", "beta-mod"] {
            mods.insert(id.to_string(), ModEntry::new_for_test(id));
        }
        let deployed = HashMap::from([
            (deployed_key(&mods_dir.join("Alpha.pak")), "alpha-mod".to_string()),
            (deployed_key(&mods_dir.join("Beta.pak")), "beta-mod".to_string()),
        ]);
        Fixture { game: tmp.path().join("game"), profile: tmp.path().join("profile"), local, _tmp: tmp, mods, deployed }
    }

    impl Fixture {
        fn ctx<'a>(&'a self, stored: Option<&'a [LoadOrderEntry]>) -> LoadOrderContext<'a> {
            LoadOrderContext {
                game_dir: &self.game,
                profile_id: "p",
                profile_dir: &self.profile,
                game_data: &self.profile,
                staging: &self.profile,
                mods: &self.mods,
                stored,
                deployed: &self.deployed,
            }
        }
        fn provider(&self) -> Bg3LoadOrder {
            Bg3LoadOrder { local: Some(self.local.clone()) }
        }
    }

    fn ids(order: &[LoadOrderEntry]) -> Vec<&str> {
        order.iter().map(|e| e.id.as_str()).collect()
    }

    #[test]
    fn reads_paks_with_their_meta_and_mods() {
        let f = fixture();
        let order = f.provider().deserialize(&f.ctx(None)).unwrap();
        // The locked pak first, then the rest as found.
        assert_eq!(ids(&order), ["Override.pak", "Alpha.pak", "Beta.pak"]);
        assert!(order[0].is_locked() && order[0].mod_id.is_none());
        assert_eq!(order[1].name, "Alpha");
        assert_eq!(order[1].mod_id.as_deref(), Some("alpha-mod"));
        assert_eq!(order[1].data.as_ref().unwrap()["uuid"], "11111111-0000-0000-0000-000000000001");
    }

    #[test]
    fn keeps_the_profile_order_drops_gone_paks_and_appends_new_ones() {
        let f = fixture();
        let stored = vec![LoadOrderEntry::new("Gone.pak", "Gone"), LoadOrderEntry::new("Beta.pak", "Beta"), LoadOrderEntry::new("Alpha.pak", "Alpha")];
        let order = f.provider().deserialize(&f.ctx(Some(&stored))).unwrap();
        assert_eq!(ids(&order), ["Override.pak", "Beta.pak", "Alpha.pak"]);
        // Re-linked to its mod.
        assert_eq!(order[1].mod_id.as_deref(), Some("beta-mod"));
    }

    #[test]
    fn order_round_trips_through_modsettings() {
        let f = fixture();
        let p = f.provider();
        let order = p.deserialize(&f.ctx(None)).unwrap();
        let reordered = vec![order[0].clone(), order[2].clone(), order[1].clone()];
        p.serialize(&f.ctx(Some(&reordered)), &reordered, &order).unwrap();
        let file = Bg3Dirs { local: f.local.clone() }.mod_settings();
        let text = std::fs::read_to_string(&file).unwrap();
        // The game's entry, then Beta and Alpha; the locked pak isn't listed.
        let beta = text.find("value=\"Beta\"").unwrap();
        assert!(text.find("GustavX").unwrap() < beta && beta < text.find("value=\"Alpha\"").unwrap());
        assert!(!text.contains("Override"));
        // Importing it back gives the same order.
        let outcome = p.run_action(&f.ctx(Some(&order)), IMPORT_FROM_GAME, &order, None).unwrap();
        assert_eq!(ids(&outcome.order.unwrap()), ["Beta.pak", "Alpha.pak"]);
        // Disabled entries are left out of the game's list.
        let mut off = reordered.clone();
        off[1].enabled = false;
        p.serialize(&f.ctx(Some(&off)), &off, &reordered).unwrap();
        assert!(!std::fs::read_to_string(&file).unwrap().contains("value=\"Beta\""));
    }

    #[test]
    fn export_keeps_the_game_file_and_writes_files_elsewhere() {
        let f = fixture();
        let p = f.provider();
        let order = p.deserialize(&f.ctx(None)).unwrap();
        let file = Bg3Dirs { local: f.local.clone() }.mod_settings();
        let mut doc = Format::V8.default_document();
        doc.children.push(lsx::Element::new("extra").with_attr("keep", "yes"));
        lsx::write_file(&file, &doc).unwrap();
        let out = f.profile.join("exported.lsx");
        let outcome = p.run_action(&f.ctx(Some(&order)), EXPORT_TO_FILE, &order, Some(&out)).unwrap();
        assert!(outcome.notice.unwrap().starts_with("Load Order Exported"));
        let text = std::fs::read_to_string(&out).unwrap();
        assert!(text.contains("keep=\"yes\"") && text.contains("value=\"Alpha\""));
        // The game's file is untouched by an export to a file.
        assert!(!std::fs::read_to_string(&file).unwrap().contains("Alpha"));
    }

    #[test]
    fn imports_a_bg3mm_order() {
        let f = fixture();
        let order = f.provider().deserialize(&f.ctx(None)).unwrap();
        let json = r#"[{"UUID": "11111111-0000-0000-0000-000000000002", "Name": "Beta"}, {"UUID": "11111111-0000-0000-0000-000000000001"}]"#;
        let out = f.profile.join("bg3mm.json");
        std::fs::create_dir_all(&f.profile).unwrap();
        std::fs::write(&out, json).unwrap();
        let outcome = f.provider().run_action(&f.ctx(Some(&order)), IMPORT_FROM_BG3MM, &order, Some(&out)).unwrap();
        assert_eq!(ids(&outcome.order.unwrap()), ["Beta.pak", "Alpha.pak", "Override.pak"]);
    }

    #[test]
    fn a_collection_entry_matches_by_uuid() {
        let f = fixture();
        let p = f.provider();
        let order = p.deserialize(&f.ctx(None)).unwrap();
        let mut theirs = LoadOrderEntry::new("their-beta-file.pak", "Renamed");
        theirs.data = Some(serde_json::json!({ "uuid": "11111111-0000-0000-0000-000000000002", "isListed": false,
            "author": "", "description": "", "folder": "", "md5": "", "name": "", "type": "", "version": "", "publishHandle": "" }));
        let applied = crate::load_order::apply_wanted(&p, &[theirs, LoadOrderEntry::new("Alpha.pak", "Alpha")], &order, &f.mods);
        assert_eq!(ids(&applied), ["Override.pak", "Beta.pak", "Alpha.pak"]);
    }
}
