//! Shrinking on a phone. There is no FFmpeg there, so the app around SharD
//! (android/…/Shrinker.java, ios/Shrinker.swift) does it with the phone's own
//! video chip. This is the core's side: one function that takes a question
//! and its argument as JSON and answers in JSON.
//!
//! codecs {} -> {codecs}; facts {input} -> what `read_facts` reads; picture
//! {input, output, at}; encode {id, input, output, hdr, and the plan's own
//! fields} -> {frames, with} or {over}; progress {} -> {part}; cancel {id}. A failure is
//! {error}. `room` in encode is what picture and sound may take together: the
//! app watches the size and corrects the encoder on the way. When even its least
//! is far too much it stops, and `over` is how many bytes it would have been.
//! Before that it may leave out frames, down to one in `thin`. `soft` asks for
//! the encoder that isn't the video chip's (Android). `with` names the encoder.

use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use serde_json::{json, Value};

use super::plan::{Audio, Plan, Source};
use crate::error::{Error, Result};
use crate::util;

pub type Ask = fn(&str, &str) -> String;

static APP: OnceLock<Ask> = OnceLock::new();

/// Called by the phone app before the server starts.
pub fn set(ask: Ask) {
    let _ = APP.set(ask);
}

pub fn installed() -> Option<Phone> {
    APP.get().map(|ask| Phone(*ask))
}

#[derive(Clone, Copy, Debug)]
pub struct Phone(pub Ask);

/// What an encoder may do to get under a limit.
#[derive(Clone, Copy, Debug)]
pub struct How {
    pub soft: bool,
    /// it may leave out all but one of so many frames
    pub thin: u32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Encoded {
    /// it was stopped because it was going to be that large
    pub over: Option<u64>,
    /// frames a second it really has, where the encoder may leave some out
    pub fps: Option<f64>,
}

/// Tells the app to stop, when the task that waits for it is dropped.
struct Running(Ask, String);

impl Drop for Running {
    fn drop(&mut self) {
        (self.0)("cancel", &json!({"id": self.1}).to_string());
    }
}

impl Phone {
    async fn ask(self, what: &'static str, argument: Value) -> Result<Value> {
        let answer = tokio::task::spawn_blocking(move || (self.0)(what, &argument.to_string())).await.map_err(|e| Error::User(e.to_string()))?;
        let v: Value = serde_json::from_str(&answer).unwrap_or_else(|_| json!({"error": ""}));
        match v["error"].as_str() {
            Some("") => Err(Error::User("This phone couldn't do it.".into())),
            Some(e) => Err(Error::User(e.into())),
            None => Ok(v),
        }
    }

    pub async fn codecs(self) -> Result<Vec<String>> {
        let v = self.ask("codecs", json!({})).await?;
        Ok(["h264", "h265"].into_iter().filter(|c| v["codecs"].as_array().is_some_and(|l| l.iter().any(|x| x == c))).map(str::to_string).collect())
    }

    pub async fn facts(self, file: &Path) -> Result<Source> {
        let v = self.ask("facts", json!({"input": file.to_string_lossy()})).await?;
        read(std::fs::metadata(file)?.len(), &v)
    }

    pub async fn picture(self, file: &Path, at: f64, to: &Path) -> Result<()> {
        self.ask("picture", json!({"input": file.to_string_lossy(), "output": to.to_string_lossy(), "at": at})).await.map(|_| ())
    }

