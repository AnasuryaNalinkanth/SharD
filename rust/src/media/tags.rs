//! A small, defensive reader for music tags and running time: ID3v2.2/2.3/2.4
//! and ID3v1 (MP3), MP4/M4A atoms, FLAC metadata blocks, Ogg Vorbis/Opus
//! comments, and WAV. Files are untrusted, so every length is checked and
//! capped, and nothing is ever allocated from a size field alone.
//!
//! Reads go through [`Source`], so the same code works on a file on disk (at
//! upload) and on a stored file fetched piece by piece (a library scan only
//! fetches the pieces that hold the tags).

use std::io::{Read, Seek, SeekFrom};

/// Largest tag block read (ID3v2, MP4 moov, FLAC metadata, Ogg comments).
pub const MAX_TAG_BYTES: u64 = 16 * 1024 * 1024;
/// Largest cover picture kept.
pub const MAX_COVER_BYTES: usize = 8 * 1024 * 1024;
const MAX_TEXT: usize = 300;

/// Random access to the file's bytes. Short reads mean end of file.
pub trait Source {
    fn size(&self) -> u64;
    fn read_at(&mut self, offset: u64, len: usize) -> Option<Vec<u8>>;
}

pub struct FileSource {
    f: std::fs::File,
    size: u64,
}

impl FileSource {
    pub fn open(path: &std::path::Path) -> std::io::Result<FileSource> {
        let f = std::fs::File::open(path)?;
        let size = f.metadata()?.len();
        Ok(FileSource { f, size })
    }
}

impl Source for FileSource {
    fn size(&self) -> u64 {
        self.size
    }
    fn read_at(&mut self, offset: u64, len: usize) -> Option<Vec<u8>> {
        if offset >= self.size {
            return Some(Vec::new());
        }
        let len = len.min((self.size - offset) as usize);
        self.f.seek(SeekFrom::Start(offset)).ok()?;
        let mut buf = vec![0u8; len];
        self.f.read_exact(&mut buf).ok()?;
        Some(buf)
    }
}

/// Bytes in memory (tests, small files).
impl Source for &[u8] {
    fn size(&self) -> u64 {
        self.len() as u64
    }
    fn read_at(&mut self, offset: u64, len: usize) -> Option<Vec<u8>> {
        let o = (offset as usize).min(self.len());
        Some(self[o..(o + len).min(self.len())].to_vec())
    }
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Tags {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_artist: String,
    pub genre: String,
    pub track: u32,
    pub disc: u32,
    pub year: u32,
    /// seconds; 0 = unknown
    pub duration: f64,
    pub cover: Option<Vec<u8>>,
}

impl Tags {
    fn set(&mut self, key: &str, value: &str) {
        let v = clean(value);
        if v.is_empty() {
            return;
        }
        let slot = match key {
            "title" => &mut self.title,
            "artist" => &mut self.artist,
            "album" => &mut self.album,
            "album_artist" => &mut self.album_artist,
            "genre" => &mut self.genre,
            "track" => {
                self.track = self.track.max(leading_number(&v));
                return;
            }
            "disc" => {
                self.disc = self.disc.max(leading_number(&v));
                return;
            }
            "year" => {
                let y = leading_number(&v);
                if (1000..=9999).contains(&y) {
                    self.year = y;
                }
                return;
            }
            _ => return,
        };
        if slot.is_empty() {
            *slot = v;
        }
    }

    fn set_cover(&mut self, data: &[u8], front: bool) {
        if data.is_empty() || data.len() > MAX_COVER_BYTES {
            return;
        }
        if self.cover.is_none() || front {
            self.cover = Some(data.to_vec());
        }
    }

    pub fn is_empty(&self) -> bool {
        self.title.is_empty() && self.artist.is_empty() && self.album.is_empty() && self.album_artist.is_empty()
    }
}

fn clean(s: &str) -> String {
    let t: String = s.chars().filter(|c| !c.is_control()).take(MAX_TEXT).collect();
    t.trim().to_string()
}

fn leading_number(s: &str) -> u32 {
    let d: String = s.trim().chars().take_while(|c| c.is_ascii_digit()).take(9).collect();
    d.parse().unwrap_or(0)
}

fn be32(b: &[u8], i: usize) -> u32 {
    b.get(i..i + 4).map(|x| u32::from_be_bytes([x[0], x[1], x[2], x[3]])).unwrap_or(0)
}
fn le32(b: &[u8], i: usize) -> u32 {
    b.get(i..i + 4).map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]])).unwrap_or(0)
}
fn be64(b: &[u8], i: usize) -> u64 {
    b.get(i..i + 8).map(|x| u64::from_be_bytes(x.try_into().unwrap())).unwrap_or(0)
}
fn le64(b: &[u8], i: usize) -> u64 {
    b.get(i..i + 8).map(|x| u64::from_le_bytes(x.try_into().unwrap())).unwrap_or(0)
}

/// Read what can be read; never fails (an unreadable file just has no tags).
pub fn read(src: &mut dyn Source) -> Tags {
    let mut t = Tags::default();
    let size = src.size();
    let Some(head) = src.read_at(0, 12) else { return t };
    if head.len() < 4 {
        return t;
    }
    if head.starts_with(b"ID3") {
        let end = id3v2(src, &mut t).unwrap_or(0);
        if src.read_at(end, 4).is_some_and(|m| m == b"fLaC") {
            flac(src, end, &mut t);
        } else {
            mp3_duration(src, end, &mut t);
        }
    } else if head.starts_with(b"fLaC") {
        flac(src, 0, &mut t);
    } else if head.starts_with(b"OggS") {
        ogg(src, &mut t);
    } else if head.len() >= 8 && &head[4..8] == b"ftyp" {
        mp4(src, &mut t);
    } else if head.len() >= 12 && head.starts_with(b"RIFF") && &head[8..12] == b"WAVE" {
        wav(src, &mut t);
    } else {
        mp3_duration(src, 0, &mut t);
    }
    if t.is_empty() && size >= 128 {
        id3v1(src, &mut t);
    }
    if !t.duration.is_finite() || t.duration < 0.0 || t.duration > 360_000.0 {
        t.duration = 0.0;
    }
    t
}

