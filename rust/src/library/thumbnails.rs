//! Small cached previews (320 px WebP) for images, and EXIF dates.
//! Decoding is bounded by a pixel limit; any decode problem just means
//! "no thumbnail".

use std::collections::HashSet;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use image::{DynamicImage, GenericImageView, ImageDecoder, ImageReader};

use crate::util;

pub const THUMB_PX: u32 = 320;
pub const MAX_PIXELS: u64 = 80_000_000;

pub struct ThumbnailCache {
    pub root: PathBuf,
}

impl ThumbnailCache {
    pub fn open(root: &Path) -> ThumbnailCache {
        let _ = fs::create_dir_all(root);
        ThumbnailCache { root: root.to_path_buf() }
    }

    pub fn path(&self, id: &str) -> Option<PathBuf> {
        util::is_id(id).then(|| self.root.join(format!("{id}.webp")))
    }

    pub fn has(&self, id: &str) -> bool {
        self.path(id).is_some_and(|p| p.is_file())
    }

    pub fn read(&self, id: &str) -> Option<Vec<u8>> {
        fs::read(self.path(id)?).ok()
    }

    pub fn write_raw(&self, id: &str, data: &[u8]) -> bool {
        match self.path(id) {
            Some(p) => util::atomic_write(&p, data, false).is_ok(),
            None => false,
        }
    }

    /// Make a thumbnail from an image file. False if it isn't a decodable
    /// image within the limits.
    pub fn make_from_file(&self, id: &str, source: &Path) -> bool {
        match fs::read(source) {
            Ok(b) => self.make(id, &b),
            Err(_) => false,
        }
    }

    pub fn make(&self, id: &str, bytes: &[u8]) -> bool {
        let Some(dest) = self.path(id) else { return false };
        match render(bytes) {
            Some(webp) => util::atomic_write(&dest, &webp, false).is_ok(),
            None => false,
        }
    }

    /// 64-bit difference hash of the thumbnail (equal for the same picture
    /// resized or re-saved). None without a thumbnail.
    pub fn dhash(&self, id: &str) -> Option<u64> {
        let raw = self.read(id)?;
        let im = image::load_from_memory(&raw).ok()?;
        let g = im.to_luma8();
        let small = image::imageops::resize(&g, 9, 8, image::imageops::FilterType::Lanczos3);
        let mut bits = 0u64;
        for row in 0..8 {
            for col in 0..8 {
                let a = small.get_pixel(col, row)[0];
                let b = small.get_pixel(col + 1, row)[0];
                bits = (bits << 1) | u64::from(a > b);
            }
        }
        Some(bits)
    }

    pub fn delete(&self, id: &str) {
        if let Some(p) = self.path(id) {
            let _ = fs::remove_file(p);
        }
    }

    pub fn ids(&self) -> HashSet<String> {
        let mut out = HashSet::new();
        if let Ok(rd) = fs::read_dir(&self.root) {
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().to_string();
                if let Some(id) = n.strip_suffix(".webp") {
                    if util::is_id(id) {
                        out.insert(id.to_string());
                    }
                }
            }
        }
        out
    }
}

fn decode(bytes: &[u8]) -> Option<DynamicImage> {
    let reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    let (w, h) = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?.into_dimensions().ok()?;
    if w as u64 * h as u64 > MAX_PIXELS {
        return None;
    }
    let mut decoder = reader.into_decoder().ok()?;
    let orientation = decoder.orientation().ok();
    let mut im = DynamicImage::from_decoder(decoder).ok()?;
    if let Some(o) = orientation {
        im.apply_orientation(o);
    }
    Some(im)
}

/// Decode, turn upright (EXIF), shrink to 320 px and encode as WebP (q75).
pub fn render(bytes: &[u8]) -> Option<Vec<u8>> {
    let im = decode(bytes)?;
    let (w, h) = im.dimensions();
    let im = if w > THUMB_PX || h > THUMB_PX { im.resize(THUMB_PX, THUMB_PX, image::imageops::FilterType::CatmullRom) } else { im };
    let (w, h) = im.dimensions();
    let out = if im.color().has_alpha() {
        let px = im.to_rgba8();
        webp::Encoder::from_rgba(px.as_raw(), w, h).encode(75.0).to_vec()
    } else {
        let px = im.to_rgb8();
        webp::Encoder::from_rgb(px.as_raw(), w, h).encode(75.0).to_vec()
    };
    Some(out)
}

/// When a photo was taken, from EXIF DateTimeOriginal (or DateTime), using
/// OffsetTimeOriginal when present, else this PC's time zone.
pub fn taken_at(path: &Path) -> Option<f64> {
    let f = fs::File::open(path).ok()?;
    let mut r = std::io::BufReader::new(f);
    let ex = exif::Reader::new().read_from_container(&mut r).ok()?;
    let field_str = |tag: exif::Tag, ifd: exif::In| -> Option<String> {
        let f = ex.get_field(tag, ifd)?;
        match &f.value {
            exif::Value::Ascii(v) => v.first().map(|s| String::from_utf8_lossy(s).trim().to_string()),
            _ => None,
        }
    };
    let raw = field_str(exif::Tag::DateTimeOriginal, exif::In::PRIMARY).or_else(|| field_str(exif::Tag::DateTime, exif::In::PRIMARY))?;
    let offset = field_str(exif::Tag::OffsetTimeOriginal, exif::In::PRIMARY);
    parse_exif_time(&raw, offset.as_deref())
}

pub fn parse_exif_time(raw: &str, offset: Option<&str>) -> Option<f64> {
    use chrono::{FixedOffset, Local, NaiveDate, TimeZone};
    let b = raw.as_bytes();
    if b.len() < 19 || b[4] != b':' || b[7] != b':' || b[10] != b' ' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let n = |r: std::ops::Range<usize>| raw.get(r).and_then(|s| s.parse::<u32>().ok());
    let dt = NaiveDate::from_ymd_opt(n(0..4)? as i32, n(5..7)?, n(8..10)?)?.and_hms_opt(n(11..13)?, n(14..16)?, n(17..19)?)?;
    let ts = match offset.map(|o| o.trim()).filter(|o| o.len() == 6 && (o.starts_with('+') || o.starts_with('-')) && &o[3..4] == ":") {
        Some(o) => {
            let secs = (o[1..3].parse::<i32>().ok()? * 3600) + o[4..6].parse::<i32>().ok()? * 60;
            let off = if o.starts_with('-') { FixedOffset::west_opt(secs)? } else { FixedOffset::east_opt(secs)? };
            off.from_local_datetime(&dt).single()?.timestamp()
        }
        None => Local.from_local_datetime(&dt).earliest()?.timestamp(),
    } as f64;
    (ts > 0.0 && ts < 4_102_444_800.0).then_some(ts)
}
