//! Removes metadata (GPS position, camera, dates, author, edit history…)
//! from photos and videos before they are encrypted. Nothing is decoded or
//! re-encoded: picture and sound data stay byte for byte. What a file needs
//! to look right stays too: rotation, colour profile, animation timing.
//!
//! It works on SharD's own copy of the file, never on the person's. Small
//! picture formats are written again without the metadata (`image`, `tiff`);
//! big containers are changed in place, by blanking the metadata and marking
//! its space as unused, so no other offset in the file moves (`bmff` for
//! MP4/MOV/HEIC, `mkv`, `riff` and `asf` in `other`).
//!
//! Every step can run again on its own result (an upload cut short by a crash
//! starts over) and then changes nothing.

mod bmff;
mod image;
mod other;
mod tiff;

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

use crate::error::{Error, Result};

/// Formats that are rewritten are read into memory up to this size.
const MAX_IN_MEMORY: u64 = 1 << 30;
/// Raw photos the MIME table may not know.
const RAW_EXT: [&str; 14] = ["dng", "cr2", "cr3", "nef", "nrw", "arw", "sr2", "srf", "pef", "srw", "rw2", "orf", "raf", "3fr"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing to remove.
    Clean,
    Removed,
    /// Removed, except for details the file can't be opened without.
    Partly,
    /// A format SharD can't clean, or a damaged file. Unchanged.
    Kept,
}

impl Outcome {
    /// As kept in a transfer ("" is reserved for "not looked at yet").
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Clean => "clean",
            Outcome::Removed => "removed",
            Outcome::Partly => "partly",
            Outcome::Kept => "kept",
        }
    }
}

fn is_raw(name: &str) -> bool {
    Path::new(name).extension().is_some_and(|e| RAW_EXT.contains(&e.to_string_lossy().to_lowercase().as_str()))
}

/// Photos and videos. Music keeps its tags: the music library is built on them.
pub fn applies(name: &str) -> bool {
    let mime = crate::library::guess_mime(name);
    mime.starts_with("image/") || mime.starts_with("video/") || is_raw(name)
}

/// Remove the metadata from `path` (SharD's own copy) of a photo or video
/// called `name`. An error means the disk failed, not that the file is odd.
pub fn strip_file(path: &Path, name: &str) -> Result<Outcome> {
    let mut f = OpenOptions::new().read(true).write(true).open(path)?;
    let len = f.metadata()?.len();
    let mut head = Vec::new();
    Read::by_ref(&mut f).take(64).read_to_end(&mut head)?;
    let done = match sniff(&head) {
        Kind::Rewrite(clean) if len <= MAX_IN_MEMORY => {
            let old = read_all(&mut f)?;
            drop(f);
            match clean(&old) {
                None => Outcome::Kept,
                Some(new) if new == old => Outcome::Clean,
                Some(new) => {
                    crate::util::atomic_write(path, &new, true)?;
                    Outcome::Removed
                }
            }
        }
        Kind::Tiff if len <= MAX_IN_MEMORY => {
            let mut b = read_all(&mut f)?;
            match tiff::clean(&mut b, is_raw(name)) {
                None => Outcome::Kept,
                Some((changed, raw)) => {
                    if changed {
                        f.seek(SeekFrom::Start(0))?;
                        f.write_all(&b)?;
                        f.sync_all()?;
                    }
                    // the maker's own block has to stay in a raw photo
                    if raw { Outcome::Partly } else if changed { Outcome::Removed } else { Outcome::Clean }
                }
            }
        }
        Kind::InPlace(clean) => {
            let r = clean(&mut f, len);
            f.sync_all()?;
            match r {
                Ok(o) => o,
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Outcome::Kept,
                Err(e) => return Err(Error::Io(e)),
            }
        }
        Kind::NothingInside => Outcome::Clean,
        Kind::Rewrite(_) | Kind::Tiff | Kind::Unknown => Outcome::Kept,
    };
    Ok(done)
}

