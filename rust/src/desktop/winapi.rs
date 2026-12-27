//! Windows helpers: named events (single instance, window signals),
//! "Start with Windows" (HKCU Run key), process waits. Names and registry
//! values match the Python build, so either build sees the other.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::Threading::*;
const SYNCHRONIZE: u32 = 0x0010_0000;

pub fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

pub const AUTOSTART_LABEL: &str = "Start with Windows";
pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const RUN_NAME: &str = "SharD";
pub const APPROVED_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

pub fn show_event_name() -> String {
    let mut name = "Local\\SharD-show-window".to_string();
    if let Ok(d) = std::env::var("SHARD_DATA_DIR") {
        if !d.is_empty() {
            // another data folder is another SharD (tests, a second profile)
            name.push('-');
            name.push_str(&crate::util::sha256_hex(d.to_lowercase().replace('/', "\\").as_bytes())[..16]);
        }
    }
    name
}

pub struct Event(pub HANDLE);
unsafe impl Send for Event {}
unsafe impl Sync for Event {}

impl Drop for Event {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

impl Event {
    pub fn create(name: &str, manual_reset: bool) -> Option<Event> {
        let n = wide(name);
        let h = unsafe { CreateEventW(std::ptr::null(), manual_reset as i32, 0, n.as_ptr()) };
        (!h.is_null()).then_some(Event(h))
    }

    pub fn open(name: &str) -> Option<Event> {
        let n = wide(name);
        let h = unsafe { OpenEventW(SYNCHRONIZE | EVENT_MODIFY_STATE, 0, n.as_ptr()) };
        (!h.is_null()).then_some(Event(h))
    }

    pub fn set(&self) {
        unsafe {
            SetEvent(self.0);
        }
    }

    pub fn wait(&self) -> bool {
        unsafe { WaitForSingleObject(self.0, INFINITE) == WAIT_OBJECT_0 }
    }
}

/// Held by every SharD process (app and window) for as long as it runs, so
/// the setup wizard and uninstaller can tell SharD is open and wait for it
/// (Inno Setup's CheckForMutexes). Setup only checks the default profile.
pub const RUNNING_MUTEX: &str = "Local\\SharD-running";

pub fn hold_running_mutex() -> Option<Event> {
    if std::env::var_os("SHARD_DATA_DIR").is_some() {
        return None; // tests and second profiles don't block setup
    }
    let n = wide(RUNNING_MUTEX);
    let h = unsafe { CreateMutexW(std::ptr::null(), 0, n.as_ptr()) };
    (!h.is_null()).then_some(Event(h))
}

/// If SharD is already running, ask it to show its window and return true.
pub fn show_running_copy() -> bool {
    let Some(e) = Event::open(&show_event_name()) else { return false };
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(u32::MAX); // ASFW_ANY
    }
    e.set();
    true
}

/// Wait on several handles; the index of the one that fired.
pub fn wait_any(handles: &[HANDLE]) -> Option<usize> {
    let r = unsafe { WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, INFINITE) };
    let i = r.wrapping_sub(WAIT_OBJECT_0) as usize;
    (i < handles.len()).then_some(i)
}

pub fn open_process(pid: u32) -> Option<Event> {
    let h = unsafe { OpenProcess(SYNCHRONIZE, 0, pid) };
    (!h.is_null()).then_some(Event(h))
}

// --- clipboard ---------------------------------------------------------------------

pub fn window_id(window: &tao::window::Window) -> isize {
    use tao::platform::windows::WindowExtWindows;
    window.hwnd()
}

/// What Explorer puts on the clipboard for copied files: a DROPFILES header
/// (where the list starts, no drop point, wide characters), then each path
/// ended by a zero, and one more zero.
fn dropfiles(paths: &[std::path::PathBuf]) -> Vec<u16> {
    const HEADER_BYTES: u16 = 20;
    let mut data = vec![HEADER_BYTES, 0, 0, 0, 0, 0, 0, 0, 1, 0];
    for p in paths {
        data.extend(p.as_os_str().encode_wide().chain(Some(0)));
    }
    data.push(0);
    data
}

