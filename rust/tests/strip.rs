//! Photos and videos lose their metadata before they are encrypted, and
//! nothing else about them changes.

mod common;

use std::io::Cursor;
use std::path::Path;

use common::*;
use serde_json::{json, Value};
use shard::media::strip::{applies, strip_file, video_taken_at, Outcome};

const SECRET: &[u8] = b"SECRET";

fn has(b: &[u8], what: &[u8]) -> bool {
    b.windows(what.len()).any(|w| w == what)
}

fn picture() -> image::DynamicImage {
    image::RgbImage::from_fn(48, 32, |x, y| image::Rgb([(x * 5) as u8, (y * 7) as u8, 90])).into()
}

fn encoded(f: image::ImageFormat) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    picture().write_to(&mut out, f).unwrap();
    out.into_inner()
}

fn pixels(b: &[u8]) -> Vec<u8> {
    image::load_from_memory(b).unwrap().to_rgb8().into_raw()
}

/// TIFF block: orientation 6, a date, an artist and a GPS table.
fn exif() -> Vec<u8> {
    let entry = |tag: u16, ty: u16, count: u32, val: u32| [&tag.to_le_bytes()[..], &ty.to_le_bytes(), &count.to_le_bytes(), &val.to_le_bytes()].concat();
    let data = 8 + 2 + 4 * 12 + 4;
    let mut t = b"II\x2a\0\x08\0\0\0\x04\0".to_vec();
    t.extend(entry(0x0112, 3, 1, 6));
    t.extend(entry(0x0132, 2, 20, data));
    t.extend(entry(0x013b, 2, 12, data + 20));
    t.extend(entry(0x8825, 4, 1, data + 32));
    t.extend([0; 4]);
    t.extend(b"2023:05:06 07:08:09\0SECRETartist");
    t.extend(1u16.to_le_bytes());
    t.extend(entry(0x001d, 2, 11, data + 32 + 18));
    t.extend([0; 4]);
    t.extend(b"SECRETdate\0");
    t
}

/// Clean `b` twice: the second time has to change nothing.
fn clean(name: &str, b: &[u8]) -> (Outcome, Vec<u8>) {
    let d = tempfile::tempdir().unwrap();
    let p = write(d.path(), "x", b);
    let first = strip_file(&p, name).unwrap();
    let out = std::fs::read(&p).unwrap();
    let again = strip_file(&p, name).unwrap();
    assert!(again == Outcome::Clean || again == first, "{name}: {again:?} the second time");
    assert_eq!(std::fs::read(&p).unwrap(), out, "{name}: cleaning again changed it");
    (first, out)
}

fn orientation(b: &[u8]) -> u32 {
    let e = exif::Reader::new().read_from_container(&mut Cursor::new(b)).unwrap();
    assert_eq!(e.fields().count(), 1, "only the orientation stays");
    e.get_field(exif::Tag::Orientation, exif::In::PRIMARY).unwrap().value.get_uint(0).unwrap()
}

fn segment(marker: u8, data: &[u8]) -> Vec<u8> {
    [&[0xff, marker][..], &(data.len() as u16 + 2).to_be_bytes(), data].concat()
}

fn jpeg_with_everything() -> Vec<u8> {
    let plain = encoded(image::ImageFormat::Jpeg);
    [
        &plain[..2],
        &segment(0xe1, &[b"Exif\0\0".as_slice(), &exif()].concat()),
        &segment(0xe1, b"http://ns.adobe.com/xap/1.0/\0SECRET"),
        &segment(0xe2, b"ICC_PROFILE\0\x01\x01colours"),
        &segment(0xe2, b"MPF\0SECRET"),
        &segment(0xed, b"Photoshop 3.0\0SECRET"),
        &segment(0xfe, b"SECRET comment"),
        &plain[2..],
        b"SECRET after the picture",
    ]
    .concat()
}

