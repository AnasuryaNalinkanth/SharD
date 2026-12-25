//! YouTube imports asked for on a phone and done by one of the same person's
//! computers. yt-dlp can't run in the phone apps, so the phone leaves a sealed
//! note in #shard-peers (`"t": "import"`). A computer with SharD open claims it
//! by adding its answer to the note, runs the import like one started there,
//! and keeps the answer up to date. When the files and their file list entries
//! are on Discord the phone reads the new entries and deletes the note.
//!
//! The note is the only record: a phone that was closed meanwhile finds its
//! own notes again when SharD opens. Deleting the note cancels the import.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use serde_json::{json, Map, Value};

use super::crypto::{open_signal, own_psk, seal_signal};
use super::signaling::{answered_content, offer_content, split_content, BotSignals};
use crate::error::{Error, Result};
use crate::library::backup::FOLDERS_KEY;
use crate::library::Library;
use crate::media::ytdlp::{youtube_link, Import, Importer, Link, Want};
use crate::storage::discord::id_string;
use crate::util;

/// A request nobody picked up is dropped after this long.
pub const MAX_AGE: f64 = 24.0 * 3600.0;
/// No computer answered for this long: say that one needs to be on.
const NOBODY_AFTER: f64 = 40.0;
/// A computer that claimed the import and then said nothing for this long is gone.
const SILENT_AFTER: f64 = 180.0;
/// How often a working computer repeats itself when nothing changed.
const HEARTBEAT: f64 = 45.0;
pub const NEEDS_COMPUTER: &str = "Needs one of your computers to be on, with SharD running and the same recovery key";

/// How often each side looks at a note (tests go faster).
#[derive(Clone, Copy)]
pub struct Pace {
    pub every: Duration,
    /// between claiming a note and checking that no other computer did too
    pub settle: Duration,
    /// a computer that can't do it lets the others go first
    pub yield_for: Duration,
}

impl Default for Pace {
    fn default() -> Pace {
        Pace { every: Duration::from_secs(4), settle: Duration::from_secs(2), yield_for: Duration::from_secs(20) }
    }
}

/// At most `max` bytes of `s`, cut between characters (a note holds 2000).
fn clip(s: &str, max: usize) -> String {
    let mut n = s.len().min(max);
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    s[..n].to_string()
}

fn word(m: &Map<String, Value>, k: &str) -> String {
    util::as_str(m.get(k)).chars().filter(|c| !c.is_control()).take(300).collect()
}

fn active(state: &str) -> bool {
    matches!(state, "queued" | "downloading" | "processing" | "storing")
}

// --- the computer ---------------------------------------------------------------------------

/// Whether a note is an import request this computer should look at.
pub fn is_request(note: &Map<String, Value>) -> bool {
    util::as_str(note.get("t")) == "import" && util::as_f64(note.get("ts")).is_some_and(|t| (util::now() - t).abs() < MAX_AGE)
}

/// One note being answered.
struct Desk {
    bot: Arc<BotSignals>,
    channel: String,
    mid: String,
    offer: String,
    psk: Vec<u8>,
    device: String,
    name: String,
}

impl Desk {
    async fn read(&self) -> Result<Option<(String, Option<String>)>> {
        Ok(self.bot.read(&self.channel, &self.mid).await?.and_then(|c| split_content(&c)))
    }

    /// Whether the note's answer is this computer's.
    fn mine(&self, answer: &Option<String>) -> bool {
        answer.as_ref().and_then(|a| open_signal(&self.psk, a).ok()).is_some_and(|a| util::as_str(a.get("dev")) == self.device)
    }

    async fn say(&self, mut what: Value) -> Result<()> {
        for (k, max) in [("title", 240), ("stage", 160), ("error", 240), ("folder_path", 160)] {
            if let Some(s) = what[k].as_str().map(|s| clip(s, max)) {
                what[k] = json!(s);
            }
        }
        what["t"] = json!("import");
        what["dev"] = json!(self.device);
        what["name"] = json!(self.name);
        what["ts"] = json!(util::now());
        let content = answered_content(&offer_content(&self.offer), &seal_signal(&self.psk, &what))?;
        self.bot.edit(&self.channel, &self.mid, &content).await
    }
}

fn report(j: &Import) -> Value {
    json!({"state": j.state, "title": j.title, "stage": j.stage, "progress": (j.progress * 100.0).round() / 100.0, "error": j.error,
           "kind": j.kind, "total": j.total, "stored": j.stored, "folder_path": j.folder_path})
}

