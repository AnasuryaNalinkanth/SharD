//! Check GitHub for a newer SharD release and install it. Every download is
//! over HTTPS from GitHub only, size-capped, and checked against the SHA-256
//! GitHub publishes (an asset without one is refused).
//!
//! Two layouts:
//! - **Installed** (the setup wizard put SharD in `%LOCALAPPDATA%\Programs\SharD`,
//!   next to `unins000.exe`): download the release's `SharD-Setup.exe`, start
//!   it with `/VERYSILENT /UPDATE` and exit. Setup waits until SharD has quit,
//!   updates the files and the Apps & Features entry, and starts SharD again.
//! - **Portable** (a bare `SharD.exe`, how 0.1 to 0.7 shipped): download the
//!   `SharD.exe` asset, rename the running exe to `SharD.old.exe`, move the
//!   new one in, start it after this process exits. The next start deletes
//!   `SharD.old.exe`. A release without `SharD.exe` falls back to opening the
//!   setup wizard, which moves the portable copy to the installed layout.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};

pub const REPO: &str = "AnasuryaNalinkanth/SharD";
pub const RELEASES_PAGE: &str = "https://github.com/AnasuryaNalinkanth/SharD/releases";
pub const ASSET_NAME: &str = "SharD.exe";
pub const SETUP_ASSET: &str = "SharD-Setup.exe";
/// Where a verified setup waits to run, next to SharD.exe (removed on the next start).
pub const SETUP_FILE: &str = "SharD-update-setup.exe";
/// What setup is started with to update an installed copy.
pub const SETUP_ARGS_SILENT: [&str; 5] = ["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/SP-", "/UPDATE"];
/// A portable copy moving to the installed layout sees the wizard.
pub const SETUP_ARGS_WIZARD: [&str; 2] = ["/SP-", "/UPDATE"];
pub const DOWNLOAD_HOSTS: [&str; 3] = ["github.com", "objects.githubusercontent.com", "release-assets.githubusercontent.com"];
pub const MAX_EXE_BYTES: u64 = 300 * 1024 * 1024;
const CACHE: Duration = Duration::from_secs(600);

pub fn parse_version(text: &str) -> Option<(u64, u64, u64)> {
    let t = text.trim();
    let t = t.strip_prefix('v').unwrap_or(t);
    let p: Vec<&str> = t.split('.').collect();
    if p.len() != 3 || p.iter().any(|x| x.is_empty() || !x.bytes().all(|c| c.is_ascii_digit())) {
        return None;
    }
    Some((p[0].parse().ok()?, p[1].parse().ok()?, p[2].parse().ok()?))
}

/// The SharD.exe this process runs from (None when run with `cargo run`/tests).
pub fn running_exe() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let name = exe.file_name()?.to_string_lossy().to_lowercase();
    (name.starts_with("shard") && name.ends_with(".exe") && !exe.components().any(|c| c.as_os_str() == "target")).then_some(exe)
}

pub fn old_exe_path(exe: &Path) -> PathBuf {
    let stem = exe.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "SharD".into());
    exe.with_file_name(format!("{stem}.old.exe"))
}

pub fn remove_old_exe(exe: Option<&Path>) {
    if let Some(e) = exe.map(|p| p.to_path_buf()).or_else(running_exe) {
        let _ = std::fs::remove_file(old_exe_path(&e)); // still locked: next start tries again
        let _ = std::fs::remove_file(e.with_file_name(SETUP_FILE));
    }
}

/// True when the setup wizard installed this SharD.exe (its uninstaller sits next to it).
pub fn is_installed(exe: &Path) -> bool {
    exe.parent().is_some_and(|d| d.join("unins000.exe").is_file())
}

/// How to start the new version once it is verified.
#[derive(Clone, Debug, PartialEq)]
pub enum Relaunch {
    /// the swapped-in SharD.exe, started after this process exits
    Exe(PathBuf),
    /// a verified setup, started now with these arguments (it waits for SharD to quit)
    Setup(PathBuf, Vec<String>),
}

fn host_ok(url: &str) -> bool {
    host_ok_in(url, &DOWNLOAD_HOSTS.iter().map(|h| h.to_string()).collect::<Vec<_>>(), true)
}

fn host_ok_in(url: &str, hosts: &[String], https: bool) -> bool {
    reqwest::Url::parse(url).is_ok_and(|u| (u.scheme() == "https" || !https) && u.host_str().is_some_and(|h| hosts.iter().any(|x| x == h)))
}

pub type Restart = Box<dyn Fn(&Relaunch) + Send + Sync>;

pub struct Updater {
    pub current: String,
    pub exe: Option<PathBuf>,
    /// installed by the setup wizard (see the module notes)
    pub installed: bool,
    pub api_latest: String,
    http: reqwest::Client,
    cached: Mutex<Option<(Instant, Value, Value)>>,
    busy: tokio::sync::Mutex<()>,
    pub restart: Mutex<Option<Restart>>,
    /// Where an update may be downloaded from (GitHub; tests use a local fake).
    pub download_hosts: Vec<String>,
    pub require_https: bool,
}

