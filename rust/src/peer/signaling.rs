//! How two PCs find each other: sealed notes left in Discord (no SharD
//! server). The downloading PC posts an offer; the PC with the file edits the
//! same message to add its answer. Between your own PCs the notes go in
//! #shard-peers via your bot; for a share link, through the link's webhook.
//! Official endpoints only, never a user account.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use reqwest::Method;
use serde_json::{json, Value};

use crate::error::{Error, Result};
use crate::storage::discord::{id_string, DiscordSetup, Net};
use crate::storage::webhook::{send, WebhookClient};
use crate::util;

pub const PEER_CHANNEL_NAME: &str = "shard-peers";
pub const PEER_CHANNEL_TOPIC: &str = "SharD direct transfers between your PCs (sealed notes, deleted after use).";
pub const OFFER_PREFIX: &str = "shardp1:";
pub const ANSWER_MARK: &str = "\nshardp1a:";
pub const DISCORD_EPOCH_MS: i64 = 1_420_070_400_000;
pub const MAX_CONTENT: usize = 2000;

pub fn snowflake_at(ts: f64) -> u64 {
    (((ts * 1000.0) as i64 - DISCORD_EPOCH_MS).max(0) as u64) << 22
}

pub fn offer_content(sealed: &str) -> String {
    format!("{OFFER_PREFIX}{sealed}")
}

pub fn answered_content(content: &str, sealed_answer: &str) -> Result<String> {
    let base = content.split(ANSWER_MARK).next().unwrap_or("");
    let out = format!("{base}{ANSWER_MARK}{sealed_answer}");
    if out.len() > MAX_CONTENT {
        return Err(Error::Invalid("signal too long".into()));
    }
    Ok(out)
}

/// `(sealed offer, sealed answer)` from a note, None if it isn't one.
pub fn split_content(content: &str) -> Option<(String, Option<String>)> {
    let body = content.strip_prefix(OFFER_PREFIX)?;
    match body.split_once(ANSWER_MARK) {
        Some((o, a)) => Some((o.to_string(), Some(a.to_string()).filter(|a| !a.is_empty()))),
        None => Some((body.to_string(), None)),
    }
}

fn ok(status: u16, what: &str) -> Result<()> {
    if status == 401 || status == 403 {
        return Err(Error::Auth(format!("Discord refused {what} ({status})")));
    }
    if status >= 400 && status != 404 {
        return Err(Error::Storage(format!("Discord returned {status} for {what}")));
    }
    Ok(())
}

/// The user's own bot: find or create #shard-peers, post, read, edit and
/// delete notes, list what is new in a channel.
pub struct BotSignals {
    pub setup: DiscordSetup,
    pub guild_id: String,
    peer_channel: Mutex<Option<String>>,
}

impl BotSignals {
    pub fn new(net: &Net, bot_token: &str, guild_id: &str) -> Result<BotSignals> {
        if !util::is_snowflake(guild_id) {
            return Err(Error::Invalid("Invalid server id".into()));
        }
        Ok(BotSignals { setup: DiscordSetup::new(net, bot_token), guild_id: guild_id.into(), peer_channel: Mutex::new(None) })
    }

    async fn call(&self, method: Method, path: &str, body: Option<Value>, query: &[(&str, String)], what: &str) -> Result<(u16, Value)> {
        let resp = send(|| {
            let mut r = self.setup.req(method.clone(), path).query(query);
            if let Some(b) = &body {
                r = r.json(b);
            }
            r
        })
        .await?;
        let s = resp.status().as_u16();
        ok(s, what)?;
        Ok((s, resp.json().await.unwrap_or(Value::Null)))
    }

    pub async fn channels(&self) -> Result<Vec<Value>> {
        let (s, v) = self.call(Method::GET, &format!("/guilds/{}/channels", self.guild_id), None, &[], "the channel list").await?;
        if s != 200 {
            return Err(Error::Storage("The bot can't see your server's channels".into()));
        }
        Ok(v.as_array().cloned().unwrap_or_default().into_iter().filter(|c| c.is_object()).collect())
    }

    pub async fn peer_channel(&self, create: bool, channels: Option<&[Value]>) -> Result<Option<String>> {
        if let Some(c) = self.peer_channel.lock().unwrap().clone() {
            return Ok(Some(c));
        }
        let owned;
        let chans = match channels {
            Some(c) => c,
            None => {
                owned = self.channels().await?;
                &owned
            }
        };
        for ch in chans {
            if ch.get("type").and_then(|t| t.as_i64()) == Some(0) && util::as_str(ch.get("name")) == PEER_CHANNEL_NAME {
                let id = id_string(ch.get("id"));
                *self.peer_channel.lock().unwrap() = Some(id.clone());
                return Ok(Some(id));
            }
        }
        if !create {
            return Ok(None);
        }
        let ch = self.setup.create_private_channel(&self.guild_id, PEER_CHANNEL_NAME, PEER_CHANNEL_TOPIC).await?;
        let id = id_string(ch.get("id"));
        *self.peer_channel.lock().unwrap() = Some(id.clone());
        Ok(Some(id))
    }

