//! The `--window` process: one SharD window (Edge WebView2 through wry),
//! gone once it is closed, so WebView2 gives all its memory back while the
//! tray process keeps running. The page talks to the local server over HTTP
//! as before; the few native features (save dialogs, folder picker, open in
//! app, autostart) come through the same `window.pywebview.api` bridge the
//! React app already uses.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{json, Value};
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::WindowBuilder;
use wry::{WebContext, WebViewBuilder};

use super::winapi;

const BRIDGE: &str = r#"
(() => {
  const waiting = new Map();
  let next = 1;
  window.__shardReply = (id, result) => { const p = waiting.get(id); if (p) { waiting.delete(id); p(result); } };
  const call = (method, args) => new Promise((resolve) => {
    const id = next++;
    waiting.set(id, resolve);
    window.ipc.postMessage(JSON.stringify({ id, method, args }));
  });
  const api = {};
  for (const m of ['save_file', 'save_zip', 'pick_folder', 'open_in_app', 'get_autostart', 'set_autostart', 'open_discord_link',
                   'window_frame', 'window_min', 'window_max', 'window_close', 'window_drag', 'window_resize',
                   'window_fullscreen', 'window_exit', 'player_playing'])
    api[m] = (...args) => call(m, args);
  window.pywebview = { api };
  const ready = () => window.dispatchEvent(new Event('pywebviewready'));
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', ready); else setTimeout(ready, 0);
})();
"#;

#[derive(Debug)]
enum UserEvent {
    Reply(u64, Value),
    /// window chrome for the retro themes (they draw their own title bar)
    Chrome(u64, String, Value),
    Front,
    Gone,
    /// tray music control: 0 toggle, 1 next, 2 previous
    Media(usize),
}

struct Cfg {
    base: String,
    token: String,
}

/// A tiny HTTP/1.1 client for the local server (keeps this process small).
fn server(cfg: &Cfg, method: &str, path: &str, body: Option<&Value>) -> Value {
    let addr = cfg.base.trim_start_matches("http://");
    let payload = body.map(|b| b.to_string()).unwrap_or_default();
    let res = (|| -> std::io::Result<(u16, Vec<u8>)> {
        let mut s = TcpStream::connect(addr)?;
        let req = format!(
            "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nX-SharD-Token: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
            cfg.token,
            payload.len()
        );
        s.write_all(req.as_bytes())?;
        let mut raw = Vec::new();
        s.read_to_end(&mut raw)?;
        let split = raw.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4).unwrap_or(raw.len());
        let head = String::from_utf8_lossy(&raw[..split]).to_string();
        let code = head.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
        let mut body = raw[split..].to_vec();
        if head.to_lowercase().contains("transfer-encoding: chunked") {
            body = dechunk(&body);
        }
        Ok((code, body))
    })();
    match res {
        Ok((code, body)) => {
            let v: Value = serde_json::from_slice(&body).unwrap_or(json!({}));
            if (200..300).contains(&code) {
                v
            } else {
                let detail = v.get("detail").and_then(|d| d.as_str()).map(String::from).unwrap_or_else(|| format!("SharD answered {code}"));
                json!({"ok": false, "error": detail})
            }
        }
        Err(e) => json!({"ok": false, "error": format!("SharD isn't answering ({e})")}),
    }
}

fn dechunk(mut b: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(i) = b.windows(2).position(|w| w == b"\r\n") {
        let n = usize::from_str_radix(String::from_utf8_lossy(&b[..i]).trim(), 16).unwrap_or(0);
        if n == 0 {
            break;
        }
        let start = i + 2;
        out.extend_from_slice(&b[start..(start + n).min(b.len())]);
        b = &b[(start + n + 2).min(b.len())..];
    }
    out
}

fn urlq(s: &str) -> String {
    crate::app::oauth::urlencode(s)
}

fn save_dialog(name: &str) -> Option<PathBuf> {
    rfd::FileDialog::new().set_file_name(name).save_file()
}

