//! The local HTTP API (127.0.0.1 only) with the same routes, bodies and
//! status codes as the Python build, so the React app works unchanged. Every
//! /api request must carry the per-launch token (`X-SharD-Token`, or `?t=`
//! for <img>/<video> tags); no CORS headers are sent.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::{Path as P, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::Router;
use futures_util::StreamExt;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};

use super::state::AppState;
use crate::config::UserConfig;
use crate::crypto::MasterKey;
use crate::engine::streaming::{parse_range, RangeReader};
use crate::error::Error;
use crate::library::activity::{Query as ActivityQuery, CATEGORIES, TYPES};
use crate::library::{clean_filename, Library, Search};
use crate::storage::discord::{DiscordSetup, DiscordStorage, INDEX_CHANNEL_NAME, STORAGE_CHANNEL_NAME};
use crate::storage::DynStorage;
use crate::updates::Updater;
use crate::util;

pub const TOKEN_HEADER: &str = "x-shard-token";
pub const MAX_THUMBNAIL_UPLOAD: usize = 5 * 1024 * 1024;

pub struct Api {
    pub state: Arc<AppState>,
    pub token: String,
    pub max_upload: u64,
    pub updater: Arc<Updater>,
    /// The desktop window's "open in app" folder (only in the desktop app).
    pub open_dir: Option<PathBuf>,
    pub frontend: Option<&'static include_dir::Dir<'static>>,
    /// Tests swap Discord's bot setup for a fake.
    pub make_setup: Box<dyn Fn(&str) -> DiscordSetup + Send + Sync>,
    pub make_adapter: Box<dyn Fn(&str, &str, usize) -> crate::error::Result<DynStorage> + Send + Sync>,
}

impl Api {
    pub fn new(state: Arc<AppState>, token: String, max_upload: u64, updater: Arc<Updater>) -> Api {
        let net = state.net.clone();
        let net2 = state.net.clone();
        Api {
            state,
            token,
            max_upload,
            updater,
            open_dir: None,
            frontend: None,
            make_setup: Box::new(move |t| DiscordSetup::new(&net, t)),
            make_adapter: Box::new(move |t, ch, cap| Ok(Arc::new(DiscordStorage::new(&net2, t, ch, cap)?) as DynStorage)),
        }
    }

    fn lib(&self) -> Result<Arc<Library>, ApiError> {
        Ok(self.state.library()?)
    }
}

type S = State<Arc<Api>>;

// --- errors ------------------------------------------------------------------------

pub struct ApiError {
    pub status: StatusCode,
    pub detail: String,
    pub code: Option<&'static str>,
    pub needs: Option<&'static str>,
}

impl ApiError {
    pub fn new(status: u16, detail: impl Into<String>) -> ApiError {
        ApiError { status: StatusCode::from_u16(status).unwrap(), detail: detail.into(), code: None, needs: None }
    }
}