// --- ID3 ------------------------------------------------------------------------

fn synchsafe(b: &[u8]) -> u32 {
    b.iter().take(4).fold(0u32, |a, x| (a << 7) | (*x as u32 & 0x7f))
}

fn unsync(b: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        out.push(b[i]);
        if b[i] == 0xff && b.get(i + 1) == Some(&0) {
            i += 1; // drop the inserted zero
        }
        i += 1;
    }
    out
}

/// Text in one of ID3's four encodings; several values (v2.4 uses NUL
/// between them) are joined with "; ".
fn id3_text(enc: u8, b: &[u8]) -> String {
    let parts: Vec<String> = match enc {
        1 | 2 => {
            let mut units: Vec<u16> = b.chunks_exact(2).map(|c| if enc == 2 { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) }).collect();
            let mut big = enc == 2;
            let mut out = Vec::new();
            let mut cur: Vec<u16> = Vec::new();
            let mut fresh = true;
            for u in units.drain(..) {
                if fresh && enc == 1 && (u == 0xfeff || u == 0xfffe) {
                    big = u == 0xfffe; // read as LE; FFFE means the text is BE
                    fresh = false;
                    continue;
                }
                fresh = false;
                if u == 0 {
                    out.push(std::mem::take(&mut cur));
                    fresh = true;
                    continue;
                }
                cur.push(if big && enc == 1 { u.swap_bytes() } else { u });
            }
            out.push(cur);
            out.into_iter().map(|u| String::from_utf16_lossy(&u)).collect()
        }
        3 => b.split(|c| *c == 0).map(|s| String::from_utf8_lossy(s).to_string()).collect(),
        _ => b.split(|c| *c == 0).map(|s| s.iter().map(|&c| c as char).collect()).collect(),
    };
    let parts: Vec<String> = parts.into_iter().map(|p| clean(&p)).filter(|p| !p.is_empty()).collect();
    parts.join("; ")
}

/// Skip a NUL-terminated string in `enc`; returns the index after it.
fn skip_terminated(enc: u8, b: &[u8], from: usize) -> usize {
    if enc == 1 || enc == 2 {
        let mut i = from;
        while i + 1 < b.len() {
            if b[i] == 0 && b[i + 1] == 0 {
                return i + 2;
            }
            i += 2;
        }
        b.len()
    } else {
        b[from.min(b.len())..].iter().position(|c| *c == 0).map(|p| from + p + 1).unwrap_or(b.len())
    }
}

const GENRES: [&str; 80] = [
    "Blues", "Classic Rock", "Country", "Dance", "Disco", "Funk", "Grunge", "Hip-Hop", "Jazz", "Metal", "New Age", "Oldies", "Other", "Pop", "R&B", "Rap",
    "Reggae", "Rock", "Techno", "Industrial", "Alternative", "Ska", "Death Metal", "Pranks", "Soundtrack", "Euro-Techno", "Ambient", "Trip-Hop", "Vocal",
    "Jazz+Funk", "Fusion", "Trance", "Classical", "Instrumental", "Acid", "House", "Game", "Sound Clip", "Gospel", "Noise", "AlternRock", "Bass", "Soul",
    "Punk", "Space", "Meditative", "Instrumental Pop", "Instrumental Rock", "Ethnic", "Gothic", "Darkwave", "Techno-Industrial", "Electronic", "Pop-Folk",
    "Eurodance", "Dream", "Southern Rock", "Comedy", "Cult", "Gangsta", "Top 40", "Christian Rap", "Pop/Funk", "Jungle", "Native American", "Cabaret",
    "New Wave", "Psychedelic", "Rave", "Showtunes", "Trailer", "Lo-Fi", "Tribal", "Acid Punk", "Acid Jazz", "Polka", "Retro", "Musical", "Rock & Roll",
    "Hard Rock",
];

/// "(17)", "17", "(17)Rock" -> "Rock"; anything else as written.
fn genre_name(g: &str) -> String {
    let t = g.trim();
    let inner = t.strip_prefix('(').and_then(|r| r.split_once(')')).map(|(n, rest)| (n, rest.trim()));
    if let Some((n, rest)) = inner {
        if !rest.is_empty() {
            return rest.to_string();
        }
        if let Ok(i) = n.parse::<usize>() {
            return GENRES.get(i).map(|s| s.to_string()).unwrap_or_default();
        }
    }
    if let Ok(i) = t.parse::<usize>() {
        return GENRES.get(i).map(|s| s.to_string()).unwrap_or_default();
    }
    t.to_string()
}

