//! Durable transfer jobs: uploads and downloads that survive a closed app.
//! Each job is a JSON file under `<user>/transfers/` (the Python layout),
//! rewritten after every stored piece, so a crash or a dropped connection
//! continues from the next piece:
//!
//! - Upload: the received bytes stay as `<job>.src` until the file is stored;
//!   the JSON lists pieces already stored plus the file's wrapped key.
//! - Download: the partial file `<job>.part` is its own checkpoint.
//! - Zip: each file is rebuilt into `<job>.item`, then added to `<job>.part`.
//!
//! Transient errors are retried per piece by the engine, then for the whole
//! job here with growing waits, before a job is marked failed.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::Notify;

use super::Library;
use crate::crypto::FileCipher;
use crate::engine::chunking::{split_file, SplitOpts};
use crate::engine::reconstruction::{move_into_place, restore_resumable};
use crate::engine::{delete_refs, DynSource};
use crate::error::{Error, Result};
use crate::guard::{self, Scanner, Verdict};
use crate::manifest::{expected_chunk_count, ChunkEntry, SharedBy};
use crate::media::strip;
use crate::util;

pub const ACTIVE: [&str; 3] = ["queued", "running", "retrying"];
pub const FINISHED: [&str; 2] = ["done", "cancelled"];
const RATE_WINDOW: f64 = 20.0;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ZipItem {
    pub file_id: String,
    pub arc: String,
}

/// Field order and names match the Python `Job` dataclass.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Job {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub size: u64,
    pub file_id: String,
    #[serde(default = "queued")]
    pub state: String,
    #[serde(default)]
    pub done_bytes: u64,
    #[serde(default)]
    pub done_chunks: u64,
    #[serde(default)]
    pub total_chunks: u64,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub attempt: u32,
    #[serde(default)]
    pub retry_at: Option<f64>,
    #[serde(default)]
    pub cancelling: bool,
    #[serde(default = "util::now")]
    pub created_at: f64,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub chunk_size: u64,
    #[serde(default)]
    pub key_ref: Option<String>,
    #[serde(default)]
    pub wrapped_key: Option<String>,
    #[serde(default)]
    pub entries: Vec<ChunkEntry>,
    #[serde(default)]
    pub folder_id: String,
    #[serde(default)]
    pub origin: String,
    #[serde(default)]
    pub shared_by: Option<SharedBy>,
    #[serde(default)]
    pub dest: String,
    #[serde(default)]
    pub items: Vec<ZipItem>,
    #[serde(default)]
    pub direct_bytes: u64,
    #[serde(default)]
    pub direct_from: String,
    /// What removing metadata did ("clean", "removed", "partly", "kept",
    /// "off"); empty until it was tried.
    #[serde(default)]
    pub metadata: String,
    /// The date the file itself gave, read before that.
    #[serde(default)]
    pub taken_at: Option<f64>,
    /// the person wants it although the antivirus flagged it
    #[serde(default)]
    pub keep_anyway: bool,
}

fn queued() -> String {
    "queued".into()
}

impl Job {
    fn blank(id: String, kind: &str, name: String, size: u64, file_id: String) -> Job {
        Job {
            id,
            kind: kind.into(),
            name,
            size,
            file_id,
            state: queued(),
            done_bytes: 0,
            done_chunks: 0,
            total_chunks: 0,
            error: None,
            attempt: 0,
            retry_at: None,
            cancelling: false,
            created_at: util::now(),
            provider: String::new(),
            chunk_size: 0,
            key_ref: None,
            wrapped_key: None,
            entries: vec![],
            folder_id: String::new(),
            origin: String::new(),
            shared_by: None,
            dest: String::new(),
            items: vec![],
            direct_bytes: 0,
            direct_from: String::new(),
            metadata: String::new(),
            taken_at: None,
            keep_anyway: false,
        }
    }

