//! The library's side tables in the SQLite index (`index.db`, schema 2):
//! folders, collections (photo albums, music playlists), recently opened
//! files and the #shard-index backup references.
//!
//! Before 0.11.0 each of these was a whole-file JSON document next to the
//! manifests (`folders.json`, `albums.json`, `playlists.json`,
//! `recents.json`, `catalog_refs.json`, `catalog_refs.dirty.json`).
//! `migrate_side_files` moves them in once, automatically: everything in one
//! transaction, read back and compared before it commits, then each JSON
//! file is renamed to `<name>.pre-sqlite-0.11.0` (never deleted). If anything
//! fails nothing is changed, the library keeps using the JSON files for this
//! run, and the move is tried again at the next start.
//!
//! Adding a new kind of data (a new media type, say): give it tables in a new
//! schema step in `index_db.rs`, and if it used to live in a JSON file add
//! that file to `SIDE_FILES` and an import arm in `import_one`, with a check
//! in `verify_one`. See docs/SQLITE_PLAN.md, "Adding a new kind of data".

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{Map, Value};

use super::albums::{Album, AlbumStore};
use super::folders::{Folder, FolderStore};
use crate::error::{Error, Result};
use crate::index_db::{meta_get, meta_set, IndexDb};
use crate::util;

/// Where a side table is kept: its old JSON file (profiles whose file index
/// is not in SQLite yet, or when the move failed this run) or the database.
#[derive(Clone)]
pub enum Persist {
    Json(PathBuf),
    Db(Arc<IndexDb>),
}

/// What the JSON files are renamed to once they are in the database.
pub const SIDE_SUFFIX: &str = ".pre-sqlite-0.11.0";

/// Collection kinds (the `kind` column). A future kind of list is a new
/// string here; the tables don't change.
pub const KIND_ALBUM: &str = "album";
pub const KIND_PLAYLIST: &str = "playlist";

/// The JSON files that move into the database, in the order they are moved.
pub const SIDE_FILES: [&str; 6] =
    ["folders.json", "albums.json", "playlists.json", "recents.json", "catalog_refs.json", "catalog_refs.dirty.json"];

// --- folders -----------------------------------------------------------------------

pub fn load_folders(c: &Connection) -> Result<BTreeMap<String, Folder>> {
    let mut stmt = c.prepare("SELECT id, name, parent, created_at, updated_at, trashed_at FROM folders")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            Folder { name: r.get(1)?, parent: r.get(2)?, created_at: r.get(3)?, updated_at: r.get(4)?, trashed_at: r.get(5)? },
        ))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn put_folder(c: &Connection, id: &str, f: &Folder) -> Result<()> {
    c.execute(
        "INSERT INTO folders (id, name, parent, created_at, updated_at, trashed_at) VALUES (?1,?2,?3,?4,?5,?6)
         ON CONFLICT(id) DO UPDATE SET name=excluded.name, parent=excluded.parent, created_at=excluded.created_at,
           updated_at=excluded.updated_at, trashed_at=excluded.trashed_at",
        params![id, f.name, f.parent, f.created_at, f.updated_at, f.trashed_at],
    )?;
    Ok(())
}

pub fn delete_folder(c: &Connection, id: &str) -> Result<()> {
    c.execute("DELETE FROM folders WHERE id = ?1", params![id])?;
    Ok(())
}

// --- collections (albums, playlists) -------------------------------------------------

pub fn load_collections(c: &Connection, kind: &str) -> Result<BTreeMap<String, Album>> {
    let mut out: BTreeMap<String, Album> = BTreeMap::new();
    {
        let mut stmt = c.prepare("SELECT id, name, created_at, updated_at FROM collections WHERE kind = ?1")?;
        let rows = stmt.query_map(params![kind], |r| {
            Ok((r.get::<_, String>(0)?, Album { name: r.get(1)?, files: vec![], created_at: r.get(2)?, updated_at: r.get(3)? }))
        })?;
        for r in rows {
            let (id, a) = r?;
            out.insert(id, a);
        }
    }
    let mut stmt = c.prepare("SELECT collection_id, file_id FROM collection_files WHERE kind = ?1 ORDER BY collection_id, pos")?;
    for r in stmt.query_map(params![kind], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (cid, fid) = r?;
        if let Some(a) = out.get_mut(&cid) {
            a.files.push(fid);
        }
    }
    Ok(out)
}

