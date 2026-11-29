//! YouTube import for personal backup: SharD runs yt-dlp as a separate
//! program (never bundled into SharD.exe), then stores the result like any
//! upload (encrypted pieces on the user's own Discord).
//!
//! yt-dlp, and optionally FFmpeg (higher video quality, MP3/Opus, embedded
//! tags) and Deno (the JavaScript runtime newer yt-dlp needs for YouTube),
//! are found on this PC (SharD's tools folder, then PATH) or fetched on the
//! user's request from the projects' own GitHub releases, checked against
//! the SHA-256 GitHub publishes. Only single YouTube video links are
//! accepted, rewritten to a canonical form before they reach yt-dlp, and
//! passed after `--`, so a link can never become an option.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::Notify;

use crate::error::{Error, Result};
use crate::library::{clean_filename, Library};
use crate::util;

pub const DOWNLOAD_HOSTS: [&str; 3] = ["github.com", "objects.githubusercontent.com", "release-assets.githubusercontent.com"];
pub const KEEP_FINISHED: usize = 50;

/// A helper program SharD can fetch.
pub struct ToolSpec {
    pub key: &'static str,
    pub label: &'static str,
    pub repo: &'static str,
    pub asset: &'static str,
    pub exe: &'static str,
    /// files to take out of a .zip asset (path suffixes); empty = the asset is the exe
    pub from_zip: &'static [&'static str],
    pub max_bytes: u64,
}

pub const YTDLP: ToolSpec =
    ToolSpec { key: "ytdlp", label: "yt-dlp", repo: "yt-dlp/yt-dlp", asset: "yt-dlp.exe", exe: "yt-dlp.exe", from_zip: &[], max_bytes: 80 << 20 };
pub const FFMPEG: ToolSpec = ToolSpec {
    key: "ffmpeg",
    label: "FFmpeg",
    repo: "yt-dlp/FFmpeg-Builds",
    asset: "ffmpeg-master-latest-win64-gpl.zip",
    exe: "ffmpeg.exe",
    from_zip: &["/bin/ffmpeg.exe", "/bin/ffprobe.exe"],
    max_bytes: 400 << 20,
};
pub const DENO: ToolSpec =
    ToolSpec { key: "deno", label: "Deno", repo: "denoland/deno", asset: "deno-x86_64-pc-windows-msvc.zip", exe: "deno.exe", from_zip: &["deno.exe"], max_bytes: 200 << 20 };
pub const TOOLS: [&ToolSpec; 3] = [&YTDLP, &FFMPEG, &DENO];

pub fn spec(key: &str) -> Option<&'static ToolSpec> {
    TOOLS.into_iter().find(|t| t.key == key)
}

fn is_video_id(s: &str) -> bool {
    s.len() == 11 && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

/// A single YouTube video link, rewritten as `https://www.youtube.com/watch?v=ID`.
pub fn youtube_url(input: &str) -> Option<String> {
    let t = input.trim();
    let t = if t.contains("://") { t.to_string() } else { format!("https://{t}") };
    let u = reqwest::Url::parse(&t).ok()?;
    if u.scheme() != "https" && u.scheme() != "http" {
        return None;
    }
    let host = u.host_str()?.to_lowercase();
    let segs: Vec<&str> = u.path_segments().map(|s| s.filter(|x| !x.is_empty()).collect()).unwrap_or_default();
    let id = match host.as_str() {
        "youtu.be" => segs.first().map(|s| s.to_string()),
        "youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com" | "youtube-nocookie.com" | "www.youtube-nocookie.com" => {
            match segs.as_slice() {
                ["watch"] => u.query_pairs().find(|(k, _)| k == "v").map(|(_, v)| v.to_string()),
                ["shorts" | "live" | "embed" | "v", id, ..] => Some(id.to_string()),
                _ => None,
            }
        }
        _ => None,
    }?;
    is_video_id(&id).then(|| format!("https://www.youtube.com/watch?v={id}"))
}

/// What the person asked for.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Want {
    /// "video" or "audio"
    pub mode: String,
    /// video: best, 2160, 1440, 1080, 720, 480, 360; audio: m4a, opus, mp3
    pub quality: String,
}

impl Want {
    pub fn check(&self, has_ffmpeg: bool) -> Result<()> {
        match (self.mode.as_str(), self.quality.as_str()) {
            ("video", "best" | "2160" | "1440" | "1080" | "720" | "480" | "360") => Ok(()),
            ("audio", "m4a") => Ok(()),
            ("audio", "opus" | "mp3") if has_ffmpeg => Ok(()),
            ("audio", "opus" | "mp3") => Err(Error::User("Opus and MP3 need FFmpeg. Get FFmpeg in Import, or choose M4A.".into())),
            _ => Err(Error::Invalid("Unknown quality".into())),
        }
    }
}

