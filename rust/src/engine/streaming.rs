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

use super::{cipher_for, read_chunk, RetryPolicy};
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
}

impl RangeReader {
    pub fn new(file_id: &str, manifest: Arc<Manifest>, adapter: DynStorage, cache: Arc<ChunkCache>, retry: RetryPolicy, keyring: Option<&Keyring>) -> Result<RangeReader> {
        manifest.validate()?;
        let cipher = cipher_for(&manifest, keyring)?; // fails early if the key is missing
        Ok(RangeReader { file_id: file_id.to_string(), manifest, adapter, cache, retry, cipher })
    }

    pub fn size(&self) -> u64 {
        self.manifest.size_bytes
    }

    fn fetcher(&self, seq: u64) -> impl std::future::Future<Output = Result<Bytes>> + Send + 'static {
        let adapter = self.adapter.clone();
        let chunk = self.manifest.chunks[seq as usize].clone();
        let cipher = self.cipher.clone();
        let retry = self.retry;
        async move { read_chunk(adapter.as_ref(), &chunk, cipher, retry).await }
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
                reader.prefetch(seq + 1);
                if cs >= 4_000_000 {
                    reader.prefetch(seq + 2); // big pieces (up to 20 MB): two ahead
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
