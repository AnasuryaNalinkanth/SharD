//! macOS helpers: single instance (a lock file, and a socket that asks the
//! running copy to show its window), "Open at login" (a LaunchAgent in
//! ~/Library/LaunchAgents), the menus every Mac app needs, and the window
//! frame for the themes that draw their own.

use std::fs::File;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Also the app's bundle identifier (installer/macos/Info.plist).
pub const BUNDLE_ID: &str = "io.github.anasuryanalinkanth.shard";
pub const AUTOSTART_LABEL: &str = "Open at login";

// --- single instance ---------------------------------------------------------------

/// Held for as long as SharD runs; the lock goes away with the process.
pub struct Instance {
    _lock: Option<File>,
    socket: Option<UnixListener>,
}

/// In the per-user temporary folder (private to this user), because a socket
/// path has to be short and the data folder's can be long.
fn socket_path(data_dir: &Path) -> PathBuf {
    let tag = crate::util::sha256_hex(data_dir.to_string_lossy().as_bytes());
    std::env::temp_dir().join(format!("shard-{}.sock", &tag[..16]))
}

/// Become the one running SharD for this data folder. None when another copy
/// already is; it has then been asked to show its window (if `show`).
pub fn claim(data_dir: &Path, show: bool) -> Option<Instance> {
    let _ = std::fs::create_dir_all(data_dir);
    let sock = socket_path(data_dir);
    let lock = File::options().create(true).truncate(false).write(true).open(data_dir.join("running.lock"));
    let lock = match lock {
        Ok(f) => match f.try_lock() {
            Ok(()) => Some(f),
            Err(std::fs::TryLockError::WouldBlock) => {
                for _ in 0..30 {
                    // the other copy may still be starting
                    if !show || UnixStream::connect(&sock).is_ok() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                return None;
            }
            Err(std::fs::TryLockError::Error(e)) => {
                crate::log_warn!("Can't lock the data folder: {e}");
                None
            }
        },
        Err(e) => {
            crate::log_warn!("Can't open the lock file: {e}");
            None
        }
    };
    let _ = std::fs::remove_file(&sock); // left by a copy that didn't exit cleanly
    let socket = UnixListener::bind(&sock).map_err(|e| crate::log_warn!("No single-instance socket: {e}")).ok();
    Some(Instance { _lock: lock, socket })
}

impl Instance {
    /// Call `f` each time SharD is opened again while it is running.
    pub fn on_show(&mut self, f: impl Fn() + Send + 'static) {
        if let Some(s) = self.socket.take() {
            std::thread::spawn(move || {
                while s.accept().is_ok() {
                    f();
                }
            });
        }
    }
}

// --- where the app runs from -------------------------------------------------------

/// Opened straight from the disk image, or from the read-only copy macOS runs
/// when a downloaded app was never moved: it can't update or open at login.
pub fn needs_moving() -> bool {
    std::env::current_exe().is_ok_and(|e| crate::updates::bundle_of(&e).is_some() && crate::updates::temporary_place(&e))
}

pub fn ask_to_move() {
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Info)
        .set_title("Move SharD to your Applications folder")
        .set_description("Drag SharD into Applications, then open it from there. SharD can't update itself or open at login from where it is now.")
        .set_buttons(rfd::MessageButtons::Ok)
        .show();
}

/// Keep macOS from putting the menu bar app to sleep ("App Nap") while folder
/// sync and transfers run without a window. The Mac itself can still sleep.
pub fn no_app_nap() {
    use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};
    let activity = NSProcessInfo::processInfo()
        .beginActivityWithOptions_reason(NSActivityOptions::UserInitiatedAllowingIdleSystemSleep, &NSString::from_str("Folder sync and transfers"));
    std::mem::forget(activity); // for as long as SharD runs
}

// --- open at login -----------------------------------------------------------------

fn agent_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty())?;
    Some(PathBuf::from(home).join("Library/LaunchAgents").join(format!("{BUNDLE_ID}.plist")))
}