pub const TEMPLATE_VIDEO: &str = "%(title).150B [%(id)s].%(ext)s";
pub const TEMPLATE_AUDIO: &str = "%(artist,creator,uploader).80B - %(track,title).150B.%(ext)s";

/// yt-dlp's arguments (the link goes after `--`, added by the caller).
pub fn build_args(want: &Want, ffmpeg: Option<&Path>, js: Option<&str>, max_bytes: u64) -> Vec<String> {
    let mut a: Vec<String> = [
        "--ignore-config", "--no-playlist", "--newline", "--no-mtime", "--windows-filenames", "--no-simulate", "--write-thumbnail",
        "--progress-template", "download:SHARDP %(progress.downloaded_bytes)s %(progress.total_bytes)s %(progress.total_bytes_estimate)s",
        "--print", "before_dl:SHARDI %(format_id)j %(title)j",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    a.extend(["--max-filesize".into(), max_bytes.to_string()]);
    if let Some(f) = ffmpeg {
        a.extend(["--ffmpeg-location".into(), f.to_string_lossy().to_string(), "--convert-thumbnails".into(), "jpg".into(), "--embed-metadata".into()]);
    }
    if let Some(j) = js {
        a.extend(["--js-runtimes".into(), j.to_string()]);
    }
    let mut push = |x: &[&str]| a.extend(x.iter().map(|s| s.to_string()));
    if want.mode == "audio" {
        push(&["-o", TEMPLATE_AUDIO]);
        match (want.quality.as_str(), ffmpeg.is_some()) {
            ("m4a", false) => push(&["-f", "ba[ext=m4a]/b[ext=mp4]"]),
            ("m4a", true) => push(&["-f", "ba[ext=m4a]/ba", "-x", "--audio-format", "m4a", "--embed-thumbnail"]),
            ("opus", _) => push(&["-f", "ba[acodec=opus]/ba", "-x", "--audio-format", "opus", "--embed-thumbnail"]),
            _ => push(&["-f", "ba", "-x", "--audio-format", "mp3", "--audio-quality", "0", "--embed-thumbnail"]),
        }
    } else {
        push(&["-o", TEMPLATE_VIDEO]);
        let h = if want.quality == "best" { None } else { Some(want.quality.clone()) };
        if ffmpeg.is_some() {
            let sort = match &h {
                Some(h) => format!("res:{h},vcodec:h264,acodec:aac"),
                None => "res,vcodec:h264,acodec:aac".into(),
            };
            a.extend(["-f".into(), "bv*+ba/b".into(), "-S".into(), sort, "--merge-output-format".into(), "mp4".into(), "--embed-chapters".into()]);
        } else {
            // without FFmpeg only files that already hold video and sound
            let f = match &h {
                Some(h) => format!("b[height<={h}][ext=mp4]/b[height<={h}]/b"),
                None => "b[ext=mp4]/b".into(),
            };
            a.extend(["-f".into(), f]);
        }
    }
    a
}

/// "2025.11.12" from `yt-dlp --version`; newer than 2025.11 knows --js-runtimes.
pub fn knows_js_runtimes(version: &str) -> bool {
    let v = version.trim();
    v.len() >= 7 && v[..7].bytes().enumerate().all(|(i, c)| if i == 4 { c == b'.' } else { c.is_ascii_digit() }) && &v[..7] >= "2025.11"
}

// --- tools ---------------------------------------------------------------------------

#[derive(Default, Clone, Serialize)]
pub struct Fetching {
    pub tool: String,
    pub done: u64,
    pub total: u64,
    pub error: Option<String>,
}

pub struct Tools {
    pub dir: PathBuf,
    pub api: String,
    pub download_hosts: Vec<String>,
    pub require_https: bool,
    http: reqwest::Client,
    pub fetching: Mutex<Option<Fetching>>,
    /// tests point SharD at a stand-in yt-dlp
    pub ytdlp_override: Mutex<Option<PathBuf>>,
    pub search_path: bool,
    versions: Mutex<HashMap<PathBuf, (i128, String)>>,
}

fn on_path(exe: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(exe)).find(|p| p.is_file())
}

impl Tools {
    pub fn new(dir: &Path) -> Tools {
        Tools {
            dir: dir.to_path_buf(),
            api: "https://api.github.com".into(),
            download_hosts: DOWNLOAD_HOSTS.iter().map(|s| s.to_string()).collect(),
            require_https: true,
            http: reqwest::Client::builder().user_agent(format!("SharD/{}", crate::VERSION)).connect_timeout(Duration::from_secs(20)).build().expect("HTTP client"),
            fetching: Mutex::new(None),
            ytdlp_override: Mutex::new(None),
            search_path: true,
            versions: Mutex::new(HashMap::new()),
        }
    }

