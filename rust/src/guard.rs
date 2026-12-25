//! Care with files made by other people (share links, QuickSharDs) when they
//! leave SharD for this computer: the installed antivirus looks at them, and
//! they are marked as coming from the internet so the system shows its own
//! warnings. SharD only warns; the person decides.
//!
//! Nothing here runs, or is loaded, until such a file is downloaded.

use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Nothing found, or nothing here that could look.
    Fine,
    /// The antivirus calls it malware.
    Flagged,
}

pub type Scanner = fn(&Path, &str) -> Verdict;

/// Files above this are not handed to the antivirus (it would hold the
/// download up for long); they are still marked.
pub const SCAN_LIMIT: u64 = 256 * 1024 * 1024;

/// Ask the antivirus registered with Windows (Defender or another) about a file.
#[cfg(windows)]
pub fn scan(path: &Path, name: &str) -> Verdict {
    match amsi::scan(path, name) {
        Ok(v) => v,
        // ERROR_VIRUS_INFECTED, ERROR_VIRUS_DELETED: it already stepped in
        Err(e) if removed_by_antivirus(&e) => Verdict::Flagged,
        Err(e) => {
            crate::log_info!("The antivirus could not check a download: {e}");
            Verdict::Fine
        }
    }
}

/// macOS (XProtect) has no way to ask; it checks marked files when they open.
#[cfg(not(windows))]
pub fn scan(_: &Path, _: &str) -> Verdict {
    Verdict::Fine
}

/// The antivirus took the file away, or refuses to let it be read.
pub fn removed_by_antivirus(e: &std::io::Error) -> bool {
    cfg!(windows) && matches!(e.raw_os_error(), Some(225 | 226))
}

/// Mark a file as coming from the internet, as browsers do. Best effort: some
/// drives (FAT, network) can't hold the mark.
pub fn mark(path: &Path) {
    if let Err(e) = set_mark(path) {
        crate::log_info!("Could not mark a download as coming from the internet: {e}");
    }
}

#[cfg(windows)]
fn set_mark(path: &Path) -> std::io::Result<()> {
    let mut stream = path.as_os_str().to_owned();
    stream.push(":Zone.Identifier");
    std::fs::write(stream, "[ZoneTransfer]\r\nZoneId=3\r\n")
}

