//! Serve byte ranges of a stored file by fetching only the pieces they cover
//! (video seeking, PDFs). Recently used pieces stay in a small memory cache,
//! and the next pieces are fetched ahead so playback doesn't stall at every
//! piece boundary. A streamed range is checked piece by piece; the whole-file
//! SHA-256 is checked on Download.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use futures_util::Stream;
use tokio::sync::Notify;

use super::{cipher_for, cpu, read_chunk, DynSource, RetryPolicy};
use crate::crypto::{FileCipher, Keyring};
use crate::error::{Error, Result};
use crate::manifest::Manifest;
use crate::storage::DynStorage;

pub const YIELD_BYTES: usize = 256 * 1024;

/// `bytes=a-b` into inclusive `(start, end)`; `Ok(None)` = serve it all.
pub fn parse_range(header: Option<&str>, size: u64) -> std::result::Result<Option<(u64, u64)>, ()> {
    let Some(h) = header else { return Ok(None) };
    let Some(spec) = h.strip_prefix("bytes=") else { return Ok(None) };
    let spec = spec.trim();
    if spec.contains(',') || !spec.contains('-') {
        return Ok(None);
    }
    let (first, last) = spec.split_once('-').unwrap();
    let (first, last) = (first.trim(), last.trim());
    if first.is_empty() {
        let Ok(n) = last.parse::<i64>() else { return Ok(None) };
        if n <= 0 || size == 0 {
            return Err(());
        }
        return Ok(Some((size.saturating_sub(n as u64), size - 1)));
    }
    let Ok(start) = first.parse::<i64>() else { return Ok(None) };
    let end = if last.is_empty() {
        size as i64 - 1
    } else {
        match last.parse::<i64>() {
            Ok(e) => e,
            Err(_) => return Ok(None),
        }
    };
    if start >= 0 && start as u64 >= size {
        return Err(());
    }
    if start < 0 || end < start {
        return Ok(None);
    }
    Ok(Some((start as u64, (end as u64).min(size.saturating_sub(1)))))
}

type Key = (String, u64);

struct CacheInner {
    items: HashMap<Key, Bytes>,
    order: VecDeque<Key>,
    size: usize,
    inflight: HashMap<Key, Arc<Notify>>,
}

/// Decrypted, verified pieces kept in memory, least recently used out.
pub struct ChunkCache {
    pub max_bytes: usize,
    inner: Mutex<CacheInner>,
    closed: std::sync::atomic::AtomicBool,
}

impl Default for ChunkCache {
    fn default() -> Self {
        ChunkCache::new(160 * 1024 * 1024)
    }
}

impl ChunkCache {
    pub fn new(max_bytes: usize) -> ChunkCache {
        ChunkCache {
            max_bytes,
            inner: Mutex::new(CacheInner { items: HashMap::new(), order: VecDeque::new(), size: 0, inflight: HashMap::new() }),
            closed: Default::default(),
        }
    }

    fn put(&self, key: Key, data: Bytes) {
        if data.len() > self.max_bytes {
            return;
        }
        let mut c = self.inner.lock().unwrap();
        if c.items.contains_key(&key) {
            return;
        }
        c.size += data.len();
        c.order.push_back(key.clone());
        c.items.insert(key, data);
        while c.size > self.max_bytes {
            let Some(old) = c.order.pop_front() else { break };
            if let Some(d) = c.items.remove(&old) {
                c.size -= d.len();
            }
        }
    }

    fn cached(&self, key: &Key) -> Option<Bytes> {
        let mut c = self.inner.lock().unwrap();
        let d = c.items.get(key).cloned()?;
        if let Some(pos) = c.order.iter().position(|k| k == key) {
            let k = c.order.remove(pos).unwrap();
            c.order.push_back(k);
        }
        Some(d)
    }

    pub fn len_bytes(&self) -> usize {
        self.inner.lock().unwrap().size
    }

    /// Pieces of `file_id` held in memory, and pieces being fetched (the
    /// player's piece map).
    pub fn status(&self, file_id: &str) -> (Vec<u64>, Vec<u64>) {
        let c = self.inner.lock().unwrap();
        let mut have: Vec<u64> = c.items.keys().filter(|k| k.0 == file_id).map(|k| k.1).collect();
        let mut loading: Vec<u64> = c.inflight.keys().filter(|k| k.0 == file_id && !c.items.contains_key(*k)).map(|k| k.1).collect();
        have.sort_unstable();
        loading.sort_unstable();
        (have, loading)
    }

    /// The piece, fetching it (or joining a fetch already running).
    pub async fn get<F>(&self, key: Key, fetch: F) -> Result<Bytes>
    where
        F: std::future::Future<Output = Result<Bytes>>,
    {
        if let Some(d) = self.cached(&key) {
            return Ok(d);
        }
        let waiting = {
            let c = self.inner.lock().unwrap();
            c.inflight.get(&key).cloned()
        };
        if let Some(n) = waiting {
            let notified = n.notified();
            // re-check: it may have finished between the two locks
            if let Some(d) = self.cached(&key) {
                return Ok(d);
            }
            if self.inner.lock().unwrap().inflight.contains_key(&key) {
                notified.await;
            }
            if let Some(d) = self.cached(&key) {
                return Ok(d);
            }
            // the prefetch failed; try ourselves and report our own error
        }
        let data = fetch.await?;
        self.put(key, data.clone());
        Ok(data)
    }

