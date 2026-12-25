//! The file index in SQLite (`users/<id>/index.db`): one row per stored file
//! plus one row per piece, written in transactions so a multi-file change
//! lands whole or not at all. SQLite is compiled into SharD.exe (rusqlite's
//! `bundled` feature): no DLL, no server.
//!
//! The rows hold exactly what a manifest JSON file held. A manifest is still
//! checked with `Manifest::validate()` on every write and every read, and the
//! #shard-index backup still carries `Manifest::to_json()` text, so backups
//! stay readable by older builds.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension, Transaction};

use crate::error::{Error, Result};
use crate::manifest::{ChunkEntry, Manifest, MediaTags, Stored};

/// Bump with an upgrade step in `upgrade()`. Every kind of data SharD keeps
/// about a user's library goes in this database (see docs/SQLITE_PLAN.md,
/// "Adding a new kind of data"): a new kind gets its tables in a new schema
/// step here, and any JSON file it used to live in is moved in by
/// `library::tables::migrate_side_files`.
///
/// 1 (0.10.0): files + chunks.
/// 2 (0.11.0): folders, collections (photo albums, music playlists, and any
///    future kind of list), recents, backup_refs.
/// 3 (0.14.0): receive links (files other people send in) and what came in.
pub const SCHEMA_VERSION: i64 = 3;

const SCHEMA_V1: &str = "
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL) STRICT;
CREATE TABLE IF NOT EXISTS files (
  id                TEXT PRIMARY KEY,
  original_filename TEXT NOT NULL,
  size_bytes        INTEGER NOT NULL,
  sha256            TEXT NOT NULL,
  chunk_size        INTEGER NOT NULL,
  provider          TEXT NOT NULL,
  version           INTEGER NOT NULL DEFAULT 1,
  encryption_scheme TEXT NOT NULL,
  key_ref           TEXT,
  wrapped_key       TEXT,
  file_uid          TEXT NOT NULL DEFAULT '',
  folder_id         TEXT NOT NULL DEFAULT '',
  trashed_at        REAL,
  starred           INTEGER NOT NULL DEFAULT 0,
  version_of        TEXT NOT NULL DEFAULT '',
  taken_at          REAL,
  media             TEXT,
  created_at        REAL NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS files_folder  ON files(folder_id) WHERE version_of = '';
CREATE INDEX IF NOT EXISTS files_version ON files(version_of) WHERE version_of <> '';
CREATE INDEX IF NOT EXISTS files_trash   ON files(trashed_at) WHERE trashed_at IS NOT NULL;
CREATE INDEX IF NOT EXISTS files_key     ON files(key_ref);
CREATE TABLE IF NOT EXISTS chunks (
  file_id     TEXT NOT NULL REFERENCES files(id) ON DELETE CASCADE,
  sequence    INTEGER NOT NULL,
  offset      INTEGER NOT NULL,
  length      INTEGER NOT NULL,
  sha256      TEXT NOT NULL,
  storage_ref TEXT NOT NULL,
  PRIMARY KEY (file_id, sequence)
) STRICT, WITHOUT ROWID;
";

const SCHEMA_V2: &str = "
CREATE TABLE IF NOT EXISTS folders (
  id         TEXT PRIMARY KEY,
  name       TEXT NOT NULL,
  parent     TEXT NOT NULL DEFAULT '',
  created_at REAL NOT NULL DEFAULT 0,
  updated_at REAL NOT NULL DEFAULT 0,
  trashed_at REAL
) STRICT;
CREATE TABLE IF NOT EXISTS collections (
  kind       TEXT NOT NULL,
  id         TEXT NOT NULL,
  name       TEXT NOT NULL,
  created_at REAL NOT NULL DEFAULT 0,
  updated_at REAL NOT NULL DEFAULT 0,
  PRIMARY KEY (kind, id)
) STRICT;
CREATE TABLE IF NOT EXISTS collection_files (
  kind          TEXT NOT NULL,
  collection_id TEXT NOT NULL,
  pos           INTEGER NOT NULL,
  file_id       TEXT NOT NULL,
  PRIMARY KEY (kind, collection_id, pos),
  FOREIGN KEY (kind, collection_id) REFERENCES collections(kind, id) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS collection_files_file ON collection_files(file_id);
CREATE TABLE IF NOT EXISTS recents (
  file_id   TEXT PRIMARY KEY,
  opened_at REAL NOT NULL
) STRICT;
CREATE TABLE IF NOT EXISTS backup_refs (
  key   TEXT PRIMARY KEY,
  ref   TEXT,
  dirty INTEGER NOT NULL DEFAULT 0
) STRICT;
";

const SCHEMA_V3: &str = "
CREATE TABLE IF NOT EXISTS receive_links (
  id            TEXT PRIMARY KEY,
  title         TEXT NOT NULL,
  folder_id     TEXT NOT NULL DEFAULT '',
  channel_id    TEXT NOT NULL,
  webhook_id    TEXT NOT NULL,
  webhook_token TEXT NOT NULL,
  private_key   TEXT NOT NULL,
  link          TEXT NOT NULL,
  has_password  INTEGER NOT NULL DEFAULT 0,
  max_bytes     INTEGER NOT NULL DEFAULT 0,
  created_at    REAL NOT NULL,
  expires_at    REAL NOT NULL,
  closing       INTEGER NOT NULL DEFAULT 0
) STRICT;
CREATE TABLE IF NOT EXISTS receive_items (
  link_id     TEXT NOT NULL REFERENCES receive_links(id) ON DELETE CASCADE,
  message_id  TEXT NOT NULL,
  send_id     TEXT NOT NULL DEFAULT '',
  name        TEXT NOT NULL,
  size        INTEGER NOT NULL,
  sender      TEXT NOT NULL DEFAULT '',
  received_at REAL NOT NULL,
  file_id     TEXT NOT NULL DEFAULT '',
  problem     TEXT NOT NULL DEFAULT '',
  PRIMARY KEY (link_id, message_id)
) STRICT, WITHOUT ROWID;
";

const FILE_COLS: &str = "id, original_filename, size_bytes, sha256, chunk_size, provider, version, encryption_scheme, \
     key_ref, wrapped_key, file_uid, folder_id, trashed_at, starred, version_of, taken_at, media, created_at, shared_by";

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Io(std::io::Error::other(format!("File index database: {e}")))
    }
}