/// Returns the offset where the audio starts (after the tag).
fn id3v2(src: &mut dyn Source, t: &mut Tags) -> Option<u64> {
    let h = src.read_at(0, 10)?;
    if h.len() < 10 {
        return None;
    }
    let (major, flags) = (h[3], h[5]);
    let size = synchsafe(&h[6..10]) as u64;
    let footer = if flags & 0x10 != 0 { 10 } else { 0 };
    let end = 10 + size + footer;
    if !(2..=4).contains(&major) || size > MAX_TAG_BYTES {
        return Some(end);
    }
    let mut body = src.read_at(10, size as usize)?;
    if flags & 0x80 != 0 && major < 4 {
        body = unsync(&body);
    }
    let mut i = 0usize;
    if flags & 0x40 != 0 && major >= 3 {
        let ext = if major == 4 { synchsafe(&body[..4.min(body.len())]) as usize } else { be32(&body, 0) as usize + 4 };
        i = ext.min(body.len());
    }
    let (id_len, hdr) = if major == 2 { (3, 6) } else { (4, 10) };
    let mut tlen_ms = 0u64;
    while i + hdr <= body.len() {
        let id = &body[i..i + id_len];
        if id[0] == 0 {
            break; // padding
        }
        let fsize = match major {
            2 => ((body[i + 3] as usize) << 16) | ((body[i + 4] as usize) << 8) | body[i + 5] as usize,
            3 => be32(&body, i + 4) as usize,
            _ => synchsafe(&body[i + 4..i + 8]) as usize,
        };
        let fflags = if major == 2 { 0 } else { body[i + 9] };
        let start = i + hdr;
        let stop = start.saturating_add(fsize);
        if stop > body.len() {
            break;
        }
        i = stop;
        let mut data = body[start..stop].to_vec();
        // compressed or encrypted frames are skipped
        let skip = match major {
            3 => fflags & 0xc0 != 0,
            4 => fflags & 0x0c != 0,
            _ => false,
        };
        if skip {
            continue;
        }
        if major == 3 && fflags & 0x20 != 0 && !data.is_empty() {
            data.remove(0); // group id
        }
        if major == 4 {
            let mut cut = 0;
            if fflags & 0x40 != 0 {
                cut += 1;
            }
            if fflags & 0x01 != 0 {
                cut += 4;
            }
            data.drain(..cut.min(data.len()));
            if fflags & 0x02 != 0 || flags & 0x80 != 0 {
                data = unsync(&data);
            }
        }
        if data.is_empty() {
            continue;
        }
        let id = String::from_utf8_lossy(id).to_string();
        let text = || id3_text(data[0], &data[1..]);
        match id.as_str() {
            "TIT2" | "TT2" => t.set("title", &text()),
            "TPE1" | "TP1" => t.set("artist", &text()),
            "TPE2" | "TP2" => t.set("album_artist", &text()),
            "TALB" | "TAL" => t.set("album", &text()),
            "TCON" | "TCO" => {
                let g = genre_name(text().split("; ").next().unwrap_or(""));
                t.set("genre", &g);
            }
            "TRCK" | "TRK" => t.set("track", &text()),
            "TPOS" | "TPA" => t.set("disc", &text()),
            "TYER" | "TYE" | "TDRC" | "TDOR" | "TORY" => t.set("year", &text()),
            "TLEN" | "TLE" => tlen_ms = leading_number(&text()) as u64,
            "APIC" => {
                let enc = data[0];
                let mime_end = data[1..].iter().position(|c| *c == 0).map(|p| p + 2).unwrap_or(data.len());
                let kind = data.get(mime_end).copied().unwrap_or(0);
                let pic = skip_terminated(enc, &data, mime_end + 1);
                if pic < data.len() {
                    t.set_cover(&data[pic..], kind == 3);
                }
            }
            "PIC" => {
                let enc = data[0];
                let kind = data.get(4).copied().unwrap_or(0);
                let pic = skip_terminated(enc, &data, 5);
                if pic < data.len() {
                    t.set_cover(&data[pic..], kind == 3);
                }
            }
            _ => {}
        }
    }
    if tlen_ms > 0 {
        t.duration = tlen_ms as f64 / 1000.0;
    }
    Some(end)
}

fn id3v1(src: &mut dyn Source, t: &mut Tags) {
    let size = src.size();
    let Some(b) = src.read_at(size - 128, 128) else { return };
    if b.len() != 128 || !b.starts_with(b"TAG") {
        return;
    }
    let s = |r: std::ops::Range<usize>| -> String {
        let raw = &b[r];
        let raw = &raw[..raw.iter().position(|c| *c == 0).unwrap_or(raw.len())];
        raw.iter().map(|&c| c as char).collect()
    };
    t.set("title", &s(3..33));
    t.set("artist", &s(33..63));
    t.set("album", &s(63..93));
    t.set("year", &s(93..97));
    if b[125] == 0 && b[126] != 0 {
        t.track = t.track.max(b[126] as u32);
    }
    if let Some(g) = GENRES.get(b[127] as usize) {
        t.set("genre", g);
    }
}

// --- MP3 running time --------------------------------------------------------------

struct Frame {
    bitrate: u32, // kbit/s
    rate: u32,
    samples: u32,
    side: usize,
    len: usize,
}

fn frame_header(b: &[u8]) -> Option<Frame> {
    if b.len() < 4 || b[0] != 0xff || b[1] & 0xe0 != 0xe0 {
        return None;
    }
    let ver = (b[1] >> 3) & 3; // 0 = 2.5, 2 = 2, 3 = 1
    let layer = (b[1] >> 1) & 3; // 1 = III, 2 = II, 3 = I
    let bi = (b[2] >> 4) as usize;
    let si = ((b[2] >> 2) & 3) as usize;
    if ver == 1 || layer == 0 || bi == 0 || bi == 15 || si == 3 {
        return None;
    }
    const V1: [[u32; 15]; 3] = [
        [0, 32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448],
        [0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384],
        [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320],
    ];
    const V2: [[u32; 15]; 2] = [[0, 32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256], [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160]];
    let mpeg1 = ver == 3;
    let li = (3 - layer) as usize; // 0 = I, 1 = II, 2 = III
    let bitrate = if mpeg1 { V1[li][bi] } else { V2[if li == 0 { 0 } else { 1 }][bi] };
    let rate = [[11025, 12000, 8000], [0, 0, 0], [22050, 24000, 16000], [44100, 48000, 32000]][ver as usize][si];
    let samples = match (li, mpeg1) {
        (0, _) => 384,
        (1, _) => 1152,
        (_, true) => 1152,
        _ => 576,
    };
    let mono = b[3] >> 6 == 3;
    let side = match (mpeg1, mono) {
        (true, false) => 32,
        (true, true) => 17,
        (false, false) => 17,
        (false, true) => 9,
    };
    let pad = ((b[2] >> 1) & 1) as usize;
    let len = if li == 0 { (12 * bitrate * 1000 / rate) as usize * 4 + pad * 4 } else { (samples / 8 * bitrate * 1000 / rate) as usize + pad };
    Some(Frame { bitrate, rate, samples, side, len })
}

