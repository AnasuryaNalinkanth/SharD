//! Everything SharD asks of FFmpeg to shrink a video: reading its facts,
//! finding a graphics chip that can encode, and the encoding itself.
//!
//! FFmpeg is a separate program (`ytdlp::Tools` finds or fetches it). Files
//! can come from strangers, so it may only open the one file it is given, in
//! a video format: never an address, a playlist or a list of other files.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;

use super::phone::{Encoded, How, Phone};
use super::plan::{plan, Audio, Plan, Source, Wishes, STEPS};
use crate::error::{Error, Result};
use crate::util;

const FORMATS: &str = "mov,mp4,matroska,webm,avi,asf,flv,mpeg,mpegts,ogg,gif,mxf,dv,rm,ivf,wtv,nut";
/// Encodings over the limit before SharD changes its approach.
const TRIES: u32 = 3;
/// The same when neither a smaller picture nor fewer frames are left.
const LAST_TRIES: u32 = 8;
/// A chip hits a bitrate less exactly than the processor (a phone's too, though
/// it is corrected on the way). Asked for a little less, its first try fits,
/// which saves encoding a long video twice.
const CHIP_SPARE: f64 = 0.97;
/// The same for the processor: it needs some length to even its bitrate out.
fn processor_spare(seconds: f64) -> f64 {
    if seconds < 60.0 { 0.95 } else { 0.99 }
}
/// Up to this part of a video, stopping for a smaller picture is still looking
/// for the right one and not another try. (On Android the sound is the first tenth.)
const LOOKING: f64 = 0.35;

/// An FFmpeg that starts here, and what it was built with.
#[derive(Clone, Debug, Default)]
pub struct Engine {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
    encoders: Vec<String>,
    tone_maps: bool,
    /// on a phone, the app does what FFmpeg does elsewhere
    phone: Option<Phone>,
}

/// A graphics chip's video encoder that works on this computer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Chip {
    /// the end of its encoders' names: h264_nvenc
    kind: &'static str,
    pub label: &'static str,
}

#[cfg(windows)]
const CHIPS: [Chip; 3] = [Chip { kind: "nvenc", label: "NVIDIA" }, Chip { kind: "qsv", label: "Intel" }, Chip { kind: "amf", label: "AMD" }];
#[cfg(target_os = "macos")]
const CHIPS: [Chip; 1] = [Chip { kind: "videotoolbox", label: "Apple" }];
#[cfg(not(any(windows, target_os = "macos")))]
const CHIPS: [Chip; 1] = [Chip { kind: "nvenc", label: "NVIDIA" }];

fn command(exe: &Path) -> Command {
    let mut c = Command::new(exe);
    // dropping the task that waits for it (Cancel, sign out, quit) ends it
    c.stdin(Stdio::null()).kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x4000;
        // it takes every core; whatever the person does meanwhile goes first
        c.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
    }
    c
}

/// Run to the end, giving each line it prints to `line`.
async fn run(mut c: Command, mut line: impl FnMut(&str)) -> Result<()> {
    let mut child = c.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| Error::User(format!("FFmpeg didn't start: {e}")))?;
    let (out, mut err) = (child.stdout.take().expect("piped"), child.stderr.take().expect("piped"));
    // both at once: a full pipe would stop it
    let read = async {
        let mut lines = BufReader::new(out).lines();
        while let Ok(Some(l)) = lines.next_line().await {
            line(&l);
        }
    };
    let complaints = async {
        let (mut last, mut buf) = (Vec::new(), [0u8; 4096]);
        while let Ok(n @ 1..) = err.read(&mut buf).await {
            last.extend_from_slice(&buf[..n]);
            let extra = last.len().saturating_sub(4096);
            last.drain(..extra);
        }
        last
    };
    let ((), last) = tokio::join!(read, complaints);
    let status = child.wait().await?;
    if status.success() {
        return Ok(());
    }
    let last = String::from_utf8_lossy(&last);
    crate::log_warn!("FFmpeg stopped ({status}): {}", last.trim());
    Err(Error::User(format!("FFmpeg stopped: {}", last.lines().map(str::trim).rfind(|l| !l.is_empty()).unwrap_or("no reason given"))))
}

async fn output(c: Command, within: Duration) -> Result<String> {
    let mut all = String::new();
    let read = run(c, |l| {
        if all.len() < 8 << 20 {
            all.push_str(l);
            all.push('\n');
        }
    });
    tokio::time::timeout(within, read).await.map_err(|_| Error::User("FFmpeg took too long to answer".into()))??;
    Ok(all)
}

/// `-i file`, allowed to open nothing else.
fn input(c: &mut Command, file: &Path) {
    c.args(["-protocol_whitelist", "file,pipe", "-format_whitelist", FORMATS, "-i"]).arg(file);
}

fn number(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.parse().ok()).filter(|n| n.is_finite() && *n > 0.0)
}

