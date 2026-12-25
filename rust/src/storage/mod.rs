//! Provider-neutral storage: bounded-size binary objects behind opaque
//! references. The engine only talks to this trait.

pub mod discord;
pub mod local;
pub mod ratelimit;
pub mod webhook;

use std::sync::Arc;

use bytes::Bytes;
use futures_util::future::BoxFuture;

use crate::error::Result;
pub use ratelimit::AdaptiveConcurrency;

#[derive(Clone, Debug)]
pub struct Caps {
    pub name: String,
    pub max_object_bytes: usize,
    pub can_list: bool,
}

pub trait Storage: Send + Sync {
    fn caps(&self) -> &Caps;
    fn put(&self, data: Bytes) -> BoxFuture<'_, Result<String>>;
    fn get<'a>(&'a self, r: &'a str) -> BoxFuture<'a, Result<Bytes>>;
    fn delete<'a>(&'a self, r: &'a str) -> BoxFuture<'a, Result<()>>;
    fn health(&self) -> BoxFuture<'_, bool>;
    fn list_refs(&self) -> BoxFuture<'_, Result<Vec<String>>> {
        let name = self.caps().name.clone();
        Box::pin(async move { Err(crate::error::Error::Storage(format!("{name} cannot list objects"))) })
    }
    /// The objects stored after `message` (a Discord message id; 0 = all of them).
    fn list_refs_since(&self, _message: u64) -> BoxFuture<'_, Result<Vec<String>>> {
        self.list_refs()
    }
    /// Fresh download links for many pieces in a few calls (Discord).
    fn prefetch<'a>(&'a self, _refs: &'a [String]) -> BoxFuture<'a, usize> {
        Box::pin(async { 0 })
    }
    /// SHA-256 of a stored object without keeping a second copy in memory.
    fn sha256_of<'a>(&'a self, r: &'a str) -> BoxFuture<'a, Result<String>> {
        Box::pin(async move { Ok(crate::util::sha256_hex(&self.get(r).await?)) })
    }
    /// How many pieces may move at once (Discord's adaptive limit).
    fn parallel(&self) -> Option<&AdaptiveConcurrency> {
        None
    }
    fn remove_stale_temp_files(&self) -> usize {
        0
    }
}

pub type DynStorage = Arc<dyn Storage>;

/// Pieces that may be in flight at once right now.
pub fn limit_of(s: &dyn Storage) -> usize {
    s.parallel().map(|p| p.limit().max(1)).unwrap_or(1)
}

pub fn workers_for(s: &dyn Storage) -> usize {
    s.parallel().map(|p| p.high).unwrap_or(1)
}