fn to_i64(n: u64, what: &str) -> Result<i64> {
    i64::try_from(n).map_err(|_| Error::Manifest(format!("{what} is too large: {n}")))
}

/// Column `col` of a row as an unsigned number (negative values are refused).
fn u64_at(r: &rusqlite::Row, col: usize) -> rusqlite::Result<u64> {
    let n: i64 = r.get(col)?;
    u64::try_from(n).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(col, n))
}

pub struct IndexDb {
    pub path: PathBuf,
    conn: Mutex<Connection>,
}

impl IndexDb {
    /// Open (or create) the database, set the pragmas and bring the schema
    /// up to date.
    pub fn open(path: &Path) -> Result<IndexDb> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_secs(10))?;
        // WAL: crash-safe, readers never block the writer. NORMAL is safe with WAL.
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        // deleted file names are zeroed, not left behind in free pages
        conn.pragma_update(None, "secure_delete", "ON")?;
        let db = IndexDb { path: path.to_path_buf(), conn: Mutex::new(conn) };
        db.upgrade()?;
        Ok(db)
    }

    fn upgrade(&self) -> Result<()> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        tx.execute_batch("CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL) STRICT;")?;
        let have: i64 = meta_get(&tx, "schema_version")?.and_then(|v| v.parse().ok()).unwrap_or(0);
        if have > SCHEMA_VERSION {
            return Err(Error::User(format!(
                "This file index was made by a newer SharD (schema {have}, this build knows {SCHEMA_VERSION}). Update SharD."
            )));
        }
        if have < 1 {
            tx.execute_batch(SCHEMA_V1)?;
        }
        if have < 2 {
            tx.execute_batch(SCHEMA_V2)?;
        }
        if have < 3 {
            tx.execute_batch(SCHEMA_V3)?;
            // ADD COLUMN has no IF NOT EXISTS
            if !tx.prepare("SELECT 1 FROM pragma_table_info('files') WHERE name = 'shared_by'")?.exists([])? {
                tx.execute_batch("ALTER TABLE files ADD COLUMN shared_by TEXT;")?;
            }
        }
        if have < SCHEMA_VERSION {
            meta_set(&tx, "schema_version", &SCHEMA_VERSION.to_string())?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Run `f` in one transaction: it commits only if `f` returns Ok.
    pub fn transaction<T>(&self, f: impl FnOnce(&Transaction) -> Result<T>) -> Result<T> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        let out = f(&tx)?;
        tx.commit()?;
        Ok(out)
    }

    /// Run `f` with the connection (reads, or single statements).
    pub fn with<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let conn = self.conn.lock();
        f(&conn)
    }

    pub fn meta(&self, key: &str) -> Result<Option<String>> {
        let conn = self.conn.lock();
        meta_get(&conn, key)
    }

    pub fn file_count(&self) -> Result<u64> {
        let conn = self.conn.lock();
        let n: i64 = conn.query_row("SELECT count(*) FROM files", [], |r| r.get(0))?;
        Ok(n as u64)
    }

    /// Every file, keyed by id. Rows that no longer pass `validate()` are
    /// logged and left out, as unreadable JSON files were.
    pub fn load_all(&self) -> Result<HashMap<String, Stored>> {
        let conn = self.conn.lock();
        load_all(&conn)
    }

    pub fn get(&self, id: &str) -> Result<Option<Stored>> {
        let conn = self.conn.lock();
        get(&conn, id)
    }

    pub fn put(&self, id: &str, m: &Manifest, created_at: f64) -> Result<()> {
        self.transaction(|tx| put(tx, id, m, created_at))
    }

    pub fn set_created(&self, id: &str, ts: f64) -> Result<bool> {
        let conn = self.conn.lock();
        Ok(conn.execute("UPDATE files SET created_at = ?1 WHERE id = ?2", params![ts, id])? > 0)
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute("DELETE FROM files WHERE id = ?1", params![id])?;
        Ok(())
    }
}