/// "30000/1001" or "4:3"
fn fraction(v: &Value) -> Option<f64> {
    let (a, b) = v.as_str()?.split_once(['/', ':'])?;
    let f = a.parse::<f64>().ok()? / b.parse::<f64>().ok()?;
    (f.is_finite() && f > 0.0).then_some(f)
}

/// ffprobe's answer as SharD needs it.
fn read_facts(bytes: u64, v: &Value) -> Result<Source> {
    let none = Vec::new();
    let streams = v["streams"].as_array().unwrap_or(&none);
    let of = |kind: &str| streams.iter().find(|s| s["codec_type"] == kind && s["disposition"]["attached_pic"] != 1); // a cover isn't the video
    let text = |v: &Value| v.as_str().unwrap_or("").to_string();
    let video = of("video").ok_or_else(|| Error::User("There is no video in this file.".into()))?;
    let duration = number(&v["format"]["duration"]).or_else(|| number(&video["duration"])).ok_or_else(|| Error::User("SharD can't tell how long this video is.".into()))?;
    let all_bps = bytes as f64 * 8.0 / duration;
    let audio = of("audio").map(|a| Audio { stream: a["index"].as_u64().unwrap_or(0), codec: text(&a["codec_name"]), bps: number(&a["bit_rate"]).unwrap_or(128_000.0f64.min(all_bps / 4.0)) });

    let coded = (number(&video["width"]).unwrap_or(0.0), number(&video["height"]).unwrap_or(0.0));
    // pixels that aren't square
    let mut size = (coded.0 * fraction(&video["sample_aspect_ratio"]).unwrap_or(1.0), coded.1);
    // phones film sideways and note which way is up; FFmpeg turns it while decoding
    let turn = video["side_data_list"].as_array().and_then(|l| l.iter().find_map(|d| d["rotation"].as_f64())).unwrap_or(0.0);
    if (turn.round() as i64).rem_euclid(180) == 90 {
        size = (size.1, size.0);
    }
    if !(1.0..=32_768.0).contains(&size.0) || !(1.0..=32_768.0).contains(&size.1) {
        return Err(Error::User("SharD can't tell this video's size.".into()));
    }
    let (pixels, transfer) = (text(&video["pix_fmt"]), text(&video["color_transfer"]));
    let rgb = ["rgb", "bgr", "gbr", "pal", "0rgb", "0bgr", "argb", "abgr"].iter().any(|p| pixels.starts_with(p));
    let matrix = match video["color_space"].as_str().unwrap_or("") {
        _ if rgb => "",
        "bt709" => "bt709",
        "smpte170m" | "bt470bg" => "bt601",
        "bt2020nc" | "bt2020c" => "bt2020",
        // not said: what players assume
        _ if coded.0 >= 1280.0 || coded.1 > 576.0 => "bt709",
        _ => "bt601",
    };
    Ok(Source {
        bytes,
        duration,
        width: size.0.round() as u32,
        height: size.1.round() as u32,
        fps: fraction(&video["avg_frame_rate"]).or_else(|| fraction(&video["r_frame_rate"])).unwrap_or(30.0).min(240.0),
        codec: text(&video["codec_name"]),
        video_bps: number(&video["bit_rate"]).unwrap_or(all_bps - audio.as_ref().map_or(0.0, |a| a.bps)).max(1_000.0),
        audio,
        hdr: matches!(transfer.as_str(), "smpte2084" | "arib-std-b67"),
        video_stream: video["index"].as_u64().unwrap_or(0),
        transfer,
        full_range: video["color_range"] == "pc" || pixels.starts_with("yuvj"),
        pixels,
        matrix,
        interlaced: matches!(video["field_order"].as_str(), Some("tt" | "bb" | "tb" | "bt")),
    })
}

/// The picture's way from the original to what the encoder gets.
fn filters(s: &Source, p: &Plan) -> String {
    let mut f = Vec::new();
    if s.interlaced {
        f.push("yadif=deint=interlaced".to_string());
    }
    if p.fps < s.fps - 0.01 {
        f.push(format!("fps={}", p.fps));
    }
    let mut scale = format!("scale={}:{}:flags=lanczos", p.width, p.height);
    if s.hdr {
        // linear light, bright parts rolled off, then a normal screen's colours
        f.push(scale);
        f.push(format!("zscale=tin={}:pin=bt2020:min=bt2020nc:rin=tv:t=linear:npl=100", s.transfer));
        f.push("format=gbrpf32le,zscale=p=bt709,tonemap=hable:desat=0,zscale=t=bt709:m=bt709:r=tv".into());
    } else {
        if !s.matrix.is_empty() {
            scale.push_str(&format!(":in_color_matrix={}:in_range={}", s.matrix, if s.full_range { "pc" } else { "tv" }));
        }
        scale.push_str(":out_color_matrix=bt709:out_range=tv");
        f.push(scale);
    }
    f.push("setsar=1,format=yuv420p,setparams=range=tv:color_primaries=bt709:color_trc=bt709:colorspace=bt709".into());
    f.join(",")
}

