//! Load orders: the archive order (port of `load_order.archive.ts`) and the
//! REDmod order (the parts of `load_order.ts` / `load_order.types.ts` that
//! turn a load order into redMod's modlist).
//!
//! Both orders are on the load order API (`load_orders.rs`), which keeps them
//! per profile like upstream. Deployments between a collection's install
//! phases don't sync them: those write the files from the collection's
//! order or the files written before, as here.

use std::cmp::Ordering;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde_json::Value;

use super::layouts::{
    ARCHIVE_MOD_CANONICAL_PREFIX, ARCHIVE_MOD_FILE_EXTENSION, REDMOD_BASEDIR, REDMOD_INFO_FILENAME,
};
use super::paths;
use crate::games::DeployedMod;

/// `REDMOD_LOAD_ORDER_ID`.
pub(crate) const REDMOD_LOAD_ORDER_ID: &str = "cyberpunk2077-redmod";
/// `ARCHIVE_LOAD_ORDER_ID`.
pub(crate) const ARCHIVE_LOAD_ORDER_ID: &str = "cyberpunk2077-archive";

/// The game reads this from `archive/pc/mod`: listed archives load first, in
/// order, then the rest.
pub(crate) const ARCHIVE_MODLIST_FILENAME: &str = "modlist.txt";

/// redMod and the game only read modlists with Windows line endings.
pub(crate) const WINDOWS_LINE_ENDING: &str = "\r\n";

/// Milliseconds since the epoch (`Date.now()`), used to name temp files.
pub(crate) fn now_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default()
}

/// Writes `<path>.<id>.tmp`, then renames it over `path`.
pub(crate) fn write_file_atomically(path: &Path, id: u128, contents: &str) -> Result<()> {
    let name = paths::basename(&path.to_string_lossy()).to_string();
    let mut temp = path.as_os_str().to_owned();
    temp.push(format!(".{id}.tmp"));
    let temp = PathBuf::from(temp);
    fs::write(&temp, contents)
        .and_then(|()| fs::rename(&temp, path))
        .with_context(|| format!("Couldn't write {name}"))
}

/// Non-empty lines of a modlist; `Ok(None)` when there is no file.
pub(crate) fn read_lines(path: &Path, trim: bool) -> std::io::Result<Option<Vec<String>>> {
    match fs::read_to_string(path) {
        Ok(contents) => Ok(Some(
            contents
                .split('\n')
                .map(|line| line.strip_suffix('\r').unwrap_or(line))
                .map(|line| if trim { line.trim() } else { line })
                .filter(|line| !line.is_empty())
                .map(str::to_string)
                .collect(),
        )),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

//
// Collection load orders
//

/// One REDmod entry of a collection's load order.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CollectionRedmodEntry {
    /// Folder name under `mods/` (basename of `data.redmodInfo.relativePath`).
    pub dir_name: String,
    pub enabled: bool,
}

/// The orders a collection carries for this game.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct CollectionOrders {
    pub redmods: Option<Vec<CollectionRedmodEntry>>,
    /// Archive file names, earlier first.
    pub archives: Option<Vec<String>>,
}

fn redmod_entries(entries: &[Value]) -> Vec<CollectionRedmodEntry> {
    entries
        .iter()
        .filter_map(|entry| {
            let relative = entry.pointer("/data/redmodInfo/relativePath")?.as_str()?;
            Some(CollectionRedmodEntry {
                dir_name: paths::basename(relative).to_string(),
                enabled: entry
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(true),
            })
        })
        .collect()
}

fn archive_entries(entries: &[Value]) -> Vec<String> {
    entries
        .iter()
        .filter_map(|entry| entry.get("id")?.as_str().map(str::to_string))
        .collect()
}

fn looks_like_archive_order(entries: &[Value]) -> bool {
    !entries.is_empty()
        && entries.iter().all(|e| {
            e.pointer("/data/redmodInfo").is_none()
                && e.get("id").and_then(Value::as_str).is_some_and(|id| {
                    paths::extname(id).eq_ignore_ascii_case(ARCHIVE_MOD_FILE_EXTENSION)
                })
        })
}