#[cfg(target_os = "macos")]
fn set_mark(path: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let file = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    let value = format!("0081;{:x};SharD;", crate::util::now() as u64);
    // SAFETY: both names are NUL-terminated and `value` outlives the call
    let r = unsafe { libc::setxattr(file.as_ptr(), c"com.apple.quarantine".as_ptr(), value.as_ptr().cast(), value.len(), 0, 0) };
    if r == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn set_mark(_: &Path) -> std::io::Result<()> {
    Ok(())
}

/// The Antimalware Scan Interface. amsi.dll is loaded for one scan and let go,
/// so it costs nothing at startup or while idle.
#[cfg(windows)]
mod amsi {
    use super::{Verdict, SCAN_LIMIT};
    use std::ffi::c_void;
    use std::io::{Error, Result};
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;
    use windows_sys::Win32::Foundation::{CloseHandle, FreeLibrary, HMODULE};
    use windows_sys::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
    use windows_sys::Win32::System::Memory::{CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_READ, PAGE_READONLY};

    type Initialize = unsafe extern "system" fn(*const u16, *mut *mut c_void) -> i32;
    type Uninitialize = unsafe extern "system" fn(*mut c_void);
    type ScanBuffer = unsafe extern "system" fn(*mut c_void, *const c_void, u32, *const u16, *mut c_void, *mut i32) -> i32;

    /// AMSI_RESULT_DETECTED: this and above is malware.
    const DETECTED: i32 = 32768;

    struct OnDrop<F: FnMut()>(F);
    impl<F: FnMut()> Drop for OnDrop<F> {
        fn drop(&mut self) {
            (self.0)()
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    fn hr(code: i32) -> Result<()> {
        if code < 0 {
            Err(Error::from_raw_os_error(code))
        } else {
            Ok(())
        }
    }

    unsafe fn proc(dll: HMODULE, name: &std::ffi::CStr) -> Result<unsafe extern "system" fn() -> isize> {
        GetProcAddress(dll, name.as_ptr().cast()).ok_or_else(Error::last_os_error)
    }

    pub fn scan(path: &Path, name: &str) -> Result<Verdict> {
        let file = std::fs::File::open(path)?;
        let len = file.metadata()?.len();
        if len == 0 || len > SCAN_LIMIT {
            return Ok(Verdict::Fine);
        }
        // SAFETY: each handle is checked before use and released once, in
        // reverse order; the mapping covers `len` bytes of a file only SharD
        // writes to, and the signatures are those in amsi.h.
        unsafe {
            let map = CreateFileMappingW(file.as_raw_handle(), std::ptr::null(), PAGE_READONLY, 0, 0, std::ptr::null());
            if map.is_null() {
                return Err(Error::last_os_error());
            }
            let _map = OnDrop(|| {
                CloseHandle(map);
            });
            let view = MapViewOfFile(map, FILE_MAP_READ, 0, 0, 0);
            if view.Value.is_null() {
                return Err(Error::last_os_error());
            }
            let _view = OnDrop(|| {
                UnmapViewOfFile(view);
            });
            let com = CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED as u32) >= 0;
            let _com = OnDrop(|| {
                if com {
                    CoUninitialize();
                }
            });
            let dll = LoadLibraryExW(wide("amsi.dll").as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
            if dll.is_null() {
                return Err(Error::last_os_error());
            }
            let _dll = OnDrop(|| {
                FreeLibrary(dll);
            });
            let initialize: Initialize = std::mem::transmute(proc(dll, c"AmsiInitialize")?);
            let uninitialize: Uninitialize = std::mem::transmute(proc(dll, c"AmsiUninitialize")?);
            let scan_buffer: ScanBuffer = std::mem::transmute(proc(dll, c"AmsiScanBuffer")?);
            let mut ctx = std::ptr::null_mut();
            hr(initialize(wide("SharD").as_ptr(), &mut ctx))?;
            let _ctx = OnDrop(|| uninitialize(ctx));
            let mut result = 0;
            hr(scan_buffer(ctx, view.Value, len as u32, wide(name).as_ptr(), std::ptr::null_mut(), &mut result))?;
            Ok(if result >= DETECTED { Verdict::Flagged } else { Verdict::Fine })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_harmless_file_passes_and_keeps_its_bytes_when_marked() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("notes.txt");
        std::fs::write(&p, "hello").unwrap();
        assert_eq!(scan(&p, "notes.txt"), Verdict::Fine);
        mark(&p);
        assert_eq!(std::fs::read(&p).unwrap(), b"hello");
        #[cfg(windows)]
        assert!(std::fs::read_to_string(format!("{}:Zone.Identifier", p.display())).unwrap().contains("ZoneId=3"));
        #[cfg(target_os = "macos")]
        {
            let out = std::process::Command::new("xattr").args(["-p", "com.apple.quarantine"]).arg(&p).output().unwrap();
            assert!(String::from_utf8_lossy(&out.stdout).starts_with("0081;"), "{out:?}");
        }
    }

    /// Needs a running antivirus, so it is run by name in the Windows build.
    /// The text is Microsoft's harmless AMSI test sample, kept in two halves
    /// so that no antivirus reacts to this file.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn the_antivirus_flags_its_test_sample() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("sample.txt");
        std::fs::write(&p, ["AMSI Test Sample: 7e72c3ce-861b-4339-", "8740-0ac1484c1386"].concat()).unwrap();
        assert_eq!(scan(&p, "sample.txt"), Verdict::Flagged);
    }
}
