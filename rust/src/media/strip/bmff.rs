//! MP4, MOV, 3GP, HEIC, AVIF, JPEG XL and Canon CR3: files made of boxes.
//! Metadata boxes become `free` (unused space) of the same size.

use std::io::{self, Read, Seek};

use super::{be, blank, read_at, tiff, Outcome, Rw};

/// Boxes a player or viewer needs at the top of a file. Others (XMP, C2PA,
/// thumbnails, the maker's own) go.
const TOP: [&[u8; 4]; 19] = [
    b"ftyp", b"styp", b"sidx", b"ssix", b"moov", b"moof", b"mdat", b"mfra", b"emsg", b"pdin", b"wide", b"meta", b"idat", b"JXL ", b"jxlc", b"jxlp",
    b"jxli", b"jxll", b"jbrd",
];
const STILL: [&[u8; 4]; 8] = [b"mif1", b"msf1", b"heic", b"heix", b"heim", b"heis", b"avif", b"avis"];
/// "This video is 360°", needed to play it.
const SPHERICAL: [u8; 16] = [0xff, 0xcc, 0x82, 0x63, 0xf8, 0x55, 0x4a, 0x93, 0x88, 0x14, 0x58, 0x7a, 0x02, 0x52, 0x1f, 0xdd];
const CANON: [u8; 16] = [0x85, 0xc0, 0xb6, 0x87, 0x82, 0x0f, 0x11, 0xe0, 0x81, 0x11, 0xf4, 0xce, 0x46, 0x2b, 0x6a, 0x48];
const XMP: [u8; 16] = [0xbe, 0x7a, 0xcf, 0xcb, 0x97, 0xa9, 0x42, 0xe8, 0x9c, 0x71, 0x99, 0x94, 0x91, 0xe3, 0xaf, 0xac];
/// 1904-01-01 (where these files count from) to 1970-01-01
const EPOCH: f64 = 2_082_844_800.0;

pub fn is(h: &[u8]) -> bool {
    let Some(kind) = h.get(4..8) else { return false };
    [b"ftyp", b"JXL ", b"moov", b"mdat", b"wide", b"free", b"skip", b"pnot"].iter().any(|k| kind == *k)
}

#[derive(Clone, Copy, Debug)]
struct Bx {
    pos: u64,
    /// where the content starts
    body: u64,
    end: u64,
    kind: [u8; 4],
}

/// The box at `pos`; None at the end or when it isn't one that fits.
fn bx<F: Read + Seek>(f: &mut F, pos: u64, end: u64) -> io::Result<Option<Bx>> {
    if end.saturating_sub(pos) < 8 {
        return Ok(None);
    }
    let h = read_at(f, pos, 8)?;
    let kind = h[4..8].try_into().unwrap();
    let (head, size) = match be(&h[..4]) {
        0 => (8, end - pos),
        1 if end - pos >= 16 => (16, be(&read_at(f, pos + 8, 8)?)),
        n => (8, n),
    };
    Ok((size >= head && size <= end - pos).then(|| Bx { pos, body: pos + head, end: pos + size, kind }))
}

fn boxes<F: Read + Seek>(f: &mut F, mut pos: u64, end: u64) -> io::Result<Vec<Bx>> {
    let mut out = Vec::new();
    while let Some(b) = bx(f, pos, end)? {
        pos = b.end;
        out.push(b);
    }
    Ok(out)
}

fn find(list: &[Bx], kind: &[u8; 4]) -> Option<Bx> {
    list.iter().copied().find(|b| b.kind == *kind)
}

fn uuid<F: Read + Seek>(f: &mut F, b: &Bx) -> io::Result<Vec<u8>> {
    if b.end - b.body < 16 { Ok(vec![]) } else { read_at(f, b.body, 16) }
}

/// Turn a box into unused space.
fn free<F: Rw>(f: &mut F, b: &Bx) -> io::Result<bool> {
    let kind = blank(f, b.pos + 4, 4, b"free")?;
    Ok(blank(f, b.body, b.end - b.body, &[])? || kind)
}

/// Zero the creation and modification times of an mvhd, tkhd or mdhd box.
fn undate<F: Rw>(f: &mut F, b: &Bx) -> io::Result<bool> {
    let long = read_at(f, b.body, 1)?[0] == 1;
    blank(f, b.body + 4, (if long { 16 } else { 8 }).min((b.end - b.body).saturating_sub(4)), &[])
}

