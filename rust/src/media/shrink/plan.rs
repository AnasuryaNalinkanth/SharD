//! What a smaller copy of a video should look like: from its facts and the
//! person's wishes to a picture size, frame rate and bitrates. Only sums, so
//! the page can show it before anything is encoded.

use serde::{Deserialize, Serialize};

/// Heights (the shorter side) tried from the top when SharD may choose.
pub const STEPS: [u32; 8] = [2160, 1440, 1080, 720, 540, 480, 360, 240];
/// Aim a little under the limit: encoders don't hit a bitrate exactly.
const AIM: f64 = 0.985;
/// Below this a picture isn't worth looking at (bits per second).
const LEAST_VIDEO: f64 = 45_000.0;
const LEAST_AUDIO: f64 = 24_000.0;
const MOST_AUDIO: f64 = 128_000.0;

/// What ffprobe says about a video, already turned the right way up.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Source {
    pub bytes: u64,
    /// seconds
    pub duration: f64,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    /// FFmpeg's name: h264, hevc, av1, vp9...
    pub codec: String,
    pub video_bps: f64,
    pub audio: Option<Audio>,
    /// needs its colours brought down to a normal screen's
    pub hdr: bool,
    #[serde(skip)]
    pub video_stream: u64,
    #[serde(skip)]
    pub transfer: String,
    #[serde(skip)]
    pub pixels: String,
    /// colour matrix as the scale filter names it, "" for RGB
    #[serde(skip)]
    pub matrix: &'static str,
    #[serde(skip)]
    pub full_range: bool,
    #[serde(skip)]
    pub interlaced: bool,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Audio {
    #[serde(skip)]
    pub stream: u64,
    pub codec: String,
    pub bps: f64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct Wishes {
    /// the most bytes the copy may have; None: go by `quality`
    pub limit: Option<u64>,
    /// "high", "medium" or "low"
    pub quality: String,
    /// the shorter side; None: SharD chooses (as the video is, without a limit)
    pub side: Option<u32>,
    pub fps: Option<f64>,
    /// h264, h265 or av1
    pub codec: String,
    pub sound: bool,
    pub gpu: bool,
    /// cut to this part (seconds)
    pub start: Option<f64>,
    pub end: Option<f64>,
}

impl Default for Wishes {
    fn default() -> Self {
        Wishes { limit: None, quality: "medium".into(), side: None, fps: None, codec: "h264".into(), sound: true, gpu: true, start: None, end: None }
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Plan {
    /// it already fits: only the tags are taken out, nothing is encoded
    pub copy: bool,
    pub codec: String,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub start: f64,
    pub duration: f64,
    pub cut: bool,
    pub video_bps: f64,
    pub audio_bps: f64,
    /// never more than this many bytes; None: no limit
    pub most: Option<u64>,
    pub estimate: u64,
    /// "good", "ok", "soft" or "blocky"
    pub look: &'static str,
    /// it would not get smaller
    pub pointless: bool,
}

impl Source {
    pub fn side(&self) -> u32 {
        self.width.min(self.height)
    }

    /// The picture with this shorter side, never enlarged, in even numbers
    /// (video encoders need them).
    pub fn scaled(&self, side: u32) -> (u32, u32) {
        let k = (side as f64 / self.side().max(1) as f64).min(1.0);
        let even = |v: u32| (((v as f64 * k) / 2.0).round() as u32 * 2).max(2);
        (even(self.width), even(self.height))
    }

    /// What this video's own bits come to at another size, rate and codec.
    /// More than that can't add detail that isn't there.
    fn carried_over(&self, (w, h): (u32, u32), fps: f64, codec: &str) -> f64 {
        self.video_bps * weight(w, h, fps, codec) / weight(self.width, self.height, self.fps, &self.codec)
    }

    /// The bitrate at which a copy looks good.
    fn good_bps(&self, size: (u32, u32), fps: f64, codec: &str) -> f64 {
        (4_500_000.0 * weight(size.0, size.1, fps, codec)).min(0.7 * self.carried_over(size, fps, codec))
    }

    /// Whether this can go out as it is: something every chat app plays.
    fn plays_anywhere(&self) -> bool {
        self.codec == "h264"
            && !self.hdr
            && matches!(self.pixels.as_str(), "yuv420p" | "yuvj420p")
            && self.audio.as_ref().is_none_or(|a| matches!(a.codec.as_str(), "aac" | "mp3"))
    }
}

/// How many bits a video needs compared to H.264 at 1080p, 30 a second. Bits
/// grow slower than pixels and frames do, because neighbours look alike.
fn weight(w: u32, h: u32, fps: f64, codec: &str) -> f64 {
    let codec = match codec {
        "h265" | "hevc" => 0.65,
        "av1" => 0.55,
        "vp9" => 0.68,
        _ => 1.0,
    };
    (w as f64 * h as f64 / (1920.0 * 1080.0)).powf(0.75) * (fps / 30.0).powf(0.6) * codec
}

/// Bytes an .mp4 needs besides the picture and sound: its index has an entry
/// for each frame, each piece of sound (47 a second), and each change from one
/// to the other. A little above what FFmpeg's files take.
fn index_bytes(seconds: f64, fps: f64, sound: bool) -> f64 {
    6_000.0 + seconds * (fps * 14.0 + if sound { 250.0 + 16.0 * fps.min(47.0) } else { 0.0 })
}

struct Fit {
    size: (u32, u32),
    video: f64,
    audio: f64,
    /// 1 = as good as `good_bps`
    ratio: f64,
}

/// Share `most` bytes between sound and picture at this frame rate, and find
/// the largest picture that still looks fine with what is left.
fn fit(s: &Source, w: &Wishes, codec: &str, most: u64, seconds: f64, fps: f64) -> Fit {
    let sound = s.audio.as_ref().filter(|_| w.sound);
    let total = (most as f64 * AIM - index_bytes(seconds, fps, sound.is_some())) * 8.0 / seconds;
    let audio = sound.map_or(0.0, |a| audio_bps(total, a.bps));
    let video = total - audio;
    let ratio = |side: u32| video / s.good_bps(s.scaled(side), fps, codec);
    let side = w.side.unwrap_or_else(|| {
        let full = s.side();
        let mut sides = std::iter::once(full).chain(STEPS.into_iter().filter(|x| *x < full));
        // a slightly soft 1080p beats a perfect 720p, but 4K has to earn its size
        sides.find(|x| ratio(*x) >= if *x > 1080 { 1.0 } else { 0.6 }).unwrap_or(full.min(STEPS[STEPS.len() - 1]))
    });
    Fit { size: s.scaled(side), video, audio, ratio: ratio(side) }
}

/// The smallest limit, in whole megabytes, that `fit` leaves enough of for a picture.
fn least_megabytes(seconds: f64, fps: f64, sound: bool) -> u64 {
    let bits = LEAST_VIDEO + if sound { LEAST_AUDIO } else { 0.0 };
    ((bits * seconds / 8.0 + index_bytes(seconds, fps, sound)) / AIM / 1e6).ceil() as u64
}

/// A tenth of the bits, within what sounds decent, and no more than there was.
fn audio_bps(total: f64, original: f64) -> f64 {
    (total * 0.09).clamp(48_000.0, MOST_AUDIO).min(total * 0.15).min(original).max(LEAST_AUDIO)
}

/// The plan, or in plain words why it can't be done.
pub fn plan(s: &Source, w: &Wishes) -> Result<Plan, String> {
    let codec = match w.codec.as_str() {
        c @ ("h265" | "av1") => c,
        _ => "h264",
    };
    let start = w.start.unwrap_or(0.0).max(0.0);
    let duration = w.end.unwrap_or(s.duration).min(s.duration) - start;
    // also catches a time that isn't a number
    if duration.is_nan() || duration < 0.1 {
        return Err("The end has to come after the start.".into());
    }
    let cut = duration < s.duration - 0.01;
    let mut fps = w.fps.filter(|f| *f > 0.0).unwrap_or(s.fps).min(s.fps);
    let sound = s.audio.is_some() && w.sound;
    let mut p = Plan { codec: codec.into(), start, duration, cut, ..Default::default() };

    let (size, ratio) = if let Some(limit) = w.limit {
        if limit == 0 {
            return Err("Enter a size.".into());
        }
        let fits = !cut && s.bytes <= limit;
        if fits && codec == "h264" && w.sound && w.side.is_none() && w.fps.is_none() && s.plays_anywhere() {
            let audio_bps = s.audio.as_ref().map_or(0.0, |a| a.bps);
            return Ok(Plan { copy: true, width: s.width, height: s.height, fps: s.fps, video_bps: s.video_bps, audio_bps, most: Some(limit), estimate: s.bytes, look: "good", ..p });
        }
        let most = limit.min(s.bytes);
        let mut f = fit(s, w, codec, most, duration, fps);
        // sharp before smooth: half the frames give each one more bits
        if w.fps.is_none() && w.side.is_none() && fps >= 50.0 && (f.size.0.min(f.size.1) < s.side().min(720) || f.ratio < 0.6) {
            fps /= 2.0;
            f = fit(s, w, codec, most, duration, fps);
        }
        // a choppy copy beats none
        if f.video < LEAST_VIDEO && w.fps.is_none() && fps >= 24.0 {
            fps /= 2.0;
            f = fit(s, w, codec, most, duration, fps);
        }
        if f.video < LEAST_VIDEO {
            if fits {
                return Err("This video is already under that size and can't get much smaller.".into());
            }
            let least = least_megabytes(duration, fps, sound);
            let asked = crate::util::human_size(limit as f64);
            return Err(format!("This video can't get under {asked}. It needs at least {least} MB: choose a bigger size, or a shorter part of it."));
        }
        p.most = Some(most);
        p.video_bps = f.video.min(s.carried_over(f.size, fps, codec).max(LEAST_VIDEO));
        p.audio_bps = f.audio;
        (f.size, f.ratio)
    } else {
        let (much, for_sound) = match w.quality.as_str() {
            "high" => (1.4, MOST_AUDIO),
            "low" => (0.55, 64_000.0),
            _ => (1.0, MOST_AUDIO),
        };
        let size = s.scaled(w.side.unwrap_or(s.side()));
        p.video_bps = (s.good_bps(size, fps, codec) * much).max(LEAST_VIDEO);
        p.audio_bps = s.audio.as_ref().filter(|_| sound).map_or(0.0, |a| a.bps.clamp(LEAST_AUDIO, for_sound));
        (size, much)
    };
    (p.width, p.height) = size;
    p.fps = fps;
    p.estimate = ((p.video_bps + p.audio_bps) * duration / 8.0 + index_bytes(duration, fps, sound)) as u64;
    p.look = match ratio {
        r if r >= 0.9 => "good",
        r if r >= 0.55 => "ok",
        r if r >= 0.3 => "soft",
        _ => "blocky",
    };
    p.pointless = p.estimate >= s.bytes;
    Ok(p)
}

impl Plan {
    pub fn side(&self) -> u32 {
        self.width.min(self.height)
    }

    /// The sound is made and took this many bits a second: when that is more
    /// than planned, the picture gets less.
    pub fn heard(&mut self, bps: f64) {
        if self.most.is_some() {
            self.video_bps = (self.video_bps - (bps - self.audio_bps).max(0.0)).max(LEAST_VIDEO / 2.0);
        }
        self.audio_bps = bps;
    }

    /// The part of the limit left for the picture, by what it took at `got` bytes.
    pub fn share(&self, got: u64) -> f64 {
        let rest = self.audio_bps * self.duration / 8.0 + index_bytes(self.duration, self.fps, self.audio_bps > 0.0);
        (self.most.unwrap_or(got) as f64 - rest) / (got as f64 - rest).max(1.0)
    }

    /// The next smaller picture when no bitrate gets this one under the limit.
    /// Far over it, sizes that can't do it either are passed by: on a long
    /// video each try takes minutes.
    pub fn smaller(&self, got: u64) -> Option<u32> {
        let wanted = self.side() as f64 * self.share(got).clamp(0.0, 1.0).powf(1.0 / 1.5) * 1.15;
        let mut below = STEPS.into_iter().filter(|x| *x < self.side());
        below.clone().find(|x| *x as f64 <= wanted).or(below.next_back())
    }

    /// The video bitrate for another try after one came out at `got` bytes,
    /// over the limit: the picture's share shrinks by what was too much.
    pub fn lower(&self, asked: f64, got: u64) -> f64 {
        if self.most.is_none() {
            return asked;
        }
        // always a real step down, even when it missed by one byte
        (asked * (self.share(got) * 0.98).clamp(0.1, 0.97)).max(20_000.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game() -> Source {
        Source {
            bytes: 100_000_000,
            duration: 20.0,
            width: 1920,
            height: 1080,
            fps: 60.0,
            codec: "h264".into(),
            video_bps: 39_800_000.0,
            audio: Some(Audio { stream: 1, codec: "aac".into(), bps: 192_000.0 }),
            pixels: "yuv420p".into(),
            matrix: "bt709",
            ..Default::default()
        }
    }

    fn limit(mb: f64) -> Wishes {
        Wishes { limit: Some((mb * 1e6) as u64), ..Default::default() }
    }

    #[test]
    fn stays_under_every_limit() {
        for mb in [1.0, 8.0, 10.0, 20.0, 25.0, 50.0] {
            for s in [game(), Source { width: 2160, height: 3840, hdr: true, codec: "hevc".into(), ..game() }, Source { duration: 60.0, fps: 29.97, ..game() }] {
                let p = plan(&s, &limit(mb)).unwrap();
                assert!(p.estimate <= (mb * 1e6) as u64, "{mb} MB: {p:?}");
                assert!(p.width % 2 == 0 && p.height % 2 == 0);
                assert!((p.width > p.height) == (s.width > s.height), "keeps its shape");
            }
        }
    }

    #[test]
    fn a_tighter_limit_costs_frames_and_then_size() {
        let at = |mb| plan(&game(), &limit(mb)).unwrap();
        let (roomy, tight) = (at(50.0), at(2.0));
        assert_eq!((roomy.side(), roomy.fps, roomy.look), (1080, 60.0, "good"));
        assert!(tight.side() < 720 && tight.fps == 30.0, "{tight:?}");
        // what the person picked is kept
        let mine = plan(&game(), &Wishes { side: Some(1080), fps: Some(60.0), ..limit(2.0) }).unwrap();
        assert_eq!((mine.side(), mine.fps, mine.look), (1080, 60.0, "blocky"));
        // and never enlarged
        assert_eq!(plan(&game(), &Wishes { side: Some(2160), fps: Some(120.0), ..limit(20.0) }).unwrap().side(), 1080);
    }

    #[test]
    fn copies_only_what_plays_anywhere() {
        let small = Source { bytes: 9_000_000, ..game() };
        assert!(plan(&small, &limit(10.0)).unwrap().copy);
        assert!(!plan(&game(), &limit(10.0)).unwrap().copy);
        for w in [
            Wishes { sound: false, ..limit(10.0) },
            Wishes { codec: "h265".into(), ..limit(10.0) },
            Wishes { start: Some(5.0), ..limit(10.0) },
            Wishes { side: Some(720), ..limit(10.0) },
            Wishes { fps: Some(30.0), ..limit(10.0) },
        ] {
            let p = plan(&small, &w).unwrap();
            assert!(!p.copy && p.most == Some(9_000_000), "never larger than it was: {p:?}");
        }
        for s in [
            Source { hdr: true, ..small.clone() },
            Source { codec: "hevc".into(), ..small.clone() },
            Source { pixels: "yuv444p".into(), ..small.clone() },
            Source { audio: Some(Audio { codec: "opus".into(), ..Default::default() }), ..small.clone() },
        ] {
            assert!(!plan(&s, &limit(10.0)).unwrap().copy);
        }
    }

    #[test]
    fn says_what_cannot_be_done() {
        assert!(plan(&game(), &limit(0.0)).is_err());
        assert!(plan(&Source { duration: 7200.0, ..game() }, &limit(10.0)).unwrap_err().contains("at least"));
        for (start, end) in [(5.0, 5.0), (9.0, 3.0), (25.0, 30.0), (f64::NAN, 3.0), (0.0, f64::NAN)] {
            let w = Wishes { start: Some(start), end: Some(end), ..limit(10.0) };
            assert!(plan(&game(), &w).is_err() || start.is_nan() || end.is_nan(), "{start} to {end}");
        }
        assert!(plan(&Source { video_bps: 300_000.0, bytes: 800_000, ..game() }, &Wishes { quality: "high".into(), ..Default::default() }).is_ok());
    }

    /// 22 minutes at 60 a second.
    #[test]
    fn a_long_video_gets_as_small_as_it_can() {
        let long = Source { bytes: 681_000_000, duration: 1342.0, fps: 59.8, video_bps: 3_930_000.0, ..game() };
        // the index was counted too small before 0.16.2, so these were allowed
        assert!(plan(&long, &limit(13.9)).is_ok());
        assert!(plan(&long, &Wishes { fps: Some(59.8), ..limit(14.4) }).is_ok());
        assert_eq!(plan(&long, &limit(20.0)).unwrap().fps, 29.9);
        // and the size it names works, the one below doesn't
        for w in [limit(5.0), Wishes { sound: false, ..limit(5.0) }, Wishes { fps: Some(59.8), ..limit(5.0) }] {
            let why = plan(&long, &w).unwrap_err();
            assert!(why.contains("under 5 MB"), "{why}");
            let mb: u64 = why.split("at least ").nth(1).unwrap().split(' ').next().unwrap().parse().unwrap();
            let at = |mb: u64| Wishes { limit: Some(mb * 1_000_000), ..w.clone() };
            assert!(plan(&long, &at(mb)).is_ok() && plan(&long, &at(mb - 1)).is_err(), "{why}");
        }
    }

    #[test]
    fn quality_without_a_limit() {
        let at = |q: &str| plan(&game(), &Wishes { quality: q.into(), ..Default::default() }).unwrap();
        assert!(at("low").estimate < at("medium").estimate && at("medium").estimate < at("high").estimate);
        assert!(at("high").estimate < game().bytes && at("medium").side() == 1080);
        assert!(plan(&Source { bytes: 1000, ..game() }, &Wishes::default()).unwrap().pointless);
    }

    #[test]
    fn a_miss_lowers_the_next_try() {
        let p = plan(&game(), &limit(10.0)).unwrap();
        assert!(p.lower(p.video_bps, 10_000_001) <= p.video_bps * 0.97);
        let far = p.lower(p.video_bps, 20_000_000);
        assert!(far < p.video_bps * 0.55 && far > p.video_bps * 0.4);
    }

    #[test]
    fn a_smaller_picture_by_how_far_over_it_was() {
        let p = Plan { width: 720, height: 1280, fps: 30.0, duration: 60.0, video_bps: 1e6, most: Some(8_000_000), ..Default::default() };
        assert_eq!(p.smaller(8_100_000), Some(540));
        assert_eq!(p.smaller(20_000_000), Some(360));
        assert_eq!(p.smaller(500_000_000), Some(240));
        assert_eq!(Plan { width: 240, ..p }.smaller(9_000_000), None);
    }
}