pub fn put_collection(c: &Connection, kind: &str, id: &str, a: &Album) -> Result<()> {
    c.execute(
        "INSERT INTO collections (kind, id, name, created_at, updated_at) VALUES (?1,?2,?3,?4,?5)
         ON CONFLICT(kind, id) DO UPDATE SET name=excluded.name, created_at=excluded.created_at, updated_at=excluded.updated_at",
        params![kind, id, a.name, a.created_at, a.updated_at],
    )?;
    c.execute("DELETE FROM collection_files WHERE kind = ?1 AND collection_id = ?2", params![kind, id])?;
    let mut stmt = c.prepare("INSERT INTO collection_files (kind, collection_id, pos, file_id) VALUES (?1,?2,?3,?4)")?;
    for (i, f) in a.files.iter().enumerate() {
        stmt.execute(params![kind, id, i as i64, f])?;
    }
    Ok(())
}

pub fn delete_collection(c: &Connection, kind: &str, id: &str) -> Result<()> {
    c.execute("DELETE FROM collections WHERE kind = ?1 AND id = ?2", params![kind, id])?;
    Ok(())
}

// --- recents -------------------------------------------------------------------------

pub fn load_recents(c: &Connection) -> Result<HashMap<String, f64>> {
    let mut stmt = c.prepare("SELECT file_id, opened_at FROM recents")?;
    let out = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?)))?.collect::<rusqlite::Result<_>>()?;
    Ok(out)
}

pub fn put_recent(c: &Connection, id: &str, at: f64) -> Result<()> {
    c.execute(
        "INSERT INTO recents (file_id, opened_at) VALUES (?1, ?2) ON CONFLICT(file_id) DO UPDATE SET opened_at = excluded.opened_at",
        params![id, at],
    )?;
    Ok(())
}

pub fn delete_recent(c: &Connection, id: &str) -> Result<bool> {
    Ok(c.execute("DELETE FROM recents WHERE file_id = ?1", params![id])? > 0)
}

// --- backup references -----------------------------------------------------------------

pub fn load_refs(c: &Connection) -> Result<Map<String, Value>> {
    let mut stmt = c.prepare("SELECT key, ref FROM backup_refs WHERE ref IS NOT NULL")?;
    let out = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, Value::String(r.get(1)?))))?.collect::<rusqlite::Result<_>>()?;
    Ok(out)
}

pub fn load_dirty(c: &Connection) -> Result<BTreeSet<String>> {
    let mut stmt = c.prepare("SELECT key FROM backup_refs WHERE dirty <> 0")?;
    let out = stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(out)
}

/// Set (or with `None` remove) the reference for `key`; returns the old one.
pub fn set_ref(c: &Connection, key: &str, r: Option<&str>) -> Result<Option<String>> {
    let old: Option<String> = c.query_row("SELECT ref FROM backup_refs WHERE key = ?1", params![key], |x| x.get(0)).optional()?.flatten();
    c.execute(
        "INSERT INTO backup_refs (key, ref) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET ref = excluded.ref",
        params![key, r],
    )?;
    c.execute("DELETE FROM backup_refs WHERE key = ?1 AND ref IS NULL AND dirty = 0", params![key])?;
    Ok(old)
}

pub fn set_dirty(c: &Connection, key: &str, dirty: bool) -> Result<()> {
    c.execute(
        "INSERT INTO backup_refs (key, dirty) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET dirty = excluded.dirty",
        params![key, dirty as i64],
    )?;
    c.execute("DELETE FROM backup_refs WHERE key = ?1 AND ref IS NULL AND dirty = 0", params![key])?;
    Ok(())
}

// --- the one-time move from JSON -------------------------------------------------------

#[derive(Debug, Default)]
pub struct SideReport {
    /// (file name, rows added) for each file that was moved this run
    pub moved: Vec<(String, usize)>,
    /// JSON files that could not be renamed (retried next start)
    pub rename_failed: Vec<String>,
}

