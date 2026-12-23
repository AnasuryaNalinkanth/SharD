//! The tray's side of the window process on Windows: named events tell the
//! window to come to the front, close, or pass on a music command.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use serde_json::json;

use super::winapi;

/// Starts the window process on Open, brings it to the front when it is
/// already open, and closes it on Quit. `on_closed` runs when the person
/// closes the window.
pub struct WindowHost {
    base: String,
    token: String,
    storage: PathBuf,
    front_name: String,
    close_name: String,
    front: Option<winapi::Event>,
    close: Option<winapi::Event>,
    /// tray music controls for the page: play/pause, next, previous
    media_names: Vec<String>,
    media: Vec<Option<winapi::Event>>,
    child: Mutex<Option<Child>>,
    closing: std::sync::atomic::AtomicBool,
    on_closed: Box<dyn Fn() + Send + Sync>,
}

impl WindowHost {
    pub fn new(base: &str, token: &str, storage: PathBuf, on_closed: Box<dyn Fn() + Send + Sync>) -> Arc<WindowHost> {
        let tag = format!("{}-{:x}", std::process::id(), crate::util::random_bytes::<4>().iter().fold(0u32, |a, b| (a << 8) | *b as u32));
        let front_name = format!("Local\\SharD-window-front-{tag}");
        let close_name = format!("Local\\SharD-window-close-{tag}");
        let media_names: Vec<String> = ["toggle", "next", "prev"].iter().map(|c| format!(r"Local\SharD-window-media-{c}-{tag}")).collect();
        Arc::new(WindowHost {
            media: media_names.iter().map(|n| winapi::Event::create(n, false)).collect(),
            media_names,
            base: base.into(),
            token: token.into(),
            storage,
            front: winapi::Event::create(&front_name, false),
            close: winapi::Event::create(&close_name, true),
            front_name,
            close_name,
            child: Mutex::new(None),
            closing: Default::default(),
            on_closed,
        })
    }

    pub fn open(self: &Arc<Self>) {
        if self.closing.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let mut c = self.child.lock().unwrap();
        if let Some(ch) = c.as_mut() {
            if ch.try_wait().ok().flatten().is_none() {
                unsafe {
                    windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(ch.id());
                }
                if let Some(f) = &self.front {
                    f.set();
                }
                return;
            }
        }
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("SharD.exe"));
        let mut child = match Command::new(exe).arg("--window").stdin(Stdio::piped()).spawn() {
            Ok(ch) => ch,
            Err(e) => {
                crate::log_warn!("Could not open the window: {e}");
                return;
            }
        };
        let cfg = json!({"base": self.base, "token": self.token, "parent": std::process::id(), "storage": self.storage.to_string_lossy(),
                         "front_event": self.front_name, "close_event": self.close_name, "media_events": self.media_names});
        if let Some(mut stdin) = child.stdin.take() {
            let _ = writeln!(stdin, "{cfg}");
        }
        let pid = child.id();
        *c = Some(child);
        drop(c);
        crate::power::set_background(false);
        let me = self.clone();
        std::thread::spawn(move || {
            let proc_ = winapi::open_process(pid);
            if let Some(p) = proc_ {
                p.wait();
            }
            let mut c = me.child.lock().unwrap();
            if c.as_ref().map(|x| x.id()) != Some(pid) || me.closing.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            if let Some(mut ch) = c.take() {
                let _ = ch.wait();
            }
            drop(c);
            (me.on_closed)();
        });
    }

    /// Tell the page's music player: "toggle", "next" or "prev".
    pub fn media(&self, cmd: &str) {
        let i = match cmd {
            "toggle" => 0,
            "next" => 1,
            _ => 2,
        };
        if let Some(Some(e)) = self.media.get(i) {
            e.set();
        }
    }

    pub fn close(&self) {
        self.closing.store(true, std::sync::atomic::Ordering::SeqCst);
        let child = self.child.lock().unwrap().take();
        let Some(mut ch) = child else { return };
        if ch.try_wait().ok().flatten().is_some() {
            return;
        }
        if let Some(e) = &self.close {
            e.set();
        }
        for _ in 0..50 {
            if ch.try_wait().ok().flatten().is_some() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let _ = ch.kill();
    }
}
