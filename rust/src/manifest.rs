//! File manifests (the ordered list of pieces that rebuild one file) and the
//! folder of manifest JSON files. The JSON is byte-for-byte the shape the
//! Python build writes and reads (`Manifest.to_json`), field order included.
//!
//! Unlike the Python store, which parses every manifest file on every list,
//! this one keeps parsed manifests (and their upload times) in memory. Only
//! this process writes the folder, so the cache is updated on every save.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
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

/// One cached manifest with its upload time (the file's modification time).
#[derive(Clone)]
pub struct Stored {
    pub manifest: Arc<Manifest>,
    pub mtime: f64,
}

pub struct ManifestStore {
    pub root: PathBuf,
    cache: RwLock<Option<HashMap<String, Stored>>>,
}

impl ManifestStore {
    pub fn open(root: &Path) -> Result<ManifestStore> {
        fs::create_dir_all(root)?;
        let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let root = strip_verbatim(root);
        Ok(ManifestStore { root, cache: RwLock::new(None) })
    }

    pub fn path(&self, file_id: &str) -> Result<PathBuf> {
        if !util::is_id(file_id) {
            return Err(Error::Invalid(format!("Invalid file id: {file_id:?}")));
        }
        Ok(self.root.join(format!("{file_id}.json")))
    }

    fn read_one(&self, file_id: &str) -> Result<Stored> {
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

    fn ensure_loaded(&self) {
        if self.cache.read().unwrap().is_some() {
            return;
        }
        let mut map = HashMap::new();
        if let Ok(rd) = fs::read_dir(&self.root) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if let Some(id) = name.strip_suffix(".json") {
                    if util::is_id(id) {
                        match self.read_one(id) {
                            Ok(s) => {
                                map.insert(id.to_string(), s);
                            }
                            Err(err) => crate::log_warn!("Skipping unreadable manifest {id}: {err}"),
                        }
                    }
                }
            }
        }
        let mut w = self.cache.write().unwrap();
        if w.is_none() {
            *w = Some(map);
        }
    }

    pub fn save(&self, file_id: &str, manifest: &Manifest) -> Result<()> {
        manifest.validate()?;
        let path = self.path(file_id)?;
        util::atomic_write(&path, manifest.to_json().as_bytes(), true)?;
        let mtime = util::mtime_secs(&path).unwrap_or_else(|_| util::now());
        self.remember(file_id, manifest.clone(), mtime);
        Ok(())
    }

    /// Rewrite a manifest but keep its upload time.
    pub fn save_keep_time(&self, file_id: &str, manifest: &Manifest) -> Result<()> {
        let mtime = self.get(file_id)?.mtime;
        self.save(file_id, manifest)?;
        self.set_mtime(file_id, mtime)
    }

    pub fn set_mtime(&self, file_id: &str, ts: f64) -> Result<()> {
        util::set_mtime(&self.path(file_id)?, ts)?;
        if let Some(map) = self.cache.write().unwrap().as_mut() {
            if let Some(s) = map.get_mut(file_id) {
                s.mtime = ts;
            }
        }
        Ok(())
    }

    fn remember(&self, file_id: &str, manifest: Manifest, mtime: f64) {
        if let Some(map) = self.cache.write().unwrap().as_mut() {
            map.insert(file_id.to_string(), Stored { manifest: Arc::new(manifest), mtime });
        }
    }

    pub fn get(&self, file_id: &str) -> Result<Stored> {
        self.path(file_id)?;
        self.ensure_loaded();
        if let Some(s) = self.cache.read().unwrap().as_ref().and_then(|m| m.get(file_id).cloned()) {
            return Ok(s);
        }
        let s = self.read_one(file_id)?;
        if let Some(map) = self.cache.write().unwrap().as_mut() {
            map.insert(file_id.to_string(), s.clone());
        }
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
        let path = self.path(file_id)?;
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        if let Some(map) = self.cache.write().unwrap().as_mut() {
            map.remove(file_id);
        }
        Ok(())
    }

    pub fn ids(&self) -> Vec<String> {
        self.ensure_loaded();
        let mut ids: Vec<String> = self.cache.read().unwrap().as_ref().map(|m| m.keys().cloned().collect()).unwrap_or_default();
        ids.sort();
        ids
    }

    /// Every manifest, sorted by file id.
    pub fn items(&self) -> Vec<(String, Stored)> {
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
    }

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
        let s = ManifestStore::open(dir.path()).unwrap();
        let id = util::new_id();
        s.save(&id, &sample()).unwrap();
        s.set_mtime(&id, 1_000_000.0).unwrap();
        let mut m = (*s.load(&id).unwrap()).clone();
        m.original_filename = "b.txt".into();
        s.save_keep_time(&id, &m).unwrap();
        let fresh = ManifestStore::open(dir.path()).unwrap();
        assert_eq!(fresh.load(&id).unwrap().original_filename, "b.txt");
        assert!((fresh.mtime(&id).unwrap() - 1_000_000.0).abs() < 1.0);
        assert!(matches!(fresh.load(&util::new_id()), Err(Error::UnknownFile(_))));
        assert!(fresh.path("../x").is_err());
    }
}