struct Job {
    /// where picture and sound data is
    data: Vec<Bx>,
    fragmented: bool,
    raw: bool,
    partly: bool,
}

pub fn clean<F: Rw>(f: &mut F, len: u64) -> io::Result<Outcome> {
    clean_file(f, len, true)
}

fn clean_file<F: Rw>(f: &mut F, len: u64, outer: bool) -> io::Result<Outcome> {
    let top = boxes(f, 0, len)?;
    let mut still = false;
    let mut raw = false;
    if let Some(t) = find(&top, b"ftyp") {
        let brands = read_at(f, t.body, (t.end - t.body).min(256) as usize)?;
        still = brands.chunks_exact(4).any(|c| STILL.iter().any(|s| c == *s));
        raw = brands.starts_with(b"crx ");
    }
    let known = |b: &Bx| match &b.kind {
        b"meta" => still,
        k => TOP.contains(&k),
    };
    if !top.iter().any(|b| [b"moov", b"moof", b"jxlc", b"jxlp"].contains(&&b.kind) || (still && &b.kind == b"meta")) {
        return Ok(Outcome::Kept);
    }
    let mut job = Job {
        data: top.iter().copied().filter(|b| &b.kind == b"mdat").collect(),
        fragmented: top.iter().any(|b| &b.kind == b"moof"),
        raw,
        partly: raw,
    };
    let mut changed = false;
    // what follows the last box: 360° cameras append positions and motion here
    let end = top.last().map_or(0, |b| b.end);
    if end < len {
        let rest = read_at(f, end, (len - end).min(8) as usize)?;
        // unless it is a box that was cut short
        if !rest.get(4..8).is_some_and(|k| TOP.iter().any(|t| k == *t)) {
            changed |= blank(f, end, len - end, if len - end >= 8 { b"\0\0\0\0free" } else { &[] })?;
        }
    }
    for b in &top {
        changed |= match &b.kind {
            b"moov" => moov(f, b, &mut job)?,
            b"meta" if still => items(f, b, &job)?,
            // a motion photo's clip: a whole file whose positions count from its own start
            b"mpvd" if outer => {
                let mut clip = Window { f: &mut *f, start: b.body, at: 0 };
                match clean_file(&mut clip, b.end - b.body, false)? {
                    Outcome::Kept => {
                        job.partly = true;
                        false
                    }
                    o => o != Outcome::Clean,
                }
            }
            b"uuid" if raw => uuid(f, b)? == XMP && blank(f, b.body + 16, b.end - b.body - 16, &[])?,
            _ if known(b) || raw => false,
            _ => free(f, b)?,
        };
    }
    Ok(if job.partly { Outcome::Partly } else if changed { Outcome::Removed } else { Outcome::Clean })
}

fn moov<F: Rw>(f: &mut F, m: &Bx, job: &mut Job) -> io::Result<bool> {
    let list = boxes(f, m.body, m.end)?;
    job.fragmented |= find(&list, b"mvex").is_some();
    let mut changed = false;
    for b in &list {
        changed |= match &b.kind {
            b"mvhd" => undate(f, b)?,
            b"trak" => track(f, b, job)?,
            b"uuid" if job.raw && uuid(f, b)? == CANON => canon(f, b)?,
            b"udta" | b"meta" | b"uuid" => free(f, b)?,
            _ => false,
        };
    }
    Ok(changed)
}