/// What is taken along: one picture, one sound, and nothing about where,
/// when or with what it was filmed.
fn streams(c: &mut Command, s: &Source, sound: bool) {
    c.arg("-map").arg(format!("0:{}", s.video_stream));
    if let Some(a) = s.audio.as_ref().filter(|_| sound) {
        c.arg("-map").arg(format!("0:{}", a.stream));
    }
    c.args(["-map_metadata", "-1", "-map_metadata:s", "-1", "-map_chapters", "-1", "-sn", "-dn"]);
}

/// How far an encoding is.
#[derive(Clone, Copy, Debug, Default)]
pub struct Progress {
    /// 0..1 of this try
    pub part: f64,
    /// 1 for the first encoding, more when one came out too large
    pub attempt: u32,
    /// seconds
    pub left: Option<f64>,
}

pub struct Made {
    pub file: PathBuf,
    pub bytes: u64,
    pub plan: Plan,
    /// the graphics chip that did it
    pub chip: Option<&'static str>,
    /// how often it was encoded: 1 when the first one fitted
    pub tries: u32,
}

impl Engine {
    /// `ffmpeg` is one that starts; ffprobe comes with it.
    pub async fn open(ffmpeg: &Path) -> Result<Engine> {
        let exe = |n: &str| ffmpeg.with_file_name(n).with_extension(ffmpeg.extension().unwrap_or_default());
        let ffprobe = exe("ffprobe");
        if !ffprobe.is_file() {
            return Err(Error::User(format!("ffprobe is missing beside FFmpeg on this {}. Get FFmpeg again.", util::PC)));
        }
        let ask = |what: &str| {
            let mut c = command(ffmpeg);
            c.args(["-hide_banner", what]);
            output(c, Duration::from_secs(60))
        };
        let names = |list: String| -> Vec<String> { list.lines().filter_map(|l| l.split_whitespace().nth(1)).map(str::to_string).collect() };
        let encoders = names(ask("-encoders").await?);
        let has = names(ask("-filters").await?);
        Ok(Engine { ffmpeg: ffmpeg.into(), ffprobe, encoders, tone_maps: ["zscale", "tonemap"].iter().all(|f| has.iter().any(|h| h == f)), phone: None })
    }

    /// The phone's own encoders; `encoders` holds the codecs it has.
    pub async fn of_phone(phone: Phone) -> Result<Engine> {
        Ok(Engine { encoders: phone.codecs().await?, phone: Some(phone), ..Default::default() })
    }

    fn has(&self, encoder: &str) -> bool {
        self.encoders.iter().any(|e| e == encoder)
    }