pub fn meta_get(conn: &Connection, key: &str) -> Result<Option<String>> {
    Ok(conn.query_row("SELECT value FROM meta WHERE key = ?1", params![key], |r| r.get(0)).optional()?)
}

pub fn meta_set(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute("INSERT INTO meta(key, value) VALUES(?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value", params![key, value])?;
    Ok(())
}

/// Insert or replace one file and its pieces (call inside a transaction).
pub fn put(conn: &Connection, id: &str, m: &Manifest, created_at: f64) -> Result<()> {
    m.validate()?;
    let media = match &m.media {
        Some(t) => Some(serde_json::to_string(t)?),
        None => None,
    };
    let shared_by = m.shared_by.as_ref().map(serde_json::to_string).transpose()?;
    conn.execute("DELETE FROM chunks WHERE file_id = ?1", params![id])?;
    conn.execute(
        &format!(
            "INSERT INTO files ({FILE_COLS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19)
             ON CONFLICT(id) DO UPDATE SET original_filename=excluded.original_filename, size_bytes=excluded.size_bytes,
               sha256=excluded.sha256, chunk_size=excluded.chunk_size, provider=excluded.provider, version=excluded.version,
               encryption_scheme=excluded.encryption_scheme, key_ref=excluded.key_ref, wrapped_key=excluded.wrapped_key,
               file_uid=excluded.file_uid, folder_id=excluded.folder_id, trashed_at=excluded.trashed_at,
               starred=excluded.starred, version_of=excluded.version_of, taken_at=excluded.taken_at,
               media=excluded.media, created_at=excluded.created_at, shared_by=excluded.shared_by"
        ),
        params![
            id,
            m.original_filename,
            to_i64(m.size_bytes, "size_bytes")?,
            m.sha256,
            to_i64(m.chunk_size, "chunk_size")?,
            m.provider,
            m.version,
            m.encryption_scheme,
            m.key_ref,
            m.wrapped_key,
            m.file_uid,
            m.folder_id,
            m.trashed_at,
            m.starred,
            m.version_of,
            m.taken_at,
            media,
            created_at,
            shared_by,
        ],
    )?;
    let mut stmt = conn.prepare("INSERT INTO chunks (file_id, sequence, offset, length, sha256, storage_ref) VALUES (?1,?2,?3,?4,?5,?6)")?;
    for c in &m.chunks {
        stmt.execute(params![
            id,
            to_i64(c.sequence, "sequence")?,
            to_i64(c.offset, "offset")?,
            to_i64(c.length, "length")?,
            c.sha256,
            c.storage_ref
        ])?;
    }
    Ok(())
}

