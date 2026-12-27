//! Who is signed in, and their library. Each Discord user has their own
//! folder under `<data>/users/<discord id>` (same layout as Python), so two
//! people sharing a PC don't see each other's files. Signing out keeps the
//! data; signing back in reopens it.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use serde_json::{json, Value};

use super::oauth::{avatar_url, DiscordOAuth};
use crate::error::{Error, Result};
use crate::library::Library;
use crate::storage::discord::Net;
use crate::util;

pub const LEGACY_ITEMS: [&str; 9] =
    ["manifests", "index.db", "index.db-wal", "index.db-shm", "storage", "keys", "thumbnails", "config.json", "catalog_refs.json"];

pub struct AppState {
    pub root: PathBuf,
    pub users_root: PathBuf,
    pub oauth: RwLock<Option<Arc<DiscordOAuth>>>,
    pub redirect_uri: String,
    pub oauth_problem: String,
    pub net: Net,
    library: RwLock<Option<Arc<Library>>>,
    user: RwLock<Option<Value>>,
    lock: tokio::sync::Mutex<()>,
    /// Starts background services when a library opens (off in some tests).
    pub start_services: bool,
    /// YouTube import (yt-dlp and helpers live in <data>/tools, shared by all users)
    pub importer: Arc<crate::media::ytdlp::Importer>,
    /// The Shrink page: smaller copies of videos, with the same FFmpeg.
    pub shrinker: Arc<crate::media::shrink::Shrinker>,
    /// On a phone: YouTube imports a computer does for it.
    pub errands: Arc<crate::peer::errand::Errands>,
    pub phone: std::sync::atomic::AtomicBool,
    /// What the music player in the window is playing, for the tray menu.
    pub now_playing: std::sync::Mutex<Option<Value>>,
}

fn set_owner(lib: &Library, profile: &Value) {
    let (shown, username) = (util::as_str(profile.get("display_name")), util::as_str(profile.get("username")));
    *lib.owner_name.write().unwrap() = if shown.is_empty() { username } else { shown }.to_string();
    *lib.owner_username.write().unwrap() = username.to_string();
}

impl AppState {
    pub fn new(root: &Path, redirect_uri: &str, problem: &str, net: Net) -> AppState {
        let tools = Arc::new(crate::media::ytdlp::Tools::new(&root.join("tools")));
        AppState {
            root: root.to_path_buf(),
            users_root: root.join("users"),
            oauth: RwLock::new(None),
            redirect_uri: redirect_uri.into(),
            oauth_problem: problem.into(),
            net,
            library: RwLock::new(None),
            user: RwLock::new(None),
            lock: tokio::sync::Mutex::new(()),
            start_services: true,
            importer: Arc::new(crate::media::ytdlp::Importer::new(tools.clone())),
            shrinker: Arc::new(crate::media::shrink::Shrinker::new(tools)),
            errands: Default::default(),
            phone: cfg!(any(target_os = "android", target_os = "ios")).into(),
            now_playing: std::sync::Mutex::new(None),
        }
    }

    pub fn user_dir(&self, id: &str) -> Result<PathBuf> {
        if !util::is_snowflake(id) {
            return Err(Error::Invalid("invalid user id".into()));
        }
        Ok(self.users_root.join(id))
    }

    pub fn session_file(&self) -> PathBuf {
        self.root.join("session.json")
    }

    pub fn app_config_file(&self) -> PathBuf {
        self.root.join("app.json")
    }

    pub fn saved_client_id(&self) -> String {
        util::as_str(util::read_json_object(&self.app_config_file()).get("discord_client_id")).to_string()
    }

    /// Use the user's own Discord application for sign-in (saved for next launch).
    pub fn set_client_id(&self, client_id: &str) -> Result<()> {
        let o = DiscordOAuth::new(client_id.trim(), &self.redirect_uri, &self.net)?;
        util::write_json_pretty(&self.app_config_file(), &json!({"discord_client_id": o.client_id}), 2)?;
        *self.oauth.write().unwrap() = Some(Arc::new(o));
        Ok(())
    }

    pub fn library(&self) -> Result<Arc<Library>> {
        self.library.read().unwrap().clone().ok_or(Error::NotSignedIn)
    }

    pub fn library_opt(&self) -> Option<Arc<Library>> {
        self.library.read().unwrap().clone()
    }

    pub fn user(&self) -> Option<Value> {
        self.user.read().unwrap().clone()
    }

    pub fn config_path(&self) -> Result<PathBuf> {
        let u = self.user().ok_or(Error::NotSignedIn)?;
        Ok(self.user_dir(util::as_str(u.get("id")))?.join("config.json"))
    }

    /// Nobody has signed in on this computer yet.
    pub fn first_run(&self) -> bool {
        std::fs::read_dir(&self.users_root).map_or(true, |mut d| d.next().is_none())
    }

    /// Tell the library who is signed in (shown on links they make).
    pub fn name_owner(&self, lib: &Library) {
        if let Some(u) = self.user() {
            set_owner(lib, &u);
        }
    }