    pub fn prefetch<F>(self: &Arc<Self>, key: Key, fetch: F)
    where
        F: std::future::Future<Output = Result<Bytes>> + Send + 'static,
    {
        if self.closed.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        let notify = {
            let mut c = self.inner.lock().unwrap();
            if c.items.contains_key(&key) || c.inflight.contains_key(&key) {
                return;
            }
            let n = Arc::new(Notify::new());
            c.inflight.insert(key.clone(), n.clone());
            n
        };
        let me = self.clone();
        tokio::spawn(async move {
            if let Ok(d) = fetch.await {
                me.put(key.clone(), d);
            }
            me.inner.lock().unwrap().inflight.remove(&key);
            notify.notify_waiters();
        });
    }

    pub fn forget(&self, file_id: &str) {
        let mut c = self.inner.lock().unwrap();
        let gone: Vec<Key> = c.items.keys().filter(|k| k.0 == file_id).cloned().collect();
        for k in gone {
            if let Some(d) = c.items.remove(&k) {
                c.size -= d.len();
            }
        }
        c.order.retain(|k| k.0 != file_id);
    }

    pub fn close(&self) {
        self.closed.store(true, std::sync::atomic::Ordering::Relaxed);
        let mut c = self.inner.lock().unwrap();
        c.items.clear();
        c.order.clear();
        c.size = 0;
    }
}

/// Reads verified plaintext from one stored file, piece by piece.
#[derive(Clone)]
pub struct RangeReader {
    pub file_id: String,
    pub manifest: Arc<Manifest>,
    adapter: DynStorage,
    cache: Arc<ChunkCache>,
    retry: RetryPolicy,
    cipher: Option<Arc<FileCipher>>,
    /// an unchanged copy of this file on this PC: pieces are read from it
    local: Option<Arc<std::path::PathBuf>>,
    /// another of the user's PCs (or the sharer's), asked before Discord
    peer: Option<DynSource>,
    pub stats: Arc<SourceStats>,
}

/// Where a reader's pieces came from (shown next to the player).
#[derive(Default)]
pub struct SourceStats {
    pub local: std::sync::atomic::AtomicU64,
    pub direct: std::sync::atomic::AtomicU64,
    pub storage: std::sync::atomic::AtomicU64,
    pub peer_name: Mutex<String>,
}

impl SourceStats {
    pub fn to_value(&self) -> serde_json::Value {
        use std::sync::atomic::Ordering::Relaxed;
        serde_json::json!({"local": self.local.load(Relaxed), "direct": self.direct.load(Relaxed), "storage": self.storage.load(Relaxed),
                           "peer": self.peer_name.lock().unwrap().clone()})
    }
}

/// One piece from a copy on disk, checked against the manifest's SHA-256.
pub fn read_local_piece(path: &std::path::Path, chunk: &crate::manifest::ChunkEntry) -> Option<Bytes> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    f.seek(SeekFrom::Start(chunk.offset)).ok()?;
    let mut buf = vec![0u8; chunk.length as usize];
    f.read_exact(&mut buf).ok()?;
    (crate::util::sha256_hex(&buf) == chunk.sha256).then(|| Bytes::from(buf))
}

impl RangeReader {
    pub fn new(file_id: &str, manifest: Arc<Manifest>, adapter: DynStorage, cache: Arc<ChunkCache>, retry: RetryPolicy, keyring: Option<&Keyring>) -> Result<RangeReader> {
        manifest.validate()?;
        let cipher = cipher_for(&manifest, keyring)?; // fails early if the key is missing
        Ok(RangeReader { file_id: file_id.to_string(), manifest, adapter, cache, retry, cipher, local: None, peer: None, stats: Default::default() })
    }

    /// Torrent-style sources: this PC's own copy first, then another PC,
    /// then storage. Every piece is still checked against its SHA-256.
    pub fn with_sources(mut self, local: Option<std::path::PathBuf>, peer: Option<DynSource>, stats: Option<Arc<SourceStats>>) -> RangeReader {
        self.local = local.map(Arc::new);
        self.peer = peer;
        if let Some(s) = stats {
            self.stats = s;
        }
        self
    }

    pub fn has_local(&self) -> bool {
        self.local.is_some()
    }

    /// The piece map: (pieces in memory, pieces on their way).
    pub fn status(&self) -> (Vec<u64>, Vec<u64>) {
        self.cache.status(&self.file_id)
    }

    /// One piece without keeping it in the cache (library scans).
    pub async fn piece_uncached(&self, seq: u64) -> Result<Bytes> {
        if seq as usize >= self.manifest.chunks.len() {
            return Err(Error::Invalid("no such piece".into()));
        }
        self.fetcher(seq).await
    }

