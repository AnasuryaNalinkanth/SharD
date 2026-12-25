//! TIFF structure: TIFF pictures, most raw photos (DNG, CR2, NEF, ARW…) and
//! the EXIF block inside other formats. Entries are taken out of the tables
//! and their values blanked; everything else stays where it is.

/// EXIF block that says nothing (big-endian, an empty table).
pub const EMPTY: [u8; 14] = [b'M', b'M', 0, 42, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0];

const EXIF: u16 = 0x8769;
const GPS: u16 = 0x8825;
const INTEROP: u16 = 0xa005;
const SUB_IFDS: u16 = 330;
/// Panasonic's preview: a JPEG with EXIF of its own.
const PREVIEW: u16 = 0x002e;
const DNG_VERSION: u16 = 50706;

/// Description, camera, software, dates, people, XMP, IPTC, Photoshop, EXIF, GPS.
const DROP: [u16; 27] = [
    269, 270, 271, 272, 285, 305, 306, 315, 316, 700, 33432, 33723, 34377, EXIF, GPS, INTEROP, 36867, 36868, 40091, 40092, 40093, 40094, 40095,
    42016, 42032, 42033, 37510,
];
/// A raw photo is developed with its camera model, exposure and the maker's
/// own block, so only what points to a person, place, time or serial number goes.
const DROP_RAW: [u16; 33] = [
    269, 306, 315, 316, 700, 33432, 33723, 34377, GPS, 36867, 36868, 36880, 36881, 36882, 37510, 37520, 37521, 37522, 40091, 40092, 40093, 40094,
    40095, 42016, 42032, 42033, 42037, 50735, 50827, 50971, 50966, 50967, 29459,
];

pub fn is(h: &[u8]) -> bool {
    h.starts_with(b"II\x2a\0") || h.starts_with(b"MM\0\x2a") || odd_raw(h)
}

/// Panasonic and Olympus raw photos: TIFF with their own version number.
fn odd_raw(h: &[u8]) -> bool {
    h.starts_with(b"IIU\0") || h.starts_with(b"IIRO") || h.starts_with(b"IIRS") || h.starts_with(b"MMOR")
}

struct Tiff<'a> {
    b: &'a mut [u8],
    big: bool,
    changed: bool,
    seen: Vec<usize>,
}

struct Entry {
    at: usize,
    tag: u16,
    /// where a value too long for the table is, and its size
    out: Option<(usize, usize)>,
}

