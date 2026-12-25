//! The local app: sign-in, who is signed in, and the HTTP API the window uses.

pub mod api;
pub mod oauth;
pub mod server;
pub mod state;

use std::path::Path;

/// Hand a file to the computer's default app for its type (videos, music, pictures).
pub fn shell_open(path: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let verb: Vec<u16> = "open".encode_utf16().chain(Some(0)).collect();
        unsafe {
            windows_sys::Win32::UI::Shell::ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                wide.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
            );
        }
    }
    #[cfg(target_os = "macos")]
    {
        let path = path.to_path_buf();
        std::thread::spawn(move || {
            if let Err(e) = std::process::Command::new("/usr/bin/open").arg(&path).status() {
                crate::log_warn!("Could not open {}: {e}", path.display());
            }
        });
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = path;
    }
}