    /// SharD's own copy first, then one the person installed (PATH).
    pub fn find(&self, t: &ToolSpec) -> Option<PathBuf> {
        if t.key == "ytdlp" {
            if let Some(p) = self.ytdlp_override.lock().unwrap().clone() {
                return p.is_file().then_some(p);
            }
        }
        let own = self.dir.join(t.exe);
        if own.is_file() {
            return Some(own);
        }
        if self.search_path {
            return on_path(t.exe);
        }
        None
    }

    pub fn ffmpeg_dir(&self) -> Option<PathBuf> {
        self.find(&FFMPEG).and_then(|p| p.parent().map(|d| d.to_path_buf()))
    }

    /// The `--js-runtimes` value for yt-dlp: Deno, else Node.js on PATH.
    pub fn js_runtime(&self) -> Option<String> {
        if let Some(d) = self.find(&DENO) {
            return Some(format!("deno:{}", d.to_string_lossy()));
        }
        if self.search_path {
            if let Some(n) = on_path("node.exe") {
                return Some(format!("node:{}", n.to_string_lossy()));
            }
        }
        None
    }

    pub async fn version(&self, exe: &Path) -> Option<String> {
        let stamp = std::fs::metadata(exe).ok().map(|m| util::mtime_ns(&m)).unwrap_or(0);
        if let Some((s, v)) = self.versions.lock().unwrap().get(exe) {
            if *s == stamp {
                return Some(v.clone());
            }
        }
        let mut cmd = tokio::process::Command::new(exe);
        cmd.arg("--version").stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).kill_on_drop(true);
        no_window(&mut cmd);
        let out = tokio::time::timeout(Duration::from_secs(30), cmd.output()).await.ok()?.ok()?;
        let v: String = String::from_utf8_lossy(&out.stdout).lines().next().unwrap_or("").trim().chars().take(40).collect();
        if v.is_empty() {
            return None;
        }
        self.versions.lock().unwrap().insert(exe.to_path_buf(), (stamp, v.clone()));
        Some(v)
    }

    pub async fn status(&self) -> Value {
        let y = self.find(&YTDLP);
        let version = match &y {
            Some(p) => self.version(p).await,
            None => None,
        };
        let own = |t: &ToolSpec| self.find(t).is_some_and(|p| p.starts_with(&self.dir));
        json!({
            "ytdlp": y.as_ref().map(|p| json!({"path": p.to_string_lossy(), "version": version, "own": own(&YTDLP)})),
            "ffmpeg": self.find(&FFMPEG).map(|p| json!({"path": p.to_string_lossy(), "own": own(&FFMPEG)})),
            "deno": self.find(&DENO).map(|p| json!({"path": p.to_string_lossy(), "own": own(&DENO)})),
            "node": self.find(&DENO).is_none() && self.js_runtime().is_some(),
            "fetching": self.fetching.lock().unwrap().clone(),
            "dir": self.dir.to_string_lossy(),
        })
    }

    fn host_ok(&self, url: &str) -> bool {
        reqwest::Url::parse(url).is_ok_and(|u| (u.scheme() == "https" || !self.require_https) && u.host_str().is_some_and(|h| self.download_hosts.iter().any(|x| x == h)))
    }

    /// Start fetching `t` in the background (one fetch at a time).
    pub fn start_fetch(self: &Arc<Self>, t: &'static ToolSpec) -> Result<()> {
        {
            let mut f = self.fetching.lock().unwrap();
            if f.as_ref().is_some_and(|x| x.error.is_none()) {
                return Err(Error::User("Another download is already running".into()));
            }
            *f = Some(Fetching { tool: t.key.into(), ..Default::default() });
        }
        let me = self.clone();
        tokio::spawn(async move {
            let r = me.fetch(t).await;
            let mut f = me.fetching.lock().unwrap();
            match r {
                Ok(()) => {
                    crate::log_info!("Fetched {} into {}", t.label, me.dir.display());
                    *f = None;
                }
                Err(e) => {
                    crate::log_warn!("Fetching {} failed: {e}", t.label);
                    if let Some(x) = f.as_mut() {
                        x.error = Some(e.to_string());
                    }
                }
            }
        });
        Ok(())
    }

    /// Fetch every tool not already on this PC, one after another (the setup
    /// wizard's optional "media tools" step runs this through
    /// `SharD.exe --get-media-tools`). A failed tool doesn't stop the others;
    /// the first error is returned.
    pub async fn fetch_missing(&self) -> Result<()> {
        let mut first = None;
        for t in TOOLS {
            if self.find(t).is_none() {
                match self.fetch(t).await {
                    Ok(()) => crate::log_info!("Fetched {} into {}", t.label, self.dir.display()),
                    Err(e) => {
                        crate::log_warn!("Fetching {} failed: {e}", t.label);
                        first.get_or_insert(e);
                    }
                }
            }
        }
        first.map_or(Ok(()), Err)
    }

    async fn fetch(&self, t: &ToolSpec) -> Result<()> {
        let fail = |m: &str| Error::User(format!("{}: {m}", t.label));
        let url = format!("{}/repos/{}/releases/latest", self.api, t.repo);
        let r = self.http.get(&url).header("Accept", "application/vnd.github+json").timeout(Duration::from_secs(30)).send().await.map_err(|_| fail("couldn't reach GitHub"))?;
        if r.status().as_u16() != 200 {
            return Err(fail(&format!("GitHub answered {}", r.status().as_u16())));
        }
        let rel: Value = r.json().await.map_err(|_| fail("GitHub's answer was unreadable"))?;
        let asset = rel["assets"].as_array().and_then(|a| a.iter().find(|x| x["name"].as_str() == Some(t.asset))).cloned().ok_or_else(|| fail("the release has no Windows download"))?;
        let sha = asset["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).filter(|h| util::is_hex(h, 64)).ok_or_else(|| fail("GitHub published no checksum, so it wasn't installed"))?.to_string();
        let size = asset["size"].as_u64().unwrap_or(0);
        if size == 0 || size > t.max_bytes {
            return Err(fail("unexpected download size"));
        }
        let dl = asset["browser_download_url"].as_str().unwrap_or("").to_string();
        if !self.host_ok(&dl) {
            return Err(fail("unexpected download address"));
        }
        std::fs::create_dir_all(&self.dir)?;
        let part = self.dir.join(format!(".{}.part", t.asset));
        let res = async {
            self.download(&dl, &part, size, &sha).await?;
            if t.from_zip.is_empty() {
                util::replace(&part, &self.dir.join(t.exe))?;
                Ok(())
            } else {
                let (dir, part2, wanted) = (self.dir.clone(), part.clone(), t.from_zip);
                crate::engine::cpu(move || unzip(&part2, &dir, wanted)).await
            }
        }
        .await;
        let _ = std::fs::remove_file(&part);
        res
    }

    async fn download(&self, url: &str, dest: &Path, size: u64, sha: &str) -> Result<()> {
        use std::io::Write;
        let mut r = self.http.get(url).timeout(Duration::from_secs(1800)).send().await.map_err(|_| Error::User("The download was interrupted".into()))?;
        if r.status().as_u16() != 200 || !self.host_ok(r.url().as_str()) {
            return Err(Error::User(format!("The download failed ({})", r.status().as_u16())));
        }
        let mut out = std::fs::File::create(dest)?;
        let mut h = Sha256::new();
        let mut got = 0u64;
        if let Some(f) = self.fetching.lock().unwrap().as_mut() {
            f.total = size;
        }
        while let Some(block) = r.chunk().await.map_err(|_| Error::User("The download was interrupted".into()))? {
            got += block.len() as u64;
            if got > size {
                return Err(Error::User("The download is larger than GitHub said".into()));
            }
            h.update(&block);
            out.write_all(&block)?;
            if let Some(f) = self.fetching.lock().unwrap().as_mut() {
                f.done = got;
            }
        }
        out.sync_all()?;
        if got != size || hex::encode(h.finalize()) != sha {
            return Err(Error::User("The download didn't match its checksum, so it wasn't installed".into()));
        }
        Ok(())
    }

    /// Remove SharD's own copy (one on PATH stays).
    pub fn remove(&self, t: &ToolSpec) -> Result<()> {
        let mut names = vec![t.exe.to_string()];
        names.extend(t.from_zip.iter().filter_map(|z| z.rsplit('/').next()).map(|s| s.to_string()));
        for n in names {
            let p = self.dir.join(n);
            if p.is_file() {
                std::fs::remove_file(p)?;
            }
        }
        Ok(())
    }
}

