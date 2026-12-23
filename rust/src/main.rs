//! SharD for Windows and macOS: the local server, the tray (menu bar) icon
//! and (on Open) the app window in its own small process. Data lives in
//! %LOCALAPPDATA%\SharD (same folder and layout as the Python build), outside
//! OneDrive; on macOS in ~/Library/Application Support/SharD.
//!
//!   SharD.exe            start (or show the running copy's window)
//!   SharD.exe --tray     start hidden (what "Start with Windows" and
//!                        "Open at login" run)
//!   SharD.exe --browser  open the app in the default browser instead
//!   SharD.exe --headless server only (prints the URL)
//!   SharD.exe --get-media-tools [ytdlp,ffmpeg,deno]  fetch the missing ones
//!                        (all three if no list), then exit; the setup wizard's
//!                        optional components
//!
//! Installed by the setup wizard (installer/SharD.iss) to
//! %LOCALAPPDATA%\Programs\SharD, or run as a bare portable SharD.exe. On
//! macOS it is SharD.app (installer/macos), with the same options.
#![cfg_attr(not(test), windows_subsystem = "windows")]

use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use shard::app::api::{router, Api};
use shard::app::oauth::DiscordOAuth;
use shard::app::state::AppState;
use shard::storage::discord::Net;
use shard::{log_info, log_warn, util};

pub const DEFAULT_PORT: u16 = 53134;
/// A Discord application ID can be built in for a shared release; empty
/// means each install enters its own.
pub const BUILT_IN_CLIENT_ID: &str = "";

static FRONTEND: include_dir::Dir<'static> = include_dir::include_dir!("$CARGO_MANIFEST_DIR/../frontend/dist");

fn data_dir() -> PathBuf {
    if let Ok(d) = std::env::var("SHARD_DATA_DIR") {
        if !d.is_empty() {
            return PathBuf::from(d);
        }
    }
    let base = if cfg!(target_os = "macos") {
        std::env::var("HOME").map(|h| PathBuf::from(h).join("Library/Application Support"))
    } else {
        std::env::var("LOCALAPPDATA").map(PathBuf::from)
    };
    base.unwrap_or_else(|_| PathBuf::from(".")).join("SharD")
}

