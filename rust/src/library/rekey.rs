//! Change encryption key: move the library to a new master key. Only the
//! small per-file keys are re-wrapped (pieces on Discord stay as they are);
//! *full re-encrypt* also gives every file a new content key and uploads
//! every piece again. Every step is journaled in `keys/change/` (same files
//! as the Python build), so a crash or exit resumes where it stopped:
//! prepare, rewrap, swap, primary, reencrypt (full only), backup, cleanup.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use serde_json::{json, Map, Value};

use super::backup::{CatalogBackup, ACTIVITY_KEY, MAGIC as INDEX_MAGIC, TABLE_KEYS};
use super::Library;
use crate::crypto::{unwrap_key, wrap_key, FileCipher, MasterKey};
use crate::engine::{delete_refs, read_chunk, with_retries};
use crate::error::{Error, Result};
use crate::manifest::ChunkEntry;
use crate::util;

pub const PHASES: [&str; 7] = ["prepare", "rewrap", "swap", "primary", "reencrypt", "backup", "cleanup"];

pub fn label(phase: &str) -> &'static str {
    match phase {
        "prepare" => "Getting ready",
        "rewrap" => "Locking file keys with the new key",
        "swap" => "Saving the new file keys",
        "primary" => "Switching to the new key",
        "reencrypt" => "Re-encrypting and uploading every file again",
        "backup" => "Uploading the file list backup again",
        "cleanup" => "Removing the old key",
        _ => "",
    }
}

fn norm(t: &str) -> String {
    t.chars().filter(|c| !c.is_whitespace() && *c != '-').collect::<String>().to_lowercase()
}

pub struct KeyChange {
    library: Weak<Library>,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    progress: Mutex<(u64, u64)>,
    error: Mutex<Option<String>>,
    last: Mutex<Option<Value>>,
    lock: tokio::sync::Mutex<()>,
    /// Tests: stop (as if SharD were closed) after this many manifest swaps.
    pub crash_after_swaps: Mutex<Option<usize>>,
}

impl KeyChange {
    pub fn new(library: Weak<Library>) -> KeyChange {
        KeyChange {
            library,
            task: Mutex::new(None),
            stop: Default::default(),
            progress: Mutex::new((0, 0)),
            error: Mutex::new(None),
            last: Mutex::new(None),
            lock: tokio::sync::Mutex::new(()),
            crash_after_swaps: Mutex::new(None),
        }
    }

    fn lib(&self) -> Result<Arc<Library>> {
        self.library.upgrade().ok_or(Error::Stopping)
    }

    fn dir(&self) -> Result<PathBuf> {
        let p = self.lib()?.keyring().root.join("change");
        std::fs::create_dir_all(&p)?;
        Ok(p)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir().map(|d| d.join(name)).unwrap_or_default()
    }

    pub fn journal(&self) -> Option<Map<String, Value>> {
        match util::read_json(&self.path("journal.json")) {
            Some(Value::Object(m)) => Some(m),
            _ => None,
        }
    }

    fn write(&self, name: &str, v: &Value) -> Result<()> {
        util::atomic_write(&self.path(name), serde_json::to_string(v)?.as_bytes(), true)
    }

    fn set_phase(&self, j: &mut Map<String, Value>, phase: &str) -> Result<()> {
        j.insert("phase".into(), json!(phase));
        j.insert("updated_at".into(), json!(util::now()));
        self.write("journal.json", &Value::Object(j.clone()))
    }

    pub fn running(&self) -> bool {
        self.task.lock().unwrap().as_ref().is_some_and(|t| !t.is_finished())
    }

