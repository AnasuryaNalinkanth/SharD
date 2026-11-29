//! Share-link webhooks: post a piece, read a webhook message back (a fresh
//! signed attachment link) and delete the webhook. Uses only the webhook's
//! own token, never a bot token. Also the notes used for direct-transfer
//! signaling through a link.

use bytes::Bytes;
use futures_util::future::BoxFuture;
use reqwest::{Method, RequestBuilder, Response};
use serde_json::{json, Value};

use super::discord::{piece_name, retry_after_of, transport_err, Net};
use super::{Caps, Storage};
use crate::error::{Error, Result};
use crate::util;

const MAX_429_WAITS: usize = 6;

/// Send with 429 handling (used by webhooks and signaling).
pub async fn send(build: impl Fn() -> RequestBuilder) -> Result<Response> {
    for _ in 0..=MAX_429_WAITS {
        let resp = build().send().await.map_err(|e| transport_err(e, "Discord request failed"))?;
        let s = resp.status().as_u16();
        if s == 429 {
            let headers = resp.headers().clone();
            let body: Value = resp.json().await.unwrap_or(Value::Null);
            tokio::time::sleep(std::time::Duration::from_secs_f64(retry_after_of(&body, &headers))).await;
            continue;
        }
        if s >= 500 {
            return Err(Error::Transient(format!("Discord returned {s}")));
        }
        if resp.headers().get("x-ratelimit-remaining").and_then(|v| v.to_str().ok()) == Some("0") {
            let wait = resp
                .headers()
                .get("x-ratelimit-reset-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(0.0)
                .clamp(0.0, 60.0);
            tokio::time::sleep(std::time::Duration::from_secs_f64(wait)).await;
        }
        return Ok(resp);
    }
    Err(Error::Transient("Discord kept rate limiting the request".into()))
}

pub fn valid_token(t: &str) -> bool {
    (20..=120).contains(&t.len()) && t.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-'))
}

pub struct WebhookClient {
    net: Net,
    pub webhook_id: String,
    token: String,
    caps: Caps,
}

impl std::fmt::Debug for WebhookClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "WebhookClient(webhook_id={:?})", self.webhook_id)
    }
}

impl WebhookClient {
    pub fn new(net: &Net, webhook_id: &str, token: &str) -> Result<WebhookClient> {
        if !util::is_snowflake(webhook_id) || !valid_token(token) {
            return Err(Error::Invalid("Not a valid share link".into()));
        }
        Ok(WebhookClient {
            net: net.clone(),
            webhook_id: webhook_id.to_string(),
            token: token.to_string(),
            caps: Caps { name: "link".into(), max_object_bytes: 25 * 1024 * 1024, can_list: false },
        })
    }

    fn base(&self) -> String {
        format!("{}/webhooks/{}/{}", self.net.api, self.webhook_id, self.token)
    }

    fn req(&self, method: Method, url: &str) -> RequestBuilder {
        self.net.http.request(method, url).timeout(std::time::Duration::from_secs(60))
    }

    /// Post one attachment; returns the message id.
    pub async fn post(&self, data: Bytes) -> Result<String> {
        let filename = piece_name();
        let payload = json!({"attachments": [{"id": 0, "filename": filename}]}).to_string();
        let url = format!("{}?wait=true", self.base());
        let len = data.len() as u64;
        let resp = send(|| {
            let part = reqwest::multipart::Part::stream_with_length(data.clone(), len)
                .file_name(filename.clone())
                .mime_str("application/octet-stream")
                .unwrap();
            self.req(Method::POST, &url)
                .multipart(reqwest::multipart::Form::new().text("payload_json", payload.clone()).part("files[0]", part))
        })
        .await?;
        let s = resp.status().as_u16();
        if matches!(s, 401 | 403 | 404) {
            return Err(Error::LinkGone("The share link's webhook is gone".into()));
        }
        if s != 200 && s != 201 {
            return Err(Error::Storage(format!("Discord upload failed with {s}")));
        }
        let msg: Value = resp.json().await.map_err(|e| transport_err(e, "Discord answer"))?;
        let atts = msg.get("attachments").and_then(|a| a.as_array()).cloned().unwrap_or_default();
        if atts.len() != 1 || atts[0].get("size").and_then(|x| x.as_u64()) != Some(len) {
            return Err(Error::Transient("Discord did not confirm the attachment".into()));
        }
        Ok(super::discord::id_string(msg.get("id")))
    }