struct Row {
    id: String,
    m: Manifest,
    created_at: f64,
}

/// Column `col` of a row, kept as JSON text.
fn json_at<T: serde::de::DeserializeOwned>(r: &rusqlite::Row, col: usize) -> rusqlite::Result<Option<T>> {
    let text: Option<String> = r.get(col)?;
    text.map(|t| serde_json::from_str(&t)).transpose().map_err(|e| rusqlite::Error::FromSqlConversionFailure(col, rusqlite::types::Type::Text, Box::new(e)))
}

fn read_row(r: &rusqlite::Row) -> rusqlite::Result<Row> {
    let media: Option<MediaTags> = json_at(r, 16)?;
    Ok(Row {
        id: r.get(0)?,
        m: Manifest {
            original_filename: r.get(1)?,
            size_bytes: u64_at(r, 2)?,
            sha256: r.get(3)?,
            chunk_size: u64_at(r, 4)?,
            provider: r.get(5)?,
            chunks: vec![],
            version: r.get(6)?,
            encryption_scheme: r.get(7)?,
            key_ref: r.get(8)?,
            wrapped_key: r.get(9)?,
            file_uid: r.get(10)?,
            folder_id: r.get(11)?,
            trashed_at: r.get(12)?,
            starred: r.get(13)?,
            version_of: r.get(14)?,
            taken_at: r.get(15)?,
            media,
            shared_by: json_at(r, 18)?,
        },
        created_at: r.get(17)?,
    })
}

fn read_chunk(r: &rusqlite::Row) -> rusqlite::Result<(String, ChunkEntry)> {
    Ok((
        r.get(0)?,
        ChunkEntry {
            sequence: u64_at(r, 1)?,
            offset: u64_at(r, 2)?,
            length: u64_at(r, 3)?,
            sha256: r.get(4)?,
            storage_ref: r.get(5)?,
        },
    ))
}

fn finish(row: Row) -> Option<(String, Stored)> {
    match row.m.validate() {
        Ok(()) => Some((row.id, Stored { manifest: Arc::new(row.m), mtime: row.created_at })),
        Err(e) => {
            crate::log_warn!("Skipping unreadable file index row {}: {e}", row.id);
            None
        }
    }
}

pub fn load_all(conn: &Connection) -> Result<HashMap<String, Stored>> {
    Ok(select(conn, &FileFilter::default())?.into_iter().collect())
}

/// Which files `select` returns. Every field narrows the result; the
/// default is every file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FileFilter {
    /// only current copies (`version_of` empty), not older versions
    pub current: bool,
    /// only older versions of this file
    pub versions_of: Option<String>,
    /// only files whose own `trashed_at` is set
    pub trashed: bool,
    pub starred: bool,
    /// only files whose `folder_id` is one of these ("" = top level)
    pub folders: Option<Vec<String>>,
    /// only encrypted files
    pub encrypted: bool,
}

impl FileFilter {
    /// Current copies only (no older versions).
    pub fn current() -> FileFilter {
        FileFilter { current: true, ..Default::default() }
    }

    /// The older versions of `id`.
    pub fn versions_of(id: &str) -> FileFilter {
        FileFilter { versions_of: Some(id.to_string()), ..Default::default() }
    }

    /// The same test in Rust (the JSON fallback, and checks in tests).
    pub fn matches(&self, m: &Manifest) -> bool {
        (!self.current || m.version_of.is_empty())
            && self.versions_of.as_ref().is_none_or(|v| m.version_of == *v)
            && (!self.trashed || m.trashed_at.is_some())
            && (!self.starred || m.starred)
            && self.folders.as_ref().is_none_or(|f| f.contains(&m.folder_id))
            && (!self.encrypted || m.encrypted())
    }

