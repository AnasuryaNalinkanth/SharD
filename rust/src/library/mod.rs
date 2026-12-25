//! The user's file library: engine + thumbnails + display metadata, and the
//! services that hang off it (transfers, sharing, folder sync, direct
//! transfers, key change, activity log, index backup).

pub mod activity;
pub mod albums;
pub mod backup;
pub mod folders;
pub mod rekey;
pub mod sync;
pub mod tables;
pub mod thumbnails;
pub mod transfers;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};

use parking_lot::ReentrantMutex;
use serde::Serialize;
use serde_json::{json, Value};

use crate::config::{Settings, UserConfig};
use crate::crypto::Keyring;
use crate::engine::streaming::{ChunkCache, RangeReader};
use crate::engine::{FileEngine, RetryPolicy};
use crate::error::{Error, Result};
use crate::manifest::{FileFilter, Manifest, ManifestStore, SharedBy, Stored};
use crate::media::strip;
use crate::storage::discord::{DiscordStorage, Net};
use crate::storage::local::LocalStorage;
use crate::storage::DynStorage;
use crate::util;
use activity::ActivityLog;
use albums::AlbumStore;
use backup::{CatalogBackup, ACTIVITY_KEY, ALBUMS_KEY, FOLDERS_KEY};
use folders::FolderStore;
use thumbnails::ThumbnailCache;

pub const MAX_VERSIONS: usize = 10;
pub const RECENT_LIMIT: usize = 100;
/// In the file index's `meta` table: "1" = leave photo and video metadata in.
const KEEP_METADATA_KEY: &str = "keep_metadata";
pub const ACTIVITY_BACKUP_DELAY: f64 = 30.0;
pub const MAX_NAME_LEN: usize = 200;
pub const OPEN_EXTERNALLY: [&str; 3] = ["video", "audio", "image"];
/// Pictures that can hold scripts, and playlists that point players at any address.
const NEVER_OPEN: [&str; 13] = ["svg", "svgz", "m3u", "m3u8", "m4u", "mxu", "pls", "asx", "nsc", "ram", "wax", "wmx", "wvx"];
/// Phone apps. Opening one can start its installation, so SharD never does.
const PHONE_APPS: [&str; 6] = ["apk", "apks", "apkm", "xapk", "aab", "ipa"];

/// Whether a file may be handed to another app. A phone has an app for
/// documents and the like, and each app there is kept apart from the rest; a
/// computer would simply run whatever it is given.
pub fn may_open_elsewhere(name: &str, kind: &str, phone: bool) -> Result<()> {
    let ext = name.rsplit('.').next().unwrap_or("").trim().to_lowercase();
    if PHONE_APPS.contains(&ext.as_str()) {
        return Err(Error::Invalid("SharD doesn't open or install apps. If you trust whoever sent it, download it and open it from your Files app.".into()));
    }
    if NEVER_OPEN.contains(&ext.as_str()) {
        return Err(Error::Invalid(format!("SharD doesn't open .{ext} files in other apps, because they can run code or load things from the internet. Download it if you trust it.")));
    }
    if !phone && !OPEN_EXTERNALLY.contains(&kind) {
        return Err(Error::Invalid("Only videos, music and pictures can be opened in another app".into()));
    }
    Ok(())
}

/// Keep only a safe display name: no folders, control or reserved chars.
/// Invisible characters that turn the text after them around: "photo\u{202e}gpj.exe"
/// is shown as "photoexe.jpg".
const REVERSING: [char; 9] = ['\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}', '\u{202e}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}'];

pub fn clean_filename(name: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    let name: String = name.nfc().collect();
    let name = name.replace('\\', "/");
    let name = name.rsplit('/').next().unwrap_or("");
    let cleaned: String = name.chars().map(|c| if (c as u32) < 0x20 || c == '\x7f' || "<>:\"/\\|?*".contains(c) || REVERSING.contains(&c) { '_' } else { c }).collect();
    let mut name = cleaned.trim_matches(|c| c == ' ' || c == '.').to_string();
    if name.chars().count() > MAX_NAME_LEN {
        let (stem, ext) = match name.rfind('.') {
            Some(i) => (name[..i].to_string(), name[i + 1..].to_string()),
            None => (String::new(), String::new()),
        };
        if !ext.is_empty() && name.contains('.') && ext.chars().count() < 16 {
            let keep = MAX_NAME_LEN - ext.chars().count() - 1;
            name = format!("{}.{}", stem.chars().take(keep).collect::<String>(), ext);
        } else {
            name = name.chars().take(MAX_NAME_LEN).collect();
        }
    }
    if name.is_empty() {
        "file".into()
    } else {
        name
    }
}

pub fn guess_mime(name: &str) -> String {
    let lower = name.to_lowercase();
    // a few types Python's table has that mime_guess spells differently
    if lower.ends_with(".zip") {
        return "application/zip".into();
    }
    mime_guess::from_path(name).first().map(|m| m.essence_str().to_string()).unwrap_or_else(|| "application/octet-stream".into())
}

pub fn kind_for(mime: &str) -> &'static str {
    let major = mime.split('/').next().unwrap_or("");
    match major {
        "image" => return "image",
        "video" => return "video",
        "audio" => return "audio",
        "text" => return "document",
        _ => {}
    }
    match mime {
        "application/pdf" => "document",
        "application/zip" | "application/x-zip-compressed" | "application/x-7z-compressed" | "application/x-rar-compressed"
        | "application/x-tar" | "application/gzip" => "archive",
        _ => "file",
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct FileInfo {
    pub id: String,
    pub name: String,
    pub size: u64,
    pub mime: String,
    pub kind: String,
    pub sha256: String,
    pub chunks: usize,
    pub created_at: String,
    pub has_thumbnail: bool,
    pub provider: String,
    pub folder_id: String,
    pub path: String,
    pub trashed_at: Option<String>,
    pub starred: bool,
    pub versions: usize,
    pub version_of: String,
    pub taken_at: Option<String>,
    pub shared_by: Option<SharedBy>,
    #[serde(skip)]
    pub created_ts: f64,
    #[serde(skip)]
    pub trashed_ts: Option<f64>,
}

impl FileInfo {
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap()
    }
}

/// When each file was last opened (this PC only; not backed up). The
/// `recents` table of the file index (0.11.0+), or `recents.json`.
pub struct RecentStore {
    persist: tables::Persist,
    lock: Mutex<()>,
}

impl RecentStore {
    pub fn open(persist: &tables::Persist) -> RecentStore {
        RecentStore { persist: persist.clone(), lock: Mutex::new(()) }
    }

    pub fn load(&self) -> HashMap<String, f64> {
        match &self.persist {
            tables::Persist::Db(db) => db.with(tables::load_recents).unwrap_or_else(|e| {
                crate::log_warn!("Could not read recently opened files: {e}");
                HashMap::new()
            }),
            tables::Persist::Json(path) => {
                util::read_json_object(path).into_iter().filter_map(|(k, v)| util::as_f64(Some(&v)).map(|f| (k, f))).collect()
            }
        }
    }

