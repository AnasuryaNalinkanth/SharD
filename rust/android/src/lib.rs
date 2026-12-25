//! The native half of the Android app (android/): the same core and local
//! server as on the desktop, started inside the app's process. Java calls the
//! two functions below (see Native.java); everything else goes over HTTP from
//! the interface, as on the desktop.
#![cfg(target_os = "android")]

use std::path::PathBuf;
use std::sync::OnceLock;

use jni::objects::{JClass, JString};
use jni::sys::jstring;
use jni::JNIEnv;
use serde_json::json;
use shard::app::server::{self, Server};

static FRONTEND: include_dir::Dir<'static> = include_dir::include_dir!("$CARGO_MANIFEST_DIR/../../frontend/dist");

/// One server per process, however often Android recreates the window.
static RUNNING: OnceLock<(tokio::runtime::Runtime, Server)> = OnceLock::new();

fn answer(env: &JNIEnv, s: &str) -> jstring {
    env.new_string(s).map(|s| s.into_raw()).unwrap_or(std::ptr::null_mut())
}

/// Start SharD with its data in `dir` (or find it running); the page to open.
#[no_mangle]
pub extern "system" fn Java_io_github_anasuryanalinkanth_shard_Native_start(mut env: JNIEnv, _: JClass, dir: JString) -> jstring {
    let Ok(dir) = env.get_string(&dir).map(|s| PathBuf::from(String::from(s))) else { return std::ptr::null_mut() };
    let (_, s) = RUNNING.get_or_init(|| {
        shard::util::set_log_file(&dir.join("logs").join("shard.log"));
        let rt = server::runtime();
        let s = server::start(&rt, &dir, server::DEFAULT_PORT, &FRONTEND, true);
        (rt, s)
    });
    answer(&env, &format!("{}/?t={}", s.base, s.token))
}

/// What the background service needs to know: `{"busy": bool, "track": null | {"title", "artist", "playing"}}`.
#[no_mangle]
pub extern "system" fn Java_io_github_anasuryanalinkanth_shard_Native_status(env: JNIEnv, _: JClass) -> jstring {
    let track = RUNNING.get().and_then(|(_, s)| s.state.now_playing.lock().unwrap().clone());
    answer(&env, &json!({"busy": shard::power::is_busy(), "track": track}).to_string())
}