/// Copy the files themselves, so that pasting attaches them.
pub fn copy_files(paths: &[std::path::PathBuf], window: isize) -> Result<(), String> {
    use windows_sys::Win32::Foundation::GlobalFree;
    use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
    use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    const CF_HDROP: u32 = 15;
    let data = dropfiles(paths);
    // another program can hold the clipboard for a moment
    let open = (0..20).any(|i| {
        if i > 0 {
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        unsafe { OpenClipboard(window as _) != 0 }
    });
    if !open {
        return Err("Another program is using the clipboard. Try again.".into());
    }
    // the clipboard owns the memory once SetClipboardData takes it
    let ok = unsafe {
        let mem = GlobalAlloc(GMEM_MOVEABLE, std::mem::size_of_val(data.as_slice()));
        let at = if mem.is_null() { std::ptr::null_mut() } else { GlobalLock(mem) };
        let ok = !at.is_null() && {
            std::ptr::copy_nonoverlapping(data.as_ptr(), at.cast(), data.len());
            GlobalUnlock(mem);
            EmptyClipboard() != 0 && !SetClipboardData(CF_HDROP, mem).is_null()
        };
        if !ok && !mem.is_null() {
            GlobalFree(mem);
        }
        CloseClipboard();
        ok
    };
    if ok {
        Ok(())
    } else {
        Err("Windows didn't take the file onto the clipboard. Try again.".into())
    }
}

// --- registry ----------------------------------------------------------------------

fn reg_read(key: &str, name: &str) -> Option<Vec<u8>> {
    let (k, n) = (wide(key), wide(name));
    let mut h: HKEY = std::ptr::null_mut();
    unsafe {
        if RegOpenKeyExW(HKEY_CURRENT_USER, k.as_ptr(), 0, KEY_READ, &mut h) != 0 {
            return None;
        }
        let mut size = 0u32;
        let mut ty = 0u32;
        let ok = RegQueryValueExW(h, n.as_ptr(), std::ptr::null(), &mut ty, std::ptr::null_mut(), &mut size) == 0;
        let mut buf = vec![0u8; size as usize];
        let ok = ok && RegQueryValueExW(h, n.as_ptr(), std::ptr::null(), &mut ty, buf.as_mut_ptr(), &mut size) == 0;
        RegCloseKey(h);
        ok.then_some(buf)
    }
}

fn reg_write(key: &str, name: &str, ty: u32, data: &[u8]) -> bool {
    let (k, n) = (wide(key), wide(name));
    let mut h: HKEY = std::ptr::null_mut();
    unsafe {
        if RegCreateKeyExW(HKEY_CURRENT_USER, k.as_ptr(), 0, std::ptr::null(), 0, KEY_WRITE, std::ptr::null(), &mut h, std::ptr::null_mut()) != 0 {
            return false;
        }
        let ok = RegSetValueExW(h, n.as_ptr(), 0, ty, data.as_ptr(), data.len() as u32) == 0;
        RegCloseKey(h);
        ok
    }
}

fn reg_delete(key: &str, name: &str) {
    let (k, n) = (wide(key), wide(name));
    let mut h: HKEY = std::ptr::null_mut();
    unsafe {
        if RegOpenKeyExW(HKEY_CURRENT_USER, k.as_ptr(), 0, KEY_WRITE, &mut h) == 0 {
            RegDeleteValueW(h, n.as_ptr());
            RegCloseKey(h);
        }
    }
}

/// The command Windows runs at sign-in, or None when not running as SharD.exe.
pub fn autostart_command() -> Option<String> {
    crate::updates::running_exe().map(|e| format!("\"{}\" --tray", e.display()))
}

pub fn get_autostart() -> Option<bool> {
    let cmd = autostart_command()?;
    let Some(raw) = reg_read(RUN_KEY, RUN_NAME) else { return Some(false) };
    let words: Vec<u16> = raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
    let value = String::from_utf16_lossy(&words);
    // Task Manager keeps the Run value but marks it off here: odd first byte = disabled
    let disabled = reg_read(APPROVED_KEY, RUN_NAME).is_some_and(|v| v.first().is_some_and(|b| b & 1 == 1));
    Some(value.trim().eq_ignore_ascii_case(&cmd) && !disabled)
}

pub fn set_autostart(on: bool) -> Option<bool> {
    let cmd = autostart_command()?;
    if on {
        let data: Vec<u8> = wide(&cmd).iter().flat_map(|c| c.to_le_bytes()).collect();
        reg_write(RUN_KEY, RUN_NAME, REG_SZ, &data);
        let mut approved = vec![0u8; 12];
        approved[0] = 2; // also clear a "Disabled" set earlier in Task Manager
        reg_write(APPROVED_KEY, RUN_NAME, REG_BINARY, &approved);
    } else {
        reg_delete(RUN_KEY, RUN_NAME);
        reg_delete(APPROVED_KEY, RUN_NAME);
    }
    get_autostart()
}

/// Start with Windows is on by default: turned on the first time the .exe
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

/// The Run value may still point at the Python build's exe path after an
/// update (same path, so nothing to do); refresh it if the exe moved.
pub fn refresh_autostart() {
    if get_autostart() == Some(false) {
        if let Some(raw) = reg_read(RUN_KEY, RUN_NAME) {
            let words: Vec<u16> = raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
            if String::from_utf16_lossy(&words).to_lowercase().contains("shard") && !reg_read(APPROVED_KEY, RUN_NAME).is_some_and(|v| v.first().is_some_and(|b| b & 1 == 1)) {
                set_autostart(true);
            }
        }
    }
}

/// Windows 11 rounds window corners; the retro frames are square.
pub fn frame_changed(window: &tao::window::Window, native: bool) {
    let square = !native;
    use tao::platform::windows::WindowExtWindows;
    use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE};
    window.set_undecorated_shadow(square);
    let pref: i32 = if square { 1 } else { 0 }; // DWMWCP_DONOTROUND : DWMWCP_DEFAULT
    unsafe {
        DwmSetWindowAttribute(window.hwnd() as _, DWMWA_WINDOW_CORNER_PREFERENCE as u32, &pref as *const i32 as _, 4);
    }
}
