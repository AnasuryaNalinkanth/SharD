//! Small helpers shared everywhere: randomness, time, hashing, JSON files.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::error::Result;

/// What messages call this computer.
pub const PC: &str = if cfg!(target_os = "macos") {
    "Mac"
} else if cfg!(any(target_os = "android", target_os = "ios")) {
    "phone"
} else {
    "PC"
};

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::getrandom(&mut b).expect("the OS random number generator failed");
    b
}

pub fn fill_random(buf: &mut [u8]) {
    getrandom::getrandom(buf).expect("the OS random number generator failed");
}

/// A new id like Python's `uuid.uuid4().hex`: 32 lowercase hex characters.
pub fn new_id() -> String {
    let mut b = random_bytes::<16>();
    b[6] = (b[6] & 0x0f) | 0x40; // version 4
    b[8] = (b[8] & 0x3f) | 0x80; // RFC 4122 variant
    hex::encode(b)
}

/// Unix time in seconds (float), like Python's `time.time()`.
pub fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

pub fn system_time_secs(t: SystemTime) -> f64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs_f64(),
        Err(e) => -e.duration().as_secs_f64(),
    }
}

pub fn secs_to_system_time(ts: f64) -> SystemTime {
    if ts >= 0.0 {
        UNIX_EPOCH + std::time::Duration::from_secs_f64(ts)
    } else {
        UNIX_EPOCH - std::time::Duration::from_secs_f64(-ts)
    }
}

/// Python's `datetime.fromtimestamp(ts, timezone.utc).isoformat()`:
/// `2026-11-27T10:00:00.123456+00:00` (microseconds only when non-zero).
pub fn iso_utc(ts: f64) -> String {
    let micros_total = (ts * 1_000_000.0).round() as i64;
    let secs = micros_total.div_euclid(1_000_000);
    let micros = micros_total.rem_euclid(1_000_000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let (hh, mm, ss) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    if micros != 0 {
        format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}.{micros:06}+00:00")
    } else {
        format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}+00:00")
    }
}

pub fn iso_opt(ts: Option<f64>) -> Value {
    match ts {
        Some(t) if t != 0.0 => Value::String(iso_utc(t)),
        _ => Value::Null,
    }
}

