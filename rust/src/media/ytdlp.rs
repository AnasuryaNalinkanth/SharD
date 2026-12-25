//! YouTube import for personal backup: SharD runs yt-dlp as a separate
//! program (never bundled into SharD), then stores the result like any
//! upload (encrypted pieces on the user's own Discord).
//!
//! yt-dlp, and optionally FFmpeg (higher video quality, MP3/Opus, embedded
//! tags) and Deno (the JavaScript runtime newer yt-dlp needs for YouTube),
//! are found on this PC (SharD's tools folder, then PATH) or fetched on the
//! user's request from the projects' own GitHub releases, checked against
//! the SHA-256 GitHub publishes. Only YouTube links are accepted (one video,
//! a playlist, or a YouTube Music album), rewritten to a canonical form
//! before they reach yt-dlp, and passed after `--`, so a link can never
//! become an option. Songs from an album or playlist are filed into
//! Music/Artist/Album folders and tagged with album, artist and track number.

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
    /// the release file's name; one `*` stands for a version number
    pub asset: &'static str,
    pub exe: &'static str,
    /// what makes it print its version and end
    pub version_arg: &'static str,
    /// files to take out of a .zip asset (path suffixes), or out of a .tar.xz
    /// (whole names, macOS only); empty = the asset is the exe
    pub from_archive: &'static [&'static str],
    pub max_bytes: u64,
}

#[cfg(not(target_os = "macos"))]
mod specs {
    use super::ToolSpec;
    pub const YTDLP: ToolSpec =
        ToolSpec { key: "ytdlp", label: "yt-dlp", repo: "yt-dlp/yt-dlp", asset: "yt-dlp.exe", exe: "yt-dlp.exe", version_arg: "--version", from_archive: &[], max_bytes: 80 << 20 };
    pub const FFMPEG: ToolSpec = ToolSpec {
        key: "ffmpeg",
        label: "FFmpeg",
        repo: "yt-dlp/FFmpeg-Builds",
        asset: "ffmpeg-master-latest-win64-gpl.zip",
        exe: "ffmpeg.exe",
        version_arg: "-version",
        from_archive: &["/bin/ffmpeg.exe", "/bin/ffprobe.exe"],
        max_bytes: 400 << 20,
    };
    pub const DENO: ToolSpec = ToolSpec {
        key: "deno",
        label: "Deno",
        repo: "denoland/deno",
        asset: "deno-x86_64-pc-windows-msvc.zip",
        exe: "deno.exe",
        version_arg: "--version",
        from_archive: &["deno.exe"],
        max_bytes: 200 << 20,
    };
    pub const NODE_EXE: &str = "node.exe";
}

/// The Mac builds. Each half of the universal app asks for its own chip's.
#[cfg(target_os = "macos")]
mod specs {
    use super::ToolSpec;
    const ARM: bool = cfg!(target_arch = "aarch64");
    pub const YTDLP: ToolSpec =
        ToolSpec { key: "ytdlp", label: "yt-dlp", repo: "yt-dlp/yt-dlp", asset: "yt-dlp_macos", exe: "yt-dlp", version_arg: "--version", from_archive: &[], max_bytes: 120 << 20 };
    /// yt-dlp's own FFmpeg builds have no Mac version. Jellyfin's are made for
    /// macOS 12 and later; many others follow GitHub's build machines and stop
    /// starting on older Macs (installer/macos/smoke-test.sh checks this).
    pub const FFMPEG: ToolSpec = ToolSpec {
        key: "ffmpeg",
        label: "FFmpeg",
        repo: "jellyfin/jellyfin-ffmpeg",
        asset: if ARM { "jellyfin-ffmpeg_*_portable_macarm64-gpl.tar.xz" } else { "jellyfin-ffmpeg_*_portable_mac64-gpl.tar.xz" },
        exe: "ffmpeg",
        version_arg: "-version",
        from_archive: &["ffmpeg", "ffprobe"],
        max_bytes: 200 << 20,
    };
    pub const DENO: ToolSpec = ToolSpec {
        key: "deno",
        label: "Deno",
        repo: "denoland/deno",
        asset: if ARM { "deno-aarch64-apple-darwin.zip" } else { "deno-x86_64-apple-darwin.zip" },
        exe: "deno",
        version_arg: "--version",
        from_archive: &["deno"],
        max_bytes: 200 << 20,
    };
    pub const NODE_EXE: &str = "node";
}
pub use specs::{DENO, FFMPEG, YTDLP};
pub const TOOLS: [&ToolSpec; 3] = [&YTDLP, &FFMPEG, &DENO];

pub fn spec(key: &str) -> Option<&'static ToolSpec> {
    TOOLS.into_iter().find(|t| t.key == key)
}

