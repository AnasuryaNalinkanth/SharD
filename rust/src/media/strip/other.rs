//! Matroska and WebM, AVI, and Windows Media (WMV): changed in place.

use std::fs::File;
use std::io::{self, Read, Seek};

use super::{be, blank, le, read_at, Outcome};

// --- Matroska and WebM -----------------------------------------------------------

pub const EBML: [u8; 4] = [0x1a, 0x45, 0xdf, 0xa3];
const SEGMENT: u64 = 0x1853_8067;
const SEEK_HEAD: u64 = 0x114d_9b74;
const SEEK: u64 = 0x4dbb;
const SEEK_ID: u64 = 0x53ab;
const INFO: u64 = 0x1549_a966;
const TAGS: u64 = 0x1254_c367;
const CLUSTER: u64 = 0x1f43_b675;
const CRC: u64 = 0xbf;
const DATE: u64 = 0x4461;
/// Title and the names of this, the previous and the next file.
const NAMES: [u64; 4] = [0x7ba9, 0x7384, 0x3c_83ab, 0x3e_83bb];
/// The apps that made the file. Players want these two to be there.
const APPS: [u64; 2] = [0x4d80, 0x5741];

struct El {
    id: u64,
    pos: u64,
    body: u64,
    /// None: open-ended (live recordings) or cut short
    end: Option<u64>,
}

fn element<F: Read + Seek>(f: &mut F, pos: u64, end: u64) -> io::Result<Option<El>> {
    let h = read_at(f, pos, end.saturating_sub(pos).min(12) as usize)?;
    let Some(n) = h.first().map(|b| b.leading_zeros() as usize + 1).filter(|n| *n <= 4) else { return Ok(None) };
    let Some(m) = h.get(n).map(|b| b.leading_zeros() as usize + 1).filter(|m| *m <= 8) else { return Ok(None) };
    let Some(size) = h.get(n..n + m) else { return Ok(None) };
    let all = (1u64 << (7 * m)) - 1;
    let size = be(size) & all;
    let body = pos + (n + m) as u64;
    if size == all {
        return Ok(Some(El { id: be(&h[..n]), pos, body, end: None }));
    }
    // one that runs past the end was cut short: what is there can still be read
    Ok(Some(El { id: be(&h[..n]), pos, body, end: (size <= end.saturating_sub(body)).then(|| body + size) }))
}

fn children<F: Read + Seek>(f: &mut F, el: &El) -> io::Result<Vec<El>> {
    let mut out = Vec::new();
    let mut pos = el.body;
    let end = el.end.unwrap_or(el.body);
    while let Some(e) = element(f, pos, end)? {
        let Some(next) = e.end else { break };
        pos = next;
        out.push(e);
    }
    Ok(out)
}

/// Turn an element into unused space ("Void") of the same size.
fn void(f: &mut File, e: &El) -> io::Result<bool> {
    let Some(end) = e.end else { return Ok(false) };
    let len = end - e.pos;
    let head = if len - 2 <= 126 {
        vec![0xec, 0x80 | (len - 2) as u8]
    } else {
        let mut h = vec![0xec];
        h.extend((1u64 << 56 | (len - 9)).to_be_bytes());
        h
    };
    blank(f, e.pos, len, &head)
}

/// `each` gets the parts of the file one after the other.
fn segment<F: Read + Seek>(f: &mut F, len: u64, mut each: impl FnMut(&mut F, &El) -> io::Result<()>) -> io::Result<bool> {
    let mut pos = 0;
    let mut found = false;
    while pos < len {
        let Some(e) = element(f, pos, len)? else { break };
        if e.id == SEGMENT {
            found = true;
            pos = e.body;
            continue;
        }
        // a live recording's cluster: go through what is in it
        pos = e.end.unwrap_or(e.body);
        if e.end.is_none() && e.id != CLUSTER {
            break;
        }
        each(f, &e)?;
    }
    Ok(found)
}

pub fn mkv(f: &mut File, len: u64) -> io::Result<Outcome> {
    let mut changed = false;
    let found = segment(f, len, |f, e| {
        match e.id {
            TAGS => changed |= void(f, e)?,
            INFO => {
                let mut touched = false;
                let list = children(f, e)?;
                for c in &list {
                    if c.id == DATE || NAMES.contains(&c.id) {
                        touched |= void(f, c)?;
                    } else if APPS.contains(&c.id) {
                        touched |= blank(f, c.body, c.end.unwrap_or(c.body) - c.body, &[])?;
                    }
                }
                changed |= touched;
                drop_checksum(f, &list, touched)?;
            }
            SEEK_HEAD => {
                let mut touched = false;
                let list = children(f, e)?;
                for c in list.iter().filter(|c| c.id == SEEK) {
                    let to = children(f, c)?.into_iter().find(|x| x.id == SEEK_ID);
                    if let Some(El { body, end: Some(end), .. }) = to {
                        if end - body == 4 && be(&read_at(f, body, 4)?) == TAGS {
                            touched |= void(f, c)?;
                        }
                    }
                }
                changed |= touched;
                drop_checksum(f, &list, touched)?;
            }
            _ => {}
        }
        Ok(())
    })?;
    Ok(if !found { Outcome::Kept } else if changed { Outcome::Removed } else { Outcome::Clean })
}

fn drop_checksum(f: &mut File, list: &[El], touched: bool) -> io::Result<()> {
    if let (true, Some(c)) = (touched, list.iter().find(|c| c.id == CRC)) {
        void(f, c)?;
    }
    Ok(())
}

