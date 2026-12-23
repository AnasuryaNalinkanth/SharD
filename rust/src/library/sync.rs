//! Folder sync: keep chosen folders on this PC backed up in SharD (one way,
//! PC to SharD). `sync.json` (same layout as Python) holds what was synced
//! last time; a scan compares size and modification time. New and changed
//! files are uploaded (the old copy becomes a version), deleted files are
//! moved to the trash. A file watcher (ReadDirectoryChangesW, FSEvents on macOS) scans a folder
//! once it has been quiet for a few seconds; a full scan still runs on start
//! and as a fallback (every minute while some folder can't be watched, every
//! 15 minutes otherwise).

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};
use tokio::sync::Notify;

use super::Library;
use crate::error::{Error, Result};
use crate::util;

pub const SETTLE_SECONDS: f64 = 5.0;
pub const SCAN_INTERVAL: f64 = 60.0;
pub const WATCHED_SCAN_INTERVAL: f64 = 900.0;
pub const DEBOUNCE: f64 = SETTLE_SECONDS + 1.0;
pub const MAX_DELAY: f64 = 30.0;
const MAX_EVENTS: usize = 60;

pub fn skip_name(name: &str) -> bool {
    let low = name.to_lowercase();
    // the last few are macOS Finder bookkeeping ("._x" holds x's Mac-only attributes on other disks)
    ["desktop.ini", "thumbs.db", ".ds_store", ".localized", ".apdisk", "icon\r"].contains(&low.as_str())
        || ["~$", ".~", "~lock.", "._"].iter().any(|p| low.starts_with(p))
        || [".tmp", ".part", ".crdownload", ".partial", ".download", ".swp"].iter().any(|s| low.ends_with(s))
}

pub struct FolderSync {
    library: Weak<Library>,
    pub path: PathBuf,
    pub interval: Mutex<f64>,
    pub watched_interval: Mutex<f64>,
    data: Mutex<Map<String, Value>>,
    scan_lock: tokio::sync::Mutex<()>,
    stop: AtomicBool,
    wake: Notify,
    full_now: AtomicBool,
    dirty: Arc<Mutex<HashMap<String, (Instant, Instant)>>>,
    watcher: Mutex<Option<(notify::RecommendedWatcher, HashMap<String, PathBuf>)>>,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

fn read(path: &Path) -> Map<String, Value> {
    let m = util::read_json_object(path);
    if m.get("folders").is_some_and(|f| f.is_object()) {
        return m;
    }
    let mut d = Map::new();
    d.insert("v".into(), json!(1));
    d.insert("folders".into(), json!({}));
    d
}

impl FolderSync {
    pub fn new(library: Weak<Library>, root: &Path) -> FolderSync {
        let path = root.join("sync.json");
        FolderSync {
            library,
            data: Mutex::new(read(&path)),
            path,
            interval: Mutex::new(SCAN_INTERVAL),
            watched_interval: Mutex::new(WATCHED_SCAN_INTERVAL),
            scan_lock: tokio::sync::Mutex::new(()),
            stop: AtomicBool::new(false),
            wake: Notify::new(),
            full_now: AtomicBool::new(true),
            dirty: Default::default(),
            watcher: Mutex::new(None),
            task: Mutex::new(None),
        }
    }

    fn lib(&self) -> Result<Arc<Library>> {
        self.library.upgrade().ok_or(Error::Stopping)
    }

    fn write(&self, data: &Map<String, Value>) {
        if let Err(e) = util::write_json(&self.path, &Value::Object(data.clone())) {
            crate::log_warn!("Could not save sync state: {e}");
        }
    }