/// Howard Hinnant's days-to-civil algorithm.
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = m as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Parse what `iso_utc` (and Python's isoformat) writes back to a timestamp.
pub fn parse_iso(text: &str) -> Option<f64> {
    let t = text.trim();
    if t.len() < 10 {
        return None;
    }
    let y: i64 = t.get(0..4)?.parse().ok()?;
    let mo: u32 = t.get(5..7)?.parse().ok()?;
    let d: u32 = t.get(8..10)?.parse().ok()?;
    if t.as_bytes().get(4) != Some(&b'-') || t.as_bytes().get(7) != Some(&b'-') || !(1..=12).contains(&mo) || !(1..=31).contains(&d) {
        return None;
    }
    let mut secs = days_from_civil(y, mo, d) as f64 * 86_400.0;
    let rest = &t[10..];
    if rest.is_empty() {
        return Some(secs);
    }
    let rest = rest.strip_prefix('T').or_else(|| rest.strip_prefix(' '))?;
    let hh: f64 = rest.get(0..2)?.parse().ok()?;
    let mm: f64 = rest.get(3..5)?.parse().ok()?;
    let mut idx = 5;
    let mut ss = 0.0;
    if rest.as_bytes().get(5) == Some(&b':') {
        let end = rest[6..].find(|c: char| !(c.is_ascii_digit() || c == '.')).map(|i| i + 6).unwrap_or(rest.len());
        ss = rest[6..end].parse().ok()?;
        idx = end;
    }
    secs += hh * 3600.0 + mm * 60.0 + ss;
    let tz = &rest[idx..];
    if tz.is_empty() || tz == "Z" {
        return Some(secs);
    }
    let sign = match tz.as_bytes()[0] {
        b'+' => 1.0,
        b'-' => -1.0,
        _ => return None,
    };
    let oh: f64 = tz.get(1..3)?.parse().ok()?;
    let om: f64 = tz.get(4..6).and_then(|s| s.parse().ok()).unwrap_or(0.0);
    Some(secs - sign * (oh * 3600.0 + om * 60.0))
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

pub fn sha256_file(path: &Path) -> Result<String> {
    use std::io::Read;
    let mut f = fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}

pub fn is_hex(value: &str, len: usize) -> bool {
    value.len() == len && value.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

/// A 32-character lowercase hex id (files, folders, albums, shares).
pub fn is_id(value: &str) -> bool {
    is_hex(value, 32)
}

pub fn is_snowflake(value: &str) -> bool {
    !value.is_empty() && value.len() <= 20 && value.bytes().all(|c| c.is_ascii_digit())
}

pub fn b64(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}

pub fn unb64(text: &str) -> Result<Vec<u8>> {
    base64::engine::general_purpose::STANDARD
        .decode(text.trim())
        .map_err(|e| crate::error::Error::Invalid(format!("bad base64: {e}")))
}

/// URL-safe base64 without padding.
pub fn b64u(data: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(data)
}

pub fn unb64u(text: &str) -> Result<Vec<u8>> {
    let t = text.trim_end_matches('=');
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(t)
        .map_err(|e| crate::error::Error::Invalid(format!("bad base64: {e}")))
}

fn tmp_path(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(suffix);
    path.with_file_name(name)
}

/// Python's `path.with_suffix(".tmp")`: replaces the last extension.
pub fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let stem = path.file_stem().map(|s| s.to_os_string()).unwrap_or_default();
    let mut name = stem;
    name.push(suffix);
    path.with_file_name(name)
}

/// Write `data` next to `path` and swap it in (never a half-written file).
pub fn atomic_write(path: &Path, data: &[u8], fsync: bool) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = tmp_path(path, ".tmp");
    let res = (|| -> std::io::Result<()> {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(data)?;
        if fsync {
            f.sync_all()?;
        }
        drop(f);
        replace(&tmp, path)
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    Ok(res?)
}

/// `os.replace`: rename over an existing file. Retried briefly on Windows,
/// where a virus scanner or indexer may hold the target for a moment.
pub fn replace(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut last = None;
    for i in 0..20 {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && i < 19 => {
                last = Some(e);
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap())
}

pub fn write_json(path: &Path, value: &Value) -> Result<()> {
    atomic_write(path, serde_json::to_string(value)?.as_bytes(), false)
}

/// Like Python's `json.dumps(data, indent=n)`.
pub fn write_json_pretty(path: &Path, value: &Value, indent: usize) -> Result<()> {
    atomic_write(path, to_json_indent(value, indent).as_bytes(), false)
}

pub fn to_json_indent(value: &Value, indent: usize) -> String {
    let pad = vec![b' '; indent];
    let fmt = serde_json::ser::PrettyFormatter::with_indent(&pad);
    let mut out = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(&mut out, fmt);
    serde::Serialize::serialize(value, &mut ser).expect("JSON values always serialize");
    String::from_utf8(out).expect("JSON is UTF-8")
}

/// A JSON object from a file; `{}` when missing or unreadable (like `_read_json`).
pub fn read_json_object(path: &Path) -> serde_json::Map<String, Value> {
    match fs::read(path) {
        Ok(raw) => match serde_json::from_slice::<Value>(&raw) {
            Ok(Value::Object(m)) => m,
            _ => serde_json::Map::new(),
        },
        Err(_) => serde_json::Map::new(),
    }
}

pub fn read_json(path: &Path) -> Option<Value> {
    fs::read(path).ok().and_then(|raw| serde_json::from_slice(&raw).ok())
}

/// A number from JSON that may be an int, a float or null.
pub fn as_f64(v: Option<&Value>) -> Option<f64> {
    match v {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.parse().ok(),
        Some(Value::Bool(b)) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

pub fn as_str<'a>(v: Option<&'a Value>) -> &'a str {
    v.and_then(|v| v.as_str()).unwrap_or("")
}

/// Human sizes like the activity log: `1.5 MB`, `3 bytes`.
pub fn human_size(n: f64) -> String {
    let mut n = n.max(0.0);
    for unit in ["bytes", "KB", "MB", "GB"] {
        if n < 1000.0 || unit == "GB" {
            if unit == "bytes" {
                let i = n as i64;
                return format!("{i} byte{}", if i == 1 { "" } else { "s" });
            }
            let s = format!("{n:.1} {unit}");
            return s.replace(".0 ", " ");
        }
        n /= 1000.0;
    }
    format!("{n:.1} TB")
}

/// `'name'`, shortened past 80 characters (activity log text).
pub fn quoted(name: &str) -> String {
    let name = name.replace('\n', " ");
    let name = name.trim();
    if name.chars().count() > 80 {
        let short: String = name.chars().take(80).collect();
        format!("'{short}…'")
    } else {
        format!("'{name}'")
    }
}

/// A local-time `Dec 5`.
pub fn short_date(ts: f64) -> String {
    use chrono::{Datelike, Local, TimeZone};
    match Local.timestamp_opt(ts as i64, 0).single() {
        Some(d) => {
            const M: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
            format!("{} {}", M[d.month0() as usize], d.day())
        }
        None => String::new(),
    }
}

/// Python `str.casefold()` closely enough for search: lowercase after NFC.
pub fn fold(text: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    text.nfc().collect::<String>().to_lowercase().replace('ß', "ss")
}

/// Set a file's modification (and access) time.
pub fn set_mtime(path: &Path, ts: f64) -> std::io::Result<()> {
    let t = secs_to_system_time(ts);
    let f = fs::OpenOptions::new().write(true).open(path)?;
    f.set_times(fs::FileTimes::new().set_modified(t).set_accessed(t))
}

pub fn mtime_secs(path: &Path) -> std::io::Result<f64> {
    Ok(system_time_secs(fs::metadata(path)?.modified()?))
}

pub fn mtime_ns(meta: &fs::Metadata) -> i128 {
    match meta.modified() {
        Ok(t) => match t.duration_since(UNIX_EPOCH) {
            Ok(d) => d.as_nanos() as i128,
            Err(e) => -(e.duration().as_nanos() as i128),
        },
        Err(_) => 0,
    }
}

/// Bytes free on the drive holding `path`.
pub fn disk_free(path: &Path) -> (u64, u64) {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let (mut free, mut total, mut _all) = (0u64, 0u64, 0u64);
        unsafe {
            windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, &mut total, &mut _all);
        }
        (total, free)
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let unknown = (u64::MAX / 4, u64::MAX / 4);
        let Ok(c) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return unknown };
        let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
            return unknown;
        }
        // the field types differ between macOS and Linux
        #[allow(clippy::unnecessary_cast)]
        let (unit, blocks, avail) = (st.f_frsize as u64, st.f_blocks as u64, st.f_bavail as u64);
        (blocks.saturating_mul(unit), avail.saturating_mul(unit))
    }
}