#[test]
fn jpeg() {
    let b = jpeg_with_everything();
    let (o, out) = clean("a.jpg", &b);
    assert_eq!(o, Outcome::Removed);
    assert!(!has(&out, SECRET) && !has(&out, b"2023:05"));
    assert!(has(&out, b"ICC_PROFILE\0\x01\x01colours"), "colours stay");
    assert_eq!(orientation(&out), 6);
    assert_eq!(pixels(&out), pixels(&b));
    let plain = encoded(image::ImageFormat::Jpeg);
    assert_eq!(clean("a.jpg", &plain), (Outcome::Clean, plain.clone()));
    // cut short in the middle of the picture: still cleaned, nothing lost
    let (o, out) = clean("a.jpg", &b[..b.len() - 200]);
    assert!(o == Outcome::Removed && !has(&out, SECRET));
    let (o, out) = clean("a.jpg", b"\xff\xd8\xff\xe1\x20\x00Exif");
    assert_eq!((o, out.as_slice()), (Outcome::Kept, b"\xff\xd8\xff\xe1\x20\x00Exif".as_slice()));
}

#[test]
fn motion_photo_keeps_its_clip() {
    let b = [jpeg_with_everything(), movie(false)].concat();
    let (o, out) = clean("a.jpg", &b);
    assert_eq!(o, Outcome::Removed);
    assert!(!has(&out, SECRET));
    assert!(has(&out, b"PICTURE DATA") && has(&out, b"GCamera:MotionPhoto=\"1\""));
    let clip = movie(false).len();
    assert_eq!(&out[out.len() - clip + 4..][..4], b"ftyp", "the clip is where the note says");
    assert!(has(&out, format!("MicroVideoOffset=\"{clip}\"").as_bytes()));
}

#[test]
fn png() {
    let plain = encoded(image::ImageFormat::Png);
    let chunk = |kind: &[u8], data: &[u8]| [&(data.len() as u32).to_be_bytes()[..], kind, data, &[0; 4]].concat();
    // after the header chunk (8 + 25 bytes)
    let b = [&plain[..33], &chunk(b"tEXt", b"Author\0SECRET"), &chunk(b"iTXt", b"XML:com.adobe.xmp\0\0\0\0\0SECRET"), &chunk(b"tIME", &[7, 231, 5, 6, 7, 8, 9]), &chunk(b"eXIf", &exif()), &plain[33..], SECRET].concat();
    let (o, out) = clean("a.png", &b);
    assert_eq!(o, Outcome::Removed);
    assert!(!has(&out, SECRET) && !has(&out, b"tIME"));
    assert_eq!(orientation(&out), 6);
    assert_eq!(pixels(&out), pixels(&plain));
    assert_eq!(clean("a.png", &plain), (Outcome::Clean, plain.clone()));
}

#[test]
fn gif_and_webp() {
    let plain = encoded(image::ImageFormat::Gif);
    let end = plain.len() - 1;
    let b = [&plain[..end], b"\x21\xfe\x06SECRET\0", b"\x21\xff\x0bXMP DataXMP\x06SECRET\0", b"\x21\xff\x0bNETSCAPE2.0\x03\x01\0\0\0", b"\x3b"].concat();
    let (o, out) = clean("a.gif", &b);
    assert!(o == Outcome::Removed && !has(&out, SECRET) && has(&out, b"NETSCAPE2.0"));
    assert_eq!(pixels(&out), pixels(&plain));

    let simple = encoded(image::ImageFormat::WebP);
    let chunk = |kind: &[u8], d: &[u8]| {
        let mut c = [kind, &(d.len() as u32).to_le_bytes(), d].concat();
        c.resize(c.len() + (d.len() & 1), 0);
        c
    };
    let body = [&b"WEBP"[..], &chunk(b"VP8X", &[0x0c, 0, 0, 0, 47, 0, 0, 31, 0, 0]), &simple[12..], &chunk(b"EXIF", &exif()), &chunk(b"XMP ", SECRET)].concat();
    let (o, out) = clean("a.webp", &chunk(b"RIFF", &body));
    assert!(o == Outcome::Removed && !has(&out, SECRET));
    assert_eq!(out[20], 0x08, "marked as having EXIF, not XMP");
    assert_eq!(u32::from_le_bytes(out[4..8].try_into().unwrap()) as usize, out.len() - 8);
    assert_eq!(orientation(&out), 6);
    assert_eq!(pixels(&out), pixels(&simple));
}