impl CollectionOrders {
    /// Reads the collection's `loadOrder` as given: an array (the primary
    /// order, REDmods), an object keyed by load order id, or an object with
    /// `loadOrder` and `fbLoadOrders: [{ id, entries }]`.
    pub(crate) fn parse(value: &Value) -> Self {
        let mut orders = Self::default();
        let mut take = |id: Option<&str>, entries: &[Value]| {
            let is_archive = id == Some(ARCHIVE_LOAD_ORDER_ID)
                || (id.is_none() && looks_like_archive_order(entries));
            if is_archive {
                orders.archives = Some(archive_entries(entries));
            } else if id.is_none() || id == Some(REDMOD_LOAD_ORDER_ID) {
                orders.redmods = Some(redmod_entries(entries));
            }
        };
        match value {
            Value::Array(entries) => take(None, entries),
            Value::Object(object) => {
                if let Some(Value::Array(entries)) = object.get("loadOrder") {
                    take(None, entries);
                }
                for id in [REDMOD_LOAD_ORDER_ID, ARCHIVE_LOAD_ORDER_ID] {
                    if let Some(Value::Array(entries)) = object.get(id) {
                        take(Some(id), entries);
                    }
                }
                if let Some(Value::Array(named)) = object.get("fbLoadOrders") {
                    for order in named {
                        if let (Some(id), Some(Value::Array(entries))) = (
                            order.get("id").and_then(Value::as_str),
                            order.get("entries"),
                        ) {
                            take(Some(id), entries);
                        }
                    }
                }
            }
            _ => {}
        }
        orders
    }
}

//
// Archives
//

/// `slotFor`: just after the archive this one follows alphabetically, else
/// just before the first it precedes.
fn slot_for(in_order: &[String], name: &str) -> usize {
    let predecessor = in_order.iter().filter(|n| n.as_str() < name).max();
    if let Some(predecessor) = predecessor {
        return in_order
            .iter()
            .position(|n| n == predecessor)
            .map_or(0, |i| i + 1);
    }
    in_order
        .iter()
        .min()
        .and_then(|successor| in_order.iter().position(|n| n == successor))
        .unwrap_or(0)
}

/// `archiveLoadOrderFrom`: the archives in modlist order, with each archive
/// the modlist doesn't name in its alphabetical place.
pub(crate) fn archive_load_order_from(
    names: &[String],
    mod_list: Option<&[String]>,
) -> Vec<String> {
    let mut listed: Vec<String> = Vec::new();
    for entry in mod_list.unwrap_or_default() {
        let on_disk = names
            .iter()
            .find(|n| n.to_lowercase() == entry.to_lowercase());
        if let Some(on_disk) = on_disk.filter(|n| !listed.contains(n)) {
            listed.push(on_disk.clone());
        }
    }
    let mut unlisted: Vec<&String> = names.iter().filter(|n| !listed.contains(n)).collect();
    unlisted.sort();
    let mut in_order = listed;
    for name in unlisted {
        let slot = slot_for(&in_order, name);
        in_order.insert(slot, name.clone());
    }
    in_order
}

/// `modListFor`: `None` when the default (ascending) order needs no modlist.
pub(crate) fn mod_list_for(order: &[String]) -> Option<&[String]> {
    let ascending = order
        .windows(2)
        .all(|pair| pair[0].cmp(&pair[1]) != Ordering::Greater);
    (!ascending).then_some(order)
}

/// `archiveFileNamesIn`.
pub(crate) fn archive_file_names_in(dir: &Path) -> Result<Vec<String>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err).with_context(|| format!("Couldn't list {}", dir.display())),
    };
    let mut names = Vec::new();
    for entry in entries {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if paths::path_eq(ARCHIVE_MOD_FILE_EXTENSION, paths::extname(&name)) {
            names.push(name);
        }
    }
    Ok(names)
}

/// Reads the archives and modlist in `archive/pc/mod`, then writes the
/// modlist the order needs or removes it (`writeArchiveModList` after
/// `readArchiveLoadOrder`). A collection's order replaces the one on disk.
pub(crate) fn write_archive_load_order(
    game_dir: &Path,
    collection_order: Option<&[String]>,
) -> Result<()> {
    let dir = game_dir.join(ARCHIVE_MOD_CANONICAL_PREFIX);
    let names = archive_file_names_in(&dir)?;
    let modlist_path = dir.join(ARCHIVE_MODLIST_FILENAME);
    let on_disk = read_lines(&modlist_path, true)
        .with_context(|| format!("Couldn't read {}", modlist_path.display()))?;

    let order = archive_load_order_from(&names, collection_order.or(on_disk.as_deref()));
    match mod_list_for(&order) {
        None => match fs::remove_file(&modlist_path) {
            Err(err) if err.kind() != ErrorKind::NotFound => {
                Err(err).with_context(|| format!("Couldn't remove {}", modlist_path.display()))
            }
            _ => Ok(()),
        },
        Some(mod_list) => write_file_atomically(
            &modlist_path,
            now_millis(),
            &mod_list.join(WINDOWS_LINE_ENDING),
        ),
    }
}