/// Take the wanted files (by path suffix) out of a zip, nothing else.
fn unzip(zip: &Path, dir: &Path, wanted: &[&str]) -> Result<()> {
    let f = std::fs::File::open(zip)?;
    let mut z = zip::ZipArchive::new(f).map_err(|e| Error::User(format!("The download isn't a readable zip: {e}")))?;
    let mut found = 0;
    for i in 0..z.len() {
        let mut e = z.by_index(i).map_err(|e| Error::User(e.to_string()))?;
        let name = e.name().replace('\\', "/");
        let Some(w) = wanted.iter().find(|w| name == *w.trim_start_matches('/') || name.ends_with(*w)) else { continue };
        let base = w.rsplit('/').next().unwrap_or(w);
        if e.size() > 500 << 20 {
            return Err(Error::User("A file in the download is too large".into()));
        }
        let tmp = dir.join(format!(".{base}.part"));
        {
            let mut out = std::fs::File::create(&tmp)?;
            std::io::copy(&mut (&mut e).take(500 << 20), &mut out)?;
            out.sync_all()?;
        }
        util::replace(&tmp, &dir.join(base))?;
        found += 1;
    }
    if found < wanted.len() {
        return Err(Error::User("The download didn't contain the expected program".into()));
    }
    Ok(())
}