#[test]
fn tiff_and_raw() {
    let (o, out) = clean("a.tif", &exif());
    assert!(o == Outcome::Removed && !has(&out, SECRET) && out.len() == exif().len());
    assert_eq!(orientation(&out), 6);
    // a raw photo keeps what it is developed with, and SharD says so
    let (o, out) = clean("a.nef", &exif());
    assert!(o == Outcome::Partly && !has(&out, SECRET) && !has(&out, b"2023:05"));
}

// --- videos ----------------------------------------------------------------------------------

fn bx(kind: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
    let d = parts.concat();
    [&(d.len() as u32 + 8).to_be_bytes()[..], kind, &d].concat()
}

/// A film track and a GPS track (as in GoPro and iPhone videos), a place, a
/// date (2023-05-06 07:08:09 UTC), XMP and, with `extra`, the maker's box.
fn movie(extra: bool) -> Vec<u8> {
    let date = (1_683_356_889u32 + 2_082_844_800).to_be_bytes();
    let ftyp = bx(b"ftyp", &[b"mp42\0\0\0\0mp42"]);
    let mdat = bx(b"mdat", &[b"PICTURE DATA", b"SECRETgps1", b"MORE PICTURE", b"SECRETgps2"]);
    let at = ftyp.len() as u32 + 8;
    let track = |handler: &[u8; 4], name: &[u8], offsets: [u32; 2], size: u32| {
        let n = |v: u32| v.to_be_bytes();
        let stbl = bx(
            b"stbl",
            &[
                &bx(b"stsc", &[&n(0), &n(1), &n(1), &n(1), &n(1)]),
                &bx(b"stsz", &[&n(0), &n(size), &n(2)]),
                &bx(b"stco", &[&n(0), &n(2), &n(offsets[0]), &n(offsets[1])]),
            ],
        );
        let hdlr = bx(b"hdlr", &[&[0; 8], handler, &[0; 12], name, &[0]]);
        let mdhd = bx(b"mdhd", &[&[0; 4], &date, &date, &[0; 12]]);
        bx(b"trak", &[&bx(b"tkhd", &[&[0; 4], &date, &date, &[0; 72]]), &bx(b"mdia", &[&mdhd, &hdlr, &bx(b"minf", &[&stbl])]), &bx(b"udta", &[SECRET])])
    };
    let moov = bx(
        b"moov",
        &[
            &bx(b"mvhd", &[&[0; 4], &date, &date, &[0; 88]]),
            &track(b"vide", b"SECRET camera", [at, at + 22], 12),
            &track(b"meta", b"SECRET camera", [at + 12, at + 34], 10),
            &bx(b"udta", &[&bx(b"\xa9xyz", &[b"\0\x06\0\0SECRET"])]),
            &bx(b"meta", &[SECRET]),
        ],
    );
    let xmp = bx(b"uuid", &[&[0xbe; 16], SECRET]);
    let maker = if extra { [bx(b"sefd", &[SECRET]), b"SECRETtrailer".to_vec()].concat() } else { vec![] };
    [ftyp, mdat, moov, xmp, maker].concat()
}

#[test]
fn mp4() {
    let b = movie(true);
    let d = tempfile::tempdir().unwrap();
    assert_eq!(video_taken_at(&write(d.path(), "v", &b)), Some(1_683_356_889.0));
    let (o, out) = clean("a.mp4", &b);
    assert_eq!(o, Outcome::Removed);
    assert_eq!(out.len(), b.len(), "nothing moves");
    assert!(!has(&out, SECRET), "place, GPS track, names, XMP and what follows the film");
    assert!(has(&out, b"PICTURE DATA") && has(&out, b"MORE PICTURE"));
    assert_eq!(video_taken_at(&write(d.path(), "v", &out)), None);
    assert_eq!(out.windows(4).filter(|w| w == b"trak").count(), 1);
    // no moov yet: a damaged file is stored as it is
    let half = &b[..60];
    assert_eq!(clean("a.mp4", half), (Outcome::Kept, half.to_vec()));
}