//
// REDmods
//

/// A REDmod one of the enabled mods deploys (`mods/<dir_name>/info.json`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DeployedRedmod {
    pub dir_name: String,
}

/// REDmods in each mod's staging folder, in deployment order. Upstream lists
/// the mods the REDmod installer tagged; the port has no mod attributes, so
/// it looks for `mods/<name>/info.json` instead.
pub(crate) fn deployed_redmods(mods: &[DeployedMod]) -> Vec<DeployedRedmod> {
    let mut found = Vec::new();
    for deployed in mods {
        let Ok(entries) = fs::read_dir(deployed.staging.join(REDMOD_BASEDIR)) else {
            continue;
        };
        let mut dirs: Vec<String> = entries
            .filter_map(Result::ok)
            .filter(|entry| entry.path().is_dir())
            .filter(|entry| has_info_json(&entry.path()))
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        dirs.sort();
        found.extend(dirs.into_iter().map(|dir_name| DeployedRedmod { dir_name }));
    }
    found
}

fn has_info_json(dir: &Path) -> bool {
    fs::read_dir(dir).is_ok_and(|entries| {
        entries.filter_map(Result::ok).any(|entry| {
            // Move deployment leaves `info.json.vortex_lnk` while the file is in the game.
            entry.path().is_file()
                && crate::deploy::staged_name(&entry.file_name().to_string_lossy())
                    .eq_ignore_ascii_case(REDMOD_INFO_FILENAME)
        })
    })
}

/// The REDmod modlist (`loadOrderToREDdeployModList`): enabled REDmods by
/// `byIndexWithNewAtTheBack`, then `thenByDirnameAscending`. The index comes
/// from the collection's order if there is one, else from the modlist written
/// last time; REDmods in neither go at the back.
pub(crate) fn redmod_mod_list(
    redmods: &[DeployedRedmod],
    collection: Option<&[CollectionRedmodEntry]>,
    previous: Option<&[String]>,
) -> Vec<String> {
    let index_of = |name: &str| -> Option<usize> {
        match collection {
            Some(entries) => entries
                .iter()
                .position(|e| e.dir_name.eq_ignore_ascii_case(name)),
            None => previous?.iter().position(|p| p.eq_ignore_ascii_case(name)),
        }
    };
    let disabled = |name: &str| {
        collection.is_some_and(|entries| {
            entries
                .iter()
                .any(|e| !e.enabled && e.dir_name.eq_ignore_ascii_case(name))
        })
    };
    let back = redmods
        .len()
        .max(collection.map_or(0, <[_]>::len))
        .max(previous.map_or(0, <[_]>::len));

    let mut ordered: Vec<(usize, &str)> = redmods
        .iter()
        .map(|r| (index_of(&r.dir_name).unwrap_or(back), r.dir_name.as_str()))
        .collect();
    ordered.sort();

    let mut mod_list: Vec<String> = Vec::new();
    for (_, name) in ordered {
        // Two mods shipping the same REDmod deploy one folder.
        if !disabled(name) && !mod_list.iter().any(|n| n.eq_ignore_ascii_case(name)) {
            mod_list.push(name.to_string());
        }
    }
    mod_list
}

