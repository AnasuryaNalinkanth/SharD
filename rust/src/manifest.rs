//! File manifests (the ordered list of pieces that rebuild one file) and the
//! folder of manifest JSON files. The JSON is byte-for-byte the shape the
//! Python build writes and reads (`Manifest.to_json`), field order included.
//!
//! Since 0.10.0 the store keeps them in a SQLite file index
//! (`index_db.rs`); profiles that still have the JSON folder keep using it
//! until they are moved over. Either way the store keeps parsed manifests (and
//! their upload times) in memory. Only this process writes the index, so the
//! cache is updated on every save.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
pub use crate::index_db::FileFilter;
use crate::index_db::IndexDb;
use crate::util;

pub const MANIFEST_VERSION: i64 = 1;
pub const ENCRYPTION_NONE: &str = "none";
pub const ENCRYPTION_AES_GCM: &str = "aes-256-gcm-v1";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkEntry {
    pub sequence: u64,
    pub offset: u64,
    pub length: u64,
    pub sha256: String,
    pub storage_ref: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub original_filename: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub chunk_size: u64,
    pub provider: String,
    #[serde(default)]
    pub chunks: Vec<ChunkEntry>,
    #[serde(default = "one")]
    pub version: i64,
    #[serde(default = "none_scheme")]
    pub encryption_scheme: String,
    #[serde(default)]
    pub key_ref: Option<String>,
    #[serde(default)]
    pub wrapped_key: Option<String>,
    #[serde(default)]
    pub file_uid: String,
    #[serde(default)]
    pub folder_id: String,
    #[serde(default)]
    pub trashed_at: Option<f64>,
    #[serde(default)]
    pub starred: bool,
    #[serde(default)]
    pub version_of: String,
    #[serde(default)]
    pub taken_at: Option<f64>,
    /// Music tags and running time, read once (at upload or by a library
    /// scan) and kept here so they travel with the file-list backup. Absent
    /// means "not read yet"; older builds ignore the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<MediaTags>,
    /// Who this file came from, when it wasn't added by the owner. Written by
    /// the SharD that receives it. Older builds ignore the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_by: Option<SharedBy>,
}

/// The "Shard by" line of a file that someone else sent.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SharedBy {
    /// empty = they gave no name
    #[serde(default)]
    pub name: String,
    /// true: the Discord username the sharer's SharD is signed in with (share
    /// links). false: only a name someone typed or chose; anyone can put
    /// anything there, so it must be shown as unverified.
    #[serde(default)]
    pub account: bool,
}

impl SharedBy {
    /// A share link: the sharer's username, or the display name that links
    /// made before usernames were included carry.
    pub fn link(username: &str, display_name: &str) -> SharedBy {
        let ok = (2..=32).contains(&username.len()) && username.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'.');
        if ok {
            SharedBy { name: username.into(), account: true }
        } else {
            Self::typed(display_name)
        }
    }

    /// A name somebody typed. A leading @ is dropped, because that is how
    /// usernames are shown.
    pub fn typed(name: &str) -> SharedBy {
        let name = clean_name(name);
        SharedBy { name: name.trim_start_matches(|c: char| c == '@' || c == '\u{ff20}' || c == '\u{fe6b}' || c.is_whitespace()).to_string(), account: false }
    }
}