impl From<Error> for ApiError {
    fn from(e: Error) -> ApiError {
        let msg = e.to_string();
        match e {
            Error::NotSignedIn => ApiError { code: Some("signed_out"), ..ApiError::new(401, msg) },
            Error::OAuth(_) => ApiError { code: Some("oauth"), ..ApiError::new(401, msg) },
            Error::UnknownFile(_) => ApiError::new(404, "File not found"),
            Error::UnknownFolder(_) => ApiError::new(404, "Folder not found"),
            Error::UnknownAlbum(_) => ApiError::new(404, "Album not found"),
            Error::NotFound(_) => ApiError::new(404, "Not found"),
            Error::LinkLocked { needs, message } => ApiError { needs: Some(needs), ..ApiError::new(400, message) },
            Error::Folder(_) | Error::Invalid(_) | Error::User(_) | Error::Update(_) => ApiError::new(400, msg),
            Error::DiskSpace(_) => ApiError::new(507, msg),
            ref x if x.is_integrity() => ApiError::new(500, format!("File failed verification: {msg}")),
            ref x if x.is_storage() => ApiError::new(502, msg),
            _ => ApiError::new(500, msg),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut body = json!({"detail": self.detail});
        if let Some(c) = self.code {
            body["code"] = json!(c);
        }
        let mut r = (self.status, axum::Json(body)).into_response();
        if let Some(n) = self.needs {
            r.headers_mut().insert("x-shard-needs", HeaderValue::from_static(n));
        }
        r
    }
}

type R = Result<Response, ApiError>;

fn ok(v: impl serde::Serialize) -> R {
    Ok(axum::Json(serde_json::to_value(v).unwrap()).into_response())
}

fn status(code: u16, v: impl serde::Serialize) -> R {
    Ok((StatusCode::from_u16(code).unwrap(), axum::Json(serde_json::to_value(v).unwrap())).into_response())
}

fn no_content() -> R {
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// A JSON body, or the defaults when the request has none (like the
/// optional pydantic bodies). Bad JSON is a 422.
fn body<T: DeserializeOwned + Default>(b: &Bytes) -> Result<T, ApiError> {
    if b.iter().all(|c| c.is_ascii_whitespace()) {
        return Ok(T::default());
    }
    serde_json::from_slice(b).map_err(|e| ApiError::new(422, format!("Invalid request: {e}")))
}

fn need<T: DeserializeOwned>(b: &Bytes) -> Result<T, ApiError> {
    serde_json::from_slice(b).map_err(|e| ApiError::new(422, format!("Invalid request: {e}")))
}

fn len_ok(s: &str, min: usize, max: usize) -> Result<(), ApiError> {
    let n = s.chars().count();
    if n < min || n > max {
        return Err(ApiError::new(422, format!("Invalid request: length must be {min}..{max}")));
    }
    Ok(())
}

fn check_id(id: &str) -> Result<(), ApiError> {
    if util::is_id(id) {
        Ok(())
    } else {
        Err(ApiError::new(400, "Bad id"))
    }
}

/// `1`, `true`, `yes`, `on` (FastAPI's bool query parsing).
fn qbool(q: &HashMap<String, String>, k: &str) -> bool {
    q.get(k).is_some_and(|v| matches!(v.to_lowercase().as_str(), "1" | "true" | "yes" | "on"))
}

// --- router -------------------------------------------------------------------------

pub fn router(api: Arc<Api>) -> Router {
    let r = Router::new()
        // auth
        .route("/api/auth/me", get(auth_me))
        .route("/api/auth/client-id", post(auth_client_id))
        .route("/api/auth/start", post(auth_start))
        .route("/api/auth/logout", post(auth_logout))
        .route("/auth/callback", get(auth_callback))
        // files
        .route("/api/health", get(health))
        .route("/api/storage/status", get(storage_status))
        .route("/api/files", get(list_files).post(upload))
        .route("/api/files/{id}", get(get_file).patch(patch_file).delete(delete_file))
        .route("/api/files/{id}/trash", post(trash_file))
        .route("/api/files/{id}/restore", post(restore_file))
        .route("/api/files/{id}/star", post(star_file))
        .route("/api/files/{id}/opened", post(opened))
        .route("/api/files/{id}/versions", get(versions))
        .route("/api/files/{id}/thumbnail", get(thumbnail).put(put_thumbnail))
        .route("/api/files/{id}/content", get(content))
        .route("/api/files/{id}/stream", get(stream).head(stream))
        .route("/api/files/{id}/check", get(check))
        .route("/api/files/{id}/pieces", get(pieces))
        .route("/api/music", get(music))
        .route("/api/playlists", get(playlists).post(create_playlist))
        .route("/api/playlists/{id}", get(playlist).patch(rename_playlist).delete(delete_playlist))
        .route("/api/playlists/{id}/tracks", post(playlist_tracks))
        .route("/api/player/state", post(player_state))
        .route("/api/import", get(imports).post(start_import))
        .route("/api/import/clear", post(clear_imports))
        .route("/api/import/{id}/cancel", post(cancel_import))
        .route("/api/import/tools/{key}", post(fetch_tool).delete(remove_tool))
        .route("/api/shrink", get(shrink_status).post(shrink_add))
        .route("/api/shrink/upload", post(shrink_upload))
        .route("/api/shrink/chip", get(shrink_chip))
        .route("/api/shrink/plan", post(shrink_plan))
        .route("/api/shrink/start", post(shrink_start))
        .route("/api/shrink/{id}", delete(shrink_remove))
        .route("/api/shrink/{id}/stop", post(shrink_stop))
        .route("/api/shrink/{id}/store", post(shrink_store))
        .route("/api/shrink/{id}/picture", get(shrink_picture))
        .route("/api/shrink/{id}/file", get(shrink_file))
        .route("/api/files/{id}/share", post(create_share))
        .route("/api/recent", get(recent))
        .route("/api/storage/usage", get(usage))
        .route("/api/versions/{id}/restore", post(restore_version))
        .route("/api/bulk", post(bulk))
        .route("/api/trash/empty", post(empty_trash))
        .route("/api/folders", get(list_folders).post(create_folder))
        .route("/api/folders/{id}", axum::routing::patch(patch_folder).delete(delete_folder))
        .route("/api/folders/{id}/trash", post(trash_folder))
        .route("/api/folders/{id}/restore", post(restore_folder))
        .route("/api/transfers", get(list_transfers))
        .route("/api/transfers/clear", post(clear_transfers))
        .route("/api/transfers/{id}/cancel", post(cancel_transfer))
        .route("/api/transfers/{id}/retry", post(retry_transfer))
        // photos
        .route("/api/albums", get(albums).post(create_album))
        .route("/api/albums/{id}", get(album).patch(rename_album).delete(delete_album))
        .route("/api/albums/{id}/files", post(album_files))
        .route("/api/duplicates", get(duplicates))
        // sync, peer, activity, security
        .route("/api/sync", get(sync_list).post(sync_add))
        .route("/api/sync/state", get(sync_state).put(sync_set_state))
        .route("/api/sync/{id}", axum::routing::patch(sync_pause).delete(sync_remove))
        .route("/api/sync/{id}/run", post(sync_run))
        .route("/api/peer", get(peer_status).put(peer_configure))
        .route("/api/activity", get(activity))
        .route("/api/security/key", get(key_status))
        .route("/api/security/key/new", post(key_new).delete(key_discard))
        .route("/api/security/key/change", post(key_change))
        .route("/api/security/key/resume", post(key_resume))
        // sharing
        .route("/api/shares", get(list_shares).post(create_many))
        .route("/api/shares/{id}", delete(revoke_share))
        .route("/api/receive", get(list_receive).post(create_receive))
        .route("/api/receive/check", post(check_receive))
        .route("/api/receive/{id}", delete(close_receive))
        .route("/api/sharing/me", get(sharing_me))
        .route("/api/contacts", get(contacts).post(add_contact).delete(remove_contact))
        .route("/api/links/open", post(open_link))
        .route("/api/links", get(list_links))
        .route("/api/links/{id}", get(get_link).delete(forget_link))
        .route("/api/links/{id}/thumbnail", get(link_thumbnail))
        .route("/api/links/{id}/stream", get(link_stream).head(link_stream))
        .route("/api/links/{id}/save", post(save_link))
        // updates and settings
        .route("/api/updates", get(updates_check))
        .route("/api/updates/install", post(updates_install))
        .route("/api/settings/storage", get(settings_storage))
        .route("/api/settings/discord/verify", post(settings_verify))
        .route("/api/settings/discord/connect", post(settings_connect))
        .route("/api/settings/discord/permissions", get(settings_permissions))
        .route("/api/settings/storage/local", post(settings_local))
        .route("/api/settings/privacy", get(settings_privacy).put(settings_set_privacy))
        .route("/api/settings/setup", axum::routing::put(settings_setup))
        .route("/api/settings/recovery-key", get(settings_recovery_key))
        .route("/api/settings/restore", post(settings_restore))
        // desktop window helpers
        .route("/api/desktop/files/{id}/name", get(desktop_name))
        .route("/api/desktop/download", post(desktop_download))
        .route("/api/desktop/zip", post(desktop_zip))
        .route("/api/desktop/open", post(desktop_open))
        .route("/api/desktop/shrunk", post(desktop_shrunk))
        .fallback(spa);
    r.layer(middleware::from_fn_with_state(api.clone(), guard)).with_state(api)
}

/// Requests must name this computer. A website that points its own name at
/// 127.0.0.1 (DNS rebinding) still sends its own name here.
fn local_host(h: &HeaderMap) -> bool {
    let host = h.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
    let name = host.rsplit_once(':').map_or(host, |(n, port)| if port.bytes().all(|c| c.is_ascii_digit()) { n } else { host });
    name == "127.0.0.1" || name.eq_ignore_ascii_case("localhost")
}

/// The app's page runs only its own scripts, talks only to this server and
/// shows only this server's pages inside itself (a PDF can't lead elsewhere).
const APP_CSP: &str = "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; worker-src 'self' blob:; style-src 'self' 'unsafe-inline'; \
img-src 'self' data: blob: https://cdn.discordapp.com; media-src 'self' blob:; font-src 'self' data:; connect-src 'self' blob:; \
frame-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";
const PAGE_CSP: &str = "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

async fn guard(State(api): S, req: Request, next: Next) -> Response {
    if !local_host(req.headers()) {
        return (StatusCode::FORBIDDEN, axum::Json(json!({"detail": "Forbidden"}))).into_response();
    }
    if req.uri().path().starts_with("/api/") {
        let given = req.headers().get(TOKEN_HEADER).and_then(|v| v.to_str().ok()).map(|s| s.to_string()).or_else(|| {
            req.uri().query().and_then(|q| q.split('&').find_map(|kv| kv.strip_prefix("t=").map(|v| percent_decode(v))))
        });
        let given = given.unwrap_or_default();
        if !constant_eq(given.as_bytes(), api.token.as_bytes()) {
            return (StatusCode::UNAUTHORIZED, axum::Json(json!({"detail": "Unauthorized"}))).into_response();
        }
    }
    let mut resp = next.run(req).await;
    let h = resp.headers_mut();
    h.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    h.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    h.insert("x-frame-options", HeaderValue::from_static("SAMEORIGIN"));
    resp
}

fn constant_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() + 1 && i + 2 <= b.len() - 1 + 1 && i + 3 <= b.len() {
            if let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

// --- static app ---------------------------------------------------------------------

async fn spa(State(api): S, req: Request) -> Response {
    let Some(dir) = api.frontend else { return (StatusCode::NOT_FOUND, axum::Json(json!({"detail": "Not Found"}))).into_response() };
    let path = req.uri().path().trim_start_matches('/');
    let file = if path.is_empty() || path.contains("..") { None } else { dir.get_file(path) };
    let file = match file.or_else(|| dir.get_file("index.html")) {
        Some(f) => f,
        None => return StatusCode::NOT_FOUND.into_response(),
    };
    let name = file.path().to_string_lossy().to_string();
    let mime = if name.ends_with(".mjs") || name.ends_with(".js") {
        "text/javascript".to_string()
    } else {
        mime_guess::from_path(&name).first_or_octet_stream().essence_str().to_string()
    };
    let mut r = Response::new(Body::from(file.contents()));
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_str(&mime).unwrap());
    if name.ends_with(".html") {
        r.headers_mut().insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(APP_CSP));
    }
    if name.starts_with("assets") {
        r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=31536000, immutable"));
    }
    r
}

// --- auth ----------------------------------------------------------------------------

fn me_value(api: &Api) -> Value {
    let s = &api.state;
    let client_id = s.oauth.read().unwrap().as_ref().map(|o| o.client_id.clone()).unwrap_or_default();
    let oauth = !client_id.is_empty();
    json!({
        "signed_in": s.user().is_some(), "user": s.public_user(), "first_run": s.first_run(),
        "sign_in_available": oauth && s.oauth_problem.is_empty(), "needs_client_id": !oauth,
        "client_id": client_id,
        "redirect_uri": s.redirect_uri, "problem": if s.oauth_problem.is_empty() { Value::Null } else { json!(s.oauth_problem) },
    })
}

async fn auth_me(State(api): S) -> R {
    ok(me_value(&api))
}

#[derive(Deserialize, Default)]
struct ClientIdIn {
    #[serde(default)]
    client_id: String,
}

async fn auth_client_id(State(api): S, b: Bytes) -> R {
    let b: ClientIdIn = need(&b)?;
    len_ok(&b.client_id, 1, 40)?;
    api.state.set_client_id(&b.client_id).map_err(|e| ApiError::new(400, e.to_string()))?;
    ok(me_value(&api))
}

async fn auth_start(State(api): S) -> R {
    if !api.state.oauth_problem.is_empty() {
        return Err(ApiError::new(503, api.state.oauth_problem.clone()));
    }
    let o = api.state.oauth.read().unwrap().clone();
    match o {
        Some(o) => ok(json!({"url": o.start()})),
        None => Err(ApiError::new(503, "Enter your Discord application ID first")),
    }
}

async fn auth_logout(State(api): S) -> R {
    api.state.sign_out().await;
    no_content()
}

const PAGE: &str = r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><title>SharD</title>
<meta name="referrer" content="no-referrer">
<style>body{margin:0;min-height:100vh;display:grid;place-items:center;background:#11171B;color:#E7EDEF;
font-family:'Segoe UI',system-ui,sans-serif}div{background:#172025;padding:32px 40px;border-radius:12px;
max-width:420px;text-align:center}h1{font-size:20px;margin:0 0 8px}p{color:#93A4AC;margin:0}
b{color:COLOR}</style></head><body><div><h1><b>TITLE</b></h1><p>BODY</p></div></body></html>"#;

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

fn page(title: &str, body: &str, good: bool) -> Response {
    let html = PAGE.replace("COLOR", if good { "#6FCABD" } else { "#F08378" }).replace("TITLE", &html_escape(title)).replace("BODY", &html_escape(body));
    let mut r = Html(html).into_response();
    *r.status_mut() = if good { StatusCode::OK } else { StatusCode::BAD_REQUEST };
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r.headers_mut().insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(PAGE_CSP));
    r
}

async fn auth_callback(State(api): S, Query(q): Query<HashMap<String, String>>) -> Response {
    if q.get("error").is_some_and(|e| !e.is_empty()) {
        return page("Sign-in cancelled", "No changes were made. You can close this tab.", false);
    }
    let code = q.get("code").cloned().unwrap_or_default();
    let st = q.get("state").cloned().unwrap_or_default();
    match api.state.complete_sign_in(&code, &st, q.get("iss").map(|s| s.as_str())).await {
        Ok(user) => {
            let next = if storage_undecided(&api) {
                "Almost done: go back to SharD to connect your storage. You can close this tab."
            } else {
                "You can close this tab and go back to SharD."
            };
            page(&format!("Signed in as {}", util::as_str(user.get("display_name"))), next, true)
        }
        Err(e) => page("Sign-in failed", &format!("{e} Use the SharD window to try again."), false),
    }
}

// --- files ------------------------------------------------------------------------------

async fn health(State(api): S) -> R {
    let provider = api.state.library_opt().map(|l| json!(l.engine.adapter().caps().name)).unwrap_or(Value::Null);
    ok(json!({"ok": true, "provider": provider}))
}

async fn storage_status(State(api): S) -> R {
    let a = api.lib()?.engine.adapter();
    ok(json!({"provider": a.caps().name, "reachable": a.health().await}))
}

const KINDS: [&str; 6] = ["image", "video", "audio", "document", "archive", "file"];

/// `2026-11-27` (a whole day, UTC) or a full ISO time.
fn when(v: Option<&String>, end: bool) -> Result<Option<f64>, ApiError> {
    let Some(v) = v.filter(|v| !v.is_empty()) else { return Ok(None) };
    let t = util::parse_iso(v).ok_or_else(|| ApiError::new(400, format!("Not a date: {v:?}")))?;
    Ok(Some(if v.len() == 10 && end { t + 86_399.999_999 } else { t }))
}

async fn list_files(State(api): S, Query(q): Query<HashMap<String, String>>) -> R {
    let lib = api.lib()?;
    let kinds: HashSet<String> = q.get("kind").map(|k| k.split(',').filter(|x| !x.is_empty()).map(String::from).collect()).unwrap_or_default();
    if kinds.iter().any(|k| !KINDS.contains(&k.as_str())) {
        return Err(ApiError::new(400, "Unknown file type"));
    }
    let folder = q.get("folder").map(|f| if f == "root" { String::new() } else { f.clone() });
    let s = Search {
        folder,
        recursive: qbool(&q, "recursive"),
        q: q.get("q").cloned().unwrap_or_default(),
        kinds: if kinds.is_empty() { None } else { Some(kinds) },
        since: when(q.get("since"), false)?,
        until: when(q.get("until"), true)?,
        trash: qbool(&q, "trash"),
        starred: qbool(&q, "starred"),
    };
    let found = lib.search(&s)?;
    ok(found.iter().map(|f| f.to_value()).collect::<Vec<_>>())
}

fn lookup(lib: &Library, id: &str) -> Result<crate::library::FileInfo, ApiError> {
    lib.get(id).map_err(|_| ApiError::new(404, "File not found"))
}

fn current(lib: &Library, id: &str) -> Result<crate::library::FileInfo, ApiError> {
    let info = lookup(lib, id)?;
    if !info.version_of.is_empty() {
        return Err(ApiError::new(400, "That is an older version. Restore it first."));
    }
    Ok(info)
}

#[derive(Deserialize, Default)]
struct FilePatch {
    name: Option<String>,
    folder_id: Option<String>,
}

async fn patch_file(State(api): S, P(id): P<String>, b: Bytes) -> R {
    let b: FilePatch = body(&b)?;
    let lib = api.lib()?;
    current(&lib, &id)?;
    if let Some(n) = &b.name {
        len_ok(n, 1, 1024)?;
    }
    if let Some(f) = &b.folder_id {
        len_ok(f, 0, 32)?;
        lib.move_to(&id, f).await?;
    }
    if let Some(n) = &b.name {
        lib.rename(&id, n).await?;
    }
    ok(lib.get(&id)?.to_value())
}

async fn trash_file(State(api): S, P(id): P<String>) -> R {
    let lib = api.lib()?;
    current(&lib, &id)?;
    let info = lib.trash(&id).await?;
    lib.record("trash", &format!("Moved {} to the trash", util::quoted(&info.name)), json!({"files": [id]}));
    ok(info.to_value())
}

async fn restore_file(State(api): S, P(id): P<String>) -> R {
    let lib = api.lib()?;
    current(&lib, &id)?;
    let info = lib.restore(&id).await?;
    lib.record("restore", &format!("Restored {} from the trash", util::quoted(&info.name)), json!({"files": [id]}));
    ok(info.to_value())
}

#[derive(Deserialize)]
struct StarIn {
    #[serde(default = "yes")]
    starred: bool,
}
impl Default for StarIn {
    fn default() -> Self {
        StarIn { starred: true }
    }
}
fn yes() -> bool {
    true
}

async fn star_file(State(api): S, P(id): P<String>, b: Bytes) -> R {
    let b: StarIn = body(&b)?;
    let lib = api.lib()?;
    current(&lib, &id)?;
    ok(lib.set_starred(&id, b.starred).await?.to_value())
}

async fn opened(State(api): S, P(id): P<String>) -> R {
    let lib = api.lib()?;
    lookup(&lib, &id)?;
    lib.mark_opened(&id)?;
    no_content()
}

async fn recent(State(api): S) -> R {
    ok(api.lib()?.recent(crate::library::RECENT_LIMIT))
}

async fn usage(State(api): S) -> R {
    ok(api.lib()?.usage())
}

async fn versions(State(api): S, P(id): P<String>) -> R {
    let lib = api.lib()?;
    current(&lib, &id)?;
    ok(lib.versions(&id).iter().map(|v| v.to_value()).collect::<Vec<_>>())
}

async fn restore_version(State(api): S, P(id): P<String>) -> R {
    let lib = api.lib()?;
    lookup(&lib, &id)?;
    ok(lib.restore_version(&id).await?.to_value())
}

#[derive(Deserialize, Default)]
struct BulkIn {
    #[serde(default)]
    action: String,
    #[serde(default)]
    files: Vec<String>,
    #[serde(default)]
    folders: Vec<String>,
    #[serde(default)]
    folder_id: String,
}

/// The same action on every selected file and folder; one failure doesn't stop the rest.
async fn bulk(State(api): S, b: Bytes) -> R {
    let b: BulkIn = need(&b)?;
    if !["trash", "restore", "delete", "move", "star", "unstar"].contains(&b.action.as_str()) || b.files.len() > 5000 || b.folders.len() > 5000 {
        return Err(ApiError::new(422, "Invalid request: unknown action"));
    }
    for i in b.files.iter().chain(&b.folders) {
        check_id(i)?;
    }
    if (b.action == "star" || b.action == "unstar") && !b.folders.is_empty() {
        return Err(ApiError::new(400, "Only files can be starred"));
    }
    let lib = api.lib()?;
    if b.action == "move" {
        lib.check_upload_folder(&b.folder_id)?;
    }
    let logged = ["trash", "restore", "delete"].contains(&b.action.as_str());
    let what = if logged { lib.describe_files(&b.files, &b.folders) } else { String::new() };
    let (mut done, mut failed) = (0, Vec::new());
    lib.begin_deferred();
    for (kind, items) in [("folder", &b.folders), ("file", &b.files)] {
        for item in items {
            let r: crate::error::Result<()> = async {
                if kind == "file" {
                    if !lib.store().load(item)?.version_of.is_empty() {
                        return Err(Error::Invalid("That is an older version".into()));
                    }
                    match b.action.as_str() {
                        "trash" => lib.trash(item).await.map(|_| ()),
                        "restore" => lib.restore(item).await.map(|_| ()),
                        "delete" => lib.delete(item).await,
                        "move" => lib.move_to(item, &b.folder_id).await.map(|_| ()),
                        "star" => lib.set_starred(item, true).await.map(|_| ()),
                        _ => lib.set_starred(item, false).await.map(|_| ()),
                    }
                } else {
                    match b.action.as_str() {
                        "trash" => lib.trash_folder(item).await.map(|_| ()),
                        "restore" => lib.restore_folder(item).await.map(|_| ()),
                        "delete" => lib.delete_folder(item).await.map(|_| ()),
                        "move" => lib.update_folder(item, None, Some(&b.folder_id)).await.map(|_| ()),
                        _ => Ok(()),
                    }
                }
            }
            .await;
            match r {
                Ok(()) => done += 1,
                Err(Error::UnknownFile(_)) | Err(Error::UnknownFolder(_)) => {
                    if b.action == "delete" {
                        done += 1; // went with a folder deleted just before
                    } else {
                        failed.push(json!({"id": item, "error": "Not found"}));
                    }
                }
                Err(e) => failed.push(json!({"id": item, "error": e.to_string()})),
            }
        }
    }
    lib.end_deferred();
    if done > 0 && logged {
        let (t, verb) = match b.action.as_str() {
            "trash" => ("trash", "Moved {} to the trash"),
            "restore" => ("restore", "Restored {} from the trash"),
            _ => ("delete", "Deleted {} for good"),
        };
        let note = if failed.is_empty() { String::new() } else { format!(" ({} couldn't be changed)", failed.len()) };
        let files: Vec<&String> = b.files.iter().take(50).collect();
        let folders: Vec<&String> = b.folders.iter().take(50).collect();
        lib.record(t, &(verb.replace("{}", &what) + &note), json!({"files": files, "folders": folders}));
    }
    ok(json!({"done": done, "failed": failed}))
}

async fn empty_trash(State(api): S) -> R {
    let lib = api.lib()?;
    let r = lib.empty_trash().await?;
    let n = r["files_deleted"].as_u64().unwrap_or(0);
    if n > 0 || r["folders_deleted"].as_u64().unwrap_or(0) > 0 {
        lib.record("empty_trash", &format!("Emptied the trash: {n} file{} deleted for good", if n != 1 { "s" } else { "" }), r.clone());
    }
    ok(r)
}

async fn list_folders(State(api): S) -> R {
    ok(api.lib()?.folder_list())
}

#[derive(Deserialize, Default)]
struct FolderIn {
    #[serde(default)]
    name: String,
    #[serde(default)]
    parent: String,
}

async fn create_folder(State(api): S, b: Bytes) -> R {
    let b: FolderIn = need(&b)?;
    len_ok(&b.name, 1, 1024)?;
    len_ok(&b.parent, 0, 32)?;
    status(201, api.lib()?.create_folder(&b.name, &b.parent).await?)
}

#[derive(Deserialize, Default)]
struct FolderPatch {
    name: Option<String>,
    parent: Option<String>,
}

async fn patch_folder(State(api): S, P(id): P<String>, b: Bytes) -> R {
    let b: FolderPatch = body(&b)?;
    if let Some(n) = &b.name {
        len_ok(n, 1, 1024)?;
    }
    ok(api.lib()?.update_folder(&id, b.name.as_deref(), b.parent.as_deref()).await?)
}

async fn trash_folder(State(api): S, P(id): P<String>) -> R {
    let lib = api.lib()?;
    let out = lib.trash_folder(&id).await?;
    lib.record("trash", &format!("Moved the folder {} to the trash", util::quoted(util::as_str(out.get("name")))), json!({"folders": [id]}));
    ok(out)
}

async fn restore_folder(State(api): S, P(id): P<String>) -> R {
    let lib = api.lib()?;
    let out = lib.restore_folder(&id).await?;
    lib.record("restore", &format!("Restored the folder {} from the trash", util::quoted(util::as_str(out.get("name")))), json!({"folders": [id]}));
    ok(out)
}

async fn delete_folder(State(api): S, P(id): P<String>) -> R {
    let lib = api.lib()?;
    let what = lib.describe_files(&[], std::slice::from_ref(&id));
    let r = lib.delete_folder(&id).await?;
    lib.record("delete", &format!("Deleted the folder {what} and the {} files in it for good", r["files_deleted"]), json!({"folders": [id]}));
    ok(r)
}

/// Uploads are the raw bytes as the request body (`?name=` carries the name).
async fn upload(State(api): S, Query(q): Query<HashMap<String, String>>, headers: HeaderMap, req: Body) -> R {
    let name = q.get("name").cloned().unwrap_or_default();
    len_ok(&name, 1, 1024)?;
    let folder = q.get("folder").cloned().unwrap_or_default();
    len_ok(&folder, 0, 32)?;
    let lib = api.lib()?;
    if let Some(declared) = headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok()) {
        if declared > api.max_upload {
            return Err(ApiError::new(413, "File is larger than the upload limit"));
        }
        lib.check_disk_space(declared)?;
    }
    lib.check_upload_folder(&folder)?;
    let background = qbool(&q, "background");
    let (job_id, tmp) = if background {
        lib.transfers.new_upload_path()
    } else {
        (String::new(), lib.engine.staging_root.join(format!(".upload-{}.part", &util::new_id()[..12])))
    };
    let result: R = async {
        let size = receive(req, &tmp, api.max_upload).await?;
        if background {
            let job = lib.transfers.upload(&job_id, &tmp, &clean_filename(&name), size, &folder, "")?;
            return status(202, job);
        }
        let info = lib.add(&tmp, &name, &folder).await.map_err(|e| {
            if e.is_integrity() {
                ApiError::new(500, format!("Upload failed verification: {e}"))
            } else {
                e.into()
            }
        })?;
        lib.record("upload", &format!("Uploaded {} ({})", util::quoted(&info.name), util::human_size(info.size as f64)), json!({"files": [info.id]}));
        status(201, info.to_value())
    }
    .await;
    let _ = std::fs::remove_file(&tmp); // renamed away on success
    result
}

