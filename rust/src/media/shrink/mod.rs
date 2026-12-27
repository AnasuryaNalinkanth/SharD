//! Smaller copies of videos, to send where there is a size limit (Discord,
//! WhatsApp, email). The idea and the way it behaves come from KingMrock's
//! Video Shrink (MIT, https://github.com/KingMrock/video-shrink); this is
//! SharD's own version of it, for videos stored in SharD as well as ones on
//! this computer.
//!
//! `plan` works out size and bitrates, `video` drives FFmpeg, and this file
//! keeps the list on the Shrink page: a video is first rebuilt from its
//! pieces (or received from the window), then waits for its turn, one
//! encoding at a time. On a phone `phone` takes FFmpeg's place. Everything lives in a work folder of its own that goes
//! away when the video leaves the list, on sign-out, or a day later. The
//! original is never changed.

pub mod phone;
pub mod plan;
pub mod video;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use serde::Serialize;
use serde_json::{json, Value};
use tokio::sync::{OnceCell, Semaphore};
use tokio_util::sync::CancellationToken;

use super::ytdlp::{Tools, FFMPEG};
use crate::error::{Error, Result};
use crate::library::{clean_filename, Library};
use crate::manifest::SharedBy;
use crate::util;
use plan::{plan, Plan, Source, Wishes};
use video::{Chip, Engine};

const WORK_PREFIX: &str = ".shrink-";
/// Unencrypted copies don't stay longer than those made for another player.
const KEEP_SECONDS: f64 = 86_400.0;
pub const MOST_VIDEOS: usize = 200;

#[derive(Clone, Debug, Serialize)]
pub struct Smaller {
    pub name: String,
    pub bytes: u64,
    pub plan: Plan,
    pub chip: Option<&'static str>,
    pub seconds: f64,
    /// how often it was encoded to get under the limit
    pub tries: u32,
    /// it was added to SharD
    pub stored: bool,
    #[serde(skip)]
    path: PathBuf,
}

/// One video on the Shrink page.
#[derive(Clone, Serialize)]
pub struct Item {
    pub id: String,
    pub name: String,
    /// the file in SharD; "" for one from this computer
    pub file_id: String,
    /// preparing, ready, waiting, working, done or failed
    pub state: &'static str,
    pub stage: String,
    pub progress: f64,
    /// seconds
    pub left: Option<f64>,
    pub error: Option<String>,
    pub source: Option<Source>,
    pub smaller: Option<Smaller>,
    pub picture: bool,
    #[serde(skip)]
    folder_id: String,
    #[serde(skip)]
    shared_by: Option<SharedBy>,
    /// pressed Shrink before the video was here
    #[serde(skip)]
    wanted: Option<Wishes>,
    #[serde(skip)]
    dir: PathBuf,
    #[serde(skip)]
    input: PathBuf,
    /// ends everything about this video
    #[serde(skip)]
    gone: CancellationToken,
    /// ends the encoding that waits or runs
    #[serde(skip)]
    job: CancellationToken,
    #[serde(skip)]
    touched: f64,
}

struct Loaded {
    engine: Engine,
    stamp: i128,
    chips: [OnceCell<Option<Chip>>; 2],
}

pub struct Shrinker {
    pub tools: Arc<Tools>,
    items: Mutex<Vec<Item>>,
    loaded: tokio::sync::Mutex<Option<Arc<Loaded>>>,
    fetching: Semaphore,
    encoding: Semaphore,
    sweeping: AtomicBool,
}

/// Keeps SharD out of efficiency mode while it lives.
struct Busy;

impl Busy {
    fn new() -> Busy {
        crate::power::busy(true);
        Busy
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        crate::power::busy(false);
    }
}

/// "holiday (20 MB).mp4"
fn name_for(original: &str, p: &Plan, w: &Wishes) -> String {
    let stem = original.rsplit_once('.').map_or(original, |(s, _)| s);
    let what = match w.limit {
        _ if p.copy => "clean".to_string(),
        Some(n) => format!("{} MB", (n as f64 / 1e5).round() / 10.0),
        None => format!("{}p", p.side()),
    };
    let short: String = stem.chars().take(170).collect();
    clean_filename(&format!("{short} ({what}).mp4"))
}

/// Windows lets go of a file a moment after the program using it ended.
async fn delete(dir: PathBuf) {
    for _ in 0..20 {
        match std::fs::remove_dir_all(&dir) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => tokio::time::sleep(Duration::from_millis(100)).await,
            _ => return,
        }
    }
    crate::log_warn!("Could not delete {} yet; the next start does", dir.display());
}

