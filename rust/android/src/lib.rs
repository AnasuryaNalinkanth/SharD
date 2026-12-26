//! The native half of the Android app (android/): the same core and local
//! server as on the desktop, started inside the app's process. Java calls the
//! two functions below (see Native.java); everything else goes over HTTP from
//! the interface, as on the desktop.
#![cfg(target_os = "android")]

use std::path::PathBuf;
use std::sync::OnceLock;

use jni::objects::{GlobalRef, JClass, JString, JValue};
use jni::sys::jstring;
use jni::{JNIEnv, JavaVM};
use serde_json::json;
use shard::app::server::{self, Server};

static FRONTEND: include_dir::Dir<'static> = include_dir::include_dir!("$CARGO_MANIFEST_DIR/../../frontend/dist");

/// One server per process, however often Android recreates the window.
static RUNNING: OnceLock<(tokio::runtime::Runtime, Server)> = OnceLock::new();

fn answer(env: &JNIEnv, s: &str) -> jstring {
    env.new_string(s).map(|s| s.into_raw()).unwrap_or(std::ptr::null_mut())
}

/// Java's Shrinker, found while Java is calling: a thread of Rust's own only sees Android's classes.
static SHRINKER: OnceLock<(JavaVM, GlobalRef)> = OnceLock::new();

/// `Shrinker.call(what, argument)`; "" when Java can't be reached.
fn shrinker(what: &str, argument: &str) -> String {
    let ask = || -> jni::errors::Result<String> {
        let (vm, class) = SHRINKER.get().ok_or(jni::errors::Error::JavaVMMethodNotFound("Shrinker"))?;
        let mut env = vm.attach_current_thread()?;
        let (what, argument) = (env.new_string(what)?, env.new_string(argument)?);
        let class: &JClass = class.as_obj().into();
        let answer = env.call_static_method(class, "call", "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;", &[JValue::Object(&what), JValue::Object(&argument)])?.l()?;
        let answer = JString::from(answer);
        let text = env.get_string(&answer)?.into();
        Ok(text)
    };
    ask().unwrap_or_default()
}

/// Start SharD with its data in `dir` (or find it running); the page to open.
#[no_mangle]
pub extern "system" fn Java_io_github_anasuryanalinkanth_shard_Native_start(mut env: JNIEnv, _: JClass, dir: JString) -> jstring {
    let Ok(dir) = env.get_string(&dir).map(|s| PathBuf::from(String::from(s))) else { return std::ptr::null_mut() };
    if SHRINKER.get().is_none() {
        let found = env.find_class("io/github/anasuryanalinkanth/shard/Shrinker").and_then(|c| env.new_global_ref(c)).and_then(|c| Ok((env.get_java_vm()?, c)));
        if let Ok(found) = found {
            let _ = SHRINKER.set(found);
            shard::media::shrink::phone::set(shrinker);
        }
    }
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
