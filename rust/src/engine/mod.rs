//! SharD Core: split files into encrypted pieces, store them, rebuild and
//! verify them, stream byte ranges, check health and clean up after crashes.

pub mod chunking;
pub mod reconstruction;
pub mod streaming;

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use bytes::Bytes;

use crate::crypto::{FileCipher, Keyring};
use crate::error::{Error, Result};
use crate::manifest::{ChunkEntry, Manifest, ManifestStore};
use crate::storage::{DynStorage, Storage};
use crate::util;

pub const STAGING_PREFIX: &str = ".shard-";
pub const STAGING_SUFFIX: &str = ".part";

#[derive(Clone, Copy, Debug)]
pub struct RetryPolicy {
    pub attempts: u32,
    pub base_delay: f64,
    pub max_delay: f64,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        RetryPolicy { attempts: 3, base_delay: 0.2, max_delay: 2.0 }
    }
}

pub const NO_RETRY: RetryPolicy = RetryPolicy { attempts: 1, base_delay: 0.0, max_delay: 0.0 };

impl RetryPolicy {
    pub fn delay_for(&self, attempt: u32) -> f64 {
        (self.base_delay * 2f64.powi(attempt as i32 - 1)).min(self.max_delay)
    }
}

/// Run `f`; retry only transient storage errors, up to `policy.attempts`.
pub async fn with_retries<T, F, Fut>(policy: RetryPolicy, mut f: F) -> Result<T>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T>>,
{
    let mut attempt = 1;
    loop {
        match f().await {
            Err(e) if e.is_transient() && attempt < policy.attempts => {
                let d = policy.delay_for(attempt);
                if d > 0.0 {
                    tokio::time::sleep(Duration::from_secs_f64(d)).await;
                }
                attempt += 1;
            }
            other => return other,
        }
    }
}

/// CPU-heavy work (AES-GCM, SHA-256 over pieces) off the async workers.
pub async fn cpu<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    match tokio::runtime::Handle::try_current() {
        Ok(h) if h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::spawn_blocking(f).await.expect("worker thread")
        }
        _ => f(),
    }
}

pub fn cipher_for(manifest: &Manifest, keyring: Option<&Keyring>) -> Result<Option<Arc<FileCipher>>> {
    if !manifest.encrypted() {
        return Ok(None);
    }
    let kr = keyring.ok_or_else(|| Error::MissingKey("This file is encrypted but no keyring is configured".into()))?;
    let master = kr.get(manifest.key_ref.as_deref())?;
    Ok(Some(Arc::new(FileCipher::open(&master, &manifest.file_uid, manifest.wrapped_key.as_deref().unwrap_or(""))?)))
}

/// Check one fetched piece: decrypt, length, SHA-256.
pub fn open_piece(chunk: &ChunkEntry, cipher: Option<&FileCipher>, blob: Bytes) -> Result<Bytes> {
    let data = match cipher {
        Some(c) => Bytes::from(c.decrypt_owned(chunk.sequence, Vec::from(blob))?),
        None => blob,
    };
    if data.len() as u64 != chunk.length {
        return Err(Error::ChunkCorrupt(format!("Chunk {} is {} bytes, expected {}", chunk.sequence, data.len(), chunk.length)));
    }
    if util::sha256_hex(&data) != chunk.sha256 {
        return Err(Error::ChunkCorrupt(format!("Chunk {} SHA-256 mismatch", chunk.sequence)));
    }
    Ok(data)
}

/// Read one stored piece back as verified plaintext.
pub async fn read_chunk(adapter: &dyn Storage, chunk: &ChunkEntry, cipher: Option<Arc<FileCipher>>, retry: RetryPolicy) -> Result<Bytes> {
    let blob = match with_retries(retry, || adapter.get(&chunk.storage_ref)).await {
        Ok(b) => b,
        Err(Error::ObjectNotFound(_)) => return Err(Error::ChunkMissing(format!("Chunk {} is missing", chunk.sequence))),
        Err(e) => return Err(e),
    };
    let c = chunk.clone();
    cpu(move || open_piece(&c, cipher.as_deref(), blob)).await
}

