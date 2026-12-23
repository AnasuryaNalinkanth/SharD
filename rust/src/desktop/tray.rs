//! The tray icon (menu bar on macOS): Open SharD, music controls, Sync now,
//! Pause sync, Start with Windows / Open at login, Quit. Runs on the main
//! thread: a plain Win32 message loop on Windows (no window toolkit in the
//! tray process, so it stays small), an AppKit loop on macOS.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use super::platform;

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

/// The mark for the menu bar: one colour plus transparency, so macOS can draw
/// it dark or light. The bolt is cut out of the square.
#[cfg(target_os = "macos")]
fn template_rgba(size: u32) -> Vec<u8> {
    let mut px = icon_rgba(size);
    for p in px.chunks_exact_mut(4) {
        let square = p[3] == 255 && p[0] == ACCENT[0];
        p.copy_from_slice(&[0, 0, 0, if square { 255 } else { 0 }]);
    }
    px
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

type Playing = Option<(String, String, bool)>;

/// The icon, its menu, and what the menu does.
struct Tray {
    icon: TrayIcon,
    actions: TrayActions,
    open: MenuItem,
    now: MenuItem,
    play: MenuItem,
    next: MenuItem,
    prev: MenuItem,
    sync_now: MenuItem,
    pause: CheckMenuItem,
    autostart: Option<CheckMenuItem>,
    quit: MenuItem,
    shown: Playing,
}

impl Tray {
    fn new(actions: TrayActions) -> Option<Tray> {
        let open = MenuItem::new("Open SharD", true, None);
        let sync_now = MenuItem::new("Sync now", true, None);
        let pause = CheckMenuItem::new("Pause sync", true, false, None);
        let autostart = platform::autostart_command().map(|_| CheckMenuItem::new(platform::AUTOSTART_LABEL, true, platform::get_autostart().unwrap_or(false), None));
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
        // a click opens SharD on Windows and the menu on macOS, as people expect there
        let mut b = TrayIconBuilder::new().with_menu(Box::new(menu)).with_tooltip("SharD").with_menu_on_left_click(cfg!(target_os = "macos"));
        #[cfg(target_os = "macos")]
        let image = {
            b = b.with_icon_as_template(true);
            Icon::from_rgba(template_rgba(36), 36, 36).ok()
        };
        #[cfg(not(target_os = "macos"))]
        let image = Icon::from_rgba(icon_rgba(32), 32, 32).ok();
        if let Some(i) = image {
            b = b.with_icon(i);
        }
        match b.build() {
            Ok(icon) => Some(Tray { icon, actions, open, now, play, next, prev, sync_now, pause, autostart, quit, shown: None }),
            Err(e) => {
                crate::log_warn!("No tray icon: {e}");
                None
            }
        }
    }

    fn chosen(&self, ev: &MenuEvent) {
        let a = &self.actions;
        if ev.id == self.open.id() {
            (a.open)();
        } else if ev.id == self.sync_now.id() {
            (a.sync_now)();
        } else if ev.id == self.pause.id() {
            (a.toggle_pause)();
        } else if self.autostart.as_ref().is_some_and(|a| ev.id == *a.id()) {
            let now = platform::get_autostart().unwrap_or(false);
            platform::set_autostart(!now);
        } else if ev.id == self.play.id() {
            (a.media)("toggle");
        } else if ev.id == self.next.id() {
            (a.media)("next");
        } else if ev.id == self.prev.id() {
            (a.media)("prev");
        } else if ev.id == self.quit.id() {
            (a.quit)();
        }
    }

    /// Bring the menu up to date with the music player and folder sync.
    fn refresh(&mut self) {
        let np = (self.actions.now_playing)();
        if np != self.shown {
            match &np {
                Some((t, a, playing)) => {
                    let line: String = if a.is_empty() { t.clone() } else { format!("{t} - {a}") }.chars().take(60).collect();
                    self.now.set_text(if *playing { format!("Playing: {line}") } else { format!("Paused: {line}") });
                    self.play.set_text(if *playing { "Pause" } else { "Play" });
                    let _ = self.icon.set_tooltip(Some(format!("SharD: {line}").chars().take(120).collect::<String>()));
                }
                None => {
                    self.now.set_text("Nothing playing");
                    self.play.set_text("Play");
                    let _ = self.icon.set_tooltip(Some("SharD"));
                }
            }
            for i in [&self.play, &self.next, &self.prev] {
                i.set_enabled(np.is_some());
            }
            self.shown = np;
        }
        let p = (self.actions.paused)();
        self.sync_now.set_enabled(p.is_some());
        self.pause.set_enabled(p.is_some());
        self.pause.set_checked(p.unwrap_or(false));
        if let Some(a) = &self.autostart {
            a.set_checked(platform::get_autostart().unwrap_or(false));
        }
    }
}

/// Run the tray on this thread until `stop` is set (Quit SharD).
#[cfg(windows)]
pub fn run(actions: TrayActions, stop: Arc<AtomicBool>) {
    use tray_icon::{MouseButton, MouseButtonState, TrayIconEvent};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    let Some(mut tray) = Tray::new(actions) else {
        while !stop.load(Ordering::SeqCst) {
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        return;
    };
    unsafe {
        SetTimer(std::ptr::null_mut(), 0, 1000, None); // refresh check marks, notice Quit
    }
    let mut msg: MSG = unsafe { std::mem::zeroed() };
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
                (tray.actions.open)();
            }
        }
        while let Ok(ev) = MenuEvent::receiver().try_recv() {
            tray.chosen(&ev);
        }
        tray.refresh();
    }
}

/// Run the menu bar icon on this thread until `stop` is set (Quit SharD).
#[cfg(target_os = "macos")]
pub fn run(actions: TrayActions, stop: Arc<AtomicBool>) {
    use std::time::{Duration, Instant};
    use tao::event::{Event, StartCause};
    use tao::event_loop::{ControlFlow, EventLoopBuilder};
    use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
    use tao::platform::run_return::EventLoopExtRunReturn;

    let mut events = EventLoopBuilder::<MenuEvent>::with_user_event().build();
    events.set_activation_policy(ActivationPolicy::Accessory); // no Dock icon: only the window has one
    events.set_activate_ignoring_other_apps(false); // and don't take the keyboard at login
    let proxy = events.create_proxy();
    MenuEvent::set_event_handler(Some(move |e| {
        let _ = proxy.send_event(e);
    }));
    let mut actions = Some(actions);
    let mut tray: Option<Tray> = None;
    let mut next = Instant::now();
    events.run_return(|event, _, flow| {
        match event {
            // the icon can only be made once the loop runs
            Event::NewEvents(StartCause::Init) => tray = actions.take().and_then(Tray::new),
            Event::UserEvent(e) => {
                if let Some(t) = &tray {
                    t.chosen(&e);
                }
                next = Instant::now();
            }
            // SharD.app opened again from Finder, Launchpad or Spotlight
            Event::Reopen { .. } => {
                if let Some(t) = &tray {
                    (t.actions.open)();
                }
            }
            _ => {}
        }
        if Instant::now() >= next {
            if let Some(t) = &mut tray {
                t.refresh();
            }
            next = Instant::now() + Duration::from_secs(1);
        }
        *flow = if stop.load(Ordering::SeqCst) { ControlFlow::Exit } else { ControlFlow::WaitUntil(next) };
    });
}