fn track<F: Rw>(f: &mut F, t: &Bx, job: &mut Job) -> io::Result<bool> {
    let list = boxes(f, t.body, t.end)?;
    let mdia = match find(&list, b"mdia") {
        Some(m) => boxes(f, m.body, m.end)?,
        None => vec![],
    };
    let hdlr = find(&mdia, b"hdlr").filter(|h| h.end - h.body >= 24);
    let kind = match &hdlr {
        Some(h) => read_at(f, h.body + 8, 4)?,
        None => vec![],
    };
    let stbl = match find(&mdia, b"minf") {
        Some(m) => {
            let minf = boxes(f, m.body, m.end)?;
            match find(&minf, b"stbl") {
                Some(s) => boxes(f, s.body, s.end)?,
                None => vec![],
            }
        }
        None => vec![],
    };
    let mut changed = false;
    // a track of positions, camera motion or faces recorded along the video
    if kind == b"meta" {
        if job.raw || job.fragmented {
            job.partly = true;
        } else {
            samples(f, &stbl, job)?;
            return Ok(free(f, t)? | changed);
        }
    }
    for b in &list {
        changed |= match &b.kind {
            b"tkhd" => undate(f, b)?,
            b"uuid" if uuid(f, b)? == SPHERICAL => false,
            b"udta" | b"meta" | b"uuid" if !job.raw => free(f, b)?,
            _ => false,
        };
    }
    for b in &mdia {
        changed |= match &b.kind {
            b"mdhd" => undate(f, b)?,
            b"udta" | b"meta" if !job.raw => free(f, b)?,
            _ => false,
        };
    }
    // names such as "GoPro AVC encoder"
    if let Some(h) = hdlr {
        changed |= blank(f, h.body + 24, h.end - h.body - 24, &[])?;
    }
    if let (b"vide", Some(d)) = (kind.as_slice(), find(&stbl, b"stsd")) {
        for e in boxes(f, d.body + 8, d.end)? {
            if e.end - e.pos >= 86 && !job.raw {
                changed |= blank(f, e.pos + 50, 32, &[])?;
            }
        }
    }
    Ok(changed)
}

/// Blank everything a track stored between the picture and sound data.
fn samples<F: Rw>(f: &mut F, stbl: &[Bx], job: &Job) -> io::Result<()> {
    let mut table = |kind: &[u8; 4]| -> io::Result<Vec<u8>> {
        match find(stbl, kind) {
            Some(b) if b.end - b.body < 1 << 28 => read_at(f, b.body, (b.end - b.body) as usize),
            _ => Ok(vec![]),
        }
    };
    let u32_at = |b: &[u8], i: usize| b.get(i..i + 4).map(be);
    let offsets: Vec<u64> = match table(b"stco")? {
        t if t.len() > 8 => t[8..].chunks_exact(4).map(be).collect(),
        _ => table(b"co64")?.get(8..).unwrap_or(&[]).chunks_exact(8).map(be).collect(),
    };
    let runs: Vec<(u64, u64)> = table(b"stsc")?.get(8..).unwrap_or(&[]).chunks_exact(12).map(|c| (be(&c[..4]), be(&c[4..8]))).collect();
    let sizes = table(b"stsz")?;
    let same = u32_at(&sizes, 4).unwrap_or(0);
    let count = u32_at(&sizes, 8).unwrap_or(0);
    let mut sample = 0u64;
    let mut run = 0;
    for (i, off) in offsets.iter().enumerate() {
        while runs.get(run + 1).is_some_and(|r| r.0 <= i as u64 + 1) {
            run += 1;
        }
        let n = runs.get(run).map_or(0, |r| r.1).min(count.saturating_sub(sample));
        let len: u64 = if same > 0 {
            same * n
        } else {
            (sample..sample + n).map_while(|s| u32_at(&sizes, 12 + s as usize * 4)).sum()
        };
        sample += n;
        // never outside the media data, whatever the table says
        if job.data.iter().any(|d| *off >= d.body && off.saturating_add(len) <= d.end) {
            blank(f, *off, len, &[])?;
        }
    }
    Ok(())
}

/// Canon CR3: the EXIF blocks inside the maker's box.
fn canon<F: Rw>(f: &mut F, b: &Bx) -> io::Result<bool> {
    let mut changed = false;
    for c in boxes(f, b.body + 16, b.end)? {
        let len = c.end - c.body;
        changed |= match &c.kind {
            b"CMT4" if len >= 14 => blank(f, c.body, len, &tiff::EMPTY)?, // GPS
            b"CMT1" | b"CMT2" if len < 1 << 24 => {
                let mut t = read_at(f, c.body, len as usize)?;
                match tiff::clean(&mut t, true) {
                    Some((true, _)) => blank(f, c.body, len, &t)?,
                    _ => false,
                }
            }
            _ => false,
        };
    }
    Ok(changed)
}