    pub async fn get_piece(&self, message_id: &str) -> Result<Bytes> {
        if !util::is_snowflake(message_id) {
            return Err(Error::Storage("Invalid piece reference in share link".into()));
        }
        let url = format!("{}/messages/{message_id}", self.base());
        let resp = send(|| self.req(Method::GET, &url)).await?;
        let s = resp.status().as_u16();
        if matches!(s, 401 | 403 | 404) {
            return Err(Error::LinkGone("This link was revoked or has expired".into()));
        }
        if s != 200 {
            return Err(Error::Storage(format!("Discord returned {s} for the share link")));
        }
        let msg: Value = resp.json().await.map_err(|e| transport_err(e, "Discord answer"))?;
        let Some(link) = msg.get("attachments").and_then(|a| a.get(0)).and_then(|a| a.get("url")).and_then(|u| u.as_str()) else {
            return Err(Error::ObjectNotFound(message_id.into()));
        };
        let cdn = self
            .net
            .http
            .get(link)
            .timeout(std::time::Duration::from_secs(120))
            .send()
            .await
            .map_err(|e| transport_err(e, "Download failed"))?;
        match cdn.status().as_u16() {
            200 => cdn.bytes().await.map_err(|e| transport_err(e, "Download failed")),
            404 => Err(Error::ObjectNotFound(message_id.into())),
            s => Err(Error::Transient(format!("Discord CDN returned {s}"))),
        }
    }

    pub async fn post_text(&self, content: &str) -> Result<String> {
        let url = format!("{}?wait=true", self.base());
        let resp = send(|| self.req(Method::POST, &url).json(&json!({"content": content}))).await?;
        let s = resp.status().as_u16();
        if matches!(s, 401 | 403 | 404) {
            return Err(Error::LinkGone("The share link's webhook is gone".into()));
        }
        if s != 200 && s != 201 {
            return Err(Error::Storage(format!("Discord returned {s} posting a note")));
        }
        let v: Value = resp.json().await.map_err(|e| transport_err(e, "Discord answer"))?;
        Ok(super::discord::id_string(v.get("id")))
    }

    pub async fn read_text(&self, message_id: &str) -> Result<Option<String>> {
        if !util::is_snowflake(message_id) {
            return Err(Error::Storage("Invalid message id".into()));
        }
        let url = format!("{}/messages/{message_id}", self.base());
        let resp = send(|| self.req(Method::GET, &url)).await?;
        let s = resp.status().as_u16();
        if matches!(s, 401 | 403 | 404) {
            return Ok(None);
        }
        if s != 200 {
            return Err(Error::Storage(format!("Discord returned {s} reading a note")));
        }
        let v: Value = resp.json().await.map_err(|e| transport_err(e, "Discord answer"))?;
        Ok(Some(util::as_str(v.get("content")).to_string()))
    }

    pub async fn edit_text(&self, message_id: &str, content: &str) -> Result<()> {
        if !util::is_snowflake(message_id) {
            return Err(Error::Storage("Invalid message id".into()));
        }
        let url = format!("{}/messages/{message_id}", self.base());
        let resp = send(|| self.req(Method::PATCH, &url).json(&json!({"content": content}))).await?;
        match resp.status().as_u16() {
            200 | 404 => Ok(()),
            s => Err(Error::Storage(format!("Discord returned {s} answering a note"))),
        }
    }

    pub async fn delete_message(&self, message_id: &str) -> Result<()> {
        if !util::is_snowflake(message_id) {
            return Ok(());
        }
        let url = format!("{}/messages/{message_id}", self.base());
        let resp = send(|| self.req(Method::DELETE, &url)).await?;
        match resp.status().as_u16() {
            200 | 204 | 401 | 403 | 404 => Ok(()),
            s => Err(Error::Storage(format!("Discord returned {s} deleting a note"))),
        }
    }

    /// Kills the link. 404 means it is already gone, which is fine.
    pub async fn delete_webhook(&self) -> Result<()> {
        let url = self.base();
        let resp = send(|| self.req(Method::DELETE, &url)).await?;
        match resp.status().as_u16() {
            200 | 204 | 401 | 404 => Ok(()),
            s => Err(Error::Storage(format!("Discord returned {s} deleting the link"))),
        }
    }
}

/// A webhook works as a read-only piece source for restore and streaming
/// (refs are the webhook message ids).
impl Storage for WebhookClient {
    fn caps(&self) -> &Caps {
        &self.caps
    }
    fn put(&self, data: Bytes) -> BoxFuture<'_, Result<String>> {
        Box::pin(self.post(data))
    }
    fn get<'a>(&'a self, r: &'a str) -> BoxFuture<'a, Result<Bytes>> {
        Box::pin(self.get_piece(r))
    }
    fn delete<'a>(&'a self, _r: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async { Ok(()) })
    }
    fn health(&self) -> BoxFuture<'_, bool> {
        Box::pin(async { true })
    }
}