pub async fn delete_refs(adapter: &dyn Storage, refs: &[String]) {
    for r in refs {
        let _ = adapter.delete(r).await; // best effort; reconciliation removes leftovers
    }
}

#[derive(Debug, Default, Clone, serde::Serialize)]
pub struct HealthReport {
    pub chunk_count: usize,
    pub missing: Vec<u64>,
    pub corrupt: Vec<u64>,
    pub unreadable: Vec<u64>,
}

impl HealthReport {
    pub fn ok(&self) -> bool {
        self.missing.is_empty() && self.corrupt.is_empty() && self.unreadable.is_empty()
    }
}

#[derive(Debug, Default, Clone, serde::Serialize)]
pub struct ReconcileReport {
    pub orphans_removed: usize,
    pub storage_temp_removed: usize,
    pub manifest_temp_removed: usize,
    pub staging_removed: usize,
}

/// Something that may have a piece locally (another PC): asked first, and
/// `None` means "fetch it from storage as usual".
pub trait PieceSource: Send + Sync {
    fn fetch<'a>(&'a self, chunk: &'a ChunkEntry) -> futures_util::future::BoxFuture<'a, Option<Bytes>>;
    fn bytes(&self) -> u64 {
        0
    }
    fn peer_name(&self) -> String {
        String::new()
    }
}

pub type DynSource = Arc<dyn PieceSource>;

pub struct FileEngine {
    adapters: RwLock<HashMap<String, DynStorage>>,
    primary: RwLock<String>,
    pub store: ManifestStore,
    pub chunk_size: u64,
    pub staging_root: PathBuf,
    pub retry: RetryPolicy,
    pub keyring: Option<Arc<Keyring>>,
    pub encrypt: bool,
}

impl FileEngine {
    pub fn new(
        adapter: DynStorage,
        store: ManifestStore,
        chunk_size: u64,
        staging_root: &Path,
        retry: RetryPolicy,
        read_adapters: Vec<DynStorage>,
        keyring: Option<Arc<Keyring>>,
        encrypt: bool,
    ) -> Result<FileEngine> {
        std::fs::create_dir_all(staging_root)?;
        let mut map: HashMap<String, DynStorage> = HashMap::new();
        for a in read_adapters {
            map.insert(a.caps().name.clone(), a);
        }
        let name = adapter.caps().name.clone();
        map.insert(name.clone(), adapter);
        Ok(FileEngine {
            adapters: RwLock::new(map),
            primary: RwLock::new(name),
            store,
            chunk_size,
            staging_root: staging_root.to_path_buf(),
            retry,
            encrypt: encrypt && keyring.is_some(),
            keyring,
        })
    }

    pub fn adapter(&self) -> DynStorage {
        let name = self.primary.read().unwrap().clone();
        self.adapters.read().unwrap()[&name].clone()
    }

    pub fn adapter_named(&self, name: &str) -> Option<DynStorage> {
        self.adapters.read().unwrap().get(name).cloned()
    }

    pub fn adapter_for(&self, m: &Manifest) -> Result<DynStorage> {
        self.adapter_named(&m.provider)
            .ok_or_else(|| Error::Storage(format!("This file is stored with '{}', which is not configured", m.provider)))
    }

    /// Send new uploads to `adapter`; files on other providers stay readable.
    pub fn use_primary(&self, adapter: DynStorage) {
        let name = adapter.caps().name.clone();
        self.adapters.write().unwrap().insert(name.clone(), adapter);
        *self.primary.write().unwrap() = name;
    }

    pub fn keyring(&self) -> Option<&Keyring> {
        self.keyring.as_deref()
    }