impl Tiff<'_> {
    fn num(&self, at: usize, n: usize) -> Option<usize> {
        let s = self.b.get(at..at.checked_add(n)?)?;
        Some(if self.big { super::be(s) } else { super::le(s) } as usize)
    }

    fn entries(&self, ifd: usize) -> Option<Vec<Entry>> {
        let n = self.num(ifd, 2)?;
        self.b.get(ifd..ifd.checked_add(2 + n * 12)?)?;
        (0..n)
            .map(|i| {
                let at = ifd + 2 + i * 12;
                let each = match self.num(at + 2, 2)? {
                    3 | 8 => 2,
                    4 | 9 | 11 | 13 => 4,
                    5 | 10 | 12 => 8,
                    _ => 1,
                };
                let len = each * self.num(at + 4, 4)?;
                let out = if len > 4 { Some((self.num(at + 8, 4)?, len)) } else { None };
                Some(Entry { at, tag: self.num(at, 2)? as u16, out })
            })
            .collect()
    }

    fn blank(&mut self, at: usize, len: usize) {
        // the 8 bytes every TIFF starts with are never a value
        if let Some(s) = at.checked_add(len).and_then(|end| self.b.get_mut(at.max(8)..end)) {
            self.changed |= s.iter().any(|x| *x != 0);
            s.fill(0);
        }
    }

    /// Blank a whole table with its values and the tables it points to.
    fn wipe_table(&mut self, ifd: usize) {
        if self.seen.contains(&ifd) {
            return;
        }
        self.seen.push(ifd);
        let Some(entries) = self.entries(ifd) else { return };
        let n = entries.len();
        for e in entries {
            self.wipe_value(&e);
        }
        self.blank(ifd, 2 + n * 12 + 4);
    }

    fn wipe_value(&mut self, e: &Entry) {
        if [EXIF, GPS, INTEROP].contains(&e.tag) {
            if let Some(sub) = self.num(e.at + 8, 4) {
                self.wipe_table(sub);
            }
        } else if let Some((at, len)) = e.out {
            self.blank(at, len);
        }
    }

    fn preview(&mut self, e: &Entry) {
        let Some(old) = e.out.and_then(|(at, len)| self.b.get_mut(at.max(8)..at.checked_add(len)?)) else { return };
        if let Some(mut new) = super::image::jpeg(old).filter(|n| n.len() <= old.len()) {
            new.resize(old.len(), 0);
            if new != old {
                old.copy_from_slice(&new);
                self.changed = true;
            }
        }
    }

    /// Clean a table and what follows it. None if it isn't readable.
    fn table(&mut self, first: usize, drop: &[u16]) -> Option<()> {
        let mut ifd = first;
        while ifd != 0 && !self.seen.contains(&ifd) && self.seen.len() < 4096 {
            self.seen.push(ifd);
            let entries = self.entries(ifd)?;
            let table_end = ifd + 2 + entries.len() * 12;
            let next = self.num(table_end, 4).unwrap_or(0);
            let mut subs = Vec::new();
            let mut kept = Vec::new();
            for e in &entries {
                if drop.contains(&e.tag) {
                    self.wipe_value(e);
                    continue;
                }
                match e.tag {
                    EXIF => subs.push(self.num(e.at + 8, 4)?),
                    SUB_IFDS => {
                        let (at, len) = e.out.unwrap_or((e.at + 8, 4));
                        subs.extend((0..len / 4).take(64).filter_map(|i| self.num(at + i * 4, 4)));
                    }
                    PREVIEW => self.preview(e),
                    _ => {}
                }
                kept.extend_from_slice(&self.b[e.at..e.at + 12]);
            }
            let n = kept.len() / 12;
            if n < entries.len() {
                self.changed = true;
                let count = if self.big { (n as u16).to_be_bytes() } else { (n as u16).to_le_bytes() };
                self.b[ifd..ifd + 2].copy_from_slice(&count);
                self.b[ifd + 2..ifd + 2 + kept.len()].copy_from_slice(&kept);
                let end = (table_end + 4).min(self.b.len());
                self.b[ifd + 2 + kept.len()..end].fill(0);
                let next = if self.big { (next as u32).to_be_bytes() } else { (next as u32).to_le_bytes() };
                self.b[ifd + 2 + kept.len()..ifd + 6 + kept.len()].copy_from_slice(&next);
            }
            for s in subs {
                self.table(s, drop); // an unreadable side table is left alone
            }
            ifd = next;
        }
        Some(())
    }
}

/// Clean a TIFF file or block: (anything removed, it is a raw photo).
pub fn clean(b: &mut [u8], raw: bool) -> Option<(bool, bool)> {
    let raw = raw || odd_raw(b);
    let big = b.first() == Some(&b'M');
    let mut t = Tiff { b, big, changed: false, seen: vec![] };
    let first = t.num(4, 4)?;
    let raw = raw || t.entries(first)?.iter().any(|e| e.tag == DNG_VERSION);
    t.table(first, if raw { &DROP_RAW } else { &DROP })?;
    Some((t.changed, raw))
}

/// Which way up the picture goes (1 to 8) according to an EXIF block.
pub fn orientation(exif: &[u8]) -> Option<u8> {
    let mut b = exif.to_vec();
    if !is(&b) {
        return None;
    }
    let big = b[0] == b'M';
    let t = Tiff { b: &mut b, big, changed: false, seen: vec![] };
    let e = t.entries(t.num(4, 4)?)?.into_iter().find(|e| e.tag == 0x0112)?;
    t.num(e.at + 8, 2).filter(|o| (1..=8).contains(o)).map(|o| o as u8)
}

/// EXIF block with only the orientation, or None when it's upright anyway.
pub fn only_orientation(exif: Option<&[u8]>) -> Option<Vec<u8>> {
    let o = orientation(exif?).filter(|o| *o != 1)?;
    let mut b = EMPTY[..8].to_vec();
    b.extend([0, 1, 0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, o, 0, 0, 0, 0, 0, 0]);
    Some(b)
}