    pub fn size(&self) -> u64 {
        self.manifest.size_bytes
    }

    fn fetcher(&self, seq: u64) -> impl std::future::Future<Output = Result<Bytes>> + Send + 'static {
        use std::sync::atomic::Ordering::Relaxed;
        let adapter = self.adapter.clone();
        let chunk = self.manifest.chunks[seq as usize].clone();
        let cipher = self.cipher.clone();
        let retry = self.retry;
        let (local, peer, stats) = (self.local.clone(), self.peer.clone(), self.stats.clone());
        async move {
            if let Some(p) = local {
                let c = chunk.clone();
                if let Some(d) = cpu(move || read_local_piece(&p, &c)).await {
                    stats.local.fetch_add(d.len() as u64, Relaxed);
                    return Ok(d);
                }
            }
            if let Some(p) = &peer {
                if let Some(d) = p.fetch(&chunk).await {
                    stats.direct.fetch_add(d.len() as u64, Relaxed);
                    *stats.peer_name.lock().unwrap() = p.peer_name();
                    return Ok(d);
                }
            }
            let d = read_chunk(adapter.as_ref(), &chunk, cipher, retry).await?;
            stats.storage.fetch_add(d.len() as u64, Relaxed);
            Ok(d)
        }
    }

    pub async fn piece(&self, seq: u64) -> Result<Bytes> {
        if seq as usize >= self.manifest.chunks.len() {
            return Err(Error::Invalid("no such piece".into()));
        }
        self.cache.get((self.file_id.clone(), seq), self.fetcher(seq)).await
    }

    fn prefetch(&self, seq: u64) {
        if (seq as usize) < self.manifest.chunks.len() {
            self.cache.prefetch((self.file_id.clone(), seq), self.fetcher(seq));
        }
    }

    pub fn first_piece_index(&self, start: u64) -> u64 {
        start / self.manifest.chunk_size
    }

    /// Before playback: the piece at `start`, the one after it and the last
    /// piece (MP4s often keep their index at the end) in the background.
    pub fn warm(&self, start: u64) {
        let n = self.manifest.chunks.len() as u64;
        if n == 0 {
            return;
        }
        let first = self.first_piece_index(start);
        let mut seen = Vec::new();
        for s in [first, first + 1, n - 1] {
            if !seen.contains(&s) {
                seen.push(s);
                self.prefetch(s);
            }
        }
    }

    /// Bytes `start..=end` as a stream of small blocks. `first` is the
    /// already fetched piece holding `start` (so a failure happens before
    /// any header is sent).
    pub fn stream(self, start: u64, end: u64, first: Option<Bytes>) -> impl Stream<Item = std::result::Result<Bytes, std::io::Error>> + Send + 'static {
        let cs = self.manifest.chunk_size;
        let state = (self, start, first, None::<(Bytes, usize, usize)>);
        futures_util::stream::unfold(state, move |(reader, mut pos, mut first, mut cur)| async move {
            loop {
                if let Some((data, i, hi)) = cur.take() {
                    if i < hi {
                        let j = (i + YIELD_BYTES).min(hi);
                        let out = data.slice(i..j);
                        cur = Some((data, j, hi));
                        return Some((Ok(out), (reader, pos, first, cur)));
                    }
                }
                if reader.size() == 0 || pos > end {
                    return None;
                }
                let seq = pos / cs;
                let data = match first.take().filter(|_| seq == start / cs) {
                    Some(d) => d,
                    None => match reader.piece(seq).await {
                        Ok(d) => d,
                        Err(e) => return Some((Err(std::io::Error::other(e.to_string())), (reader, end + 1, None, None))),
                    },
                };
                // read ahead like a streaming torrent: in order, about 32 MB
                // (at least two pieces, at most six), fetched side by side
                let ahead = (32 * 1024 * 1024 / cs.max(1)).clamp(2, 6);
                for k in 1..=ahead {
                    reader.prefetch(seq + k);
                }
                let lo = (pos - seq * cs) as usize;
                let hi = (data.len() as u64).min(end - seq * cs + 1) as usize;
                pos = (seq + 1) * cs;
                cur = Some((data, lo, hi));
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_like_python() {
        assert_eq!(parse_range(None, 10), Ok(None));
        assert_eq!(parse_range(Some("bytes=0-4"), 10), Ok(Some((0, 4))));
        assert_eq!(parse_range(Some("bytes=5-"), 10), Ok(Some((5, 9))));
        assert_eq!(parse_range(Some("bytes=-3"), 10), Ok(Some((7, 9))));
        assert_eq!(parse_range(Some("bytes=2-100"), 10), Ok(Some((2, 9))));
        assert_eq!(parse_range(Some("bytes=10-"), 10), Err(()));
        assert_eq!(parse_range(Some("bytes=0-1,3-4"), 10), Ok(None));
        assert_eq!(parse_range(Some("bytes=5-2"), 10), Ok(None));
        assert_eq!(parse_range(Some("items=0-1"), 10), Ok(None));
    }
}