fn mp3_duration(src: &mut dyn Source, start: u64, t: &mut Tags) {
    if t.duration > 0.0 {
        return;
    }
    let Some(b) = src.read_at(start, 64 * 1024) else { return };
    // the first frame whose successor is also a frame (avoids false syncs)
    let mut found = None;
    for i in 0..b.len().saturating_sub(4) {
        if let Some(f) = frame_header(&b[i..]) {
            let next = i + f.len;
            if f.len > 4 && (next + 4 > b.len() || frame_header(&b[next..]).is_some()) {
                found = Some((i, f));
                break;
            }
        }
    }
    let Some((i, f)) = found else { return };
    let x = i + 4 + f.side;
    if let Some(tag) = b.get(x..x + 4) {
        if tag == b"Xing" || tag == b"Info" {
            let flags = be32(&b, x + 4);
            let frames = be32(&b, x + 8);
            if flags & 1 != 0 && frames > 0 {
                t.duration = frames as f64 * f.samples as f64 / f.rate as f64;
                return;
            }
        }
    }
    if b.get(i + 36..i + 40) == Some(&b"VBRI"[..]) {
        let frames = be32(&b, i + 36 + 14);
        if frames > 0 {
            t.duration = frames as f64 * f.samples as f64 / f.rate as f64;
            return;
        }
    }
    let audio = src.size().saturating_sub(start + i as u64);
    if f.bitrate > 0 {
        t.duration = audio as f64 * 8.0 / (f.bitrate as f64 * 1000.0);
    }
}

// --- Vorbis comments, FLAC, Ogg ----------------------------------------------------

fn vorbis_comments(b: &[u8], t: &mut Tags) {
    let vendor = le32(b, 0) as usize;
    let mut i = 4usize.saturating_add(vendor);
    let count = le32(b, i).min(10_000);
    i += 4;
    for _ in 0..count {
        let n = le32(b, i) as usize;
        i += 4;
        let Some(c) = b.get(i..i.saturating_add(n)) else { return };
        i += n;
        let Some(eq) = c.iter().position(|x| *x == b'=') else { continue };
        let key = String::from_utf8_lossy(&c[..eq]).to_uppercase();
        let val = &c[eq + 1..];
        if key == "METADATA_BLOCK_PICTURE" {
            use base64::Engine;
            if let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(val) {
                flac_picture(&raw, t);
            }
            continue;
        }
        let v = String::from_utf8_lossy(val);
        let k = match key.as_str() {
            "TITLE" => "title",
            "ARTIST" => "artist",
            "ALBUM" => "album",
            "ALBUMARTIST" | "ALBUM ARTIST" | "ALBUM_ARTIST" => "album_artist",
            "GENRE" => "genre",
            "TRACKNUMBER" => "track",
            "DISCNUMBER" => "disc",
            "DATE" | "YEAR" | "ORIGINALDATE" => "year",
            _ => continue,
        };
        t.set(k, &v);
    }
}

fn flac_picture(b: &[u8], t: &mut Tags) {
    let kind = be32(b, 0);
    let mime = be32(b, 4) as usize;
    let mut i = 8usize.saturating_add(mime);
    let desc = be32(b, i) as usize;
    i = i.saturating_add(4 + desc + 16);
    let n = be32(b, i) as usize;
    if let Some(d) = b.get(i + 4..(i + 4).saturating_add(n)) {
        t.set_cover(d, kind == 3);
    }
}

fn flac(src: &mut dyn Source, start: u64, t: &mut Tags) {
    let mut pos = start + 4;
    let mut read = 0u64;
    for _ in 0..128 {
        let Some(h) = src.read_at(pos, 4) else { return };
        if h.len() < 4 {
            return;
        }
        let last = h[0] & 0x80 != 0;
        let kind = h[0] & 0x7f;
        let len = ((h[1] as u64) << 16) | ((h[2] as u64) << 8) | h[3] as u64;
        read += len;
        if read > MAX_TAG_BYTES {
            return;
        }
        if matches!(kind, 0 | 4 | 6) {
            let Some(b) = src.read_at(pos + 4, len as usize) else { return };
            match kind {
                0 if b.len() >= 18 => {
                    let rate = ((b[10] as u32) << 12) | ((b[11] as u32) << 4) | (b[12] as u32 >> 4);
                    let total = (((b[13] & 0x0f) as u64) << 32) | be32(&b, 14) as u64;
                    if rate > 0 {
                        t.duration = total as f64 / rate as f64;
                    }
                }
                4 => vorbis_comments(&b, t),
                6 => flac_picture(&b, t),
                _ => {}
            }
        }
        if last {
            return;
        }
        pos += 4 + len;
    }
}