#[cfg(windows)]
fn no_window(cmd: &mut tokio::process::Command) {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}
#[cfg(not(windows))]
fn no_window(_: &mut tokio::process::Command) {}

use std::io::Read as _;

// --- imports ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize)]
pub struct Import {
    pub id: String,
    pub url: String,
    pub mode: String,
    pub quality: String,
    pub folder_id: String,
    /// queued, downloading, processing, storing, done, failed, cancelled
    pub state: String,
    pub title: String,
    pub stage: String,
    /// 0..1 of the download
    pub progress: f64,
    pub error: Option<String>,
    /// the upload job that stores it, once handed over
    pub transfer_id: String,
    pub file_id: String,
    pub created_at: f64,
}

struct Running {
    cancel: Arc<Notify>,
    cancelled: Arc<AtomicBool>,
}

pub struct Importer {
    pub tools: Arc<Tools>,
    jobs: Mutex<Vec<Import>>,
    libs: Mutex<HashMap<String, Weak<Library>>>,
    running: Mutex<HashMap<String, Running>>,
    worker: AtomicBool,
    wake: Notify,
}

const ACTIVE: [&str; 4] = ["queued", "downloading", "processing", "storing"];

impl Importer {
    pub fn new(tools: Arc<Tools>) -> Importer {
        Importer {
            tools,
            jobs: Mutex::new(Vec::new()),
            libs: Mutex::new(HashMap::new()),
            running: Mutex::new(HashMap::new()),
            worker: AtomicBool::new(false),
            wake: Notify::new(),
        }
    }

    pub fn list(&self) -> Vec<Import> {
        self.jobs.lock().unwrap().iter().rev().cloned().collect()
    }

    fn update(&self, id: &str, f: impl FnOnce(&mut Import)) {
        if let Some(j) = self.jobs.lock().unwrap().iter_mut().find(|j| j.id == id) {
            f(j);
        }
    }

    pub fn start(self: &Arc<Self>, lib: &Arc<Library>, link: &str, want: Want, folder_id: &str) -> Result<Import> {
        let url = youtube_url(link).ok_or_else(|| Error::User("That isn't a link to one YouTube video".into()))?;
        if self.tools.find(&YTDLP).is_none() {
            return Err(Error::User("yt-dlp isn't on this PC yet. Choose Get yt-dlp first.".into()));
        }
        want.check(self.tools.ffmpeg_dir().is_some())?;
        lib.check_upload_folder(folder_id)?;
        let job = Import {
            id: util::new_id(),
            url,
            mode: want.mode,
            quality: want.quality,
            folder_id: folder_id.into(),
            state: "queued".into(),
            title: String::new(),
            stage: "Waiting".into(),
            progress: 0.0,
            error: None,
            transfer_id: String::new(),
            file_id: String::new(),
            created_at: util::now(),
        };
        {
            let mut jobs = self.jobs.lock().unwrap();
            let done: Vec<usize> = jobs.iter().enumerate().filter(|(_, j)| !ACTIVE.contains(&j.state.as_str())).map(|(i, _)| i).collect();
            if done.len() > KEEP_FINISHED {
                let drop: std::collections::HashSet<usize> = done[..done.len() - KEEP_FINISHED].iter().copied().collect();
                let mut i = 0;
                jobs.retain(|_| {
                    let keep = !drop.contains(&i);
                    i += 1;
                    keep
                });
            }
            jobs.push(job.clone());
        }
        self.libs.lock().unwrap().insert(job.id.clone(), Arc::downgrade(lib));
        self.ensure_worker();
        self.wake.notify_one();
        Ok(job)
    }

    pub fn cancel(&self, id: &str) -> Result<Import> {
        let mut found = None;
        self.update(id, |j| {
            if j.state == "queued" {
                j.state = "cancelled".into();
                j.stage = "Cancelled".into();
            }
            found = Some(j.clone());
        });
        if let Some(r) = self.running.lock().unwrap().get(id) {
            r.cancelled.store(true, Ordering::SeqCst);
            r.cancel.notify_waiters();
            r.cancel.notify_one();
        }
        found.ok_or_else(|| Error::NotFound("import".into()))
    }

    pub fn clear(&self) {
        self.jobs.lock().unwrap().retain(|j| ACTIVE.contains(&j.state.as_str()));
    }