async fn receive(body: Body, path: &Path, max: u64) -> Result<u64, ApiError> {
    use tokio::io::AsyncWriteExt;
    let mut f = tokio::fs::File::create(path).await.map_err(|e| ApiError::new(500, e.to_string()))?;
    let mut stream = body.into_data_stream();
    let mut got = 0u64;
    while let Some(block) = stream.next().await {
        let block = block.map_err(|e| ApiError::new(400, format!("Upload interrupted: {e}")))?;
        got += block.len() as u64;
        if got > max {
            return Err(ApiError::new(413, "File is larger than the upload limit"));
        }
        f.write_all(&block).await.map_err(|e| ApiError::new(500, e.to_string()))?;
    }
    f.flush().await.map_err(|e| ApiError::new(500, e.to_string()))?;
    Ok(got)
}

async fn list_transfers(State(api): S) -> R {
    ok(api.lib()?.transfers.list())
}

async fn clear_transfers(State(api): S) -> R {
    api.lib()?.transfers.clear_finished();
    no_content()
}

fn job_err(e: Error) -> ApiError {
    match e {
        Error::NotFound(_) => ApiError::new(404, "Transfer not found"),
        e if e.is_storage() => ApiError::new(409, e.to_string()),
        e => e.into(),
    }
}

async fn cancel_transfer(State(api): S, P(id): P<String>) -> R {
    ok(api.lib()?.transfers.cancel(&id).await.map_err(job_err)?)
}