impl Updater {
    pub fn new(current: &str, exe: Option<PathBuf>) -> Updater {
        Updater {
            current: current.into(),
            installed: exe.as_deref().is_some_and(is_installed),
            exe,
            api_latest: format!("https://api.github.com/repos/{REPO}/releases/latest"),
            http: reqwest::Client::builder()
                .user_agent(format!("SharD-updater/{current}"))
                .timeout(Duration::from_secs(30))
                .build()
                .expect("HTTP client"),
            cached: Mutex::new(None),
            busy: tokio::sync::Mutex::new(()),
            restart: Mutex::new(None),
            download_hosts: DOWNLOAD_HOSTS.iter().map(|h| h.to_string()).collect(),
            require_https: true,
        }
    }

    async fn latest(&self, fresh: bool) -> Result<(Value, Value)> {
        if !fresh {
            if let Some((t, i, a)) = self.cached.lock().unwrap().clone() {
                if t.elapsed() < CACHE {
                    return Ok((i, a));
                }
            }
        }
        let r = self
            .http
            .get(&self.api_latest)
            .header("Accept", "application/vnd.github+json")
            .send()
            .await
            .map_err(|_| Error::Update("Couldn't reach GitHub to check for updates".into()))?;
        match r.status().as_u16() {
            200 => {}
            404 => return Err(Error::Update("No SharD releases have been published yet".into())),
            s => return Err(Error::Update(format!("GitHub answered {s} when checking for updates"))),
        }
        let release: Value = r.json().await.map_err(|_| Error::Update("GitHub's answer was unreadable".into()))?;
        let named = |name: &str| {
            release.get("assets").and_then(|a| a.as_array()).and_then(|a| a.iter().find(|x| x.get("name").and_then(|n| n.as_str()) == Some(name)).cloned())
        };
        // installed: always the setup; portable: the bare exe, else the setup
        let asset = if self.installed { named(SETUP_ASSET) } else { named(ASSET_NAME).or_else(|| named(SETUP_ASSET)) }.unwrap_or(json!({}));
        let latest = release.get("tag_name").and_then(|t| t.as_str()).unwrap_or("").trim_start_matches('v').to_string();
        let notes: String = release.get("body").and_then(|b| b.as_str()).unwrap_or("").chars().take(4000).collect();
        let avail = matches!((parse_version(&latest), parse_version(&self.current)), (Some(l), Some(m)) if l > m);
        let has_asset = asset.as_object().is_some_and(|o| !o.is_empty());
        let info = json!({
            "current": self.current, "latest": latest, "notes": notes,
            "url": release.get("html_url").and_then(|u| u.as_str()).unwrap_or(RELEASES_PAGE),
            "published_at": release.get("published_at"), "update_available": avail,
            "can_install": avail && has_asset && self.exe.is_some(),
        });
        *self.cached.lock().unwrap() = Some((Instant::now(), info.clone(), asset.clone()));
        Ok((info, asset))
    }

    pub async fn check(&self, fresh: bool) -> Result<Value> {
        Ok(self.latest(fresh).await?.0)
    }

    /// Download, verify and swap in the new exe, then restart into it.
    pub async fn install(&self) -> Result<Value> {
        let Ok(_g) = self.busy.try_lock() else {
            return Err(Error::Update("An update is already being installed".into()));
        };
        let (info, asset) = self.latest(true).await?;
        if !info["update_available"].as_bool().unwrap_or(false) {
            return Err(Error::Update("You already have the latest SharD".into()));
        }
        let exe = self.exe.clone().ok_or_else(|| Error::Update("Updates install only in SharD.exe. Download it from the releases page.".into()))?;
        if !asset.as_object().is_some_and(|o| !o.is_empty()) {
            return Err(Error::Update(format!("That release has no {} to download", if self.installed { SETUP_ASSET } else { ASSET_NAME })));
        }
        let name = asset.get("name").and_then(|n| n.as_str()).unwrap_or("").to_string();
        let is_setup = name == SETUP_ASSET;
        let digest = asset.get("digest").and_then(|d| d.as_str()).unwrap_or("");
        let sha = digest
            .strip_prefix("sha256:")
            .filter(|h| crate::util::is_hex(h, 64))
            .ok_or_else(|| Error::Update(format!("GitHub didn't publish a checksum for that {name}, so it won't be installed")))?;
        let url = asset.get("browser_download_url").and_then(|u| u.as_str()).unwrap_or("");
        if !host_ok_in(url, &self.download_hosts, self.require_https) {
            return Err(Error::Update("Unexpected download address for the update".into()));
        }
        let size = asset.get("size").and_then(|s| s.as_u64()).unwrap_or(0);
        if size == 0 || size > MAX_EXE_BYTES {
            return Err(Error::Update("The update has an unexpected size".into()));
        }
        let part = exe.with_file_name(".SharD-update.part");
        let r = async {
            self.download(url, &part, size, sha).await?;
            if is_setup {
                let setup = exe.with_file_name(SETUP_FILE);
                crate::util::replace(&part, &setup)?;
                let args = if self.installed { &SETUP_ARGS_SILENT[..] } else { &SETUP_ARGS_WIZARD[..] };
                Ok(Relaunch::Setup(setup, args.iter().map(|a| a.to_string()).collect()))
            } else {
                swap(&exe, &part).map(|_| Relaunch::Exe(exe.clone()))
            }
        }
        .await;
        let _ = std::fs::remove_file(&part);
        let relaunch = r?;
        crate::log_info!("Updating SharD {} -> {} ({}); restarting", self.current, info["latest"], if is_setup { "setup" } else { "exe swap" });
        if let Some(f) = self.restart.lock().unwrap().as_ref() {
            f(&relaunch);
        } else {
            restart_into(&relaunch);
        }
        Ok(json!({"installed": info["latest"]}))
    }