/// A person's name from outside, without characters that are invisible or
/// change how the text around them reads.
pub fn clean_name(name: &str) -> String {
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{e0000}'..='\u{e007f}')
    };
    let shown: String = name.chars().filter(|c| !hidden(*c)).take(60).collect();
    shown.trim().to_string()
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}
fn is_zero_f(n: &f64) -> bool {
    *n == 0.0
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MediaTags {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub artist: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub album: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub album_artist: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub genre: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub track: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub disc: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub year: u32,
    /// seconds, 0 = unknown
    #[serde(default, skip_serializing_if = "is_zero_f")]
    pub duration: f64,
    /// which reader version made this (a newer one may re-read)
    #[serde(default)]
    pub v: u32,
}

fn one() -> i64 {
    1
}
fn none_scheme() -> String {
    ENCRYPTION_NONE.into()
}

pub fn expected_chunk_count(size: u64, chunk_size: u64) -> u64 {
    if chunk_size == 0 {
        return 0;
    }
    size.div_ceil(chunk_size)
}

impl Manifest {
    pub fn new(original_filename: String, size_bytes: u64, sha256: String, chunk_size: u64, provider: String) -> Self {
        Manifest {
            original_filename,
            size_bytes,
            sha256,
            chunk_size,
            provider,
            chunks: vec![],
            version: MANIFEST_VERSION,
            encryption_scheme: ENCRYPTION_NONE.into(),
            key_ref: None,
            wrapped_key: None,
            file_uid: String::new(),
            folder_id: String::new(),
            trashed_at: None,
            starred: false,
            version_of: String::new(),
            taken_at: None,
            media: None,
            shared_by: None,
        }
    }

    pub fn encrypted(&self) -> bool {
        self.encryption_scheme == ENCRYPTION_AES_GCM
    }

    /// Reject missing, duplicated, reordered or inconsistent entries.
    pub fn validate(&self) -> Result<()> {
        let bad = |m: String| Err(Error::Manifest(m));
        if self.version != MANIFEST_VERSION {
            return bad(format!("Unsupported manifest version {}", self.version));
        }
        if self.chunk_size == 0 {
            return bad("chunk_size must be a positive integer".into());
        }
        if !util::is_hex(&self.sha256, 64) {
            return bad("sha256 must be 64 lowercase hex characters".into());
        }
        if self.encryption_scheme != ENCRYPTION_NONE && self.encryption_scheme != ENCRYPTION_AES_GCM {
            return bad(format!("Unsupported encryption scheme {:?}", self.encryption_scheme));
        }
        if self.encrypted()
            && (self.key_ref.as_deref().unwrap_or("").is_empty()
                || self.wrapped_key.as_deref().unwrap_or("").is_empty()
                || self.file_uid.is_empty())
        {
            return bad("Encrypted manifest is missing key_ref, wrapped_key or file_uid".into());
        }
        if !self.folder_id.is_empty() && !util::is_id(&self.folder_id) {
            return bad("folder_id must be empty or a 32-character hex id".into());
        }
        if !self.version_of.is_empty() && !util::is_id(&self.version_of) {
            return bad("version_of must be empty or a 32-character hex id".into());
        }
        let expected = expected_chunk_count(self.size_bytes, self.chunk_size);
        if self.chunks.len() as u64 != expected {
            return bad(format!("Expected {expected} chunks, manifest lists {}", self.chunks.len()));
        }
        let mut offset = 0u64;
        let n = self.chunks.len();
        for (i, c) in self.chunks.iter().enumerate() {
            if c.sequence != i as u64 {
                return bad(format!(
                    "Chunk at position {i} has sequence {} (missing, duplicated or out of order)",
                    c.sequence
                ));
            }
            if c.offset != offset {
                return bad(format!("Chunk {i} offset {} != expected {offset}", c.offset));
            }
            if c.length == 0 || c.length > self.chunk_size {
                return bad(format!("Chunk {i} has invalid length {}", c.length));
            }
            if i + 1 != n && c.length != self.chunk_size {
                return bad(format!("Non-final chunk {i} is shorter than chunk_size"));
            }
            if !util::is_hex(&c.sha256, 64) {
                return bad(format!("Chunk {i} has invalid sha256"));
            }
            if c.storage_ref.is_empty() {
                return bad(format!("Chunk {i} has no storage reference"));
            }
            offset += c.length;
        }
        if offset != self.size_bytes {
            return bad(format!("Chunk lengths sum to {offset}, expected {}", self.size_bytes));
        }
        Ok(())
    }

    /// Same layout as Python's `json.dumps(asdict(m), indent=2)`.
    pub fn to_json(&self) -> String {
        let v = serde_json::to_value(self).expect("manifests serialize");
        util::to_json_indent(&v, 2)
    }

    pub fn from_json(text: &str) -> Result<Manifest> {
        let m: Manifest = serde_json::from_str(text).map_err(|e| Error::Manifest(format!("Malformed manifest: {e}")))?;
        m.validate()?;
        Ok(m)
    }
}

/// One cached manifest with its upload time (`created_at` in the database;
/// the file's modification time in the old JSON folder).
#[derive(Clone)]
pub struct Stored {
    pub manifest: Arc<Manifest>,
    pub mtime: f64,
}

/// Where the manifests live: the SQLite file index, or (older profiles not
/// yet moved over) one JSON file per manifest.
enum Backend {
    Db(Arc<IndexDb>),
    Json,
}

pub struct ManifestStore {
    /// The `manifests` folder (JSON backend), or where it used to be. Its
    /// parent is the user's data folder.
    pub root: PathBuf,
    backend: Backend,
    /// JSON backend: every manifest, read once. SQLite backend: unused (the
    /// database answers listings with queries; see `hot`).
    cache: RwLock<Option<HashMap<String, Stored>>>,
    /// SQLite backend: the manifests read most recently (streaming asks for
    /// the same file again and again), at most `HOT_LIMIT`.
    hot: RwLock<HashMap<String, Stored>>,
}

/// How many manifests the SQLite backend keeps in RAM.
pub const HOT_LIMIT: usize = 256;

/// The database that belongs to a manifests folder: `index.db` next to
/// `manifests`, or `<name>.index.db` for any other folder name (tests keep
/// several stores side by side).
pub fn db_path_for(root: &Path) -> PathBuf {
    let name = root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let file = if name == "manifests" || name.is_empty() { "index.db".to_string() } else { format!("{name}.index.db") };
    root.parent().unwrap_or(root).join(file)
}

/// How many `<id>.json` manifest files a folder holds.
pub fn json_manifest_count(root: &Path) -> usize {
    match fs::read_dir(root) {
        Ok(rd) => rd
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().strip_suffix(".json").is_some_and(util::is_id))
            .count(),
        Err(_) => 0,
    }
}