fn app_port() -> u16 {
    std::env::var("SHARD_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(DEFAULT_PORT)
}

fn token() -> String {
    util::b64u(&util::random_bytes::<32>())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let has = |f: &str| args.iter().any(|a| a == f);
    if has("--get-media-tools") {
        // the setup wizard's optional step: yt-dlp, FFmpeg and Deno from their GitHub releases
        util::set_log_file(&data_dir().join("logs").join("shard.log"));
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("runtime");
        let tools = shard::media::ytdlp::Tools::new(&data_dir().join("tools"));
        // an optional list after the flag, e.g. "ytdlp,ffmpeg"; unknown keys are ignored
        let list = args.iter().skip_while(|a| *a != "--get-media-tools").nth(1).filter(|a| !a.starts_with("--")).cloned();
        let keys: Option<Vec<&str>> = list.as_deref().map(|l| l.split(',').map(str::trim).filter(|k| !k.is_empty()).collect());
        std::process::exit(if rt.block_on(tools.fetch_missing(keys.as_deref())).is_ok() { 0 } else { 1 });
    }
    // every SharD process holds this while it runs, so setup can wait for it
    #[cfg(windows)]
    let _running = shard::desktop::winapi::hold_running_mutex();
    #[cfg(any(windows, target_os = "macos"))]
    if has("--window") {
        util::set_log_file(&data_dir().join("logs").join("window.log"));
        shard::desktop::window::run();
        return;
    }
    let headless = has("--headless");
    let browser = has("--browser");
    let windowed = !headless && !browser;
    if !headless {
        util::set_log_file(&data_dir().join("logs").join("shard.log"));
    }
    #[cfg(windows)]
    if windowed {
        if shard::desktop::winapi::show_running_copy() {
            log_info!("SharD is already running; showed its window");
            return;
        }
        shard::desktop::winapi::autostart_first_run(&data_dir());
    }
    #[cfg(target_os = "macos")]
    let mut instance = None;
    #[cfg(target_os = "macos")]
    if windowed {
        use shard::desktop::macos;
        if macos::needs_moving() {
            macos::ask_to_move();
            return;
        }
        instance = macos::claim(&data_dir(), !has("--tray"));
        if instance.is_none() {
            log_info!("SharD is already running; showed its window");
            return;
        }
        macos::autostart_first_run(&data_dir());
        macos::no_app_nap();
    }
    shard::updates::remove_old_exe(None); // left behind by the last update

    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(4).max_blocking_threads(16).enable_all().thread_name("shard").build().expect("runtime");

    let mut port = app_port();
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
    let redirect = format!("http://127.0.0.1:{}/auth/callback", if problem.is_empty() { port } else { app_port() });
    let net = Net::new(&std::env::var("SHARD_DISCORD_API").unwrap_or_else(|_| shard::storage::discord::API_BASE.to_string()));
    let state = Arc::new(AppState::new(&data_dir(), &redirect, &problem, net.clone()));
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
    let token = token();
    let max_upload: u64 = std::env::var("MAX_UPLOAD_BYTES").ok().and_then(|v| v.parse().ok()).unwrap_or(5 * 1024 * 1024 * 1024);
    let updater = Arc::new(shard::updates::Updater::new(shard::VERSION, shard::updates::running_exe()));
    {
        // pause transfers just before restarting into an update
        let st = state.clone();
        let handle = rt.handle().clone();
        *updater.restart.lock().unwrap() = Some(Box::new(move |how: &shard::updates::Relaunch| {
            let st = st.clone();
            handle.spawn(async move { st.close_library().await });
            shard::updates::restart_into(how);
        }));
    }
    let mut api = Api::new(state.clone(), token.clone(), max_upload, updater);
    api.frontend = Some(&FRONTEND);
    if windowed {
        api.open_dir = Some(data_dir().join("open"));
    }
    let app = router(Arc::new(api));
    let server = rt.spawn(async move {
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
    let url = format!("{base}/?t={token}");
    log_info!("SharD {} running at {base} (data: {}, signed in: {})", shard::VERSION, data_dir().display(), state.user().is_some());

    if !windowed {
        if headless {
            println!("Open: {url}");
        } else {
            shard::app::shell_open(std::path::Path::new(&url));
        }
        let _ = rt.block_on(server);
        return;
    }

    #[cfg(any(windows, target_os = "macos"))]
    {
        use shard::desktop::{platform, tray, WindowHost};
        shard::power::enable();
        platform::refresh_autostart();
        let quitting = Arc::new(AtomicBool::new(false));
        let in_tray = Arc::new(AtomicBool::new(true));
        #[cfg(target_os = "macos")]
        let q3 = quitting.clone();
        let (q1, t1, s0) = (quitting.clone(), in_tray.clone(), state.clone());
        let host = WindowHost::new(
            &base,
            &token,
            data_dir().join("webview"),
            Box::new(move || {
                *s0.now_playing.lock().unwrap() = None; // the window (and its player) is gone
                if !t1.load(Ordering::SeqCst) {
                    q1.store(true, Ordering::SeqCst); // no tray: closing the window quits
                    return;
                }
                shard::power::set_background(true); // keep running in the tray
            }),
            #[cfg(target_os = "macos")]
            Box::new(move || q3.store(true, Ordering::SeqCst)), // Cmd+Q
        );
        // another launch asks this copy to show itself
        #[cfg(target_os = "macos")]
        if let Some(i) = instance.as_mut() {
            let h = host.clone();
            i.on_show(move || h.open());
        }
        #[cfg(windows)]
        if let Some(ev) = platform::Event::create(&platform::show_event_name(), false) {
            let h = host.clone();
            std::thread::spawn(move || {
                while ev.wait() {
                    h.open();
                }
            });
        }
        if has("--tray") {
            shard::power::set_background(true); // started at sign-in: no window until Open
        } else {
            host.open();
        }
        let st = |s: &Arc<AppState>| s.library_opt().map(|l| l.sync.clone());
        let (s1, s2, s3, s4) = (state.clone(), state.clone(), state.clone(), state.clone());
        let (h1, h2, q2) = (host.clone(), host.clone(), quitting.clone());
        let actions = tray::TrayActions {
            open: Box::new(move || h1.open()),
            quit: Box::new(move || q2.store(true, Ordering::SeqCst)),
            sync_now: Box::new(move || {
                if let Some(s) = st(&s1) {
                    s.kick();
                }
            }),
            toggle_pause: Box::new(move || {
                if let Some(s) = st(&s2) {
                    s.set_paused_all(!s.paused_all());
                }
            }),
            paused: Box::new(move || st(&s3).map(|s| s.paused_all())),
            now_playing: Box::new(move || {
                let v = s4.now_playing.lock().unwrap().clone()?;
                Some((v["title"].as_str().unwrap_or("").to_string(), v["artist"].as_str().unwrap_or("").to_string(), v["playing"].as_bool().unwrap_or(false)))
            }),
            media: Box::new(move |c| h2.media(c)),
        };
        tray::run(actions, quitting.clone());
        host.close();
        rt.block_on(async {
            state.close_library().await;
        });
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = rt.block_on(server);
    }
}