fn xml(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// What launchd reads at login. AbandonProcessGroup lets the updater's helper
/// outlive SharD while it restarts into a new version.
pub fn agent_plist(exe: &Path) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{BUNDLE_ID}</string>
	<key>ProgramArguments</key>
	<array>
		<string>{}</string>
		<string>--tray</string>
	</array>
	<key>RunAtLoad</key>
	<true/>
	<key>ProcessType</key>
	<string>Interactive</string>
	<key>LimitLoadToSessionType</key>
	<string>Aqua</string>
	<key>AbandonProcessGroup</key>
	<true/>
	<key>AssociatedBundleIdentifiers</key>
	<string>{BUNDLE_ID}</string>
</dict>
</plist>
"#,
        xml(&exe.to_string_lossy())
    )
}

/// The LaunchAgent for this copy, or None when it isn't running from an
/// installed SharD.app (cargo run, the disk image).
pub fn autostart_command() -> Option<String> {
    crate::updates::running_exe()?;
    std::env::current_exe().ok().map(|e| agent_plist(&e))
}

pub fn get_autostart() -> Option<bool> {
    let want = autostart_command()?;
    Some(std::fs::read_to_string(agent_path()?).is_ok_and(|have| have == want))
}

pub fn set_autostart(on: bool) -> Option<bool> {
    let plist = autostart_command()?;
    let path = agent_path()?;
    let done = if on {
        // clear a "launchctl disable"; ignored when there was none
        let _ = std::process::Command::new("/bin/launchctl").args(["enable", &format!("gui/{}/{BUNDLE_ID}", unsafe { libc::getuid() })]).status();
        crate::util::atomic_write(&path, plist.as_bytes(), true).map_err(|e| e.to_string())
    } else {
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        }
    };
    if let Err(e) = done {
        crate::log_warn!("Could not change Open at login: {e}");
    }
    get_autostart()
}

/// On by default, like on Windows: turned on the first time the installed app
/// runs, then never again, so turning it off sticks.
pub fn autostart_first_run(data_dir: &Path) {
    if autostart_command().is_none() || std::env::var_os("SHARD_DATA_DIR").is_some() {
        return;
    }
    let marker = data_dir.join("autostart-default-applied");
    if marker.exists() {
        return;
    }
    set_autostart(true);
    let _ = std::fs::create_dir_all(data_dir);
    let _ = std::fs::write(marker, "1");
}

/// The agent may point at where SharD.app used to be; follow it if it moved.
pub fn refresh_autostart() {
    if std::env::var_os("SHARD_DATA_DIR").is_none() && get_autostart() == Some(false) && agent_path().is_some_and(|p| p.is_file()) {
        set_autostart(true);
    }
}

/// Put the window process in front. macOS only lets the app someone just used
/// (the menu bar app they clicked or opened) hand that on, so the window can't
/// do it alone: it opened behind other apps the second time.
pub fn hand_over_focus(pid: u32) {
    use objc2::{sel, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSApplicationActivationOptions as Options, NSRunningApplication};
    use objc2_foundation::NSObjectProtocol;
    dispatch2::DispatchQueue::main().exec_async(move || {
        let (Some(mtm), Ok(pid)) = (MainThreadMarker::new(), i32::try_from(pid)) else { return };
        let Some(window) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) else { return };
        #[allow(deprecated)] // its replacement asks nicely, and only on macOS 14 and up
        NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
        if window.respondsToSelector(sel!(activateFromApplication:options:)) {
            window.activateFromApplication_options(&NSRunningApplication::currentApplication(), Options::ActivateAllWindows);
        } else {
            window.activateWithOptions(Options::ActivateAllWindows);
        }
    });
}

// --- window ------------------------------------------------------------------------

/// Only Windows needs the window for its clipboard.
pub fn window_id(_: &tao::window::Window) -> isize {
    0
}