// --- logging -------------------------------------------------------------------

static LOG: std::sync::Mutex<Option<fs::File>> = std::sync::Mutex::new(None);

pub fn set_log_file(path: &Path) {
    if let Some(p) = path.parent() {
        let _ = fs::create_dir_all(p);
    }
    if let Ok(f) = fs::OpenOptions::new().create(true).append(true).open(path) {
        *LOG.lock().unwrap() = Some(f);
    }
}

pub fn log_line(level: &str, msg: &str) {
    let line = format!("{} {level} {msg}\n", iso_utc(now()));
    let mut guard = LOG.lock().unwrap();
    match guard.as_mut() {
        Some(f) => {
            let _ = f.write_all(line.as_bytes());
        }
        None => {
            if level != "DEBUG" && std::env::var_os("SHARD_QUIET").is_none() {
                eprint!("{line}");
            }
        }
    }
}

#[macro_export]
macro_rules! log_warn {
    ($($t:tt)*) => { $crate::util::log_line("WARNING", &format!($($t)*)) };
}
#[macro_export]
macro_rules! log_info {
    ($($t:tt)*) => { $crate::util::log_line("INFO", &format!($($t)*)) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_round_trip() {
        assert_eq!(iso_utc(0.0), "1970-01-01T00:00:00+00:00");
        assert_eq!(iso_utc(1764240000.5), "2025-11-27T10:40:00.500000+00:00");
        let t = 1796000000.123456;
        assert!((parse_iso(&iso_utc(t)).unwrap() - t).abs() < 1e-5);
        assert_eq!(parse_iso("2026-11-27").unwrap(), days_from_civil(2026, 11, 27) as f64 * 86400.0);
        assert_eq!(parse_iso("2026-11-27T01:00:00+01:00").unwrap(), days_from_civil(2026, 11, 27) as f64 * 86400.0);
    }

    #[test]
    fn sizes() {
        assert_eq!(human_size(1.0), "1 byte");
        assert_eq!(human_size(999.0), "999 bytes");
        assert_eq!(human_size(1500.0), "1.5 KB");
        assert_eq!(human_size(2_000_000.0), "2 MB");
        assert_eq!(quoted("a\nb"), "'a b'");
    }

    #[test]
    fn ids() {
        let id = new_id();
        assert!(is_id(&id));
        assert_eq!(&id[12..13], "4");
    }
}

/// Run blocking file work without stalling other tasks on a multi-thread
/// runtime (`block_in_place`); runs inline elsewhere (tests, plain threads).
pub fn blocking<T>(f: impl FnOnce() -> T) -> T {
    match tokio::runtime::Handle::try_current() {
        Ok(h) if h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => tokio::task::block_in_place(f),
        _ => f(),
    }
}