impl ManifestStore {
    /// Open the store for a `manifests` folder. Uses the SQLite index; JSON
    /// manifests still in the folder are moved into it first (see
    /// `migrate_json`). If that fails the profile keeps using JSON for this
    /// run and the move is tried again next start.
    pub fn open(root: &Path) -> Result<ManifestStore> {
        let parent = root.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        fs::create_dir_all(parent)?;
        let parent = strip_verbatim(parent.canonicalize().unwrap_or_else(|_| parent.to_path_buf()));
        let root = match root.file_name() {
            Some(n) => parent.join(n),
            None => parent,
        };
        let backend = open_backend(&root)?;
        Ok(ManifestStore { root, backend, cache: RwLock::new(None), hot: RwLock::new(HashMap::new()) })
    }

    /// True when this store reads and writes the SQLite index.
    pub fn uses_db(&self) -> bool {
        matches!(self.backend, Backend::Db(_))
    }

    pub fn db(&self) -> Option<&Arc<IndexDb>> {
        match &self.backend {
            Backend::Db(db) => Some(db),
            Backend::Json => None,
        }
    }

    fn check_id(file_id: &str) -> Result<()> {
        if !util::is_id(file_id) {
            return Err(Error::Invalid(format!("Invalid file id: {file_id:?}")));
        }
        Ok(())
    }

    /// The JSON file for a manifest (JSON backend only; the id is checked).
    pub fn path(&self, file_id: &str) -> Result<PathBuf> {
        Self::check_id(file_id)?;
        Ok(self.root.join(format!("{file_id}.json")))
    }

