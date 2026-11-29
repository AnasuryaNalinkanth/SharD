//! Local filesystem storage with a simulated object cap. Objects live under
//! `root/<first two hex chars>/<ref>`; references are random 32-hex ids and
//! anything else is rejected, so a crafted reference cannot escape `root`.
//!
//! `FaultPlan` makes failures deterministic for tests (1-based call numbers).

use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use bytes::Bytes;
use futures_util::future::BoxFuture;

use super::{Caps, Storage};
use crate::error::{Error, Result};
use crate::util;

#[derive(Default, Clone, Debug)]
pub struct FaultPlan {
    pub fail_put_calls: HashSet<u64>,
    pub lost_ack_put_calls: HashSet<u64>,
    pub fail_get_calls: HashSet<u64>,
    pub corrupt_get_calls: HashSet<u64>,
    pub latency: Duration,
}

pub struct LocalStorage {
    pub root: PathBuf,
    caps: Caps,
    pub faults: Mutex<FaultPlan>,
    pub put_calls: AtomicU64,
    pub get_calls: AtomicU64,
}

impl LocalStorage {
    pub fn new(root: &Path, max_object_bytes: usize) -> Result<LocalStorage> {
        if max_object_bytes == 0 {
            return Err(Error::Invalid("max_object_bytes must be positive".into()));
        }
        fs::create_dir_all(root)?;
        let root = crate::manifest::strip_verbatim(root.canonicalize()?);
        Ok(LocalStorage {
            root,
            caps: Caps { name: "local".into(), max_object_bytes, can_list: true },
            faults: Mutex::new(FaultPlan::default()),
            put_calls: AtomicU64::new(0),
            get_calls: AtomicU64::new(0),
        })
    }

    /// Local storage under another provider name (tests stand it in for Discord).
    pub fn named(root: &Path, max_object_bytes: usize, name: &str) -> Result<LocalStorage> {
        let mut s = LocalStorage::new(root, max_object_bytes)?;
        s.caps.name = name.to_string();
        Ok(s)
    }

    pub fn with_faults(self, plan: FaultPlan) -> Self {
        *self.faults.lock().unwrap() = plan;
        self
    }

    pub fn path(&self, r: &str) -> Result<PathBuf> {
        if !util::is_id(r) {
            return Err(Error::Storage(format!("Invalid storage reference: {r:?}")));
        }
        Ok(self.root.join(&r[..2]).join(r))
    }

    pub fn exists(&self, r: &str) -> bool {
        self.path(r).map(|p| p.is_file()).unwrap_or(false)
    }

    fn put_sync(&self, data: &[u8]) -> Result<String> {
        let call = self.put_calls.fetch_add(1, Ordering::SeqCst) + 1;
        if data.len() > self.caps.max_object_bytes {
            return Err(Error::TooLarge(format!(
                "Object of {} bytes exceeds cap of {}",
                data.len(),
                self.caps.max_object_bytes
            )));
        }
        let plan = self.faults.lock().unwrap().clone();
        if !plan.latency.is_zero() {
            std::thread::sleep(plan.latency);
        }
        if plan.fail_put_calls.contains(&call) {
            return Err(Error::Transient(format!("Injected put failure on call {call}")));
        }
        let r = util::new_id();
        let path = self.path(&r)?;
        fs::create_dir_all(path.parent().unwrap())?;
        let tmp = path.with_file_name(format!("{r}.tmp"));
        let res = (|| -> std::io::Result<()> {
            let mut f = fs::File::create(&tmp)?;
            f.write_all(data)?;
            f.sync_all()?;
            drop(f);
            util::replace(&tmp, &path)
        })();
        if let Err(e) = res {
            let _ = fs::remove_file(&tmp);
            return Err(e.into());
        }
        if plan.lost_ack_put_calls.contains(&call) {
            return Err(Error::Transient(format!("Injected lost acknowledgement on put call {call}")));
        }
        Ok(r)
    }

    fn get_sync(&self, r: &str) -> Result<Bytes> {
        let call = self.get_calls.fetch_add(1, Ordering::SeqCst) + 1;
        let path = self.path(r)?;
        let plan = self.faults.lock().unwrap().clone();
        if !plan.latency.is_zero() {
            std::thread::sleep(plan.latency);
        }
        if plan.fail_get_calls.contains(&call) {
            return Err(Error::Transient(format!("Injected get failure on call {call}")));
        }
        let mut data = match fs::read(&path) {
            Ok(d) => d,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(Error::ObjectNotFound(r.into())),
            Err(e) => return Err(e.into()),
        };
        if plan.corrupt_get_calls.contains(&call) && !data.is_empty() {
            data[0] ^= 0xFF;
        }
        Ok(Bytes::from(data))
    }
}

impl Storage for LocalStorage {
    fn caps(&self) -> &Caps {
        &self.caps
    }

    fn put(&self, data: Bytes) -> BoxFuture<'_, Result<String>> {
        Box::pin(async move { util::blocking(|| self.put_sync(&data)) })
    }

    fn get<'a>(&'a self, r: &'a str) -> BoxFuture<'a, Result<Bytes>> {
        Box::pin(async move { util::blocking(|| self.get_sync(r)) })
    }

    fn delete<'a>(&'a self, r: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            match fs::remove_file(self.path(r)?) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e.into()),
            }
        })
    }

    fn health(&self) -> BoxFuture<'_, bool> {
        Box::pin(async move { self.root.is_dir() })
    }

    fn list_refs(&self) -> BoxFuture<'_, Result<Vec<String>>> {
        Box::pin(async move {
            let mut out = Vec::new();
            for bucket in fs::read_dir(&self.root)?.flatten() {
                if !bucket.path().is_dir() {
                    continue;
                }
                let bname = bucket.file_name().to_string_lossy().to_string();
                for e in fs::read_dir(bucket.path())?.flatten() {
                    let name = e.file_name().to_string_lossy().to_string();
                    if util::is_id(&name) && name[..2] == bname && e.path().is_file() {
                        out.push(name);
                    }
                }
            }
            Ok(out)
        })
    }

    fn remove_stale_temp_files(&self) -> usize {
        let mut n = 0;
        if let Ok(rd) = fs::read_dir(&self.root) {
            for b in rd.flatten() {
                if let Ok(inner) = fs::read_dir(b.path()) {
                    for e in inner.flatten() {
                        if e.file_name().to_string_lossy().ends_with(".tmp") && fs::remove_file(e.path()).is_ok() {
                            n += 1;
                        }
                    }
                }
            }
        }
        n
    }
}