impl Shrinker {
    pub fn new(tools: Arc<Tools>) -> Shrinker {
        Shrinker {
            tools,
            items: Mutex::new(Vec::new()),
            loaded: tokio::sync::Mutex::new(None),
            fetching: Semaphore::new(2),
            encoding: Semaphore::new(1),
            sweeping: AtomicBool::new(false),
        }
    }

    // --- FFmpeg ---------------------------------------------------------------------

    /// FFmpeg on this computer, or None. Asked what it can do once, and again
    /// after an update.
    async fn engine(&self) -> Result<Option<Arc<Loaded>>> {
        if let Some(phone) = phone::installed() {
            let mut loaded = self.loaded.lock().await;
            if loaded.is_none() {
                *loaded = Some(Arc::new(Loaded { engine: Engine::of_phone(phone).await?, stamp: 0, chips: Default::default() }));
            }
            return Ok(loaded.clone());
        }
        let Some((path, _)) = self.tools.usable(&FFMPEG).await else { return Ok(None) };
        let stamp = std::fs::metadata(&path).map(|m| util::mtime_ns(&m)).unwrap_or(0);
        let mut loaded = self.loaded.lock().await;
        if let Some(l) = loaded.as_ref().filter(|l| l.engine.ffmpeg == path && l.stamp == stamp) {
            return Ok(Some(l.clone()));
        }
        let l = Arc::new(Loaded { engine: Engine::open(&path).await?, stamp, chips: Default::default() });
        *loaded = Some(l.clone());
        Ok(Some(l))
    }

    /// The graphics chip that can encode this codec here, if any.
    pub async fn chip(&self, codec: &str) -> Result<Option<Chip>> {
        let i = match codec {
            "h264" => 0,
            "h265" => 1,
            _ => return Ok(None),
        };
        let Some(l) = self.engine().await? else { return Ok(None) };
        Ok(*l.chips[i].get_or_init(|| l.engine.find_chip(codec)).await)
    }

    pub async fn status(&self) -> Value {
        let (codecs, problem) = match self.engine().await {
            Ok(Some(l)) => (l.engine.codecs(), None),
            Ok(None) => (Vec::new(), None),
            Err(e) => (Vec::new(), Some(e.to_string())),
        };
        json!({
            "ready": !codecs.is_empty(),
            "problem": problem,
            "codecs": codecs,
            "fetching": self.tools.fetching.lock().unwrap().clone(),
            "items": self.items.lock().unwrap().clone(),
        })
    }

    // --- the list -------------------------------------------------------------------

    fn get(&self, id: &str) -> Result<Item> {
        self.items.lock().unwrap().iter().find(|i| i.id == id).cloned().ok_or_else(|| Error::NotFound("video".into()))
    }

    fn update(&self, id: &str, f: impl FnOnce(&mut Item)) {
        if let Some(i) = self.items.lock().unwrap().iter_mut().find(|i| i.id == id) {
            f(i);
            i.touched = util::now();
        }
    }

    fn blank(lib: &Library, id: String, name: String) -> Item {
        let dir = Self::folder(lib, &id);
        Item {
            input: dir.join("original"),
            dir,
            id,
            name,
            file_id: String::new(),
            state: "preparing",
            stage: "Waiting".into(),
            progress: 0.0,
            left: None,
            error: None,
            source: None,
            smaller: None,
            picture: false,
            folder_id: String::new(),
            shared_by: None,
            wanted: None,
            gone: CancellationToken::new(),
            job: CancellationToken::new(),
            touched: util::now(),
        }
    }

    fn folder(lib: &Library, id: &str) -> PathBuf {
        lib.engine.staging_root.join(format!("{WORK_PREFIX}{id}"))
    }

    /// Put stored videos on the list. One already there stays as it is.
    pub fn add_stored(self: &Arc<Self>, lib: &Arc<Library>, file_ids: &[String]) -> Result<()> {
        for fid in file_ids {
            let info = lib.get(fid)?;
            if info.kind != "video" {
                return Err(Error::User(format!("{} isn't a video", util::quoted(&info.name))));
            }
            if self.items.lock().unwrap().iter().any(|i| i.file_id == *fid) {
                continue;
            }
            let item = Item { file_id: fid.clone(), folder_id: info.folder_id.clone(), shared_by: info.shared_by.clone(), ..Self::blank(lib, util::new_id(), info.name.clone()) };
            self.add(lib, item)?;
        }
        Ok(())
    }

    /// Where the window's copy of a video from this computer is written, for `add_local`.
    pub fn new_local(&self, lib: &Library) -> Result<(String, PathBuf)> {
        self.room()?;
        let id = util::new_id();
        let dir = Self::folder(lib, &id);
        std::fs::create_dir_all(&dir)?;
        Ok((id, dir.join("original")))
    }