/// The first few Ogg packets (id header, comment header), joined across pages.
fn ogg_packets(src: &mut dyn Source, want: usize) -> Vec<Vec<u8>> {
    let mut out: Vec<Vec<u8>> = Vec::new();
    let mut cur: Vec<u8> = Vec::new();
    let mut pos = 0u64;
    let mut total = 0u64;
    while out.len() < want {
        let Some(h) = src.read_at(pos, 27) else { break };
        if h.len() < 27 || !h.starts_with(b"OggS") {
            break;
        }
        let nseg = h[26] as usize;
        let Some(lace) = src.read_at(pos + 27, nseg) else { break };
        let body_len: u64 = lace.iter().map(|x| *x as u64).sum();
        total += body_len;
        if total > MAX_TAG_BYTES {
            break;
        }
        let Some(body) = src.read_at(pos + 27 + nseg as u64, body_len as usize) else { break };
        let mut i = 0usize;
        for l in &lace {
            let l = *l as usize;
            cur.extend_from_slice(&body[i.min(body.len())..(i + l).min(body.len())]);
            i += l;
            if l < 255 {
                out.push(std::mem::take(&mut cur));
                if out.len() >= want {
                    break;
                }
            }
        }
        pos += 27 + nseg as u64 + body_len;
    }
    out
}

fn ogg(src: &mut dyn Source, t: &mut Tags) {
    let packets = ogg_packets(src, 2);
    let Some(id) = packets.first() else { return };
    let (rate, preskip, opus) = if id.starts_with(b"OpusHead") {
        (48_000u64, u16::from_le_bytes([id.get(10).copied().unwrap_or(0), id.get(11).copied().unwrap_or(0)]) as u64, true)
    } else if id.starts_with(b"\x01vorbis") {
        (le32(id, 12) as u64, 0, false)
    } else {
        return;
    };
    if let Some(c) = packets.get(1) {
        if opus && c.starts_with(b"OpusTags") {
            vorbis_comments(&c[8..], t);
        } else if !opus && c.starts_with(b"\x03vorbis") {
            vorbis_comments(&c[7..], t);
        }
    }
    // running time: the granule position of the last page
    let size = src.size();
    let from = size.saturating_sub(64 * 1024);
    if let Some(tail) = src.read_at(from, (size - from) as usize) {
        if let Some(p) = tail.windows(4).rposition(|w| w == b"OggS") {
            let g = le64(&tail, p + 6);
            if rate > 0 && g != u64::MAX && g > preskip {
                t.duration = (g - preskip) as f64 / rate as f64;
            }
        }
    }
}

// --- MP4 / M4A ------------------------------------------------------------------------

/// Child atoms of `b[from..]`: (type, body).
fn atoms(b: &[u8], from: usize) -> Vec<([u8; 4], &[u8])> {
    let mut out = Vec::new();
    let mut i = from;
    while i + 8 <= b.len() {
        let mut size = be32(b, i) as usize;
        let kind: [u8; 4] = b[i + 4..i + 8].try_into().unwrap();
        let mut hdr = 8;
        if size == 1 {
            size = be64(b, i + 8).min(usize::MAX as u64) as usize;
            hdr = 16;
        } else if size == 0 {
            size = b.len() - i;
        }
        if size < hdr || i.saturating_add(size) > b.len() {
            break;
        }
        out.push((kind, &b[i + hdr..i + size]));
        i += size;
    }
    out
}