fn handle(cfg: &Cfg, method: &str, args: &[Value]) -> Value {
    let s = |i: usize| args.get(i).and_then(|v| v.as_str()).unwrap_or("").to_string();
    match method {
        "save_file" => {
            let id = s(0);
            let info = server(cfg, "GET", &format!("/api/desktop/files/{}/name", urlq(&id)), None);
            if info.get("ok").and_then(|o| o.as_bool()) != Some(true) {
                return info;
            }
            match save_dialog(info["name"].as_str().unwrap_or("file")) {
                None => json!({"ok": false, "cancelled": true}),
                Some(dest) => server(cfg, "POST", "/api/desktop/download", Some(&json!({"file_id": id, "dest": dest.to_string_lossy()}))),
            }
        }
        "save_zip" => {
            let body = json!({"file_ids": args.first().cloned().unwrap_or(json!([])), "folder_ids": args.get(1).cloned().unwrap_or(json!([])),
                              "name": if s(2).is_empty() { "SharD".to_string() } else { s(2) }});
            let check = server(cfg, "POST", "/api/desktop/zip", Some(&body));
            if check.get("ok").and_then(|o| o.as_bool()) != Some(true) {
                return check;
            }
            match save_dialog(check["filename"].as_str().unwrap_or("SharD.zip")) {
                None => json!({"ok": false, "cancelled": true}),
                Some(dest) => {
                    let mut b = body.clone();
                    b["dest"] = json!(dest.to_string_lossy());
                    server(cfg, "POST", "/api/desktop/zip", Some(&b))
                }
            }
        }
        "pick_folder" => rfd::FileDialog::new().pick_folder().map(|p| json!(p.to_string_lossy())).unwrap_or(Value::Null),
        "open_in_app" => server(cfg, "POST", "/api/desktop/open", Some(&json!({"file_id": s(0)}))),
        "get_autostart" => json!(winapi::get_autostart()),
        "set_autostart" => json!(winapi::set_autostart(args.first().and_then(|v| v.as_bool()).unwrap_or(false))),
        "open_discord_link" => {
            let url = s(0);
            let ok = reqwest::Url::parse(&url).is_ok_and(|u| {
                let github = u.host_str() == Some("github.com") && u.path().starts_with(&format!("/{}/", crate::updates::REPO));
                u.scheme() == "https" && (matches!(u.host_str(), Some("discord.com") | Some("www.discord.com")) || github)
            });
            if ok {
                crate::app::shell_open(std::path::Path::new(&url));
            }
            json!(ok)
        }
        _ => Value::Null,
    }
}

/// The retro themes hide the Windows frame and draw a period one; these are
/// its caption buttons, title-bar drag and edge resizing.
/// Returns true when the window should close.
fn chrome(window: &tao::window::Window, method: &str, arg: &Value) -> bool {
    use tao::window::ResizeDirection as D;
    match method {
        "window_frame" => {
            let native = arg.as_bool().unwrap_or(true);
            window.set_decorations(native);
            winapi::square_corners(window, !native);
        }
        "window_min" => window.set_minimized(true),
        "window_max" => window.set_maximized(!window.is_maximized()),
        "window_close" => return true,
        "window_fullscreen" => {
            let on = arg.as_bool().unwrap_or(false);
            window.set_fullscreen(on.then_some(tao::window::Fullscreen::Borderless(None)));
        }
        "window_drag" => {
            let _ = window.drag_window();
        }
        "window_resize" => {
            let d = match arg.as_str().unwrap_or("") {
                "n" => D::North,
                "s" => D::South,
                "e" => D::East,
                "w" => D::West,
                "ne" => D::NorthEast,
                "nw" => D::NorthWest,
                "se" => D::SouthEast,
                "sw" => D::SouthWest,
                _ => return false,
            };
            let _ = window.drag_resize_window(d);
        }
        _ => {}
    }
    false
}

