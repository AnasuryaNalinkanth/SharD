//! Per-user settings saved by the app: `users/<id>/config.json` with the
//! storage provider and the user's own bot (same keys as the Python build).
//! The bot token never leaves this file except in requests to Discord.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::error::Result;
use crate::util;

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
}

impl UserConfig {
    pub fn load(path: &Path) -> UserConfig {
        let raw = util::read_json_object(path);
        let s = |k: &str| match raw.get(k) {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Null) | None => String::new(),
            Some(v) => v.to_string(),
        };
        let provider = s("storage_provider");
        UserConfig {
            storage_provider: if provider.is_empty() { "local".into() } else { provider },
            discord_bot_token: s("discord_bot_token"),
            discord_guild_id: s("discord_guild_id"),
            discord_guild_name: s("discord_guild_name"),
            discord_channel_id: s("discord_channel_id"),
            discord_index_channel_id: s("discord_index_channel_id"),
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let v = json!({
            "storage_provider": self.storage_provider,
            "discord_bot_token": self.discord_bot_token,
            "discord_guild_id": self.discord_guild_id,
            "discord_guild_name": self.discord_guild_name,
            "discord_channel_id": self.discord_channel_id,
            "discord_index_channel_id": self.discord_index_channel_id,
        });
        util::write_json_pretty(path, &v, 2)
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
