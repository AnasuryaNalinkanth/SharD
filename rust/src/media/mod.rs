//! Music and video features: tags and running time for the music library
//! (kept in each file's manifest, so they travel with the file-list backup),
//! cover art (the file's thumbnail), playlists, and YouTube import through
//! yt-dlp (`ytdlp`).

pub mod shrink;
pub mod strip;
pub mod tags;
pub mod ytdlp;

use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use bytes::Bytes;
use serde_json::{json, Value};

use crate::engine::streaming::RangeReader;
use crate::library::{guess_mime, Library};
use crate::manifest::MediaTags;
use tags::{Source, Tags};

/// Bump to make a library scan read older files again.
pub const READER_VERSION: u32 = 1;
/// A scan reads at most this many pieces of one stored file.
pub const SCAN_MAX_PIECES: usize = 6;

pub fn to_media(t: &Tags) -> MediaTags {
    MediaTags {
        title: t.title.clone(),
        artist: t.artist.clone(),
        album: t.album.clone(),
        album_artist: t.album_artist.clone(),
        genre: t.genre.clone(),
        track: t.track,
        disc: t.disc,
        year: t.year,
        duration: (t.duration * 1000.0).round() / 1000.0,
        v: READER_VERSION,
    }
}

/// What an import knows wins over what the file says (YouTube files often
/// carry no album or track number); the file's running time stays.
pub fn merge_hint(m: &mut MediaTags, h: MediaTags) {
    for (to, from) in [(&mut m.title, h.title), (&mut m.artist, h.artist), (&mut m.album, h.album), (&mut m.album_artist, h.album_artist), (&mut m.genre, h.genre)] {
        if !from.is_empty() {
            *to = from;
        }
    }
    for (to, from) in [(&mut m.track, h.track), (&mut m.disc, h.disc), (&mut m.year, h.year)] {
        if from != 0 {
            *to = from;
        }
    }
}

/// A stored file read piece by piece (on a blocking thread), remembering
/// the last piece so the small reads of a tag parser don't refetch it.
struct StoredSource {
    reader: RangeReader,
    rt: tokio::runtime::Handle,
    memo: Vec<(u64, Bytes)>,
    fetched: usize,
}

impl Source for StoredSource {
    fn size(&self) -> u64 {
        self.reader.size()
    }

    fn read_at(&mut self, offset: u64, len: usize) -> Option<Vec<u8>> {
        let size = self.size();
        if offset >= size {
            return Some(Vec::new());
        }
        let end = (offset + len as u64).min(size);
        let cs = self.reader.manifest.chunk_size;
        let mut out = Vec::with_capacity((end - offset) as usize);
        let mut pos = offset;
        while pos < end {
            let seq = pos / cs;
            let piece = match self.memo.iter().find(|(s, _)| *s == seq) {
                Some((_, p)) => p.clone(),
                None => {
                    if self.fetched >= SCAN_MAX_PIECES {
                        return None;
                    }
                    self.fetched += 1;
                    let p = self.rt.block_on(self.reader.piece_uncached(seq)).ok()?;
                    self.memo.push((seq, p.clone()));
                    if self.memo.len() > 2 {
                        self.memo.remove(0);
                    }
                    p
                }
            };
            let lo = (pos - seq * cs) as usize;
            let hi = ((end - seq * cs) as usize).min(piece.len());
            if lo >= hi {
                break;
            }
            out.extend_from_slice(&piece[lo..hi]);
            pos = seq * cs + hi as u64;
        }
        Some(out)
    }
}

/// A square cover from a picture (YouTube thumbnails are 16:9 with the
/// album art in the middle).
pub fn square(bytes: &[u8]) -> Option<Vec<u8>> {
    use image::GenericImageView;
    let (w, h) = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?.into_dimensions().ok()?;
    if w as u64 * h as u64 > crate::library::thumbnails::MAX_PIXELS {
        return None;
    }
    let im = image::load_from_memory(bytes).ok()?;
    let (w, h) = im.dimensions();
    let s = w.min(h);
    let im = im.crop_imm((w - s) / 2, (h - s) / 2, s, s);
    let mut out = Vec::new();
    im.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).ok()?;
    Some(out)
}

impl Library {
    fn apply_tags(&self, id: &str, t: &Tags) {
        let mut media = to_media(t);
        if let Some(h) = self.tag_hints.lock().unwrap().remove(id) {
            merge_hint(&mut media, h);
        }
        if let Err(e) = self.set_meta(id, |m| m.media = Some(media)) {
            crate::log_warn!("Could not save music tags for {id}: {e}");
        }
        if let Some(c) = &t.cover {
            if !self.thumbs.has(id) {
                self.thumbs.make(id, c);
            }
        }
    }

