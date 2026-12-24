//! Vortex's state database, read from a copy.
//!
//! Vortex 2 keeps its Redux state in a LevelDB folder (`%APPDATA%\Vortex\state.v2`,
//! upstream `src/main/src/store/LevelPersist.ts` through DuckDB's `level_pivot`
//! in raw mode). Every leaf of the state is one key: the path from the hive
//! down, joined with `###` (`persistent###mods###skyrimse###<id>###attributes###name`),
//! and its value is the leaf as JSON. Plain objects are split into their
//! leaves, arrays and other values are stored whole (`stateDiff.ts`), and
//! loading puts them back together the way `ReduxPersistorIPC.insertValueAtLeaf` does.
//!
//! The user's own database is never opened: its files are copied to a
//! temporary folder first (opening a LevelDB writes to it) and only the copy
//! is read, then deleted.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rusty_leveldb::{DB, LdbIterator, Options};
use serde_json::{Map, Value};

/// Upstream's key separator (`LevelPersist.ts` `SEPARATOR`).
pub const SEPARATOR: &str = "###";

/// The parts of Vortex's state the import reads (whole subtrees).
pub const WANTED: &[&[&str]] = &[
    &["persistent", "mods"],
    &["persistent", "profiles"],
    &["persistent", "downloads", "files"],
    &["persistent", "loadOrder"],
    &["persistent", "loadOrders"],
    &["persistent", "categories"],
    &["settings", "gameMode", "discovered"],
    &["settings", "mods"],
    &["settings", "downloads", "path"],
    &["settings", "profiles"],
    &["settings", "interface", "primaryTool"],
    &["settings", "interface", "tools"],
    &["user", "multiUser"],
];

/// Does a key (split into its parts) lie in one of the `wanted` subtrees?
fn is_wanted(parts: &[&str], wanted: &[&[&str]]) -> bool {
    wanted.iter().any(|w| parts.len() >= w.len() && parts[..w.len()] == **w)
}

/// Put `value` at `path` in `root`, making the objects on the way (upstream
/// `insertValueAtLeaf`: a non-object in the way is replaced).
pub fn insert_at(root: &mut Map<String, Value>, path: &[&str], value: Value) {
    let Some((last, parents)) = path.split_last() else { return };
    let mut cur = root;
    for p in parents {
        let entry = cur.entry(p.to_string()).or_insert_with(|| Value::Object(Map::new()));
        if !entry.is_object() {
            *entry = Value::Object(Map::new());
        }
        let Value::Object(next) = entry else { unreachable!() };
        cur = next;
    }
    cur.insert(last.to_string(), value);
}

/// One stored value: JSON, `""` for an empty value (upstream `deserialize`);
/// `None` when it doesn't parse (upstream drops it as `undefined`).
fn parse_value(bytes: &[u8]) -> Option<Value> {
    if bytes.is_empty() {
        return Some(Value::String(String::new()));
    }
    serde_json::from_slice(bytes).ok()
}

/// Copy the database folder's files (not its `LOCK`) into `to`, a new folder.
/// They hold Vortex's login too: on Unix only the user can open the folder.
fn copy_db(from: &Path, to: &Path) -> Result<()> {
    let mut folder = fs::DirBuilder::new();
    folder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
    folder.create(to).with_context(|| format!("creating {}", to.display()))?;
    let entries = fs::read_dir(from).with_context(|| format!("reading {}", from.display()))?;
    for e in entries {
        let e = e?;
        let name = e.file_name();
        if name.eq_ignore_ascii_case("LOCK") || !e.file_type()?.is_file() {
            continue;
        }
        fs::copy(e.path(), to.join(&name)).with_context(|| {
            format!("copying {} (close Vortex and try again if it is running)", e.path().display())
        })?;
    }
    Ok(())
}

/// A temporary folder removed when dropped.
struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Read the `wanted` subtrees of the LevelDB database in `db_dir`, from a
/// copy made under `scratch`. The result is an object of hives.
pub fn read_copy(db_dir: &Path, scratch: &Path, wanted: &[&[&str]]) -> Result<Value> {
    if !db_dir.join("CURRENT").is_file() {
        anyhow::bail!("{} is not a Vortex database (no CURRENT file)", db_dir.display());
    }
    let copy = TempDir(scratch.join(format!("vortex-state-{}", uuid::Uuid::new_v4().simple())));
    copy_db(db_dir, &copy.0)?;
    read_dir(&copy.0, wanted)
}