    fn ensure_worker(self: &Arc<Self>) {
        if self.worker.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = self.clone();
        tokio::spawn(async move {
            loop {
                let next = me.jobs.lock().unwrap().iter().find(|j| j.state == "queued").cloned();
                let Some(job) = next else {
                    if tokio::time::timeout(Duration::from_secs(60), me.wake.notified()).await.is_err() {
                        // idle: stop, a new import starts the worker again
                        me.worker.store(false, Ordering::SeqCst);
                        if me.jobs.lock().unwrap().iter().any(|j| j.state == "queued") && !me.worker.swap(true, Ordering::SeqCst) {
                            continue;
                        }
                        return;
                    }
                    continue;
                };
                let lib = me.libs.lock().unwrap().get(&job.id).and_then(|w| w.upgrade());
                let r = match lib {
                    Some(lib) => me.run(&lib, &job).await,
                    None => Err(Error::NotSignedIn),
                };
                me.running.lock().unwrap().remove(&job.id);
                me.libs.lock().unwrap().remove(&job.id);
                match r {
                    Ok(()) => {}
                    Err(Error::Cancelled) => me.update(&job.id, |j| {
                        j.state = "cancelled".into();
                        j.stage = "Cancelled".into();
                    }),
                    Err(e) => {
                        crate::log_warn!("YouTube import failed: {e}");
                        me.update(&job.id, |j| {
                            j.state = "failed".into();
                            j.stage = "Failed".into();
                            j.error = Some(e.to_string());
                        })
                    }
                }
            }
        });
    }

    async fn run(&self, lib: &Arc<Library>, job: &Import) -> Result<()> {
        let exe = self.tools.find(&YTDLP).ok_or_else(|| Error::User("yt-dlp is no longer on this PC".into()))?;
        let ffmpeg = self.tools.ffmpeg_dir();
        let want = Want { mode: job.mode.clone(), quality: job.quality.clone() };
        want.check(ffmpeg.is_some())?;
        let version = self.tools.version(&exe).await.unwrap_or_default();
        let js = if knows_js_runtimes(&version) { self.tools.js_runtime() } else { None };
        let work = lib.engine.staging_root.join(format!(".yt-{}", &job.id[..12]));
        let _ = std::fs::remove_dir_all(&work);
        std::fs::create_dir_all(&work)?;
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(work.clone());
        let (free_total, free) = util::disk_free(&lib.engine.staging_root);
        let _ = free_total;
        let max = (5u64 << 30).min(free.saturating_sub(1 << 30) / 2).max(1);

        let mut cmd = tokio::process::Command::new(&exe);
        cmd.args(build_args(&want, ffmpeg.as_deref(), js.as_deref(), max))
            .arg("--")
            .arg(&job.url)
            .current_dir(&work)
            .env("PYTHONIOENCODING", "utf-8")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        no_window(&mut cmd);
        let cancel = Arc::new(Notify::new());
        let cancelled = Arc::new(AtomicBool::new(false));
        self.running.lock().unwrap().insert(job.id.clone(), Running { cancel: cancel.clone(), cancelled: cancelled.clone() });
        if self.jobs.lock().unwrap().iter().any(|j| j.id == job.id && j.state == "cancelled") {
            return Err(Error::Cancelled);
        }
        self.update(&job.id, |j| {
            j.state = "downloading".into();
            j.stage = "Asking YouTube".into();
        });
        let mut child = cmd.spawn().map_err(|e| Error::User(format!("yt-dlp didn't start: {e}")))?;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(bool, String)>();
        for (err, pipe) in [(false, child.stdout.take().map(|p| Box::new(p) as Box<dyn tokio::io::AsyncRead + Unpin + Send>)), (true, child.stderr.take().map(|p| Box::new(p) as Box<dyn tokio::io::AsyncRead + Unpin + Send>))] {
            if let Some(p) = pipe {
                let tx = tx.clone();
                tokio::spawn(async move {
                    let mut lines = BufReader::new(p).lines();
                    while let Ok(Some(l)) = lines.next_line().await {
                        if tx.send((err, l)).is_err() {
                            break;
                        }
                    }
                });
            }
        }
        drop(tx);
        let mut parts = 1usize;
        let mut part = 0usize;
        let mut errors: Vec<String> = Vec::new();
        let status = loop {
            tokio::select! {
                line = rx.recv() => {
                    let Some((is_err, l)) = line else {
                        break child.wait().await?;
                    };
                    self.parse_line(&job.id, &l, is_err, &mut parts, &mut part, &mut errors);
                }
                _ = cancel.notified() => {
                    if cancelled.load(Ordering::SeqCst) {
                        let _ = child.kill().await;
                        return Err(Error::Cancelled);
                    }
                }
            }
        };
        if cancelled.load(Ordering::SeqCst) {
            return Err(Error::Cancelled);
        }
        if !status.success() {
            let msg = errors.last().cloned().unwrap_or_else(|| format!("yt-dlp stopped ({status})"));
            return Err(Error::User(friendly(&msg)));
        }
        self.update(&job.id, |j| {
            j.state = "storing".into();
            j.stage = "Storing in SharD".into();
            j.progress = 1.0;
        });
        let (media, thumb) = pick_outputs(&work).ok_or_else(|| Error::User("yt-dlp finished but left no file (it may be over the size limit)".into()))?;
        let name = final_name(media.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default().as_str(), &job.mode);
        let size = std::fs::metadata(&media)?.len();
        lib.check_disk_space(size)?;
        let (tid, recv) = lib.transfers.new_upload_path();
        if util::replace(&media, &recv).is_err() {
            std::fs::copy(&media, &recv)?;
        }
        let started = lib.transfers.upload(&tid, &recv, &name, size, &job.folder_id, "youtube")?;
        let file_id = util::as_str(started.get("file_id")).to_string();
        if let Some(t) = thumb {
            if let Ok(b) = std::fs::read(&t) {
                let audio = job.mode == "audio";
                let (thumbs, fid) = (lib.thumbs.clone(), file_id.clone());
                crate::engine::cpu(move || {
                    let pic = if audio { super::square(&b).unwrap_or(b) } else { b };
                    thumbs.make(&fid, &pic)
                })
                .await;
            }
        }
        self.update(&job.id, |j| {
            j.state = "done".into();
            j.stage = "Uploading (see Transfers)".into();
            j.transfer_id = tid.clone();
            j.file_id = file_id.clone();
            if j.title.is_empty() {
                j.title = name.clone();
            }
        });
        Ok(())
    }