    fn read_one(&self, file_id: &str) -> Result<Stored> {
        if let Backend::Db(db) = &self.backend {
            Self::check_id(file_id)?;
            return db.get(file_id)?.ok_or_else(|| Error::UnknownFile(file_id.into()));
        }
        let path = self.path(file_id)?;
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(Error::UnknownFile(file_id.into())),
            Err(e) => return Err(e.into()),
        };
        let manifest = Manifest::from_json(&text)?;
        let mtime = util::mtime_secs(&path).unwrap_or(0.0);
        Ok(Stored { manifest: Arc::new(manifest), mtime })
    }

    /// JSON backend only: read the whole folder once.
    fn ensure_loaded(&self) {
        if self.uses_db() || self.cache.read().unwrap().is_some() {
            return;
        }
        let map = match &self.backend {
            Backend::Db(db) => db.load_all().unwrap_or_else(|e| {
                crate::log_warn!("Could not read the file index: {e}");
                HashMap::new()
            }),
            Backend::Json => read_json_folder(&self.root).into_iter().collect(),
        };
        let mut w = self.cache.write().unwrap();
        if w.is_none() {
            *w = Some(map);
        }
    }

    /// Write a manifest. Its upload time becomes now (as rewriting a JSON
    /// file did); use `save_keep_time` to keep the old one.
    pub fn save(&self, file_id: &str, manifest: &Manifest) -> Result<()> {
        self.save_at(file_id, manifest, None)
    }

    fn save_at(&self, file_id: &str, manifest: &Manifest, ts: Option<f64>) -> Result<()> {
        manifest.validate()?;
        Self::check_id(file_id)?;
        let mtime = match &self.backend {
            Backend::Db(db) => {
                let t = ts.unwrap_or_else(util::now);
                db.put(file_id, manifest, t)?;
                t
            }
            Backend::Json => {
                let path = self.path(file_id)?;
                util::atomic_write(&path, manifest.to_json().as_bytes(), true)?;
                match ts {
                    Some(t) => {
                        util::set_mtime(&path, t)?;
                        t
                    }
                    None => util::mtime_secs(&path).unwrap_or_else(|_| util::now()),
                }
            }
        };
        self.remember(file_id, manifest.clone(), mtime);
        Ok(())
    }

    /// Rewrite a manifest but keep its upload time.
    pub fn save_keep_time(&self, file_id: &str, manifest: &Manifest) -> Result<()> {
        let mtime = self.get(file_id)?.mtime;
        self.save_at(file_id, manifest, Some(mtime))
    }

    /// Write many manifests with their upload times (0 = now). With the
    /// SQLite index this is one transaction: all of them land, or none.
    pub fn save_many(&self, items: &[(String, Manifest, f64)]) -> Result<()> {
        for (id, m, _) in items {
            Self::check_id(id)?;
            m.validate()?;
        }
        let now = util::now();
        let when = |t: f64| if t != 0.0 { t } else { now };
        match &self.backend {
            Backend::Db(db) => {
                db.transaction(|tx| {
                    for (id, m, t) in items {
                        crate::index_db::put(tx, id, m, when(*t))?;
                    }
                    Ok(())
                })?;
                for (id, m, t) in items {
                    self.remember(id, m.clone(), when(*t));
                }
            }
            Backend::Json => {
                for (id, m, t) in items {
                    self.save_at(id, m, (*t != 0.0).then_some(*t))?;
                }
            }
        }
        Ok(())
    }

    pub fn set_mtime(&self, file_id: &str, ts: f64) -> Result<()> {
        match &self.backend {
            Backend::Db(db) => {
                Self::check_id(file_id)?;
                if !db.set_created(file_id, ts)? {
                    return Err(Error::UnknownFile(file_id.into()));
                }
            }
            Backend::Json => util::set_mtime(&self.path(file_id)?, ts)?,
        }
        if let Some(map) = self.cache.write().unwrap().as_mut() {
            if let Some(s) = map.get_mut(file_id) {
                s.mtime = ts;
            }
        }
        if let Some(s) = self.hot.write().unwrap().get_mut(file_id) {
            s.mtime = ts;
        }
        Ok(())
    }

    fn remember(&self, file_id: &str, manifest: Manifest, mtime: f64) {
        self.remember_stored(file_id, Stored { manifest: Arc::new(manifest), mtime });
    }

    fn remember_stored(&self, file_id: &str, s: Stored) {
        if self.uses_db() {
            let mut hot = self.hot.write().unwrap();
            if hot.len() >= HOT_LIMIT && !hot.contains_key(file_id) {
                hot.clear();
            }
            hot.insert(file_id.to_string(), s);
        } else if let Some(map) = self.cache.write().unwrap().as_mut() {
            map.insert(file_id.to_string(), s);
        }
    }

    fn forget(&self, file_id: &str) {
        self.hot.write().unwrap().remove(file_id);
        if let Some(map) = self.cache.write().unwrap().as_mut() {
            map.remove(file_id);
        }
    }

    pub fn get(&self, file_id: &str) -> Result<Stored> {
        Self::check_id(file_id)?;
        if self.uses_db() {
            if let Some(s) = self.hot.read().unwrap().get(file_id) {
                return Ok(s.clone());
            }
            let s = self.read_one(file_id)?;
            self.remember_stored(file_id, s.clone());
            return Ok(s);
        }
        self.ensure_loaded();
        if let Some(s) = self.cache.read().unwrap().as_ref().and_then(|m| m.get(file_id).cloned()) {
            return Ok(s);
        }
        let s = self.read_one(file_id)?;
        self.remember_stored(file_id, s.clone());
        Ok(s)
    }

    pub fn load(&self, file_id: &str) -> Result<Arc<Manifest>> {
        Ok(self.get(file_id)?.manifest)
    }

    pub fn mtime(&self, file_id: &str) -> Result<f64> {
        Ok(self.get(file_id)?.mtime)
    }

    pub fn exists(&self, file_id: &str) -> bool {
        self.get(file_id).is_ok()
    }

    pub fn delete(&self, file_id: &str) -> Result<()> {
        Self::check_id(file_id)?;
        match &self.backend {
            Backend::Db(db) => db.delete(file_id)?,
            Backend::Json => match fs::remove_file(self.path(file_id)?) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            },
        }
        self.forget(file_id);
        Ok(())
    }

    pub fn ids(&self) -> Vec<String> {
        if let Backend::Db(db) = &self.backend {
            return db.with(|c| crate::index_db::ids(c)).unwrap_or_else(|e| {
                crate::log_warn!("Could not read the file index: {e}");
                vec![]
            });
        }
        self.ensure_loaded();
        let mut ids: Vec<String> = self.cache.read().unwrap().as_ref().map(|m| m.keys().cloned().collect()).unwrap_or_default();
        ids.sort();
        ids
    }

    /// Every manifest, sorted by file id. For whole-library jobs (key
    /// change, clean-up); listings use `select`.
    pub fn items(&self) -> Vec<(String, Stored)> {
        self.select(&FileFilter::default())
    }

    /// The manifests that pass `f`, sorted by file id. With the SQLite index
    /// this is one indexed query; the JSON fallback filters in RAM.
    pub fn select(&self, f: &FileFilter) -> Vec<(String, Stored)> {
        if let Backend::Db(db) = &self.backend {
            return db.with(|c| crate::index_db::select(c, f)).unwrap_or_else(|e| {
                crate::log_warn!("Could not read the file index: {e}");
                vec![]
            });
        }
        self.json_items().into_iter().filter(|(_, s)| f.matches(&s.manifest)).collect()
    }

    /// How many older versions each file has (files with none left out).
    pub fn version_counts(&self) -> HashMap<String, usize> {
        if let Backend::Db(db) = &self.backend {
            return db.with(|c| crate::index_db::version_counts(c)).unwrap_or_default();
        }
        let mut c = HashMap::new();
        for (_, s) in self.json_items() {
            if !s.manifest.version_of.is_empty() {
                *c.entry(s.manifest.version_of.clone()).or_insert(0) += 1;
            }
        }
        c
    }

    pub fn version_count(&self, file_id: &str) -> usize {
        if let Backend::Db(db) = &self.backend {
            return db.with(|c| crate::index_db::version_count(c, file_id)).unwrap_or(0);
        }
        self.json_items().iter().filter(|(_, s)| s.manifest.version_of == file_id).count()
    }

    /// Every storage reference that some file's pieces point at.
    pub fn storage_refs(&self) -> HashSet<String> {
        if let Backend::Db(db) = &self.backend {
            if let Ok(r) = db.with(|c| crate::index_db::storage_refs(c)) {
                return r;
            }
        }
        self.items().iter().flat_map(|(_, s)| s.manifest.chunks.iter().map(|c| c.storage_ref.clone())).collect()
    }

    fn json_items(&self) -> Vec<(String, Stored)> {
        self.ensure_loaded();
        let mut out: Vec<(String, Stored)> = self
            .cache
            .read()
            .unwrap()
            .as_ref()
            .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// Forget the cache (after files were changed behind this store's back).
    pub fn reload(&self) {
        *self.cache.write().unwrap() = None;
        self.hot.write().unwrap().clear();
    }

    /// Leftover `*.json.tmp` files from an interrupted JSON write (the
    /// database itself needs no such clean-up).
    pub fn remove_stale_temp_files(&self) -> usize {
        let mut n = 0;
        if let Ok(rd) = fs::read_dir(&self.root) {
            for e in rd.flatten() {
                if e.file_name().to_string_lossy().ends_with(".json.tmp") && fs::remove_file(e.path()).is_ok() {
                    n += 1;
                }
            }
        }
        n
    }
}