/// Copy the files themselves, so that pasting attaches them. Paths are
/// arguments of the script, never part of it.
pub fn copy_files(paths: &[PathBuf], _: isize) -> Result<(), String> {
    const SCRIPT: &str = r#"ObjC.import("AppKit")
function run(paths) {
  const board = $.NSPasteboard.generalPasteboard
  board.clearContents
  if (!board.writeObjects($(paths.map((p) => $.NSURL.fileURLWithPath(p))))) throw new Error("refused")
}"#;
    let done = std::process::Command::new("/usr/bin/osascript").args(["-l", "JavaScript", "-e", SCRIPT]).args(paths).output();
    match done {
        Ok(o) if o.status.success() => Ok(()),
        Ok(o) => {
            crate::log_warn!("Copying a file to the clipboard failed: {}", String::from_utf8_lossy(&o.stderr).trim());
            Err("macOS didn't take the file onto the clipboard. Try again.".into())
        }
        Err(e) => Err(e.to_string()),
    }
}

/// tao's frameless window can't be minimised; put that back.
pub fn frame_changed(window: &tao::window::Window, native: bool) {
    use objc2_app_kit::{NSWindow, NSWindowStyleMask};
    use tao::platform::macos::WindowExtMacOS;
    if native || window.fullscreen().is_some() {
        return;
    }
    // SAFETY: tao owns this NSWindow for as long as `window` lives, and this
    // runs on the event loop's (main) thread
    let Some(ns) = (unsafe { window.ns_window().cast::<NSWindow>().as_ref() }) else { return };
    ns.setStyleMask(ns.styleMask() | NSWindowStyleMask::Miniaturizable);
}

pub const MENU_CLOSE: &str = "window-close";
pub const MENU_MINIMIZE: &str = "window-minimize";

/// The menu bar at the top of the screen. Copy, paste and undo only work in a
/// Mac window when an Edit menu offers them.
pub fn app_menu() -> tray_icon::menu::Menu {
    use tray_icon::menu::accelerator::{Accelerator, Code, Modifiers};
    use tray_icon::menu::{AboutMetadata, Menu, MenuItem, PredefinedMenuItem as P, Submenu};
    let cmd = |c| Some(Accelerator::new(Modifiers::META, c));
    let about = AboutMetadata { name: Some("SharD".into()), version: Some(crate::VERSION.into()), ..Default::default() };
    let app = Submenu::new("SharD", true);
    let _ = app.append_items(&[
        &P::about(Some("About SharD"), Some(about)),
        &P::separator(),
        &P::hide(Some("Hide SharD")),
        &P::hide_others(None),
        &P::show_all(None),
        &P::separator(),
        &P::quit(Some("Quit SharD")),
    ]);
    let edit = Submenu::new("Edit", true);
    let _ = edit.append_items(&[&P::undo(None), &P::redo(None), &P::separator(), &P::cut(None), &P::copy(None), &P::paste(None), &P::select_all(None)]);
    let window = Submenu::new("Window", true);
    let _ = window.append_items(&[
        &MenuItem::with_id(MENU_MINIMIZE, "Minimize", true, cmd(Code::KeyM)),
        &MenuItem::with_id(MENU_CLOSE, "Close Window", true, cmd(Code::KeyW)),
        &P::separator(),
        &P::fullscreen(None),
    ]);
    let menu = Menu::new();
    let _ = menu.append_items(&[&app, &edit, &window]);
    menu.init_for_nsapp();
    window.set_as_windows_menu_for_nsapp();
    menu
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_copy_per_data_folder() {
        let d = tempfile::tempdir().unwrap();
        let mut first = claim(d.path(), true).expect("nothing else is running");
        let (tx, rx) = std::sync::mpsc::channel();
        first.on_show(move || tx.send(()).unwrap());
        assert!(claim(d.path(), true).is_none());
        rx.recv_timeout(Duration::from_secs(5)).expect("the first copy was asked to show itself");
        assert!(claim(d.path(), false).is_none());
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err(), "a second start at login stays quiet");
        let other = tempfile::tempdir().unwrap();
        assert!(claim(other.path(), true).is_some(), "another data folder is another SharD");
    }

    #[test]
    fn login_agent_is_a_valid_plist() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.plist");
        std::fs::write(&p, agent_plist(Path::new("/Applications/A & B/SharD.app/Contents/MacOS/SharD"))).unwrap();
        let out = std::process::Command::new("/usr/bin/plutil").args(["-extract", "ProgramArguments.0", "raw", "-o", "-"]).arg(&p).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "/Applications/A & B/SharD.app/Contents/MacOS/SharD");
    }
}