/// Read a database folder directly. Opening it writes to it (LevelDB
/// recovers its log on open): only for copies and tests.
pub fn read_dir(dir: &Path, wanted: &[&[&str]]) -> Result<Value> {
    let options = Options { create_if_missing: false, ..Options::default() };
    let mut db = DB::open(dir, options).map_err(|e| anyhow::anyhow!("opening the Vortex database: {e}"))?;
    let mut root = Map::new();
    {
        let mut it = db.new_iter().map_err(|e| anyhow::anyhow!("reading the Vortex database: {e}"))?;
        while let Some((k, v)) = it.next() {
            let key = String::from_utf8_lossy(&k);
            let parts: Vec<&str> = key.split(SEPARATOR).collect();
            if !is_wanted(&parts, wanted) {
                continue;
            }
            if let Some(value) = parse_value(&v) {
                insert_at(&mut root, &parts, value);
            }
        }
    }
    let _ = db.close();
    Ok(Value::Object(root))
}

/// Write `state` (an object of hives) as Vortex would: one key per leaf of
/// its plain objects. For tests: builds a synthetic Vortex database.
pub fn write_dir(dir: &Path, state: &Value) -> Result<()> {
    fn leaves(path: &mut Vec<String>, v: &Value, out: &mut Vec<(String, String)>) {
        match v {
            Value::Object(map) => {
                for (k, child) in map {
                    path.push(k.clone());
                    leaves(path, child, out);
                    path.pop();
                }
            }
            other => out.push((path.join(SEPARATOR), other.to_string())),
        }
    }
    let mut kvs = Vec::new();
    leaves(&mut Vec::new(), state, &mut kvs);
    let options = Options { create_if_missing: true, ..Options::default() };
    let mut db = DB::open(dir, options).map_err(|e| anyhow::anyhow!("creating the database: {e}"))?;
    for (k, v) in kvs {
        db.put(k.as_bytes(), v.as_bytes()).map_err(|e| anyhow::anyhow!("writing {k}: {e}"))?;
    }
    db.flush().map_err(|e| anyhow::anyhow!("flushing the database: {e}"))?;
    db.close().map_err(|e| anyhow::anyhow!("closing the database: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn round_trip_through_a_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("state.v2");
        let state = json!({
            "persistent": {
                "mods": { "skyrimse": { "m1": { "id": "m1", "attributes": { "name": "One", "installTime": "2024-01-01T00:00:00.000Z" }, "rules": [ { "type": "after", "reference": { "id": "m2" } } ] } } },
                "profiles": { "p1": { "id": "p1", "gameId": "skyrimse", "modState": { "m1": { "enabled": true } } } },
                "other": { "x": 1 }
            },
            "settings": { "mods": { "installPath": { "skyrimse": "D:\\Staging\\{game}" } }, "window": { "maximized": true } },
            "session": { "ignored": true }
        });
        write_dir(&db, &state).unwrap();
        let scratch = tmp.path().join("scratch");
        let read = read_copy(&db, &scratch, WANTED).unwrap();
        assert_eq!(read["persistent"]["mods"], state["persistent"]["mods"]);
        assert_eq!(read["persistent"]["profiles"], state["persistent"]["profiles"]);
        assert_eq!(read["settings"]["mods"], state["settings"]["mods"]);
        assert!(read["persistent"].get("other").is_none(), "only what the import needs");
        assert!(read.get("session").is_none());
        assert!(read["settings"].get("window").is_none());
        // The copy is gone, the original is still there.
        assert_eq!(fs::read_dir(&scratch).unwrap().count(), 0);
        assert!(db.join("CURRENT").is_file());
    }

    /// The database holds Vortex's login too.
    #[cfg(unix)]
    #[test]
    fn the_copy_is_the_users_only() {
        let tmp = tempfile::tempdir().unwrap();
        let (db, copy) = (tmp.path().join("state.v2"), tmp.path().join("scratch/copy"));
        write_dir(&db, &json!({ "confidential": { "account": { "nexus": { "APIKey": "key" } } } })).unwrap();
        copy_db(&db, &copy).unwrap();
        assert!(copy.join("CURRENT").is_file());
        assert_eq!(crate::fsops::mode_of(&copy), 0o700);
    }

    #[test]
    fn leaves_build_objects_like_upstream() {
        let mut root = Map::new();
        insert_at(&mut root, &["a", "b", "c"], json!(1));
        insert_at(&mut root, &["a", "b", "d"], json!([1, 2]));
        insert_at(&mut root, &["a", "x"], json!("s"));
        // A leaf where an object is wanted is replaced.
        insert_at(&mut root, &["a", "x", "y"], json!(true));
        assert_eq!(Value::Object(root), json!({ "a": { "b": { "c": 1, "d": [1, 2] }, "x": { "y": true } } }));
        assert_eq!(parse_value(b""), Some(json!("")));
        assert_eq!(parse_value(b"{nope"), None);
    }

    #[test]
    fn not_a_database() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(read_copy(tmp.path(), &tmp.path().join("s"), WANTED).is_err());
    }
}