    fn parse_line(&self, id: &str, l: &str, is_err: bool, parts: &mut usize, part: &mut usize, errors: &mut Vec<String>) {
        let l = l.trim();
        if is_err {
            if l.starts_with("ERROR:") {
                errors.push(l.trim_start_matches("ERROR:").trim().chars().take(400).collect());
            }
            return;
        }
        if let Some(rest) = l.strip_prefix("SHARDI ") {
            // two JSON strings: format id, title
            let mut de = serde_json::Deserializer::from_str(rest).into_iter::<Value>();
            let fmt = de.next().and_then(|v| v.ok()).and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
            let title = de.next().and_then(|v| v.ok()).and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
            *parts = fmt.matches('+').count() + 1;
            let title: String = title.chars().filter(|c| !c.is_control()).take(300).collect();
            self.update(id, |j| {
                j.title = title;
                j.stage = if *parts > 1 { "Downloading video".into() } else { "Downloading".into() };
            });
        } else if let Some(rest) = l.strip_prefix("SHARDP ") {
            let n: Vec<Option<f64>> = rest.split_whitespace().map(|x| x.parse::<f64>().ok()).collect();
            let done = n.first().copied().flatten().unwrap_or(0.0);
            let total = n.get(1).copied().flatten().or(n.get(2).copied().flatten()).unwrap_or(0.0);
            if total > 0.0 {
                let frac = (done / total).clamp(0.0, 1.0);
                let p = (part.saturating_sub(1).min(*parts - 1) as f64 + frac) / *parts as f64;
                self.update(id, |j| j.progress = (p * 0.96).max(j.progress));
            }
        } else if l.starts_with("[download] Destination:") {
            *part += 1; // the n-th file being downloaded
            if *parts > 1 {
                let second = *part >= 2;
                self.update(id, |j| j.stage = if second { "Downloading audio".into() } else { "Downloading video".into() });
            }
        } else if l.starts_with("[Merger]") || l.starts_with("[ExtractAudio]") || l.starts_with("[EmbedThumbnail]") || l.starts_with("[Metadata]") || l.starts_with("[VideoConvertor]") {
            self.update(id, |j| {
                j.state = "processing".into();
                j.stage = if l.starts_with("[Merger]") { "Joining video and sound".into() } else { "Finishing".into() };
                j.progress = j.progress.max(0.97);
            });
        }
    }
}

/// yt-dlp's errors, shorter.
fn friendly(msg: &str) -> String {
    let m = msg.to_lowercase();
    if m.contains("sign in to confirm") {
        "YouTube asked to confirm you're not a bot. Try again later, or update yt-dlp.".into()
    } else if m.contains("private video") || m.contains("video unavailable") {
        "That video is private or unavailable".into()
    } else if m.contains("requested format is not available") {
        "That quality isn't available for this video. Try a lower one.".into()
    } else if m.contains("larger than max-filesize") || m.contains("file is larger than") {
        "The video is larger than SharD's import limit".into()
    } else {
        format!("yt-dlp: {}", msg.chars().take(300).collect::<String>())
    }
}

const SKIP_EXT: [&str; 10] = ["jpg", "jpeg", "png", "webp", "json", "part", "ytdl", "vtt", "srt", "temp"];
const THUMB_EXT: [&str; 4] = ["jpg", "jpeg", "png", "webp"];

/// The downloaded file (the largest that isn't a picture or leftover) and its thumbnail.
pub fn pick_outputs(dir: &Path) -> Option<(PathBuf, Option<PathBuf>)> {
    let mut media: Option<(u64, PathBuf)> = None;
    let mut thumb = None;
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        let p = e.path();
        if !p.is_file() {
            continue;
        }
        let ext = p.extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default();
        if THUMB_EXT.contains(&ext.as_str()) {
            thumb = Some(p);
            continue;
        }
        if SKIP_EXT.contains(&ext.as_str()) || p.to_string_lossy().contains(".part") {
            continue;
        }
        let n = e.metadata().map(|m| m.len()).unwrap_or(0);
        if n > 0 && media.as_ref().is_none_or(|(m, _)| n > *m) {
            media = Some((n, p));
        }
    }
    media.map(|(_, p)| (p, thumb))
}