pub fn mkv_taken_at(f: &mut File, len: u64) -> Option<f64> {
    let mut date = None;
    segment(f, len, |f, e| {
        if e.id == INFO {
            for c in children(f, e)? {
                if c.id == DATE && c.end == Some(c.body + 8) {
                    // nanoseconds since 2001
                    date = Some(be(&read_at(f, c.body, 8)?) as i64 as f64 / 1e9 + 978_307_200.0);
                }
            }
        }
        Ok(())
    })
    .ok()?;
    date
}

// --- AVI -------------------------------------------------------------------------

pub fn avi(f: &mut File, len: u64) -> io::Result<Outcome> {
    let mut changed = false;
    riff(f, 0, len, 0, &mut changed)?;
    Ok(if changed { Outcome::Removed } else { Outcome::Clean })
}

fn riff(f: &mut File, mut pos: u64, end: u64, depth: u32, changed: &mut bool) -> io::Result<()> {
    while end.saturating_sub(pos) >= 8 {
        let h = read_at(f, pos, 8)?;
        let size = le(&h[4..8]);
        let stop = (pos + 8 + size).min(end); // the last one is often cut short
        let list = if stop - pos >= 12 && (&h[..4] == b"RIFF" || &h[..4] == b"LIST") { read_at(f, pos + 8, 4)? } else { vec![] };
        match (&h[..4], list.as_slice()) {
            (_, b"AVI " | b"hdrl" | b"strl") if depth < 4 => riff(f, pos + 12, stop, depth + 1, changed)?,
            (_, b"AVI " | b"AVIX" | b"hdrl" | b"strl" | b"movi" | b"odml") => {}
            // any other list (INFO, exif, the camera maker's), recording dates, XMP
            (b"LIST", [_, ..]) | (b"IDIT" | b"ISMP" | b"_PMX", _) => junk(f, pos, stop, changed)?,
            // normally for the decoder, but some cameras put EXIF here
            (b"strd", _) if stop - pos >= 12 && read_at(f, pos + 8, 4)? == b"AVIF" => junk(f, pos, stop, changed)?,
            _ => {}
        }
        pos = pos + 8 + size + (size & 1);
    }
    Ok(())
}

fn junk(f: &mut File, pos: u64, stop: u64, changed: &mut bool) -> io::Result<()> {
    *changed |= blank(f, pos, 4, b"JUNK")?;
    *changed |= blank(f, pos + 8, stop - pos - 8, &[])?;
    Ok(())
}

// --- Windows Media ---------------------------------------------------------------

/// A GUID as it is stored, from its written form.
const fn guid(a: u32, b: u16, c: u16, d: [u8; 8]) -> [u8; 16] {
    let (a, b, c) = (a.to_le_bytes(), b.to_le_bytes(), c.to_le_bytes());
    [a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]]
}

pub const ASF: [u8; 16] = guid(0x75b22630, 0x668e, 0x11cf, [0xa6, 0xd9, 0x00, 0xaa, 0x00, 0x62, 0xce, 0x6c]);
const PADDING: [u8; 16] = guid(0x1806d474, 0xcadf, 0x4509, [0xa4, 0xba, 0x9a, 0xab, 0xcb, 0x96, 0xaa, 0xe8]);
const FILE_PROPERTIES: [u8; 16] = guid(0x8cabdca1, 0xa947, 0x11cf, [0x8e, 0xe4, 0x00, 0xc0, 0x0c, 0x20, 0x53, 0x65]);
const HEADER_EXTENSION: [u8; 16] = guid(0x5fbf03b5, 0xa92e, 0x11cf, [0x8e, 0xe3, 0x00, 0xc0, 0x0c, 0x20, 0x53, 0x65]);
/// Content description, extended description, branding, metadata library.
const DESCRIPTIONS: [[u8; 16]; 4] = [
    guid(0x75b22633, 0x668e, 0x11cf, [0xa6, 0xd9, 0x00, 0xaa, 0x00, 0x62, 0xce, 0x6c]),
    guid(0xd2d0a440, 0xe307, 0x11d2, [0x97, 0xf0, 0x00, 0xa0, 0xc9, 0x5e, 0xa8, 0x50]),
    guid(0x2211b3fa, 0xbd23, 0x11d2, [0xb4, 0xb7, 0x00, 0xa0, 0xc9, 0x55, 0xfc, 0x6e]),
    guid(0x44231c94, 0x9498, 0x49d1, [0xa1, 0x41, 0x1d, 0x13, 0x4e, 0x45, 0x70, 0x54]),
];

pub fn asf(f: &mut File, len: u64) -> io::Result<Outcome> {
    let end = le(&read_at(f, 16, 8)?);
    if end > len {
        return Ok(Outcome::Kept);
    }
    let changed = objects(f, 30, end, true)?;
    Ok(if changed { Outcome::Removed } else { Outcome::Clean })
}

fn objects(f: &mut File, mut pos: u64, end: u64, outer: bool) -> io::Result<bool> {
    let mut changed = false;
    while end.saturating_sub(pos) >= 24 {
        let h = read_at(f, pos, 24)?;
        let (id, size) = h.split_at(16);
        let size = le(size);
        if size < 24 || size > end - pos {
            break;
        }
        if DESCRIPTIONS.iter().any(|d| id == d) {
            changed |= blank(f, pos, 16, &PADDING)?;
            changed |= blank(f, pos + 24, size - 24, &[])?;
        } else if id == FILE_PROPERTIES && size >= 56 {
            changed |= blank(f, pos + 48, 8, &[])?; // creation date
        } else if id == HEADER_EXTENSION && outer && size >= 46 {
            changed |= objects(f, pos + 46, pos + size, false)?;
        }
        pos += size;
    }
    Ok(changed)
}