async fn retry_transfer(State(api): S, P(id): P<String>) -> R {
    ok(api.lib()?.transfers.retry_job(&id).map_err(job_err)?)
}

async fn get_file(State(api): S, P(id): P<String>) -> R {
    let lib = api.lib()?;
    ok(lookup(&lib, &id)?.to_value())
}

async fn thumbnail(State(api): S, P(id): P<String>) -> R {
    let lib = api.lib()?;
    let info = lookup(&lib, &id)?;
    if !info.has_thumbnail {
        return Err(ApiError::new(404, "No thumbnail"));
    }
    let data = lib.thumbs.read(&id).ok_or_else(|| ApiError::new(404, "No thumbnail"))?;
    Ok(([(header::CONTENT_TYPE, "image/webp"), (header::CACHE_CONTROL, "private, max-age=31536000, immutable")], data).into_response())
}

/// Types the viewer may show inline; anything else is plain bytes, so a
/// stored file can never run as a page of the app. For a link's files the type
/// is whatever the sender wrote.
pub fn safe_inline_type(mime: &str) -> String {
    const INLINE: [&str; 10] = ["application/pdf", "text/plain", "text/csv", "image/png", "image/jpeg", "image/gif", "image/webp", "image/bmp", "image/avif", "image/x-icon"];
    let media = mime.strip_prefix("video/").or_else(|| mime.strip_prefix("audio/"));
    if INLINE.contains(&mime) || media.is_some_and(|m| !m.is_empty() && m.bytes().all(|c| c.is_ascii_alphanumeric() || b"-+._".contains(&c))) {
        mime.to_string()
    } else {
        "application/octet-stream".into()
    }
}

struct TempFile(PathBuf);
impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Rebuild and verify the full file, then stream it and delete the copy.
async fn content(State(api): S, P(id): P<String>, Query(q): Query<HashMap<String, String>>) -> R {
    let lib = api.lib()?;
    let info = lookup(&lib, &id)?;
    let download = qbool(&q, "download");
    let tmp = lib.engine.staging_root.join(format!(".serve-{}.part", &util::new_id()[..12]));
    let guard = TempFile(tmp.clone());
    if let Err(e) = lib.restore_to(&id, &tmp, true).await {
        return Err(if e.is_integrity() { ApiError::new(500, format!("File failed verification: {e}")) } else { e.into() });
    }
    if download {
        lib.record("download", &format!("Downloaded {} ({})", util::quoted(&info.name), util::human_size(info.size as f64)), json!({"files": [id]}));
    }
    let f = tokio::fs::File::open(&tmp).await.map_err(|e| ApiError::new(500, e.to_string()))?;
    let stream = tokio_util::io::ReaderStream::with_capacity(f, 256 * 1024).map(move |x| {
        let _keep = &guard; // the copy is deleted once the response is done
        x
    });
    let mime = if download { info.mime.clone() } else { safe_inline_type(&info.mime) };
    let disp = format!("{}; filename*=utf-8''{}", if download { "attachment" } else { "inline" }, super::oauth::urlencode(&info.name));
    let mut r = Response::new(Body::from_stream(stream));
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_str(&mime).unwrap_or(HeaderValue::from_static("application/octet-stream")));
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(info.size));
    h.insert(header::CONTENT_DISPOSITION, HeaderValue::from_str(&disp).unwrap_or(HeaderValue::from_static("attachment")));
    Ok(r)
}

/// Answer a GET/HEAD for `reader`'s bytes, honouring a single Range.
pub async fn range_response(reader: RangeReader, mime: &str, method: &Method, headers: &HeaderMap) -> R {
    let size = reader.size();
    let media = safe_inline_type(mime);
    let base = |r: &mut Response| {
        let h = r.headers_mut();
        h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        h.insert(header::CONTENT_DISPOSITION, HeaderValue::from_static("inline"));
        h.insert(header::CONTENT_TYPE, HeaderValue::from_str(&media).unwrap());
    };
    let rng = match parse_range(headers.get(header::RANGE).and_then(|v| v.to_str().ok()), size) {
        Ok(r) => r,
        Err(()) => {
            let mut r = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
            base(&mut r);
            r.headers_mut().insert(header::CONTENT_RANGE, HeaderValue::from_str(&format!("bytes */{size}")).unwrap());
            return Ok(r);
        }
    };
    let (start, end) = rng.unwrap_or((0, size.saturating_sub(1)));
    let code = if rng.is_some() { StatusCode::PARTIAL_CONTENT } else { StatusCode::OK };
    let len = if size == 0 { 0 } else { end - start + 1 };
    let finish = |mut r: Response| {
        *r.status_mut() = code;
        base(&mut r);
        if rng.is_some() {
            r.headers_mut().insert(header::CONTENT_RANGE, HeaderValue::from_str(&format!("bytes {start}-{end}/{size}")).unwrap());
        }
        r.headers_mut().insert(header::CONTENT_LENGTH, HeaderValue::from(len));
        r
    };
    if method == Method::HEAD || size == 0 {
        return Ok(finish(Response::new(Body::empty())));
    }
    // fetch the first piece now, so a failure is a proper error, not a cut stream
    let first = match reader.piece(reader.first_piece_index(start)).await {
        Ok(d) => d,
        Err(e) if e.is_integrity() => return Err(ApiError::new(500, format!("File failed verification: {e}"))),
        Err(e) if e.is_storage() => return Err(ApiError::new(502, e.to_string())),
        Err(e) => return Err(e.into()),
    };
    Ok(finish(Response::new(Body::from_stream(reader.stream(start, end, Some(first))))))
}

/// Serve the file, or the byte range asked for, fetching only the pieces it covers.
async fn stream(State(api): S, P(id): P<String>, method: Method, headers: HeaderMap) -> R {
    let lib = api.lib()?;
    let info = lookup(&lib, &id)?;
    let media = info.kind == "video" || info.kind == "audio";
    let reader = match if media { lib.play_reader(&id) } else { lib.reader(&id) } {
        Ok(r) => r,
        Err(e) if e.is_integrity() => return Err(ApiError::new(500, format!("File failed verification: {e}"))),
        Err(e) if e.is_storage() => return Err(ApiError::new(502, e.to_string())),
        Err(e) => return Err(e.into()),
    };
    if media {
        let start = parse_range(headers.get(header::RANGE).and_then(|v| v.to_str().ok()), reader.size()).ok().flatten().map(|r| r.0).unwrap_or(0);
        reader.warm(start);
    }
    range_response(reader, &info.mime, &method, &headers).await
}

/// The viewer sends a frame it rendered; the backend re-encodes it.
async fn put_thumbnail(State(api): S, P(id): P<String>, b: Body) -> R {
    let lib = api.lib()?;
    let info = lookup(&lib, &id)?;
    if info.kind != "video" && info.kind != "document" {
        return Err(ApiError::new(400, "Only videos and documents take a viewer-made thumbnail"));
    }
    let mut data = Vec::new();
    let mut s = b.into_data_stream();
    while let Some(block) = s.next().await {
        let block = block.map_err(|e| ApiError::new(400, e.to_string()))?;
        data.extend_from_slice(&block);
        if data.len() > MAX_THUMBNAIL_UPLOAD {
            return Err(ApiError::new(413, "Thumbnail image is too large"));
        }
    }
    if !lib.set_thumbnail(&id, data).await? {
        return Err(ApiError::new(400, "Not a usable image"));
    }
    no_content()
}

async fn check(State(api): S, P(id): P<String>) -> R {
    let lib = api.lib()?;
    lookup(&lib, &id)?;
    let r = lib.engine.check_file(&id).await?;
    ok(json!({"ok": r.ok(), "chunks": r.chunk_count, "missing": r.missing, "corrupt": r.corrupt, "unreadable": r.unreadable}))
}

/// For good (pieces too). The app's Delete moves to the trash instead.
async fn delete_file(State(api): S, P(id): P<String>) -> R {
    let lib = api.lib()?;
    let info = lookup(&lib, &id)?;
    lib.delete(&id).await?;
    lib.record("delete", &format!("Deleted {} for good", util::quoted(&info.name)), json!({"files": [id]}));
    no_content()
}

// --- photos ----------------------------------------------------------------------------

#[derive(Deserialize, Default)]
struct AlbumIn {
    #[serde(default)]
    name: String,
    #[serde(default)]
    files: Vec<String>,
}

#[derive(Deserialize, Default)]
struct AlbumFilesIn {
    #[serde(default)]
    add: Vec<String>,
    #[serde(default)]
    remove: Vec<String>,
}

fn album_err(e: Error) -> ApiError {
    match e {
        Error::UnknownAlbum(_) => ApiError::new(404, "Album not found"),
        Error::UnknownFile(_) => ApiError::new(404, "File not found"),
        Error::Invalid(m) => ApiError::new(400, m),
        e => e.into(),
    }
}

async fn albums(State(api): S) -> R {
    ok(api.lib()?.album_list())
}