/// Do an import another of this person's devices asked for.
#[allow(clippy::too_many_arguments)]
pub async fn serve(importer: Arc<Importer>, library: Weak<Library>, bot: Arc<BotSignals>, channel: String, mid: String, offer: String, psk: Vec<u8>, note: Map<String, Value>, device: String, name: String, pace: Pace) -> Result<()> {
    let desk = Desk { bot, channel, mid, offer, psk, device, name: clip(&name, 60) };
    let want = Want { mode: word(&note, "mode"), quality: word(&note, "quality") };
    let organize = note.get("organize").and_then(|o| o.as_bool()).unwrap_or(true);
    let link = word(&note, "url");
    if let Err(e) = importer.ready(&link, &want) {
        // another computer may have yt-dlp: this one only speaks up if none did
        tokio::time::sleep(pace.yield_for).await;
        if matches!(desk.read().await?, Some((_, None))) {
            desk.say(json!({"state": "failed", "error": format!("{}: {e}", desk.name)})).await?;
        }
        return Ok(());
    }
    desk.say(json!({"state": "queued", "stage": "Waiting"})).await?;
    tokio::time::sleep(pace.settle).await;
    match desk.read().await? {
        Some((_, a)) if desk.mine(&a) => {}
        _ => return Ok(()), // another computer was a moment later, or it was cancelled
    }
    let started = {
        let lib = library.upgrade().ok_or(Error::Stopping)?;
        importer.start(&lib, &link, want, "", organize)
    };
    let id = match started {
        Ok(j) => j.id,
        Err(e) => return desk.say(json!({"state": "failed", "error": e.to_string()})).await,
    };
    let mut said = Value::Null;
    let mut said_at = 0.0;
    loop {
        tokio::time::sleep(pace.every).await;
        let lib = library.upgrade().ok_or(Error::Stopping)?;
        if let Ok(None) = desk.read().await {
            // the phone took its note back
            let _ = importer.cancel(&id);
            return Ok(());
        }
        let Some(job) = importer.job(&id) else { return desk.say(json!({"state": "failed", "error": "The import was removed on the computer"})).await };
        let mut now = report(&job);
        if job.state == "done" {
            now = stored(&lib, &job).await;
        }
        if now != said || util::now() - said_at > HEARTBEAT {
            if let Err(e) = desk.say(now.clone()).await {
                crate::log_info!("Could not update an import request: {e}");
                continue;
            }
            said = now.clone();
            said_at = util::now();
        }
        if !active(util::as_str(now.get("state"))) {
            return Ok(());
        }
    }
}

/// "done" for the phone means stored on Discord and in the backed-up file
/// list, not only handed to Transfers.
async fn stored(lib: &Arc<Library>, job: &Import) -> Value {
    let mut out = report(job);
    let (mut waiting, mut failed, mut bytes, mut total) = (0, 0, 0u64, 0u64);
    for (tid, file_id) in &job.uploads {
        match lib.transfers.job(tid) {
            Some(t) if t.state == "failed" || t.state == "cancelled" => failed += 1,
            Some(t) => {
                bytes += t.done_bytes.min(t.size);
                total += t.size;
                if t.state != "done" {
                    waiting += 1;
                }
            }
            None if lib.store().exists(file_id) => {}
            None => failed += 1,
        }
    }
    if waiting > 0 {
        out["state"] = json!("storing");
        out["stage"] = json!("Uploading to your storage");
        out["progress"] = json!((bytes as f64 / total.max(1) as f64 * 100.0).round() / 100.0);
        return out;
    }
    let ours: HashSet<&str> = job.uploads.iter().map(|(_, f)| f.as_str()).collect();
    if ours.iter().any(|f| lib.store().load(f).is_ok_and(|m| m.provider == "local")) {
        out["state"] = json!("failed");
        out["error"] = json!("The computer keeps new files only on itself. Connect its Discord storage in Settings.");
        return out;
    }
    let Some(backup) = lib.backup() else {
        out["state"] = json!("failed");
        out["error"] = json!("The computer isn't connected to your Discord storage");
        return out;
    };
    if backup.pending().iter().any(|k| ours.contains(k.as_str()) || k == FOLDERS_KEY) {
        backup.sync().await;
        out["state"] = json!("storing");
        out["stage"] = json!("Updating your file list");
        return out;
    }
    if failed > 0 && failed == job.uploads.len() {
        out["state"] = json!("failed");
        out["error"] = json!("The upload failed. See Transfers on the computer.");
        return out;
    }
    let kept = job.uploads.len() - failed;
    out["stored"] = json!(kept);
    out["stage"] = json!(match (job.kind.as_str(), kept) {
        ("video", _) => "In your library".to_string(),
        (_, n) if n < job.total => format!("{n} of {} in your library", job.total),
        (_, n) => format!("{n} in your library"),
    });
    out
}

// --- the phone ------------------------------------------------------------------------------

struct Ask {
    job: Import,
    /// the last answer's time stamp, and when it was first seen here
    heard: (f64, f64),
}