fn asset_matches(pattern: &str, name: &str) -> bool {
    match pattern.split_once('*') {
        Some((a, b)) => name.len() > a.len() + b.len() && name.starts_with(a) && name.ends_with(b),
        None => name == pattern,
    }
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

fn is_list_id(s: &str) -> bool {
    (2..=80).contains(&s.len()) && s.as_bytes()[0].is_ascii_alphanumeric() && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

/// A YouTube link SharD accepts, in canonical form.
#[derive(Clone, Debug, PartialEq)]
pub enum Link {
    /// one video or song
    Video(String),
    /// a playlist; `album` for a YouTube Music album (OLAK5uy_ playlist or MPREb browse page)
    List { url: String, album: bool },
}

/// A single video (see `youtube_url`), a playlist (`/playlist?list=`) or a
/// YouTube Music album page (`/browse/MPREb_…`). A watch link that also
/// names a playlist is the one track. Mixes (RD…) and private lists (WL, LL)
/// aren't accepted: they're endless or need a signed-in YouTube.
pub fn youtube_link(input: &str) -> Option<Link> {
    if let Some(v) = youtube_url(input) {
        return Some(Link::Video(v));
    }
    let t = input.trim();
    let t = if t.contains("://") { t.to_string() } else { format!("https://{t}") };
    let u = reqwest::Url::parse(&t).ok()?;
    if u.scheme() != "https" && u.scheme() != "http" {
        return None;
    }
    let host = u.host_str()?.to_lowercase();
    if !matches!(host.as_str(), "youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com") {
        return None;
    }
    let segs: Vec<&str> = u.path_segments().map(|s| s.filter(|x| !x.is_empty()).collect()).unwrap_or_default();
    match segs.as_slice() {
        ["playlist"] => {
            let id = u.query_pairs().find(|(k, _)| k == "list").map(|(_, v)| v.to_string())?;
            if !is_list_id(&id) || id.starts_with("RD") || id == "WL" || id == "LL" || id == "LM" {
                return None;
            }
            let album = id.starts_with("OLAK5uy_");
            Some(Link::List { url: format!("https://www.youtube.com/playlist?list={id}"), album })
        }
        ["browse", id] if host == "music.youtube.com" && id.starts_with("MPREb_") && is_list_id(id) => {
            Some(Link::List { url: format!("https://music.youtube.com/browse/{id}"), album: true })
        }
        _ => None,
    }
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
pub const TEMPLATE_ALBUM: &str = "%(playlist_index)02d - %(track,title).150B.%(ext)s";
/// At most this many items of one playlist.
pub const MAX_LIST: usize = 300;
/// After each file is finished, the fields SharD files and tags it by (one JSON object).
pub const PRINT_FILE: &str = "after_move:SHARDF %(.{filepath,id,title,track,artist,artists,album,album_artist,album_artists,release_year,playlist_index,playlist_title,playlist_uploader,playlist_channel,n_entries})j";

/// yt-dlp's arguments (the link goes after `--`, added by the caller).
/// `list`: None for one video, Some(album?) for a playlist.
pub fn build_args(want: &Want, ffmpeg: Option<&Path>, js: Option<&str>, max_bytes: u64, list: Option<bool>) -> Vec<String> {
    let mut a: Vec<String> = [
        "--ignore-config", "--newline", "--no-quiet", "--no-mtime", "--windows-filenames", "--no-simulate", "--write-thumbnail",
        "--progress-template", "download:SHARDP %(progress.downloaded_bytes)s %(progress.total_bytes)s %(progress.total_bytes_estimate)s",
        "--print", "before_dl:SHARDI %(format_id)j %(title)j", "--print", PRINT_FILE,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    match list {
        None => a.push("--no-playlist".into()),
        // one unavailable song doesn't stop the rest
        Some(_) => a.extend(["--yes-playlist".into(), "--ignore-errors".into(), "--no-write-playlist-metafiles".into(), "-I".into(), format!(":{MAX_LIST}")]),
    }
    a.extend(["--max-filesize".into(), max_bytes.to_string()]);
    if let Some(f) = ffmpeg {
        a.extend(["--ffmpeg-location".into(), f.to_string_lossy().to_string(), "--convert-thumbnails".into(), "jpg".into(), "--embed-metadata".into()]);
        if list == Some(true) && want.mode == "audio" {
            // the track number goes inside the file too
            a.extend(["--parse-metadata".into(), "playlist_index:%(track_number)s".into()]);
        }
    }
    if let Some(j) = js {
        a.extend(["--js-runtimes".into(), j.to_string()]);
    }
    let mut push = |x: &[&str]| a.extend(x.iter().map(|s| s.to_string()));
    if want.mode == "audio" {
        push(&["-o", if list == Some(true) { TEMPLATE_ALBUM } else { TEMPLATE_AUDIO }]);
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
    /// did it start: by path and change time, its version or what went wrong
    checks: Mutex<HashMap<PathBuf, (i128, std::result::Result<String, String>)>>,
}

/// PATH for yt-dlp without folders that are links (junctions, symlinks) or
/// can't be opened. Windows refuses some junctions in some processes
/// ("WinError 448 ... untrusted mount point", seen with Codex's bin folder)
/// and yt-dlp stops on the first one while it looks for helper programs.
/// SharD passes FFmpeg and the JavaScript runtime by full path, so nothing
/// it needs is lost.
pub fn usable_path() -> Option<std::ffi::OsString> {
    let path = std::env::var_os("PATH")?;
    let keep: Vec<PathBuf> = std::env::split_paths(&path).filter(|d| !d.as_os_str().is_empty() && plain_dir(d)).collect();
    std::env::join_paths(keep).ok()
}

fn plain_dir(d: &Path) -> bool {
    let Ok(m) = std::fs::symlink_metadata(d) else { return false };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        if m.file_attributes() & REPARSE_POINT != 0 {
            return false;
        }
    }
    m.is_dir() && std::fs::read_dir(d).is_ok()
}

fn on_path(exe: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    // a Mac app opened from Finder doesn't get the shell's PATH: look where
    // Homebrew and MacPorts put programs too
    let extra: &[&str] = if cfg!(target_os = "macos") { &["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin"] } else { &[] };
    std::env::split_paths(&path).chain(extra.iter().map(PathBuf::from)).map(|d| d.join(exe)).find(|p| p.is_file())
}

/// Downloaded programs need the executable bit on macOS and Linux.
fn make_executable(_path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(_path, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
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
            checks: Mutex::new(HashMap::new()),
        }
    }

    /// SharD's own copy first, then one the person installed (PATH).
    fn candidates(&self, t: &ToolSpec) -> Vec<PathBuf> {
        if t.key == "ytdlp" {
            if let Some(p) = self.ytdlp_override.lock().unwrap().clone() {
                return if p.is_file() { vec![p] } else { Vec::new() };
            }
        }
        let own = Some(self.dir.join(t.exe)).filter(|p| p.is_file());
        own.into_iter().chain(if self.search_path { on_path(t.exe) } else { None }).collect()
    }

    /// The copy SharD would use, whether or not it starts.
    pub fn find(&self, t: &ToolSpec) -> Option<PathBuf> {
        self.candidates(t).into_iter().next()
    }

    /// The first copy that starts on this computer, with its version. A copy
    /// can be there and not start, such as one built for a newer macOS.
    pub async fn usable(&self, t: &ToolSpec) -> Option<(PathBuf, String)> {
        for p in self.candidates(t) {
            if let Ok(v) = self.check(t, &p).await {
                return Some((p, v));
            }
        }
        None
    }

    pub fn ffmpeg_dir(&self) -> Option<PathBuf> {
        self.find(&FFMPEG).and_then(|p| p.parent().map(|d| d.to_path_buf()))
    }

    /// The `--js-runtimes` value for yt-dlp: Deno, else Node.js on PATH.
    pub async fn js_runtime(&self) -> Option<String> {
        if let Some((d, _)) = self.usable(&DENO).await {
            return Some(format!("deno:{}", d.to_string_lossy()));
        }
        if self.search_path {
            if let Some(n) = on_path(specs::NODE_EXE) {
                return Some(format!("node:{}", n.to_string_lossy()));
            }
        }
        None
    }

    /// Start a tool to see that it runs here: the first line it prints about
    /// its version, or why it didn't start. Remembered until the file changes.
    async fn check(&self, t: &ToolSpec, exe: &Path) -> std::result::Result<String, String> {
        let stamp = std::fs::metadata(exe).ok().map(|m| util::mtime_ns(&m)).unwrap_or(0);
        if let Some((s, r)) = self.checks.lock().unwrap().get(exe) {
            if *s == stamp {
                return r.clone();
            }
        }
        let mut cmd = tokio::process::Command::new(exe);
        cmd.arg(t.version_arg).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).kill_on_drop(true);
        no_window(&mut cmd);
        let first = |b: &[u8]| -> String { String::from_utf8_lossy(b).lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").chars().take(200).collect() };
        let r = match tokio::time::timeout(Duration::from_secs(90), cmd.output()).await {
            // a busy computer, or a virus scan of a new file: ask again next time
            Err(_) => return Err("it took too long to start".into()),
            Ok(Err(e)) => Err(e.to_string()),
            Ok(Ok(o)) if o.status.success() && !first(&o.stdout).is_empty() => Ok(first(&o.stdout).chars().take(40).collect()),
            Ok(Ok(o)) => Err(Some(first(&o.stderr)).filter(|e| !e.is_empty()).unwrap_or_else(|| o.status.to_string())),
        };
        if let Err(e) = &r {
            crate::log_warn!("{} at {} doesn't start: {e}", t.label, exe.display());
        }
        self.checks.lock().unwrap().insert(exe.to_path_buf(), (stamp, r.clone()));
        r
    }

    /// What the Import page shows about a tool; `broken` when no copy starts.
    async fn describe(&self, t: &ToolSpec) -> Value {
        let own = |p: &Path| p.starts_with(&self.dir);
        if let Some((p, v)) = self.usable(t).await {
            let version = (t.key == "ytdlp").then_some(v);
            return json!({"path": p.to_string_lossy(), "version": version, "own": own(&p), "broken": false});
        }
        self.find(t).map_or(Value::Null, |p| json!({"path": p.to_string_lossy(), "version": null, "own": own(&p), "broken": true}))
    }

    pub async fn status(&self) -> Value {
        let (ytdlp, ffmpeg, deno, js) = tokio::join!(self.describe(&YTDLP), self.describe(&FFMPEG), self.describe(&DENO), self.js_runtime());
        json!({
            "ytdlp": ytdlp,
            "ffmpeg": ffmpeg,
            "deno": deno,
            "node": js.is_some_and(|j| j.starts_with("node:")),
            "fetching": self.fetching.lock().unwrap().clone(),
            "dir": self.dir.to_string_lossy(),
        })
    }

    fn host_ok(&self, url: &str) -> bool {
        reqwest::Url::parse(url).is_ok_and(|u| (u.scheme() == "https" || !self.require_https) && u.host_str().is_some_and(|h| self.download_hosts.iter().any(|x| x == h)))
    }

    /// Start fetching these in the background, one after another. The first
    /// that fails stops the rest and is shown.
    pub fn start_fetch(self: &Arc<Self>, tools: Vec<&'static ToolSpec>) -> Result<()> {
        let Some(first) = tools.first() else { return Ok(()) };
        {
            let mut f = self.fetching.lock().unwrap();
            if f.as_ref().is_some_and(|x| x.error.is_none()) {
                return Err(Error::User("Another download is already running".into()));
            }
            *f = Some(Fetching { tool: first.key.into(), ..Default::default() });
        }
        let me = self.clone();
        tokio::spawn(async move {
            for t in tools {
                *me.fetching.lock().unwrap() = Some(Fetching { tool: t.key.into(), ..Default::default() });
                match me.fetch(t).await {
                    Ok(()) => crate::log_info!("Fetched {} into {}", t.label, me.dir.display()),
                    Err(e) => {
                        crate::log_warn!("Fetching {} failed: {e}", t.label);
                        if let Some(x) = me.fetching.lock().unwrap().as_mut() {
                            x.error = Some(e.to_string());
                        }
                        return;
                    }
                }
            }
            *me.fetching.lock().unwrap() = None;
        });
        Ok(())
    }

    /// The tools with no copy that starts here.
    pub async fn missing(&self) -> Vec<&'static ToolSpec> {
        let mut out = Vec::new();
        for t in TOOLS {
            if self.usable(t).await.is_none() {
                out.push(t);
            }
        }
        out
    }

    /// Fetch every tool not already on this PC, one after another (the setup
    /// wizard's optional "media tools" step runs this through
    /// `SharD.exe --get-media-tools`). A failed tool doesn't stop the others;
    /// the first error is returned.
    /// `only` limits it to these tool keys (ytdlp, ffmpeg, deno); None = all.
    pub async fn fetch_missing(&self, only: Option<&[&str]>) -> Result<()> {
        let mut first = None;
        for t in self.missing().await {
            if only.is_none_or(|k| k.contains(&t.key)) {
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
        if matches!(r.status().as_u16(), 403 | 429) {
            // 60 questions an hour for everyone behind one address (a VPN, a shared network)
            return Err(fail(&format!("too many people on your internet address asked GitHub for downloads (GitHub answered {}). Try again in an hour, or without a VPN", r.status().as_u16())));
        }
        if r.status().as_u16() != 200 {
            return Err(fail(&format!("GitHub answered {}", r.status().as_u16())));
        }
        let rel: Value = r.json().await.map_err(|_| fail("GitHub's answer was unreadable"))?;
        std::fs::create_dir_all(&self.dir)?;
        // unpacked and started beside the current copy, which stays if this fails
        let new = self.dir.join(format!(".new-{}", t.key));
        let _ = std::fs::remove_dir_all(&new);
        std::fs::create_dir_all(&new)?;
        let res = self.fetch_into(t, &rel, &new).await;
        let _ = std::fs::remove_dir_all(&new);
        res
    }

    async fn fetch_into(&self, t: &ToolSpec, rel: &Value, new: &Path) -> Result<()> {
        let part = new.join("download.part");
        self.fetch_asset(t, rel, &part).await?;
        let mut names = vec![t.exe];
        if t.from_archive.is_empty() {
            util::replace(&part, &new.join(t.exe))?;
        } else {
            names = t.from_archive.iter().filter_map(|z| z.rsplit('/').next()).collect();
            if t.asset.ends_with(".tar.xz") {
                untar(&part, new, t.from_archive).await?;
            } else {
                let (dir, wanted) = (new.to_path_buf(), t.from_archive);
                crate::engine::cpu(move || unzip(&part, &dir, wanted)).await?;
            }
        }
        for n in &names {
            make_executable(&new.join(n))?;
        }
        let exe = new.join(t.exe);
        let started = self.check(t, &exe).await;
        self.checks.lock().unwrap().remove(&exe);
        if let Err(why) = started {
            return Err(Error::User(format!("{}: the download doesn't start on this {}, so it wasn't installed ({why})", t.label, util::PC)));
        }
        // helpers first: the tool counts as found once its main program is there
        names.sort_by_key(|n| *n == t.exe);
        for n in names {
            util::replace(&new.join(n), &self.dir.join(n))?;
        }
        Ok(())
    }

    /// Download the tool's file of a release to `part`, checked against GitHub's SHA-256.
    async fn fetch_asset(&self, t: &ToolSpec, rel: &Value, part: &Path) -> Result<()> {
        let fail = |m: &str| Error::User(format!("{}: {m}", t.label));
        let asset = rel["assets"].as_array().and_then(|a| a.iter().find(|x| x["name"].as_str().is_some_and(|n| asset_matches(t.asset, n)))).cloned().ok_or_else(|| {
            fail(if cfg!(target_os = "macos") { "the release has no Mac download" } else { "the release has no Windows download" })
        })?;
        let sha = asset["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).filter(|h| util::is_hex(h, 64)).ok_or_else(|| fail("GitHub published no checksum, so it wasn't installed"))?.to_string();
        let size = asset["size"].as_u64().unwrap_or(0);
        if size == 0 || size > t.max_bytes {
            return Err(fail("unexpected download size"));
        }
        let dl = asset["browser_download_url"].as_str().unwrap_or("").to_string();
        if !self.host_ok(&dl) {
            return Err(fail("unexpected download address"));
        }
        self.download(&dl, part, size, &sha).await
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
        names.extend(t.from_archive.iter().filter_map(|z| z.rsplit('/').next()).map(|s| s.to_string()));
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

/// Take exactly the named files out of a .tar.xz with macOS's own tar, which
/// reads xz (SharD has no xz reader; only the Mac's FFmpeg needs one).
async fn untar(archive: &Path, dir: &Path, wanted: &[&str]) -> Result<()> {
    let out = tokio::process::Command::new("/usr/bin/tar").arg("-xf").arg(archive).arg("-C").arg(dir).arg("--").args(wanted).stdin(std::process::Stdio::null()).kill_on_drop(true).output().await?;
    let there = |n: &&str| std::fs::symlink_metadata(dir.join(n)).is_ok_and(|m| m.is_file());
    if !out.status.success() || !wanted.iter().all(there) {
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
    /// "video" (one video or song), "playlist" or "album"
    pub kind: String,
    /// songs go into Music/Artist/Album, a playlist into a folder of its own
    pub organize: bool,
    /// queued, downloading, processing, storing, done, failed, cancelled
    pub state: String,
    pub title: String,
    pub stage: String,
    /// 0..1 of the download
    pub progress: f64,
    pub error: Option<String>,
    /// the upload job that stores it (the last one, for a list), once handed over
    pub transfer_id: String,
    pub file_id: String,
    /// every upload so far: (transfer id, file id)
    #[serde(skip)]
    pub uploads: Vec<(String, String)>,
    /// for a playlist or album: its items, and how many were handed to Transfers
    pub total: usize,
    pub stored: usize,
    /// where the files went, such as "Music/Artist/Album"
    pub folder_path: String,
    pub created_at: f64,
}

impl Import {
    /// One that a phone asked a computer for (peer/errand.rs).
    pub fn asked(id: &str, url: &str, want: &Want, kind: &str, organize: bool, at: f64) -> Import {
        Import {
            id: id.into(),
            url: url.into(),
            mode: want.mode.clone(),
            quality: want.quality.clone(),
            folder_id: String::new(),
            kind: kind.into(),
            organize,
            state: "queued".into(),
            title: String::new(),
            stage: "Asking your computers".into(),
            progress: 0.0,
            error: None,
            transfer_id: String::new(),
            file_id: String::new(),
            uploads: Vec::new(),
            total: 0,
            stored: 0,
            folder_path: String::new(),
            created_at: at,
        }
    }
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

/// What yt-dlp's output told SharD so far.
#[derive(Default)]
struct Seen {
    parts: usize,
    part: usize,
    /// the list item being downloaded (1-based) and how many there are
    item: usize,
    items: usize,
    errors: Vec<String>,
}

/// Where an import's files go, worked out from the first one.
struct Place {
    folder_id: String,
    album_artist: String,
}

fn text(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).map(|s| s.chars().filter(|c| !c.is_control()).take(200).collect::<String>().trim().to_string()).unwrap_or_default()
}

fn first_text(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_array()).and_then(|a| a.first()).map(|x| text(&json!({"x": x}), "x")).unwrap_or_default()
}

/// "Album - Name" (YouTube Music's album playlists) -> "Name".
pub fn list_title(t: &str) -> String {
    let t = t.trim();
    for p in ["Album - ", "EP - ", "Single - "] {
        if let Some(rest) = t.strip_prefix(p) {
            return rest.trim().to_string();
        }
    }
    t.to_string()
}

/// The album's artist: the album artist yt-dlp found, else the first artist,
/// else the channel ("Band - Topic" -> "Band").
pub fn artist_of(info: &Value) -> String {
    let mut a = first_text(info, "album_artists");
    if a.is_empty() {
        a = text(info, "album_artist");
    }
    if a.is_empty() {
        a = first_text(info, "artists");
    }
    if a.is_empty() {
        a = text(info, "artist").split(", ").next().unwrap_or("").to_string();
    }
    for k in ["playlist_uploader", "playlist_channel", "uploader", "channel"] {
        if a.is_empty() {
            a = text(info, k).trim_end_matches(" - Topic").to_string();
        }
    }
    a
}

/// The tags SharD keeps for an imported song (over whatever is in the file).
pub fn hint_for(info: &Value, kind: &str, album_artist: &str) -> crate::manifest::MediaTags {
    let mut t = crate::manifest::MediaTags::default();
    t.title = text(info, "track");
    if t.title.is_empty() {
        t.title = text(info, "title");
    }
    let artists: Vec<String> = info.get("artists").and_then(|a| a.as_array()).map(|a| a.iter().filter_map(|x| x.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).take(10).collect()).unwrap_or_default();
    t.artist = if artists.is_empty() { text(info, "artist") } else { artists.join(", ") };
    t.album = text(info, "album");
    if t.album.is_empty() && kind == "album" {
        t.album = list_title(&text(info, "playlist_title"));
    }
    if !t.album.is_empty() {
        t.album_artist = album_artist.to_string();
    }
    if kind == "album" {
        t.track = info.get("playlist_index").and_then(|x| x.as_u64()).filter(|n| *n < 10_000).unwrap_or(0) as u32;
    }
    t.year = info.get("release_year").and_then(|x| x.as_u64()).filter(|y| (1000..3000).contains(y)).unwrap_or(0) as u32;
    t
}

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

    pub fn job(&self, id: &str) -> Option<Import> {
        self.jobs.lock().unwrap().iter().find(|j| j.id == id).cloned()
    }

    /// Whether this computer can do an import, and why not.
    pub fn ready(&self, link: &str, want: &Want) -> Result<()> {
        youtube_link(link).ok_or_else(|| Error::User("That isn't a link to a YouTube video, playlist or album".into()))?;
        if self.tools.find(&YTDLP).is_none() {
            return Err(Error::User(format!("yt-dlp isn't on this {} yet. Choose Get yt-dlp first.", util::PC)));
        }
        want.check(self.tools.ffmpeg_dir().is_some())
    }

    fn update(&self, id: &str, f: impl FnOnce(&mut Import)) {
        if let Some(j) = self.jobs.lock().unwrap().iter_mut().find(|j| j.id == id) {
            f(j);
        }
    }

    pub fn start(self: &Arc<Self>, lib: &Arc<Library>, link: &str, want: Want, folder_id: &str, organize: bool) -> Result<Import> {
        let (url, kind) = match youtube_link(link).ok_or_else(|| Error::User("That isn't a link to a YouTube video, playlist or album".into()))? {
            Link::Video(u) => (u, "video"),
            Link::List { url, album } => (url, if album { "album" } else { "playlist" }),
        };
        self.ready(link, &want)?;
        lib.check_upload_folder(folder_id)?;
        let job = Import {
            id: util::new_id(),
            url,
            mode: want.mode,
            quality: want.quality,
            folder_id: folder_id.into(),
            kind: kind.into(),
            organize,
            state: "queued".into(),
            title: String::new(),
            stage: "Waiting".into(),
            progress: 0.0,
            error: None,
            transfer_id: String::new(),
            file_id: String::new(),
            uploads: Vec::new(),
            total: 0,
            stored: 0,
            folder_path: String::new(),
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
                        j.stage = if j.stored > 0 { format!("Cancelled; {} already handed to Transfers", plural(j.stored, "track")) } else { "Cancelled".into() };
                    }),
                    Err(e) => {
                        crate::log_warn!("YouTube import failed: {e}");
                        me.update(&job.id, |j| {
                            j.state = "failed".into();
                            j.stage = "Failed".into();
                            j.error = Some(if j.stored > 0 { format!("{e} ({} already handed to Transfers)", plural(j.stored, "track")) } else { e.to_string() });
                        })
                    }
                }
            }
        });
    }

    async fn run(&self, lib: &Arc<Library>, job: &Import) -> Result<()> {
        let Some((exe, version)) = self.tools.usable(&YTDLP).await else {
            return Err(Error::User(match self.tools.find(&YTDLP) {
                Some(_) => format!("yt-dlp doesn't start on this {}. Choose Get yt-dlp again on the right.", util::PC),
                None => format!("yt-dlp is no longer on this {}", util::PC),
            }));
        };
        let ffmpeg = self.tools.usable(&FFMPEG).await.and_then(|(p, _)| p.parent().map(Path::to_path_buf));
        let want = Want { mode: job.mode.clone(), quality: job.quality.clone() };
        want.check(ffmpeg.is_some())?;
        let js = if knows_js_runtimes(&version) { self.tools.js_runtime().await } else { None };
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
        let (_, free) = util::disk_free(&lib.engine.staging_root);
        let max = (5u64 << 30).min(free.saturating_sub(1 << 30) / 2).max(1);
        let list = match job.kind.as_str() {
            "album" => Some(true),
            "playlist" => Some(false),
            _ => None,
        };

        let mut cmd = tokio::process::Command::new(&exe);
        cmd.args(build_args(&want, ffmpeg.as_deref(), js.as_deref(), max, list))
            .arg("--")
            .arg(&job.url)
            .current_dir(&work)
            .env("PYTHONIOENCODING", "utf-8")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        if let Some(p) = usable_path() {
            cmd.env("PATH", p);
        }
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
        let mut seen = Seen { parts: 1, ..Default::default() };
        let mut place: Option<Place> = None;
        let mut files: Vec<String> = Vec::new();
        let mut list_name = String::new();
        let status = loop {
            tokio::select! {
                line = rx.recv() => {
                    let Some((is_err, l)) = line else {
                        break child.wait().await?;
                    };
                    match l.trim().strip_prefix("SHARDF ").filter(|_| !is_err) {
                        Some(rest) => {
                            let Ok(info) = serde_json::from_str::<Value>(rest) else { continue };
                            if list_name.is_empty() {
                                list_name = list_title(&text(&info, "playlist_title"));
                            }
                            if let Err(e) = self.store_item(lib, job, &info, &work, &mut place, &mut files).await {
                                let _ = child.kill().await;
                                return Err(e);
                            }
                        }
                        None => self.parse_line(job, &l, is_err, &mut seen),
                    }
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
        if files.is_empty() {
            if !status.success() {
                let msg = seen.errors.last().cloned().unwrap_or_else(|| format!("yt-dlp stopped ({status})"));
                return Err(Error::User(friendly(&msg, js.is_some())));
            }
            if list.is_some() {
                return Err(Error::User("Nothing in that list could be downloaded".into()));
            }
            // an older yt-dlp that printed no file: take what it left
            let (media, _) = pick_outputs(&work).ok_or_else(|| Error::User("yt-dlp finished but left no file (it may be over the size limit)".into()))?;
            self.store_item(lib, job, &json!({"filepath": media.to_string_lossy()}), &work, &mut place, &mut files).await?;
            if files.is_empty() {
                return Err(Error::User("yt-dlp finished, but SharD couldn't take over the file".into()));
            }
        }
        let mut playlist_note = String::new();
        if job.kind == "playlist" && job.mode == "audio" && !files.is_empty() {
            let name = clean_filename(if list_name.is_empty() { "YouTube playlist" } else { &list_name });
            match lib.playlists.create(&name, &files) {
                Ok(_) => {
                    lib.backup_table(crate::library::backup::PLAYLISTS_KEY).await;
                    playlist_note = format!("; playlist \u{201c}{name}\u{201d} made in Music");
                }
                Err(e) => crate::log_warn!("Could not make a playlist for an import: {e}"),
            }
        }
        self.update(&job.id, |j| {
            j.state = "done".into();
            j.progress = 1.0;
            if list.is_some() {
                let total = j.total.max(j.stored);
                j.total = total;
                let missed = total - j.stored;
                j.stage = if missed == 0 {
                    format!("{} handed to Transfers{playlist_note}", plural(j.stored, if j.mode == "audio" { "track" } else { "video" }))
                } else {
                    format!("{} of {} handed to Transfers ({missed} unavailable){playlist_note}", j.stored, total)
                };
                if !list_name.is_empty() {
                    j.title = list_name.clone();
                }
            } else {
                j.stage = "Uploading (see Transfers)".into();
            }
        });
        Ok(())
    }

    /// Where this import's files go (worked out once, from the first file).
    async fn place_for(&self, lib: &Arc<Library>, job: &Import, info: &Value) -> Result<Place> {
        let artist = artist_of(info);
        if !job.organize {
            return Ok(Place { folder_id: job.folder_id.clone(), album_artist: artist });
        }
        let mut names: Vec<String> = Vec::new();
        if job.mode == "audio" {
            if job.folder_id.is_empty() {
                names.push("Music".into());
            }
            let album = match text(info, "album") {
                a if a.is_empty() && job.kind == "album" => list_title(&text(info, "playlist_title")),
                a => a,
            };
            let by = if artist.is_empty() { "Unknown artist".to_string() } else { artist.clone() };
            if job.kind == "playlist" {
                names.push(list_title(&text(info, "playlist_title")));
            } else if !album.is_empty() {
                names.extend([by, album]);
            } else if !artist.is_empty() {
                names.push(by);
            }
        } else if job.kind != "video" {
            names.push(list_title(&text(info, "playlist_title")));
        }
        names.retain(|n| !n.trim().is_empty());
        let folder_id = if names.is_empty() { job.folder_id.clone() } else { lib.folder_path(&job.folder_id, &names).await? };
        Ok(Place { folder_id, album_artist: artist })
    }

    /// Hand one finished file to Transfers, with its cover and tags.
    async fn store_item(&self, lib: &Arc<Library>, job: &Import, info: &Value, work: &Path, place: &mut Option<Place>, files: &mut Vec<String>) -> Result<()> {
        // whole, however long: `text` shortens what it returns
        let path = PathBuf::from(util::as_str(info.get("filepath")));
        let inside = match (std::fs::canonicalize(&path), std::fs::canonicalize(work)) {
            (Ok(p), Ok(w)) => p.starts_with(&w) && p.is_file(),
            _ => false,
        };
        if !inside {
            crate::log_warn!("yt-dlp named a file SharD didn't expect; skipped");
            return Ok(());
        }
        let file_name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let ext = path.extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default();
        if SKIP_EXT.contains(&ext.as_str()) || THUMB_EXT.contains(&ext.as_str()) {
            return Ok(());
        }
        if place.is_none() {
            *place = Some(self.place_for(lib, job, info).await?);
        }
        let p = place.as_ref().expect("place");
        // the folder may have gone to the trash meanwhile
        let folder_id = lib.check_upload_folder(&p.folder_id).unwrap_or_default();
        let name = final_name(&file_name, &job.mode);
        let size = std::fs::metadata(&path)?.len();
        lib.check_disk_space(size)?;
        let thumb = THUMB_EXT.iter().map(|e| path.with_extension(e)).find(|t| t.is_file());
        let (tid, recv) = lib.transfers.new_upload_path();
        if util::replace(&path, &recv).is_err() {
            std::fs::copy(&path, &recv)?;
            let _ = std::fs::remove_file(&path);
        }
        let started = lib.transfers.upload(&tid, &recv, &name, size, &folder_id, "youtube")?;
        let file_id = util::as_str(started.get("file_id")).to_string();
        if job.mode == "audio" && info.get("id").is_some() {
            lib.tag_hints.lock().unwrap().insert(file_id.clone(), hint_for(info, &job.kind, &p.album_artist));
        }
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
            let _ = std::fs::remove_file(&t);
        }
        files.push(file_id.clone());
        let n_entries = info.get("n_entries").and_then(|x| x.as_u64()).unwrap_or(0) as usize;
        let where_ = lib.folders.path_of(&folder_id);
        self.update(&job.id, |j| {
            j.stored += 1;
            j.total = j.total.max(n_entries);
            j.transfer_id = tid.clone();
            j.file_id = file_id.clone();
            j.uploads.push((tid.clone(), file_id.clone()));
            j.folder_path = where_;
            if j.kind == "video" {
                j.state = "storing".into();
                j.stage = "Storing in SharD".into();
                if j.title.is_empty() {
                    j.title = name.clone();
                }
            }
        });
        Ok(())
    }

    fn parse_line(&self, job: &Import, l: &str, is_err: bool, s: &mut Seen) {
        let id = job.id.as_str();
        let list = job.kind != "video";
        let l = l.trim();
        if is_err {
            if !l.is_empty() {
                crate::log_info!("yt-dlp: {}", l.chars().take(400).collect::<String>());
            }
            if l.starts_with("ERROR:") {
                s.errors.push(l.trim_start_matches("ERROR:").trim().chars().take(400).collect());
            }
            return;
        }
        if let Some(rest) = l.strip_prefix("[download] Downloading item ") {
            // "3 of 12"
            let n: Vec<usize> = rest.split(" of ").filter_map(|x| x.trim().parse().ok()).collect();
            if let [item, items] = n[..] {
                (s.item, s.items, s.part, s.parts) = (item, items.max(1), 0, 1);
                self.update(id, |j| {
                    j.total = j.total.max(items);
                    j.stage = format!("{} {item} of {items}", if j.mode == "audio" { "Track" } else { "Video" });
                });
            }
        } else if let Some(rest) = l.strip_prefix("[download] Downloading playlist: ") {
            let t: String = list_title(rest).chars().filter(|c| !c.is_control()).take(300).collect();
            self.update(id, |j| j.title = t);
        } else if let Some(rest) = l.strip_prefix("SHARDI ") {
            // two JSON strings: format id, title
            let mut de = serde_json::Deserializer::from_str(rest).into_iter::<Value>();
            let fmt = de.next().and_then(|v| v.ok()).and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
            let title = de.next().and_then(|v| v.ok()).and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
            s.parts = fmt.matches('+').count() + 1;
            let title: String = title.chars().filter(|c| !c.is_control()).take(300).collect();
            let (item, items, parts) = (s.item, s.items, s.parts);
            self.update(id, |j| {
                if list && items > 0 {
                    j.stage = format!("{} {item} of {items}: {title}", if j.mode == "audio" { "Track" } else { "Video" });
                } else {
                    j.title = title;
                    j.stage = if parts > 1 { "Downloading video".into() } else { "Downloading".into() };
                }
            });
        } else if let Some(rest) = l.strip_prefix("SHARDP ") {
            let n: Vec<Option<f64>> = rest.split_whitespace().map(|x| x.parse::<f64>().ok()).collect();
            let done = n.first().copied().flatten().unwrap_or(0.0);
            let total = n.get(1).copied().flatten().or(n.get(2).copied().flatten()).unwrap_or(0.0);
            if total > 0.0 {
                let frac = (done / total).clamp(0.0, 1.0);
                let mut p = (s.part.saturating_sub(1).min(s.parts - 1) as f64 + frac) / s.parts as f64;
                if list && s.items > 0 {
                    p = (s.item.saturating_sub(1) as f64 + p) / s.items as f64;
                }
                self.update(id, |j| j.progress = (p * 0.96).max(j.progress));
            }
        } else if l.starts_with("[download] Destination:") {
            s.part += 1; // the n-th file being downloaded
            if s.parts > 1 && !list {
                let second = s.part >= 2;
                self.update(id, |j| j.stage = if second { "Downloading audio".into() } else { "Downloading video".into() });
            }
        } else if !list && (l.starts_with("[Merger]") || l.starts_with("[ExtractAudio]") || l.starts_with("[EmbedThumbnail]") || l.starts_with("[Metadata]") || l.starts_with("[VideoConvertor]")) {
            self.update(id, |j| {
                j.state = "processing".into();
                j.stage = if l.starts_with("[Merger]") { "Joining video and sound".into() } else { "Finishing".into() };
                j.progress = j.progress.max(0.97);
            });
        }
    }
}

fn plural(n: usize, what: &str) -> String {
    if n == 1 {
        format!("1 {what}")
    } else {
        format!("{n} {what}s")
    }
}

/// yt-dlp's errors, shorter.
fn friendly(msg: &str, has_js: bool) -> String {
    let m = msg.to_lowercase();
    if m.contains("sign in to confirm") {
        "YouTube asked to confirm you're not a bot. Try again later, or update yt-dlp.".into()
    } else if m.contains("private video") || m.contains("video unavailable") {
        "That video is private or unavailable".into()
    } else if !has_js && (m.contains("requested format is not available") || m.contains("403") || m.contains("only images are available")) {
        // without one yt-dlp can't work out most of YouTube's addresses
        "yt-dlp needs Deno to read YouTube. Choose Get Deno, then try again.".into()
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
        let a = build_args(&v("720"), None, None, 1000, None);
        assert!(a.windows(2).any(|w| w[0] == "-f" && w[1] == "b[height<=720][ext=mp4]/b[height<=720]/b"));
        assert!(a.contains(&"--ignore-config".to_string()) && a.contains(&"--no-playlist".to_string()));
        assert!(!a.iter().any(|x| x == "--exec"));
        let a = build_args(&v("1080"), Some(Path::new("C:/ff")), Some("deno:C:/d/deno.exe"), 1000, None);
        assert!(a.windows(2).any(|w| w[0] == "-S" && w[1] == "res:1080,vcodec:h264,acodec:aac"));
        assert!(a.windows(2).any(|w| w[0] == "--merge-output-format" && w[1] == "mp4"));
        assert!(a.windows(2).any(|w| w[0] == "--js-runtimes" && w[1] == "deno:C:/d/deno.exe"));
        let au = Want { mode: "audio".into(), quality: "m4a".into() };
        assert!(build_args(&au, None, None, 1, None).windows(2).any(|w| w[0] == "-f" && w[1] == "ba[ext=m4a]/b[ext=mp4]"));
        assert!(Want { mode: "audio".into(), quality: "mp3".into() }.check(false).is_err());
        assert!(Want { mode: "audio".into(), quality: "mp3".into() }.check(true).is_ok());
        assert!(v("999").check(true).is_err());
        assert!(knows_js_runtimes("2025.11.12") && knows_js_runtimes("2026.01.02") && !knows_js_runtimes("2024.12.23") && !knows_js_runtimes("x"));
    }

    #[test]
    fn release_files() {
        let p = "jellyfin-ffmpeg_*_portable_macarm64-gpl.tar.xz";
        assert!(asset_matches(p, "jellyfin-ffmpeg_8.1.3-2_portable_macarm64-gpl.tar.xz"));
        assert!(!asset_matches(p, "jellyfin-ffmpeg_8.1.3-2_portable_mac64-gpl.tar.xz"));
        assert!(!asset_matches(p, "jellyfin-ffmpeg_8.1.3-2_portable_macarm64-gpl.tar.xz.sha256sum"));
        assert!(asset_matches("yt-dlp.exe", "yt-dlp.exe") && !asset_matches("yt-dlp.exe", "yt-dlp.exe.sig"));
        assert!(friendly("Requested format is not available", false).contains("Deno"));
        assert!(!friendly("Requested format is not available", true).contains("Deno"));
    }

    /// A copy that is there but doesn't start isn't used.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_copy_that_does_not_start() {
        let d = tempfile::tempdir().unwrap();
        let mut tools = Tools::new(d.path());
        tools.search_path = false;
        let exe = d.path().join(FFMPEG.exe);
        std::fs::write(&exe, "#!/bin/sh\necho 'dyld: Symbol not found' >&2\nexit 134\n").unwrap();
        make_executable(&exe).unwrap();
        assert!(tools.find(&FFMPEG).is_some() && tools.usable(&FFMPEG).await.is_none());
        assert_eq!(tools.describe(&FFMPEG).await["broken"], true);
        assert!(tools.missing().await.iter().any(|t| t.key == "ffmpeg"));
        std::fs::remove_file(&exe).unwrap();
        std::fs::write(&exe, "#!/bin/sh\n[ \"$1\" = -version ] && echo ffmpeg version 8\n").unwrap();
        make_executable(&exe).unwrap();
        assert_eq!(tools.usable(&FFMPEG).await.unwrap().1, "ffmpeg version 8");
        assert_eq!(tools.describe(&FFMPEG).await["broken"], false);
    }

    #[test]
    fn path_without_links() {
        let d = tempfile::tempdir().unwrap();
        let real = d.path().join("real");
        std::fs::create_dir(&real).unwrap();
        assert!(plain_dir(&real));
        assert!(!plain_dir(&d.path().join("missing")));
        #[cfg(windows)]
        {
            let link = d.path().join("link");
            let ok = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg(&real).output().is_ok_and(|o| o.status.success());
            if ok {
                assert!(!plain_dir(&link));
            }
        }
    }

    #[test]
    fn list_links() {
        let list = |u: &str, album| Some(Link::List { url: u.to_string(), album });
        assert_eq!(
            youtube_link("https://music.youtube.com/playlist?list=OLAK5uy_l1m0thk3g31NmIIz_vMIbWtyv7eZixlH0&si=x"),
            list("https://www.youtube.com/playlist?list=OLAK5uy_l1m0thk3g31NmIIz_vMIbWtyv7eZixlH0", true)
        );
        assert_eq!(youtube_link("music.youtube.com/browse/MPREb_gTAcphH99wE"), list("https://music.youtube.com/browse/MPREb_gTAcphH99wE", true));
        assert_eq!(youtube_link("https://www.youtube.com/playlist?list=PLabc-_123"), list("https://www.youtube.com/playlist?list=PLabc-_123", false));
        // a song opened from an album is that one song
        assert_eq!(youtube_link("https://music.youtube.com/watch?v=dQw4w9WgXcQ&list=OLAK5uy_x"), Some(Link::Video("https://www.youtube.com/watch?v=dQw4w9WgXcQ".into())));
        for bad in [
            "https://www.youtube.com/playlist?list=RDdQw4w9WgXcQ",
            "https://www.youtube.com/playlist?list=WL",
            "https://www.youtube.com/playlist?list=--exec",
            "https://www.youtube.com/playlist?list=a%20b",
            "https://www.youtube.com/browse/MPREb_x",
            "https://music.youtube.com/browse/FEmusic_home",
            "https://evil.example/playlist?list=PL1",
            "https://www.youtube.com/channel/UC123",
        ] {
            assert_eq!(youtube_link(bad), None, "{bad}");
        }
    }

    #[test]
    fn list_arguments_and_tags() {
        let au = Want { mode: "audio".into(), quality: "m4a".into() };
        let a = build_args(&au, Some(Path::new("C:/ff")), None, 1, Some(true));
        assert!(a.contains(&"--yes-playlist".to_string()) && a.contains(&"--ignore-errors".to_string()) && !a.contains(&"--no-playlist".to_string()));
        assert!(a.windows(2).any(|w| w[0] == "-o" && w[1] == TEMPLATE_ALBUM));
        assert!(a.windows(2).any(|w| w[0] == "-I" && w[1] == ":300"));
        assert!(a.windows(2).any(|w| w[0] == "--parse-metadata" && w[1] == "playlist_index:%(track_number)s"));
        let a = build_args(&au, None, None, 1, Some(false));
        assert!(a.windows(2).any(|w| w[0] == "-o" && w[1] == TEMPLATE_AUDIO) && !a.contains(&"--parse-metadata".to_string()));

        assert_eq!(list_title("Album - Royalty Free Music Library V2"), "Royalty Free Music Library V2");
        assert_eq!(list_title("My mix"), "My mix");
        let info = json!({"title": "Song (Official)", "track": "Song", "artists": ["Band", "Guest"], "artist": "Band, Guest",
                          "album": "Record", "release_year": 2015, "playlist_index": 3, "playlist_title": "Album - Record"});
        assert_eq!(artist_of(&info), "Band");
        assert_eq!(artist_of(&json!({"playlist_uploader": "Band - Topic"})), "Band");
        let t = hint_for(&info, "album", "Band");
        assert_eq!((t.title.as_str(), t.artist.as_str(), t.album.as_str(), t.album_artist.as_str(), t.track, t.year), ("Song", "Band, Guest", "Record", "Band", 3, 2015));
        // in a playlist the position isn't a track number
        assert_eq!(hint_for(&info, "playlist", "Band").track, 0);
        // album name from the list when the song doesn't say
        assert_eq!(hint_for(&json!({"title": "X", "playlist_title": "EP - Small"}), "album", "").album, "Small");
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
