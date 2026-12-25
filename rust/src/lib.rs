//! SharD: an encrypted drive that stores files as pieces in the user's own
//! Discord server through their own bot. Rust build; data formats are
//! byte-compatible with the Python build (v0.4.0).

pub mod app;
pub mod config;
pub mod crypto;
#[cfg(any(windows, target_os = "macos"))]
pub mod desktop;
pub mod engine;
pub mod error;
pub mod guard;
pub mod index_db;
pub mod library;
pub mod manifest;
pub mod media;
pub mod peer;
pub mod power;
pub mod sharing;
pub mod storage;
pub mod updates;
pub mod util;
pub mod vault;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