    /// Apply `f` to the whole list and save what changed (only those rows
    /// in the database). `f` returns false when nothing changed.
    fn change(&self, f: impl FnOnce(&mut HashMap<String, f64>) -> bool) {
        let _g = self.lock.lock().unwrap();
        let before = self.load();
        let mut d = before.clone();
        if !f(&mut d) {
            return;
        }
        if d.len() > 2 * RECENT_LIMIT {
            let mut v: Vec<(String, f64)> = d.into_iter().collect();
            v.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
            v.truncate(RECENT_LIMIT);
            d = v.into_iter().collect();
        }
        let r = match &self.persist {
            tables::Persist::Db(db) => db.transaction(|tx| {
                for k in before.keys().filter(|k| !d.contains_key(*k)) {
                    tables::delete_recent(tx, k)?;
                }
                for (k, t) in d.iter().filter(|(k, t)| before.get(*k).map(|b| b.to_bits()) != Some(t.to_bits())) {
                    tables::put_recent(tx, k, *t)?;
                }
                Ok(())
            }),
            tables::Persist::Json(path) => {
                let m: serde_json::Map<String, Value> = d.into_iter().map(|(k, v)| (k, json!(v))).collect();
                util::write_json(path, &Value::Object(m))
            }
        };
        if let Err(e) = r {
            crate::log_warn!("Could not save recently opened files: {e}");
        }
    }

    pub fn touch(&self, id: &str) {
        self.change(|d| {
            d.insert(id.into(), util::now());
            true
        })
    }

    pub fn forget(&self, id: &str) {
        self.change(|d| d.remove(id).is_some())
    }

    pub fn replace(&self, old: &str, new: &str) {
        self.change(|d| match d.remove(old) {
            Some(t) => {
                let cur = d.get(new).copied().unwrap_or(0.0);
                d.insert(new.into(), t.max(cur));
                true
            }
            None => false,
        })
    }

    pub fn prune(&self, known: &HashSet<String>) {
        self.change(|d| {
            let before = d.len();
            d.retain(|k, _| known.contains(k));
            d.len() != before
        })
    }
}

/// Filters for `Library::search`.
#[derive(Default, Clone)]
pub struct Search {
    /// None = everywhere, Some("") = top level, else that folder.
    pub folder: Option<String>,
    pub recursive: bool,
    pub q: String,
    pub kinds: Option<HashSet<String>>,
    pub since: Option<f64>,
    pub until: Option<f64>,
    pub trash: bool,
    pub starred: bool,
}

pub struct Library {
    pub root: PathBuf,
    pub net: Net,
    pub engine: Arc<FileEngine>,
    pub thumbs: Arc<ThumbnailCache>,
    pub folders: Arc<FolderStore>,
    pub albums: Arc<AlbumStore>,
    /// music playlists: same shape as photo albums (collection kind "playlist")
    pub playlists: Arc<AlbumStore>,
    /// where folders, albums, playlists, recents and backup references live
    pub side: tables::Persist,
    pub music_scanning: std::sync::atomic::AtomicBool,
    /// tags an import already knows (album, track number…), applied over the
    /// file's own tags once its upload is stored
    pub tag_hints: Mutex<HashMap<String, crate::manifest::MediaTags>>,
    /// where streamed pieces came from, per file (the last few played)
    pub stream_stats: Mutex<Vec<(String, Arc<crate::engine::streaming::SourceStats>)>>,
    pub recents: RecentStore,
    pub activity: Arc<ActivityLog>,
    pub chunk_cache: Arc<ChunkCache>,
    backup: RwLock<Option<Arc<CatalogBackup>>>,
    dhash: Mutex<HashMap<String, Option<u64>>>,
    pub meta_lock: ReentrantMutex<()>,
    defer: AtomicUsize,
    activity_timer: Mutex<Option<tokio::task::JoinHandle<()>>>,
    pub transfers: Arc<transfers::TransferManager>,
    pub sharing: Arc<crate::sharing::Sharing>,
    /// links other people send files to
    pub receiving: Arc<crate::sharing::receive::Receiving>,
    pub sync: Arc<sync::FolderSync>,
    pub peer: Arc<crate::peer::service::PeerService>,
    pub key_change: Arc<rekey::KeyChange>,
    pub owner_name: RwLock<String>,
    /// the Discord username behind `owner_name`
    pub owner_username: RwLock<String>,
    me: Weak<Library>,
}

impl Library {
    /// Open one signed-in user's library under `root` (`users/<id>`).
    pub fn open(root: &Path, net: Net) -> Result<Arc<Library>> {
        let cfg = UserConfig::open(&root.join("config.json"));
        let settings = Settings::for_user(&cfg, root);
        let local: DynStorage = Arc::new(LocalStorage::new(&root.join("storage"), settings.local_object_limit)?);
        let store = ManifestStore::open(&root.join("manifests"))?;
        let keyring = Arc::new(Keyring::open(&root.join("keys"))?);
        let engine = if settings.provider == "discord" {
            let discord: DynStorage = Arc::new(DiscordStorage::new(&net, &cfg.discord_bot_token, &cfg.discord_channel_id, settings.discord_max_upload)?);
            FileEngine::new(discord, store, settings.chunk_size, &root.join("staging"), RetryPolicy::default(), vec![local], Some(keyring), settings.encrypt)?
        } else {
            let chunk = settings.chunk_size.min(settings.local_object_limit as u64);
            FileEngine::new(local, store, chunk, &root.join("staging"), RetryPolicy::default(), vec![], Some(keyring), settings.encrypt)?
        };
        let lib = Library::with_engine(root, net.clone(), engine)?;
        if !cfg.discord_bot_token.is_empty() && util::is_snowflake(&cfg.discord_index_channel_id) {
            if let Ok(idx) = DiscordStorage::new(&net, &cfg.discord_bot_token, &cfg.discord_index_channel_id, crate::config::DEFAULT_DISCORD_MAX_UPLOAD_BYTES) {
                lib.set_backup(Some(Arc::new(idx)));
            }
        }
        Ok(lib)
    }