    /// Reopen the last signed-in user's library at startup.
    pub async fn resume(&self) -> bool {
        let id = util::as_str(util::read_json_object(&self.session_file()).get("user_id")).to_string();
        let Ok(dir) = self.user_dir(&id) else { return false };
        let Some(profile) = util::read_json(&dir.join("profile.json")) else { return false };
        match self.activate(profile).await {
            Ok(()) => true,
            Err(e) => {
                crate::log_warn!("Could not open the library of {id}: {e}");
                false
            }
        }
    }

    pub async fn complete_sign_in(&self, code: &str, state: &str, iss: Option<&str>) -> Result<Value> {
        let oauth = self.oauth.read().unwrap().clone().ok_or_else(|| Error::OAuth("Sign-in is not set up yet.".into()))?;
        let profile = oauth.finish(code, state, iss).await?;
        let _g = self.lock.lock().await;
        let id = util::as_str(profile.get("id")).to_string();
        let udir = self.user_dir(&id)?;
        self.migrate_legacy(&udir)?;
        std::fs::create_dir_all(&udir)?;
        util::write_json_pretty(&udir.join("profile.json"), &profile, 2)?;
        // the app's own session: which profile to reopen. No Discord token.
        util::write_json_pretty(&self.session_file(), &json!({"user_id": id}), 2)?;
        self.activate(profile.clone()).await?;
        let name = {
            let d = util::as_str(profile.get("display_name"));
            if !d.is_empty() {
                d.to_string()
            } else if !util::as_str(profile.get("username")).is_empty() {
                util::as_str(profile.get("username")).to_string()
            } else {
                "you".into()
            }
        };
        if let Some(l) = self.library_opt() {
            l.record("sign_in", &format!("Signed in with Discord as {name}"), json!({}));
        }
        Ok(self.public_user())
    }

    pub async fn sign_out(&self) {
        let _g = self.lock.lock().await;
        let _ = std::fs::remove_file(self.session_file());
        if let Some(l) = self.library_opt() {
            l.record("sign_out", "Signed out", json!({}));
        }
        self.close_library().await;
        *self.user.write().unwrap() = None;
    }

    pub fn is_phone(&self) -> bool {
        self.phone.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub async fn close_library(&self) {
        self.errands.forget();
        self.shrinker.clear().await;
        let lib = self.library.write().unwrap().take();
        if let Some(l) = lib {
            l.close().await; // pause transfers; they resume on next sign-in
        }
    }

    async fn activate(&self, profile: Value) -> Result<()> {
        self.close_library().await;
        let dir = self.user_dir(util::as_str(profile.get("id")))?;
        let lib = build_library(&dir, self.net.clone(), self.start_services).await?;
        set_owner(&lib, &profile);
        crate::media::shrink::Shrinker::clean_up(&lib);
        if !self.is_phone() {
            *lib.peer.importer.lock().unwrap() = Some(Arc::downgrade(&self.importer));
        } else if self.start_services {
            let (errands, lib) = (self.errands.clone(), lib.clone());
            tokio::spawn(async move {
                if let Err(e) = errands.resume(&lib).await {
                    crate::log_info!("Could not look for earlier import requests: {e}");
                }
            });
        }
        *self.library.write().unwrap() = Some(lib);
        *self.user.write().unwrap() = Some(profile);
        Ok(())
    }

    /// Files added before sign-in existed belong to the first user who signs in.
    fn migrate_legacy(&self, udir: &Path) -> Result<()> {
        if self.users_root.is_dir() && std::fs::read_dir(&self.users_root)?.next().is_some() {
            return Ok(());
        }
        let items: Vec<PathBuf> = LEGACY_ITEMS.iter().map(|n| self.root.join(n)).filter(|p| p.exists()).collect();
        if items.is_empty() {
            return Ok(());
        }
        std::fs::create_dir_all(udir)?;
        for item in items {
            std::fs::rename(&item, udir.join(item.file_name().unwrap()))?;
        }
        Ok(())
    }

    pub fn public_user(&self) -> Value {
        match self.user() {
            None => Value::Null,
            Some(mut u) => {
                u["avatar_url"] = avatar_url(&u);
                u
            }
        }
    }
}

/// Open one signed-in user's library and start what runs while it is open.
pub async fn build_library(dir: &Path, net: Net, services: bool) -> Result<Arc<Library>> {
    std::fs::create_dir_all(dir)?;
    let lib = Library::open(dir, net)?;
    match lib.startup_cleanup().await {
        Ok(r) => crate::log_info!("Opened library {}: cleanup {r}", dir.file_name().unwrap_or_default().to_string_lossy()),
        Err(e) => crate::log_warn!("Startup cleanup failed: {e}"),
    }
    lib.note_version(crate::VERSION);
    if services {
        lib.key_change.resume_if_needed().await; // finish a key change a crash or exit interrupted
        lib.start_services();
    }
    Ok(lib)
}