/// Where the JSON folder goes once its manifests are in the database:
/// `manifests.pre-sqlite-0.10.0` (renamed, never deleted).
pub const MIGRATED_SUFFIX: &str = ".pre-sqlite-0.10.0";

#[cfg(test)]
thread_local! {
    /// Tests: make the read-back check fail, as a migration bug would.
    pub static FAIL_READBACK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn open_backend(root: &Path) -> Result<Backend> {
    let db_path = db_path_for(root);
    let json = json_manifest_count(root);
    if json == 0 {
        return Ok(Backend::Db(Arc::new(IndexDb::open(&db_path)?)));
    }
    let db_existed = db_path.exists();
    let db = match IndexDb::open(&db_path) {
        Ok(db) => db,
        Err(e) => {
            crate::log_warn!("Could not open the file index, using the JSON manifests for now: {e}");
            return Ok(Backend::Json);
        }
    };
    match migrate_json(&db, root) {
        Ok(r) => {
            crate::log_info!(
                "Moved {} file manifests into the file index ({} already there, {} unreadable kept in {})",
                r.added,
                r.already,
                r.unreadable,
                r.kept_in.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "manifests".into())
            );
            Ok(Backend::Db(Arc::new(db)))
        }
        Err(e) => {
            crate::log_warn!("Moving the file manifests into the file index failed, nothing was changed: {e}");
            if db.file_count().unwrap_or(0) > 0 {
                // the index already holds files: keep it, leave the JSON folder for the next try
                return Ok(Backend::Db(Arc::new(db)));
            }
            drop(db);
            if !db_existed {
                for ext in ["", "-wal", "-shm"] {
                    let _ = fs::remove_file(format!("{}{ext}", db_path.display()));
                }
            }
            Ok(Backend::Json)
        }
    }
}