    pub async fn post(&self, channel: &str, content: &str) -> Result<String> {
        let (s, v) = self.call(Method::POST, &format!("/channels/{channel}/messages"), Some(json!({"content": content, "flags": 4096})), &[], "posting a note").await?;
        if s == 404 {
            *self.peer_channel.lock().unwrap() = None; // deleted in Discord: found or made again next time
        }
        if s != 200 && s != 201 {
            return Err(Error::Storage(format!("Discord returned {s} posting a note")));
        }
        Ok(id_string(v.get("id")))
    }

    pub async fn read(&self, channel: &str, mid: &str) -> Result<Option<String>> {
        let (s, v) = self.call(Method::GET, &format!("/channels/{channel}/messages/{mid}"), None, &[], "reading a note").await?;
        Ok(if s == 404 { None } else { Some(util::as_str(v.get("content")).to_string()) })
    }

    pub async fn edit(&self, channel: &str, mid: &str, content: &str) -> Result<()> {
        self.call(Method::PATCH, &format!("/channels/{channel}/messages/{mid}"), Some(json!({"content": content})), &[], "answering a note").await?;
        Ok(())
    }

    pub async fn delete(&self, channel: &str, mid: &str) -> Result<()> {
        self.call(Method::DELETE, &format!("/channels/{channel}/messages/{mid}"), None, &[], "deleting a note").await?;
        Ok(())
    }

    /// Messages after `after` (oldest first); with None, the newest `limit`.
    pub async fn messages_after(&self, channel: &str, after: Option<u64>, limit: usize) -> Result<Vec<Value>> {
        let mut q = vec![("limit", limit.to_string())];
        if let Some(a) = after {
            q.push(("after", a.to_string()));
        }
        let (s, v) = self.call(Method::GET, &format!("/channels/{channel}/messages"), None, &q, "reading notes").await?;
        if s != 200 {
            return Ok(vec![]);
        }
        let mut msgs: Vec<Value> = v.as_array().cloned().unwrap_or_default().into_iter().filter(|m| m.is_object()).collect();
        msgs.sort_by_key(|m| id_string(m.get("id")).parse::<u64>().unwrap_or(0));
        Ok(msgs)
    }
}

/// Where the downloading PC leaves its note.
pub trait Rendezvous: Send + Sync {
    fn post<'a>(&'a self, content: &'a str) -> BoxFuture<'a, Result<String>>;
    fn read<'a>(&'a self, mid: &'a str) -> BoxFuture<'a, Result<Option<String>>>;
    fn remove<'a>(&'a self, mid: &'a str) -> BoxFuture<'a, Result<()>>;
}

pub struct OwnRendezvous {
    pub bot: std::sync::Arc<BotSignals>,
    pub channel: String,
}

impl Rendezvous for OwnRendezvous {
    fn post<'a>(&'a self, c: &'a str) -> BoxFuture<'a, Result<String>> {
        Box::pin(self.bot.post(&self.channel, c))
    }
    fn read<'a>(&'a self, m: &'a str) -> BoxFuture<'a, Result<Option<String>>> {
        Box::pin(self.bot.read(&self.channel, m))
    }
    fn remove<'a>(&'a self, m: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.bot.delete(&self.channel, m))
    }
}

pub struct HookRendezvous(pub WebhookClient);

impl Rendezvous for HookRendezvous {
    fn post<'a>(&'a self, c: &'a str) -> BoxFuture<'a, Result<String>> {
        Box::pin(self.0.post_text(c))
    }
    fn read<'a>(&'a self, m: &'a str) -> BoxFuture<'a, Result<Option<String>>> {
        Box::pin(self.0.read_text(m))
    }
    fn remove<'a>(&'a self, m: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.0.delete_message(m))
    }
}

/// Poll the note until it carries an answer (sealed), or give up.
pub async fn wait_for_answer(rv: &dyn Rendezvous, mid: &str, timeout: Duration, every: Duration, stop: &(dyn Fn() -> bool + Send + Sync)) -> Option<String> {
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        if stop() {
            return None;
        }
        if let Ok(Some(c)) = rv.read(mid).await {
            if let Some((_, Some(a))) = split_content(&c) {
                return Some(a);
            }
        }
        tokio::time::sleep(every).await;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes() {
        let c = offer_content("AAA");
        assert_eq!(split_content(&c), Some(("AAA".into(), None)));
        let a = answered_content(&c, "BBB").unwrap();
        assert_eq!(split_content(&a), Some(("AAA".into(), Some("BBB".into()))));
        assert_eq!(split_content("hello"), None);
        assert!(snowflake_at(1_700_000_000.0) > 0);
    }
}
