//! Per-user settings saved by the app: `users/<id>/config.json` with the
//! storage provider and the user's own bot (same keys as the Python build).
//! The bot token is sealed by the system where it can be (see vault.rs), and
//! is only ever sent to Discord.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::error::Result;
use crate::{util, vault};

pub const DEFAULT_DISCORD_MAX_UPLOAD_BYTES: usize = 20 * 1024 * 1024;
pub const DEFAULT_CHUNK_SIZE: u64 = (DEFAULT_DISCORD_MAX_UPLOAD_BYTES - crate::crypto::OVERHEAD) as u64;
pub const DEFAULT_LOCAL_OBJECT_LIMIT: usize = 32 * 1024 * 1024;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct UserConfig {
    pub storage_provider: String,
    pub discord_bot_token: String,
    pub discord_guild_id: String,
    pub discord_guild_name: String,
    pub discord_channel_id: String,
    pub discord_index_channel_id: String,
    /// how the token was saved when the system keeps it; empty = as plain text
    pub sealed_token: String,
}

const TOKEN: &str = "discord_bot_token";
const SEALED: &str = "discord_bot_token_sealed";

impl UserConfig {
    /// Settings of a library being opened. A token that an older SharD saved
    /// as plain text is sealed on the way; if that fails it stays as it is.
    pub fn open(path: &Path) -> UserConfig {
        let cfg = UserConfig::load(path);
        if !vault::AVAILABLE || cfg.discord_bot_token.is_empty() || !cfg.sealed_token.is_empty() {
            return cfg;
        }
        match cfg.save(path) {
            Ok(()) => UserConfig::load(path),
            Err(e) => {
                crate::log_warn!("Could not save the settings with a protected token: {e}");
                cfg
            }
        }
    }

    pub fn load(path: &Path) -> UserConfig {
        let raw = util::read_json_object(path);
        let s = |k: &str| match raw.get(k) {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Null) | None => String::new(),
            Some(v) => v.to_string(),
        };
        let provider = s("storage_provider");
        let sealed_token = s(SEALED);
        let discord_bot_token = if sealed_token.is_empty() {
            s(TOKEN)
        } else {
            vault::open(&sealed_token).unwrap_or_else(|e| {
                crate::log_warn!("Could not read the saved bot token: {e}");
                String::new()
            })
        };
        UserConfig {
            storage_provider: if provider.is_empty() { "local".into() } else { provider },
            discord_bot_token,
            sealed_token,
            discord_guild_id: s("discord_guild_id"),
            discord_guild_name: s("discord_guild_name"),
            discord_channel_id: s("discord_channel_id"),
            discord_index_channel_id: s("discord_index_channel_id"),
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let before = util::read_json_object(path).get(SEALED).and_then(|v| v.as_str()).unwrap_or_default().to_string();
        let token = &self.discord_bot_token;
        let sealed = if token.is_empty() || (!self.sealed_token.is_empty() && vault::open(&self.sealed_token).is_ok_and(|t| t == *token)) {
            self.sealed_token.clone() // unchanged, or unreadable right now: keep it
        } else {
            vault::seal(token).unwrap_or_default()
        };
        let mut v = json!({
            "storage_provider": self.storage_provider,
            TOKEN: if sealed.is_empty() { token.as_str() } else { "" },
            "discord_guild_id": self.discord_guild_id,
            "discord_guild_name": self.discord_guild_name,
            "discord_channel_id": self.discord_channel_id,
            "discord_index_channel_id": self.discord_index_channel_id,
        });
        if !sealed.is_empty() {
            v[SEALED] = json!(sealed);
        }
        util::write_json_pretty(path, &v, 2)?;
        if !before.is_empty() && before != sealed {
            vault::forget(&before);
        }
        Ok(())
    }

    /// A token was saved, but this computer won't give it back: the folder was
    /// copied from another one, or the Windows password was reset.
    pub fn token_lost(&self) -> bool {
        self.discord_bot_token.is_empty() && !self.sealed_token.is_empty()
    }

    /// The provider new uploads go to ("discord" only once the bot is set up).
    pub fn effective_provider(&self) -> String {
        if let Ok(p) = std::env::var("STORAGE_PROVIDER") {
            if !p.is_empty() {
                return p;
            }
        }
        let complete = !self.discord_bot_token.is_empty() && !self.discord_channel_id.is_empty();
        if self.storage_provider == "discord" && !complete {
            "local".into()
        } else {
            self.storage_provider.clone()
        }
    }

    pub fn has_bot(&self) -> bool {
        self.storage_provider == "discord" && !self.discord_bot_token.is_empty() && !self.discord_guild_id.is_empty()
    }

    /// What the UI may see: never the token itself.
    pub fn public(&self) -> Value {
        json!({
            "provider": self.storage_provider,
            "has_token": !self.discord_bot_token.is_empty(),
            "token_lost": self.token_lost(),
            "server_id": self.discord_guild_id,
            "server_name": self.discord_guild_name,
            "channel_id": self.discord_channel_id,
        })
    }
}

/// Engine settings for one user's library under `root` (env vars as in the
/// Python build still override, for tests and power users).
#[derive(Clone, Debug)]
pub struct Settings {
    pub root: PathBuf,
    pub provider: String,
    pub chunk_size: u64,
    pub local_object_limit: usize,
    pub discord_max_upload: usize,
    pub encrypt: bool,
}

fn env_num(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|v| v.trim().parse().ok()).unwrap_or(default)
}

impl Settings {
    pub fn for_user(cfg: &UserConfig, root: &Path) -> Settings {
        Settings {
            root: root.to_path_buf(),
            provider: cfg.effective_provider(),
            chunk_size: env_num("CHUNK_SIZE_BYTES", DEFAULT_CHUNK_SIZE),
            local_object_limit: env_num("LOCAL_OBJECT_LIMIT_BYTES", DEFAULT_LOCAL_OBJECT_LIMIT as u64) as usize,
            discord_max_upload: env_num("DISCORD_MAX_UPLOAD_BYTES", DEFAULT_DISCORD_MAX_UPLOAD_BYTES as u64) as usize,
            encrypt: !matches!(std::env::var("ENCRYPT_CHUNKS").unwrap_or_default().trim(), "0" | "false" | "no"),
        }
    }
}
