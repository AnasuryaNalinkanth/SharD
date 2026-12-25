//! Keeps a small secret (the bot token) out of plain files: locked to the
//! person's account by Windows (DPAPI), or in the login Keychain on a Mac.
//! This covers copies of the data folder, backups, other accounts and a
//! stolen disk. It can't stop malware that already runs as the person.
//!
//! `seal` returns the text to save instead of the secret, or None where
//! there is no such place or it didn't work; the caller then saves as before.

use std::sync::Mutex;

use crate::error::{Error, Result};

/// Whether this system has a place for secrets.
pub const AVAILABLE: bool = system::AVAILABLE;

/// The secret opened last. Settings are read often, and the Keychain is slow.
static OPENED: Mutex<Option<(String, String)>> = Mutex::new(None);

fn remember(sealed: &str, secret: &str) {
    *OPENED.lock().unwrap() = Some((sealed.into(), secret.into()));
}

/// Put a secret away, and prove it comes back before anyone relies on it.
pub fn seal(secret: &str) -> Option<String> {
    let done = system::seal(secret).and_then(|sealed| match system::open(&sealed) {
        Ok(back) if back == secret => Ok(sealed),
        _ => {
            system::forget(&sealed);
            Err(Error::Invalid("it did not come back the same".into()))
        }
    });
    match done {
        Ok(sealed) => {
            remember(&sealed, secret);
            Some(sealed)
        }
        Err(e) => {
            if system::AVAILABLE {
                crate::log_warn!("The bot token could not be protected by this computer: {e}");
            }
            None
        }
    }
}

pub fn open(sealed: &str) -> Result<String> {
    if let Some((s, secret)) = &*OPENED.lock().unwrap() {
        if s == sealed {
            return Ok(secret.clone());
        }
    }
    let secret = system::open(sealed)?;
    remember(sealed, &secret);
    Ok(secret)
}

/// The secret was replaced: nothing should be left of the old one.
pub fn forget(sealed: &str) {
    OPENED.lock().unwrap().take_if(|(s, _)| s == sealed);
    system::forget(sealed);
}

#[cfg(windows)]
mod system {
    use super::*;
    use crate::util;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB};

    pub const AVAILABLE: bool = true;
    const PREFIX: &str = "dpapi:";

    fn run(data: &[u8], protect: bool) -> Result<Vec<u8>> {
        let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        let (none, flags) = (std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN);
        // SAFETY: `input` is only read and outlives the call; on success `out`
        // holds cbData bytes that are copied, then freed once as documented.
        unsafe {
            let ok = if protect {
                CryptProtectData(&input, std::ptr::null(), none, std::ptr::null(), std::ptr::null(), flags, &mut out)
            } else {
                CryptUnprotectData(&input, std::ptr::null_mut(), none, std::ptr::null(), std::ptr::null(), flags, &mut out)
            };
            if ok == 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
            LocalFree(out.pbData.cast());
            Ok(bytes)
        }
    }

    pub fn seal(secret: &str) -> Result<String> {
        Ok(format!("{PREFIX}{}", util::b64(&run(secret.as_bytes(), true)?)))
    }

    pub fn open(sealed: &str) -> Result<String> {
        let data = sealed.strip_prefix(PREFIX).ok_or_else(|| Error::Invalid("not made by Windows".into()))?;
        String::from_utf8(run(&util::unb64(data)?, false)?).map_err(|_| Error::Invalid("not text".into()))
    }

    pub fn forget(_: &str) {} // the text itself was all there is
}

/// Through Apple's `security` tool, not the Keychain API: the Keychain ties an
/// item to the program that made it, and SharD has no Apple signature, so
/// macOS would ask for the person's password after every update.
#[cfg(target_os = "macos")]
mod system {
    use super::*;
    use crate::util;
    use std::io::{Read, Write};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    pub const AVAILABLE: bool = true;
    const PREFIX: &str = "keychain:";
    const SERVICE: &str = "SharD bot token";

    /// Long enough to type a password if the Keychain is locked.
    const PATIENCE: Duration = Duration::from_secs(30);

    fn security(args: &[&str], input: &str) -> Result<String> {
        let mut child = Command::new("/usr/bin/security").args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
        if let Some(mut pipe) = child.stdin.take() {
            pipe.write_all(input.as_bytes())?;
        }
        let end = Instant::now() + PATIENCE;
        let status = loop {
            if let Some(s) = child.try_wait()? {
                break s;
            }
            if Instant::now() > end {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Error::Invalid("the Keychain did not answer".into()));
            }
            std::thread::sleep(Duration::from_millis(3));
        };
        if !status.success() {
            return Err(Error::Invalid(format!("the Keychain refused ({status})")));
        }
        let mut out = String::new();
        child.stdout.take().unwrap().read_to_string(&mut out)?;
        Ok(out)
    }

    fn item(sealed: &str) -> Result<&str> {
        sealed.strip_prefix(PREFIX).filter(|id| util::is_id(id)).ok_or_else(|| Error::Invalid("not a Keychain item".into()))
    }

    pub fn seal(secret: &str) -> Result<String> {
        let id = util::new_id();
        // over stdin, because other programs can read a command line; base64
        // has no character that means something to the tool
        security(&["-i"], &format!("add-generic-password -a {id} -s \"{SERVICE}\" -w {}\n", util::b64u(secret.as_bytes())))?;
        Ok(format!("{PREFIX}{id}"))
    }

    pub fn open(sealed: &str) -> Result<String> {
        let text = security(&["find-generic-password", "-a", item(sealed)?, "-s", SERVICE, "-w"], "")?;
        String::from_utf8(util::unb64u(text.trim())?).map_err(|_| Error::Invalid("not text".into()))
    }

    pub fn forget(sealed: &str) {
        if let Ok(id) = item(sealed) {
            let _ = security(&["delete-generic-password", "-a", id, "-s", SERVICE], "");
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod system {
    use super::*;

    pub const AVAILABLE: bool = false;

    pub fn seal(_: &str) -> Result<String> {
        Err(Error::Invalid("nothing here to keep it in".into()))
    }

    pub fn open(_: &str) -> Result<String> {
        Err(Error::Invalid("made on another kind of computer".into()))
    }

    pub fn forget(_: &str) {}
}