async fn create_album(State(api): S, b: Bytes) -> R {
    let b: AlbumIn = need(&b)?;
    len_ok(&b.name, 1, 200)?;
    for f in &b.files {
        check_id(f)?;
    }
    status(201, api.lib()?.create_album(&b.name, &b.files).await.map_err(album_err)?)
}

async fn album(State(api): S, P(id): P<String>) -> R {
    ok(api.lib()?.album(&id).map_err(album_err)?)
}

async fn rename_album(State(api): S, P(id): P<String>, b: Bytes) -> R {
    let b: AlbumIn = need(&b)?;
    len_ok(&b.name, 1, 200)?;
    ok(api.lib()?.rename_album(&id, &b.name).await.map_err(album_err)?)
}

async fn delete_album(State(api): S, P(id): P<String>) -> R {
    api.lib()?.delete_album(&id).await.map_err(album_err)?;
    no_content()
}

async fn album_files(State(api): S, P(id): P<String>, b: Bytes) -> R {
    let b: AlbumFilesIn = body(&b)?;
    for f in b.add.iter().chain(&b.remove) {
        check_id(f)?;
    }
    ok(api.lib()?.album_files(&id, &b.add, &b.remove).await.map_err(album_err)?)
}

async fn duplicates(State(api): S, Query(q): Query<HashMap<String, String>>) -> R {
    let media = q.get("media").is_none_or(|v| matches!(v.to_lowercase().as_str(), "1" | "true" | "yes" | "on"));
    let kinds: HashSet<&str> = ["image", "video"].into_iter().collect();
    ok(api.lib()?.duplicates(if media { Some(&kinds) } else { None }))
}

// --- sync, peer, activity, security ----------------------------------------------------

fn sync_err(e: Error) -> ApiError {
    match e {
        Error::NotFound(_) => ApiError::new(404, "That folder isn't being synced"),
        e => e.into(),
    }
}

#[derive(Deserialize, Default)]
struct SyncIn {
    #[serde(default)]
    path: String,
}

#[derive(Deserialize)]
struct PausedIn {
    paused: bool,
}

async fn sync_list(State(api): S) -> R {
    ok(api.lib()?.sync.list())
}

async fn sync_state(State(api): S) -> R {
    ok(json!({"paused": api.lib()?.sync.paused_all()}))
}

async fn sync_set_state(State(api): S, b: Bytes) -> R {
    let b: PausedIn = need(&b)?;
    let lib = api.lib()?;
    lib.sync.set_paused_all(b.paused);
    ok(json!({"paused": lib.sync.paused_all()}))
}

async fn sync_add(State(api): S, b: Bytes) -> R {
    let b: SyncIn = need(&b)?;
    len_ok(&b.path, 1, 1000)?;
    status(201, api.lib()?.sync.add(&b.path).await.map_err(sync_err)?)
}

async fn sync_pause(State(api): S, P(id): P<String>, b: Bytes) -> R {
    let b: PausedIn = need(&b)?;
    ok(api.lib()?.sync.set_paused(&id, b.paused).map_err(sync_err)?)
}

async fn sync_remove(State(api): S, P(id): P<String>) -> R {
    api.lib()?.sync.remove(&id).map_err(sync_err)?;
    no_content()
}

async fn sync_run(State(api): S, P(id): P<String>) -> R {
    let lib = api.lib()?;
    lib.sync.get(&id).map_err(sync_err)?;
    let (u, t) = lib.sync.scan(&id).await.map_err(sync_err)?;
    ok(json!({"uploaded": u, "trashed": t, "folder": lib.sync.get(&id).map_err(sync_err)?}))
}

async fn peer_status(State(api): S) -> R {
    let lib = api.lib()?;
    ok(tokio::task::spawn_blocking(move || lib.peer.status()).await.map_err(|e| ApiError::new(500, e.to_string()))?)
}

#[derive(Deserialize, Default)]
struct PeerIn {
    own: Option<bool>,
    links: Option<bool>,
}

async fn peer_configure(State(api): S, b: Bytes) -> R {
    let b: PeerIn = body(&b)?;
    let lib = api.lib()?;
    let l2 = lib.clone();
    let out = tokio::task::spawn_blocking(move || l2.peer.configure(b.own, b.links)).await.map_err(|e| ApiError::new(500, e.to_string()))?;
    let mut changes = Vec::new();
    if let Some(o) = b.own {
        changes.push(format!("{} between your PCs", if o { "on" } else { "off" }));
    }
    if let Some(l) = b.links {
        changes.push(format!("{} for people you share with", if l { "on" } else { "off" }));
    }
    if !changes.is_empty() {
        lib.record("peer_settings", &format!("Turned direct transfers {}", changes.join(" and ")), json!({}));
    }
    ok(out)
}

/// `YYYY-MM-DD` in this PC's time zone (inclusive).
fn local_day(v: Option<&String>, end: bool) -> Result<Option<f64>, ApiError> {
    use chrono::{Local, NaiveDate, TimeZone};
    let Some(v) = v.filter(|v| !v.is_empty()) else { return Ok(None) };
    let d = NaiveDate::parse_from_str(v, "%Y-%m-%d").map_err(|_| ApiError::new(400, "Dates look like 2026-12-05"))?;
    let d = if end { d.succ_opt().unwrap_or(d) } else { d };
    let t = Local.from_local_datetime(&d.and_hms_opt(0, 0, 0).unwrap()).earliest().map(|x| x.timestamp() as f64).unwrap_or(0.0);
    Ok(Some(if end { t - 0.000001 } else { t }))
}

fn filter_list(v: Option<&String>, allowed: &[&str]) -> Result<HashSet<String>, ApiError> {
    let items: HashSet<String> = v.map(|s| s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()).unwrap_or_default();
    let mut bad: Vec<&String> = items.iter().filter(|x| !allowed.contains(&x.as_str())).collect();
    if !bad.is_empty() {
        bad.sort();
        return Err(ApiError::new(400, format!("Unknown filter: {}", bad.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", "))));
    }
    Ok(items)
}

async fn activity(State(api): S, Query(q): Query<HashMap<String, String>>) -> R {
    let lib = api.lib()?;
    let types: Vec<&str> = TYPES.iter().map(|(t, _)| *t).collect();
    let limit = match q.get("limit") {
        Some(l) => l.parse::<usize>().ok().filter(|l| (1..=5000).contains(l)).ok_or_else(|| ApiError::new(422, "Invalid request: limit"))?,
        None => 300,
    };
    let query = ActivityQuery {
        types: filter_list(q.get("type"), &types)?,
        categories: filter_list(q.get("category"), CATEGORIES)?,
        since: local_day(q.get("since"), false)?,
        until: local_day(q.get("until"), true)?,
        q: q.get("q").cloned().unwrap_or_default(),
        limit,
        before: q.get("before").and_then(|b| b.parse().ok()),
    };
    let mut out = lib.activity.query(&query);
    out["categories"] = json!(CATEGORIES);
    ok(out)
}

async fn key_status(State(api): S) -> R {
    ok(api.lib()?.key_change.status())
}

async fn key_new(State(api): S) -> R {
    ok(api.lib()?.key_change.new_key()?)
}

async fn key_discard(State(api): S) -> R {
    api.lib()?.key_change.discard()?;
    no_content()
}

#[derive(Deserialize, Default)]
struct ChangeIn {
    #[serde(default)]
    confirm: String,
    #[serde(default)]
    full: bool,
}

async fn key_change(State(api): S, b: Bytes) -> R {
    let b: ChangeIn = need(&b)?;
    len_ok(&b.confirm, 1, 20)?;
    status(202, api.lib()?.key_change.start(&b.confirm, b.full).await?)
}

async fn key_resume(State(api): S) -> R {
    status(202, api.lib()?.key_change.resume().await?)
}

// --- sharing ---------------------------------------------------------------------------

fn share_err(e: Error) -> ApiError {
    match e {
        Error::UnknownFile(_) | Error::NotFound(_) => ApiError::new(404, "Not found"),
        Error::UnknownFolder(_) => ApiError::new(404, "Folder not found"),
        e if e.is_integrity() => ApiError::new(502, format!("The shared file failed verification: {e}")),
        e => e.into(),
    }
}

#[derive(Deserialize)]
struct ShareIn {
    #[serde(default = "thirty")]
    days: i64,
    password: Option<String>,
    to: Option<String>,
    #[serde(default)]
    files: Vec<String>,
    #[serde(default)]
    folders: Vec<String>,
}
impl Default for ShareIn {
    fn default() -> Self {
        ShareIn { days: 30, password: None, to: None, files: vec![], folders: vec![] }
    }
}
fn thirty() -> i64 {
    30
}

impl ShareIn {
    fn check(&self) -> Result<(), ApiError> {
        if !(1..=30).contains(&self.days) {
            return Err(ApiError::new(422, "Invalid request: days must be 1 to 30"));
        }
        if self.password.as_ref().is_some_and(|p| p.chars().count() > 200) || self.to.as_ref().is_some_and(|t| t.chars().count() > 200) {
            return Err(ApiError::new(422, "Invalid request: too long"));
        }
        Ok(())
    }
}

fn opt(s: &Option<String>) -> Option<&str> {
    s.as_deref().filter(|x| !x.is_empty())
}

async fn list_shares(State(api): S) -> R {
    let lib = api.lib()?;
    lib.sharing.sweep().await.map_err(share_err)?; // revoke links past their days
    ok(lib.sharing.list_shares())
}

async fn create_share(State(api): S, P(id): P<String>, b: Bytes) -> R {
    let b: ShareIn = body(&b)?;
    b.check()?;
    let lib = api.lib()?;
    api.state.name_owner(&lib);
    status(201, lib.sharing.create_many(&[id], &[], b.days, opt(&b.password), opt(&b.to), None).await.map_err(share_err)?)
}

async fn create_many(State(api): S, b: Bytes) -> R {
    let b: ShareIn = need(&b)?;
    b.check()?;
    if b.files.len() > 1000 || b.folders.len() > 100 {
        return Err(ApiError::new(422, "Invalid request: too many items"));
    }
    for i in b.files.iter().chain(&b.folders) {
        check_id(i)?;
    }
    let lib = api.lib()?;
    api.state.name_owner(&lib);
    status(201, lib.sharing.create_many(&b.files, &b.folders, b.days, opt(&b.password), opt(&b.to), None).await.map_err(share_err)?)
}

async fn list_receive(State(api): S) -> R {
    ok(api.lib()?.receiving.list().map_err(share_err)?)
}