/// The imports this phone asked for.
#[derive(Default)]
pub struct Errands {
    asks: Mutex<Vec<Ask>>,
    pub pace: Mutex<Pace>,
}

impl Errands {
    pub fn list(&self) -> Vec<Import> {
        self.asks.lock().unwrap().iter().rev().map(|a| a.job.clone()).collect()
    }

    pub fn clear(&self) {
        self.asks.lock().unwrap().retain(|a| active(&a.job.state));
    }

    /// Another person signed in, or nobody is.
    pub fn forget(&self) {
        self.asks.lock().unwrap().clear();
    }

    fn update<T>(&self, id: &str, f: impl FnOnce(&mut Ask) -> T) -> Option<T> {
        self.asks.lock().unwrap().iter_mut().find(|a| a.job.id == id).map(f)
    }

    pub async fn start(self: &Arc<Self>, lib: &Arc<Library>, link: &str, want: Want, organize: bool) -> Result<Import> {
        let (url, kind) = match youtube_link(link).ok_or_else(|| Error::User("That isn't a link to a YouTube video, playlist or album".into()))? {
            Link::Video(u) => (u, "video"),
            Link::List { url, album } => (url, if album { "album" } else { "playlist" }),
        };
        want.check(true)?; // the computer checks again with what it has
        let bot = lib.peer.bot().ok_or_else(|| Error::User("Connect your Discord storage first. Your computer and this phone meet there.".into()))?;
        let channel = bot.peer_channel(true, None).await?.ok_or_else(|| Error::Storage("no #shard-peers".into()))?;
        let note = json!({"t": "import", "v": 1, "dev": lib.peer.device_id(), "ts": util::now(), "url": url, "mode": want.mode, "quality": want.quality, "organize": organize});
        let mid = bot.post(&channel, &offer_content(&seal_signal(&own_psk(&lib.keyring().primary()), &note))).await?;
        let job = Import::asked(&mid, &url, &want, kind, organize, util::now());
        self.watch(lib, job.clone());
        Ok(job)
    }

    /// Take the request back. The computer stops when it sees the note is gone.
    pub async fn cancel(&self, lib: &Arc<Library>, id: &str) -> Result<Import> {
        let job = self
            .update(id, |a| {
                if active(&a.job.state) {
                    a.job.state = "cancelled".into();
                    a.job.stage = "Cancelled".into();
                }
                a.job.clone()
            })
            .ok_or_else(|| Error::NotFound("import".into()))?;
        Self::remove_note(lib, id).await;
        Ok(job)
    }

    async fn remove_note(lib: &Arc<Library>, mid: &str) {
        let Some(bot) = lib.peer.bot() else { return };
        let r = match bot.peer_channel(false, None).await {
            Ok(Some(ch)) => bot.delete(&ch, mid).await,
            Ok(None) => Ok(()),
            Err(e) => Err(e),
        };
        if let Err(e) = r {
            crate::log_info!("Could not delete an import request: {e}");
        }
    }

    /// Find this phone's own requests again after SharD was closed.
    pub async fn resume(self: &Arc<Self>, lib: &Arc<Library>) -> Result<usize> {
        let Some(bot) = lib.peer.bot() else { return Ok(0) };
        let Some(channel) = bot.peer_channel(false, None).await? else { return Ok(0) };
        let psks: Vec<[u8; 32]> = lib.keyring().all().iter().map(|k| own_psk(k)).collect();
        let known: HashSet<String> = self.asks.lock().unwrap().iter().map(|a| a.job.id.clone()).collect();
        let mut found = 0;
        for m in bot.messages_after(&channel, None, 100).await? {
            let mid = id_string(m.get("id"));
            let Some((offer, _)) = split_content(util::as_str(m.get("content"))) else { continue };
            let Some(note) = psks.iter().find_map(|p| open_signal(p, &offer).ok()) else { continue };
            if util::as_str(note.get("t")) != "import" || util::as_str(note.get("dev")) != lib.peer.device_id() || known.contains(&mid) {
                continue;
            }
            let link = word(&note, "url");
            let kind = match youtube_link(&link) {
                Some(Link::Video(_)) => "video",
                Some(Link::List { album: true, .. }) => "album",
                Some(Link::List { .. }) => "playlist",
                None => continue,
            };
            let want = Want { mode: word(&note, "mode"), quality: word(&note, "quality") };
            let organize = note.get("organize").and_then(|o| o.as_bool()).unwrap_or(true);
            self.watch(lib, Import::asked(&mid, &link, &want, kind, organize, util::as_f64(note.get("ts")).unwrap_or(0.0)));
            found += 1;
        }
        Ok(found)
    }