    pub fn public(&self) -> Value {
        json!({
            "id": self.id, "kind": self.kind, "name": self.name, "size": self.size, "file_id": self.file_id,
            "state": self.state, "done_bytes": self.done_bytes, "done_chunks": self.done_chunks,
            "total_chunks": self.total_chunks, "error": self.error, "attempt": self.attempt, "retry_at": self.retry_at,
            "cancelling": self.cancelling, "created_at": self.created_at,
            "dest": if self.dest.is_empty() { Value::Null } else { json!(self.dest) },
            "direct_bytes": self.direct_bytes, "direct_from": self.direct_from, "metadata": self.metadata,
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct TransferRetry {
    pub attempts: u32,
    pub base_delay: f64,
    pub max_delay: f64,
}

impl Default for TransferRetry {
    fn default() -> Self {
        TransferRetry { attempts: 8, base_delay: 5.0, max_delay: 60.0 }
    }
}

impl TransferRetry {
    pub fn delay_for(&self, attempt: u32) -> f64 {
        (self.base_delay * 2f64.powi(attempt as i32 - 1)).min(self.max_delay)
    }
}

#[derive(Default)]
struct State {
    jobs: HashMap<String, Job>,
    queue: VecDeque<String>,
    cancel: HashSet<String>,
    current: Option<String>,
    stop: bool,
    closed: bool,
    rates: HashMap<String, VecDeque<(Instant, u64)>>,
}

pub struct TransferManager {
    library: Weak<Library>,
    pub root: PathBuf,
    pub retry: Mutex<TransferRetry>,
    /// how downloads made by other people are checked (tests put their own here)
    pub scanner: Mutex<Scanner>,
    state: Mutex<State>,
    kick: Notify,
    worker: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl TransferManager {
    pub fn new(library: Weak<Library>, root: &Path) -> TransferManager {
        let _ = fs::create_dir_all(root);
        let tm = TransferManager {
            library,
            root: root.to_path_buf(),
            retry: Mutex::new(TransferRetry::default()),
            scanner: Mutex::new(guard::scan),
            state: Mutex::new(State { closed: true, ..Default::default() }),
            kick: Notify::new(),
            worker: Mutex::new(None),
        };
        tm.load();
        tm
    }

    fn lib(&self) -> Result<Arc<Library>> {
        self.library.upgrade().ok_or(Error::Stopping)
    }

    fn json_path(&self, id: &str) -> PathBuf {
        self.root.join(format!("{id}.json"))
    }
    pub fn src_path(&self, id: &str) -> PathBuf {
        self.root.join(format!("{id}.src"))
    }
    fn part_path(&self, id: &str) -> PathBuf {
        self.root.join(format!("{id}.part"))
    }
    fn item_path(&self, id: &str) -> PathBuf {
        self.root.join(format!("{id}.item"))
    }

    fn save(&self, job: &Job) {
        let tmp = self.root.join(format!("{}.json.tmp", job.id));
        let ok = fs::write(&tmp, serde_json::to_vec(job).unwrap()).and_then(|_| util::replace(&tmp, &self.json_path(&job.id)));
        if let Err(e) = ok {
            crate::log_warn!("Could not save transfer {}: {e}", job.id);
        }
    }

    fn forget_files(&self, id: &str) {
        for p in [self.json_path(id), self.src_path(id), self.part_path(id), self.item_path(id)] {
            let _ = fs::remove_file(p);
        }
    }

    fn load(&self) {
        let mut jobs = Vec::new();
        let Ok(rd) = fs::read_dir(&self.root) else { return };
        let entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        for p in &entries {
            let name = p.file_name().unwrap_or_default().to_string_lossy().to_string();
            if name.ends_with(".tmp") {
                let _ = fs::remove_file(p);
                continue;
            }
            if !name.ends_with(".json") {
                continue;
            }
            let job: Job = match fs::read(p).ok().and_then(|b| serde_json::from_slice(&b).ok()) {
                Some(j) => j,
                None => {
                    crate::log_warn!("Skipping unreadable transfer {name}");
                    continue;
                }
            };
            jobs.push(job);
        }
        for job in &mut jobs {
            job.cancelling = false;
            if job.state == "running" || job.state == "retrying" {
                job.state = "queued".into();
                job.retry_at = None;
            }
            if job.kind == "upload" && !self.src_path(&job.id).exists() && job.state != "failed" {
                job.state = "failed".into();
                job.error = Some("The local copy of this upload is gone. Upload the file again.".into());
            }
        }
        let known: HashSet<String> = jobs.iter().map(|j| j.id.clone()).collect();
        for p in &entries {
            let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
            let stem = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            if ["src", "part", "recv", "item"].contains(&ext) && !known.contains(&stem) {
                let _ = fs::remove_file(p);
            }
        }
        jobs.sort_by(|a, b| a.created_at.partial_cmp(&b.created_at).unwrap_or(std::cmp::Ordering::Equal));
        let mut st = self.state.lock().unwrap();
        for job in jobs {
            if job.state == "queued" {
                st.queue.push_back(job.id.clone());
            }
            st.jobs.insert(job.id.clone(), job);
        }
    }

    // --- public -----------------------------------------------------------------

    fn sample(&self, st: &mut State, id: &str, done: u64) {
        let now = Instant::now();
        let q = st.rates.entry(id.to_string()).or_default();
        q.push_back((now, done));
        while q.len() > 2 && now.duration_since(q[1].0).as_secs_f64() > RATE_WINDOW {
            q.pop_front();
        }
    }

    fn public_of(&self, st: &State, job: &Job) -> Value {
        let mut out = job.public();
        let (mut speed, mut eta) = (Value::Null, Value::Null);
        if let Some(q) = st.rates.get(&job.id) {
            if job.state == "running" && q.len() >= 2 {
                let ((t0, b0), (t1, b1)) = (q[0], q[q.len() - 1]);
                let now = Instant::now();
                if b1 > b0 && now > t0 {
                    let s = (b1 - b0) as f64 / now.duration_since(t0).as_secs_f64().max(t1.duration_since(t0).as_secs_f64());
                    speed = json!(s);
                    if s > 0.0 {
                        eta = json!(((job.size.saturating_sub(job.done_bytes)) as f64 / s).max(0.0));
                    }
                }
            }
        }
        out["speed"] = speed;
        out["eta"] = eta;
        out
    }

    pub fn list(&self) -> Vec<Value> {
        let st = self.state.lock().unwrap();
        let mut jobs: Vec<&Job> = st.jobs.values().collect();
        jobs.sort_by(|a, b| b.created_at.partial_cmp(&a.created_at).unwrap_or(std::cmp::Ordering::Equal));
        jobs.into_iter().map(|j| self.public_of(&st, j)).collect()
    }

    pub fn get(&self, id: &str) -> Result<Value> {
        let st = self.state.lock().unwrap();
        let job = st.jobs.get(id).ok_or_else(|| Error::NotFound(format!("Transfer {id}")))?;
        Ok(self.public_of(&st, job))
    }

    /// Names (folded) of uploads on their way into a folder.
    pub fn pending_names(&self, folder_id: &str) -> HashSet<String> {
        let st = self.state.lock().unwrap();
        st.jobs.values().filter(|j| j.kind == "upload" && j.state != "done" && j.folder_id == folder_id).map(|j| util::fold(&j.name)).collect()
    }

    pub fn job(&self, id: &str) -> Option<Job> {
        self.state.lock().unwrap().jobs.get(id).cloned()
    }

    /// Where the API writes received bytes (renamed to `.src` when queued).
    pub fn new_upload_path(&self) -> (String, PathBuf) {
        let id = util::new_id();
        let p = self.root.join(format!("{id}.recv"));
        (id, p)
    }

    pub fn upload(&self, job_id: &str, received: &Path, name: &str, size: u64, folder_id: &str, origin: &str) -> Result<Value> {
        self.upload_from(job_id, received, name, size, folder_id, origin, None)
    }

    /// `upload` of a file that came from someone else.
    #[allow(clippy::too_many_arguments)]
    pub fn upload_from(&self, job_id: &str, received: &Path, name: &str, size: u64, folder_id: &str, origin: &str, shared_by: Option<SharedBy>) -> Result<Value> {
        let lib = self.lib()?;
        let engine = &lib.engine;
        let file_id = util::new_id();
        let mut job = Job::blank(job_id.to_string(), "upload", name.to_string(), size, file_id.clone());
        job.provider = engine.adapter().caps().name.clone();
        job.chunk_size = engine.chunk_size;
        job.total_chunks = expected_chunk_count(size, engine.chunk_size);
        job.folder_id = folder_id.to_string();
        job.origin = origin.to_string();
        job.shared_by = shared_by;
        if engine.encrypt {
            let master = lib.keyring().primary();
            let (_, wrapped) = FileCipher::create(&master, &file_id);
            job.wrapped_key = Some(wrapped);
            job.key_ref = Some(master.key_ref());
        }
        util::replace(received, &self.src_path(job_id))?;
        Ok(self.enqueue(job))
    }

    pub fn download(&self, file_id: &str, dest: &Path) -> Result<Value> {
        let lib = self.lib()?;
        let m = lib.store().load(file_id)?;
        let mut job = Job::blank(util::new_id(), "download", m.original_filename.clone(), m.size_bytes, file_id.to_string());
        job.total_chunks = m.chunks.len() as u64;
        job.dest = dest.to_string_lossy().to_string();
        Ok(self.enqueue(job))
    }

    pub fn zip(&self, items: &[(String, String)], dest: &Path, name: &str) -> Result<Value> {
        let lib = self.lib()?;
        let mut size = 0;
        let mut chunks = 0;
        for (fid, _) in items {
            let m = lib.store().load(fid)?;
            size += m.size_bytes;
            chunks += m.chunks.len() as u64;
        }
        let mut job = Job::blank(util::new_id(), "zip", name.to_string(), size, String::new());
        job.total_chunks = chunks;
        job.dest = dest.to_string_lossy().to_string();
        job.items = items.iter().map(|(f, a)| ZipItem { file_id: f.clone(), arc: a.clone() }).collect();
        Ok(self.enqueue(job))
    }

    fn enqueue(&self, job: Job) -> Value {
        self.save(&job);
        let out = job.public();
        let closed = {
            let mut st = self.state.lock().unwrap();
            st.queue.push_back(job.id.clone());
            st.jobs.insert(job.id.clone(), job);
            st.closed
        };
        self.kick.notify_waiters();
        self.kick.notify_one();
        if !closed {
            self.start();
        }
        out
    }

    pub async fn cancel(&self, id: &str) -> Result<Value> {
        let job = {
            let mut st = self.state.lock().unwrap();
            let job = st.jobs.get(id).cloned().ok_or_else(|| Error::NotFound(format!("Transfer {id}")))?;
            if FINISHED.contains(&job.state.as_str()) {
                return Ok(job.public());
            }
            if st.current.as_deref() == Some(id) {
                st.cancel.insert(id.to_string());
                let j = st.jobs.get_mut(id).unwrap();
                j.cancelling = true;
                let out = j.public();
                drop(st);
                self.kick.notify_waiters();
                return Ok(out);
            }
            st.queue.retain(|q| q != id);
            job
        };
        self.discard(&job).await;
        Ok(self.job(id).map(|j| j.public()).unwrap_or(Value::Null))
    }

    /// Try a failed job again, or keep a download the antivirus flagged.
    pub fn retry_job(&self, id: &str) -> Result<Value> {
        let out = {
            let mut st = self.state.lock().unwrap();
            let job = st.jobs.get_mut(id).ok_or_else(|| Error::NotFound(format!("Transfer {id}")))?;
            if job.state != "failed" && job.state != "held" {
                return Ok(job.public());
            }
            job.keep_anyway |= job.state == "held";
            if job.kind == "upload" && !self.src_path(id).exists() {
                return Err(Error::Storage("The local copy of this upload is gone. Upload the file again.".into()));
            }
            job.state = "queued".into();
            job.error = None;
            job.attempt = 0;
            job.retry_at = None;
            let j = job.clone();
            self.save(&j);
            st.queue.push_back(id.to_string());
            j.public()
        };
        self.kick.notify_one();
        if !self.state.lock().unwrap().closed {
            self.start();
        }
        Ok(out)
    }

    pub fn clear_finished(&self) {
        let mut st = self.state.lock().unwrap();
        st.jobs.retain(|_, j| !FINISHED.contains(&j.state.as_str()));
    }

    pub fn start(&self) {
        {
            let mut st = self.state.lock().unwrap();
            st.stop = false;
            st.closed = false;
        }
        let mut w = self.worker.lock().unwrap();
        if w.as_ref().is_some_and(|h| !h.is_finished()) {
            self.kick.notify_one();
            return;
        }
        let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
        let lib = self.library.clone();
        *w = Some(rt.spawn(async move {
            if let Some(l) = lib.upgrade() {
                let tm = l.transfers.clone();
                drop(l);
                tm.run_loop().await;
            }
        }));
    }

    /// Ask the worker to stop after its current piece (no waiting).
    pub fn stop_now(&self) {
        {
            let mut st = self.state.lock().unwrap();
            st.stop = true;
            st.closed = true;
        }
        self.kick.notify_waiters();
        self.kick.notify_one();
    }

    /// Stop after the current piece; unfinished jobs resume on next open.
    pub async fn close(&self, timeout: Option<Duration>) {
        {
            let mut st = self.state.lock().unwrap();
            st.stop = true;
            st.closed = true;
        }
        self.kick.notify_waiters();
        self.kick.notify_one();
        let h = self.worker.lock().unwrap().take();
        if let (Some(h), Some(t)) = (h, timeout) {
            let _ = tokio::time::timeout(t, h).await;
        }
    }

    /// Stop the worker after its current piece (jobs stay queued).
    pub async fn pause(&self, timeout: Duration) -> bool {
        self.close(Some(timeout)).await;
        self.state.lock().unwrap().current.is_none()
    }

    pub fn resume(&self) {
        self.start();
    }

    /// After a key change: move unfinished uploads' file keys to the new key.
    pub fn rewrap_keys(&self, f: impl Fn(&str, Option<&str>, &str) -> (Option<String>, String)) -> usize {
        let mut changed = 0;
        let jobs: Vec<Job> = self.state.lock().unwrap().jobs.values().filter(|j| j.kind == "upload" && j.wrapped_key.is_some()).cloned().collect();
        for job in jobs {
            let (r, w) = f(&job.file_id, job.key_ref.as_deref(), job.wrapped_key.as_deref().unwrap_or(""));
            if r != job.key_ref || Some(&w) != job.wrapped_key.as_ref() {
                let mut st = self.state.lock().unwrap();
                if let Some(j) = st.jobs.get_mut(&job.id) {
                    j.key_ref = r;
                    j.wrapped_key = Some(w);
                    let snapshot = j.clone();
                    drop(st);
                    self.save(&snapshot);
                    changed += 1;
                }
            }
        }
        changed
    }

    pub fn key_refs(&self) -> HashSet<String> {
        self.state.lock().unwrap().jobs.values().filter(|j| j.kind == "upload").filter_map(|j| j.key_ref.clone()).collect()
    }

    /// Pieces stored by unfinished uploads (startup cleanup must keep them).
    pub fn held_refs(&self) -> HashSet<String> {
        self.state.lock().unwrap().jobs.values().filter(|j| j.kind == "upload").flat_map(|j| j.entries.iter().map(|e| e.storage_ref.clone())).collect()
    }

    /// For tests: wait until nothing is queued or running.
    pub async fn wait_idle(&self, timeout: Duration) -> bool {
        let end = Instant::now() + timeout;
        while Instant::now() < end {
            {
                let st = self.state.lock().unwrap();
                if st.current.is_none() && (st.queue.is_empty() || st.closed) {
                    return true;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        false
    }

    // --- worker -------------------------------------------------------------------

    async fn run_loop(self: Arc<Self>) {
        let mut moving = false;
        loop {
            let next = {
                let mut st = self.state.lock().unwrap();
                if st.stop {
                    break;
                }
                let next = st.queue.pop_front();
                if let Some(id) = &next {
                    st.current = Some(id.clone());
                }
                next
            };
            let Some(id) = next else {
                if moving {
                    moving = false;
                    crate::power::busy(false);
                }
                let notified = self.kick.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                {
                    let st = self.state.lock().unwrap();
                    if st.stop {
                        break;
                    }
                    if !st.queue.is_empty() {
                        continue;
                    }
                }
                notified.await;
                continue;
            };
            if !moving {
                moving = true;
                crate::power::busy(true);
            }
            let job = self.job(&id).filter(|j| j.state == "queued");
            if let Some(job) = job {
                let me = self.clone();
                // never let the worker die: a panic in one job only fails that job
                let h = tokio::spawn(async move { me.run_job(job).await });
                if let Err(e) = h.await {
                    crate::log_warn!("Transfer {id} crashed: {e}");
                    self.update(&id, |j| {
                        j.state = "failed".into();
                        j.error = Some("SharD hit an internal error. Press Retry.".into());
                    });
                }
            }
            // a cancel can arrive just as the job stops by itself (held, failed)
            loop {
                let late = {
                    let mut st = self.state.lock().unwrap();
                    let asked = st.cancel.remove(&id);
                    let job = st.jobs.get(&id).filter(|j| asked && !FINISHED.contains(&j.state.as_str())).cloned();
                    if job.is_none() {
                        st.current = None;
                    } else {
                        st.queue.retain(|q| *q != id);
                    }
                    job
                };
                let Some(job) = late else { break };
                self.discard(&job).await;
            }
        }
        if moving {
            crate::power::busy(false);
        }
    }

    fn update(&self, id: &str, f: impl FnOnce(&mut Job)) -> Option<Job> {
        let mut st = self.state.lock().unwrap();
        let j = st.jobs.get_mut(id)?;
        f(j);
        let snap = j.clone();
        drop(st);
        self.save(&snap);
        Some(snap)
    }

    fn check(&self, id: &str) -> Result<()> {
        let st = self.state.lock().unwrap();
        if st.cancel.contains(id) {
            return Err(Error::Cancelled);
        }
        if st.stop {
            return Err(Error::Stopping);
        }
        Ok(())
    }

    fn progress(&self, id: &str, done_chunks: u64, done_bytes: u64, direct: Option<(u64, String)>) {
        let mut st = self.state.lock().unwrap();
        if let Some(j) = st.jobs.get_mut(id) {
            j.done_chunks = done_chunks;
            j.done_bytes = done_bytes;
            if let Some((b, n)) = direct {
                j.direct_bytes = b;
                j.direct_from = n;
            }
        }
        self.sample(&mut st, id, done_bytes);
    }

    async fn run_job(self: Arc<Self>, job: Job) {
        let id = job.id.clone();
        loop {
            let r = async {
                self.check(&id)?;
                self.update(&id, |j| {
                    j.state = "running".into();
                    j.retry_at = None;
                });
                self.state.lock().unwrap().rates.remove(&id);
                let job = self.job(&id).ok_or_else(|| Error::NotFound(id.clone()))?;
                match job.kind.as_str() {
                    "upload" => self.do_upload(&job).await,
                    "zip" => self.do_zip(&job).await,
                    _ => self.do_download(&job).await,
                }
            }
            .await;
            match r {
                Ok(()) => {
                    let done = self.update(&id, |j| {
                        j.state = "done".into();
                        j.error = None;
                        j.done_bytes = j.size;
                        j.done_chunks = j.total_chunks;
                    });
                    self.forget_files(&id);
                    self.state.lock().unwrap().rates.remove(&id);
                    if let Some(j) = done {
                        self.record_done(&j);
                    }
                    return;
                }
                Err(Error::Cancelled) => {
                    if let Some(j) = self.job(&id) {
                        self.discard(&j).await;
                    }
                    return;
                }
                Err(Error::Stopping) => {
                    self.update(&id, |j| j.state = "queued".into());
                    self.state.lock().unwrap().queue.push_front(id.clone());
                    return;
                }
                Err(e) if e.is_transient() => {
                    let policy = *self.retry.lock().unwrap();
                    let attempt = self.job(&id).map(|j| j.attempt + 1).unwrap_or(1);
                    if attempt >= policy.attempts {
                        self.fail(&id, &format!("{e} (gave up after {attempt} tries; press Retry to continue)"), Some(attempt));
                        return;
                    }
                    let delay = policy.delay_for(attempt);
                    self.update(&id, |j| {
                        j.attempt = attempt;
                        j.state = "retrying".into();
                        j.error = Some(e.to_string());
                        j.retry_at = Some(util::now() + delay);
                    });
                    crate::log_info!("Transfer {id}: {e}; retrying in {delay:.0}s");
                    let end = Instant::now() + Duration::from_secs_f64(delay);
                    while Instant::now() < end {
                        if self.check(&id).is_err() {
                            break;
                        }
                        let n = self.kick.notified();
                        let _ = tokio::time::timeout(end.saturating_duration_since(Instant::now()).min(Duration::from_millis(250)), n).await;
                    }
                }
                Err(Error::Flagged(why)) => {
                    // finished, but left out of the person's folder until they choose
                    self.update(&id, |j| {
                        j.state = "held".into();
                        j.error = Some(why);
                        j.retry_at = None;
                    });
                    return;
                }
                Err(Error::Io(e)) if guard::removed_by_antivirus(&e) => {
                    self.fail(&id, "Your antivirus removed this file, and SharD can't overrule it. To keep the file, allow it in your antivirus, then press Retry.", None);
                    return;
                }
                Err(Error::UnknownFile(_)) => {
                    self.fail(&id, "This file was deleted from SharD.", None);
                    return;
                }
                Err(e) => {
                    self.fail(&id, &e.to_string(), None);
                    return;
                }
            }
        }
    }

    fn record_done(&self, job: &Job) {
        let Ok(lib) = self.lib() else { return };
        let size = util::human_size(job.size as f64);
        let q = util::quoted(&job.name);
        match (job.kind.as_str(), job.origin.as_str()) {
            ("upload", "link") => lib.record("link_saved", &format!("Saved {q} ({size}) from a shared link"), json!({"files": [job.file_id]})),
            ("upload", "sync" | "receive") => {} // logged where they come from
            ("upload", "youtube") => lib.record("upload", &format!("Imported {q} ({size}) from YouTube"), json!({"files": [job.file_id]})),
            ("upload", _) => lib.record("upload", &format!("Uploaded {q} ({size})"), json!({"files": [job.file_id]})),
            ("download", _) => {
                let dest = Path::new(&job.dest);
                let parent = dest.parent().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string()).filter(|n| !n.is_empty()).unwrap_or_else(|| job.dest.clone());
                lib.record("download", &format!("Downloaded {q} ({size}) to {}", util::quoted(&parent)), json!({"files": [job.file_id]}))
            }
            ("zip", _) => {
                let n = job.items.len();
                let files: Vec<&String> = job.items.iter().take(50).map(|i| &i.file_id).collect();
                lib.record("download", &format!("Downloaded {n} file{} as {q} ({size})", if n != 1 { "s" } else { "" }), json!({"files": files}))
            }
            _ => {}
        }
    }

    fn fail(&self, id: &str, message: &str, attempt: Option<u32>) {
        crate::log_warn!("Transfer {id} failed: {message}");
        self.update(id, |j| {
            j.state = "failed".into();
            j.error = Some(message.to_string());
            j.retry_at = None;
            if let Some(a) = attempt {
                j.attempt = a;
            }
        });
    }

    /// Cancel: delete pieces an unfinished upload stored, and local copies.
    async fn discard(&self, job: &Job) {
        if job.kind == "upload" && !job.entries.is_empty() {
            if let Ok(lib) = self.lib() {
                if !lib.store().exists(&job.file_id) {
                    if let Some(a) = lib.engine.adapter_named(&job.provider) {
                        let refs: Vec<String> = job.entries.iter().map(|e| e.storage_ref.clone()).collect();
                        delete_refs(a.as_ref(), &refs).await;
                    }
                }
            }
        }
        self.forget_files(&job.id);
        let mut st = self.state.lock().unwrap();
        if let Some(j) = st.jobs.get_mut(&job.id) {
            j.state = "cancelled".into();
            j.cancelling = false;
            j.retry_at = None;
            j.entries.clear();
        }
    }

    /// Take the metadata out of a photo or video before its first piece is
    /// encrypted. `src` is SharD's own copy.
    async fn clean_source(&self, lib: &Library, job: &Job, src: &Path) -> Result<Job> {
        // pieces already stored (by an older version) must keep matching the file
        if !job.metadata.is_empty() || !strip::applies(&job.name) {
            return Ok(job.clone());
        }
        let started = !job.entries.is_empty() || lib.store().exists(&job.file_id);
        let gone = || Error::NotFound(format!("Transfer {}", job.id));
        // saved first: after a crash the date is no longer in the file
        let taken = match job.taken_at {
            Some(t) => Some(t),
            None => lib.taken_at(src, &job.name).await,
        };
        let mut job = self.update(&job.id, |j| j.taken_at = taken).ok_or_else(gone)?;
        if started {
            return Ok(job);
        }
        let mut outcome = "off";
        if lib.strips_metadata() {
            let (path, name) = (src.to_path_buf(), job.name.clone());
            outcome = crate::engine::cpu(move || strip::strip_file(&path, &name)).await?.as_str();
        }
        let size = fs::metadata(src)?.len();
        job = self
            .update(&job.id, |j| {
                j.metadata = outcome.into();
                j.size = size;
                j.total_chunks = expected_chunk_count(size, j.chunk_size);
            })
            .ok_or_else(gone)?;
        Ok(job)
    }

    async fn do_upload(&self, job: &Job) -> Result<()> {
        let lib = self.lib()?;
        let engine = &lib.engine;
        let src = self.src_path(&job.id);
        let job = &self.clean_source(&lib, job, &src).await?;
        if !engine.store.exists(&job.file_id) {
            let adapter = engine
                .adapter_named(&job.provider)
                .ok_or_else(|| Error::Storage(format!("This upload was going to '{}', which is no longer set up", job.provider)))?;
            let master = match &job.key_ref {
                Some(r) => Some(lib.keyring().get(Some(r))?),
                None => None,
            };
            let done = job.entries.clone();
            let done_bytes: u64 = done.iter().map(|e| e.length).sum();
            self.progress(&job.id, done.len() as u64, done_bytes, None);
            let id = job.id.clone();
            let on_chunk = move |entries: &[ChunkEntry]| -> Result<()> {
                let last = entries.last().map(|e| e.offset + e.length).unwrap_or(0);
                self.update(&id, |j| {
                    j.entries = entries.to_vec();
                    j.done_chunks = entries.len() as u64;
                    j.done_bytes = last;
                });
                self.progress(&id, entries.len() as u64, last, None);
                self.check(&id)
            };
            let opts = SplitOpts {
                chunk_size: job.chunk_size,
                original_filename: Some(job.name.clone()),
                retry: engine.retry,
                master,
                file_uid: job.file_id.clone(),
                done,
                wrapped_key: job.wrapped_key.clone(),
                on_chunk: Some(&on_chunk),
                keep_on_error: true,
                ..Default::default()
            };
            let mut manifest = split_file(&src, adapter, opts).await?;
            self.check(&job.id)?; // last chance to cancel before the file appears
            if !job.folder_id.is_empty() && lib.folders.exists(&job.folder_id) && !lib.folders.in_trash(&job.folder_id) {
                manifest.folder_id = job.folder_id.clone();
            }
            manifest.shared_by = job.shared_by.clone();
            engine.store.save(&job.file_id, &manifest)?;
        }
        lib.finish_add(&job.file_id, &src, job.taken_at).await;
        Ok(())
    }

    fn peer_source(&self, lib: &Library, file_id: &str) -> Option<DynSource> {
        let m = lib.store().load(file_id).ok()?;
        lib.peer.own_source(file_id, &m)
    }

    /// Only for files made by other people; the person's own are never scanned.
    fn ask_antivirus(&self, job: &Job, path: &Path, name: &str) -> Result<()> {
        let scan = *self.scanner.lock().unwrap();
        if job.keep_anyway {
            return Ok(());
        }
        let verdict = util::blocking(|| scan(path, name));
        self.check(&job.id)?; // a scan can take a while: cancelled meanwhile?
        if verdict == Verdict::Fine {
            return Ok(());
        }
        Err(Error::Flagged(format!("Your antivirus says {} is harmful.", util::quoted(name))))
    }

    async fn do_download(&self, job: &Job) -> Result<()> {
        let lib = self.lib()?;
        let m = lib.store().load(&job.file_id)?;
        let peer = self.peer_source(&lib, &job.file_id);
        let direct_base = job.direct_bytes;
        let id = job.id.clone();
        let p2 = peer.clone();
        let on = move |c: u64, b: u64| -> Result<()> {
            let direct = p2.as_ref().filter(|p| p.bytes() > 0).map(|p| (direct_base + p.bytes(), p.peer_name()));
            self.progress(&id, c, b, direct);
            self.check(&id)
        };
        let part = restore_resumable(&m, lib.engine.adapter_for(&m)?, &self.part_path(&job.id), lib.engine.retry, lib.engine.keyring.clone(), Some(&on), peer).await?;
        let dest = PathBuf::from(&job.dest);
        if let Some(p) = dest.parent() {
            fs::create_dir_all(p)?;
        }
        if m.shared_by.is_some() {
            self.ask_antivirus(job, &part, &m.original_filename)?;
        }
        move_into_place(&part, &dest)?;
        if m.shared_by.is_some() {
            guard::mark(&dest);
        }
        lib.peer.seeds.add(&job.file_id, &dest); // this PC can now serve the file
        Ok(())
    }

    async fn do_zip(&self, job: &Job) -> Result<()> {
        let lib = self.lib()?;
        let (part, item) = (self.part_path(&job.id), self.item_path(&job.id));
        let _ = fs::remove_file(&part);
        let (mut base_chunks, mut base_bytes) = (0u64, 0u64);
        let mut from_others = false;
        self.update(&job.id, |j| {
            j.done_chunks = 0;
            j.done_bytes = 0;
            j.direct_bytes = 0;
        });
        let out = fs::File::create(&part)?;
        let mut zw = zip::ZipWriter::new(std::io::BufWriter::new(out));
        for it in &job.items {
            let m = match lib.store().load(&it.file_id) {
                Ok(m) => m,
                Err(Error::UnknownFile(_)) => continue, // deleted since: leave it out
                Err(e) => return Err(e),
            };
            let peer = self.peer_source(&lib, &it.file_id);
            let id = job.id.clone();
            let (bc, bb) = (base_chunks, base_bytes);
            let direct_base = self.job(&job.id).map(|j| j.direct_bytes).unwrap_or(0);
            let p2 = peer.clone();
            let on = move |c: u64, b: u64| -> Result<()> {
                let direct = p2.as_ref().filter(|p| p.bytes() > 0).map(|p| (direct_base + p.bytes(), p.peer_name()));
                self.progress(&id, bc + c, bb + b, direct);
                self.check(&id)
            };
            let _ = fs::remove_file(&item);
            restore_resumable(&m, lib.engine.adapter_for(&m)?, &item, lib.engine.retry, lib.engine.keyring.clone(), Some(&on), peer).await?;
            if m.shared_by.is_some() {
                from_others = true;
                self.ask_antivirus(job, &item, &m.original_filename)?;
            }
            let mime = super::guess_mime(&m.original_filename);
            let packed = mime.starts_with("image/") || mime.starts_with("video/") || mime.starts_with("audio/") || mime.contains("zip") || mime.contains("compressed");
            let method = if packed { zip::CompressionMethod::Stored } else { zip::CompressionMethod::Deflated };
            let opts = zip::write::SimpleFileOptions::default().compression_method(method).large_file(m.size_bytes >= u32::MAX as u64);
            let arc = it.arc.clone();
            let item_path = item.clone();
            util::blocking(|| -> Result<()> {
                zw.start_file(arc, opts).map_err(|e| Error::Storage(format!("zip: {e}")))?;
                let mut f = fs::File::open(&item_path)?;
                std::io::copy(&mut f, &mut zw)?;
                Ok(())
            })?;
            let _ = fs::remove_file(&item);
            base_chunks += m.chunks.len() as u64;
            base_bytes += m.size_bytes;
            self.check(&job.id)?;
        }
        let mut inner = zw.finish().map_err(|e| Error::Storage(format!("zip: {e}")))?;
        inner.flush()?;
        drop(inner);
        let dest = PathBuf::from(&job.dest);
        if let Some(p) = dest.parent() {
            fs::create_dir_all(p)?;
        }
        move_into_place(&part, &dest)?;
        if from_others {
            guard::mark(&dest);
        }
        Ok(())
    }
}