/// Settings come on stdin, so the access token stays off the command line.
pub fn run() {
    let mut line = String::new();
    let _ = std::io::stdin().read_line(&mut line);
    let cfg: Value = serde_json::from_str(&line).unwrap_or(json!({}));
    let base = cfg["base"].as_str().unwrap_or("").to_string();
    let token = cfg["token"].as_str().unwrap_or("").to_string();
    let storage = PathBuf::from(cfg["storage"].as_str().unwrap_or("."));
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    // front / close / parent gone: one thread asleep in WaitForMultipleObjects
    {
        let p = proxy.clone();
        let front = winapi::Event::open(cfg["front_event"].as_str().unwrap_or(""));
        let close = winapi::Event::open(cfg["close_event"].as_str().unwrap_or(""));
        let parent = cfg["parent"].as_u64().and_then(|pid| winapi::open_process(pid as u32));
        let media: Vec<Option<winapi::Event>> =
            cfg["media_events"].as_array().map(|a| a.iter().map(|n| winapi::Event::open(n.as_str().unwrap_or(""))).collect()).unwrap_or_default();
        std::thread::spawn(move || {
            let mut handles = Vec::new();
            let mut media_at: Vec<(usize, usize)> = Vec::new();
            for (k, e) in media.iter().enumerate() {
                if let Some(e) = e {
                    handles.push(e.0);
                    media_at.push((handles.len() - 1, k));
                }
            }
            let fi = front.as_ref().map(|e| {
                handles.push(e.0);
                handles.len() - 1
            });
            if let Some(e) = close.as_ref() {
                handles.push(e.0);
            }
            if let Some(e) = parent.as_ref() {
                handles.push(e.0);
            }
            if handles.is_empty() {
                return;
            }
            loop {
                let hit = winapi::wait_any(&handles);
                if let Some(&(_, k)) = media_at.iter().find(|(h, _)| Some(*h) == hit) {
                    let _ = p.send_event(UserEvent::Media(k));
                    continue;
                }
                match hit {
                    Some(i) if Some(i) == fi => {
                        let _ = p.send_event(UserEvent::Front);
                    }
                    Some(_) => {
                        let _ = p.send_event(UserEvent::Gone);
                        std::thread::sleep(Duration::from_secs(5));
                        std::process::exit(0);
                    }
                    None => return,
                }
            }
        });
    }

    let window = WindowBuilder::new()
        .with_title("SharD")
        .with_inner_size(LogicalSize::new(1200.0, 800.0))
        .with_min_inner_size(LogicalSize::new(720.0, 480.0))
        .with_window_icon(super::tray::window_icon())
        .build(&event_loop)
        .expect("window");
    let mut ctx = WebContext::new(Some(storage));
    let ipc_proxy = proxy.clone();
    let ipc_cfg = std::sync::Arc::new(Cfg { base: base.clone(), token: token.clone() });
    let webview = WebViewBuilder::new_with_web_context(&mut ctx)
        .with_url(format!("{base}/?t={token}"))
        .with_initialization_script(BRIDGE)
        .with_background_color((17, 23, 27, 255))
        .with_ipc_handler(move |req| {
            let msg: Value = serde_json::from_str(req.body()).unwrap_or(Value::Null);
            let id = msg["id"].as_u64().unwrap_or(0);
            let method = msg["method"].as_str().unwrap_or("").to_string();
            let args = msg["args"].as_array().cloned().unwrap_or_default();
            if method.starts_with("window_") || method == "player_playing" {
                // must run on the event loop thread
                let _ = ipc_proxy.send_event(UserEvent::Chrome(id, method, args.first().cloned().unwrap_or(Value::Null)));
                return;
            }
            let (p, c) = (ipc_proxy.clone(), ipc_cfg.clone());
            // dialogs and server calls (rebuilding a big file) must not freeze the window
            std::thread::spawn(move || {
                let r = handle(&c, &method, &args);
                let _ = p.send_event(UserEvent::Reply(id, r));
            });
        })
        .build(&window)
        .expect("WebView2 (install the Microsoft Edge WebView2 Runtime)");

    // While music plays, closing the window only hides it (the music keeps
    // going, controlled from the tray); once it stops, the page closes the
    // window for real and WebView2 gives its memory back.
    let mut playing = false;
    let mut hidden = false;
    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        let hide_or_exit = |flow: &mut ControlFlow, playing: bool, hidden: &mut bool| {
            if playing {
                window.set_visible(false);
                *hidden = true;
                let _ = webview.evaluate_script("window.__shardHidden && window.__shardHidden(true)");
            } else {
                *flow = ControlFlow::Exit;
            }
        };
        match event {
            Event::UserEvent(UserEvent::Reply(id, v)) => {
                let _ = webview.evaluate_script(&format!("window.__shardReply({id}, {v})"));
            }
            Event::UserEvent(UserEvent::Chrome(id, method, arg)) => {
                let _ = webview.evaluate_script(&format!("window.__shardReply({id}, null)"));
                match method.as_str() {
                    "player_playing" => playing = arg.as_bool().unwrap_or(false),
                    "window_exit" => *flow = ControlFlow::Exit,
                    _ => {
                        if chrome(&window, &method, &arg) {
                            hide_or_exit(flow, playing, &mut hidden);
                        }
                    }
                }
            }
            Event::UserEvent(UserEvent::Media(k)) => {
                let cmd = ["toggle", "next", "prev"][k.min(2)];
                let _ = webview.evaluate_script(&format!("window.__shardMedia && window.__shardMedia('{cmd}')"));
            }
            Event::UserEvent(UserEvent::Front) => {
                window.set_visible(true);
                window.set_minimized(false);
                window.set_focus();
                if hidden {
                    hidden = false;
                    let _ = webview.evaluate_script("window.__shardHidden && window.__shardHidden(false)");
                }
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => hide_or_exit(flow, playing, &mut hidden),
            Event::UserEvent(UserEvent::Gone) => {
                *flow = ControlFlow::Exit;
            }
            _ => {}
        }
    });
}
