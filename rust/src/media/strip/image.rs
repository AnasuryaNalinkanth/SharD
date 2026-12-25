//! Picture formats that are written again without their metadata.

use std::io::Cursor;

use super::{be, le, tiff, Outcome};

pub const PNG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

// --- JPEG ------------------------------------------------------------------------

/// Kept: JFIF, colour profile, Adobe colour marker and the picture itself.
/// Everything after the picture goes (previews, HDR gain maps, the maker's
/// data), except the clip of a motion photo, which is cleaned as a video.
pub fn jpeg(b: &[u8]) -> Option<Vec<u8>> {
    let mut out = vec![0xff, 0xd8];
    let mut exif: Option<&[u8]> = None;
    let mut exif_at = 2; // after JFIF, which has to come first
    let mut i = 2;
    let end = loop {
        if *b.get(i)? != 0xff {
            return None;
        }
        while b.get(i + 1) == Some(&0xff) {
            i += 1;
        }
        let m = *b.get(i + 1)?;
        if m == 0xd9 {
            out.extend([0xff, 0xd9]);
            break i + 2;
        }
        if m == 0x01 || (0xd0..=0xd7).contains(&m) {
            out.extend([0xff, m]);
            i += 2;
            continue;
        }
        let len = be(b.get(i + 2..i + 4)?) as usize;
        let seg = b.get(i..i + 2 + len)?;
        let data = seg.get(4..)?;
        i += seg.len();
        match m {
            0xe0 if data.starts_with(b"JFIF\0") && data.len() >= 14 => {
                out.extend([0xff, 0xe0, 0, 16]);
                out.extend(&data[..12]);
                out.extend([0, 0]); // no thumbnail
                exif_at = out.len();
            }
            0xe1 if data.starts_with(b"Exif\0") => exif = exif.or(data.get(6..)),
            0xe2 if data.starts_with(b"ICC_PROFILE\0") => out.extend(seg),
            0xee if data.starts_with(b"Adobe") => out.extend(seg),
            0xe0..=0xef | 0xfe => {}
            0xda => {
                out.extend(seg);
                let from = i;
                // picture data runs to the next marker that isn't part of it
                while let Some(p) = b[i..].iter().position(|x| *x == 0xff) {
                    i += p;
                    match b.get(i + 1) {
                        Some(0x00 | 0xd0..=0xd7) => i += 2,
                        Some(0xff) => i += 1,
                        _ => break,
                    }
                }
                if b.get(i) != Some(&0xff) || i + 1 >= b.len() {
                    out.extend(&b[from..]); // cut short: it ends inside the picture
                    break b.len();
                }
                out.extend(&b[from..i]);
            }
            _ => out.extend(seg),
        }
    };
    if let Some(t) = tiff::only_orientation(exif) {
        let seg = segment(0xe1, &[b"Exif\0\0".as_slice(), &t].concat());
        out.splice(exif_at..exif_at, seg.iter().copied());
        exif_at += seg.len();
    }
    if let Some(clip) = motion_clip(&b[end..]) {
        let mut clip = Cursor::new(clip.to_vec());
        let n = clip.get_ref().len() as u64;
        if super::bmff::clean(&mut clip, n).ok()? == Outcome::Kept {
            return None;
        }
        let clip = clip.into_inner();
        let xmp = [b"http://ns.adobe.com/xap/1.0/\0".as_slice(), motion_xmp(clip.len()).as_bytes()].concat();
        out.splice(exif_at..exif_at, segment(0xe1, &xmp));
        out.extend(clip);
    }
    Some(out)
}

fn segment(marker: u8, data: &[u8]) -> Vec<u8> {
    [&[0xff, marker][..], &(data.len() as u16 + 2).to_be_bytes(), data].concat()
}

/// The MP4 that Google and Samsung phones append to a motion photo.
fn motion_clip(rest: &[u8]) -> Option<&[u8]> {
    let ftyp = rest.windows(4).position(|w| w == b"ftyp").filter(|p| *p >= 4)?;
    let clip = &rest[ftyp - 4..];
    let mut end = 0;
    let mut moov = false;
    while let Some(h) = clip.get(end..end + 8) {
        let n = match be(&h[..4]) {
            1 => be(clip.get(end + 8..end + 16)?),
            n => n,
        };
        // Samsung's own index comes after the last box
        if n < 8 || n > (clip.len() - end) as u64 || !h[4..].iter().all(|c| c.is_ascii_graphic() || *c == b' ') {
            break;
        }
        moov |= &h[4..] == b"moov";
        end += n as usize;
    }
    moov.then(|| &clip[..end])
}

/// Without this note no gallery knows that a clip follows the picture.
fn motion_xmp(clip: usize) -> String {
    format!(
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:GCamera="http://ns.google.com/photos/1.0/camera/" xmlns:Container="http://ns.google.com/photos/1.0/container/" xmlns:Item="http://ns.google.com/photos/1.0/container/item/" GCamera:MotionPhoto="1" GCamera:MotionPhotoVersion="1" GCamera:MicroVideo="1" GCamera:MicroVideoVersion="1" GCamera:MicroVideoOffset="{clip}"><Container:Directory><rdf:Seq><rdf:li rdf:parseType="Resource"><Container:Item Item:Mime="image/jpeg" Item:Semantic="Primary"/></rdf:li><rdf:li rdf:parseType="Resource"><Container:Item Item:Mime="video/mp4" Item:Semantic="MotionPhoto" Item:Length="{clip}"/></rdf:li></rdf:Seq></Container:Directory></rdf:Description></rdf:RDF></x:xmpmeta>"#
    )
}