/// `modListOnDisk`: `Some(empty)` when there's no file, `None` when it can't be read.
pub(crate) fn mod_list_on_disk(path: &Path) -> Option<Vec<String>> {
    match read_lines(path, false) {
        Ok(lines) => Some(lines.unwrap_or_default()),
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn strings(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    #[test]
    fn archive_order_keeps_listed_and_slots_the_rest() {
        let names = strings(&["b.archive", "a.archive", "d.archive", "c.archive"]);
        let listed = strings(&["D.archive", "b.archive", "gone.archive"]);
        // `a` precedes everything listed, so it goes before the first it precedes (`b`).
        assert_eq!(
            archive_load_order_from(&names, Some(&listed)),
            strings(&["d.archive", "a.archive", "b.archive", "c.archive"])
        );
        assert_eq!(
            archive_load_order_from(&names, None),
            strings(&["a.archive", "b.archive", "c.archive", "d.archive"])
        );
        assert_eq!(mod_list_for(&strings(&["a", "b"])), None);
        assert_eq!(
            mod_list_for(&strings(&["b", "a"])),
            Some(&strings(&["b", "a"])[..])
        );
    }

    #[test]
    fn writes_or_removes_the_archive_modlist() {
        let game = tempfile::tempdir().unwrap();
        let dir = game.path().join("archive/pc/mod");
        fs::create_dir_all(&dir).unwrap();
        for name in ["a.archive", "b.archive", "c.archive", "z.txt"] {
            fs::write(dir.join(name), "").unwrap();
        }
        fs::write(dir.join("modlist.txt"), "c.archive\n b.archive \n\n").unwrap();
        write_archive_load_order(game.path(), None).unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("modlist.txt")).unwrap(),
            "c.archive\r\na.archive\r\nb.archive"
        );

        // A collection asking for the default order needs no modlist.
        write_archive_load_order(game.path(), Some(&strings(&["a.archive"]))).unwrap();
        assert!(!dir.join("modlist.txt").exists());
    }

    #[test]
    fn parses_collection_orders() {
        let redmod = json!({ "id": "x", "name": "x", "enabled": false, "data": { "redmodInfo": { "relativePath": "mods\\Foo" } } });
        let archive = json!({ "id": "Foo.archive", "name": "Foo.archive", "enabled": true });
        assert_eq!(
            CollectionOrders::parse(&json!([redmod])).redmods,
            Some(vec![CollectionRedmodEntry {
                dir_name: "Foo".into(),
                enabled: false
            }])
        );
        let orders = CollectionOrders::parse(&json!({
            "loadOrder": [redmod],
            "fbLoadOrders": [{ "id": "cyberpunk2077-archive", "entries": [archive] }],
        }));
        assert_eq!(orders.archives, Some(strings(&["Foo.archive"])));
        assert!(orders.redmods.is_some());
        assert_eq!(
            CollectionOrders::parse(&json!([archive])).archives,
            Some(strings(&["Foo.archive"]))
        );
    }

    /// Upstream exports the named orders beside `loadOrder`, not inside it
    /// (NCR - CORE 2.5: an empty `loadOrder` and 299 archives in `fbLoadOrders`).
    #[test]
    fn reads_named_orders_next_to_load_order_in_a_manifest() {
        let manifest: crate::collections::types::CollectionJson = serde_json::from_value(json!({
            "info": { "name": "T", "domainName": "cyberpunk2077" },
            "loadOrder": [],
            "fbLoadOrders": [
                { "id": "cyberpunk2077-archive", "entries": [
                    { "id": "! b.archive", "name": "! b.archive", "enabled": true },
                    { "id": "a.archive", "name": "a.archive", "enabled": true }
                ] },
                { "id": "cyberpunk2077-redmod", "entries": [] }
            ]
        }))
        .unwrap();
        assert!(manifest.extra.is_empty(), "fbLoadOrders is a known key");
        let orders = CollectionOrders::parse(&manifest.load_orders().unwrap());
        assert_eq!(orders.archives, Some(strings(&["! b.archive", "a.archive"])));
        assert_eq!(orders.redmods, Some(Vec::new()));

        // Without named orders the primary one is used as it is.
        let plain: crate::collections::types::CollectionJson = serde_json::from_value(json!({
            "info": { "name": "T", "domainName": "cyberpunk2077" },
            "loadOrder": [{ "id": "a.archive", "enabled": true }]
        }))
        .unwrap();
        assert_eq!(plain.load_orders(), Some(json!([{ "id": "a.archive", "enabled": true }])));
    }

    #[test]
    fn redmod_order() {
        let redmods: Vec<DeployedRedmod> = ["c", "a", "b"]
            .iter()
            .map(|n| DeployedRedmod {
                dir_name: n.to_string(),
            })
            .collect();
        assert_eq!(
            redmod_mod_list(&redmods, None, None),
            strings(&["a", "b", "c"])
        );
        assert_eq!(
            redmod_mod_list(&redmods, None, Some(&strings(&["C", "x"]))),
            strings(&["c", "a", "b"])
        );
        let collection = vec![
            CollectionRedmodEntry {
                dir_name: "b".into(),
                enabled: true,
            },
            CollectionRedmodEntry {
                dir_name: "a".into(),
                enabled: false,
            },
        ];
        assert_eq!(
            redmod_mod_list(&redmods, Some(&collection), Some(&strings(&["c"]))),
            strings(&["b", "c"])
        );
    }
}
