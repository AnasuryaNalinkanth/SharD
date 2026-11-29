//! Split a file into pieces and store them. Reading, hashing and encrypting
//! the next piece overlaps with sending earlier ones; at most (pieces moving
//! now + 1) pieces are held in memory. Pieces are committed (and
//! checkpointed) in order.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

use bytes::Bytes;
use sha2::{Digest, Sha256};
use tokio::task::JoinHandle;

use super::{cpu, delete_refs, with_retries, RetryPolicy};
use crate::crypto::{FileCipher, MasterKey, NONCE_BYTES, OVERHEAD};
use crate::error::{Error, Result};
use crate::manifest::{ChunkEntry, Manifest, ENCRYPTION_AES_GCM};
use crate::storage::{limit_of, DynStorage};
use crate::util;

pub type OnChunk<'a> = &'a (dyn Fn(&[ChunkEntry]) -> Result<()> + Send + Sync);

pub struct SplitOpts<'a> {
    pub chunk_size: u64,
    pub original_filename: Option<String>,
    /// Read each piece back after storing it (always on in the app).
    pub skip_verify: bool,
    pub retry: RetryPolicy,
    pub master: Option<Arc<MasterKey>>,
    pub file_uid: String,
    /// Pieces already stored by an earlier attempt (durable uploads).
    pub done: Vec<ChunkEntry>,
    /// That attempt's file key, so resumed pieces use the same key.
    pub wrapped_key: Option<String>,
    /// After every newly stored piece (checkpoint + progress); an error stops
    /// the split (cancel, app closing).
    pub on_chunk: Option<OnChunk<'a>>,
    /// Keep stored pieces when the split fails, so the job can resume.
    pub keep_on_error: bool,
}

impl Default for SplitOpts<'_> {
    fn default() -> Self {
        SplitOpts {
            chunk_size: 0,
            original_filename: None,
            skip_verify: false,
            retry: super::NO_RETRY,
            master: None,
            file_uid: String::new(),
            done: vec![],
            wrapped_key: None,
            on_chunk: None,
            keep_on_error: false,
        }
    }
}

async fn store_piece(adapter: DynStorage, retry: RetryPolicy, verify: bool, entry: ChunkEntry, blob: Bytes, blob_digest: String) -> Result<ChunkEntry> {
    let r = {
        let _slot = match adapter.parallel() {
            Some(p) => Some(p.slot().await),
            None => None,
        };
        with_retries(retry, || adapter.put(blob.clone())).await?
    };
    drop(blob);
    if verify {
        let back = {
            let _slot = match adapter.parallel() {
                Some(p) => Some(p.slot().await),
                None => None,
            };
            with_retries(retry, || adapter.sha256_of(&r)).await
        };
        match back {
            Ok(d) if d == blob_digest => {}
            Ok(_) => {
                let _ = adapter.delete(&r).await;
                return Err(Error::ChunkCorrupt(format!("Chunk {} failed read-back check", entry.sequence)));
            }
            Err(e) => {
                let _ = adapter.delete(&r).await;
                return Err(e);
            }
        }
    }
    Ok(ChunkEntry { storage_ref: r, ..entry })
}

fn read_exact_or_eof(f: &mut std::fs::File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        let got = f.read(&mut buf[n..])?;
        if got == 0 {
            break;
        }
        n += got;
    }
    Ok(n)
}