    pub fn status(&self) -> Value {
        let Ok(lib) = self.lib() else { return json!({"available": false, "state": "unavailable"}) };
        let j = self.journal();
        let pending = self.path("pending.key").is_file();
        let err = self.error.lock().unwrap().clone();
        let state = if self.running() {
            "running"
        } else if j.is_some() {
            if err.is_some() {
                "failed"
            } else {
                "interrupted"
            }
        } else if pending {
            "pending"
        } else {
            "idle"
        };
        let phase = j.as_ref().and_then(|j| j.get("phase").and_then(|p| p.as_str()).map(|s| s.to_string()));
        let (done, total) = *self.progress.lock().unwrap();
        json!({
            "available": true, "state": state, "phase": phase, "label": label(phase.as_deref().unwrap_or("")),
            "full": j.as_ref().and_then(|j| j.get("full")).and_then(|f| f.as_bool()).unwrap_or(false),
            "done": done, "total": total, "error": err, "key_id": lib.keyring().primary().key_id,
            "new_key_id": j.as_ref().and_then(|j| j.get("new_key_id").cloned()),
            "last": self.last.lock().unwrap().clone(), "backup_connected": lib.backup().is_some(),
        })
    }

    /// Make the new key and show its recovery key. Nothing changes until `start`.
    pub fn new_key(&self) -> Result<Value> {
        if self.running() || self.journal().is_some() {
            return Err(Error::User("A key change is already under way".into()));
        }
        let key = MasterKey::generate();
        util::atomic_write(&self.path("pending.key"), key.raw(), true)?;
        Ok(json!({"recovery_key": key.recovery_key(), "key_id": key.key_id}))
    }

    pub fn discard(&self) -> Result<()> {
        if self.journal().is_some() {
            return Err(Error::User("The key change has started and can only be finished".into()));
        }
        let _ = std::fs::remove_file(self.path("pending.key"));
        Ok(())
    }

    fn pending_key(&self) -> Result<MasterKey> {
        std::fs::read(self.path("pending.key")).ok().and_then(|r| MasterKey::new(&r).ok()).ok_or_else(|| Error::User("Make a new key first".into()))
    }

    /// `confirm` is the last 4 characters of the new recovery key.
    pub async fn start(&self, confirm: &str, full: bool) -> Result<Value> {
        let _g = self.lock.lock().await;
        if self.running() {
            return Err(Error::User("A key change is already under way".into()));
        }
        if self.journal().is_some() {
            return Err(Error::User("Finish the key change that was interrupted first".into()));
        }
        let key = self.pending_key()?;
        let rk = norm(&key.recovery_key());
        if norm(confirm).len() != 4 || rk[rk.len() - 4..] != norm(confirm) {
            return Err(Error::User(
                "Those aren't the last 4 characters of the new recovery key. Check what you saved and type them again.".into(),
            ));
        }
        let lib = self.lib()?;
        let old: Vec<String> = lib.keyring().all().iter().filter(|k| k.key_id != key.key_id).map(|k| k.key_id.clone()).collect();
        let new_id = key.key_id.clone();
        lib.keyring().add(key)?;
        self.write(
            "journal.json",
            &json!({"new_key_id": new_id, "old_key_ids": old, "full": full, "started_at": util::now(), "phase": "prepare"}),
        )?;
        let _ = std::fs::remove_file(self.path("pending.key"));
        lib.record(
            "key_change_started",
            &format!("Started changing your encryption key{}", if full { " with a full re-encrypt" } else { "" }),
            json!({"full": full}),
        );
        self.launch();
        Ok(self.status())
    }

    pub async fn resume(&self) -> Result<Value> {
        let _g = self.lock.lock().await;
        if self.running() {
            return Ok(self.status());
        }
        if self.journal().is_none() {
            return Err(Error::User("There is no key change to continue".into()));
        }
        self.launch();
        Ok(self.status())
    }

    pub async fn resume_if_needed(&self) -> bool {
        self.journal().is_some() && self.resume().await.is_ok()
    }

    pub async fn stop(&self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        let t = self.task.lock().unwrap().take();
        if let Some(t) = t {
            let _ = tokio::time::timeout(Duration::from_secs(10), t).await;
        }
    }