    pub fn with_engine(root: &Path, net: Net, engine: FileEngine) -> Result<Arc<Library>> {
        let engine = Arc::new(engine);
        let base = engine.store.root.parent().unwrap_or(root).to_path_buf();
        let activity = Arc::new(ActivityLog::open(&base.join("activity"), engine.keyring.clone())?);
        // folders, albums, playlists, recents and backup references: in the
        // file index once their JSON files moved in (automatic, see tables.rs)
        let side = match tables::open_side_tables(engine.store.db(), &base) {
            Some(db) => tables::Persist::Db(db),
            None => tables::Persist::Json(base.clone()),
        };
        let json = |name: &str| match &side {
            tables::Persist::Db(db) => tables::Persist::Db(db.clone()),
            tables::Persist::Json(dir) => tables::Persist::Json(dir.join(name)),
        };
        let lib = Arc::new_cyclic(|me: &Weak<Library>| Library {
            root: base.clone(),
            net: net.clone(),
            thumbs: Arc::new(ThumbnailCache::open(&base.join("thumbnails"))),
            folders: Arc::new(FolderStore::open(&json("folders.json"))),
            albums: Arc::new(AlbumStore::open(&json("albums.json"), tables::KIND_ALBUM)),
            playlists: Arc::new(AlbumStore::open(&json("playlists.json"), tables::KIND_PLAYLIST)),
            music_scanning: Default::default(),
            tag_hints: Default::default(),
            stream_stats: Mutex::new(Vec::new()),
            recents: RecentStore::open(&json("recents.json")),
            side: side.clone(),
            activity: activity.clone(),
            chunk_cache: Arc::new(ChunkCache::default()),
            backup: RwLock::new(None),
            dhash: Mutex::new(HashMap::new()),
            meta_lock: ReentrantMutex::new(()),
            defer: AtomicUsize::new(0),
            activity_timer: Mutex::new(None),
            transfers: Arc::new(transfers::TransferManager::new(me.clone(), &engine.staging_root.parent().unwrap_or(&base).join("transfers"))),
            sharing: Arc::new(crate::sharing::Sharing::new(me.clone(), &base, net.clone())),
            receiving: Arc::new(crate::sharing::receive::Receiving::new(me.clone(), net.clone(), engine.store.db().cloned())),
            sync: Arc::new(sync::FolderSync::new(me.clone(), &base)),
            peer: Arc::new(crate::peer::service::PeerService::new(me.clone(), &base, net.clone())),
            key_change: Arc::new(rekey::KeyChange::new(me.clone())),
            owner_name: RwLock::new(String::new()),
            owner_username: RwLock::new(String::new()),
            engine: engine.clone(),
            me: me.clone(),
        });
        let weak = Arc::downgrade(&lib);
        *activity.on_change.lock().unwrap() = Some(Box::new(move || {
            if let Some(l) = weak.upgrade() {
                l.activity_changed();
            }
        }));
        Ok(lib)
    }

    pub fn arc(&self) -> Arc<Library> {
        self.me.upgrade().expect("library alive")
    }

    pub fn store(&self) -> &ManifestStore {
        &self.engine.store
    }

    pub fn keyring(&self) -> &Keyring {
        self.engine.keyring.as_deref().expect("SharD always has a keyring")
    }

    // --- index backup -----------------------------------------------------------

    pub fn backup(&self) -> Option<Arc<CatalogBackup>> {
        self.backup.read().unwrap().clone()
    }

    /// Connect (or drop) the #shard-index backup.
    pub fn set_backup(&self, adapter: Option<DynStorage>) {
        let b = adapter.map(|a| {
            let b = Arc::new(CatalogBackup::new(
                a,
                self.engine.clone(),
                self.thumbs.clone(),
                self.engine.keyring.clone().expect("keyring"),
                backup::RefStore::open(&self.side, &self.root.join("catalog_refs.json")),
                self.folders.clone(),
                self.albums.clone(),
                self.activity.clone(),
            ));
            *b.playlists.write().unwrap() = Some(self.playlists.clone());
            *b.receive.write().unwrap() = Some(self.receiving.store.clone());
            b
        });
        *self.backup.write().unwrap() = b;
    }

    fn deferring(&self) -> bool {
        self.defer.load(Ordering::SeqCst) > 0
    }

    /// Bulk actions: mark changed entries instead of rewriting each one,
    /// then catch up in the background.
    pub fn begin_deferred(&self) {
        self.defer.fetch_add(1, Ordering::SeqCst);
    }

    pub fn end_deferred(&self) {
        self.defer.fetch_sub(1, Ordering::SeqCst);
        if let Some(b) = self.backup() {
            tokio::spawn(async move {
                b.sync().await;
            });
        }
    }

    pub async fn backup_file(&self, id: &str) {
        let Some(b) = self.backup() else { return };
        if self.deferring() {
            b.mark_dirty(id);
            return;
        }
        if let Err(e) = b.backup(id).await {
            crate::log_warn!("File list backup failed for {id}: {e}"); // the file is stored; sync retries later
        }
    }

    pub async fn backup_table(&self, key: &str) {
        let Some(b) = self.backup() else { return };
        if self.deferring() {
            b.mark_dirty(key);
            return;
        }
        if let Err(e) = b.backup_table(key).await {
            crate::log_warn!("Backup of {key} failed: {e}");
        }
    }

    // --- activity -----------------------------------------------------------------

    pub fn record(&self, t: &str, text: &str, details: Value) {
        self.activity.record(t, text, details);
    }

    pub fn note_version(&self, version: &str) {
        let path = self.activity.root.join("version.txt");
        let last = std::fs::read_to_string(&path).map(|s| s.trim().to_string()).unwrap_or_default();
        if last == version {
            return;
        }
        if !last.is_empty() {
            self.record("app_updated", &format!("Updated SharD from {last} to {version}"), json!({"previous": last, "version": version}));
        }
        let _ = util::atomic_write(&path, version.as_bytes(), false);
    }