#[derive(Deserialize, Default)]
struct ReceiveIn {
    #[serde(default)]
    title: String,
    /// absent: a folder named after the link
    folder_id: Option<String>,
    #[serde(default = "thirty")]
    days: i64,
    password: Option<String>,
    #[serde(default)]
    max_bytes: u64,
}

async fn create_receive(State(api): S, b: Bytes) -> R {
    let b: ReceiveIn = need(&b)?;
    len_ok(&b.title, 1, 80)?;
    if b.password.as_ref().is_some_and(|p| p.chars().count() > 200) {
        return Err(ApiError::new(422, "Invalid request: too long"));
    }
    if let Some(f) = b.folder_id.as_ref().filter(|f| !f.is_empty()) {
        check_id(f)?;
    }
    let lib = api.lib()?;
    api.state.name_owner(&lib);
    status(201, lib.receiving.create(&b.title, b.folder_id.as_deref(), b.days, opt(&b.password), b.max_bytes).await.map_err(share_err)?)
}

/// "Check now": look for files, then answer like the list.
async fn check_receive(State(api): S) -> R {
    let lib = api.lib()?;
    lib.receiving.check().await.map_err(share_err)?;
    ok(lib.receiving.list().map_err(share_err)?)
}

async fn close_receive(State(api): S, P(id): P<String>, Query(q): Query<HashMap<String, String>>) -> R {
    api.lib()?.receiving.close(&id, q.get("force").is_some_and(|f| f == "1")).await.map_err(share_err)?;
    no_content()
}

async fn sharing_me(State(api): S) -> R {
    let lib = api.lib()?;
    api.state.name_owner(&lib);
    ok(lib.sharing.my_id()?)
}

async fn contacts(State(api): S) -> R {
    ok(api.lib()?.sharing.contacts())
}

#[derive(Deserialize, Default)]
struct ContactIn {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
}

async fn add_contact(State(api): S, b: Bytes) -> R {
    let b: ContactIn = need(&b)?;
    len_ok(&b.id, 20, 200)?;
    len_ok(&b.name, 0, 60)?;
    status(201, api.lib()?.sharing.add_contact(&b.id, &b.name).map_err(share_err)?)
}

async fn remove_contact(State(api): S, Query(q): Query<HashMap<String, String>>) -> R {
    let id = q.get("id").cloned().ok_or_else(|| ApiError::new(422, "Invalid request: id"))?;
    api.lib()?.sharing.remove_contact(&id).map_err(share_err)?;
    no_content()
}

async fn revoke_share(State(api): S, P(id): P<String>) -> R {
    api.lib()?.sharing.revoke(&id, false).await.map_err(share_err)?;
    no_content()
}

#[derive(Deserialize, Default)]
struct LinkIn {
    #[serde(default)]
    link: String,
    password: Option<String>,
}

async fn open_link(State(api): S, b: Bytes) -> R {
    let b: LinkIn = need(&b)?;
    len_ok(&b.link, 20, 400)?;
    ok(api.lib()?.sharing.open_link(&b.link, opt(&b.password)).await.map_err(share_err)?)
}

async fn list_links(State(api): S) -> R {
    ok(api.lib()?.sharing.list_received())
}

async fn get_link(State(api): S, P(id): P<String>) -> R {
    ok(api.lib()?.sharing.received(&id).map_err(share_err)?)
}

fn qindex(q: &HashMap<String, String>) -> usize {
    q.get("i").and_then(|i| i.parse().ok()).unwrap_or(0)
}

async fn link_thumbnail(State(api): S, P(id): P<String>, Query(q): Query<HashMap<String, String>>) -> R {
    let p = api.lib()?.sharing.thumbnail_path(&id, qindex(&q));
    let data = std::fs::read(p).map_err(|_| ApiError::new(404, "No thumbnail"))?;
    Ok(([(header::CONTENT_TYPE, "image/webp"), (header::CACHE_CONTROL, "private, max-age=3600")], data).into_response())
}

async fn link_stream(State(api): S, P(id): P<String>, Query(q): Query<HashMap<String, String>>, method: Method, headers: HeaderMap) -> R {
    let lib = api.lib()?;
    let info = lib.sharing.received(&id).map_err(share_err)?;
    let i = qindex(&q);
    if i >= info["count"].as_u64().unwrap_or(0) as usize {
        return Err(ApiError::new(404, "No such file in this link"));
    }
    let reader = lib.sharing.reader(&id, i).await.map_err(share_err)?;
    let mime = util::as_str(info["files"][i].get("mime")).to_string();
    range_response(reader, &mime, &method, &headers).await
}

#[derive(Deserialize, Default)]
struct SaveIn {
    #[serde(default)]
    folder_id: String,
    index: Option<usize>,
}

async fn save_link(State(api): S, P(id): P<String>, b: Bytes) -> R {
    let b: SaveIn = body(&b)?;
    let lib = api.lib()?;
    let s = &lib.sharing;
    if let Some(i) = b.index {
        if i >= 1000 {
            return Err(ApiError::new(422, "Invalid request: index"));
        }
        return status(202, s.save_to_library(&id, &b.folder_id, i, true).await.map_err(share_err)?);
    }
    let info = s.received(&id).map_err(share_err)?;
    if info["count"].as_u64() == Some(1) {
        return status(202, s.save_to_library(&id, &b.folder_id, 0, true).await.map_err(share_err)?);
    }
    status(202, s.save_all(&id, &b.folder_id).await.map_err(share_err)?)
}

async fn forget_link(State(api): S, P(id): P<String>) -> R {
    api.lib()?.sharing.forget_received(&id).map_err(share_err)?;
    no_content()
}

// --- updates and settings ----------------------------------------------------------------

async fn updates_check(State(api): S, Query(q): Query<HashMap<String, String>>) -> R {
    ok(api.updater.check(qbool(&q, "fresh")).await.map_err(|e| ApiError::new(502, e.to_string()))?)
}

async fn updates_install(State(api): S) -> R {
    match api.updater.install().await {
        Ok(v) => ok(v),
        Err(Error::Update(m)) => Err(ApiError::new(400, m)),
        Err(e) => Err(ApiError::new(500, format!("The update couldn't be installed: {e}"))),
    }
}

fn cfg_path(api: &Api) -> Result<PathBuf, ApiError> {
    Ok(api.state.config_path()?)
}

fn clean_token(t: &str) -> String {
    let t = t.trim();
    if t.to_lowercase().starts_with("bot ") {
        t[4..].trim().to_string()
    } else {
        t.to_string()
    }
}

/// How far the first-run setup got, kept in the user's index.db: "" (never
/// asked), "later" (skipped, remind), "local" (this computer on purpose),
/// "key" (connected, recovery key not saved yet) or "done".
const SETUP_KEY: &str = "setup";

fn setup_state(lib: &Library) -> String {
    lib.store().db().and_then(|db| db.meta(SETUP_KEY).ok().flatten()).unwrap_or_default()
}

/// Signed in, but nobody has chosen where files go yet.
fn storage_undecided(api: &Api) -> bool {
    let (Ok(lib), Ok(path)) = (api.lib(), cfg_path(api)) else { return false };
    let cfg = UserConfig::load(&path);
    cfg.discord_bot_token.is_empty() && !cfg.token_lost() && setup_state(&lib).is_empty()
}

#[derive(Deserialize, Default)]
struct SetupIn {
    #[serde(default)]
    setup: String,
}

async fn settings_setup(State(api): S, b: Bytes) -> R {
    let b: SetupIn = need(&b)?;
    if !["later", "local", "key", "done"].contains(&b.setup.as_str()) {
        return Err(ApiError::new(422, "Invalid request: setup"));
    }
    let lib = api.lib()?;
    let db = lib.store().db().ok_or_else(|| ApiError::new(503, "Your file list isn't in the database yet"))?;
    db.transaction(|tx| crate::index_db::meta_set(tx, SETUP_KEY, &b.setup))?;
    ok(json!({"setup": b.setup}))
}

async fn settings_privacy(State(api): S) -> R {
    ok(json!({"strip_metadata": api.lib()?.strips_metadata()}))
}

#[derive(Deserialize)]
struct PrivacyIn {
    strip_metadata: bool,
}

async fn settings_set_privacy(State(api): S, b: Bytes) -> R {
    let b: PrivacyIn = need(&b)?;
    let lib = api.lib()?;
    if b.strip_metadata != lib.strips_metadata() {
        lib.set_strips_metadata(b.strip_metadata)?;
        lib.record("privacy_settings", &format!("Turned {} removing metadata from photos and videos", if b.strip_metadata { "on" } else { "off" }), json!({}));
    }
    ok(json!({"strip_metadata": b.strip_metadata}))
}

async fn settings_storage(State(api): S) -> R {
    let lib = api.lib()?;
    let mut out = UserConfig::load(&cfg_path(&api)?).public();
    out["encrypted"] = json!(lib.engine.encrypt);
    out["setup"] = json!(setup_state(&lib));
    out["backup"] = lib.backup().map(|b| b.status()).unwrap_or(Value::Null);
    ok(out)
}

#[derive(Deserialize, Default)]
struct TokenIn {
    #[serde(default)]
    bot_token: String,
    #[serde(default)]
    server_id: String,
    #[serde(default)]
    server_name: String,
}

/// The bot token to use: the one sent, or the saved one when none is sent, so
/// changing servers doesn't need the token again (Discord shows it only once).
fn token_or_saved(api: &Api, sent: &str) -> Result<String, ApiError> {
    if sent.is_empty() {
        let saved = UserConfig::load(&cfg_path(api)?).discord_bot_token;
        if !saved.is_empty() {
            return Ok(saved);
        }
    }
    len_ok(sent, 20, 200)?;
    Ok(clean_token(sent))
}

async fn settings_verify(State(api): S, b: Bytes) -> R {
    let b: TokenIn = need(&b)?;
    api.lib()?;
    ok((api.make_setup)(&token_or_saved(&api, &b.bot_token)?).describe().await.map_err(|e| ApiError::new(400, e.to_string()))?)
}