    fn software(&self, codec: &str) -> Option<&'static str> {
        let known: &[&'static str] = match codec {
            "h265" => &["libx265"],
            "av1" => &["libaom-av1", "libsvtav1"],
            _ => &["libx264"],
        };
        known.iter().copied().find(|e| self.has(e))
    }

    /// The codecs a person can choose with this FFmpeg.
    pub fn codecs(&self) -> Vec<&'static str> {
        ["h264", "h265", "av1"].into_iter().filter(|c| if self.phone.is_some() { self.has(c) } else { self.software(c).is_some() }).collect()
    }

    pub async fn facts(&self, file: &Path) -> Result<Source> {
        if let Some(phone) = self.phone {
            return phone.facts(file).await;
        }
        let mut c = command(&self.ffprobe);
        c.args(["-v", "error", "-show_format", "-show_streams", "-of", "json"]);
        input(&mut c, file);
        let answer = output(c, Duration::from_secs(60)).await.map_err(|_| Error::User("This isn't a video SharD can read.".into()))?;
        let facts = read_facts(std::fs::metadata(file)?.len(), &serde_json::from_str(&answer)?)?;
        if facts.hdr && !self.tone_maps {
            return Err(Error::User("This is an HDR video, and the FFmpeg on this computer can't convert its colours.".into()));
        }
        Ok(facts)
    }

    /// A small picture from a little way in, as a JPEG at `to`.
    pub async fn picture(&self, file: &Path, s: &Source, to: &Path) -> Result<()> {
        let at = s.duration * 0.15;
        if let Some(phone) = self.phone {
            return phone.picture(file, at, to).await;
        }
        let mut c = command(&self.ffmpeg);
        c.args(["-v", "error", "-y", "-ss", &format!("{at:.3}")]);
        input(&mut c, file);
        c.args(["-map", &format!("0:{}", s.video_stream), "-frames:v", "1", "-vf", "scale=240:-2", "-f", "image2", "-c:v", "mjpeg"]).arg(to);
        output(c, Duration::from_secs(60)).await.map(|_| ())
    }

    /// The first chip that really encodes: a list of names says nothing about
    /// the hardware and drivers here.
    pub async fn find_chip(&self, codec: &str) -> Option<Chip> {
        for chip in CHIPS {
            let Some(encoder) = self.chip_encoder(chip, codec) else { continue };
            let mut c = command(&self.ffmpeg);
            c.args(["-v", "error", "-f", "lavfi", "-i", "color=gray:s=640x360:r=30:d=0.4", "-vf", "format=yuv420p"]);
            chip_options(&mut c, chip, &encoder, 1e6, false);
            c.args(["-f", "null", "-"]);
            if output(c, Duration::from_secs(20)).await.is_ok() {
                return Some(chip);
            }
        }
        None
    }

    fn chip_encoder(&self, chip: Chip, codec: &str) -> Option<String> {
        let family = match codec {
            "h264" => "h264",
            "h265" => "hevc",
            _ => return None, // few chips have AV1, and older ones do it badly
        };
        Some(format!("{family}_{}", chip.kind)).filter(|e| self.has(e))
    }

    fn start(&self, work: &Path, file: &Path, p: &Plan) -> Command {
        let mut c = command(&self.ffmpeg);
        // FFmpeg's notes between two passes land in the work folder
        c.current_dir(work).args(["-hide_banner", "-y", "-v", "error", "-nostats", "-progress", "pipe:1"]);
        if p.cut {
            c.args(["-ss", &p.start.to_string(), "-t", &p.duration.to_string()]);
        }
        input(&mut c, file);
        c
    }

    /// Make the smaller copy inside `work`. The limit is a limit: each result
    /// is weighed, and made again with fewer bits when it is over.
    pub async fn shrink(&self, file: &Path, s: &Source, w: &Wishes, chip: Option<Chip>, work: &Path, mut on: impl FnMut(Progress)) -> Result<Made> {
        let mut p = plan(s, w).map_err(Error::User)?;
        let to = work.join("small.mp4");
        let weigh = || std::fs::metadata(&to).map(|m| m.len()).map_err(Error::from).and_then(|n| if n > 0 { Ok(n) } else { Err(Error::User("FFmpeg made an empty file.".into())) });
        if p.copy {
            if let Some(phone) = self.phone {
                phone.encode(file, s, &p, p.video_bps, How { soft: false, thin: 1 }, &to, |_| ()).await?;
            } else {
                let mut c = self.start(work, file, &p);
                streams(&mut c, s, p.audio_bps > 0.0);
                c.args(["-c", "copy", "-movflags", "+faststart"]).arg(&to);
                run(c, |_| ()).await?;
            }
            let bytes = weigh()?;
            if p.most.is_none_or(|m| bytes <= m) {
                return Ok(Made { file: to, bytes, plan: p, chip: None, tries: 1 });
            }
            // the new wrapping pushed it over: leave a little of the limit unused
            p = plan(&Source { pixels: String::new(), ..s.clone() }, w).map_err(Error::User)?;
        }

        let mut chip = chip.filter(|c| w.gpu && self.chip_encoder(*c, &p.codec).is_some());
        let sound = self.sound(file, s, &mut p, work).await?;
        let spare = |chip: Option<Chip>| match p.most {
            None => 1.0,
            _ if chip.is_some() || self.phone.is_some() => CHIP_SPARE,
            _ => processor_spare(p.duration),
        };
        let mut bps = p.video_bps * spare(chip);
        if let Some(c) = chip.filter(|_| p.most.is_some()) {
            if !self.goes_that_low(file, s, &p, c, bps, work).await {
                crate::log_info!("{} doesn't get a {}p picture down to {bps:.0} bits a second; using the processor", c.label, p.side());
                chip = None;
                bps = p.video_bps * spare(None);
            }
        }
        let (mut attempt, mut misses, mut last) = (1, 0, u64::MAX);
        let mut soft = false;
        loop {
            // a phone's encoder can leave out frames on the way, when there is
            // no smaller picture to go to: the chip down to 10 a second, the
            // other one to 3
            let smallest = w.side.is_some() || p.side() <= STEPS[STEPS.len() - 1];
            let thin = if smallest && w.fps.is_none() { (p.fps / if soft { 3.0 } else { 10.0 }).max(1.0) as u32 } else { 1 };
            let mut part = 0.0;
            let done = self
                .encode(file, s, &p, chip, bps, How { soft, thin }, work, sound.as_deref(), &to, attempt, &mut |p| {
                    part = p.part;
                    on(p)
                })
                .await;
            // a phone stops early when even its least is far too much
            let hopeless = matches!(done, Ok(Encoded { over: Some(_), .. }));
            let real = done.as_ref().ok().and_then(|d| d.fps);
            let bytes = match (done.and_then(|d| d.over.map_or_else(&weigh, Ok)), chip) {
                (Ok(n), Some(_)) if !self.complete(&to, &p).await => {
                    crate::log_warn!("The graphics chip left out part of a video ({n} bytes); using the processor");
                    chip = None;
                    continue;
                }
                (Ok(n), _) => n,
                (Err(e), Some(c)) => {
                    // a driver can fail on one video and not on the next
                    crate::log_warn!("Encoding with {} failed, using the processor: {e}", c.label);
                    chip = None;
                    continue;
                }
                (Err(e), None) => return Err(e),
            };
            if !hopeless && p.most.is_none_or(|m| bytes <= m) {
                if let Some(fps) = real.filter(|f| *f < p.fps * 0.9) {
                    p.fps = fps;
                }
                return Ok(Made { file: to, bytes, plan: p, chip: chip.map(|c| c.label), tries: attempt });
            }
            crate::log_info!("Try {attempt} came out at {bytes} of {} bytes ({} at {bps:.0} bits a second)", p.most.unwrap_or(0), chip.map_or("processor", |c| c.label));
            if !hopeless || part > LOOKING {
                attempt += 1;
            }
            misses += 1;
            // a chip has a least it can do: asking it for less again is no use
            let moves = !hopeless && bytes as f64 <= last as f64 * 0.995;
            last = bytes;
            let side = p.smaller(bytes).filter(|_| w.side.is_none());
            if self.phone.is_some() && side.is_none() && !soft {
                crate::log_info!("The video chip doesn't get that low; using the phone's other encoder");
                (soft, misses, last) = (true, 0, u64::MAX);
                bps = p.video_bps * CHIP_SPARE;
                continue;
            }
            // an encoder at its least spends it on each frame
            let fewer = side.is_none() && w.fps.is_none() && p.fps >= 24.0;
            let tries = if chip.is_none() && side.is_none() && !fewer { LAST_TRIES } else { TRIES };
            if misses < tries && moves {
                bps = p.lower(bps, bytes);
                continue;
            }
            // the bitrate doesn't bring it down: the processor keeps to it
            // better, and a smaller picture needs less
            (misses, last) = (0, u64::MAX);
            let had_chip = chip.take().is_some();
            bps = p.video_bps * if self.phone.is_some() { CHIP_SPARE } else { processor_spare(p.duration) };
            if had_chip {
                continue;
            }
            if fewer {
                p.fps /= 2.0;
                continue;
            }
            let Some(side) = side else {
                return Err(Error::User(format!("This video doesn't get under {}. Choose a smaller picture or a shorter part.", util::human_size(p.most.unwrap_or(0) as f64))));
            };
            // the smallest picture, and only just enough by what this one took:
            // half the frames at once, rather than finding out halfway.
            // (At its least, an encoder saves about in step with the side: 240p
            // took 0.64 of 360p.)
            let relief = (p.side() as f64 / side as f64).powf(1.1);
            (p.width, p.height) = s.scaled(side);
            if hopeless && p.smaller(bytes).is_none() && w.fps.is_none() && p.fps >= 24.0 && p.share(bytes) * relief < 1.1 {
                p.fps /= 2.0;
            }
        }
    }

    /// Chips have a least they spend on a picture, whatever they are asked for.
    /// Two short pieces tell, instead of a whole encoding that is too large.
    async fn goes_that_low(&self, file: &Path, s: &Source, p: &Plan, chip: Chip, bps: f64, work: &Path) -> bool {
        let seconds = 8f64.min(p.duration / 2.0);
        let to = work.join("piece");
        let mut bytes = 0;
        for at in [0.2, 0.6] {
            let piece = Plan { cut: true, start: p.start + (p.duration - seconds) * at, duration: seconds, ..p.clone() };
            let mut c = self.start(work, file, &piece);
            streams(&mut c, s, false);
            c.arg("-vf").arg(filters(s, p)).args(["-fps_mode", "vfr"]);
            chip_options(&mut c, chip, &self.chip_encoder(chip, &p.codec).unwrap_or_default(), bps, true);
            c.args(["-f", if p.codec == "h265" { "hevc" } else { "h264" }]).arg(&to);
            if run(c, |_| ()).await.is_err() {
                return true; // the encoding itself deals with a chip that fails
            }
            bytes += std::fs::metadata(&to).map_or(0, |m| m.len());
        }
        let _ = std::fs::remove_file(&to);
        bytes as f64 * 8.0 / (seconds * 2.0) <= bps * 1.2
    }

    /// Some drivers stop early and still report success.
    async fn complete(&self, made: &Path, p: &Plan) -> bool {
        self.facts(made).await.is_ok_and(|f| (f.duration - p.duration).abs() <= (p.duration * 0.03).max(1.0))
    }

    /// The sound alone, first: encoders can take a third more than they are
    /// asked for, and once its size is known the picture gets exactly the rest.
    /// (A phone's app does the same by itself.)
    async fn sound(&self, file: &Path, s: &Source, p: &mut Plan, work: &Path) -> Result<Option<PathBuf>> {
        let Some(a) = s.audio.as_ref().filter(|_| p.audio_bps > 0.0 && self.phone.is_none()) else { return Ok(None) };
        let to = work.join("sound.m4a");
        let mut c = self.start(work, file, p);
        c.arg("-map").arg(format!("0:{}", a.stream)).args(["-map_metadata", "-1", "-map_metadata:s", "-1", "-map_chapters", "-1", "-vn", "-sn", "-dn"]);
        // silence where the sound starts late, so that it stays with the picture
        c.args(["-af", "aresample=async=1:first_pts=0", "-c:a", "aac", "-ar", "48000", "-ac", if p.audio_bps < 48_000.0 { "1" } else { "2" }]);
        c.args(["-b:a", &(p.audio_bps as u64).to_string()]).arg(&to);
        run(c, |_| ()).await?;
        // without this file's own index, 4 bytes for each of 47 pieces a second
        p.heard((std::fs::metadata(&to)?.len() as f64 - p.duration * 188.0).max(0.0) * 8.0 / p.duration);
        Ok(Some(to))
    }

    #[allow(clippy::too_many_arguments)]
    async fn encode(&self, file: &Path, s: &Source, p: &Plan, chip: Option<Chip>, bps: f64, how: How, work: &Path, sound: Option<&Path>, to: &Path, attempt: u32, on: &mut impl FnMut(Progress)) -> Result<Encoded> {
        let began = Instant::now();
        let mut tell = |part: f64| {
            let spent = began.elapsed().as_secs_f64();
            on(Progress { part, attempt, left: (part > 0.04 && spent > 1.5).then(|| spent / part * (1.0 - part)) });
        };
        if let Some(phone) = self.phone {
            let done = phone.encode(file, s, p, bps, how, to, tell).await?;
            if done.over.is_some() {
                return Ok(done);
            }
            if !self.complete(to, p).await {
                return Err(Error::User(format!("This {} left out part of the video. Try again, or choose a smaller picture.", util::PC)));
            }
            return Ok(done);
        }
        let software = self.software(&p.codec).ok_or_else(|| Error::User(format!("The FFmpeg on this {} can't make this kind of video. Get FFmpeg again.", util::PC)))?;
        // SVT-AV1 has no second pass inside FFmpeg
        let passes = if chip.is_some() || software == "libsvtav1" { 1 } else { 2 };
        for pass in 1..=passes {
            let mut c = self.start(work, file, p);
            // the first of two passes only looks: no sound, no file
            let look = pass < passes;
            let sound = sound.filter(|_| !look);
            if let Some(sound) = sound {
                c.arg("-i").arg(sound);
            }
            streams(&mut c, s, false); // the picture first: the notes are named after its place
            if sound.is_some() {
                c.args(["-map", "1:a", "-c:a", "copy"]);
            }
            c.arg("-vf").arg(filters(s, p)).args(["-fps_mode", "vfr"]);
            match chip {
                Some(chip) => chip_options(&mut c, chip, &self.chip_encoder(chip, &p.codec).unwrap_or_default(), bps, p.most.is_some()),
                None => software_options(&mut c, software, bps, pass, passes),
            }
            if look {
                c.args(["-f", "null", "-"]);
            } else {
                if p.codec == "h265" {
                    c.args(["-tag:v", "hvc1"]); // Apple's players want this name
                }
                c.args(["-movflags", "+faststart"]).arg(to);
            }
            // the look is quicker than the pass that writes
            let (from, share) = match (passes, pass) {
                (1, _) => (0.0, 1.0),
                (_, 1) => (0.0, 0.35),
                _ => (0.35, 0.65),
            };
            run(c, |l| {
                let Some(at) = l.strip_prefix("out_time_us=").and_then(|t| t.trim().parse::<f64>().ok()) else { return };
                tell(from + share * (at / 1e6 / p.duration).clamp(0.0, 1.0));
            })
            .await?;
        }
        Ok(Encoded::default())
    }
}