#[test]
fn heic() {
    let n16 = |v: u16| v.to_be_bytes();
    let n32 = |v: u32| v.to_be_bytes();
    let block = [&[0; 4][..], &exif()].concat();
    let build = |at: u32| {
        let infe = |id: u16, kind: &[u8; 4]| bx(b"infe", &[&[2, 0, 0, 0], &n16(id), &[0, 0], kind, &[0]]);
        let iinf = bx(b"iinf", &[&[0; 4], &n16(3), &infe(1, b"hvc1"), &infe(2, b"Exif"), &infe(3, b"mime")]);
        let loc = |id: u16, off: u32, len: usize| [&n16(id)[..], &[0, 0], &n16(1), &n32(off), &n32(len as u32)].concat();
        let iloc = bx(b"iloc", &[&[0; 4], &[0x44, 0x00], &n16(3), &loc(1, at, 12), &loc(2, at + 12, block.len()), &loc(3, at + 12 + block.len() as u32, 6)]);
        [bx(b"ftyp", &[b"heic\0\0\0\0mif1heic"]), bx(b"meta", &[&[0; 4], &iinf, &iloc])].concat()
    };
    let at = build(0).len() as u32 + 8;
    let b = [build(at), bx(b"mdat", &[b"PICTURE DATA", &block, SECRET])].concat();
    let (o, out) = clean("a.heic", &b);
    assert_eq!(o, Outcome::Removed);
    assert!(!has(&out, SECRET) && !has(&out, b"2023:05") && has(&out, b"PICTURE DATA") && out.len() == b.len());
}

#[test]
fn mkv() {
    let el = |id: &[u8], d: &[u8]| [id, &(1u64 << 56 | d.len() as u64).to_be_bytes(), d].concat();
    let date = ((1_683_356_889i64 - 978_307_200) * 1_000_000_000).to_be_bytes();
    let info = el(&[0x15, 0x49, 0xa9, 0x66], &[el(&[0x7b, 0xa9], SECRET), el(&[0x44, 0x61], &date), el(&[0x57, 0x41], SECRET)].concat());
    let cluster = |d: &[u8]| el(&[0x1f, 0x43, 0xb6, 0x75], &el(&[0xa3], d));
    let tags = el(&[0x12, 0x54, 0xc3, 0x67], &[SECRET; 50].concat());
    let head = el(&[0x1a, 0x45, 0xdf, 0xa3], &[]);
    let known = [head.clone(), el(&[0x18, 0x53, 0x80, 0x67], &[info.clone(), cluster(b"PICTURE"), tags.clone()].concat())].concat();
    // a live recording doesn't know its sizes
    let live = [&head[..], &[0x18, 0x53, 0x80, 0x67, 0xff], &info, &[0x1f, 0x43, 0xb6, 0x75, 0xff], &el(&[0xa3], b"PICTURE"), &tags].concat();
    for b in [known, live] {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(video_taken_at(&write(d.path(), "v", &b)), Some(1_683_356_889.0));
        let (o, out) = clean("a.mkv", &b);
        assert_eq!(o, Outcome::Removed);
        assert!(!has(&out, SECRET) && has(&out, b"PICTURE") && out.len() == b.len());
        assert_eq!(video_taken_at(&write(d.path(), "v", &out)), None);
    }
}

#[test]
fn avi() {
    let ck = |kind: &[u8], d: &[u8]| [kind, &(d.len() as u32).to_le_bytes(), d].concat();
    let b = ck(b"RIFF", &[&b"AVI "[..], &ck(b"LIST", &[&b"hdrl"[..], &ck(b"IDIT", b"SECRET")].concat()), &ck(b"LIST", b"INFOSECRET"), &ck(b"LIST", b"moviPICTURE!")].concat());
    let (o, out) = clean("a.avi", &b);
    assert!(o == Outcome::Removed && !has(&out, SECRET) && has(&out, b"moviPICTURE!") && out.len() == b.len());
}

#[test]
fn only_photos_and_videos() {
    assert!(applies("a.JPG") && applies("b.mov") && applies("c.heic") && applies("d.CR3") && applies("e.mkv"));
    assert!(!applies("song.mp3") && !applies("song.m4a") && !applies("notes.txt") && !applies("report.pdf"));
    for (name, b) in [("a.ts", &b"export const a = 1\n"[..]), ("a.bmp", b"BM\0\0")] {
        assert_eq!(clean(name, b), (Outcome::Clean, b.to_vec()));
    }
    assert_eq!(clean("a.svg", b"<svg/>").0, Outcome::Kept);
}