async fn settings_connect(State(api): S, b: Bytes) -> R {
    let b: TokenIn = need(&b)?;
    len_ok(&b.server_name, 0, 100)?;
    if !util::is_snowflake(&b.server_id) {
        return Err(ApiError::new(422, "Invalid request: server_id"));
    }
    let lib = api.lib()?;
    let token = token_or_saved(&api, &b.bot_token)?;
    let bad = |e: Error| ApiError::new(400, e.to_string());
    let setup = (api.make_setup)(&token);
    let storage_ch = setup.ensure_storage_channel(&b.server_id, STORAGE_CHANNEL_NAME).await.map_err(bad)?;
    let index_ch = setup.ensure_storage_channel(&b.server_id, INDEX_CHANNEL_NAME).await.map_err(bad)?;
    let sid = crate::storage::discord::id_string(storage_ch.get("id"));
    let iid = crate::storage::discord::id_string(index_ch.get("id"));
    let cap = std::env::var("DISCORD_MAX_UPLOAD_BYTES").ok().and_then(|v| v.parse().ok()).unwrap_or(crate::config::DEFAULT_DISCORD_MAX_UPLOAD_BYTES);
    let adapter = (api.make_adapter)(&token, &sid, cap).map_err(bad)?;
    // prove a full round trip before switching anything over
    let probe = bytes::Bytes::from(util::random_bytes::<1024>().to_vec());
    let r = adapter.put(probe.clone()).await.map_err(bad)?;
    let back = adapter.get(&r).await;
    let _ = adapter.delete(&r).await;
    if util::sha256_hex(&back.map_err(bad)?) != util::sha256_hex(&probe) {
        return Err(ApiError::new(400, "Test upload came back different"));
    }
    let index_adapter = (api.make_adapter)(&token, &iid, crate::config::DEFAULT_DISCORD_MAX_UPLOAD_BYTES).map_err(bad)?;
    let path = cfg_path(&api)?;
    let mut cfg = UserConfig::load(&path);
    let again = cfg.discord_guild_id == b.server_id && !cfg.discord_bot_token.is_empty();
    cfg.storage_provider = "discord".into();
    cfg.discord_bot_token = token.clone();
    cfg.discord_guild_id = b.server_id.clone();
    cfg.discord_guild_name = b.server_name.clone();
    cfg.discord_channel_id = sid;
    cfg.discord_index_channel_id = iid;
    cfg.save(&path)?;
    lib.engine.use_primary(adapter);
    lib.set_backup(Some(index_adapter));
    let server = util::quoted(if b.server_name.is_empty() { &b.server_id } else { &b.server_name });
    if again {
        lib.record("bot_reconnected", &format!("Reconnected your Discord bot to {server}"), json!({"server_id": b.server_id}));
    } else {
        lib.record("bot_connected", &format!("Connected your Discord bot to {server}"), json!({"server_id": b.server_id}));
    }
    // same-PC reconnect: pick up entries we have keys for
    let restored = match lib.backup() {
        Some(bk) => {
            let r = bk.restore().await.ok();
            bk.sync().await;
            r
        }
        None => None,
    };
    let mut out = cfg.public();
    out["channel_name"] = storage_ch["name"].clone();
    let not_private: Vec<Value> = [&storage_ch, &index_ch].iter().filter(|c| !c.get("private").and_then(|p| p.as_bool()).unwrap_or(false)).map(|c| c["name"].clone()).collect();
    out["not_private"] = json!(not_private);
    out["restored"] = json!(restored.map(|r| r.restored).unwrap_or(0));
    ok(out)
}

async fn settings_permissions(State(api): S) -> R {
    let cfg = UserConfig::load(&cfg_path(&api)?);
    if !cfg.has_bot() {
        return ok(json!({"configured": false}));
    }
    let r = (api.make_setup)(&cfg.discord_bot_token).permission_check(&cfg.discord_guild_id).await.map_err(|e| ApiError::new(502, e.to_string()))?;
    let mut out = json!({"configured": true, "server_name": cfg.discord_guild_name});
    for (k, v) in r.as_object().unwrap() {
        out[k] = v.clone();
    }
    ok(out)
}

async fn settings_local(State(api): S) -> R {
    let lib = api.lib()?;
    let path = cfg_path(&api)?;
    let mut cfg = UserConfig::load(&path);
    cfg.storage_provider = "local".into();
    cfg.save(&path)?;
    if let Some(local) = lib.engine.adapter_named("local") {
        lib.engine.use_primary(local);
    }
    ok(cfg.public())
}

async fn settings_recovery_key(State(api): S) -> R {
    let lib = api.lib()?;
    let k = lib.keyring().primary();
    lib.record("recovery_key_viewed", "Showed your recovery key on screen", json!({}));
    ok(json!({"recovery_key": k.recovery_key(), "key_id": k.key_id}))
}

#[derive(Deserialize, Default)]
struct RestoreIn {
    #[serde(default)]
    recovery_key: String,
}

async fn settings_restore(State(api): S, b: Bytes) -> R {
    let b: RestoreIn = body(&b)?;
    len_ok(&b.recovery_key, 0, 200)?;
    let lib = api.lib()?;
    let backup = lib.backup().ok_or_else(|| ApiError::new(400, "Connect your Discord bot first"))?;
    if !b.recovery_key.trim().is_empty() {
        let key = MasterKey::from_recovery_key(&b.recovery_key).map_err(|e| ApiError::new(400, e.to_string()))?;
        let known = lib.keyring().all().iter().any(|k| k.key_id == key.key_id);
        let kid = key.key_id.clone();
        lib.keyring().add(key)?;
        if !known {
            lib.record("recovery_key_added", &format!("Added a recovery key to this {}", util::PC), json!({"key_id": kid}));
        }
    }
    let r = backup.restore().await.map_err(|e| ApiError::new(400, e.to_string()))?;
    if r.restored > 0 || r.activity > 0 {
        lib.record(
            "library_restored",
            &format!("Restored the file list from Discord: {} file{} brought back", r.restored, if r.restored != 1 { "s" } else { "" }),
            json!({"restored": r.restored, "no_key": r.no_key, "unreadable": r.unreadable}),
        );
    }
    ok(json!({"restored": r.restored, "already_here": r.already_here, "no_key": r.no_key, "unreadable": r.unreadable, "folders": r.folders, "albums": r.albums}))
}

// --- desktop window helpers ------------------------------------------------------------------

fn desk(r: crate::error::Result<Value>) -> R {
    ok(match r {
        Ok(v) => v,
        Err(Error::NotSignedIn) => json!({"ok": false, "error": "Sign in first"}),
        Err(e) => json!({"ok": false, "error": e.to_string()}), // reported to the window instead of a 500
    })
}

async fn desktop_name(State(api): S, P(id): P<String>) -> R {
    desk(async { Ok(json!({"ok": true, "name": api.state.library()?.get(&id)?.name})) }.await)
}

#[derive(Deserialize, Default)]
struct DownloadIn {
    #[serde(default)]
    file_id: String,
    #[serde(default)]
    dest: String,
}

async fn desktop_download(State(api): S, b: Bytes) -> R {
    let b: DownloadIn = need(&b)?;
    desk(async {
        let lib = api.state.library()?;
        let dest = PathBuf::from(&b.dest);
        Ok(json!({"ok": true, "path": b.dest, "job": lib.transfers.download(&b.file_id, &dest)?}))
    }
    .await)
}

#[derive(Deserialize, Default)]
struct ZipIn {
    #[serde(default)]
    file_ids: Vec<String>,
    #[serde(default)]
    folder_ids: Vec<String>,
    #[serde(default)]
    name: String,
    dest: Option<String>,
}

/// Without `dest`: check the selection and return the .zip's name. With it: start the job.
async fn desktop_zip(State(api): S, b: Bytes) -> R {
    let b: ZipIn = need(&b)?;
    desk(async {
        let lib = api.state.library()?;
        let items = lib.zip_items(&b.file_ids, &b.folder_ids)?;
        if items.is_empty() {
            return Ok(json!({"ok": false, "error": "There is nothing to download in that selection"}));
        }
        match &b.dest {
            None => {
                let mut f = clean_filename(if b.name.is_empty() { "SharD" } else { &b.name });
                if !f.to_lowercase().ends_with(".zip") {
                    f.push_str(".zip");
                }
                Ok(json!({"ok": true, "filename": f}))
            }
            Some(d) => {
                let dest = PathBuf::from(d);
                let name = dest.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                Ok(json!({"ok": true, "path": d, "job": lib.transfers.zip(&items, &dest, &name)?}))
            }
        }
    }
    .await)
}

#[derive(Deserialize, Default)]
struct OpenIn {
    #[serde(default)]
    file_id: String,
}

/// Formats the viewer can't play: a verified copy handed to the PC's default app.
async fn desktop_open(State(api): S, b: Bytes) -> R {
    let b: OpenIn = need(&b)?;
    desk(async {
        let lib = api.state.library()?;
        let dir = api.open_dir.clone().ok_or_else(|| Error::Invalid("Opening in another app works in the SharD app".into()))?;
        let path = lib.copy_for_player(&b.file_id, &dir).await?;
        crate::app::shell_open(&path);
        Ok(json!({"ok": true, "path": path.to_string_lossy()}))
    }
    .await)
}

#[derive(Deserialize, Default)]
struct ShrunkIn {
    #[serde(default)]
    ids: Vec<String>,
    dest: Option<String>,
    /// for a phone's share sheet
    #[serde(default)]
    share: bool,
}

/// Without `dest`: where the finished smaller copies are, for the clipboard
/// and the Save dialog. With it: save the first one there.
async fn desktop_shrunk(State(api): S, b: Bytes) -> R {
    let b: ShrunkIn = need(&b)?;
    desk(async {
        let (lib, shrinker) = (api.state.library()?, &api.state.shrinker);
        if let (Some(dest), Some(id)) = (&b.dest, b.ids.first()) {
            shrinker.save(&lib, id, Path::new(dest)).await?;
            return Ok(json!({"ok": true, "path": dest}));
        }
        if let (true, Some(id)) = (b.share, b.ids.first()) {
            let dir = api.open_dir.clone().ok_or_else(|| Error::Invalid("Sharing works in the SharD app".into()))?;
            return Ok(json!({"ok": true, "path": shrinker.for_sharing(id, &dir).await?.to_string_lossy()}));
        }
        let found = b.ids.iter().map(|id| shrinker.result(id)).collect::<crate::error::Result<Vec<_>>>()?;
        let files: Vec<Value> = found.iter().map(|(p, n)| json!({"path": p.to_string_lossy(), "name": n})).collect();
        Ok(json!({"ok": true, "files": files}))
    }
    .await)
}

// --- smaller copies of videos ------------------------------------------------------

async fn shrink_status(State(api): S) -> R {
    api.lib()?;
    ok(api.state.shrinker.status().await)
}

#[derive(Deserialize)]
struct ShrinkIn {
    ids: Vec<String>,
    #[serde(default)]
    wishes: crate::media::shrink::plan::Wishes,
}

/// Put videos from SharD on the list.
async fn shrink_add(State(api): S, b: Bytes) -> R {
    let b: ShrinkIn = need(&b)?;
    api.state.shrinker.add_stored(&api.lib()?, &b.ids)?;
    status(202, json!({}))
}