    fn folders<'a>(data: &'a Map<String, Value>) -> &'a Map<String, Value> {
        data["folders"].as_object().unwrap()
    }

    fn folders_mut(data: &mut Map<String, Value>) -> &mut Map<String, Value> {
        data.get_mut("folders").unwrap().as_object_mut().unwrap()
    }

    fn public(&self, sid: &str, f: &Value, jobs: &HashMap<String, String>) -> Value {
        let index = f.get("index").and_then(|i| i.as_object()).cloned().unwrap_or_default();
        let pending = index.values().filter(|e| jobs.get(util::as_str(e.get("job"))).is_some_and(|s| ["queued", "running", "retrying"].contains(&s.as_str()))).count();
        let path = util::as_str(f.get("path"));
        let name = Path::new(path).file_name().map(|n| n.to_string_lossy().to_string()).filter(|n| !n.is_empty()).unwrap_or_else(|| path.to_string());
        let events: Vec<Value> = f.get("events").and_then(|e| e.as_array()).map(|e| e.iter().take(20).cloned().collect()).unwrap_or_default();
        json!({"id": sid, "path": path, "name": name, "folder_id": f.get("folder_id"), "paused": f.get("paused").and_then(|p| p.as_bool()).unwrap_or(false),
               "files": index.len(), "pending": pending, "last_scan_at": f.get("last_scan_at"), "error": f.get("error"), "events": events})
    }

    fn job_states(&self) -> HashMap<String, String> {
        self.lib().map(|l| l.transfers.list().into_iter().map(|j| (util::as_str(j.get("id")).to_string(), util::as_str(j.get("state")).to_string())).collect()).unwrap_or_default()
    }

    pub fn paused_all(&self) -> bool {
        self.data.lock().unwrap().get("paused_all").and_then(|p| p.as_bool()).unwrap_or(false)
    }

    fn record(&self, t: &str, text: &str, details: Value) {
        if let Ok(l) = self.lib() {
            l.record(t, text, details);
        }
    }

    pub fn set_paused_all(&self, paused: bool) {
        let changed = {
            let mut d = self.data.lock().unwrap();
            let changed = d.get("paused_all").and_then(|p| p.as_bool()).unwrap_or(false) != paused;
            d.insert("paused_all".into(), json!(paused));
            self.write(&d);
            changed
        };
        if changed {
            self.record(if paused { "sync_paused" } else { "sync_resumed" }, if paused { "Paused folder sync" } else { "Resumed folder sync" }, json!({}));
        }
        if paused {
            self.wake.notify_one();
        } else {
            self.kick();
        }
    }

    pub fn list(&self) -> Vec<Value> {
        let jobs = self.job_states();
        let d = self.data.lock().unwrap();
        let mut items: Vec<(&String, &Value)> = Self::folders(&d).iter().collect();
        items.sort_by_key(|(_, f)| util::as_str(f.get("path")).to_lowercase());
        items.into_iter().map(|(s, f)| self.public(s, f, &jobs)).collect()
    }

    pub fn get(&self, sid: &str) -> Result<Value> {
        let jobs = self.job_states();
        let d = self.data.lock().unwrap();
        let f = Self::folders(&d).get(sid).ok_or_else(|| Error::NotFound(sid.into()))?;
        Ok(self.public(sid, f, &jobs))
    }

    /// `file id -> (path on this PC, size, mtime_ns)` as last synced.
    pub fn local_copies(&self) -> HashMap<String, (PathBuf, u64, i128)> {
        let mut out = HashMap::new();
        let d = self.data.lock().unwrap();
        for f in Self::folders(&d).values() {
            let root = PathBuf::from(util::as_str(f.get("path")));
            if let Some(index) = f.get("index").and_then(|i| i.as_object()) {
                for (rel, e) in index {
                    let fid = util::as_str(e.get("file_id"));
                    if !fid.is_empty() {
                        let mut p = root.clone();
                        for part in rel.split('/') {
                            p.push(part);
                        }
                        let size = e.get("size").and_then(|s| s.as_u64()).unwrap_or(u64::MAX);
                        let mtime = e.get("mtime").and_then(|m| m.as_i64()).map(|m| m as i128).unwrap_or(-1);
                        out.insert(fid.to_string(), (p, size, mtime));
                    }
                }
            }
        }
        out
    }

    /// Start syncing a folder on this PC; scans it right away (in the background).
    pub async fn add(&self, local: &str) -> Result<Value> {
        let raw = local.trim().trim_matches('"');
        let expanded = expand_vars(raw);
        let p = PathBuf::from(&expanded);
        if !p.is_absolute() || !p.is_dir() {
            return Err(Error::User(format!("Choose a folder that exists on this {}", util::PC)));
        }
        let p = crate::manifest::strip_verbatim(p.canonicalize()?);
        let data_root = crate::manifest::strip_verbatim(self.path.parent().unwrap().canonicalize()?);
        if p == data_root || p.starts_with(&data_root) || data_root.starts_with(&p) {
            return Err(Error::User("That folder holds SharD's own data and can't be synced".into()));
        }
        {
            let d = self.data.lock().unwrap();
            for f in Self::folders(&d).values() {
                let other = PathBuf::from(util::as_str(f.get("path")));
                if p == other || p.starts_with(&other) || other.starts_with(&p) {
                    return Err(Error::User(format!("That overlaps a folder already being synced ({})", other.display())));
                }
            }
        }
        let name = p.file_name().map(|n| n.to_string_lossy().to_string()).filter(|n| !n.is_empty()).unwrap_or_else(|| {
            let s = p.to_string_lossy().replace(':', "");
            let s = s.trim_matches(|c| c == '\\' || c == '/').to_string();
            if s.is_empty() {
                "Folder".into()
            } else {
                s
            }
        });
        let folder = self.lib()?.create_folder(&name, "").await?;
        let fid = util::as_str(folder.get("id")).to_string();
        let sid = util::new_id();
        {
            let mut d = self.data.lock().unwrap();
            Self::folders_mut(&mut d).insert(
                sid.clone(),
                json!({"path": p.to_string_lossy(), "folder_id": fid, "paused": false, "index": {}, "dirs": {"": fid}, "events": []}),
            );
            self.write(&d);
        }
        self.record("sync_started", &format!("Started syncing the folder {} on this {}", p.display(), util::PC), json!({"sync_id": sid}));
        self.kick();
        self.get(&sid)
    }

    pub fn set_paused(&self, sid: &str, paused: bool) -> Result<Value> {
        let (changed, path) = {
            let mut d = self.data.lock().unwrap();
            let f = Self::folders_mut(&mut d).get_mut(sid).ok_or_else(|| Error::NotFound(sid.into()))?;
            let changed = f.get("paused").and_then(|p| p.as_bool()).unwrap_or(false) != paused;
            f["paused"] = json!(paused);
            let path = util::as_str(f.get("path")).to_string();
            self.write(&d);
            (changed, path)
        };
        if changed {
            self.record(
                if paused { "sync_paused" } else { "sync_resumed" },
                &format!("{} syncing {path}", if paused { "Paused" } else { "Resumed" }),
                json!({"sync_id": sid}),
            );
        }
        if paused {
            self.wake.notify_one();
        } else {
            self.kick();
        }
        self.get(sid)
    }

    /// Stop syncing. What is already in SharD stays there.
    pub fn remove(&self, sid: &str) -> Result<()> {
        let path = {
            let mut d = self.data.lock().unwrap();
            let f = Self::folders_mut(&mut d).remove(sid).ok_or_else(|| Error::NotFound(sid.into()))?;
            self.write(&d);
            util::as_str(f.get("path")).to_string()
        };
        self.dirty.lock().unwrap().remove(sid);
        self.record("sync_stopped", &format!("Stopped syncing {path} (files already in SharD stay)"), json!({"sync_id": sid}));
        self.wake.notify_one();
        Ok(())
    }

    // --- background loop -----------------------------------------------------------

    pub fn start(&self) {
        let mut t = self.task.lock().unwrap();
        if t.as_ref().is_some_and(|h| !h.is_finished()) {
            return;
        }
        self.stop.store(false, Ordering::SeqCst);
        let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
        let weak = self.library.clone();
        *t = Some(rt.spawn(async move {
            let Some(l) = weak.upgrade() else { return };
            let s = l.sync.clone();
            drop(l);
            s.run_loop().await;
        }));
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        self.wake.notify_one();
        *self.watcher.lock().unwrap() = None;
    }

    /// Scan every folder soon (Sync now, a folder added or resumed).
    pub fn kick(&self) {
        self.full_now.store(true, Ordering::SeqCst);
        self.wake.notify_one();
    }

    pub fn changed(&self, sid: &str) {
        let t = Instant::now();
        let mut d = self.dirty.lock().unwrap();
        let first = d.get(sid).map(|x| x.0).unwrap_or(t);
        d.insert(sid.to_string(), (first, t));
        drop(d);
        self.wake.notify_one();
    }

    /// Folders whose changes have settled, and when the next one will.
    pub fn due(&self, now: Instant) -> (Vec<String>, Option<Instant>) {
        let mut d = self.dirty.lock().unwrap();
        let deb = Duration::from_secs_f64(DEBOUNCE);
        let max = Duration::from_secs_f64(MAX_DELAY);
        let ready: Vec<String> = d.iter().filter(|(_, (first, last))| now >= *last + deb || now >= *first + max).map(|(s, _)| s.clone()).collect();
        for s in &ready {
            d.remove(s);
        }
        let later = d.values().map(|(first, last)| (*last + deb).min(*first + max)).min();
        (ready, later)
    }

    async fn run_loop(self: Arc<Self>) {
        let mut last_full: Option<Instant> = None;
        while !self.stop.load(Ordering::SeqCst) {
            let full_every = Duration::from_secs_f64(self.full_scan_every());
            let need_full = self.full_now.swap(false, Ordering::SeqCst) || last_full.is_none_or(|t| t.elapsed() >= full_every);
            if need_full {
                self.dirty.lock().unwrap().clear();
                last_full = Some(Instant::now());
                self.scan_all().await;
            } else {
                for sid in self.due(Instant::now()).0 {
                    let skip = {
                        let d = self.data.lock().unwrap();
                        Self::folders(&d).get(&sid).is_none_or(|f| f.get("paused").and_then(|p| p.as_bool()).unwrap_or(false))
                    } || self.paused_all();
                    if !skip && !self.stop.load(Ordering::SeqCst) {
                        let _ = self.scan(&sid).await;
                    }
                }
            }
            self.refresh_watches();
            let full_every = Duration::from_secs_f64(self.full_scan_every());
            let next_full = last_full.unwrap_or_else(Instant::now) + full_every;
            let wake_at = match self.due_peek() {
                Some(t) => t.min(next_full),
                None => next_full,
            };
            let wait = wake_at.saturating_duration_since(Instant::now()).max(Duration::from_millis(50));
            let _ = tokio::time::timeout(wait, self.wake.notified()).await;
        }
    }

    fn due_peek(&self) -> Option<Instant> {
        let d = self.dirty.lock().unwrap();
        let deb = Duration::from_secs_f64(DEBOUNCE);
        let max = Duration::from_secs_f64(MAX_DELAY);
        d.values().map(|(first, last)| (*last + deb).min(*first + max)).min()
    }

    fn full_scan_every(&self) -> f64 {
        let active: Vec<String> = if self.paused_all() {
            vec![]
        } else {
            let d = self.data.lock().unwrap();
            Self::folders(&d).iter().filter(|(_, f)| !f.get("paused").and_then(|p| p.as_bool()).unwrap_or(false)).map(|(s, _)| s.clone()).collect()
        };
        let w = self.watcher.lock().unwrap();
        let interval = *self.interval.lock().unwrap();
        match w.as_ref() {
            Some((_, watched)) if active.iter().all(|s| watched.contains_key(s)) => interval.max(*self.watched_interval.lock().unwrap()),
            _ => interval,
        }
    }

    /// Watch every synced, unpaused folder that exists; drop the rest.
    fn refresh_watches(&self) {
        use notify::{RecursiveMode, Watcher};
        let want: HashMap<String, PathBuf> = if self.paused_all() {
            HashMap::new()
        } else {
            let d = self.data.lock().unwrap();
            Self::folders(&d)
                .iter()
                .filter(|(_, f)| !f.get("paused").and_then(|p| p.as_bool()).unwrap_or(false))
                .map(|(s, f)| (s.clone(), PathBuf::from(util::as_str(f.get("path")))))
                .collect()
        };
        let mut guard = self.watcher.lock().unwrap();
        if guard.is_none() {
            let roots: Arc<Mutex<Vec<(String, PathBuf)>>> = Arc::new(Mutex::new(Vec::new()));
            let weak = self.library.clone();
            let r2 = roots.clone();
            let handler = move |res: notify::Result<notify::Event>| {
                let Ok(ev) = res else { return };
                if matches!(ev.kind, notify::EventKind::Access(_)) {
                    return; // reads (SharD's own copy included) are not changes
                }
                if !ev.paths.is_empty() && ev.paths.iter().all(|p| p.file_name().is_some_and(|n| skip_name(&n.to_string_lossy()))) {
                    return; // temp and lock files
                }
                let Some(lib) = weak.upgrade() else { return };
                let roots = r2.lock().unwrap().clone();
                for (sid, root) in roots {
                    if ev.paths.iter().any(|p| p.starts_with(&root)) {
                        lib.sync.changed(&sid);
                    }
                }
            };
            match notify::recommended_watcher(handler) {
                Ok(w) => {
                    *guard = Some((w, HashMap::new()));
                    WATCH_ROOTS.lock().unwrap().insert(self.path.clone(), roots);
                }
                Err(e) => {
                    crate::log_warn!("No file watcher; folder sync rescans every minute: {e}");
                    return;
                }
            }
        }
        let (w, watched) = guard.as_mut().unwrap();
        for (sid, path) in watched.clone() {
            if want.get(&sid) != Some(&path) || !path.is_dir() {
                let _ = w.unwatch(&path);
                watched.remove(&sid);
            }
        }
        for (sid, path) in &want {
            if watched.contains_key(sid) || !path.is_dir() {
                continue;
            }
            match w.watch(path, RecursiveMode::Recursive) {
                Ok(()) => {
                    watched.insert(sid.clone(), path.clone());
                }
                Err(e) => crate::log_warn!("Can't watch {} for changes: {e}", path.display()),
            }
        }
        if let Some(roots) = WATCH_ROOTS.lock().unwrap().get(&self.path) {
            *roots.lock().unwrap() = watched.iter().map(|(s, p)| (s.clone(), p.clone())).collect();
        }
    }

    pub async fn scan_all(&self) -> (usize, usize) {
        let mut totals = (0, 0);
        if self.paused_all() {
            return totals;
        }
        let ids: Vec<String> = {
            let d = self.data.lock().unwrap();
            Self::folders(&d).iter().filter(|(_, f)| !f.get("paused").and_then(|p| p.as_bool()).unwrap_or(false)).map(|(s, _)| s.clone()).collect()
        };
        for sid in ids {
            if self.stop.load(Ordering::SeqCst) {
                break;
            }
            if let Ok((u, t)) = self.scan(&sid).await {
                totals.0 += u;
                totals.1 += t;
            }
        }
        totals
    }

    async fn dir_folder(&self, lib: &Library, dirs: &mut Map<String, Value>, rel_dir: &str) -> Result<String> {
        let existing = util::as_str(dirs.get(rel_dir)).to_string();
        if !existing.is_empty() && lib.folders.exists(&existing) && !lib.folders.in_trash(&existing) {
            return Ok(existing);
        }
        if rel_dir.is_empty() {
            return Err(Error::User(
                "The SharD folder for this sync was deleted or is in the trash. Restore it, or remove this folder from sync and add it again.".into(),
            ));
        }
        let (parent_rel, name) = match rel_dir.rfind('/') {
            Some(i) => (&rel_dir[..i], &rel_dir[i + 1..]),
            None => ("", rel_dir),
        };
        let parent = Box::pin(self.dir_folder(lib, dirs, parent_rel)).await?;
        let found = lib
            .folder_list()
            .into_iter()
            .find(|x| util::as_str(x.get("parent")) == parent && util::as_str(x.get("name")) == name && !x.get("in_trash").and_then(|t| t.as_bool()).unwrap_or(false))
            .map(|x| util::as_str(x.get("id")).to_string());
        let id = match found {
            Some(id) => id,
            None => util::as_str(lib.create_folder(name, &parent).await?.get("id")).to_string(),
        };
        dirs.insert(rel_dir.to_string(), json!(id));
        Ok(id)
    }

    fn walk(root: &Path) -> std::io::Result<BTreeMap<String, (u64, i128, PathBuf)>> {
        let mut out = BTreeMap::new();
        let mut stack = vec![(root.to_path_buf(), String::new())];
        while let Some((d, rel)) = stack.pop() {
            let entries = match fs::read_dir(&d) {
                Ok(e) => e,
                Err(e) if rel.is_empty() => return Err(e),
                Err(e) => {
                    crate::log_warn!("Can't read {}: {e}", d.display());
                    continue;
                }
            };
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                let Ok(ft) = e.file_type() else { continue };
                if skip_name(&name) || ft.is_symlink() {
                    continue;
                }
                let r = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
                if ft.is_dir() {
                    stack.push((e.path(), r));
                } else if ft.is_file() {
                    if let Ok(meta) = e.metadata() {
                        out.insert(r, (meta.len(), util::mtime_ns(&meta), e.path()));
                    }
                }
            }
        }
        Ok(out)
    }

    fn alive(lib: &Library, fid: &str) -> bool {
        !fid.is_empty() && lib.store().load(fid).is_ok_and(|m| m.version_of.is_empty() && m.trashed_at.is_none())
    }

    /// Compare the folder with what was synced and queue the differences.
    pub async fn scan(&self, sid: &str) -> Result<(usize, usize)> {
        let _g = self.scan_lock.lock().await;
        let lib = self.lib()?;
        let (root, mut index, mut dirs) = {
            let d = self.data.lock().unwrap();
            let f = Self::folders(&d).get(sid).ok_or_else(|| Error::NotFound(sid.into()))?;
            (
                PathBuf::from(util::as_str(f.get("path"))),
                f.get("index").and_then(|i| i.as_object()).cloned().unwrap_or_default(),
                f.get("dirs").and_then(|i| i.as_object()).cloned().unwrap_or_default(),
            )
        };
        let r2 = root.clone();
        let seen = match crate::engine::cpu(move || Self::walk(&r2)).await {
            Ok(s) => s,
            Err(_) => {
                let mut d = self.data.lock().unwrap();
                if let Some(f) = Self::folders_mut(&mut d).get_mut(sid) {
                    f["error"] = json!(format!("The folder can't be found on this {} (unplugged drive, renamed or deleted?)", util::PC));
                    f["last_scan_at"] = json!(util::now());
                }
                self.write(&d);
                return Ok((0, 0));
            }
        };
        let jobs = self.job_states();
        let settle = ((util::now() - SETTLE_SECONDS) * 1e9) as i128;
        let mut events: Vec<(&str, String)> = Vec::new();
        let (mut uploaded, mut trashed) = (0, 0);
        let mut error: Option<String> = None;
        let r: Result<()> = async {
            for (rel, (size, mtime, path)) in &seen {
                let old = index.get(rel).cloned();
                if let Some(o) = &old {
                    let st = jobs.get(util::as_str(o.get("job"))).map(|s| s.as_str()).unwrap_or("");
                    if ["queued", "running", "retrying"].contains(&st) {
                        continue; // still uploading the last change
                    }
                    if o.get("size").and_then(|s| s.as_u64()) == Some(*size) && o.get("mtime").and_then(|m| m.as_i64()).map(|m| m as i128) == Some(*mtime) {
                        continue; // unchanged
                    }
                }
                if *mtime > settle {
                    continue; // still being written; next scan
                }
                let dir = rel.rfind('/').map(|i| &rel[..i]).unwrap_or("");
                let folder_id = self.dir_folder(&lib, &mut dirs, dir).await?;
                lib.check_disk_space(*size)?;
                let (job_id, tmp) = lib.transfers.new_upload_path();
                let (p, t) = (path.clone(), tmp.clone());
                if let Err(e) = crate::engine::cpu(move || fs::copy(&p, &t)).await {
                    let _ = fs::remove_file(&tmp);
                    crate::log_info!("Sync skipped {rel} for now: {e}"); // locked or vanished
                    continue;
                }
                let name = rel.rsplit('/').next().unwrap_or(rel);
                let new = lib.transfers.upload(&job_id, &tmp, name, *size, &folder_id, "sync")?;
                index.insert(rel.clone(), json!({"size": size, "mtime": *mtime as i64, "job": new["id"], "file_id": new["file_id"]}));
                events.push((if old.is_some() { "updated" } else { "added" }, rel.clone()));
                uploaded += 1;
            }
            let gone: Vec<String> = index.keys().filter(|r| !seen.contains_key(*r)).cloned().collect();
            for rel in gone {
                let old = index.remove(&rel).unwrap_or(Value::Null);
                let fid = util::as_str(old.get("file_id")).to_string();
                if Self::alive(&lib, &fid) {
                    match lib.trash(&fid).await {
                        Ok(_) => {
                            events.push(("trashed", rel));
                            trashed += 1;
                        }
                        Err(e) => crate::log_warn!("Sync could not trash {rel}: {e}"),
                    }
                }
            }
            Ok(())
        }
        .await;
        if let Err(e) = r {
            error = Some(e.to_string());
        }
        let mut d = self.data.lock().unwrap();
        let Some(f) = Self::folders_mut(&mut d).get_mut(sid) else { return Ok((uploaded, trashed)) }; // removed while scanning
        f["index"] = Value::Object(index);
        f["dirs"] = Value::Object(dirs);
        f["error"] = json!(error);
        let evs = f.as_object_mut().unwrap().entry("events").or_insert(json!([]));
        if let Value::Array(list) = evs {
            for (what, name) in events {
                list.insert(0, json!({"at": util::now(), "what": what, "name": name}));
            }
            list.truncate(MAX_EVENTS);
        }
        f["last_scan_at"] = json!(util::now());
        self.write(&d);
        Ok((uploaded, trashed))
    }
}

static WATCH_ROOTS: std::sync::LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<Vec<(String, PathBuf)>>>>>> = std::sync::LazyLock::new(Default::default);

fn expand_vars(s: &str) -> String {
    let mut out = s.to_string();
    if let Some(rest) = out.strip_prefix('~') {
        if let Ok(home) = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")) {
            out = format!("{home}{rest}");
        }
    }
    // %VAR% (Windows) and $VAR
    let mut result = String::new();
    let mut chars = out.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '%' {
            let name: String = chars.clone().take_while(|x| *x != '%').collect();
            if !name.is_empty() && chars.clone().nth(name.chars().count()) == Some('%') {
                if let Ok(v) = std::env::var(&name) {
                    result.push_str(&v);
                    for _ in 0..=name.chars().count() {
                        chars.next();
                    }
                    continue;
                }
            }
        }
        result.push(c);
    }
    result
}