/// When a video was recorded, from the file itself.
pub fn video_taken_at(path: &Path) -> Option<f64> {
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let mut head = Vec::new();
    Read::by_ref(&mut f).take(64).read_to_end(&mut head).ok()?;
    let t = if bmff::is(&head) {
        bmff::taken_at(&mut f, len)
    } else if head.starts_with(&other::EBML) {
        other::mkv_taken_at(&mut f, len)
    } else {
        None
    }?;
    // clocks that were never set say 1904, 1970 or 2001
    (t > 1_000_000_000.0 && t < 4_102_444_800.0).then_some(t)
}

type Rewrite = fn(&[u8]) -> Option<Vec<u8>>;
type InPlace = fn(&mut File, u64) -> io::Result<Outcome>;

enum Kind {
    Rewrite(Rewrite),
    Tiff,
    InPlace(InPlace),
    NothingInside,
    Unknown,
}

/// By content: names lie.
fn sniff(h: &[u8]) -> Kind {
    if h.starts_with(&[0xff, 0xd8, 0xff]) {
        Kind::Rewrite(image::jpeg)
    } else if h.starts_with(&image::PNG) {
        Kind::Rewrite(image::png)
    } else if h.starts_with(b"GIF87a") || h.starts_with(b"GIF89a") {
        Kind::Rewrite(image::gif)
    } else if h.starts_with(b"RIFF") && h.get(8..12) == Some(b"WEBP") {
        Kind::Rewrite(image::webp)
    } else if h.starts_with(b"RIFF") && h.get(8..12) == Some(b"AVI ") {
        Kind::InPlace(other::avi)
    } else if tiff::is(h) {
        Kind::Tiff
    } else if h.starts_with(&other::EBML) {
        Kind::InPlace(other::mkv)
    } else if h.starts_with(&other::ASF) {
        Kind::InPlace(other::asf)
    } else if bmff::is(h) {
        Kind::InPlace(bmff::clean)
    } else if h.is_empty() || h.starts_with(b"BM") || h.starts_with(&[0, 0, 1, 0]) || h.starts_with(&[0xff, 0x0a]) {
        Kind::NothingInside // BMP, icons, a bare JPEG XL picture
    } else if h[0] != b'<' && h.iter().all(|b| matches!(b, 9 | 10 | 13 | 0x20..=0x7e)) {
        Kind::NothingInside // plain text: ".ts" is also TypeScript
    } else {
        Kind::Unknown
    }
}

fn read_all(f: &mut File) -> Result<Vec<u8>> {
    let mut b = Vec::new();
    f.seek(SeekFrom::Start(0))?;
    f.read_to_end(&mut b)?;
    Ok(b)
}

// --- shared by the in-place cleaners ---------------------------------------------

pub(crate) trait Rw: Read + Write + Seek {}
impl<T: Read + Write + Seek> Rw for T {}

fn read_at<F: Read + Seek>(f: &mut F, pos: u64, n: usize) -> io::Result<Vec<u8>> {
    let mut b = vec![0; n];
    f.seek(SeekFrom::Start(pos))?;
    f.read_exact(&mut b)?;
    Ok(b)
}

/// Make `len` bytes at `pos` read `start` and then zeros. True if they
/// didn't already.
fn blank<F: Rw>(f: &mut F, pos: u64, len: u64, start: &[u8]) -> io::Result<bool> {
    const STEP: u64 = 64 * 1024;
    let mut changed = false;
    let mut at = 0;
    while at < len {
        let n = STEP.min(len - at) as usize;
        let mut want = vec![0; n];
        if at < start.len() as u64 {
            let s = &start[at as usize..];
            let k = s.len().min(n);
            want[..k].copy_from_slice(&s[..k]);
        }
        if read_at(f, pos + at, n)? != want {
            f.seek(SeekFrom::Start(pos + at))?;
            f.write_all(&want)?;
            changed = true;
        }
        at += n as u64;
    }
    Ok(changed)
}

fn be(b: &[u8]) -> u64 {
    b.iter().fold(0, |n, x| n << 8 | u64::from(*x))
}
fn le(b: &[u8]) -> u64 {
    b.iter().rev().fold(0, |n, x| n << 8 | u64::from(*x))
}
