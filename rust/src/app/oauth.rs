//! Sign in with Discord: official OAuth2 authorization-code flow with PKCE
//! (no client secret in the .exe), `identify` scope only. The access token is
//! used once to read the profile, then revoked; nothing but the profile is
//! kept. This never sees the user's password or account token.

use std::collections::HashMap;
use std::sync::Mutex;

use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::storage::discord::Net;
use crate::util;

pub const AUTHORIZE_URL: &str = "https://discord.com/oauth2/authorize";
pub const ISSUER: &str = "https://discord.com";
pub const SCOPES: &str = "identify";
pub const PENDING_TTL: f64 = 600.0;

pub fn valid_client_id(id: &str) -> bool {
    (15..=22).contains(&id.len()) && id.bytes().all(|c| c.is_ascii_digit())
}

fn token_urlsafe(n: usize) -> String {
    let mut b = vec![0u8; n];
    util::fill_random(&mut b);
    util::b64u(&b)
}

pub fn challenge(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

pub struct DiscordOAuth {
    pub client_id: String,
    pub redirect_uri: String,
    net: Net,
    pending: Mutex<HashMap<String, (String, f64)>>,
}

impl DiscordOAuth {
    pub fn new(client_id: &str, redirect_uri: &str, net: &Net) -> Result<DiscordOAuth> {
        if !valid_client_id(client_id) {
            return Err(Error::Invalid("A Discord application ID is a 15 to 22 digit number".into()));
        }
        Ok(DiscordOAuth { client_id: client_id.into(), redirect_uri: redirect_uri.into(), net: net.clone(), pending: Mutex::new(HashMap::new()) })
    }

    /// Begin a sign-in; the discord.com URL to open in the browser.
    pub fn start(&self) -> String {
        let state = token_urlsafe(24);
        let verifier = token_urlsafe(64);
        let now = util::now();
        {
            let mut p = self.pending.lock().unwrap();
            p.retain(|_, v| v.1 > now);
            p.insert(state.clone(), (verifier.clone(), now + PENDING_TTL));
        }
        let q = [
            ("client_id", self.client_id.as_str()),
            ("response_type", "code"),
            ("redirect_uri", self.redirect_uri.as_str()),
            ("scope", SCOPES),
            ("state", state.as_str()),
            ("code_challenge", &challenge(&verifier)),
            ("code_challenge_method", "S256"),
            ("prompt", "consent"),
        ];
        let query: Vec<String> = q.iter().map(|(k, v)| format!("{k}={}", urlencode(v))).collect();
        format!("{AUTHORIZE_URL}?{}", query.join("&"))
    }

    /// Check state and issuer, exchange the code, read the profile, revoke
    /// the token. Returns the profile only.
    pub async fn finish(&self, code: &str, state: &str, iss: Option<&str>) -> Result<Value> {
        let entry = self.pending.lock().unwrap().remove(state);
        let Some((verifier, exp)) = entry.filter(|e| e.1 >= util::now()) else {
            return Err(Error::OAuth("This sign-in link expired or was not started by SharD. Try again.".into()));
        };
        let _ = exp;
        if iss.is_some_and(|i| !i.is_empty() && i != ISSUER) {
            return Err(Error::OAuth("The sign-in answer did not come from Discord.".into()));
        }
        if code.is_empty() {
            return Err(Error::OAuth("Discord did not send a sign-in code.".into()));
        }
        let form = [
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", self.redirect_uri.as_str()),
            ("client_id", self.client_id.as_str()),
            ("code_verifier", verifier.as_str()),
        ];
        let resp = self
            .net
            .http
            .post(format!("{}/oauth2/token", self.net.api))
            .form(&form)
            .timeout(std::time::Duration::from_secs(20))
            .send()
            .await
            .map_err(|_| Error::OAuth("Could not reach Discord.".into()))?;
        if resp.status().as_u16() != 200 {
            return Err(Error::OAuth(format!("Discord refused the sign-in ({}).", resp.status().as_u16())));
        }
        let data: Value = resp.json().await.map_err(|_| Error::OAuth("Could not reach Discord.".into()))?;
        let access = util::as_str(data.get("access_token")).to_string();
        let profile = self.profile(&access).await;
        self.revoke(&access).await;
        profile
    }

    async fn profile(&self, access: &str) -> Result<Value> {
        let resp = self
            .net
            .http
            .get(format!("{}/users/@me", self.net.api))
            .header("Authorization", format!("Bearer {access}"))
            .timeout(std::time::Duration::from_secs(20))
            .send()
            .await
            .map_err(|_| Error::OAuth("Could not reach Discord.".into()))?;
        if resp.status().as_u16() != 200 {
            return Err(Error::OAuth(format!("Could not read your Discord profile ({}).", resp.status().as_u16())));
        }
        let u: Value = resp.json().await.map_err(|_| Error::OAuth("Could not reach Discord.".into()))?;
        let username = util::as_str(u.get("username")).to_string();
        let display = u.get("global_name").and_then(|g| g.as_str()).filter(|g| !g.is_empty()).map(String::from).unwrap_or_else(|| username.clone());
        Ok(json!({"id": crate::storage::discord::id_string(u.get("id")), "username": username, "display_name": display, "avatar": u.get("avatar").cloned().unwrap_or(Value::Null)}))
    }

    async fn revoke(&self, access: &str) {
        if access.is_empty() {
            return;
        }
        let form = [("token", access), ("token_type_hint", "access_token"), ("client_id", self.client_id.as_str())];
        let _ = self.net.http.post(format!("{}/oauth2/token/revoke", self.net.api)).form(&form).send().await; // best effort
    }
}

pub fn avatar_url(profile: &Value) -> Value {
    match profile.get("avatar").and_then(|a| a.as_str()).filter(|a| !a.is_empty()) {
        Some(a) => json!(format!("https://cdn.discordapp.com/avatars/{}/{a}.png?size=64", util::as_str(profile.get("id")))),
        None => Value::Null,
    }
}

pub fn urlencode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}
