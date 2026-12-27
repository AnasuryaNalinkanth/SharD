//! The native half of the iPhone and iPad app (ios/): the same core and local
//! server as on the desktop, started inside the app's process. Swift calls the
//! functions below (see ios/shard.h); everything else goes over HTTP from the
//! interface, as on the desktop.
#![cfg(target_os = "ios")]

use std::ffi::{c_char, CStr, CString, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use serde_json::json;
use shard::app::server::{self, Server};

static FRONTEND: include_dir::Dir<'static> = include_dir::include_dir!("$CARGO_MANIFEST_DIR/../../frontend/dist");

static RUNNING: Mutex<Option<(tokio::runtime::Runtime, Server)>> = Mutex::new(None);

fn running() -> MutexGuard<'static, Option<(tokio::runtime::Runtime, Server)>> {
    RUNNING.lock().unwrap_or_else(|e| e.into_inner())
}

fn answer(s: String) -> *mut c_char {
    CString::new(s).map(CString::into_raw).unwrap_or(std::ptr::null_mut())
}

extern "C" {
    /// ios/Shrinker.swift; the answer is `strdup`ed.
    fn shard_shrinker(what: *const c_char, argument: *const c_char) -> *mut c_char;
    fn free(p: *mut std::ffi::c_void);
}

fn shrinker(what: &str, argument: &str) -> String {
    let (Ok(what), Ok(argument)) = (CString::new(what), CString::new(argument)) else { return String::new() };
    // SAFETY: both strings outlive the call, and the answer is ours to free
    unsafe {
        let answer = shard_shrinker(what.as_ptr(), argument.as_ptr());
        if answer.is_null() {
            return String::new();
        }
        let text = CStr::from_ptr(answer).to_string_lossy().into_owned();
        free(answer.cast());
        text
    }
}

/// Start SharD with its data in `dir` (or find it running); the page to open.
///
/// # Safety
/// `dir` is a C string.
#[no_mangle]
pub unsafe extern "C" fn shard_start(dir: *const c_char) -> *mut c_char {
    let dir = Path::new(OsStr::from_bytes(unsafe { CStr::from_ptr(dir) }.to_bytes()));
    let mut now = running();
    let (_, s) = now.get_or_insert_with(|| {
        shard::media::shrink::phone::set(shrinker);
        shard::util::set_log_file(&dir.join("logs").join("shard.log"));
        let rt = server::runtime();
        let s = server::start(&rt, dir, server::DEFAULT_PORT, &FRONTEND, true);
        (rt, s)
    });
    answer(format!("{}/?t={}", s.base, s.token))
}

/// The app is in front again after iOS may have put it to sleep.
#[no_mangle]
pub extern "C" fn shard_wake() {
    if let Some((rt, s)) = running().as_mut() {
        s.listen_again(rt);
    }
}

/// `{"busy": transfers are running, "signed_in": bool}`
#[no_mangle]
pub extern "C" fn shard_status() -> *mut c_char {
    let signed_in = running().as_ref().is_some_and(|(_, s)| s.state.user().is_some());
    answer(json!({"busy": shard::power::is_busy(), "signed_in": signed_in}).to_string())
}

/// Give back a string from the functions above.
///
/// # Safety
/// `s` came from this library, and isn't used again.
#[no_mangle]
pub unsafe extern "C" fn shard_free(s: *mut c_char) {
    if !s.is_null() {
        drop(unsafe { CString::from_raw(s) });
    }
}