    /// Follow one request until it ends. Runs only while there is one.
    fn watch(self: &Arc<Self>, lib: &Arc<Library>, job: Import) {
        let id = job.id.clone();
        self.asks.lock().unwrap().push(Ask { job, heard: (0.0, util::now()) });
        let (me, lib) = (Arc::downgrade(self), Arc::downgrade(lib));
        tokio::spawn(async move {
            loop {
                let Some(every) = me.upgrade().map(|m| m.pace.lock().unwrap().every) else { return };
                tokio::time::sleep(every).await;
                let (Some(me), Some(lib)) = (me.upgrade(), lib.upgrade()) else { return };
                if !me.update(&id, |a| active(&a.job.state)).unwrap_or(false) {
                    return;
                }
                if let Err(e) = me.look(&lib, &id).await {
                    crate::log_info!("Could not check on an import: {e}"); // offline, say: try again
                }
            }
        });
    }

    async fn look(&self, lib: &Arc<Library>, id: &str) -> Result<()> {
        let bot = lib.peer.bot().ok_or_else(|| Error::Storage("Discord isn't connected".into()))?;
        let channel = bot.peer_channel(false, None).await?.ok_or_else(|| Error::Storage("no #shard-peers".into()))?;
        let fail = |why: String| {
            self.update(id, |a| {
                if active(&a.job.state) {
                    a.job.state = "failed".into();
                    a.job.stage = "Failed".into();
                    a.job.error = Some(why);
                }
            });
        };
        let Some((_, answer)) = bot.read(&channel, id).await?.and_then(|c| split_content(&c)) else {
            fail("The request was deleted in Discord".into());
            return Ok(());
        };
        let answer = answer.and_then(|a| lib.keyring().all().iter().find_map(|k| open_signal(&own_psk(k), &a).ok()));
        let Some(answer) = answer else {
            let age = self.update(id, |a| util::now() - a.job.created_at).unwrap_or(0.0);
            if age > MAX_AGE {
                bot.delete(&channel, id).await?;
                fail("None of your computers was on for a day".into());
            } else if age > NOBODY_AFTER {
                self.update(id, |a| a.job.stage = NEEDS_COMPUTER.into());
            }
            return Ok(());
        };
        let state = word(&answer, "state");
        let name = clip(&word(&answer, "name"), 60);
        let ts = util::as_f64(answer.get("ts")).unwrap_or(0.0);
        let silent = self
            .update(id, |a| {
                if a.heard.0 != ts {
                    a.heard = (ts, util::now());
                }
                util::now() - a.heard.1
            })
            .unwrap_or(0.0);
        if active(&state) && silent > SILENT_AFTER {
            bot.delete(&channel, id).await?;
            fail(format!("{name} stopped answering. Check that it is on, then try again."));
            return Ok(());
        }
        if state == "done" {
            // everything the computer wrote to the file list since the request
            let backup = lib.backup().ok_or_else(|| Error::Storage("Discord isn't connected".into()))?;
            backup.restore_since(id.parse().unwrap_or(0)).await?;
        }
        if !active(&state) {
            bot.delete(&channel, id).await?;
        }
        self.update(id, |a| {
            let j = &mut a.job;
            if !active(&j.state) {
                return; // cancelled meanwhile
            }
            j.state = if active(&state) || state == "done" || state == "cancelled" { state.clone() } else { "failed".into() };
            j.title = word(&answer, "title");
            j.stage = match state.as_str() {
                "done" | "cancelled" => word(&answer, "stage"),
                _ => format!("{} on {name}", word(&answer, "stage")),
            };
            j.progress = util::as_f64(answer.get("progress")).unwrap_or(0.0).clamp(0.0, 1.0);
            j.error = answer.get("error").and_then(|e| e.as_str()).map(|e| e.chars().take(300).collect());
            j.total = answer.get("total").and_then(|n| n.as_u64()).unwrap_or(0) as usize;
            j.stored = answer.get("stored").and_then(|n| n.as_u64()).unwrap_or(0) as usize;
            j.folder_path = word(&answer, "folder_path");
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_answers_fit_in_a_note() {
        let psk = own_psk(&crate::crypto::MasterKey::generate());
        let url = "https://www.youtube.com/playlist?list=OLAK5uy_l1m0thk3g31NmIIz_vMIbWtyv7eZixlH0";
        let ask = json!({"t": "import", "v": 1, "dev": "a".repeat(32), "ts": util::now(), "url": url, "mode": "audio", "quality": "best", "organize": true});
        let long = "é世".repeat(200);
        let say = json!({"state": "downloading", "title": clip(&long, 240), "stage": clip(&long, 160), "error": clip(&long, 240), "folder_path": clip(&long, 160), "progress": 0.33,
                         "kind": "playlist", "total": 300, "stored": 300, "t": "import", "dev": "a".repeat(32), "name": clip(&long, 60), "ts": util::now()});
        assert!(answered_content(&offer_content(&seal_signal(&psk, &ask)), &seal_signal(&psk, &say)).is_ok());
    }
}
