//! The desktop shell: tray (menu bar) icon, single instance, start at
//! sign-in and the separate window process. `platform` holds what differs
//! between Windows (`winapi.rs`) and macOS (`macos.rs`).

pub mod tray;
pub mod window;

#[cfg(windows)]
mod host_windows;
#[cfg(windows)]
pub mod winapi;
#[cfg(windows)]
pub use host_windows::WindowHost;
#[cfg(windows)]
pub use winapi as platform;

#[cfg(target_os = "macos")]
mod host_macos;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "macos")]
pub use host_macos::WindowHost;
#[cfg(target_os = "macos")]
pub use macos as platform;