#[cfg(test)]
thread_local! {
    /// Tests: make the read-back check fail, as a migration bug would.
    pub static FAIL_SIDE_READBACK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// What one JSON file holds, parsed with the same rules the JSON stores use.
enum Parsed {
    Folders(BTreeMap<String, Folder>),
    Collections(&'static str, BTreeMap<String, Album>),
    Recents(HashMap<String, f64>),
    Refs(Map<String, Value>),
    Dirty(BTreeSet<String>),
}

fn parse(name: &str, path: &Path) -> Parsed {
    match name {
        "folders.json" => Parsed::Folders(FolderStore::open(&Persist::Json(path.to_path_buf())).export()),
        "albums.json" => Parsed::Collections(KIND_ALBUM, AlbumStore::open(&Persist::Json(path.to_path_buf()), KIND_ALBUM).export()),
        "playlists.json" => Parsed::Collections(KIND_PLAYLIST, AlbumStore::open(&Persist::Json(path.to_path_buf()), KIND_PLAYLIST).export()),
        "recents.json" => Parsed::Recents(
            util::read_json_object(path).into_iter().filter_map(|(k, v)| util::as_f64(Some(&v)).map(|f| (k, f))).collect(),
        ),
        "catalog_refs.json" => Parsed::Refs(util::read_json_object(path).into_iter().filter(|(_, v)| v.is_string()).collect()),
        _ => Parsed::Dirty(match util::read_json(path) {
            Some(Value::Array(a)) => a.into_iter().filter_map(|v| v.as_str().map(String::from)).collect(),
            _ => BTreeSet::new(),
        }),
    }
}

/// Insert what is not in the database yet (rows already there win: they are
/// newer than a JSON file left behind by an interrupted move). Returns what
/// was added, for the read-back check.
fn import_one(c: &Connection, p: &Parsed) -> Result<Parsed> {
    Ok(match p {
        Parsed::Folders(fs) => {
            let have = load_folders(c)?;
            let mut added = BTreeMap::new();
            for (id, f) in fs.iter().filter(|(id, _)| !have.contains_key(*id)) {
                put_folder(c, id, f)?;
                added.insert(id.clone(), f.clone());
            }
            Parsed::Folders(added)
        }
        Parsed::Collections(kind, cs) => {
            let have = load_collections(c, kind)?;
            let mut added = BTreeMap::new();
            for (id, a) in cs.iter().filter(|(id, _)| !have.contains_key(*id)) {
                put_collection(c, kind, id, a)?;
                added.insert(id.clone(), a.clone());
            }
            Parsed::Collections(kind, added)
        }
        Parsed::Recents(r) => {
            let have = load_recents(c)?;
            let mut added = HashMap::new();
            for (id, t) in r {
                if have.get(id).is_none_or(|h| h < t) {
                    put_recent(c, id, *t)?;
                    added.insert(id.clone(), *t);
                }
            }
            Parsed::Recents(added)
        }
        Parsed::Refs(r) => {
            let have = load_refs(c)?;
            let mut added = Map::new();
            for (k, v) in r.iter().filter(|(k, _)| !have.contains_key(*k)) {
                set_ref(c, k, v.as_str())?;
                added.insert(k.clone(), v.clone());
            }
            Parsed::Refs(added)
        }
        Parsed::Dirty(d) => {
            for k in d {
                set_dirty(c, k, true)?;
            }
            Parsed::Dirty(d.clone())
        }
    })
}

/// Everything that was added reads back the same.
fn verify_one(c: &Connection, added: &Parsed) -> Result<usize> {
    let bad = |what: &str, id: &str| Err(Error::Manifest(format!("{what} {id} read back differently from its JSON file")));
    #[cfg(test)]
    if FAIL_SIDE_READBACK.with(|f| f.get()) {
        return bad("test", "x");
    }
    Ok(match added {
        Parsed::Folders(fs) => {
            let back = load_folders(c)?;
            for (id, f) in fs {
                let b = back.get(id);
                if b.is_none_or(|b| b != f || b.created_at.to_bits() != f.created_at.to_bits()) {
                    return bad("folder", id);
                }
            }
            fs.len()
        }
        Parsed::Collections(kind, cs) => {
            let back = load_collections(c, kind)?;
            for (id, a) in cs {
                if back.get(id) != Some(a) {
                    return bad(kind, id);
                }
            }
            cs.len()
        }
        Parsed::Recents(r) => {
            let back = load_recents(c)?;
            for (id, t) in r {
                if back.get(id).map(|b| b.to_bits()) != Some(t.to_bits()) {
                    return bad("recent", id);
                }
            }
            r.len()
        }
        Parsed::Refs(r) => {
            let back = load_refs(c)?;
            for (k, v) in r {
                if back.get(k) != Some(v) {
                    return bad("backup reference", k);
                }
            }
            r.len()
        }
        Parsed::Dirty(d) => {
            let back = load_dirty(c)?;
            if let Some(k) = d.iter().find(|k| !back.contains(*k)) {
                return bad("backup mark", k);
            }
            d.len()
        }
    })
}

/// Move the side JSON files in `base` into the database (see the module
/// notes). Files already moved by an earlier run (their `meta` row is set)
/// are only renamed, never read again.
pub fn migrate_side_files(db: &IndexDb, base: &Path) -> Result<SideReport> {
    let mut report = SideReport::default();
    let present: Vec<&str> = SIDE_FILES.iter().copied().filter(|n| base.join(n).is_file()).collect();
    if present.is_empty() {
        return Ok(report);
    }
    let mut to_rename: Vec<&str> = Vec::new();
    db.transaction(|tx| {
        for name in &present {
            let key = format!("migrated:{name}");
            if meta_get(tx, &key)?.is_some() {
                to_rename.push(name); // moved before; only the rename was left
                continue;
            }
            let path = base.join(name);
            if util::read_json(&path).is_none() {
                crate::log_warn!("{name} is unreadable; it is kept as {name}{SIDE_SUFFIX} and nothing in it was moved");
            }
            let added = import_one(tx, &parse(name, &path))?;
            let n = verify_one(tx, &added)?;
            meta_set(tx, &key, &util::now().to_string())?;
            report.moved.push((name.to_string(), n));
            to_rename.push(name);
        }
        Ok(())
    })?;
    for name in to_rename {
        if move_aside(&base.join(name)).is_none() {
            report.rename_failed.push(name.to_string());
        }
    }
    Ok(report)
}

/// `<name>.pre-sqlite-0.11.0` (then `-2`, `-3`... if taken).
fn move_aside(path: &Path) -> Option<PathBuf> {
    let name = path.file_name()?.to_string_lossy().to_string();
    let parent = path.parent()?;
    for i in 1..1000 {
        let dest = parent.join(if i == 1 { format!("{name}{SIDE_SUFFIX}") } else { format!("{name}{SIDE_SUFFIX}-{i}") });
        if dest.exists() {
            continue;
        }
        return match std::fs::rename(path, &dest) {
            Ok(()) => Some(dest),
            Err(e) => {
                crate::log_warn!("Could not rename {} (will retry next start): {e}", path.display());
                None
            }
        };
    }
    None
}

/// Decide where the side tables live for this run: the database when the
/// file index is in it and the JSON files moved in (or there were none),
/// else the JSON files.
pub fn open_side_tables(db: Option<&Arc<IndexDb>>, base: &Path) -> Option<Arc<IndexDb>> {
    let db = db?;
    match migrate_side_files(db, base) {
        Ok(r) => {
            if !r.moved.is_empty() {
                let what: Vec<String> = r.moved.iter().map(|(n, c)| format!("{n} ({c})")).collect();
                crate::log_info!("Moved into the file index: {}", what.join(", "));
            }
            Some(db.clone())
        }
        Err(e) => {
            crate::log_warn!("Moving folders, albums, playlists and recents into the file index failed, nothing was changed: {e}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn id(n: u8) -> String {
        format!("{n:032x}")
    }

    fn write(base: &Path, name: &str, v: Value) {
        std::fs::write(base.join(name), serde_json::to_vec(&v).unwrap()).unwrap();
    }

    fn sample_files(base: &Path) {
        write(base, "folders.json", json!({"v": 1, "folders": {
            id(1): {"name": "Trips", "parent": "", "created_at": 1.5, "updated_at": 2.25, "trashed_at": null},
            id(2): {"name": "Ä ✓", "parent": id(1), "created_at": 3, "updated_at": 4, "trashed_at": 5.5},
        }}));
        write(base, "albums.json", json!({"v": 1, "albums": {id(3): {"name": "Beach", "files": [id(9), id(8), id(9)], "created_at": 1, "updated_at": 2}}}));
        write(base, "playlists.json", json!({"v": 1, "albums": {id(4): {"name": "Mix", "files": [id(7), id(6)], "created_at": 1, "updated_at": 2}}}));
        write(base, "recents.json", json!({id(9): 100.125, id(8): 50}));
        write(base, "catalog_refs.json", json!({id(9): "123:456", "__folders__": "123:789"}));
        write(base, "catalog_refs.dirty.json", json!([id(8), "__albums__"]));
    }

    #[test]
    fn moves_every_side_file_and_keeps_them() {
        let d = tempfile::tempdir().unwrap();
        let base = d.path();
        sample_files(base);
        let before_f = FolderStore::open(&Persist::Json(base.join("folders.json"))).export();
        let before_a = AlbumStore::open(&Persist::Json(base.join("albums.json")), KIND_ALBUM).export();
        let before_p = AlbumStore::open(&Persist::Json(base.join("playlists.json")), KIND_PLAYLIST).export();
        let db = Arc::new(IndexDb::open(&base.join("index.db")).unwrap());
        let r = migrate_side_files(&db, base).unwrap();
        assert_eq!(r.moved.len(), 6);
        assert!(r.rename_failed.is_empty());
        for n in SIDE_FILES {
            assert!(!base.join(n).exists(), "{n} renamed");
            assert!(base.join(format!("{n}{SIDE_SUFFIX}")).exists(), "{n} kept");
        }
        let p = Persist::Db(db.clone());
        assert_eq!(FolderStore::open(&p).export(), before_f);
        assert_eq!(AlbumStore::open(&p, KIND_ALBUM).export(), before_a);
        assert_eq!(AlbumStore::open(&p, KIND_PLAYLIST).export(), before_p);
        assert_eq!(before_a[&id(3)].files, vec![id(9), id(8)], "order kept, duplicates dropped");
        db.with(|c| {
            assert_eq!(load_recents(c)?, HashMap::from([(id(9), 100.125), (id(8), 50.0)]));
            assert_eq!(load_refs(c)?.len(), 2);
            assert_eq!(load_dirty(c)?, BTreeSet::from([id(8), "__albums__".to_string()]));
            Ok(())
        })
        .unwrap();
        // a second start finds nothing to do
        assert!(migrate_side_files(&db, base).unwrap().moved.is_empty());
    }

    #[test]
    fn a_failed_check_changes_nothing_and_retries() {
        let d = tempfile::tempdir().unwrap();
        let base = d.path();
        sample_files(base);
        let db = Arc::new(IndexDb::open(&base.join("index.db")).unwrap());
        FAIL_SIDE_READBACK.with(|f| f.set(true));
        assert!(open_side_tables(Some(&db), base).is_none(), "falls back to JSON");
        FAIL_SIDE_READBACK.with(|f| f.set(false));
        for n in SIDE_FILES {
            assert!(base.join(n).exists(), "{n} untouched");
        }
        db.with(|c| {
            assert!(load_folders(c)?.is_empty());
            assert!(load_refs(c)?.is_empty());
            Ok(())
        })
        .unwrap();
        assert!(open_side_tables(Some(&db), base).is_some());
        assert_eq!(FolderStore::open(&Persist::Db(db)).export().len(), 2);
    }

    #[test]
    fn crash_before_rename_only_renames_next_time() {
        let d = tempfile::tempdir().unwrap();
        let base = d.path();
        sample_files(base);
        let db = Arc::new(IndexDb::open(&base.join("index.db")).unwrap());
        migrate_side_files(&db, base).unwrap();
        // the move committed but the rename of folders.json "didn't happen"
        std::fs::rename(base.join(format!("folders.json{SIDE_SUFFIX}")), base.join("folders.json")).unwrap();
        let p = Persist::Db(db.clone());
        let fs = FolderStore::open(&p);
        let gone = std::collections::HashSet::from([id(2)]);
        fs.remove(&gone).unwrap(); // a change made after the move
        let r = migrate_side_files(&db, base).unwrap();
        assert!(r.moved.is_empty());
        assert!(!base.join("folders.json").exists());
        assert!(base.join(format!("folders.json{SIDE_SUFFIX}")).exists());
        assert_eq!(FolderStore::open(&p).export().len(), 1, "the deleted folder stays deleted");
    }

    #[test]
    fn refs_and_marks() {
        let d = tempfile::tempdir().unwrap();
        let db = IndexDb::open(&d.path().join("index.db")).unwrap();
        db.transaction(|c| {
            assert_eq!(set_ref(c, "a", Some("1"))?, None);
            set_dirty(c, "a", true)?;
            assert_eq!(set_ref(c, "a", Some("2"))?, Some("1".into()));
            assert!(load_dirty(c)?.contains("a"));
            set_dirty(c, "b", true)?;
            assert_eq!(load_refs(c)?.len(), 1, "a mark alone is not a reference");
            set_dirty(c, "b", false)?;
            assert_eq!(set_ref(c, "a", None)?, Some("2".into()));
            set_dirty(c, "a", false)?;
            let n: i64 = c.query_row("SELECT count(*) FROM backup_refs", [], |r| r.get(0))?;
            assert_eq!(n, 0);
            Ok(())
        })
        .unwrap();
    }
}
