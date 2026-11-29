//! The tray icon: Open SharD, Sync now, Pause sync, Start with Windows, Quit.
//! Runs a plain Win32 message loop on the main thread (no window toolkit in
//! the tray process, so it stays small).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::winapi;

const ACCENT: [u8; 4] = [10, 108, 100, 255];

/// SharD's mark: a rounded teal square with a white bolt (as in the Python build).
pub fn icon_rgba(size: u32) -> Vec<u8> {
    let s = size as f32 / 32.0;
    let pts: [(f32, f32); 6] = [(19.5, 6.0), (9.0, 15.0), (16.0, 15.0), (12.5, 26.0), (23.0, 17.0), (16.0, 17.0)];
    let poly: Vec<(f32, f32)> = pts.iter().map(|(x, y)| (x * s, y * s)).collect();
    let r = 8.0 * s;
    let mut out = vec![0u8; (size * size * 4) as usize];
    let inside_round = |x: f32, y: f32| {
        let max = size as f32 - 1.0;
        let cx = x.clamp(r, max - r);
        let cy = y.clamp(r, max - r);
        (x - cx).powi(2) + (y - cy).powi(2) <= r * r
    };
    let inside_poly = |x: f32, y: f32| {
        let mut c = false;
        let n = poly.len();
        for i in 0..n {
            let (xi, yi) = poly[i];
            let (xj, yj) = poly[(i + n - 1) % n];
            if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
                c = !c;
            }
        }
        c
    };
    for y in 0..size {
        for x in 0..size {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let i = ((y * size + x) * 4) as usize;
            if inside_round(fx, fy) {
                let px = if inside_poly(fx, fy) { [255, 255, 255, 255] } else { ACCENT };
                out[i..i + 4].copy_from_slice(&px);
            }
        }
    }
    out
}

pub fn window_icon() -> Option<tao::window::Icon> {
    tao::window::Icon::from_rgba(icon_rgba(64), 64, 64).ok()
}

pub struct TrayActions {
    pub open: Box<dyn Fn() + Send + Sync>,
    pub quit: Box<dyn Fn() + Send + Sync>,
    pub sync_now: Box<dyn Fn() + Send + Sync>,
    pub toggle_pause: Box<dyn Fn() + Send + Sync>,
    pub paused: Box<dyn Fn() -> Option<bool> + Send + Sync>,
    /// what the music player is playing: (title, artist, playing)
    pub now_playing: Box<dyn Fn() -> Option<(String, String, bool)> + Send + Sync>,
    /// "toggle", "next", "prev"
    pub media: Box<dyn Fn(&str) + Send + Sync>,
}

/// Run the tray on this thread until `stop` is set (Quit SharD).
pub fn run(actions: TrayActions, stop: Arc<AtomicBool>) {
    let open = MenuItem::new("Open SharD", true, None);
    let sync_now = MenuItem::new("Sync now", true, None);
    let pause = CheckMenuItem::new("Pause sync", true, false, None);
    let autostart = winapi::autostart_command().map(|_| CheckMenuItem::new("Start with Windows", true, winapi::get_autostart().unwrap_or(false), None));
    let quit = MenuItem::new("Quit SharD", true, None);
    let now = MenuItem::new("Nothing playing", false, None);
    let play = MenuItem::new("Play", false, None);
    let next = MenuItem::new("Next track", false, None);
    let prev = MenuItem::new("Previous track", false, None);
    let menu = Menu::new();
    let _ = menu.append(&open);
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&now);
    let _ = menu.append(&play);
    let _ = menu.append(&next);
    let _ = menu.append(&prev);
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&sync_now);
    let _ = menu.append(&pause);
    if let Some(a) = &autostart {
        let _ = menu.append(a);
    }
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&quit);
    let icon = Icon::from_rgba(icon_rgba(32), 32, 32).ok();
    let mut b = TrayIconBuilder::new().with_menu(Box::new(menu)).with_tooltip("SharD").with_menu_on_left_click(false);
    if let Some(i) = icon {
        b = b.with_icon(i);
    }
    let tray = match b.build() {
        Ok(t) => t,
        Err(e) => {
            crate::log_warn!("No tray icon: {e}");
            while !stop.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            return;
        }
    };
    let actions = Arc::new(actions);
    unsafe {
        SetTimer(std::ptr::null_mut(), 0, 1000, None); // refresh check marks, notice Quit
    }
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    let mut shown: Option<(String, String, bool)> = None;
    loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let r = unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) };
        if r <= 0 {
            break;
        }
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } | TrayIconEvent::DoubleClick { button: MouseButton::Left, .. } = ev {
                (actions.open)();
            }
        }
        while let Ok(ev) = MenuEvent::receiver().try_recv() {
            if ev.id == open.id() {
                (actions.open)();
            } else if ev.id == sync_now.id() {
                (actions.sync_now)();
            } else if ev.id == pause.id() {
                (actions.toggle_pause)();
            } else if autostart.as_ref().is_some_and(|a| ev.id == *a.id()) {
                let now = winapi::get_autostart().unwrap_or(false);
                winapi::set_autostart(!now);
            } else if ev.id == play.id() {
                (actions.media)("toggle");
            } else if ev.id == next.id() {
                (actions.media)("next");
            } else if ev.id == prev.id() {
                (actions.media)("prev");
            } else if ev.id == quit.id() {
                (actions.quit)();
            }
        }
        let np = (actions.now_playing)();
        if np != shown {
            match &np {
                Some((t, a, playing)) => {
                    let line: String = if a.is_empty() { t.clone() } else { format!("{t} - {a}") }.chars().take(60).collect();
                    now.set_text(if *playing { format!("Playing: {line}") } else { format!("Paused: {line}") });
                    play.set_text(if *playing { "Pause" } else { "Play" });
                    let _ = tray.set_tooltip(Some(format!("SharD: {line}").chars().take(120).collect::<String>()));
                }
                None => {
                    now.set_text("Nothing playing");
                    play.set_text("Play");
                    let _ = tray.set_tooltip(Some("SharD"));
                }
            }
            for i in [&play, &next, &prev] {
                i.set_enabled(np.is_some());
            }
            shown = np;
        }
        let p = (actions.paused)();
        sync_now.set_enabled(p.is_some());
        pause.set_enabled(p.is_some());
        pause.set_checked(p.unwrap_or(false));
        if let Some(a) = &autostart {
            a.set_checked(winapi::get_autostart().unwrap_or(false));
        }
    }
    drop(tray);
}