fn mp4(src: &mut dyn Source, t: &mut Tags) {
    // walk the top level for moov without reading the media data
    let size = src.size();
    let mut pos = 0u64;
    let mut moov = None;
    for _ in 0..64 {
        let Some(h) = src.read_at(pos, 16) else { return };
        if h.len() < 8 {
            break;
        }
        let mut len = be32(&h, 0) as u64;
        if len == 1 {
            len = be64(&h, 8);
        } else if len == 0 {
            len = size - pos;
        }
        if len < 8 {
            break;
        }
        if &h[4..8] == b"moov" {
            moov = Some((pos, len));
            break;
        }
        pos = pos.saturating_add(len);
        if pos >= size {
            break;
        }
    }
    let Some((at, len)) = moov else { return };
    if len > MAX_TAG_BYTES {
        return;
    }
    let Some(b) = src.read_at(at, len as usize) else { return };
    let hdr = if be32(&b, 0) == 1 { 16 } else { 8 };
    for (kind, body) in atoms(&b, hdr) {
        match &kind {
            b"mvhd" => {
                let v = body.first().copied().unwrap_or(0);
                let (scale, dur) = if v == 1 { (be32(body, 20) as u64, be64(body, 24)) } else { (be32(body, 12) as u64, be32(body, 16) as u64) };
                if scale > 0 && dur > 0 && dur != u32::MAX as u64 && dur != u64::MAX {
                    t.duration = dur as f64 / scale as f64;
                }
            }
            b"mvex" if t.duration == 0.0 => {
                // fragmented files (DASH): the total is in mehd
                for (k, mb) in atoms(body, 0) {
                    if &k == b"mehd" {
                        let v = mb.first().copied().unwrap_or(0);
                        let d = if v == 1 { be64(mb, 4) } else { be32(mb, 4) as u64 };
                        let scale = mvhd_scale(&b, hdr);
                        if scale > 0 && d > 0 {
                            t.duration = d as f64 / scale as f64;
                        }
                    }
                }
            }
            b"udta" => {
                for (k, ub) in atoms(body, 0) {
                    if &k == b"meta" {
                        // a full box: 4 bytes of version/flags (some writers omit them)
                        let skip = if ub.get(4..8) == Some(&b"hdlr"[..]) { 0 } else { 4 };
                        for (k2, mb) in atoms(ub, skip) {
                            if &k2 == b"ilst" {
                                ilst(mb, t);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn mvhd_scale(moov: &[u8], hdr: usize) -> u64 {
    for (k, body) in atoms(moov, hdr) {
        if &k == b"mvhd" {
            let v = body.first().copied().unwrap_or(0);
            return if v == 1 { be32(body, 20) as u64 } else { be32(body, 12) as u64 };
        }
    }
    0
}

fn ilst(b: &[u8], t: &mut Tags) {
    for (kind, item) in atoms(b, 0) {
        for (dk, data) in atoms(item, 0) {
            if &dk != b"data" || data.len() < 8 {
                continue;
            }
            let ty = be32(data, 0) & 0xff_ffff;
            let v = &data[8..];
            let text = || String::from_utf8_lossy(v).to_string();
            let pair = |v: &[u8]| -> u32 { v.get(2..4).map(|x| u16::from_be_bytes([x[0], x[1]]) as u32).unwrap_or(0) };
            match &kind {
                b"\xa9nam" => t.set("title", &text()),
                b"\xa9ART" => t.set("artist", &text()),
                b"aART" => t.set("album_artist", &text()),
                b"\xa9alb" => t.set("album", &text()),
                b"\xa9gen" => t.set("genre", &text()),
                b"gnre" => {
                    let i = v.get(0..2).map(|x| u16::from_be_bytes([x[0], x[1]]) as usize).unwrap_or(0);
                    if i > 0 {
                        if let Some(g) = GENRES.get(i - 1) {
                            t.set("genre", g);
                        }
                    }
                }
                b"\xa9day" => t.set("year", &text()),
                b"trkn" => t.track = t.track.max(pair(v)),
                b"disk" => t.disc = t.disc.max(pair(v)),
                b"covr" if ty == 13 || ty == 14 || ty == 0 || ty == 27 => t.set_cover(v, true),
                _ => {}
            }
        }
    }
}

// --- WAV --------------------------------------------------------------------------------

fn wav(src: &mut dyn Source, t: &mut Tags) {
    let mut pos = 12u64;
    let mut byte_rate = 0u32;
    for _ in 0..64 {
        let Some(h) = src.read_at(pos, 8) else { return };
        if h.len() < 8 {
            return;
        }
        let len = le32(&h, 4) as u64;
        match &h[..4] {
            b"fmt " => {
                if let Some(f) = src.read_at(pos + 8, 16) {
                    byte_rate = le32(&f, 8);
                }
            }
            b"data" => {
                if byte_rate > 0 {
                    let len = len.min(src.size().saturating_sub(pos + 8));
                    t.duration = len as f64 / byte_rate as f64;
                }
            }
            b"LIST" if len <= 1024 * 1024 => {
                if let Some(l) = src.read_at(pos + 8, len as usize) {
                    if l.starts_with(b"INFO") {
                        let mut i = 4;
                        while i + 8 <= l.len() {
                            let n = le32(&l, i + 4) as usize;
                            let v = l.get(i + 8..(i + 8).saturating_add(n)).unwrap_or(&[]);
                            let s = String::from_utf8_lossy(&v[..v.iter().position(|c| *c == 0).unwrap_or(v.len())]).to_string();
                            match &l[i..i + 4] {
                                b"INAM" => t.set("title", &s),
                                b"IART" => t.set("artist", &s),
                                b"IPRD" => t.set("album", &s),
                                b"IGNR" => t.set("genre", &s),
                                b"ICRD" => t.set("year", &s),
                                b"ITRK" => t.set("track", &s),
                                _ => {}
                            }
                            i += 8 + n + (n & 1);
                        }
                    }
                }
            }
            _ => {}
        }
        pos += 8 + len + (len & 1);
        if pos >= src.size() {
            return;
        }
    }
}

/// Title and artist guessed from a file name: "Artist - Title.mp3",
/// "03 - Title.mp3", "03. Title.flac".
pub fn from_filename(name: &str) -> (String, String, u32) {
    let stem = match name.rfind('.') {
        Some(i) if i > 0 => &name[..i],
        _ => name,
    };
    let mut rest = stem.trim().to_string();
    let mut track = 0;
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if (1..=3).contains(&digits.len()) {
        let after = rest[digits.len()..].trim_start();
        if let Some(a) = after.strip_prefix(['-', '.', '_', ')']).map(|a| a.trim_start()) {
            if !a.is_empty() {
                track = digits.parse().unwrap_or(0);
                rest = a.to_string();
            }
        }
    }
    if let Some((a, b)) = rest.split_once(" - ") {
        if !a.trim().is_empty() && !b.trim().is_empty() {
            return (b.trim().to_string(), a.trim().to_string(), track);
        }
    }
    (rest, String::new(), track)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    fn read_bytes(b: &[u8]) -> Tags {
        let mut s: &[u8] = b;
        read(&mut s)
    }

    pub fn id3_frame(id: &str, data: &[u8], v4: bool) -> Vec<u8> {
        let mut f = id.as_bytes().to_vec();
        let n = data.len() as u32;
        if v4 {
            f.extend_from_slice(&[((n >> 21) & 0x7f) as u8, ((n >> 14) & 0x7f) as u8, ((n >> 7) & 0x7f) as u8, (n & 0x7f) as u8]);
        } else {
            f.extend_from_slice(&n.to_be_bytes());
        }
        f.extend_from_slice(&[0, 0]);
        f.extend_from_slice(data);
        f
    }

    pub fn id3_tag(frames: &[Vec<u8>], v4: bool) -> Vec<u8> {
        let body: Vec<u8> = frames.concat();
        let n = body.len() as u32 + 16; // some padding
        let mut t = b"ID3".to_vec();
        t.extend_from_slice(&[if v4 { 4 } else { 3 }, 0, 0]);
        t.extend_from_slice(&[((n >> 21) & 0x7f) as u8, ((n >> 14) & 0x7f) as u8, ((n >> 7) & 0x7f) as u8, (n & 0x7f) as u8]);
        t.extend_from_slice(&body);
        t.extend_from_slice(&[0u8; 16]);
        t
    }

    /// A tiny MPEG-1 Layer III stream: 128 kbit/s, 44.1 kHz, stereo.
    pub fn mp3_frames(n: usize) -> Vec<u8> {
        let mut out = Vec::new();
        for _ in 0..n {
            let mut f = vec![0u8; 417];
            f[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0x00]);
            out.extend_from_slice(&f);
        }
        out
    }

    #[test]
    fn id3v23_text_cover_and_cbr_time() {
        let mut utf16 = vec![1u8, 0xff, 0xfe];
        for u in "Björk".encode_utf16() {
            utf16.extend_from_slice(&u.to_le_bytes());
        }
        let mut apic = vec![0u8];
        apic.extend_from_slice(b"image/jpeg\0");
        apic.push(3);
        apic.extend_from_slice(b"cover\0");
        apic.extend_from_slice(&[0xff, 0xd8, 0xff, 0xe0, 1, 2, 3]);
        let tag = id3_tag(
            &[
                id3_frame("TIT2", b"\0Hyperballad", false),
                id3_frame("TPE1", &utf16, false),
                id3_frame("TALB", b"\0Post", false),
                id3_frame("TRCK", b"\x003/11", false),
                id3_frame("TYER", b"\x001995", false),
                id3_frame("TCON", b"\0(52)", false),
                id3_frame("APIC", &apic, false),
            ],
            false,
        );
        let mut file = tag.clone();
        file.extend(mp3_frames(200));
        let t = read_bytes(&file);
        assert_eq!(t.title, "Hyperballad");
        assert_eq!(t.artist, "Björk");
        assert_eq!(t.album, "Post");
        assert_eq!(t.track, 3);
        assert_eq!(t.year, 1995);
        assert_eq!(t.genre, "Electronic");
        assert_eq!(t.cover.as_deref(), Some(&[0xff, 0xd8, 0xff, 0xe0, 1, 2, 3][..]));
        // 200 frames x 417 bytes at 128 kbit/s
        assert!((t.duration - 200.0 * 417.0 * 8.0 / 128_000.0).abs() < 0.01, "{}", t.duration);
    }

    #[test]
    fn id3v24_utf8_multi_value_and_xing() {
        let tag = id3_tag(
            &[
                id3_frame("TIT2", "\u{3}Ça va".as_bytes(), true),
                id3_frame("TPE1", b"\x03A\0B", true),
                id3_frame("TPE2", b"\x03Various", true),
                id3_frame("TDRC", b"\x032004-05-01", true),
                id3_frame("TPOS", b"\x032/2", true),
            ],
            true,
        );
        let mut frames = mp3_frames(3);
        // a Xing header in the first frame: 1000 frames
        let x = 4 + 32;
        frames[x..x + 4].copy_from_slice(b"Xing");
        frames[x + 4..x + 8].copy_from_slice(&1u32.to_be_bytes());
        frames[x + 8..x + 12].copy_from_slice(&1000u32.to_be_bytes());
        let mut file = tag;
        file.extend(frames);
        let t = read_bytes(&file);
        assert_eq!(t.title, "Ça va");
        assert_eq!(t.artist, "A; B");
        assert_eq!(t.album_artist, "Various");
        assert_eq!(t.year, 2004);
        assert_eq!(t.disc, 2);
        assert!((t.duration - 1000.0 * 1152.0 / 44100.0).abs() < 0.01);
    }

    #[test]
    fn id3v1_fallback() {
        let mut file = mp3_frames(10);
        let mut v1 = vec![0u8; 128];
        v1[..3].copy_from_slice(b"TAG");
        v1[3..8].copy_from_slice(b"Song!");
        v1[33..37].copy_from_slice(b"Band");
        v1[126] = 7;
        v1[127] = 17;
        file.extend(v1);
        let t = read_bytes(&file);
        assert_eq!((t.title.as_str(), t.artist.as_str(), t.track, t.genre.as_str()), ("Song!", "Band", 7, "Rock"));
    }

    fn atom(kind: &[u8], body: &[u8]) -> Vec<u8> {
        let mut a = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        a.extend_from_slice(kind);
        a.extend_from_slice(body);
        a
    }

    fn data(ty: u32, v: &[u8]) -> Vec<u8> {
        let mut d = ty.to_be_bytes().to_vec();
        d.extend_from_slice(&[0, 0, 0, 0]);
        d.extend_from_slice(v);
        atom(b"data", &d)
    }

    pub fn m4a(title: &str, artist: &str, album: &str, track: u16, seconds: u32) -> Vec<u8> {
        let ilst = [
            atom(b"\xa9nam", &data(1, title.as_bytes())),
            atom(b"\xa9ART", &data(1, artist.as_bytes())),
            atom(b"\xa9alb", &data(1, album.as_bytes())),
            atom(b"trkn", &data(0, &[0, 0, (track >> 8) as u8, track as u8, 0, 9, 0, 0])),
            atom(b"covr", &data(14, b"\x89PNG....")),
        ]
        .concat();
        let mut meta = vec![0u8; 4];
        meta.extend(atom(b"hdlr", &[0u8; 25]));
        meta.extend(atom(b"ilst", &ilst));
        let mut mvhd = vec![0u8; 100];
        mvhd[12..16].copy_from_slice(&1000u32.to_be_bytes());
        mvhd[16..20].copy_from_slice(&(seconds * 1000).to_be_bytes());
        let moov = atom(b"moov", &[atom(b"mvhd", &mvhd), atom(b"udta", &atom(b"meta", &meta))].concat());
        [atom(b"ftyp", b"M4A \0\0\0\0"), atom(b"mdat", &[0u8; 300]), moov].concat()
    }

    #[test]
    fn mp4_atoms_with_moov_at_end() {
        let t = read_bytes(&m4a("Teardrop", "Massive Attack", "Mezzanine", 3, 330));
        assert_eq!(t.title, "Teardrop");
        assert_eq!(t.artist, "Massive Attack");
        assert_eq!(t.album, "Mezzanine");
        assert_eq!(t.track, 3);
        assert_eq!(t.duration, 330.0);
        assert_eq!(t.cover.as_deref(), Some(&b"\x89PNG...."[..]));
    }

    fn comments(list: &[&str]) -> Vec<u8> {
        let mut c = 3u32.to_le_bytes().to_vec();
        c.extend_from_slice(b"me!");
        c.extend_from_slice(&(list.len() as u32).to_le_bytes());
        for s in list {
            c.extend_from_slice(&(s.len() as u32).to_le_bytes());
            c.extend_from_slice(s.as_bytes());
        }
        c
    }

    #[test]
    fn flac_blocks() {
        let mut f = b"fLaC".to_vec();
        let mut si = vec![0u8; 34];
        // 44100 Hz, 441000 samples = 10 s
        let rate: u32 = 44100;
        si[10] = (rate >> 12) as u8;
        si[11] = (rate >> 4) as u8;
        si[12] = ((rate & 0xf) << 4) as u8;
        si[14..18].copy_from_slice(&441000u32.to_be_bytes());
        f.extend_from_slice(&[0, 0, 0, 34]);
        f.extend(si);
        let c = comments(&["TITLE=Clair de lune", "ARTIST=Debussy", "TRACKNUMBER=5", "DATE=1905"]);
        f.extend_from_slice(&[0x84, 0, (c.len() >> 8) as u8, c.len() as u8]);
        f.extend(c);
        let t = read_bytes(&f);
        assert_eq!((t.title.as_str(), t.artist.as_str(), t.track, t.year), ("Clair de lune", "Debussy", 5, 1905));
        assert_eq!(t.duration, 10.0);
    }

    fn ogg_page(granule: u64, packet: &[u8]) -> Vec<u8> {
        let mut lace = Vec::new();
        let mut n = packet.len();
        while n >= 255 {
            lace.push(255u8);
            n -= 255;
        }
        lace.push(n as u8);
        let mut p = b"OggS\0\0".to_vec();
        p.extend_from_slice(&granule.to_le_bytes());
        p.extend_from_slice(&[0u8; 12]);
        p.push(lace.len() as u8);
        p.extend(lace);
        p.extend_from_slice(packet);
        p
    }

    #[test]
    fn ogg_opus_comments_and_time() {
        let mut head = b"OpusHead\x01\x02".to_vec();
        head.extend_from_slice(&312u16.to_le_bytes());
        head.extend_from_slice(&[0u8; 7]);
        let mut tags = b"OpusTags".to_vec();
        let long = format!("TITLE={}", "x".repeat(400)); // crosses a lacing boundary
        tags.extend(comments(&[&long, "ARTIST=Someone"]));
        let f = [ogg_page(0, &head), ogg_page(0, &tags), ogg_page(48_000 * 7 + 312, &[0u8; 10])].concat();
        let t = read_bytes(&f);
        assert_eq!(t.artist, "Someone");
        assert_eq!(t.title.len(), MAX_TEXT);
        assert_eq!(t.duration, 7.0);
    }

    #[test]
    fn hostile_input_never_panics() {
        let mut seed = 0x9e3779b97f4a7c15u64;
        let mut rnd = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let samples = [id3_tag(&[id3_frame("TIT2", b"\0x", false)], false), m4a("a", "b", "c", 1, 2), b"fLaC\0\0\0\x22".to_vec(), b"OggS".to_vec()];
        for base in samples {
            for _ in 0..400 {
                let mut b = base.clone();
                let n = (rnd() % 8) as usize + 1;
                for _ in 0..n {
                    let i = (rnd() as usize) % b.len();
                    b[i] = rnd() as u8;
                }
                let cut = (rnd() as usize) % (b.len() + 1);
                let _ = read_bytes(&b[..cut]);
                let _ = read_bytes(&b);
            }
        }
        // huge declared sizes are not allocated
        let _ = read_bytes(b"ID3\x03\0\0\x7f\x7f\x7f\x7fTIT2\x7f\xff\xff\xff\0\0");
        let _ = read_bytes(b"\0\0\0\x10ftyp\0\0\0\0\0\0\0\0\xff\xff\xff\xffmoov");
    }

    #[test]
    fn names() {
        assert_eq!(from_filename("Daft Punk - One More Time.mp3"), ("One More Time".into(), "Daft Punk".into(), 0));
        assert_eq!(from_filename("03 - Teardrop.m4a"), ("Teardrop".into(), "".into(), 3));
        assert_eq!(from_filename("07. Song.flac"), ("Song".into(), "".into(), 7));
        assert_eq!(from_filename("2049.mp3"), ("2049".into(), "".into(), 0));
        assert_eq!(genre_name("(17)"), "Rock");
        assert_eq!(genre_name("(4)Disco Funk"), "Disco Funk");
        assert_eq!(genre_name("Shoegaze"), "Shoegaze");
    }
}
