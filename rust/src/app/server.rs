//! Starts the local server the interface talks to: the desktop apps (main.rs)
//! and the Android app (rust/android) share this.

use std::net::TcpListener;
use std::path::Path;
use std::sync::Arc;

use tokio::runtime::Runtime;

use super::api::{router, Api};
use super::oauth::DiscordOAuth;
use super::state::AppState;
use crate::storage::discord::{Net, API_BASE};
use crate::updates::{restart_into, running_exe, Relaunch, Updater};
use crate::{log_info, log_warn, util};

pub const DEFAULT_PORT: u16 = 53134;
/// A Discord application ID can be built in for a shared release; empty
/// means each install enters its own.
pub const BUILT_IN_CLIENT_ID: &str = "";

pub struct Server {
    pub state: Arc<AppState>,
    /// `http://127.0.0.1:<port>`
    pub base: String,
    /// made fresh for every launch; each /api request must carry it
    pub token: String,
    pub task: tokio::task::JoinHandle<()>,
}

pub fn runtime() -> Runtime {
    tokio::runtime::Builder::new_multi_thread().worker_threads(4).max_blocking_threads(16).enable_all().thread_name("shard").build().expect("runtime")
}

/// Listen on `port` (or any free one, with sign-in switched off), then reopen
/// the last user's library. `open_with`: files can be handed to other apps.
pub fn start(rt: &Runtime, data: &Path, port: u16, frontend: &'static include_dir::Dir<'static>, open_with: bool) -> Server {
    let wanted = port;
    let mut port = port;
    let mut problem = String::new();
    let listener = match TcpListener::bind(("127.0.0.1", port)) {
        Ok(l) => l,
        Err(_) => {
            problem = format!("Port {port} is in use (is SharD already open?). Close the other copy and restart SharD to sign in.");
            let l = TcpListener::bind(("127.0.0.1", 0)).expect("a free port");
            port = l.local_addr().unwrap().port();
            l
        }
    };
    let redirect = format!("http://127.0.0.1:{wanted}/auth/callback");
    let net = Net::new(&std::env::var("SHARD_DISCORD_API").unwrap_or_else(|_| API_BASE.to_string()));
    let state = Arc::new(AppState::new(data, &redirect, &problem, net.clone()));
    let client_id = std::env::var("DISCORD_CLIENT_ID").ok().filter(|c| !c.trim().is_empty()).unwrap_or_else(|| {
        let saved = state.saved_client_id();
        if saved.is_empty() {
            BUILT_IN_CLIENT_ID.to_string()
        } else {
            saved
        }
    });
    if !client_id.is_empty() {
        if let Ok(o) = DiscordOAuth::new(client_id.trim(), &redirect, &net) {
            *state.oauth.write().unwrap() = Some(Arc::new(o)); // a bad saved id: the sign-in screen asks again
        }
    }
    let token = util::b64u(&util::random_bytes::<32>());
    let max_upload: u64 = std::env::var("MAX_UPLOAD_BYTES").ok().and_then(|v| v.parse().ok()).unwrap_or(5 * 1024 * 1024 * 1024);
    let updater = Arc::new(Updater::new(crate::VERSION, running_exe()));
    {
        // pause transfers just before restarting into an update
        let st = state.clone();
        let handle = rt.handle().clone();
        *updater.restart.lock().unwrap() = Some(Box::new(move |how: &Relaunch| {
            let st = st.clone();
            handle.spawn(async move { st.close_library().await });
            restart_into(how);
        }));
    }
    let mut api = Api::new(state.clone(), token.clone(), max_upload, updater);
    api.frontend = Some(frontend);
    if open_with {
        api.open_dir = Some(data.join("open"));
    }
    let app = router(Arc::new(api));
    let task = rt.spawn(async move {
        listener.set_nonblocking(true).unwrap();
        let l = tokio::net::TcpListener::from_std(listener).unwrap();
        if let Err(e) = axum::serve(l, app).await {
            log_warn!("Server stopped: {e}");
        }
    });
    rt.block_on(async {
        state.resume().await;
    });
    let base = format!("http://127.0.0.1:{port}");
    log_info!("SharD {} running at {base} (data: {}, signed in: {})", crate::VERSION, data.display(), state.user().is_some());
    Server { state, base, token, task }
}
