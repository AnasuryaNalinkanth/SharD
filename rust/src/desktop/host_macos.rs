//! The menu bar app's side of the window process on macOS. The window reads
//! its settings and then commands ("front", "close", "media 0") from stdin,
//! one per line; end of input means SharD is gone. On stdout it says "front"
//! when its window is showing and should get the keyboard, and "quit" when the
//! person chose Quit SharD (Cmd+Q or the Dock).

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;

struct Open {
    child: Child,
    stdin: ChildStdin,
}

impl Open {
    fn send(&mut self, line: &str) -> bool {
        writeln!(self.stdin, "{line}").and_then(|_| self.stdin.flush()).is_ok()
    }

    fn running(&mut self) -> bool {
        self.child.try_wait().ok().flatten().is_none()
    }
}

/// Starts the window process on Open, brings it to the front when it is
/// already open, and closes it on Quit. `on_closed` runs when the person
/// closes the window, `on_quit` when they quit SharD from it.
pub struct WindowHost {
    base: String,
    token: String,
    storage: PathBuf,
    window: Mutex<Option<Open>>,
    closing: AtomicBool,
    on_closed: Box<dyn Fn() + Send + Sync>,
    on_quit: Box<dyn Fn() + Send + Sync>,
}

impl WindowHost {
    pub fn new(base: &str, token: &str, storage: PathBuf, on_closed: Box<dyn Fn() + Send + Sync>, on_quit: Box<dyn Fn() + Send + Sync>) -> Arc<WindowHost> {
        Arc::new(WindowHost { base: base.into(), token: token.into(), storage, window: Mutex::new(None), closing: AtomicBool::new(false), on_closed, on_quit })
    }

    pub fn open(self: &Arc<Self>) {
        if self.closing.load(Ordering::SeqCst) {
            return;
        }
        let mut w = self.window.lock().unwrap();
        if let Some(o) = w.as_mut() {
            if o.running() && o.send("front") {
                return;
            }
        }
        // a child starts with its parent's priority, so leave background mode first
        crate::power::set_background(false);
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("SharD"));
        let started = Command::new(exe).arg("--window").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn();
        let mut child = match started {
            Ok(c) => c,
            Err(e) => {
                crate::log_warn!("Could not open the window: {e}");
                return;
            }
        };
        let pid = child.id();
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else { return };
        let mut open = Open { child, stdin };
        let cfg = json!({"base": self.base, "token": self.token, "storage": self.storage.to_string_lossy()});
        open.send(&cfg.to_string());
        *w = Some(open);
        drop(w);
        let me = self.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                match line.as_deref() {
                    Ok("quit") => (me.on_quit)(),
                    Ok("front") => super::macos::hand_over_focus(pid),
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
            // end of its output: the window process is exiting
            let mut w = me.window.lock().unwrap();
            if me.closing.load(Ordering::SeqCst) || w.as_ref().map(|o| o.child.id()) != Some(pid) {
                return;
            }
            if let Some(mut o) = w.take() {
                drop(o.stdin);
                let _ = o.child.wait();
            }
            drop(w);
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
        if let Some(o) = self.window.lock().unwrap().as_mut() {
            o.send(&format!("media {i}"));
        }
    }

    pub fn close(&self) {
        self.closing.store(true, Ordering::SeqCst);
        let Some(mut o) = self.window.lock().unwrap().take() else { return };
        o.send("close");
        for _ in 0..50 {
            if !o.running() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = o.child.kill();
        let _ = o.child.wait();
    }
}