    /// At upload: read tags from the local file (nothing is fetched).
    pub async fn read_tags_from_file(&self, id: &str, source: &Path) {
        let src = source.to_path_buf();
        let t = crate::engine::cpu(move || match tags::FileSource::open(&src) {
            Ok(mut f) => tags::read(&mut f),
            Err(_) => Tags::default(),
        })
        .await;
        let me = self.arc();
        let fid = id.to_string();
        crate::engine::cpu(move || me.apply_tags(&fid, &t)).await;
    }

    fn needs_scan(&self, m: &crate::manifest::Manifest) -> bool {
        m.media.as_ref().is_none_or(|x| x.v < READER_VERSION) && guess_mime(&m.original_filename).starts_with("audio/")
    }

    /// Current (not trashed, not older-version) audio files as music tracks.
    pub fn music_tracks(&self) -> Vec<Value> {
        let items = self.store().select(&crate::manifest::FileFilter::current());
        let mut out = Vec::new();
        for (id, s) in &items {
            let m = &s.manifest;
            if !m.version_of.is_empty() || self.in_trash(m) || !guess_mime(&m.original_filename).starts_with("audio/") {
                continue;
            }
            let info = self.info(id, s, Some(0));
            let tg = m.media.clone().unwrap_or_default();
            let (ft, fa, ftrack) = tags::from_filename(&m.original_filename);
            out.push(json!({
                "id": id, "name": info.name, "mime": info.mime, "size": info.size, "created_at": info.created_at,
                "folder_id": info.folder_id, "path": info.path, "starred": info.starred, "has_thumbnail": info.has_thumbnail,
                "title": if tg.title.is_empty() { ft } else { tg.title },
                "artist": if tg.artist.is_empty() { fa } else { tg.artist },
                "album": tg.album, "album_artist": tg.album_artist, "genre": tg.genre,
                "track": if tg.track == 0 { ftrack } else { tg.track }, "disc": tg.disc, "year": tg.year,
                "duration": tg.duration, "scanned": m.media.is_some(),
            }));
        }
        out
    }

    pub fn music_pending(&self) -> usize {
        self.store().select(&crate::manifest::FileFilter::current()).iter().filter(|(_, s)| self.needs_scan(&s.manifest)).count()
    }

    /// Read tags of stored audio files that don't have them yet (files from
    /// before 0.7, or restored from a backup made before). One file at a
    /// time, in the background, only the pieces that hold the tags.
    pub fn scan_music(self: &Arc<Self>) {
        if self.music_scanning.swap(true, Ordering::SeqCst) {
            return;
        }
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            self.music_scanning.store(false, Ordering::SeqCst);
            return;
        };
        let me = self.clone();
        rt.spawn(async move {
            me.begin_deferred(); // one backup sync at the end, not one per file
            let todo: Vec<String> =
                me.store().select(&crate::manifest::FileFilter::current()).into_iter().filter(|(_, s)| me.needs_scan(&s.manifest)).map(|(id, _)| id).collect();
            for id in todo {
                let Ok(reader) = me.play_reader(&id) else { continue };
                let rt = tokio::runtime::Handle::current();
                let t = tokio::task::spawn_blocking(move || {
                    let mut src = StoredSource { reader, rt, memo: Vec::new(), fetched: 0 };
                    tags::read(&mut src)
                })
                .await
                .unwrap_or_default();
                let (me2, fid) = (me.clone(), id.clone());
                crate::engine::cpu(move || me2.apply_tags(&fid, &t)).await;
                me.backup_file(&id).await; // marked dirty while deferring
            }
            me.end_deferred();
            me.music_scanning.store(false, Ordering::SeqCst);
        });
    }

    pub fn playlist_value(&self, id: &str, with_tracks: bool) -> crate::error::Result<Value> {
        let p = self.playlists.get(id)?;
        let live: Vec<String> = p.files.iter().filter(|f| self.store().get(f).is_ok_and(|s| !self.in_trash(&s.manifest))).cloned().collect();
        let mut v = json!({"id": id, "name": p.name, "count": live.len(), "created_at": p.created_at, "updated_at": p.updated_at,
                           "cover": live.iter().find(|f| self.thumbs.has(f))});
        if with_tracks {
            v["tracks"] = json!(live);
        }
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn square_crop() {
        let im = image::RgbImage::from_pixel(64, 36, image::Rgb([200, 10, 10]));
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(im).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let sq = super::square(&png).unwrap();
        let back = image::load_from_memory(&sq).unwrap();
        assert_eq!((back.width(), back.height()), (36, 36));
    }
}