#[derive(Debug, Default)]
pub struct MigrationReport {
    pub added: usize,
    pub already: usize,
    pub unreadable: usize,
    /// where the JSON folder was moved (None: the rename failed and is retried next start)
    pub kept_in: Option<PathBuf>,
}

/// Move every JSON manifest in `root` into the database: one transaction,
/// read back and compared field by field before it commits (any difference
/// rolls it all back). Upload times come from the files' modification
/// times. Files already in the database are left as they are (a crash after
/// the commit but before the rename, or files saved by an older SharD after
/// a downgrade). Then the folder is renamed to `<name>.pre-sqlite-0.10.0`,
/// unreadable files included, so nothing is ever deleted.
pub fn migrate_json(db: &IndexDb, root: &Path) -> Result<MigrationReport> {
    let total = json_manifest_count(root);
    let parsed = read_json_folder(root);
    let mut report = MigrationReport { unreadable: total.saturating_sub(parsed.len()), ..Default::default() };
    db.transaction(|tx| {
        let mut added = Vec::new();
        for (id, s) in &parsed {
            if crate::index_db::get(tx, id).ok().flatten().is_some() {
                report.already += 1;
                continue;
            }
            crate::index_db::put(tx, id, &s.manifest, s.mtime)?;
            added.push((id, s));
        }
        for (id, s) in &added {
            let back = crate::index_db::get(tx, id)?.ok_or_else(|| Error::Manifest(format!("{id} missing after insert")))?;
            #[cfg(test)]
            if FAIL_READBACK.with(|f| f.get()) {
                return Err(Error::Manifest(format!("{id} read back differently (test)")));
            }
            if *back.manifest != *s.manifest || back.mtime.to_bits() != s.mtime.to_bits() {
                return Err(Error::Manifest(format!("{id} read back differently from its JSON file")));
            }
        }
        let n: i64 = tx.query_row("SELECT count(*) FROM files", [], |r| r.get(0))?;
        if (n as usize) < parsed.len() {
            return Err(Error::Manifest(format!("index holds {n} files, expected at least {}", parsed.len())));
        }
        let prev: usize = crate::index_db::meta_get(tx, "migrated_count")?.and_then(|v| v.parse().ok()).unwrap_or(0);
        crate::index_db::meta_set(tx, "migrated_from_json_at", &util::now().to_string())?;
        crate::index_db::meta_set(tx, "migrated_count", &(prev + added.len()).to_string())?;
        crate::index_db::meta_set(tx, "migrated_unreadable", &report.unreadable.to_string())?;
        report.added = added.len();
        Ok(())
    })?;
    report.kept_in = move_aside(root);
    Ok(report)
}

/// Rename the JSON folder out of the way (`manifests.pre-sqlite-0.10.0`,
/// then `-2`, `-3`... if that name is taken).
fn move_aside(root: &Path) -> Option<PathBuf> {
    let name = root.file_name()?.to_string_lossy().to_string();
    let parent = root.parent()?;
    for i in 1..1000 {
        let dest = parent.join(if i == 1 { format!("{name}{MIGRATED_SUFFIX}") } else { format!("{name}{MIGRATED_SUFFIX}-{i}") });
        if dest.exists() {
            continue;
        }
        return match fs::rename(root, &dest) {
            Ok(()) => Some(dest),
            Err(e) => {
                crate::log_warn!("Could not rename {} (will retry next start): {e}", root.display());
                None
            }
        };
    }
    None
}