    pub fn add_local(self: &Arc<Self>, lib: &Arc<Library>, id: String, name: &str) -> Result<()> {
        self.add(lib, Self::blank(lib, id, clean_filename(name)))
    }

    /// The window didn't send all of it.
    pub async fn drop_local(&self, lib: &Library, id: &str) {
        delete(Self::folder(lib, id)).await;
    }

    fn room(&self) -> Result<()> {
        if self.items.lock().unwrap().len() >= MOST_VIDEOS {
            return Err(Error::User(format!("The list is full ({MOST_VIDEOS} videos). Remove some first.")));
        }
        Ok(())
    }

    fn add(self: &Arc<Self>, lib: &Arc<Library>, item: Item) -> Result<()> {
        self.room()?;
        std::fs::create_dir_all(&item.dir)?;
        self.items.lock().unwrap().push(item.clone());
        self.sweep_later();
        let (me, lib) = (self.clone(), Arc::downgrade(lib));
        tokio::spawn(async move {
            let id = item.id.clone();
            let gone = item.gone.clone();
            let r = tokio::select! {
                _ = gone.cancelled() => return,
                r = me.prepare(&lib, item) => r,
            };
            match r {
                Ok(()) => {
                    let mut wanted = None;
                    me.update(&id, |i| {
                        i.state = "ready";
                        i.stage.clear();
                        i.progress = 0.0;
                        wanted = i.wanted.take();
                    });
                    if let Some(w) = wanted {
                        me.launch(&id, w);
                    }
                }
                Err(e) => me.failed(&id, &e),
            }
        });
        Ok(())
    }

    fn failed(&self, id: &str, e: &Error) {
        crate::log_warn!("Shrinking a video failed: {e}");
        self.update(id, |i| {
            i.state = "failed";
            i.stage.clear();
            i.left = None;
            i.error = Some(e.to_string());
        });
    }

    /// Get the whole video onto this computer and read what it is.
    async fn prepare(&self, lib: &Weak<Library>, mut item: Item) -> Result<()> {
        let id = &item.id;
        if !item.file_id.is_empty() {
            let _turn = self.fetching.acquire().await.expect("never closed");
            let _busy = Busy::new();
            let lib = lib.upgrade().ok_or(Error::NotSignedIn)?;
            // an unchanged copy on this computer saves the download
            if let Some(p) = lib.peer.seeds.path_for(&item.file_id) {
                item.input = p;
            } else {
                let m = lib.store().load(&item.file_id)?;
                lib.check_disk_space(m.size_bytes)?;
                self.update(id, |i| i.stage = "Getting the video".into());
                let size = m.size_bytes.max(1) as f64;
                let on = |_: u64, bytes: u64| -> Result<()> {
                    self.update(id, |i| i.progress = bytes as f64 / size);
                    Ok(())
                };
                let peer = lib.peer.own_source(&item.file_id, &m);
                crate::engine::reconstruction::restore_resumable(&m, lib.engine.adapter_for(&m)?, &item.input, lib.engine.retry, lib.engine.keyring.clone(), Some(&on), peer).await?;
            }
        }
        let l = loop {
            if let Some(l) = self.engine().await? {
                break l;
            }
            // the page offers to get it
            self.update(id, |i| i.stage = "Waiting for FFmpeg".into());
            tokio::time::sleep(Duration::from_secs(1)).await;
        };
        let s = l.engine.facts(&item.input).await?;
        // without a picture the list is only plainer
        let picture = l.engine.picture(&item.input, &s, &item.dir.join("picture.jpg")).await.is_ok();
        self.update(id, |i| {
            i.input = item.input.clone();
            i.source = Some(s);
            i.picture = picture;
        });
        Ok(())
    }

    /// What each video would become, or why it can't.
    pub fn plans(&self, ids: &[String], w: &Wishes) -> HashMap<String, Value> {
        let items = self.items.lock().unwrap();
        let known = items.iter().filter(|i| ids.contains(&i.id)).filter_map(|i| Some((i, i.source.as_ref()?)));
        known
            .map(|(i, s)| {
                let v = match plan(s, w) {
                    Ok(p) => json!({"plan": p}),
                    Err(e) => json!({"error": e}),
                };
                (i.id.clone(), v)
            })
            .collect()
    }

    // --- encoding -------------------------------------------------------------------