/// Put a video from this computer on the list, without storing it in SharD.
async fn shrink_upload(State(api): S, Query(q): Query<HashMap<String, String>>, headers: HeaderMap, req: Body) -> R {
    let name = q.get("name").cloned().unwrap_or_default();
    len_ok(&name, 1, 1024)?;
    let (lib, shrinker) = (api.lib()?, &api.state.shrinker);
    if let Some(size) = headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok()) {
        lib.check_disk_space(size)?;
    }
    let (id, path) = shrinker.new_local(&lib)?;
    let got = receive(req, &path, api.max_upload).await.and_then(|_| Ok(shrinker.add_local(&lib, id.clone(), &name)?));
    if let Err(e) = got {
        shrinker.drop_local(&lib, &id).await;
        return Err(e);
    }
    status(202, json!({"id": id}))
}

async fn shrink_chip(State(api): S, Query(q): Query<HashMap<String, String>>) -> R {
    api.lib()?;
    let chip = api.state.shrinker.chip(q.get("codec").map_or("h264", String::as_str)).await?;
    ok(json!({"label": chip.map(|c| c.label)}))
}

async fn shrink_plan(State(api): S, b: Bytes) -> R {
    let b: ShrinkIn = need(&b)?;
    api.lib()?;
    ok(api.state.shrinker.plans(&b.ids, &b.wishes))
}

async fn shrink_start(State(api): S, b: Bytes) -> R {
    let b: ShrinkIn = need(&b)?;
    api.lib()?;
    api.state.shrinker.start(&b.ids, &b.wishes);
    status(202, json!({}))
}

async fn shrink_stop(State(api): S, P(id): P<String>) -> R {
    api.state.shrinker.stop(&id)?;
    no_content()
}

async fn shrink_remove(State(api): S, P(id): P<String>) -> R {
    api.state.shrinker.remove(&id).await;
    no_content()
}

async fn shrink_store(State(api): S, P(id): P<String>) -> R {
    status(202, api.state.shrinker.store(&api.lib()?, &id).await?)
}

async fn shrink_picture(State(api): S, P(id): P<String>) -> R {
    let b = tokio::fs::read(api.state.shrinker.picture(&id)?).await.map_err(|_| ApiError::new(404, "No picture"))?;
    Ok(([(header::CONTENT_TYPE, "image/jpeg"), (header::CACHE_CONTROL, "no-store")], b).into_response())
}

/// The smaller copy as a download, for SharD in a browser.
async fn shrink_file(State(api): S, P(id): P<String>) -> R {
    let (path, name) = api.state.shrinker.result(&id)?;
    let f = tokio::fs::File::open(&path).await.map_err(|e| ApiError::new(500, e.to_string()))?;
    let disp = format!("attachment; filename*=utf-8''{}", super::oauth::urlencode(&name));
    Ok(([(header::CONTENT_TYPE, "video/mp4".to_string()), (header::CONTENT_DISPOSITION, disp)], Body::from_stream(tokio_util::io::ReaderStream::with_capacity(f, 256 * 1024))).into_response())
}

// --- music, video and YouTube import ------------------------------------------------

/// The player's piece map: which pieces are in memory, which are on their
/// way, and where they came from (this PC, another PC, Discord).
async fn pieces(State(api): S, P(id): P<String>) -> R {
    let lib = api.lib()?;
    let m = lib.store().load(&id)?;
    let (have, loading) = lib.chunk_cache.status(&id);
    let local = lib.peer.seeds.path_for(&id).is_some();
    ok(json!({"count": m.chunks.len(), "chunk_size": m.chunk_size, "size": m.size_bytes, "have": have, "loading": loading,
              "local": local, "sources": lib.stream_stats_for(&id).to_value()}))
}

async fn music(State(api): S) -> R {
    let lib = api.lib()?;
    let pending = lib.music_pending();
    if pending > 0 {
        lib.scan_music();
    }
    ok(json!({"tracks": lib.music_tracks(), "pending": pending, "scanning": lib.music_scanning.load(std::sync::atomic::Ordering::SeqCst)}))
}

fn playlist_err(e: Error) -> ApiError {
    match e {
        Error::UnknownAlbum(_) => ApiError::new(404, "Playlist not found"),
        Error::Invalid(m) => ApiError::new(400, m.replace("album", "playlist")),
        e => e.into(),
    }
}

async fn playlists(State(api): S) -> R {
    let lib = api.lib()?;
    let mut out: Vec<Value> = lib.playlists.export().keys().filter_map(|id| lib.playlist_value(id, false).ok()).collect();
    out.sort_by(|a, b| a["name"].as_str().unwrap_or("").to_lowercase().cmp(&b["name"].as_str().unwrap_or("").to_lowercase()));
    ok(out)
}

async fn create_playlist(State(api): S, b: Bytes) -> R {
    let b: AlbumIn = need(&b)?;
    len_ok(b.name.trim(), 1, 200)?;
    let lib = api.lib()?;
    let id = lib.playlists.create(b.name.trim(), &b.files).map_err(playlist_err)?;
    lib.backup_table(crate::library::backup::PLAYLISTS_KEY).await;
    status(201, lib.playlist_value(&id, true).map_err(playlist_err)?)
}

async fn playlist(State(api): S, P(id): P<String>) -> R {
    ok(api.lib()?.playlist_value(&id, true).map_err(playlist_err)?)
}

async fn rename_playlist(State(api): S, P(id): P<String>, b: Bytes) -> R {
    let b: AlbumIn = need(&b)?;
    len_ok(b.name.trim(), 1, 200)?;
    let lib = api.lib()?;
    lib.playlists.rename(&id, b.name.trim()).map_err(playlist_err)?;
    lib.backup_table(crate::library::backup::PLAYLISTS_KEY).await;
    ok(lib.playlist_value(&id, true).map_err(playlist_err)?)
}

async fn delete_playlist(State(api): S, P(id): P<String>) -> R {
    let lib = api.lib()?;
    lib.playlists.delete(&id).map_err(playlist_err)?;
    lib.backup_table(crate::library::backup::PLAYLISTS_KEY).await;
    no_content()
}

#[derive(Deserialize, Default)]
struct TracksIn {
    #[serde(default)]
    add: Vec<String>,
    #[serde(default)]
    remove: Vec<String>,
    /// the whole list in its new order
    #[serde(default)]
    order: Option<Vec<String>>,
}

async fn playlist_tracks(State(api): S, P(id): P<String>, b: Bytes) -> R {
    let b: TracksIn = body(&b)?;
    let lib = api.lib()?;
    for f in b.add.iter().chain(b.remove.iter()) {
        check_id(f)?;
    }
    let add: Vec<String> = b.add.into_iter().filter(|f| lib.store().exists(f)).collect();
    if !add.is_empty() {
        lib.playlists.add(&id, &add).map_err(playlist_err)?;
    }
    if !b.remove.is_empty() {
        lib.playlists.remove(&id, &b.remove).map_err(playlist_err)?;
    }
    if let Some(order) = b.order {
        lib.playlists.reorder(&id, &order).map_err(playlist_err)?;
    }
    lib.backup_table(crate::library::backup::PLAYLISTS_KEY).await;
    ok(lib.playlist_value(&id, true).map_err(playlist_err)?)
}

#[derive(Deserialize, Default)]
struct PlayerIn {
    #[serde(default)]
    title: String,
    #[serde(default)]
    artist: String,
    #[serde(default)]
    playing: bool,
    /// false: nothing loaded any more
    #[serde(default = "yes")]
    active: bool,
}

/// The music player reports what it plays, for the tray's menu and tooltip.
async fn player_state(State(api): S, b: Bytes) -> R {
    let b: PlayerIn = body(&b)?;
    let clip = |s: &str| s.chars().filter(|c| !c.is_control()).take(120).collect::<String>();
    *api.state.now_playing.lock().unwrap() = b.active.then(|| json!({"title": clip(&b.title), "artist": clip(&b.artist), "playing": b.playing}));
    no_content()
}

async fn imports(State(api): S) -> R {
    if api.state.is_phone() {
        return ok(json!({"tools": null, "jobs": api.state.errands.list()}));
    }
    let imp = &api.state.importer;
    ok(json!({"tools": imp.tools.status().await, "jobs": imp.list()}))
}

#[derive(Deserialize)]
struct ImportIn {
    url: String,
    #[serde(default = "video_mode")]
    mode: String,
    #[serde(default = "best")]
    quality: String,
    #[serde(default)]
    folder_id: String,
    /// file songs into Music/Artist/Album (on unless turned off)
    #[serde(default = "yes")]
    organize: bool,
}
fn video_mode() -> String {
    "video".into()
}
fn best() -> String {
    "best".into()
}

async fn start_import(State(api): S, b: Bytes) -> R {
    let b: ImportIn = need(&b)?;
    len_ok(&b.url, 1, 2000)?;
    len_ok(&b.folder_id, 0, 32)?;
    let lib = api.lib()?;
    let want = crate::media::ytdlp::Want { mode: b.mode, quality: b.quality };
    if api.state.is_phone() {
        return status(202, api.state.errands.start(&lib, &b.url, want, b.organize).await?);
    }
    status(202, api.state.importer.start(&lib, &b.url, want, &b.folder_id, b.organize)?)
}

async fn cancel_import(State(api): S, P(id): P<String>) -> R {
    if api.state.is_phone() {
        return ok(api.state.errands.cancel(&api.lib()?, &id).await?);
    }
    ok(api.state.importer.cancel(&id)?)
}

async fn clear_imports(State(api): S) -> R {
    api.state.importer.clear();
    api.state.errands.clear();
    no_content()
}

async fn fetch_tool(State(api): S, P(key): P<String>) -> R {
    api.lib()?; // signed in
    let tools = &api.state.importer.tools;
    let want = match key.as_str() {
        "missing" => {
            // Node.js does Deno's job
            let has_js = tools.js_runtime().await.is_some();
            tools.missing().await.into_iter().filter(|t| t.key != "deno" || !has_js).collect()
        }
        k => vec![crate::media::ytdlp::spec(k).ok_or_else(|| ApiError::new(404, "Unknown tool"))?],
    };
    tools.start_fetch(want)?;
    status(202, api.state.importer.tools.status().await)
}

async fn remove_tool(State(api): S, P(key): P<String>) -> R {
    api.lib()?;
    let t = crate::media::ytdlp::spec(&key).ok_or_else(|| ApiError::new(404, "Unknown tool"))?;
    api.state.importer.tools.remove(t)?;
    ok(api.state.importer.tools.status().await)
}