/// HEIC and AVIF: the picture's EXIF and XMP items. Rotation isn't in there
/// (it's a property of the picture), so nothing has to stay.
fn items<F: Rw>(f: &mut F, m: &Bx, job: &Job) -> io::Result<bool> {
    let list = boxes(f, m.body + 4, m.end)?;
    let (Some(iinf), Some(iloc)) = (find(&list, b"iinf"), find(&list, b"iloc")) else { return Ok(false) };
    let idat = find(&list, b"idat");
    let wide = read_at(f, iinf.body, 1)?[0] != 0;
    let mut drop: Vec<(u64, bool)> = Vec::new();
    for e in boxes(f, iinf.body + if wide { 8 } else { 6 }, iinf.end)? {
        let v = read_at(f, e.body, (e.end - e.body).min(16) as usize)?;
        let (id, kind) = match v.first() {
            Some(2) => (v.get(4..6), v.get(8..12)),
            Some(3) => (v.get(4..8), v.get(10..14)),
            _ => continue,
        };
        if let (Some(id), Some(kind)) = (id, kind) {
            if kind == b"Exif" || kind == b"mime" || kind == b"uri " {
                drop.push((be(id), kind == b"Exif"));
            }
        }
    }
    if drop.is_empty() || iloc.end - iloc.body > 1 << 26 {
        return Ok(false);
    }
    let t = read_at(f, iloc.body, (iloc.end - iloc.body) as usize)?;
    let mut spots = Vec::new();
    if locate(&t, |id, method, off, len| {
        if let Some((_, exif)) = drop.iter().find(|d| d.0 == id) {
            spots.push((*exif, method, off, len));
        }
    })
    .is_none()
    {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    let mut changed = false;
    // a reader finds an EXIF block that says nothing
    let empty = [&[0; 4][..], &tiff::EMPTY].concat();
    for (exif, method, off, len) in spots {
        let off = match (method, idat) {
            (0, _) => off,
            (1, Some(d)) => d.body.saturating_add(off),
            _ => continue,
        };
        let inside = |b: &Bx| off >= b.body && off.saturating_add(len) <= b.end;
        if job.data.iter().any(inside) || idat.as_ref().is_some_and(inside) {
            changed |= blank(f, off, len, if exif && len >= 18 { &empty } else { &[] })?;
        }
    }
    Ok(changed)
}

/// Walk an item location table: `found(item, method, offset, length)`.
fn locate(t: &[u8], mut found: impl FnMut(u64, u64, u64, u64)) -> Option<()> {
    let mut i = 0;
    let mut take = |n: usize| {
        let v = t.get(i..i + n).map(be);
        i += n;
        v
    };
    let version = take(1)?;
    take(3)?;
    let s = take(2)? as usize;
    let (off_n, len_n, base_n, index_n) = (s >> 12, s >> 8 & 15, s >> 4 & 15, if version > 0 { s & 15 } else { 0 });
    let id_n = if version < 2 { 2 } else { 4 };
    for _ in 0..take(id_n)? {
        let id = take(id_n)?;
        let method = if version > 0 { take(2)? & 15 } else { 0 };
        take(2)?;
        let base = take(base_n)?;
        for _ in 0..take(2)? {
            take(index_n)?;
            let off = take(off_n)?;
            let len = take(len_n)?;
            found(id, method, base.saturating_add(off), len);
        }
    }
    Some(())
}

pub fn taken_at<F: Read + Seek>(f: &mut F, len: u64) -> Option<f64> {
    let top = boxes(f, 0, len).ok()?;
    let m = find(&top, b"moov")?;
    let list = boxes(f, m.body, m.end).ok()?;
    let h = find(&list, b"mvhd")?;
    let v = read_at(f, h.body, 12).ok()?;
    let t = if v[0] == 1 { be(&v[4..12]) } else { be(&v[4..8]) };
    Some(t as f64 - EPOCH)
}

/// A file inside a file.
struct Window<'a> {
    f: &'a mut dyn Rw,
    start: u64,
    at: u64,
}

impl Seek for Window<'_> {
    fn seek(&mut self, to: io::SeekFrom) -> io::Result<u64> {
        let io::SeekFrom::Start(n) = to else { return Err(io::ErrorKind::Unsupported.into()) };
        self.at = n;
        self.f.seek(io::SeekFrom::Start(self.start + n))?;
        Ok(n)
    }
}
impl Read for Window<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        self.f.read(b)
    }
}
impl io::Write for Window<'_> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.f.write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.f.flush()
    }
}