    fn sql(&self) -> Result<(String, Vec<String>)> {
        let mut w: Vec<String> = vec!["1".into()];
        let mut p: Vec<String> = Vec::new();
        if self.current {
            w.push("version_of = ''".into());
        }
        if let Some(v) = &self.versions_of {
            p.push(v.clone());
            w.push(format!("version_of = ?{}", p.len()));
        }
        if self.trashed {
            w.push("trashed_at IS NOT NULL".into());
        }
        if self.starred {
            w.push("starred <> 0".into());
        }
        if let Some(f) = &self.folders {
            p.push(serde_json::to_string(f)?);
            w.push(format!("folder_id IN (SELECT value FROM json_each(?{}))", p.len()));
        }
        if self.encrypted {
            p.push(crate::manifest::ENCRYPTION_AES_GCM.to_string());
            w.push(format!("encryption_scheme = ?{}", p.len()));
        }
        Ok((w.join(" AND "), p))
    }
}

/// The files that pass `f`, sorted by id, with their pieces. Rows that no
/// longer pass `validate()` are logged and left out, as unreadable JSON files
/// were.
pub fn select(conn: &Connection, f: &FileFilter) -> Result<Vec<(String, Stored)>> {
    let (cond, p) = f.sql()?;
    let p = rusqlite::params_from_iter(p.iter());
    let mut rows: Vec<Row> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    {
        let mut stmt = conn.prepare(&format!("SELECT {FILE_COLS} FROM files WHERE {cond} ORDER BY id"))?;
        for r in stmt.query_map(p.clone(), read_row)? {
            let r = r?;
            at.insert(r.id.clone(), rows.len());
            rows.push(r);
        }
    }
    if rows.is_empty() {
        return Ok(vec![]);
    }
    let sql = format!(
        "SELECT file_id, sequence, offset, length, sha256, storage_ref FROM chunks WHERE file_id IN (SELECT id FROM files WHERE {cond}) ORDER BY file_id, sequence"
    );
    let mut stmt = conn.prepare(&sql)?;
    for c in stmt.query_map(p, read_chunk)? {
        let (fid, c) = c?;
        if let Some(i) = at.get(&fid) {
            rows[*i].m.chunks.push(c);
        }
    }
    Ok(rows.into_iter().filter_map(finish).collect())
}

/// How many older versions each file has (files with none are left out).
pub fn version_counts(conn: &Connection) -> Result<HashMap<String, usize>> {
    let mut stmt = conn.prepare("SELECT version_of, count(*) FROM files WHERE version_of <> '' GROUP BY version_of")?;
    let out = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as usize)))?.collect::<rusqlite::Result<_>>()?;
    Ok(out)
}

pub fn version_count(conn: &Connection, id: &str) -> Result<usize> {
    let n: i64 = conn.query_row("SELECT count(*) FROM files WHERE version_of = ?1", params![id], |r| r.get(0))?;
    Ok(n as usize)
}

pub fn ids(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT id FROM files ORDER BY id")?;
    let out = stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(out)
}

/// Every storage reference any file's pieces point at.
pub fn storage_refs(conn: &Connection) -> Result<std::collections::HashSet<String>> {
    let mut stmt = conn.prepare("SELECT DISTINCT storage_ref FROM chunks")?;
    let out = stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(out)
}