fn rates(c: &mut Command, bps: f64, peak: f64) {
    let whole = |n: f64| (n as u64).to_string();
    c.args(["-b:v", &whole(bps), "-maxrate", &whole(bps * peak), "-bufsize", &whole(bps * 2.0)]);
}

fn chip_options(c: &mut Command, chip: Chip, encoder: &str, bps: f64, limited: bool) {
    c.args(["-c:v", encoder]);
    match chip.kind {
        "nvenc" => c.args(["-preset", "p5", "-rc", "vbr", "-multipass", "fullres", "-spatial-aq", "1"]),
        "qsv" => c.args(["-preset", "slow"]),
        "amf" => c.args(["-usage", "transcoding", "-quality", "quality", "-rc", "vbr_peak"]),
        _ => {
            // Apple's keeps to an average by itself, and refuses a peak on some Macs
            c.args(["-realtime", "0", "-b:v", &(bps as u64).to_string()]);
            return;
        }
    };
    // NVIDIA's spends what a peak allows and ends up to 10% over the average
    // at low bitrates (measured on an RTX 5060 Ti); without one it is within 1%
    rates(c, bps, if limited && chip.kind == "nvenc" { 1.0 } else { 1.5 });
}

fn software_options(c: &mut Command, encoder: &str, bps: f64, pass: u32, passes: u32) {
    c.args(["-c:v", encoder]);
    let whole = (bps as u64).to_string();
    match encoder {
        "libx264" => {
            c.args(["-preset", "faster", "-profile:v", "high", "-aq-mode", "3"]);
            rates(c, bps, 1.35);
        }
        "libx265" => {
            // it keeps its own notes and takes the pass its own way
            c.args(["-preset", "medium", "-b:v", &whole, "-x265-params", &format!("pass={pass}:stats=x265.log:log-level=error")]);
            return;
        }
        "libsvtav1" => {
            c.args(["-preset", "7", "-b:v", &whole]);
        }
        _ => {
            c.args(["-cpu-used", "6", "-row-mt", "1", "-tiles", "2x2", "-b:v", &whole]);
        }
    }
    if passes > 1 {
        // for the picture only: newer FFmpegs look for the sound's notes too
        c.args(["-pass:v", &pass.to_string(), "-passlogfile:v", "notes"]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_phones_sideways_hdr_video() {
        let v = json!({"format": {"duration": "10.0"}, "streams": [
            {"index": 0, "codec_type": "video", "codec_name": "mjpeg", "width": 600, "height": 600, "disposition": {"attached_pic": 1}},
            {"index": 2, "codec_type": "audio", "codec_name": "aac", "bit_rate": "192000"},
            {"index": 1, "codec_type": "video", "codec_name": "hevc", "width": 1920, "height": 1080, "pix_fmt": "yuv420p10le",
             "avg_frame_rate": "0/0", "r_frame_rate": "30000/1001", "color_transfer": "arib-std-b67", "color_space": "bt2020nc",
             "side_data_list": [{"side_data_type": "DOVI configuration record"}, {"rotation": -90}]}]});
        let s = read_facts(20_000_000, &v).unwrap();
        assert_eq!((s.video_stream, s.width, s.height, s.hdr, s.matrix), (1, 1080, 1920, true, "bt2020"));
        assert!((s.fps - 29.97).abs() < 0.01);
        assert_eq!(s.video_bps, 16_000_000.0 - 192_000.0);
        assert_eq!(s.audio.as_ref().unwrap().stream, 2);
        let f = filters(&s, &plan(&s, &Wishes { limit: Some(5_000_000), ..Default::default() }).unwrap());
        assert!(f.contains("tin=arib-std-b67") && f.contains("tonemap") && f.ends_with("colorspace=bt709"), "{f}");
    }

    #[test]
    fn odd_videos() {
        let one = |more: Value| {
            let mut s = json!({"index": 0, "codec_type": "video", "codec_name": "mpeg2video", "width": 720, "height": 576, "avg_frame_rate": "25/1", "pix_fmt": "yuv420p"});
            s.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            read_facts(1_000_000, &json!({"format": {"duration": "4"}, "streams": [s]}))
        };
        let dvd = one(json!({"sample_aspect_ratio": "64:45", "field_order": "tt"})).unwrap();
        assert_eq!((dvd.width, dvd.matrix, dvd.interlaced, dvd.audio.is_none()), (1024, "bt601", true, true));
        assert_eq!(one(json!({"sample_aspect_ratio": "0:1"})).unwrap().width, 720);
        assert_eq!(one(json!({"pix_fmt": "bgra"})).unwrap().matrix, "");
        assert!(one(json!({"width": 0})).is_err());
        assert!(read_facts(1, &json!({"format": {"duration": "4"}, "streams": [{"codec_type": "audio"}]})).unwrap_err().to_string().contains("no video"));
        assert!(read_facts(1, &json!({"streams": [{"codec_type": "video", "width": 2, "height": 2}]})).is_err());
    }

    #[test]
    fn nvidia_gets_no_peak_under_a_limit() {
        let peak = |kind, limited| {
            let mut c = Command::new("ffmpeg");
            chip_options(&mut c, Chip { kind, label: "" }, "h264", 80_000.0, limited);
            let args: Vec<_> = c.as_std().get_args().map(|a| a.to_string_lossy().into_owned()).collect();
            args[args.iter().position(|a| a == "-maxrate").unwrap() + 1].clone()
        };
        assert_eq!((peak("nvenc", true), peak("nvenc", false), peak("amf", true)), ("80000".into(), "120000".into(), "120000".into()));
    }

    fn installed() -> Option<PathBuf> {
        std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(format!("ffmpeg{}", std::env::consts::EXE_SUFFIX))).find(|p| p.is_file())
    }

    /// The real thing, where FFmpeg is installed (Linux and the Macs' try-out;
    /// GitHub's Windows computers use the packaged app instead).
    #[tokio::test(flavor = "multi_thread")]
    async fn shrinks_a_real_video() {
        let Some(ffmpeg) = installed() else {
            eprintln!("no FFmpeg here: skipped");
            return;
        };
        let e = Engine::open(&ffmpeg).await.unwrap();
        let d = tempfile::tempdir().unwrap();
        let clip = d.path().join("clip.mov");
        let made = std::process::Command::new(&ffmpeg)
            .args(["-v", "error", "-f", "lavfi", "-i", "testsrc2=s=640x360:r=60:d=3,noise=alls=12:allf=t", "-f", "lavfi", "-i", "sine=d=3", "-c:v", "libx264", "-preset", "ultrafast", "-crf", "12", "-pix_fmt", "yuv420p", "-c:a", "aac"])
            .args(["-metadata", "title=SECRETtitle", "-metadata", "location=+15.0-73.0/", "-metadata:s:v", "handler_name=SECREThandler"])
            .arg(&clip)
            .status()
            .unwrap();
        assert!(made.success());
        let s = e.facts(&clip).await.unwrap();
        assert_eq!((s.width, s.height, s.fps, s.codec.as_str()), (640, 360, 60.0, "h264"));

        // under the limit, whole, without what the camera wrote
        for codec in ["h264", "h265"] {
            let w = Wishes { limit: Some(300_000), codec: codec.into(), gpu: false, ..Default::default() };
            let mut parts = Vec::new();
            let m = e.shrink(&clip, &s, &w, None, d.path(), |p| parts.push((p.attempt, p.part))).await.unwrap();
            assert!(m.bytes <= 300_000 && m.bytes > 150_000, "{codec}: {}", m.bytes);
            let got = e.facts(&m.file).await.unwrap();
            assert!((got.duration - 3.0).abs() < 0.2 && got.audio.is_some());
            assert_eq!(got.codec, if codec == "h265" { "hevc" } else { "h264" });
            assert!(parts.windows(2).all(|p| p[0] <= p[1]), "never goes back");
            let raw = std::fs::read(&m.file).unwrap();
            assert!(!raw.windows(6).any(|b| b == b"SECRET") && !raw.windows(5).any(|b| b == b"+15.0"));
        }

        // a long, low one fits the first time, and sound that starts late still does
        let long = d.path().join("long.mkv");
        let made = std::process::Command::new(&ffmpeg)
            .args(["-v", "error", "-f", "lavfi", "-i", "testsrc2=s=640x360:r=30:d=60", "-itsoffset", "5", "-f", "lavfi", "-i", "anoisesrc=d=55:c=pink:a=0.3"])
            .args(["-map", "0:v", "-map", "1:a", "-c:v", "libx264", "-preset", "ultrafast", "-crf", "20", "-c:a", "aac", "-b:a", "128k"])
            .arg(&long)
            .status()
            .unwrap();
        assert!(made.success());
        let ls = e.facts(&long).await.unwrap();
        for limit in [900_000, 2_000_000] {
            let m = e.shrink(&long, &ls, &Wishes { limit: Some(limit), ..Default::default() }, None, d.path(), |_| ()).await.unwrap();
            assert!(m.tries == 1 && m.bytes <= limit && m.bytes > limit * 85 / 100, "{} of {limit} in {} tries", m.bytes, m.tries);
            let quiet = std::process::Command::new(&ffmpeg).args(["-v", "info", "-i"]).arg(&m.file).args(["-map", "0:a", "-af", "silencedetect=n=-50dB:d=1", "-f", "null", "-"]).output().unwrap();
            let said = String::from_utf8_lossy(&quiet.stderr).into_owned();
            let until: f64 = said.split("silence_end: ").nth(1).and_then(|t| t.split(' ').next()?.parse().ok()).unwrap_or_else(|| panic!("no silence: {said}"));
            assert!((until - 5.0).abs() < 0.1, "the sound starts at {until}");
        }

        // it fits already: the same picture, only cleaned
        let w = Wishes { limit: Some(50_000_000), ..Default::default() };
        let m = e.shrink(&clip, &s, &w, None, d.path(), |_| ()).await.unwrap();
        assert!(m.plan.copy && !std::fs::read(&m.file).unwrap().windows(6).any(|b| b == b"SECRET"));

        // a part of it, silent, with a chip that isn't there
        let w = Wishes { limit: Some(200_000), start: Some(1.0), end: Some(2.0), sound: false, ..Default::default() };
        let m = e.shrink(&clip, &s, &w, Some(Chip { kind: "missing", label: "None" }), d.path(), |_| ()).await.unwrap();
        let got = e.facts(&m.file).await.unwrap();
        assert!(m.chip.is_none() && got.audio.is_none() && (got.duration - 1.0).abs() < 0.1, "{got:?}");
        e.picture(&clip, &s, &d.path().join("p.jpg")).await.unwrap();

        // a playlist that names other files is not a video
        let list = d.path().join("list.mp4");
        std::fs::write(&list, format!("ffconcat version 1.0\nfile '{}'\n", clip.display())).unwrap();
        assert!(e.facts(&list).await.is_err());
        std::fs::write(&list, "#EXTM3U\n#EXTINF:3,\nclip.mov\n#EXT-X-ENDLIST\n").unwrap();
        assert!(e.facts(&list).await.is_err());
    }
}