    pub fn start(self: &Arc<Self>, ids: &[String], w: &Wishes) {
        for id in ids {
            let Ok(item) = self.get(id) else { continue };
            match item.state {
                "preparing" => self.update(id, |i| i.wanted = Some(w.clone())),
                "waiting" | "working" => {}
                _ if item.source.is_some() => self.launch(id, w.clone()),
                _ => {}
            }
        }
    }

    fn launch(self: &Arc<Self>, id: &str, w: Wishes) {
        let mut job = None;
        self.update(id, |i| {
            i.state = "waiting";
            i.stage = "Waiting its turn".into();
            i.progress = 0.0;
            i.left = None;
            i.error = None;
            i.smaller = None;
            i.job = i.gone.child_token();
            job = Some(i.job.clone());
        });
        let Some(job) = job else { return };
        let (me, id) = (self.clone(), id.to_string());
        tokio::spawn(async move {
            let r = tokio::select! {
                _ = job.cancelled() => Err(Error::Cancelled),
                r = me.shrink(&id, &w) => r,
            };
            // Stop sets the state itself, and a new start may already have changed it
            if job.is_cancelled() {
                return;
            }
            match r {
                Ok(s) => me.update(&id, |i| {
                    i.state = "done";
                    i.stage.clear();
                    i.progress = 1.0;
                    i.left = None;
                    i.smaller = Some(s);
                }),
                Err(e) => me.failed(&id, &e),
            }
        });
    }

    async fn shrink(&self, id: &str, w: &Wishes) -> Result<Smaller> {
        let _turn = self.encoding.acquire().await.expect("never closed");
        let _busy = Busy::new();
        let began = std::time::Instant::now();
        let item = self.get(id)?;
        let s = item.source.clone().ok_or_else(|| Error::User("This video isn't ready yet".into()))?;
        self.update(id, |i| {
            i.state = "working";
            i.stage = "Shrinking".into();
        });
        let l = self.engine().await?.ok_or_else(|| Error::User(format!("FFmpeg is no longer on this {}", util::PC)))?;
        let (_, free) = util::disk_free(&item.dir);
        if free < 200 << 20 {
            return Err(Error::DiskSpace(format!("This {} is almost out of disk space", util::PC)));
        }
        let chip = if w.gpu { self.chip(&w.codec).await? } else { None };
        // a folder for each result: an earlier one can still be on its way into a chat
        let out = item.dir.join(util::new_id());
        std::fs::create_dir_all(&out)?;
        let made = l
            .engine
            .shrink(&item.input, &s, w, chip, &out, |p| {
                self.update(id, |i| {
                    i.progress = p.part;
                    i.left = p.left;
                    // another round is part of keeping to the limit, not a problem
                    i.stage = match w.limit {
                        Some(limit) if p.attempt > 1 => format!("Adjusting to fit under {}", util::human_size(limit as f64)),
                        _ => "Shrinking".into(),
                    };
                })
            })
            .await?;
        let name = name_for(&item.name, &made.plan, w);
        let path = out.join(&name);
        util::replace(&made.file, &path)?;
        if item.shared_by.is_some() {
            crate::guard::mark(&path);
        }
        Ok(Smaller { name, bytes: made.bytes, plan: made.plan, chip: made.chip, seconds: began.elapsed().as_secs_f64(), tries: made.tries, stored: false, path })
    }

    /// Stop an encoding; the video stays on the list.
    pub fn stop(&self, id: &str) -> Result<()> {
        self.get(id)?;
        self.update(id, |i| {
            i.wanted = None;
            if matches!(i.state, "waiting" | "working") {
                i.job.cancel();
                i.state = "ready";
                i.stage.clear();
                i.progress = 0.0;
                i.left = None;
            }
        });
        Ok(())
    }

    // --- results --------------------------------------------------------------------

    /// The finished smaller copy.
    pub fn result(&self, id: &str) -> Result<(PathBuf, String)> {
        let s = self.get(id)?.smaller.filter(|s| s.path.is_file()).ok_or_else(|| Error::User("The smaller copy is no longer there. Shrink the video again.".into()))?;
        Ok((s.path, s.name))
    }

    pub fn picture(&self, id: &str) -> Result<PathBuf> {
        Ok(self.get(id)?.dir.join("picture.jpg"))
    }