    fn activity_changed(&self) {
        let Some(b) = self.backup() else { return };
        b.mark_dirty(ACTIVITY_KEY);
        let mut timer = self.activity_timer.lock().unwrap();
        if timer.as_ref().is_some_and(|t| !t.is_finished()) {
            return;
        }
        let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
        let weak = self.me.clone();
        *timer = Some(rt.spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs_f64(ACTIVITY_BACKUP_DELAY)).await;
            if let Some(l) = weak.upgrade() {
                l.flush_activity_backup().await;
            }
        }));
    }

    pub async fn flush_activity_backup(&self) {
        if let Some(b) = self.backup() {
            if let Err(e) = b.backup_table(ACTIVITY_KEY).await {
                crate::log_warn!("Activity log backup failed: {e}"); // stays dirty
            }
        }
    }

    /// `'Trip.jpg'`, `3 files`, `'Photos' and 2 files` (activity text).
    pub fn describe_files(&self, file_ids: &[String], folder_ids: &[String]) -> String {
        let names: Vec<String> =
            folder_ids.iter().map(|f| self.folders.get(f).map(|x| util::quoted(&x.name)).unwrap_or_else(|_| "a folder".into())).collect();
        let first = if file_ids.len() == 1 { self.store().load(&file_ids[0]).map(|m| m.original_filename.clone()).unwrap_or_default() } else { String::new() };
        if file_ids.len() == 1 && names.is_empty() {
            return if first.is_empty() { "a file".into() } else { util::quoted(&first) };
        }
        let mut parts = if names.len() <= 1 { names.clone() } else { vec![format!("{} folders", names.len())] };
        if !file_ids.is_empty() {
            parts.push(if file_ids.len() == 1 && !first.is_empty() { util::quoted(&first) } else { format!("{} files", file_ids.len()) });
        }
        if parts.is_empty() {
            "nothing".into()
        } else {
            parts.join(" and ")
        }
    }

    // --- file info --------------------------------------------------------------------

    pub fn info(&self, id: &str, s: &Stored, versions: Option<usize>) -> FileInfo {
        let m = &s.manifest;
        let mime = guess_mime(&m.original_filename);
        let folder = self.folders.resolve(&m.folder_id);
        let versions = versions.unwrap_or_else(|| self.store().version_count(id));
        FileInfo {
            id: id.into(),
            name: m.original_filename.clone(),
            size: m.size_bytes,
            kind: kind_for(&mime).into(),
            mime,
            sha256: m.sha256.clone(),
            chunks: m.chunks.len(),
            created_at: util::iso_utc(s.mtime),
            has_thumbnail: self.thumbs.has(id),
            provider: m.provider.clone(),
            path: if folder.is_empty() { String::new() } else { self.folders.path_of(&folder) },
            folder_id: folder,
            trashed_at: m.trashed_at.filter(|t| *t != 0.0).map(util::iso_utc),
            starred: m.starred,
            versions,
            version_of: m.version_of.clone(),
            taken_at: m.taken_at.filter(|t| *t != 0.0).map(util::iso_utc),
            shared_by: m.shared_by.clone(),
            created_ts: s.mtime,
            trashed_ts: m.trashed_at,
        }
    }

    pub fn get(&self, id: &str) -> Result<FileInfo> {
        let s = self.store().get(id)?;
        Ok(self.info(id, &s, None))
    }

    pub fn in_trash(&self, m: &Manifest) -> bool {
        m.trashed_at.is_some() || self.folders.in_trash(&m.folder_id)
    }

    pub fn check_disk_space(&self, size: u64) -> Result<()> {
        let (_, free) = util::disk_free(&self.engine.staging_root);
        if free < 2 * size + 100_000_000 {
            return Err(Error::DiskSpace(format!("Not enough free disk space for {size} bytes")));
        }
        Ok(())
    }

    /// Uploads may go into any folder that exists and isn't in the trash.
    pub fn check_upload_folder(&self, folder_id: &str) -> Result<String> {
        if !folder_id.is_empty() {
            if !self.folders.exists(folder_id) {
                return Err(Error::UnknownFolder(folder_id.into()));
            }
            if self.folders.in_trash(folder_id) {
                return Err(Error::Folder("That folder is in the trash".into()));
            }
        }
        Ok(folder_id.to_string())
    }

    /// Store a file right now (the API's direct upload; the app uses transfers).
    pub async fn add(&self, source: &Path, name: &str, folder_id: &str) -> Result<FileInfo> {
        self.check_upload_folder(folder_id)?;
        let name = clean_filename(name);
        // cleaned in a copy: `source` may be the person's own file
        let copy = self.engine.staging_root.join(format!(".clean-{}.part", util::new_id()));
        let result = self.add_cleaned(source, &copy, &name, folder_id).await;
        let _ = std::fs::remove_file(&copy);
        result
    }

    async fn add_cleaned(&self, source: &Path, copy: &Path, name: &str, folder_id: &str) -> Result<FileInfo> {
        let mut source = source;
        let taken = self.taken_at(source, name).await;
        if self.strips_metadata() && strip::applies(name) {
            let (from, to, n) = (source.to_path_buf(), copy.to_path_buf(), name.to_string());
            crate::engine::cpu(move || -> Result<()> {
                std::fs::copy(&from, &to)?;
                strip::strip_file(&to, &n)?;
                Ok(())
            })
            .await?;
            source = copy;
        }
        let (id, _) = self.engine.store_file(source, Some(name)).await?;
        if !folder_id.is_empty() {
            self.set_meta(&id, |m| m.folder_id = folder_id.to_string())?;
        }
        self.finish_add(&id, source, taken).await;
        self.get(&id)
    }

    /// Whether photos and videos lose their metadata before they are
    /// encrypted. On unless turned off in Settings.
    pub fn strips_metadata(&self) -> bool {
        self.store().db().and_then(|db| db.meta(KEEP_METADATA_KEY).ok().flatten()).as_deref() != Some("1")
    }

    pub fn set_strips_metadata(&self, on: bool) -> Result<()> {
        let db = self.store().db().ok_or_else(|| Error::User("Your file list isn't in the database yet".into()))?;
        db.transaction(|tx| crate::index_db::meta_set(tx, KEEP_METADATA_KEY, if on { "0" } else { "1" }))
    }

    /// When a photo or video was taken. Read before its metadata goes; it is
    /// kept in the file list, which is encrypted before it leaves this PC.
    pub async fn taken_at(&self, source: &Path, name: &str) -> Option<f64> {
        let (src, mime) = (source.to_path_buf(), guess_mime(name));
        let applies = strip::applies(name);
        crate::engine::cpu(move || {
            if mime.starts_with("video/") {
                strip::video_taken_at(&src)
            } else if applies {
                thumbnails::taken_at(&src)
            } else {
                None
            }
        })
        .await
    }

    /// After a file is stored: thumbnail (images), the date it was taken,
    /// file-list backup and version history.
    pub async fn finish_add(&self, id: &str, source: &Path, taken: Option<f64>) {
        let name = match self.store().load(id) {
            Ok(m) => m.original_filename.clone(),
            Err(_) => return,
        };
        if guess_mime(&name).starts_with("image/") {
            let (thumbs, src, fid) = (self.thumbs.clone(), source.to_path_buf(), id.to_string());
            crate::engine::cpu(move || thumbs.make_from_file(&fid, &src)).await;
        }
        if taken.is_some() {
            let _ = self.set_meta(id, |m| m.taken_at = taken);
        }
        if guess_mime(&name).starts_with("audio/") {
            self.read_tags_from_file(id, source).await;
        }
        self.backup_file(id).await;
        if let Err(e) = self.supersede(id).await {
            crate::log_warn!("Could not add {id} to version history: {e}");
        }
    }

    // --- version history ---------------------------------------------------------------

    async fn supersede(&self, id: &str) -> Result<()> {
        let old_id = {
            let _g = self.meta_lock.lock();
            let m = self.store().load(id)?;
            if !m.version_of.is_empty() || self.in_trash(&m) {
                return Ok(());
            }
            let where_ = self.folders.resolve(&m.folder_id);
            let name = util::fold(&m.original_filename);
            let same = self.store().select(&FileFilter::current()).into_iter().filter(|(fid, s)| {
                let o = &s.manifest;
                fid != id && o.version_of.is_empty() && !self.in_trash(o) && util::fold(&o.original_filename) == name && self.folders.resolve(&o.folder_id) == where_
            });
            let Some((old_id, old)) = same.max_by(|a, b| a.1.mtime.partial_cmp(&b.1.mtime).unwrap_or(std::cmp::Ordering::Equal)) else {
                return Ok(());
            };
            self.make_current(id, &old_id)?;
            if old.manifest.starred {
                self.set_meta(id, |m| m.starred = true)?;
            }
            old_id
        };
        self.backup_versions(id).await;
        self.on_replaced(&old_id, id).await;
        self.prune_versions(id).await;
        Ok(())
    }

    async fn backup_versions(&self, id: &str) {
        let ids: Vec<String> = std::iter::once(id.to_string())
            .chain(self.store().select(&FileFilter::versions_of(id)).into_iter().map(|(f, _)| f))
            .collect();
        for f in ids {
            self.backup_file(&f).await;
        }
    }

    pub async fn on_replaced(&self, old: &str, new: &str) {
        self.recents.replace(old, new);
        if self.albums.replace_file(old, new) {
            self.backup_table(ALBUMS_KEY).await;
        }
        if self.playlists.replace_file(old, new) {
            self.backup_table(backup::PLAYLISTS_KEY).await;
        }
    }

    /// `old` and its older copies become versions of `new`.
    fn make_current(&self, new: &str, old: &str) -> Result<()> {
        for (fid, _) in self.store().select(&FileFilter::versions_of(old)) {
            self.set_meta(&fid, |m| m.version_of = new.to_string())?;
        }
        self.set_meta(old, |m| {
            m.version_of = new.to_string();
            m.starred = false;
        })?;
        Ok(())
    }

    async fn prune_versions(&self, id: &str) {
        for v in self.versions(id).into_iter().skip(MAX_VERSIONS) {
            if let Err(e) = self.delete_one(&v.id).await {
                crate::log_warn!("Could not delete old version {}: {e}", v.id);
            }
        }
    }

    /// Older copies of a file, newest first.
    pub fn versions(&self, id: &str) -> Vec<FileInfo> {
        let mut out: Vec<FileInfo> =
            self.store().select(&FileFilter::versions_of(id)).into_iter().map(|(f, s)| self.info(&f, &s, Some(0))).collect();
        out.sort_by(|a, b| b.created_ts.partial_cmp(&a.created_ts).unwrap_or(std::cmp::Ordering::Equal));
        out
    }

    /// Make an older copy current again; the current one becomes a version.
    pub async fn restore_version(&self, version_id: &str) -> Result<FileInfo> {
        let cur_id = {
            let _g = self.meta_lock.lock();
            let v = self.store().load(version_id)?;
            if v.version_of.is_empty() {
                return self.get(version_id);
            }
            let cur_id = v.version_of.clone();
            let cur = self.store().load(&cur_id)?;
            self.set_meta(version_id, |m| {
                m.version_of = String::new();
                m.folder_id = cur.folder_id.clone();
                m.trashed_at = cur.trashed_at;
                m.starred = cur.starred;
                m.original_filename = cur.original_filename.clone();
            })?;
            self.make_current(version_id, &cur_id)?;
            self.set_meta(&cur_id, |m| m.trashed_at = None)?;
            cur_id
        };
        self.backup_versions(version_id).await;
        self.on_replaced(&cur_id, version_id).await;
        self.get(version_id)
    }

    // --- listing -------------------------------------------------------------------------

    pub fn list(&self) -> Vec<FileInfo> {
        self.search(&Search::default()).unwrap_or_default()
    }

    /// Files, newest first (see `Search`).
    pub fn search(&self, s: &Search) -> Result<Vec<FileInfo>> {
        let words: Vec<String> = util::fold(&s.q).split_whitespace().map(|w| w.to_string()).collect();
        let scope: Option<HashSet<String>> = match s.folder.as_deref() {
            Some(f) if !f.is_empty() => {
                if !self.folders.exists(f) {
                    return Err(Error::UnknownFolder(f.into()));
                }
                Some(if s.recursive { self.folders.descendants(f) } else { std::iter::once(f.to_string()).collect() })
            }
            _ => None,
        };
        // the database narrows it down (current copies, starred, trashed,
        // these folders); the rest (folder trash, names, kinds) is checked here
        let filter = FileFilter {
            current: true,
            starred: s.starred,
            trashed: s.trash,
            folders: scope.as_ref().map(|sc| sc.iter().cloned().collect()),
            ..Default::default()
        };
        let items = self.store().select(&filter);
        let counts = self.store().version_counts();
        let mut out = Vec::new();
        for (fid, st) in &items {
            let m = &st.manifest;
            if !m.version_of.is_empty() || (s.starred && !m.starred) {
                continue;
            }
            if s.trash {
                if m.trashed_at.is_none() || self.folders.in_trash(&m.folder_id) {
                    continue;
                }
            } else if self.in_trash(m) {
                continue;
            }
            let where_ = self.folders.resolve(&m.folder_id);
            if scope.as_ref().is_some_and(|sc| !sc.contains(&where_)) {
                continue;
            }
            if s.folder.as_deref() == Some("") && !s.recursive && !where_.is_empty() {
                continue;
            }
            let info = self.info(fid, st, Some(counts.get(fid).copied().unwrap_or(0)));
            if s.kinds.as_ref().is_some_and(|k| !k.is_empty() && !k.contains(&info.kind)) {
                continue;
            }
            if s.since.is_some_and(|t| info.created_ts < t) || s.until.is_some_and(|t| info.created_ts > t) {
                continue;
            }
            if !words.is_empty() {
                let hay = util::fold(&format!("{} {}", info.name, info.path));
                if !words.iter().all(|w| hay.contains(w.as_str())) {
                    continue;
                }
            }
            out.push(info);
        }
        if s.trash {
            out.sort_by(|a, b| b.trashed_ts.unwrap_or(0.0).partial_cmp(&a.trashed_ts.unwrap_or(0.0)).unwrap_or(std::cmp::Ordering::Equal));
        } else {
            out.sort_by(|a, b| b.created_ts.partial_cmp(&a.created_ts).unwrap_or(std::cmp::Ordering::Equal));
        }
        Ok(out)
    }

    // --- rename, move, trash -------------------------------------------------------------

    /// Rewrite a manifest's metadata, keeping its upload time. The caller
    /// refreshes the backup entry (`backup_file`).
    pub fn set_meta(&self, id: &str, change: impl FnOnce(&mut Manifest)) -> Result<()> {
        let _g = self.meta_lock.lock();
        let mut m = (*self.store().load(id)?).clone();
        change(&mut m);
        self.store().save_keep_time(id, &m)
    }

    async fn set_meta_backed(&self, id: &str, change: impl FnOnce(&mut Manifest)) -> Result<FileInfo> {
        self.set_meta(id, change)?;
        self.backup_file(id).await;
        self.get(id)
    }

    pub async fn set_starred(&self, id: &str, starred: bool) -> Result<FileInfo> {
        let m = self.store().load(id)?;
        if !m.version_of.is_empty() {
            return Err(Error::Invalid("An older version can't be starred".into()));
        }
        if m.starred == starred {
            return self.get(id);
        }
        self.set_meta_backed(id, |m| m.starred = starred).await
    }

    pub fn mark_opened(&self, id: &str) -> Result<()> {
        self.store().load(id)?;
        self.recents.touch(id);
        Ok(())
    }

    /// Files opened or uploaded lately, most recent first.
    pub fn recent(&self, limit: usize) -> Vec<Value> {
        let opened = self.recents.load();
        let mut out: Vec<(f64, Value)> = self
            .list()
            .into_iter()
            .map(|info| {
                let at = opened.get(&info.id).copied().unwrap_or(0.0);
                let up = info.created_ts;
                let mut d = info.to_value();
                d["recent_at"] = json!(util::iso_utc(at.max(up)));
                d["recent_reason"] = json!(if at > up { "opened" } else { "uploaded" });
                (at.max(up), d)
            })
            .collect();
        out.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        out.into_iter().take(limit).map(|x| x.1).collect()
    }

    /// How much is stored: by type, by place and by state.
    pub fn usage(&self) -> Value {
        let items = self.store().items();
        let mut by_kind: serde_json::Map<String, Value> = serde_json::Map::new();
        let mut places: Vec<(String, Value)> = Vec::new();
        let (mut files, mut versions, mut trash) = (0u64, 0u64, 0u64);
        for (_, s) in &items {
            let m = &s.manifest;
            if !m.version_of.is_empty() {
                versions += m.size_bytes;
            } else if self.in_trash(m) {
                trash += m.size_bytes;
            } else {
                files += m.size_bytes;
                let k = kind_for(&guess_mime(&m.original_filename));
                let cur = by_kind.get(k).and_then(|v| v.as_u64()).unwrap_or(0);
                by_kind.insert(k.into(), json!(cur + m.size_bytes));
            }
            let channel = if m.provider == "discord" {
                m.chunks.first().map(|c| c.storage_ref.split(':').next().unwrap_or("").to_string()).unwrap_or_default()
            } else {
                String::new()
            };
            let key = format!("{}:{channel}", m.provider);
            match places.iter_mut().find(|(k, _)| *k == key) {
                Some((_, p)) => {
                    p["bytes"] = json!(p["bytes"].as_u64().unwrap_or(0) + m.size_bytes);
                    p["files"] = json!(p["files"].as_u64().unwrap_or(0) + 1);
                }
                None => places.push((key, json!({"provider": m.provider, "channel_id": channel, "bytes": m.size_bytes, "files": 1}))),
            }
        }
        let mut places: Vec<Value> = places.into_iter().map(|p| p.1).collect();
        places.sort_by_key(|p| std::cmp::Reverse(p["bytes"].as_u64().unwrap_or(0)));
        let (total_disk, free) = util::disk_free(&self.engine.staging_root);
        json!({
            "total": files + versions + trash, "files": files, "versions": versions, "trash": trash,
            "by_kind": by_kind, "places": places, "disk": {"total": total_disk, "free": free},
            "file_count": items.iter().filter(|(_, s)| s.manifest.version_of.is_empty()).count(),
        })
    }

    // --- albums --------------------------------------------------------------------------

    fn live(&self) -> HashMap<String, Stored> {
        self.store().select(&FileFilter::current()).into_iter().filter(|(_, s)| !self.in_trash(&s.manifest)).collect()
    }

    fn album_value(&self, id: &str, a: &albums::Album, live: &HashMap<String, Stored>) -> Value {
        let files: Vec<&String> = a.files.iter().filter(|f| live.contains_key(*f)).collect();
        let cover = files.iter().rev().find(|f| self.thumbs.has(f)).map(|f| json!(f)).unwrap_or(Value::Null);
        json!({"id": id, "name": a.name, "count": files.len(), "cover": cover,
               "created_at": util::iso_opt(Some(a.created_at)), "updated_at": util::iso_opt(Some(a.updated_at))})
    }

    pub fn album_list(&self) -> Vec<Value> {
        let live = self.live();
        let mut out: Vec<(f64, Value)> = self.albums.export().iter().map(|(id, a)| (a.updated_at, self.album_value(id, a, &live))).collect();
        out.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        out.into_iter().map(|x| x.1).collect()
    }

    pub fn album(&self, id: &str) -> Result<Value> {
        let a = self.albums.get(id)?;
        let live = self.live();
        let mut out = self.album_value(id, &a, &live);
        let counts = self.store().version_counts();
        out["files"] = Value::Array(
            a.files.iter().filter_map(|f| live.get(f).map(|s| self.info(f, s, Some(counts.get(f).copied().unwrap_or(0))).to_value())).collect(),
        );
        Ok(out)
    }

    fn check_album_files(&self, files: &[String]) -> Result<()> {
        for f in files {
            if !self.store().load(f)?.version_of.is_empty() {
                return Err(Error::Invalid("An older version can't go in an album".into()));
            }
        }
        Ok(())
    }

    pub async fn create_album(&self, name: &str, files: &[String]) -> Result<Value> {
        self.check_album_files(files)?;
        let id = self.albums.create(&clean_filename(name), files)?;
        self.backup_table(ALBUMS_KEY).await;
        self.album(&id)
    }

    pub async fn rename_album(&self, id: &str, name: &str) -> Result<Value> {
        self.albums.rename(id, &clean_filename(name))?;
        self.backup_table(ALBUMS_KEY).await;
        self.album(id)
    }

    pub async fn delete_album(&self, id: &str) -> Result<()> {
        self.albums.delete(id)?;
        self.backup_table(ALBUMS_KEY).await;
        Ok(())
    }

    pub async fn album_files(&self, id: &str, add: &[String], remove: &[String]) -> Result<Value> {
        if !add.is_empty() {
            self.check_album_files(add)?;
            self.albums.add(id, add)?;
        }
        if !remove.is_empty() {
            self.albums.remove(id, remove)?;
        }
        self.backup_table(ALBUMS_KEY).await;
        self.album(id)
    }

    // --- duplicates ------------------------------------------------------------------------

    pub fn duplicates(&self, kinds: Option<&HashSet<&str>>) -> Vec<Value> {
        let files: Vec<FileInfo> = self.list().into_iter().filter(|f| kinds.is_none_or(|k| k.contains(f.kind.as_str()))).collect();
        let mut groups: Vec<(&str, Vec<FileInfo>)> = Vec::new();
        let mut seen = HashSet::new();
        let mut by_sha: Vec<(String, Vec<FileInfo>)> = Vec::new();
        for f in &files {
            match by_sha.iter_mut().find(|(s, _)| *s == f.sha256) {
                Some((_, v)) => v.push(f.clone()),
                None => by_sha.push((f.sha256.clone(), vec![f.clone()])),
            }
        }
        for (_, same) in by_sha {
            if same.len() > 1 {
                seen.extend(same.iter().map(|f| f.id.clone()));
                groups.push(("identical", same));
            }
        }
        let mut by_hash: Vec<(u64, Vec<FileInfo>)> = Vec::new();
        for f in &files {
            if f.kind != "image" || !f.has_thumbnail || seen.contains(&f.id) {
                continue;
            }
            let h = {
                let mut cache = self.dhash.lock().unwrap();
                *cache.entry(f.id.clone()).or_insert_with(|| self.thumbs.dhash(&f.id))
            };
            // flat images (one colour) say nothing
            if let Some(h) = h.filter(|h| (3..=61).contains(&h.count_ones())) {
                // near-equal hashes (a bit or two flipped by re-encoding) are the same picture
                match by_hash.iter_mut().find(|(x, _)| (*x ^ h).count_ones() <= 2) {
                    Some((_, v)) => v.push(f.clone()),
                    None => by_hash.push((h, vec![f.clone()])),
                }
            }
        }
        for (_, same) in by_hash {
            if same.len() > 1 {
                groups.push(("similar", same));
            }
        }
        groups.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.1[0].created_ts.partial_cmp(&b.1[0].created_ts).unwrap_or(std::cmp::Ordering::Equal)));
        groups.into_iter().map(|(r, fs)| json!({"reason": r, "files": fs.iter().map(|f| f.to_value()).collect::<Vec<_>>()})).collect()
    }

    /// A verified copy of a file for the app this device opens it with.
    pub async fn copy_for_player(&self, id: &str, folder: &Path) -> Result<PathBuf> {
        let info = self.get(id)?;
        may_open_elsewhere(&info.name, &info.kind, cfg!(any(target_os = "android", target_os = "ios")))?;
        std::fs::create_dir_all(folder)?;
        let now = util::now();
        if let Ok(rd) = std::fs::read_dir(folder) {
            for e in rd.flatten() {
                if let Ok(t) = util::mtime_secs(&e.path()) {
                    if e.path().is_file() && now - t > 86_400.0 {
                        let _ = std::fs::remove_file(e.path());
                    }
                }
            }
        }
        let dest = folder.join(format!("{} {}", &id[..8], info.name));
        if std::fs::metadata(&dest).ok().map(|m| m.len()) != Some(info.size) {
            self.restore_to(id, &dest, true).await?;
        }
        if info.shared_by.is_some() {
            crate::guard::mark(&dest);
        }
        let _ = util::set_mtime(&dest, util::now());
        Ok(dest)
    }

    /// (file id, path inside the zip) for these files and everything in
    /// these folders (not what is in the trash). Names are made unique.
    pub fn zip_items(&self, file_ids: &[String], folder_ids: &[String]) -> Result<Vec<(String, String)>> {
        let mut out = Vec::new();
        let mut taken = HashSet::new();
        let mut add = |fid: &str, arc: &str| {
            let (stem, ext) = match arc.rfind('.') {
                Some(i) if !arc[i + 1..].contains('/') => (&arc[..i], &arc[i + 1..]),
                _ => (arc, ""),
            };
            let mut n = 1;
            let mut cand = arc.to_string();
            while taken.contains(&util::fold(&cand)) {
                n += 1;
                cand = if ext.is_empty() { format!("{stem} ({n})") } else { format!("{stem} ({n}).{ext}") };
            }
            taken.insert(util::fold(&cand));
            out.push((fid.to_string(), cand));
        };
        for fid in file_ids {
            let m = self.store().load(fid)?;
            add(fid, &m.original_filename);
        }
        let mut inside_any: HashSet<String> = HashSet::new();
        for folder_id in folder_ids {
            self.folders.get(folder_id)?;
            inside_any.extend(self.folders.descendants(folder_id));
        }
        let live: Vec<(String, Stored)> = if folder_ids.is_empty() {
            vec![]
        } else {
            self.store()
                .select(&FileFilter { current: true, folders: Some(inside_any.into_iter().collect()), ..Default::default() })
                .into_iter()
                .filter(|(_, s)| !self.in_trash(&s.manifest))
                .collect()
        };
        for folder_id in folder_ids {
            let top = self.folders.get(folder_id)?.name;
            let base = self.folders.path_of(folder_id);
            let inside = self.folders.descendants(folder_id);
            for (fid, s) in &live {
                let where_ = self.folders.resolve(&s.manifest.folder_id);
                if inside.contains(&where_) {
                    let p = self.folders.path_of(&where_);
                    let rel = p.get(base.len()..).unwrap_or("").trim_start_matches('/');
                    let arc: Vec<&str> = [top.as_str(), rel, s.manifest.original_filename.as_str()].into_iter().filter(|x| !x.is_empty()).collect();
                    add(fid, &arc.join("/"));
                }
            }
        }
        Ok(out)
    }

    pub async fn rename(&self, id: &str, name: &str) -> Result<FileInfo> {
        let n = clean_filename(name);
        self.set_meta_backed(id, |m| m.original_filename = n).await
    }

    pub async fn move_to(&self, id: &str, folder_id: &str) -> Result<FileInfo> {
        self.store().load(id)?;
        let f = self.check_upload_folder(folder_id)?;
        self.set_meta_backed(id, |m| m.folder_id = f).await
    }

    pub async fn trash(&self, id: &str) -> Result<FileInfo> {
        let m = self.store().load(id)?;
        if m.trashed_at.is_some() {
            return self.get(id);
        }
        self.set_meta_backed(id, |m| m.trashed_at = Some(util::now())).await
    }

    /// Back to its folder, or the top level if that folder is gone or trashed.
    pub async fn restore(&self, id: &str) -> Result<FileInfo> {
        let m = self.store().load(id)?;
        let mut folder = m.folder_id.clone();
        if !folder.is_empty() && (!self.folders.exists(&folder) || self.folders.in_trash(&folder)) {
            folder.clear();
        }
        self.set_meta_backed(id, |m| {
            m.trashed_at = None;
            m.folder_id = folder;
        })
        .await
    }

    // --- folders ---------------------------------------------------------------------------

    pub fn folder_list(&self) -> Vec<Value> {
        let mut out: Vec<(String, Value)> = self
            .folders
            .export()
            .iter()
            .map(|(id, f)| {
                let path = self.folders.path_of(id);
                (
                    util::fold(&path),
                    json!({"id": id, "name": f.name, "parent": self.folders.resolve(&f.parent), "path": path,
                           "created_at": util::iso_opt(Some(f.created_at)), "trashed_at": util::iso_opt(f.trashed_at),
                           "in_trash": self.folders.in_trash(id)}),
                )
            })
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out.into_iter().map(|x| x.1).collect()
    }

    fn folder_value(&self, id: &str) -> Value {
        self.folder_list().into_iter().find(|f| f["id"] == id).unwrap_or(Value::Null)
    }

    pub async fn create_folder(&self, name: &str, parent: &str) -> Result<Value> {
        let id = self.folders.create(&clean_filename(name), parent)?;
        self.backup_table(FOLDERS_KEY).await;
        Ok(self.folder_value(&id))
    }

    /// The folder `parent/names[0]/names[1]/…`, reusing folders of the same
    /// name (not in the trash) and making the missing ones.
    pub async fn folder_path(&self, parent: &str, names: &[String]) -> Result<String> {
        self.check_upload_folder(parent)?;
        let mut cur = parent.to_string();
        let mut made = false;
        for n in names {
            let name = clean_filename(&n.replace(['/', '\\'], "_"));
            let key = util::fold(&name);
            let found = self
                .folders
                .export()
                .into_iter()
                .filter(|(_, f)| f.trashed_at.is_none() && util::fold(&f.name) == key)
                .find(|(_, f)| self.folders.resolve(&f.parent) == cur)
                .map(|(id, _)| id);
            cur = match found {
                Some(id) => id,
                None => {
                    made = true;
                    self.folders.create(&name, &cur)?
                }
            };
        }
        if made {
            self.backup_table(FOLDERS_KEY).await;
        }
        Ok(cur)
    }

    pub async fn update_folder(&self, id: &str, name: Option<&str>, parent: Option<&str>) -> Result<Value> {
        let n = name.map(clean_filename);
        self.folders.update(id, n.as_deref(), parent)?;
        self.backup_table(FOLDERS_KEY).await;
        Ok(self.folder_value(id))
    }

    pub async fn trash_folder(&self, id: &str) -> Result<Value> {
        self.folders.set_trashed(id, true)?;
        self.backup_table(FOLDERS_KEY).await;
        Ok(self.folder_value(id))
    }

    pub async fn restore_folder(&self, id: &str) -> Result<Value> {
        self.folders.set_trashed(id, false)?;
        self.backup_table(FOLDERS_KEY).await;
        Ok(self.folder_value(id))
    }

    /// For good: the folder, everything below it and the files in it.
    pub async fn delete_folder(&self, id: &str) -> Result<Value> {
        self.folders.get(id)?;
        let gone = self.folders.descendants(id);
        let files: Vec<String> =
            self.store().select(&FileFilter { current: true, folders: Some(gone.iter().cloned().collect()), ..Default::default() }).into_iter().map(|(f, _)| f).collect();
        for f in &files {
            self.delete(f).await?;
        }
        self.folders.remove(&gone)?;
        self.backup_table(FOLDERS_KEY).await;
        Ok(json!({"files_deleted": files.len(), "folders_deleted": gone.len()}))
    }

    /// Delete every trashed file and folder (and what is inside them).
    pub async fn empty_trash(&self) -> Result<Value> {
        let mut doomed: HashSet<String> = self.folders.export().keys().filter(|f| self.folders.in_trash(f)).cloned().collect();
        let files: Vec<String> =
            self.store().select(&FileFilter::current()).into_iter().filter(|(_, s)| self.in_trash(&s.manifest)).map(|(f, _)| f).collect();
        let mut failed = 0;
        for f in &files {
            if let Err(e) = self.delete(f).await {
                crate::log_warn!("Could not delete {f} while emptying the trash: {e}");
                failed += 1;
            }
        }
        if failed > 0 {
            let still: HashSet<String> = self.store().select(&FileFilter::current()).into_iter().map(|(_, s)| s.manifest.folder_id.clone()).collect();
            doomed.retain(|f| self.folders.descendants(f).is_disjoint(&still));
        }
        self.folders.remove(&doomed)?;
        if !doomed.is_empty() {
            self.backup_table(FOLDERS_KEY).await;
        }
        Ok(json!({"files_deleted": files.len() - failed, "folders_deleted": doomed.len(), "failed": failed}))
    }

    pub async fn restore_to(&self, id: &str, dest: &Path, overwrite: bool) -> Result<PathBuf> {
        let m = self.store().load(id)?;
        let peer = self.peer.own_source(id, &m);
        self.engine.restore_file(id, dest, overwrite, peer).await
    }

    /// Byte-range access for previews without a full restore.
    pub fn reader(&self, id: &str) -> Result<RangeReader> {
        let m = self.store().load(id)?;
        RangeReader::new(id, m.clone(), self.engine.adapter_for(&m)?, self.chunk_cache.clone(), self.engine.retry, self.engine.keyring())
    }

    /// For playback: like `reader`, but pieces come from this PC's own copy
    /// when it has an unchanged one, then from another of the user's PCs,
    /// then from storage (torrent-style).
    pub fn play_reader(&self, id: &str) -> Result<RangeReader> {
        let m = self.store().load(id)?;
        let r = self.reader(id)?;
        let local = self.peer.seeds.path_for(id);
        let peer = if local.is_some() { None } else { self.peer.own_source(id, &m) };
        Ok(r.with_sources(local, peer, Some(self.stream_stats_for(id))))
    }

    pub fn stream_stats_for(&self, id: &str) -> Arc<crate::engine::streaming::SourceStats> {
        let mut all = self.stream_stats.lock().unwrap();
        if let Some(i) = all.iter().position(|(f, _)| f == id) {
            let e = all.remove(i);
            all.push(e.clone());
            return e.1;
        }
        let s: Arc<crate::engine::streaming::SourceStats> = Default::default();
        all.push((id.to_string(), s.clone()));
        if all.len() > 8 {
            all.remove(0);
        }
        s
    }

    /// A preview image made by the viewer (video frame, PDF page),
    /// re-encoded, never kept as sent.
    pub async fn set_thumbnail(&self, id: &str, image: Vec<u8>) -> Result<bool> {
        self.store().load(id)?;
        let (thumbs, fid) = (self.thumbs.clone(), id.to_string());
        Ok(crate::engine::cpu(move || thumbs.make(&fid, &image)).await)
    }

    /// For good. Deleting a current file deletes its older copies too.
    pub async fn delete(&self, id: &str) -> Result<()> {
        for (fid, _) in self.store().select(&FileFilter::versions_of(id)) {
            self.delete_one(&fid).await?;
        }
        self.delete_one(id).await
    }

    async fn delete_one(&self, id: &str) -> Result<()> {
        self.engine.delete_file(id).await?;
        self.recents.forget(id);
        self.dhash.lock().unwrap().remove(id);
        if self.albums.forget_files(&std::iter::once(id.to_string()).collect()) {
            self.backup_table(ALBUMS_KEY).await;
        }
        if self.playlists.forget_files(&std::iter::once(id.to_string()).collect()) {
            self.backup_table(backup::PLAYLISTS_KEY).await;
        }
        self.chunk_cache.forget(id);
        self.thumbs.delete(id);
        if let Some(b) = self.backup() {
            if let Err(e) = b.remove(id).await {
                crate::log_warn!("Could not remove file list backup for {id}: {e}");
            }
        }
        Ok(())
    }

    /// Signing out or switching account: pause everything (resumes later).
    pub async fn close(&self) {
        self.sync.stop();
        self.key_change.stop().await;
        if let Some(t) = self.activity_timer.lock().unwrap().take() {
            t.abort(); // still marked dirty: backed up on next open
        }
        self.transfers.close(Some(std::time::Duration::from_secs(5))).await;
        self.sharing.stop();
        self.receiving.stop();
        self.peer.stop();
        self.chunk_cache.close();
    }

    pub async fn startup_cleanup(&self) -> Result<Value> {
        let known: HashSet<String> = self.store().ids().into_iter().collect();
        self.recents.prune(&known);
        let report = self.engine.reconcile(false, &self.transfers.held_refs()).await?;
        let stale: Vec<String> = self.thumbs.ids().into_iter().filter(|t| !known.contains(t)).collect();
        for t in &stale {
            self.thumbs.delete(t);
        }
        let mut v = serde_json::to_value(report)?;
        v["thumbnails_removed"] = json!(stale.len());
        Ok(v)
    }

    /// Everything that runs while the library is open.
    pub fn start_services(self: &Arc<Self>) {
        self.transfers.start();
        self.sharing.start_sweeper();
        self.receiving.start();
        self.sync.start();
        self.peer.start();
        if let Some(b) = self.backup() {
            tokio::spawn(async move {
                b.sync().await;
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filenames_are_cleaned_like_python() {
        assert_eq!(clean_filename("../a/b\\c:d?.txt"), "c_d_.txt");
        assert_eq!(clean_filename("  .. "), "file");
        assert_eq!(clean_filename("x\u{0}y"), "x_y");
        let long = format!("{}.jpeg", "a".repeat(300));
        let c = clean_filename(&long);
        assert_eq!(c.chars().count(), 200);
        assert!(c.ends_with(".jpeg"));
    }

    #[test]
    fn kinds() {
        assert_eq!(kind_for(&guess_mime("a.JPG")), "image");
        assert_eq!(kind_for(&guess_mime("a.mp4")), "video");
        assert_eq!(kind_for(&guess_mime("a.pdf")), "document");
        assert_eq!(kind_for(&guess_mime("a.zip")), "archive");
        assert_eq!(kind_for(&guess_mime("a.unknownext")), "file");
    }
}