    async fn download(&self, url: &str, dest: &Path, size: u64, sha: &str) -> Result<()> {
        use std::io::Write;
        let mut r = self
            .http
            .get(url)
            .timeout(Duration::from_secs(600))
            .send()
            .await
            .map_err(|_| Error::Update("The update download was interrupted".into()))?;
        if r.status().as_u16() != 200 || !host_ok_in(r.url().as_str(), &self.download_hosts, self.require_https) {
            return Err(Error::Update(format!("Downloading the update failed ({})", r.status().as_u16())));
        }
        let mut out = std::fs::File::create(dest).map_err(|_| {
            Error::Update("SharD can't write next to SharD.exe. Move it to a folder you can write to, or download the update from the releases page.".into())
        })?;
        let mut h = Sha256::new();
        let mut got = 0u64;
        while let Some(block) = r.chunk().await.map_err(|_| Error::Update("The update download was interrupted".into()))? {
            got += block.len() as u64;
            if got > size {
                return Err(Error::Update("The update download is larger than expected".into()));
            }
            h.update(&block);
            out.write_all(&block)?;
        }
        out.sync_all()?;
        if got != size || hex::encode(h.finalize()) != sha {
            return Err(Error::Update("The downloaded update didn't match its checksum, so it wasn't installed".into()));
        }
        Ok(())
    }
}

/// Windows lets a running program be renamed, just not overwritten.
pub fn swap(exe: &Path, new: &Path) -> Result<()> {
    let old = old_exe_path(exe);
    let _ = std::fs::remove_file(&old);
    std::fs::rename(exe, &old)?;
    if let Err(e) = std::fs::rename(new, exe) {
        let _ = std::fs::rename(&old, exe);
        return Err(e.into());
    }
    Ok(())
}

/// Start the new version, then exit. A swapped exe starts after this process
/// has exited (it frees the port); setup starts now and itself waits until
/// every SharD process is gone (the `Local\SharD-running` mutex).
pub fn restart_into(how: &Relaunch) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        match how {
            Relaunch::Exe(exe) => {
                let _ = std::process::Command::new("cmd")
                    .args(["/c", "ping", "-n", "4", "127.0.0.1", ">nul", "&", "start", ""])
                    .arg(exe)
                    .creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW)
                    .spawn();
            }
            Relaunch::Setup(setup, args) => {
                let _ = std::process::Command::new(setup).args(args).creation_flags(DETACHED_PROCESS).spawn();
            }
        }
    }
    #[cfg(not(windows))]
    let _ = how;
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(500));
        std::process::exit(0);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_and_hosts() {
        assert_eq!(parse_version("v0.4.0"), Some((0, 4, 0)));
        assert!(parse_version("0.5.0").unwrap() > parse_version("0.4.9").unwrap());
        assert_eq!(parse_version("1.2"), None);
        assert!(host_ok("https://github.com/AnasuryaNalinkanth/SharD/releases/download/v1/SharD.exe"));
        assert!(!host_ok("http://github.com/x"));
        assert!(!host_ok("https://evil.example/x"));
    }

    #[test]
    fn swap_keeps_old_copy() {
        let d = tempfile::tempdir().unwrap();
        let exe = d.path().join("SharD.exe");
        std::fs::write(&exe, b"old").unwrap();
        let new = d.path().join("new.part");
        std::fs::write(&new, b"new").unwrap();
        swap(&exe, &new).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"new");
        assert_eq!(std::fs::read(d.path().join("SharD.old.exe")).unwrap(), b"old");
        std::fs::write(d.path().join(SETUP_FILE), b"setup").unwrap();
        remove_old_exe(Some(&exe));
        assert!(!d.path().join("SharD.old.exe").exists() && !d.path().join(SETUP_FILE).exists());
        assert!(!is_installed(&exe));
        std::fs::write(d.path().join("unins000.exe"), b"").unwrap();
        assert!(is_installed(&exe));
    }
}