// --- PNG -------------------------------------------------------------------------

/// Side chunks that change how the picture looks.
const PNG_KEEP: [&[u8; 4]; 15] = [
    b"tRNS", b"gAMA", b"cHRM", b"sRGB", b"iCCP", b"cICP", b"mDCV", b"cLLI", b"sBIT", b"bKGD", b"pHYs", b"sPLT", b"acTL", b"fcTL", b"fdAT",
];

pub fn png(b: &[u8]) -> Option<Vec<u8>> {
    let mut out = PNG.to_vec();
    let mut exif = None;
    let mut i = 8;
    loop {
        let n = be(b.get(i..i + 4)?) as usize;
        let chunk = b.get(i..i.checked_add(n)?.checked_add(12)?)?;
        let kind: &[u8; 4] = chunk[4..8].try_into().ok()?;
        i += chunk.len();
        if kind == b"eXIf" {
            exif = Some(&chunk[8..8 + n]);
        }
        // a capital first letter: the picture can't be drawn without it
        if kind[0].is_ascii_uppercase() || PNG_KEEP.contains(&kind) {
            if kind == b"IEND" {
                if let Some(t) = tiff::only_orientation(exif) {
                    let body = [b"eXIf".as_slice(), &t].concat();
                    out.extend((t.len() as u32).to_be_bytes());
                    out.extend(&body);
                    out.extend(crc32(&body).to_be_bytes());
                }
                out.extend(chunk);
                return Some(out);
            }
            out.extend(chunk);
        }
    }
}

fn crc32(b: &[u8]) -> u32 {
    !b.iter().fold(!0u32, |c, x| (0..8).fold(c ^ u32::from(*x), |c, _| if c & 1 == 1 { c >> 1 ^ 0xedb8_8320 } else { c >> 1 }))
}

// --- GIF -------------------------------------------------------------------------

pub fn gif(b: &[u8]) -> Option<Vec<u8>> {
    let colours = |flags: u8| if flags & 0x80 != 0 { 3 << ((flags & 7) + 1) } else { 0 };
    let blocks_end = |mut i: usize| -> Option<usize> {
        loop {
            let n = *b.get(i)? as usize;
            i += n + 1;
            if n == 0 {
                return Some(i);
            }
        }
    };
    let mut i = 13 + colours(*b.get(10)?);
    let mut out = b.get(..i)?.to_vec();
    loop {
        let (end, keep) = match *b.get(i)? {
            0x3b => {
                out.push(0x3b);
                return Some(out);
            }
            0x2c => (blocks_end(i + 11 + colours(*b.get(i + 9)?))?, true),
            0x21 => {
                let end = blocks_end(i + 2)?;
                let keep = match b[i + 1] {
                    0xfe => false, // comment
                    // looping and the colour profile; not XMP
                    0xff => b.get(i + 3..i + 14).is_some_and(|a| a == b"NETSCAPE2.0" || a == b"ANIMEXTS1.0" || a == b"ICCRGBG1012"),
                    _ => true,
                };
                (end, keep)
            }
            _ => return None,
        };
        if keep {
            out.extend(b.get(i..end)?);
        }
        i = end;
    }
}

// --- WebP ------------------------------------------------------------------------

pub fn webp(b: &[u8]) -> Option<Vec<u8>> {
    const EXIF_FLAG: u8 = 0x08;
    const XMP_FLAG: u8 = 0x04;
    let end = (le(b.get(4..8)?) as usize).checked_add(8).filter(|e| *e <= b.len())?;
    let mut out = b[..12].to_vec();
    let mut exif = None;
    let mut flags_at = None;
    let mut i = 12;
    while i + 8 <= end {
        let n = le(&b[i + 4..i + 8]) as usize;
        let body = b.get(i + 8..(i + 8).checked_add(n)?)?;
        match &b[i..i + 4] {
            b"EXIF" => exif = Some(body.strip_prefix(b"Exif\0\0").unwrap_or(body)),
            b"VP8 " | b"VP8L" | b"VP8X" | b"ALPH" | b"ANIM" | b"ANMF" | b"ICCP" => {
                if &b[i..i + 4] == b"VP8X" {
                    flags_at = Some(out.len() + 8);
                }
                riff_chunk(&mut out, &b[i..i + 4], body);
            }
            _ => {}
        }
        i += 8 + n + (n & 1);
    }
    if let Some(at) = flags_at {
        let f = out.get_mut(at)?;
        *f &= !(EXIF_FLAG | XMP_FLAG);
        if let Some(t) = tiff::only_orientation(exif) {
            *f |= EXIF_FLAG;
            riff_chunk(&mut out, b"EXIF", &t);
        }
    }
    let size = (out.len() as u32 - 8).to_le_bytes();
    out[4..8].copy_from_slice(&size);
    Some(out)
}

fn riff_chunk(out: &mut Vec<u8>, kind: &[u8], body: &[u8]) {
    out.extend(kind);
    out.extend((body.len() as u32).to_le_bytes());
    out.extend(body);
    if body.len() & 1 == 1 {
        out.push(0);
    }
}