/// Store `source` as pieces and return its manifest.
pub async fn split_file(source: &Path, adapter: DynStorage, opts: SplitOpts<'_>) -> Result<Manifest> {
    let chunk_size = opts.chunk_size;
    if chunk_size == 0 {
        return Err(Error::Invalid("chunk_size must be positive".into()));
    }
    let cap = adapter.caps().max_object_bytes as u64;
    let overhead = if opts.master.is_some() { OVERHEAD as u64 } else { 0 };
    if chunk_size + overhead > cap {
        return Err(Error::TooLarge(format!(
            "chunk_size {chunk_size} (+{overhead} encryption bytes) exceeds provider object cap {cap}"
        )));
    }
    let (cipher, wrapped) = match &opts.master {
        Some(master) => {
            if opts.file_uid.is_empty() {
                return Err(Error::Invalid("file_uid is required for encryption".into()));
            }
            match &opts.wrapped_key {
                Some(w) => (Some(Arc::new(FileCipher::open(master, &opts.file_uid, w)?)), Some(w.clone())),
                None => {
                    let (c, w) = FileCipher::create(master, &opts.file_uid);
                    (Some(Arc::new(c)), Some(w))
                }
            }
        }
        None => (None, None),
    };

    let mut f = std::fs::File::open(source)?;
    let mut full = Sha256::new();
    let mut entries: Vec<ChunkEntry> = opts.done.clone();
    let mut kept = entries.len();
    let mut offset = 0u64;

    // already stored: only rebuild the whole-file hash
    let mut buf = vec![0u8; chunk_size as usize];
    for e in &entries {
        let n = util::blocking(|| read_exact_or_eof(&mut f, &mut buf[..e.length as usize]))?;
        if n as u64 != e.length || util::sha256_hex(&buf[..n]) != e.sha256 {
            return Err(Error::ChunkCorrupt(format!("Source changed since chunk {} was stored", e.sequence)));
        }
        full.update(&buf[..n]);
        offset += n as u64;
    }
    drop(buf);

    let verify = !opts.skip_verify;
    let sequential = crate::storage::workers_for(adapter.as_ref()) <= 1;
    let mut pending: BTreeMap<u64, JoinHandle<Result<ChunkEntry>>> = BTreeMap::new();
    let mut seq = entries.len() as u64;

    let result: Result<()> = async {
        loop {
            // read, hash and encrypt the next piece while earlier ones move
            let reserve = if cipher.is_some() { NONCE_BYTES } else { 0 };
            let mut buf = Vec::with_capacity(reserve + chunk_size as usize + OVERHEAD);
            buf.resize(reserve + chunk_size as usize, 0);
            let n = util::blocking(|| read_exact_or_eof(&mut f, &mut buf[reserve..]))?;
            if n == 0 {
                break;
            }
            buf.truncate(reserve + n);
            let c = cipher.clone();
            let s = seq;
            let hasher = std::mem::take(&mut full);
            let (hasher, digest, blob, blob_digest) = cpu(move || {
                let mut hasher = hasher;
                hasher.update(&buf[reserve..]);
                let digest = util::sha256_hex(&buf[reserve..]);
                match &c {
                    Some(c) => {
                        c.encrypt_in_place(s, &mut buf);
                        let bd = util::sha256_hex(&buf);
                        (hasher, digest, Bytes::from(buf), bd)
                    }
                    None => {
                        let d = digest.clone();
                        (hasher, digest, Bytes::from(buf), d)
                    }
                }
            })
            .await;
            full = hasher;
            let entry = ChunkEntry { sequence: seq, offset, length: n as u64, sha256: digest, storage_ref: String::new() };
            offset += n as u64;
            seq += 1;
            if sequential {
                // one piece at a time (local storage): store, then checkpoint
                entries.push(store_piece(adapter.clone(), opts.retry, verify, entry, blob, blob_digest).await?);
                kept = entries.len(); // the callback checkpoints first, then may stop us
                if let Some(cb) = opts.on_chunk {
                    cb(&entries)?;
                }
                if (n as u64) < chunk_size {
                    break;
                }
                continue;
            }
            pending.insert(seq - 1, tokio::spawn(store_piece(adapter.clone(), opts.retry, verify, entry, blob, blob_digest)));
            // commit finished pieces in order; wait while the window is full
            while let Some((&first, h)) = pending.iter().next() {
                let full_window = pending.len() >= limit_of(adapter.as_ref()) + 1;
                if !full_window && !h.is_finished() {
                    break;
                }
                let h = pending.remove(&first).unwrap();
                entries.push(h.await.map_err(|e| Error::Storage(format!("upload task failed: {e}")))??);
                kept = entries.len(); // the callback checkpoints first, then may stop us
                if let Some(cb) = opts.on_chunk {
                    cb(&entries)?;
                }
            }
            if (n as u64) < chunk_size {
                break;
            }
        }
        while let Some((first, h)) = pending.pop_first() {
            let _ = first;
            entries.push(h.await.map_err(|e| Error::Storage(format!("upload task failed: {e}")))??);
            kept = entries.len();
            if let Some(cb) = opts.on_chunk {
                cb(&entries)?;
            }
        }
        Ok(())
    }
    .await;

    if let Err(e) = result {
        // stop sending, then delete every piece not checkpointed
        let mut refs: Vec<String> = entries[if opts.keep_on_error { kept } else { 0 }..].iter().map(|e| e.storage_ref.clone()).collect();
        for (_, h) in pending {
            if let Ok(Ok(entry)) = h.await {
                refs.push(entry.storage_ref);
            }
        }
        delete_refs(adapter.as_ref(), &refs).await;
        return Err(e);
    }

    let name = opts.original_filename.clone().unwrap_or_else(|| source.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
    let mut m = Manifest::new(name, offset, hex::encode(full.finalize()), chunk_size, adapter.caps().name.clone());
    m.chunks = entries;
    if let Some(master) = &opts.master {
        m.encryption_scheme = ENCRYPTION_AES_GCM.into();
        m.key_ref = Some(master.key_ref());
        m.wrapped_key = wrapped;
        m.file_uid = opts.file_uid.clone();
    }
    m.validate()?;
    Ok(m)
}