pub fn get(conn: &Connection, id: &str) -> Result<Option<Stored>> {
    let row = conn.query_row(&format!("SELECT {FILE_COLS} FROM files WHERE id = ?1"), params![id], read_row).optional()?;
    let Some(mut row) = row else { return Ok(None) };
    let mut stmt = conn.prepare("SELECT file_id, sequence, offset, length, sha256, storage_ref FROM chunks WHERE file_id = ?1 ORDER BY sequence")?;
    for c in stmt.query_map(params![id], read_chunk)? {
        row.m.chunks.push(c?.1);
    }
    match row.m.validate() {
        Ok(()) => Ok(Some(Stored { manifest: Arc::new(row.m), mtime: row.created_at })),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Manifest {
        let mut m = Manifest::new("a.txt".into(), 3, "0".repeat(64), 2, "local".into());
        m.chunks = vec![
            ChunkEntry { sequence: 0, offset: 0, length: 2, sha256: "1".repeat(64), storage_ref: "r0".into() },
            ChunkEntry { sequence: 1, offset: 2, length: 1, sha256: "2".repeat(64), storage_ref: "r1".into() },
        ];
        m
    }

    #[test]
    fn every_field_round_trips() {
        let d = tempfile::tempdir().unwrap();
        let db = IndexDb::open(&d.path().join("index.db")).unwrap();
        let id = crate::util::new_id();
        let mut m = sample();
        m.encryption_scheme = crate::manifest::ENCRYPTION_AES_GCM.into();
        m.key_ref = Some("k1".into());
        m.wrapped_key = Some("w".into());
        m.file_uid = id.clone();
        m.folder_id = crate::util::new_id();
        m.trashed_at = Some(1_700_000_000.123_456_7);
        m.starred = true;
        m.version_of = crate::util::new_id();
        m.taken_at = Some(0.1 + 0.2);
        m.media = Some(MediaTags { title: "T".into(), artist: "Ä ✓".into(), track: 3, duration: 201.333_333_3, v: 2, ..Default::default() });
        m.shared_by = Some(crate::manifest::SharedBy::link("nelly", "Nelly"));
        db.put(&id, &m, 1234.5678).unwrap();
        let s = db.get(&id).unwrap().unwrap();
        assert_eq!(*s.manifest, m);
        assert_eq!(s.mtime, 1234.5678);
        let all = db.load_all().unwrap();
        assert_eq!(*all[&id].manifest, m);
        // replace keeps one copy of the pieces
        let mut m2 = sample();
        m2.original_filename = "b.txt".into();
        db.put(&id, &m2, 1.0).unwrap();
        assert_eq!(*db.get(&id).unwrap().unwrap().manifest, m2);
        db.delete(&id).unwrap();
        assert!(db.get(&id).unwrap().is_none());
        let conn = db.conn.lock();
        let n: i64 = conn.query_row("SELECT count(*) FROM chunks", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0, "pieces go with their file");
    }

    #[test]
    fn rejects_invalid_and_rolls_back() {
        let d = tempfile::tempdir().unwrap();
        let db = IndexDb::open(&d.path().join("index.db")).unwrap();
        let mut bad = sample();
        bad.chunks.pop();
        assert!(db.put(&crate::util::new_id(), &bad, 0.0).is_err());
        let r: Result<()> = db.transaction(|tx| {
            put(tx, &crate::util::new_id(), &sample(), 0.0)?;
            Err(Error::Invalid("stop".into()))
        });
        assert!(r.is_err());
        assert_eq!(db.file_count().unwrap(), 0);
    }

    #[test]
    fn files_from_before_shared_by_are_kept() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("index.db");
        let id = crate::util::new_id();
        {
            // an index as 0.13.0 leaves it (schema 2)
            let conn = Connection::open(&p).unwrap();
            conn.execute_batch("CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL) STRICT;").unwrap();
            conn.execute_batch(SCHEMA_V1).unwrap();
            conn.execute_batch(SCHEMA_V2).unwrap();
            meta_set(&conn, "schema_version", "2").unwrap();
            conn.execute(
                "INSERT INTO files (id, original_filename, size_bytes, sha256, chunk_size, provider, version, encryption_scheme, created_at)
                 VALUES (?1, 'old.txt', 0, ?2, 2, 'local', 1, 'none', 5.0)",
                params![id, "0".repeat(64)],
            )
            .unwrap();
        }
        let db = IndexDb::open(&p).unwrap();
        let s = db.get(&id).unwrap().unwrap();
        assert!(s.manifest.original_filename == "old.txt" && s.manifest.shared_by.is_none());
        let mut m = (*s.manifest).clone();
        m.shared_by = Some(crate::manifest::SharedBy::typed("Priya"));
        db.put(&id, &m, s.mtime).unwrap();
        drop(db);
        assert_eq!(*IndexDb::open(&p).unwrap().get(&id).unwrap().unwrap().manifest, m);
    }

    #[test]
    fn newer_schema_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("index.db");
        {
            let db = IndexDb::open(&p).unwrap();
            db.transaction(|tx| meta_set(tx, "schema_version", "99")).unwrap();
        }
        assert!(matches!(IndexDb::open(&p), Err(Error::User(_))));
    }
}
