//! The bot token on disk: sealed by Windows or the Mac Keychain, plain text
//! only where there is neither.

use serde_json::{json, Value};
use shard::config::UserConfig;
use shard::vault;

const TOKEN: &str = "FAKE.bot-token_for-tests.only-0000000000";

fn text(p: &std::path::Path) -> String {
    std::fs::read_to_string(p).unwrap()
}

#[test]
fn a_token_from_an_older_version_moves_over_by_itself() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("config.json");
    std::fs::write(&p, json!({"storage_provider": "discord", "discord_bot_token": TOKEN, "discord_guild_id": "2", "discord_channel_id": "3"}).to_string()).unwrap();
    let cfg = UserConfig::open(&p);
    assert_eq!((cfg.discord_bot_token.as_str(), cfg.discord_guild_id.as_str(), cfg.effective_provider().as_str()), (TOKEN, "2", "discord"));
    assert!(!cfg.token_lost());
    assert_eq!(text(&p).contains(TOKEN), !vault::AVAILABLE, "{}", text(&p));
    assert_eq!(cfg.sealed_token.is_empty(), !vault::AVAILABLE);

    // opening it again, or saving something else, leaves it where it is
    let again = UserConfig::open(&p);
    assert_eq!(again, cfg);
    UserConfig { storage_provider: "local".into(), ..again }.save(&p).unwrap();
    assert_eq!(UserConfig::load(&p).sealed_token, cfg.sealed_token);

    // a new token replaces it, and the old one is gone
    UserConfig { discord_bot_token: "ANOTHER.token-0000000000".into(), ..cfg.clone() }.save(&p).unwrap();
    let new = UserConfig::load(&p);
    assert_eq!(new.discord_bot_token, "ANOTHER.token-0000000000");
    if vault::AVAILABLE {
        assert_ne!(new.sealed_token, cfg.sealed_token);
    }
    if cfg!(target_os = "macos") {
        assert!(vault::open(&cfg.sealed_token).is_err());
    }
    vault::forget(&new.sealed_token);
}

#[test]
fn a_token_this_computer_cannot_open_is_reported_and_kept() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("config.json");
    for sealed in ["dpapi:AAAA", "keychain:00000000000000000000000000000000", "keychain:x\" -w", "nonsense"] {
        std::fs::write(&p, json!({"storage_provider": "discord", "discord_bot_token": "", "discord_bot_token_sealed": sealed, "discord_guild_id": "2", "discord_channel_id": "3"}).to_string()).unwrap();
        let cfg = UserConfig::open(&p);
        assert!(cfg.token_lost() && cfg.effective_provider() == "local" && cfg.public()["token_lost"] == true, "{sealed}");
        assert!(!cfg.public().to_string().contains("dpapi"));
        // changing another setting doesn't throw it away: the Keychain may only be locked
        cfg.save(&p).unwrap();
        let v: Value = serde_json::from_str(&text(&p)).unwrap();
        assert_eq!(v["discord_bot_token_sealed"], sealed);
    }
}