    pub async fn encode(self, file: &Path, s: &Source, p: &Plan, bps: f64, how: How, to: &Path, mut on: impl FnMut(f64)) -> Result<Encoded> {
        let id = util::new_id();
        let mut job = serde_json::to_value(p)?;
        job["id"] = json!(id);
        job["input"] = json!(file.to_string_lossy());
        job["output"] = json!(to.to_string_lossy());
        job["video_bps"] = json!(bps.round());
        job["audio_bps"] = json!(p.audio_bps.round());
        if p.most.is_some() {
            job["room"] = json!(((bps + p.audio_bps) * p.duration / 8.0).round());
        }
        job["hdr"] = json!(s.hdr);
        job["soft"] = json!(how.soft);
        job["thin"] = json!(how.thin);
        let _running = Running(self.0, id);
        let work = self.ask("encode", job);
        tokio::pin!(work);
        loop {
            tokio::select! {
                r = &mut work => return r.map(|v| {
                    let with = v["with"].as_str().unwrap_or("");
                    if !with.is_empty() {
                        crate::log_info!("Shrunk with {with}, {} frames in {:.0} seconds", v["frames"], p.duration);
                    }
                    Encoded { over: v["over"].as_f64().map(|n| n as u64), fps: v["frames"].as_f64().map(|n| n / p.duration) }
                }),
                _ = tokio::time::sleep(Duration::from_millis(500)) => {
                    let now: Value = serde_json::from_str(&(self.0)("progress", "{}")).unwrap_or_default();
                    on(now["part"].as_f64().unwrap_or(0.0).clamp(0.0, 1.0));
                }
            }
        }
    }
}

fn read(bytes: u64, v: &Value) -> Result<Source> {
    let number = |v: &Value| v.as_f64().filter(|n| n.is_finite() && *n > 0.0);
    let text = |v: &Value| v.as_str().unwrap_or("").to_string();
    let duration = number(&v["duration"]).ok_or_else(|| Error::User("SharD can't tell how long this video is.".into()))?;
    let side = |v: &Value| number(v).filter(|n| *n <= 32_768.0).map(|n| n.round() as u32);
    let (Some(width), Some(height)) = (side(&v["width"]), side(&v["height"])) else {
        return Err(Error::User("SharD can't tell this video's size.".into()));
    };
    let all_bps = bytes as f64 * 8.0 / duration;
    let audio = v["audio"].as_object().map(|a| Audio { stream: 0, codec: text(&a["codec"]), bps: a.get("bps").and_then(number).unwrap_or(128_000.0f64.min(all_bps / 4.0)) });
    Ok(Source {
        bytes,
        duration,
        width,
        height,
        fps: number(&v["fps"]).unwrap_or(30.0).min(240.0),
        codec: text(&v["codec"]),
        video_bps: number(&v["video_bps"]).unwrap_or(all_bps - audio.as_ref().map_or(0.0, |a| a.bps)).max(1_000.0),
        audio,
        hdr: v["hdr"] == true,
        pixels: if v["simple"] == true { "yuv420p".into() } else { String::new() },
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::super::plan::Wishes;
    use super::super::video::Engine;
    use super::*;

    /// A phone whose encoder gives twice the bits it is asked for.
    fn generous(what: &str, argument: &str) -> String {
        let a: Value = serde_json::from_str(argument).unwrap();
        let v = match what {
            "codecs" => json!({"codecs": ["h265", "h264", "strange"]}),
            "facts" => json!({"duration": 10.0, "width": 1080.0, "height": 1920.0, "fps": 30.0, "codec": "hevc", "video_bps": 0, "hdr": true, "simple": false, "audio": {"codec": "aac", "bps": 128_000}}),
            "encode" if a["output"].as_str().unwrap().contains("broken") => json!({"error": "It stopped"}),
            "encode" => {
                assert!(a["hdr"] == true && a["copy"] == false && a["id"].is_string() && a["codec"] == "h264");
                let bytes = (a["video_bps"].as_f64().unwrap() * 2.0 + a["audio_bps"].as_f64().unwrap()) * a["duration"].as_f64().unwrap() / 8.0;
                std::fs::write(a["output"].as_str().unwrap(), vec![0; bytes as usize]).unwrap();
                json!({})
            }
            _ => json!({}),
        };
        v.to_string()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn keeps_to_the_limit_with_a_phones_encoder() {
        let d = tempfile::tempdir().unwrap();
        let film = d.path().join("film");
        std::fs::write(&film, vec![1; 20_000_000]).unwrap();
        let e = Engine::of_phone(Phone(generous)).await.unwrap();
        assert_eq!(e.codecs(), ["h264", "h265"]);
        let s = e.facts(&film).await.unwrap();
        assert_eq!((s.width, s.height, s.hdr, s.video_bps), (1080, 1920, true, 16_000_000.0 - 128_000.0));
        let w = Wishes { limit: Some(5_000_000), ..Default::default() };
        let mut tries = 0;
        let made = e.shrink(&film, &s, &w, None, d.path(), |p| tries = tries.max(p.attempt)).await.unwrap();
        assert!(made.bytes <= 5_000_000 && made.bytes > 2_000_000 && made.chip.is_none(), "{}", made.bytes);

        let broken = d.path().join("broken");
        std::fs::create_dir(&broken).unwrap();
        let err = e.shrink(&film, &s, &w, None, &broken, |_| ()).await.err().unwrap();
        assert_eq!(err.to_string(), "It stopped");
    }

    /// An encoder like Apple's: it spends a least on each frame, whatever it is
    /// asked for, and above that comes out 60% over.
    fn stubborn(what: &str, argument: &str) -> String {
        let a: Value = serde_json::from_str(argument).unwrap();
        let n = |k: &str| a[k].as_f64().unwrap();
        let v = match what {
            "codecs" => json!({"codecs": ["h264"]}),
            "facts" => json!({"duration": 4.0, "width": 720.0, "height": 1280.0, "fps": 30.0, "codec": "h264", "video_bps": 1e6, "simple": true, "audio": {"codec": "aac", "bps": 128_000}}),
            "encode" => {
                let least = (n("width") * n("height") / (720.0 * 1280.0)).powf(0.75) * n("fps") * 28_000.0;
                let bytes = ((n("video_bps") * 1.6).max(least) + n("audio_bps")) * n("duration") / 8.0;
                std::fs::write(a["output"].as_str().unwrap(), vec![0; bytes as usize]).unwrap();
                json!({})
            }
            _ => json!({}),
        };
        v.to_string()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_tight_limit_with_an_encoder_that_has_a_least() {
        let d = tempfile::tempdir().unwrap();
        let film = d.path().join("film");
        std::fs::write(&film, vec![1; 600_000]).unwrap();
        let e = Engine::of_phone(Phone(stubborn)).await.unwrap();
        let s = e.facts(&film).await.unwrap();
        for limit in [80_000, 100_000, 120_000, 300_000] {
            let mut tries = 0;
            let w = Wishes { limit: Some(limit), ..Default::default() };
            let made = e.shrink(&film, &s, &w, None, d.path(), |p| tries = tries.max(p.attempt)).await.unwrap();
            println!("{limit}: {} bytes, {}x{} at {}", made.bytes, made.plan.width, made.plan.height, made.plan.fps);
            assert!(made.bytes <= limit, "{} of {limit}", made.bytes);
        }
        // a picture and rate the person chose stay as they are
        let w = Wishes { limit: Some(100_000), side: Some(720), fps: Some(30.0), ..Default::default() };
        assert!(e.shrink(&film, &s, &w, None, d.path(), |_| ()).await.is_err());
    }

    static ASKED: std::sync::Mutex<Vec<(f64, f64)>> = std::sync::Mutex::new(Vec::new());

    /// An encoder with a least that is stopped early when that is too much, as the apps do it.
    fn stopped(what: &str, argument: &str) -> String {
        let a: Value = serde_json::from_str(argument).unwrap();
        let n = |k: &str| a[k].as_f64().unwrap();
        let v = match what {
            "codecs" => json!({"codecs": ["h264"]}),
            "facts" => json!({"duration": 20.0, "width": 854.0, "height": 480.0, "fps": 30.0, "codec": "h264", "video_bps": 280_000, "simple": true, "audio": {"codec": "aac", "bps": 64_000}}),
            "encode" => {
                ASKED.lock().unwrap().push((n("height"), n("fps")));
                // Android's emulator: 413,946 bytes at 360p and 300,434 at 240p, of which 101,800 aren't picture
                let least = (n("height") / 360.0).powf(1.1) * n("fps") / 30.0 * 312_100.0;
                let bytes = least.max(191_209.0) + 101_800.0;
                if bytes > 298_950.0 {
                    return json!({"over": bytes}).to_string();
                }
                std::fs::write(a["output"].as_str().unwrap(), vec![0; bytes as usize]).unwrap();
                json!({})
            }
            _ => json!({}),
        };
        v.to_string()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn finds_a_picture_that_fits_without_another_try() {
        let d = tempfile::tempdir().unwrap();
        let film = d.path().join("film");
        std::fs::write(&film, vec![1; 854_143]).unwrap();
        let e = Engine::of_phone(Phone(stopped)).await.unwrap();
        let s = e.facts(&film).await.unwrap();
        let made = e.shrink(&film, &s, &Wishes { limit: Some(298_950), ..Default::default() }, None, d.path(), |_| ()).await.unwrap();
        assert!(made.tries == 1 && made.bytes <= 298_950);
        assert_eq!(*ASKED.lock().unwrap(), [(360.0, 30.0), (240.0, 15.0)]);
    }

    static WAYS: std::sync::Mutex<Vec<(bool, f64)>> = std::sync::Mutex::new(Vec::new());

    /// A chip that doesn't go low enough, and Android's own encoder, which leaves out frames.
    fn coarse(what: &str, argument: &str) -> String {
        let a: Value = serde_json::from_str(argument).unwrap();
        let v = match what {
            "encode" => {
                WAYS.lock().unwrap().push((a["soft"] == true, a["thin"].as_f64().unwrap()));
                if a["soft"] == true {
                    std::fs::write(a["output"].as_str().unwrap(), vec![0; 19_500_000]).unwrap();
                    json!({"frames": 13_420, "with": "c2.android.avc.encoder"})
                } else {
                    json!({"over": 30_000_000})
                }
            }
            "facts" => json!({"duration": 1342.0, "width": 1920.0, "height": 1080.0, "fps": 59.8, "codec": "h264", "video_bps": 3_930_000, "simple": true, "audio": {"codec": "aac", "bps": 128_000}}),
            _ => return stopped(what, argument),
        };
        v.to_string()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn goes_on_with_the_other_encoder() {
        let d = tempfile::tempdir().unwrap();
        let film = d.path().join("film");
        std::fs::File::create(&film).unwrap().set_len(681_000_000).unwrap();
        let e = Engine::of_phone(Phone(coarse)).await.unwrap();
        let s = e.facts(&film).await.unwrap();
        let w = Wishes { limit: Some(20_000_000), ..Default::default() };
        let made = e.shrink(&film, &s, &w, None, d.path(), |_| ()).await.unwrap();
        assert_eq!((made.tries, made.plan.side(), made.plan.fps), (1, 240, 10.0));
        assert_eq!(*WAYS.lock().unwrap(), [(false, 2.0), (true, 9.0)]);
        // a rate the person chose stays
        WAYS.lock().unwrap().clear();
        e.shrink(&film, &s, &Wishes { fps: Some(30.0), ..w }, None, d.path(), |_| ()).await.unwrap();
        assert!(WAYS.lock().unwrap().iter().all(|(_, thin)| *thin == 1.0));
    }

    #[test]
    fn answers_that_make_no_sense() {
        assert!(read(1, &json!({"width": 10, "height": 10})).is_err());
        assert!(read(1, &json!({"duration": 4, "width": 0, "height": 10})).is_err());
        assert!(read(1, &json!({"duration": 4, "width": 1e12, "height": 10})).is_err());
    }
}