/// "Title [abc123DEF45].mp4" -> "Title.mp4"; "Artist - Topic - Song.m4a" -> "Artist - Song.m4a".
pub fn final_name(file: &str, mode: &str) -> String {
    let (stem, ext) = match file.rfind('.') {
        Some(i) => (&file[..i], &file[i..]),
        None => (file, ""),
    };
    let mut stem = stem.trim().to_string();
    if let Some(i) = stem.rfind(" [") {
        if stem.ends_with(']') && is_video_id(&stem[i + 2..stem.len() - 1]) {
            stem.truncate(i);
        }
    }
    if mode == "audio" {
        stem = stem.replacen(" - Topic - ", " - ", 1);
    }
    clean_filename(&format!("{}{}", stem.trim(), ext))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links() {
        let c = Some("https://www.youtube.com/watch?v=dQw4w9WgXcQ".to_string());
        assert_eq!(youtube_url("https://www.youtube.com/watch?v=dQw4w9WgXcQ&list=PL123&t=4"), c);
        assert_eq!(youtube_url("youtu.be/dQw4w9WgXcQ?si=abc"), c);
        assert_eq!(youtube_url("https://m.youtube.com/shorts/dQw4w9WgXcQ"), c);
        assert_eq!(youtube_url("https://music.youtube.com/watch?v=dQw4w9WgXcQ"), c);
        assert_eq!(youtube_url(" https://youtube.com/live/dQw4w9WgXcQ "), c);
        assert_eq!(youtube_url("https://www.youtube.com/playlist?list=PL123"), None);
        assert_eq!(youtube_url("https://evil.example/watch?v=dQw4w9WgXcQ"), None);
        assert_eq!(youtube_url("https://youtube.com.evil.example/watch?v=dQw4w9WgXcQ"), None);
        assert_eq!(youtube_url("--exec calc"), None);
        assert_eq!(youtube_url("https://www.youtube.com/watch?v=--exec=calc"), None);
        assert_eq!(youtube_url("file:///C:/x"), None);
    }

    #[test]
    fn arguments() {
        let v = |q: &str| Want { mode: "video".into(), quality: q.into() };
        let a = build_args(&v("720"), None, None, 1000);
        assert!(a.windows(2).any(|w| w[0] == "-f" && w[1] == "b[height<=720][ext=mp4]/b[height<=720]/b"));
        assert!(a.contains(&"--ignore-config".to_string()) && a.contains(&"--no-playlist".to_string()));
        assert!(!a.iter().any(|x| x == "--exec"));
        let a = build_args(&v("1080"), Some(Path::new("C:/ff")), Some("deno:C:/d/deno.exe"), 1000);
        assert!(a.windows(2).any(|w| w[0] == "-S" && w[1] == "res:1080,vcodec:h264,acodec:aac"));
        assert!(a.windows(2).any(|w| w[0] == "--merge-output-format" && w[1] == "mp4"));
        assert!(a.windows(2).any(|w| w[0] == "--js-runtimes" && w[1] == "deno:C:/d/deno.exe"));
        let au = Want { mode: "audio".into(), quality: "m4a".into() };
        assert!(build_args(&au, None, None, 1).windows(2).any(|w| w[0] == "-f" && w[1] == "ba[ext=m4a]/b[ext=mp4]"));
        assert!(Want { mode: "audio".into(), quality: "mp3".into() }.check(false).is_err());
        assert!(Want { mode: "audio".into(), quality: "mp3".into() }.check(true).is_ok());
        assert!(v("999").check(true).is_err());
        assert!(knows_js_runtimes("2025.11.12") && knows_js_runtimes("2026.01.02") && !knows_js_runtimes("2024.12.23") && !knows_js_runtimes("x"));
    }

    #[test]
    fn names_and_outputs() {
        assert_eq!(final_name("My Video [dQw4w9WgXcQ].mp4", "video"), "My Video.mp4");
        assert_eq!(final_name("Band - Topic - Song.m4a", "audio"), "Band - Song.m4a");
        assert_eq!(final_name("a/b:c [x].mp4", "video"), "b_c [x].mp4");
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("x.webp"), b"img").unwrap();
        std::fs::write(d.path().join("x.mp4"), b"video bytes").unwrap();
        std::fs::write(d.path().join("x.f137.mp4.part"), b"leftover leftover").unwrap();
        let (m, t) = pick_outputs(d.path()).unwrap();
        assert!(m.ends_with("x.mp4") && t.unwrap().ends_with("x.webp"));
    }
}