    /// Add the smaller copy to SharD, beside the original.
    pub async fn store(&self, lib: &Arc<Library>, id: &str) -> Result<Value> {
        let item = self.get(id)?;
        let (path, name) = self.result(id)?;
        let size = std::fs::metadata(&path)?.len();
        lib.check_disk_space(size)?;
        // its folder may be in the trash by now
        let folder = lib.check_upload_folder(&item.folder_id).unwrap_or_default();
        let (tid, received) = lib.transfers.new_upload_path();
        let to = received.clone();
        crate::engine::cpu(move || std::fs::copy(&path, &to)).await?;
        let job = lib.transfers.upload_from(&tid, &received, &name, size, &folder, "shrink", item.shared_by.clone())?;
        if let Ok(picture) = std::fs::read(self.picture(id)?) {
            let (thumbs, fid) = (lib.thumbs.clone(), util::as_str(job.get("file_id")).to_string());
            crate::engine::cpu(move || thumbs.make(&fid, &picture)).await;
        }
        self.update(id, |i| {
            if let Some(s) = i.smaller.as_mut() {
                s.stored = true;
            }
        });
        Ok(job)
    }

    /// Save the smaller copy where the person chose.
    pub async fn save(&self, lib: &Arc<Library>, id: &str, dest: &Path) -> Result<()> {
        let shared = self.get(id)?.shared_by.is_some();
        let (path, name) = self.result(id)?;
        if dest.file_name().is_none() || !dest.is_absolute() {
            return Err(Error::Invalid("Choose where to save it".into()));
        }
        let to = dest.to_path_buf();
        crate::engine::cpu(move || -> std::io::Result<()> {
            // whole or not at all
            let part = util::with_suffix(&to, &format!(".{}.part", &util::new_id()[..8]));
            let r = std::fs::copy(&path, &part).and_then(|_| util::replace(&part, &to));
            if r.is_err() {
                let _ = std::fs::remove_file(&part);
            }
            r
        })
        .await?;
        if shared {
            crate::guard::mark(dest);
        }
        lib.record("download", &format!("Saved a smaller copy, {}", util::quoted(&name)), json!({}));
        Ok(())
    }

    /// A copy in the folder the phone app lets other apps read, for its share
    /// sheet. Named as `Library::copy_for_player` does, and swept with those.
    pub async fn for_sharing(&self, id: &str, folder: &Path) -> Result<PathBuf> {
        let (path, name) = self.result(id)?;
        let to = folder.join(format!("{} {name}", &util::new_id()[..8]));
        std::fs::create_dir_all(folder)?;
        let made = to.clone();
        // the same bytes under a second name, where the disk can do that
        crate::engine::cpu(move || std::fs::hard_link(&path, &to).or_else(|_| std::fs::copy(&path, &to).map(|_| ()))).await?;
        Ok(made)
    }

    // --- cleaning up ----------------------------------------------------------------

    fn take(&self, which: impl Fn(&Item) -> bool) -> Vec<PathBuf> {
        let mut out = Vec::new();
        self.items.lock().unwrap().retain(|i| {
            let go = which(i);
            if go {
                i.gone.cancel();
                out.push(i.dir.clone());
            }
            !go
        });
        out
    }

    pub async fn remove(&self, id: &str) {
        for d in self.take(|i| i.id == id) {
            delete(d).await;
        }
    }

    /// Everything: on sign-out and when SharD ends.
    pub async fn clear(&self) {
        futures_util::future::join_all(self.take(|_| true).into_iter().map(delete)).await;
    }

    /// Work folders a crash left behind.
    pub fn clean_up(lib: &Library) {
        for e in std::fs::read_dir(&lib.engine.staging_root).into_iter().flatten().flatten() {
            if e.file_name().to_string_lossy().starts_with(WORK_PREFIX) {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }

    /// Looks once an hour, only while there is something on the list.
    fn sweep_later(self: &Arc<Self>) {
        if self.sweeping.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(3600)).await;
                let Some(me) = me.upgrade() else { return };
                let now = util::now();
                for d in me.take(|i| now - i.touched > KEEP_SECONDS && !matches!(i.state, "waiting" | "working")) {
                    delete(d).await;
                }
                let items = me.items.lock().unwrap();
                if items.is_empty() {
                    me.sweeping.store(false, Ordering::SeqCst);
                    return;
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        let (p, w) = (Plan { width: 1280, height: 720, ..Default::default() }, |limit| Wishes { limit, ..Default::default() });
        assert_eq!(name_for("My trip.MOV", &p, &w(Some(20_000_000))), "My trip (20 MB).mp4");
        assert_eq!(name_for("a.b.mkv", &p, &w(Some(7_500_000))), "a.b (7.5 MB).mp4");
        assert_eq!(name_for("clip", &p, &w(None)), "clip (720p).mp4");
        assert_eq!(name_for("clip.mp4", &Plan { copy: true, ..p.clone() }, &w(Some(1))), "clip (clean).mp4");
        assert!(name_for(&"é".repeat(300), &p, &w(None)).ends_with("(720p).mp4"));
    }
}