/// Every readable `<id>.json` manifest in a folder, with the file's
/// modification time as its upload time. Unreadable ones are logged and left
/// out (and left on disk).
pub fn read_json_folder(root: &Path) -> Vec<(String, Stored)> {
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir(root) else { return out };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Some(id) = name.strip_suffix(".json").filter(|id| util::is_id(id)) else { continue };
        let path = e.path();
        let parsed = fs::read_to_string(&path).map_err(Error::from).and_then(|t| Manifest::from_json(&t));
        match parsed {
            Ok(m) => out.push((id.to_string(), Stored { manifest: Arc::new(m), mtime: util::mtime_secs(&path).unwrap_or(0.0) })),
            Err(err) => crate::log_warn!("Skipping unreadable manifest {id}: {err}"),
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// `\\?\C:\...` from canonicalize() confuses some Windows APIs and
/// changes how paths print; use the plain form.
pub fn strip_verbatim(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        if !rest.starts_with("UNC\\") {
            return PathBuf::from(rest.to_string());
        }
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_by_never_passes_a_typed_name_off_as_an_account() {
        let link = |u: &str, d: &str| SharedBy::link(u, d);
        assert_eq!(link("nelly.b_1", "Nelly"), SharedBy { name: "nelly.b_1".into(), account: true });
        for bad in ["", "a", "Nelly", "nel ly", "nelly\u{202e}", "nеlly", &"a".repeat(33)] {
            assert_eq!(link(bad, "Nelly"), SharedBy { name: "Nelly".into(), account: false }, "{bad:?}");
        }
        assert_eq!(SharedBy::typed(" @ @surya\n\u{200b}\u{202e}"), SharedBy { name: "surya".into(), account: false });
        assert_eq!(SharedBy::typed("\u{200b}@surya").name, "surya");
        assert_eq!(SharedBy::typed("\u{200b} ").name, "");
        // no field in the JSON of the owner's own files, as before
        assert!(!sample().to_json().contains("shared_by"));
        let mut m = sample();
        m.shared_by = Some(SharedBy::typed("Zoë"));
        assert_eq!(Manifest::from_json(&m.to_json()).unwrap(), m);
    }

    fn sample() -> Manifest {
        let mut m = Manifest::new("a.txt".into(), 3, "0".repeat(64), 2, "local".into());
        m.chunks = vec![
            ChunkEntry { sequence: 0, offset: 0, length: 2, sha256: "1".repeat(64), storage_ref: "r0".into() },
            ChunkEntry { sequence: 1, offset: 2, length: 1, sha256: "2".repeat(64), storage_ref: "r1".into() },
        ];
        m
    }

    #[test]
    fn validates_like_python() {
        let m = sample();
        m.validate().unwrap();
        let mut bad = m.clone();
        bad.chunks.swap(0, 1);
        assert!(bad.validate().is_err());
        let mut bad = m.clone();
        bad.chunks.pop();
        assert!(bad.validate().is_err());
        let mut bad = m.clone();
        bad.encryption_scheme = ENCRYPTION_AES_GCM.into();
        assert!(bad.validate().is_err());
        let mut bad = m;
        bad.folder_id = "x".into();
        assert!(bad.validate().is_err());
    }

    #[test]
    fn json_field_order_matches_python() {
        let j = sample().to_json();
        let keys: Vec<&str> = j.lines().filter(|l| l.starts_with("  \"")).map(|l| l.trim().split('"').nth(1).unwrap()).collect();
        assert_eq!(
            keys,
            [
                "original_filename", "size_bytes", "sha256", "chunk_size", "provider", "chunks", "version",
                "encryption_scheme", "key_ref", "wrapped_key", "file_uid", "folder_id", "trashed_at", "starred",
                "version_of", "taken_at"
            ]
        );
        assert_eq!(Manifest::from_json(&j).unwrap(), sample());
    }

    #[test]
    fn store_keeps_upload_time() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("manifests");
        let s = ManifestStore::open(&root).unwrap();
        assert!(s.uses_db() && dir.path().join("index.db").is_file() && !root.exists());
        let id = util::new_id();
        s.save(&id, &sample()).unwrap();
        s.set_mtime(&id, 1_000_000.0).unwrap();
        let mut m = (*s.load(&id).unwrap()).clone();
        m.original_filename = "b.txt".into();
        s.save_keep_time(&id, &m).unwrap();
        let fresh = ManifestStore::open(&root).unwrap();
        assert_eq!(fresh.load(&id).unwrap().original_filename, "b.txt");
        assert!((fresh.mtime(&id).unwrap() - 1_000_000.0).abs() < 1.0);
        assert!(matches!(fresh.load(&util::new_id()), Err(Error::UnknownFile(_))));
        assert!(fresh.path("../x").is_err());
    }

    #[test]
    fn json_folder_keeps_working_and_save_many() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("manifests");
        fs::create_dir_all(&root).unwrap();
        let id = util::new_id();
        fs::write(root.join(format!("{id}.json")), sample().to_json()).unwrap();
        FAIL_READBACK.with(|f| f.set(true)); // stay on JSON
        let s = ManifestStore::open(&root).unwrap();
        assert!(!s.uses_db());
        assert_eq!(s.ids(), vec![id.clone()]);
        let (a, b) = (util::new_id(), util::new_id());
        s.save_many(&[(a.clone(), sample(), 5_000_000.0), (b.clone(), sample(), 0.0)]).unwrap();
        let again = ManifestStore::open(&root).unwrap();
        FAIL_READBACK.with(|f| f.set(false));
        assert!(!again.uses_db());
        assert_eq!(again.ids().len(), 3);
        assert!((again.mtime(&a).unwrap() - 5_000_000.0).abs() < 1.0);
        assert!(again.mtime(&b).unwrap() > 1_700_000_000.0);
    }

    #[test]
    fn save_many_is_all_or_nothing_in_the_db() {
        let dir = tempfile::tempdir().unwrap();
        let s = ManifestStore::open(&dir.path().join("manifests")).unwrap();
        let mut bad = sample();
        bad.chunks.pop();
        assert!(s.save_many(&[(util::new_id(), sample(), 0.0), (util::new_id(), bad, 0.0)]).is_err());
        assert!(s.ids().is_empty());
        assert!(s.set_mtime(&util::new_id(), 1.0).is_err());
    }

    fn json_profile(n: usize) -> (tempfile::TempDir, PathBuf, Vec<String>) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("manifests");
        fs::create_dir_all(&root).unwrap();
        let mut ids = vec![];
        for i in 0..n {
            let id = util::new_id();
            let mut m = sample();
            m.original_filename = format!("f{i}.txt");
            m.media = Some(MediaTags { title: format!("t{i}"), duration: 1.5, ..Default::default() });
            let p = root.join(format!("{id}.json"));
            fs::write(&p, m.to_json()).unwrap();
            util::set_mtime(&p, 1_600_000_000.0 + i as f64).unwrap();
            ids.push(id);
        }
        ids.sort();
        (dir, root, ids)
    }

    #[test]
    fn migrates_json_once_and_keeps_the_folder() {
        let (dir, root, ids) = json_profile(5);
        fs::write(root.join(format!("{}.json", util::new_id())), b"{broken").unwrap();
        let before: Vec<(String, Stored)> = read_json_folder(&root);
        let s = ManifestStore::open(&root).unwrap();
        assert!(s.uses_db());
        assert_eq!(s.ids(), ids);
        for (id, old) in &before {
            let new = s.get(id).unwrap();
            assert_eq!(*new.manifest, *old.manifest);
            assert!((new.mtime - old.mtime).abs() < 1e-6, "upload time kept");
        }
        assert!(!root.exists());
        let kept = dir.path().join(format!("manifests{MIGRATED_SUFFIX}"));
        assert_eq!(fs::read_dir(&kept).unwrap().count(), 6, "every file kept, the unreadable one too");
        let db = s.db().unwrap();
        assert_eq!(db.meta("migrated_count").unwrap().as_deref(), Some("5"));
        assert_eq!(db.meta("migrated_unreadable").unwrap().as_deref(), Some("1"));
        drop(s);
        // next start: nothing to move, same files
        let again = ManifestStore::open(&root).unwrap();
        assert_eq!(again.ids(), ids);
    }

    #[test]
    fn a_failed_check_rolls_back_and_keeps_json() {
        let (dir, root, ids) = json_profile(3);
        FAIL_READBACK.with(|f| f.set(true));
        let s = ManifestStore::open(&root).unwrap();
        FAIL_READBACK.with(|f| f.set(false));
        assert!(!s.uses_db());
        assert_eq!(s.ids(), ids);
        assert!(!dir.path().join("index.db").exists(), "the empty index is removed");
        assert!(!dir.path().join(format!("manifests{MIGRATED_SUFFIX}")).exists());
        drop(s);
        // the next start tries again and succeeds
        let s = ManifestStore::open(&root).unwrap();
        assert!(s.uses_db());
        assert_eq!(s.ids(), ids);
    }

    #[test]
    fn crash_before_the_rename_is_finished_next_start() {
        let (dir, root, ids) = json_profile(3);
        let saved: Vec<(String, Vec<u8>)> = ids.iter().map(|id| (id.clone(), fs::read(root.join(format!("{id}.json"))).unwrap())).collect();
        let s = ManifestStore::open(&root).unwrap();
        // a file saved after the move, to check the leftover copy doesn't overwrite it
        let mut newer = (*s.load(&ids[0]).unwrap()).clone();
        newer.starred = true;
        s.save_keep_time(&ids[0], &newer).unwrap();
        drop(s);
        // as if the commit landed but the rename never happened
        fs::create_dir_all(&root).unwrap();
        for (id, b) in &saved {
            fs::write(root.join(format!("{id}.json")), b).unwrap();
        }
        let s = ManifestStore::open(&root).unwrap();
        assert!(s.uses_db());
        assert_eq!(s.ids(), ids);
        assert!(s.load(&ids[0]).unwrap().starred, "the index copy wins");
        assert!(!root.exists());
        assert!(dir.path().join(format!("manifests{MIGRATED_SUFFIX}-2")).is_dir());
        assert_eq!(s.db().unwrap().meta("migrated_count").unwrap().as_deref(), Some("3"));
    }
}