    pub async fn wait(&self, timeout: Duration) -> bool {
        let end = std::time::Instant::now() + timeout;
        while self.running() && std::time::Instant::now() < end {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        !self.running()
    }

    fn launch(&self) {
        self.stop.store(false, std::sync::atomic::Ordering::SeqCst);
        *self.error.lock().unwrap() = None;
        let weak = self.library.clone();
        let h = tokio::spawn(async move {
            let Some(lib) = weak.upgrade() else { return };
            let kc = lib.key_change.clone();
            drop(lib);
            kc.run().await;
        });
        *self.task.lock().unwrap() = Some(h);
    }

    fn check(&self) -> Result<()> {
        if self.stop.load(std::sync::atomic::Ordering::SeqCst) {
            Err(Error::Stopping)
        } else {
            Ok(())
        }
    }

    async fn run(&self) {
        let Ok(lib) = self.lib() else { return };
        let paused = lib.transfers.pause(Duration::from_secs(30)).await;
        let r: Result<()> = async {
            if !paused {
                return Err(Error::User("A transfer didn't stop in time. Wait for it to finish, then press Try again.".into()));
            }
            let mut j = self.journal().ok_or_else(|| Error::User("There is no key change to continue".into()))?;
            let new = lib.keyring().get(Some(util::as_str(j.get("new_key_id"))))?;
            let start = PHASES.iter().position(|p| *p == util::as_str(j.get("phase"))).unwrap_or(0);
            let full = j.get("full").and_then(|f| f.as_bool()).unwrap_or(false);
            for phase in &PHASES[start..] {
                self.check()?;
                if *phase == "reencrypt" && !full {
                    continue;
                }
                self.set_phase(&mut j, phase)?;
                match *phase {
                    "prepare" => *self.progress.lock().unwrap() = (0, 0),
                    "rewrap" => self.do_rewrap(&lib, &mut j, &new)?,
                    "swap" => self.do_swap(&lib, &new)?,
                    "primary" => self.do_primary(&lib, &mut j, &new)?,
                    "reencrypt" => self.do_reencrypt(&lib, &new).await?,
                    "backup" => self.do_backup(&lib, &j, &new).await?,
                    _ => self.do_cleanup(&lib, &j, &new)?,
                }
            }
            let _ = std::fs::remove_file(self.path("journal.json"));
            *self.last.lock().unwrap() = Some(json!({"finished_at": util::now(), "key_id": new.key_id, "full": full}));
            lib.record(
                "key_changed",
                &format!(
                    "Changed your encryption key{}. The old recovery key no longer works.",
                    if full { " and re-encrypted every file" } else { "" }
                ),
                json!({"key_id": new.key_id, "full": full}),
            );
            Ok(())
        }
        .await;
        match r {
            Ok(()) => {}
            Err(Error::Stopping) => crate::log_info!("Key change paused; it continues next time SharD opens"),
            Err(e) => {
                crate::log_warn!("Key change stopped: {e}");
                *self.error.lock().unwrap() = Some(e.to_string());
            }
        }
        lib.transfers.resume();
    }

    fn unwrap(&self, lib: &Library, fid: &str, key_ref: Option<&str>, wrapped: &str) -> Result<Vec<u8>> {
        let master = lib.keyring().get(key_ref)?;
        unwrap_key(&master, fid, wrapped).map_err(|_| Error::ChunkCorrupt(format!("The key of file {fid} couldn't be opened")))
    }

    fn do_rewrap(&self, lib: &Library, j: &mut Map<String, Value>, new: &MasterKey) -> Result<()> {
        let mut out = match util::read_json(&self.path("rewrapped.json")) {
            Some(Value::Object(m)) => m,
            _ => Map::new(),
        };
        let items: Vec<_> = lib.store().select(&crate::manifest::FileFilter { encrypted: true, ..Default::default() }).into_iter().filter(|(_, s)| s.manifest.encrypted() && s.manifest.key_ref.as_deref() != Some(&new.key_ref())).collect();
        *self.progress.lock().unwrap() = (0, items.len() as u64);
        let mut skipped = Vec::new();
        for (fid, s) in items {
            self.check()?;
            let m = &s.manifest;
            if out.get(&fid).and_then(|p| p.get("old_wrapped")).and_then(|w| w.as_str()) == m.wrapped_key.as_deref() {
                self.progress.lock().unwrap().0 += 1;
                continue;
            }
            match self.unwrap(lib, &fid, m.key_ref.as_deref(), m.wrapped_key.as_deref().unwrap_or("")) {
                Ok(dek) => {
                    out.insert(fid.clone(), json!({"old_ref": m.key_ref, "old_wrapped": m.wrapped_key, "new_wrapped": wrap_key(new, &fid, &dek)}));
                    self.progress.lock().unwrap().0 += 1;
                }
                Err(e) => {
                    crate::log_warn!("Key change skips {fid}: {e}");
                    skipped.push(fid);
                }
            }
        }
        self.write("rewrapped.json", &Value::Object(out))?;
        // verify what was written before anything uses it
        if let Some(Value::Object(check)) = util::read_json(&self.path("rewrapped.json")) {
            for (fid, rec) in check {
                let a = self.unwrap(lib, &fid, Some(&new.key_ref()), util::as_str(rec.get("new_wrapped")))?;
                let b = self.unwrap(lib, &fid, rec.get("old_ref").and_then(|r| r.as_str()), util::as_str(rec.get("old_wrapped")))?;
                if a != b {
                    return Err(Error::User("A new file key didn't match the old one; nothing was changed".into()));
                }
            }
        }
        j.insert("skipped".into(), json!(skipped));
        self.write("journal.json", &Value::Object(j.clone()))
    }

    fn do_swap(&self, lib: &Library, new: &MasterKey) -> Result<()> {
        let recs = match util::read_json(&self.path("rewrapped.json")) {
            Some(Value::Object(m)) => m,
            _ => Map::new(),
        };
        *self.progress.lock().unwrap() = (0, recs.len() as u64);
        let mut swapped = 0;
        for (fid, rec) in recs {
            self.check()?;
            if self.crash_after_swaps.lock().unwrap().is_some_and(|n| swapped >= n) {
                *self.crash_after_swaps.lock().unwrap() = None;
                return Err(Error::Stopping);
            }
            swapped += 1;
            let _g = lib.meta_lock.lock();
            if let Ok(cur) = lib.store().load(&fid) {
                if cur.key_ref.as_deref() != Some(&new.key_ref()) && cur.wrapped_key.as_deref() == rec.get("old_wrapped").and_then(|w| w.as_str()) {
                    let mut m = (*cur).clone();
                    m.key_ref = Some(new.key_ref());
                    m.wrapped_key = Some(util::as_str(rec.get("new_wrapped")).to_string());
                    lib.store().save_keep_time(&fid, &m)?;
                }
            }
            self.progress.lock().unwrap().0 += 1;
        }
        Ok(())
    }

    fn do_primary(&self, lib: &Library, j: &mut Map<String, Value>, new: &MasterKey) -> Result<()> {
        lib.keyring().set_primary(&new.key_id)?;
        let skipped: HashSet<String> = j.get("skipped").and_then(|s| s.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
        for _ in 0..3 {
            let left = lib.store().select(&crate::manifest::FileFilter { encrypted: true, ..Default::default() }).into_iter().any(|(fid, s)| s.manifest.encrypted() && s.manifest.key_ref.as_deref() != Some(&new.key_ref()) && !skipped.contains(&fid));
            if !left {
                break;
            }
            self.do_rewrap(lib, j, new)?;
            self.do_swap(lib, new)?;
        }
        lib.transfers.rewrap_keys(|fid, r, wrapped| {
            if r == Some(&new.key_ref()) {
                return (r.map(String::from), wrapped.to_string());
            }
            match self.unwrap(lib, fid, r, wrapped) {
                Ok(dek) => (Some(new.key_ref()), wrap_key(new, fid, &dek)),
                Err(_) => (r.map(String::from), wrapped.to_string()),
            }
        });
        Ok(())
    }

    async fn do_reencrypt(&self, lib: &Library, new: &MasterKey) -> Result<()> {
        let mut state = match util::read_json(&self.path("reencrypt.json")) {
            Some(Value::Object(m)) => m,
            _ => {
                let mut m = Map::new();
                m.insert("done".into(), json!([]));
                m.insert("current".into(), Value::Null);
                m
            }
        };
        let done: HashSet<String> = state.get("done").and_then(|d| d.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
        let items: Vec<_> = lib.store().select(&crate::manifest::FileFilter { encrypted: true, ..Default::default() }).into_iter().filter(|(_, s)| s.manifest.encrypted() && !s.manifest.chunks.is_empty()).collect();
        let done_n: u64 = items.iter().filter(|(f, _)| done.contains(f)).map(|(_, s)| s.manifest.chunks.len() as u64).sum();
        let total: u64 = items.iter().map(|(_, s)| s.manifest.chunks.len() as u64).sum();
        *self.progress.lock().unwrap() = (done_n, total);
        for (fid, s) in &items {
            if done.contains(fid) {
                continue;
            }
            self.check()?;
            self.reencrypt_file(lib, fid, &s.manifest, new, &mut state).await?;
            if let Some(Value::Array(d)) = state.get_mut("done") {
                d.push(json!(fid));
            }
            state.insert("current".into(), Value::Null);
            self.write("reencrypt.json", &Value::Object(state.clone()))?;
        }
        let _ = std::fs::remove_file(self.path("reencrypt.json"));
        let n = items.len();
        lib.record(
            "files_reencrypted",
            &format!("Re-encrypted {n} file{} with new content keys", if n != 1 { "s" } else { "" }),
            json!({"files": n}),
        );
        Ok(())
    }

    async fn reencrypt_file(&self, lib: &Library, fid: &str, m: &crate::manifest::Manifest, new: &MasterKey, state: &mut Map<String, Value>) -> Result<()> {
        let adapter = lib.engine.adapter_for(m)?;
        let old_cipher = Arc::new(FileCipher::new(&self.unwrap(lib, fid, m.key_ref.as_deref(), m.wrapped_key.as_deref().unwrap_or(""))?, fid));
        let first = m.chunks[0].storage_ref.clone();
        let cur_ok = state.get("current").and_then(|c| c.as_object()).is_some_and(|c| util::as_str(c.get("file_id")) == fid && util::as_str(c.get("old_first")) == first);
        if !cur_ok {
            let dek = util::random_bytes::<32>();
            state.insert("current".into(), json!({"file_id": fid, "wrapped": wrap_key(new, fid, &dek), "entries": [], "old_first": first}));
            self.write("reencrypt.json", &Value::Object(state.clone()))?;
        }
        let wrapped = util::as_str(state["current"].get("wrapped")).to_string();
        let cipher = FileCipher::new(&self.unwrap(lib, fid, Some(&new.key_ref()), &wrapped)?, fid);
        let mut entries: Vec<ChunkEntry> = serde_json::from_value(state["current"]["entries"].clone()).unwrap_or_default();
        for c in m.chunks.iter().skip(entries.len()) {
            self.check()?;
            let data = read_chunk(adapter.as_ref(), c, Some(old_cipher.clone()), lib.engine.retry).await?;
            let blob = bytes::Bytes::from(cipher.encrypt(c.sequence, &data));
            let r = with_retries(lib.engine.retry, || adapter.put(blob.clone())).await?;
            let back = with_retries(lib.engine.retry, || adapter.sha256_of(&r)).await?;
            if back != util::sha256_hex(&blob) {
                return Err(Error::ChunkCorrupt(format!("A new piece of {} failed its read-back check", m.original_filename)));
            }
            entries.push(ChunkEntry { storage_ref: r, ..c.clone() });
            state.get_mut("current").unwrap()["entries"] = serde_json::to_value(&entries)?;
            self.write("reencrypt.json", &Value::Object(state.clone()))?;
            self.progress.lock().unwrap().0 += 1;
        }
        {
            let _g = lib.meta_lock.lock();
            let mut latest = (*lib.store().load(fid)?).clone();
            latest.chunks = entries;
            latest.key_ref = Some(new.key_ref());
            latest.wrapped_key = Some(wrapped);
            lib.store().save_keep_time(fid, &latest)?;
        }
        lib.chunk_cache.forget(fid);
        let refs: Vec<String> = m.chunks.iter().map(|c| c.storage_ref.clone()).collect();
        delete_refs(adapter.as_ref(), &refs).await; // old pieces, after the new manifest is saved
        Ok(())
    }

    async fn do_backup(&self, lib: &Library, j: &Map<String, Value>, new: &MasterKey) -> Result<()> {
        lib.activity.reseal(new);
        let Some(backup) = lib.backup() else { return Ok(()) };
        let targets: Vec<String> = lib.store().items().into_iter().filter(|(_, s)| CatalogBackup::needs_backup(&s.manifest)).map(|(f, _)| f).collect();
        *self.progress.lock().unwrap() = (0, (targets.len() + TABLE_KEYS.len() + 1) as u64);
        let mut failures = 0;
        for fid in &targets {
            self.check()?;
            if let Err(e) = backup.backup(fid).await {
                crate::log_warn!("Key change: backup of {fid} failed: {e}");
                failures += 1;
            }
            self.progress.lock().unwrap().0 += 1;
        }
        for (key, _) in TABLE_KEYS {
            self.check()?;
            if let Err(e) = backup.backup_table(key).await {
                crate::log_warn!("Key change: backup of {key} failed: {e}");
                failures += 1;
            }
            self.progress.lock().unwrap().0 += 1;
        }
        if failures > 0 {
            return Err(Error::User(format!(
                "{failures} part{} of the file list backup couldn't be uploaded to Discord. Your old key is kept until it works. Check your connection, then press Try again.",
                if failures != 1 { "s" } else { "" }
            )));
        }
        let old: HashSet<String> = j.get("old_key_ids").and_then(|a| a.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
        self.delete_old_index_entries(&backup, &old).await?;
        self.progress.lock().unwrap().0 += 1;
        Ok(())
    }

    /// Entries still sealed with an old key would let the old recovery key read the list.
    async fn delete_old_index_entries(&self, backup: &CatalogBackup, old: &HashSet<String>) -> Result<()> {
        let adapter = &backup.adapter;
        if !adapter.caps().can_list {
            return Ok(());
        }
        let keep: HashSet<String> = backup.load_refs().values().filter_map(|v| v.as_str().map(String::from)).collect();
        for r in adapter.list_refs().await? {
            if keep.contains(&r) {
                continue;
            }
            let blob = adapter.get(&r).await?;
            if !blob.starts_with(INDEX_MAGIC) || blob.len() < INDEX_MAGIC.len() + 16 {
                continue;
            }
            let kid = String::from_utf8_lossy(&blob[INDEX_MAGIC.len()..INDEX_MAGIC.len() + 16]).to_string();
            if old.contains(&kid) {
                adapter
                    .delete(&r)
                    .await
                    .map_err(|e| Error::User(format!("An old file list entry couldn't be deleted from Discord ({e}). Press Try again.")))?;
            }
        }
        Ok(())
    }

    fn do_cleanup(&self, lib: &Library, j: &Map<String, Value>, new: &MasterKey) -> Result<()> {
        let mut still: HashSet<String> = lib.store().select(&crate::manifest::FileFilter { encrypted: true, ..Default::default() }).into_iter().filter(|(_, s)| s.manifest.encrypted()).filter_map(|(_, s)| s.manifest.key_ref.clone()).collect();
        still.extend(lib.transfers.key_refs());
        lib.activity.reseal(new); // entries added during the change
        if let Some(b) = lib.backup() {
            b.mark_dirty(ACTIVITY_KEY);
        }
        for kid in j.get("old_key_ids").and_then(|a| a.as_array()).cloned().unwrap_or_default() {
            let kid = util::as_str(Some(&kid)).to_string();
            if still.contains(&format!("master:{kid}")) || kid == new.key_id {
                continue; // a file the change couldn't open (key missing): keep its key
            }
            lib.keyring().remove(&kid)?;
        }
        let _ = std::fs::remove_file(self.path("rewrapped.json"));
        Ok(())
    }
}