    /// Split, store and verify `source`; the file only becomes visible once
    /// every piece is stored and verified.
    pub async fn store_file(&self, source: &Path, filename: Option<&str>) -> Result<(String, Manifest)> {
        let file_id = util::new_id();
        let adapter = self.adapter();
        let master = if self.encrypt { self.keyring.as_ref().map(|k| k.primary()) } else { None };
        let opts = chunking::SplitOpts {
            chunk_size: self.chunk_size,
            original_filename: filename.map(|s| s.to_string()),
            retry: self.retry,
            master,
            file_uid: file_id.clone(),
            ..Default::default()
        };
        let manifest = chunking::split_file(source, adapter.clone(), opts).await?;
        if let Err(e) = self.store.save(&file_id, &manifest) {
            let refs: Vec<String> = manifest.chunks.iter().map(|c| c.storage_ref.clone()).collect();
            delete_refs(adapter.as_ref(), &refs).await;
            return Err(e);
        }
        Ok((file_id, manifest))
    }

    pub async fn restore_file(&self, file_id: &str, dest: &Path, overwrite: bool, peer: Option<DynSource>) -> Result<PathBuf> {
        let manifest = self.store.load(file_id)?;
        reconstruction::reconstruct_file(&manifest, self.adapter_for(&manifest)?, dest, Some(&self.staging_root), overwrite, self.retry, self.keyring.clone(), peer).await
    }

    /// Fetch and check every piece without writing anything.
    pub async fn check_file(&self, file_id: &str) -> Result<HealthReport> {
        let m = self.store.load(file_id)?;
        m.validate()?;
        let cipher = cipher_for(&m, self.keyring())?;
        let adapter = self.adapter_for(&m)?;
        let mut r = HealthReport { chunk_count: m.chunks.len(), ..Default::default() };
        for c in &m.chunks {
            match read_chunk(adapter.as_ref(), c, cipher.clone(), self.retry).await {
                Ok(_) => {}
                Err(Error::ChunkMissing(_)) => r.missing.push(c.sequence),
                Err(Error::ChunkCorrupt(_)) => r.corrupt.push(c.sequence),
                Err(e) if e.is_storage() => r.unreadable.push(c.sequence),
                Err(e) => return Err(e),
            }
        }
        Ok(r)
    }

    /// Manifest first, so a crash mid-delete leaves only orphans.
    pub async fn delete_file(&self, file_id: &str) -> Result<()> {
        let m = self.store.load(file_id)?;
        let adapter = self.adapter_for(&m)?;
        self.store.delete(file_id)?;
        let refs: Vec<String> = m.chunks.iter().map(|c| c.storage_ref.clone()).collect();
        delete_refs(adapter.as_ref(), &refs).await;
        Ok(())
    }

    /// Clean local leftovers. Remote providers only when asked (another
    /// install sharing the channel would have pieces this one doesn't know).
    pub async fn reconcile(&self, include_remote: bool, keep: &HashSet<String>) -> Result<ReconcileReport> {
        let mut total = ReconcileReport { manifest_temp_removed: self.store.remove_stale_temp_files(), ..Default::default() };
        let targets: Vec<DynStorage> =
            self.adapters.read().unwrap().iter().filter(|(n, _)| include_remote || n.as_str() == "local").map(|(_, a)| a.clone()).collect();
        let referenced: HashSet<String> =
            self.store.items().iter().flat_map(|(_, s)| s.manifest.chunks.iter().map(|c| c.storage_ref.clone())).collect();
        for a in targets {
            total.storage_temp_removed += a.remove_stale_temp_files();
            if a.caps().can_list {
                for r in a.list_refs().await? {
                    if !referenced.contains(&r) && !keep.contains(&r) {
                        a.delete(&r).await?;
                        total.orphans_removed += 1;
                    }
                }
            }
        }
        if let Ok(rd) = std::fs::read_dir(&self.staging_root) {
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().to_string();
                if n.starts_with(STAGING_PREFIX) && n.ends_with(STAGING_SUFFIX) && std::fs::remove_file(e.path()).is_ok() {
                    total.staging_removed += 1;
                }
            }
        }
        Ok(total)
    }
}