// --- in the app ------------------------------------------------------------------------------

async fn stored(s: &Server, f: &Value) -> Vec<u8> {
    s.get(&format!("/api/files/{}/content", f["id"].as_str().unwrap())).send().await.unwrap().bytes().await.unwrap().to_vec()
}

async fn app(root: &Path) -> Server {
    let f = FakeDiscord::start().await;
    pc(&f, root).await
}

#[tokio::test(flavor = "multi_thread")]
async fn uploads_are_cleaned_and_keep_their_date() {
    let d = tempfile::tempdir().unwrap();
    let s = app(d.path()).await;
    let photo = upload(&s, "p.jpg", &jpeg_with_everything(), "").await;
    let film = upload(&s, "v.mp4", &movie(true), "").await;
    for f in [&photo, &film] {
        assert!(!has(&stored(&s, f).await, SECRET), "{f}");
        assert!(f["taken_at"].as_str().unwrap().starts_with("2023-05-0"), "{f}");
    }

    // the way the window uploads: in the background
    let (code, job) = s.json(s.post("/api/files?name=q.jpg&background=1").body(jpeg_with_everything())).await;
    assert_eq!(code, 202, "{job}");
    let lib = s.state.library().unwrap();
    lib.transfers.start();
    assert!(lib.transfers.wait_idle(std::time::Duration::from_secs(20)).await);
    let j = lib.transfers.job(job["id"].as_str().unwrap()).unwrap();
    assert_eq!((j.state.as_str(), j.metadata.as_str()), ("done", "removed"));
    let q = s.json(s.get(&format!("/api/files/{}", j.file_id))).await.1;
    let b = stored(&s, &q).await;
    assert!(!has(&b, SECRET) && b.len() as u64 == j.size && q["taken_at"] == photo["taken_at"], "{q}");

    // music keeps its tags, and the switch turns it all off
    let song = upload(&s, "a.mp3", b"ID3SECRET", "").await;
    assert!(has(&stored(&s, &song).await, SECRET));
    assert_eq!(s.json(s.get("/api/settings/privacy")).await.1, json!({"strip_metadata": true}));
    assert_eq!(s.json(s.put("/api/settings/privacy").json(&json!({"strip_metadata": false}))).await.0, 200);
    assert_eq!(s.json(s.get("/api/settings/privacy")).await.1, json!({"strip_metadata": false}));
    let raw = upload(&s, "r.jpg", &jpeg_with_everything(), "").await;
    assert_eq!(stored(&s, &raw).await, jpeg_with_everything());
}

#[tokio::test(flavor = "multi_thread")]
async fn folder_sync_cleans_its_copy_only() {
    let d = tempfile::tempdir().unwrap();
    let lib = local_library(&d.path().join("lib"));
    let mine = d.path().join("mine");
    std::fs::create_dir(&mine).unwrap();
    let p = write(&mine, "p.jpg", &jpeg_with_everything());
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
    std::fs::File::options().write(true).open(&p).unwrap().set_modified(old).unwrap();
    let sid = lib.sync.add(mine.to_str().unwrap()).await.unwrap()["id"].as_str().unwrap().to_string();
    lib.transfers.start();
    assert_eq!(lib.sync.scan(&sid).await.unwrap(), (1, 0));
    assert!(lib.transfers.wait_idle(std::time::Duration::from_secs(20)).await);
    assert_eq!(std::fs::read(&p).unwrap(), jpeg_with_everything(), "the person's own file is untouched");
    let f = lib.list().remove(0);
    let out = d.path().join("out.jpg");
    lib.engine.restore_file(&f.id, &out, false, None).await.unwrap();
    assert!(!has(&std::fs::read(&out).unwrap(), SECRET) && f.taken_at.is_some());
    assert_eq!(lib.sync.scan(&sid).await.unwrap(), (0, 0), "a cleaned file is not a changed file");
}
