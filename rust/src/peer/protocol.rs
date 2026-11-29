//! Requests over a peer connection: `header len (2) | body len (4) | JSON
//! header | body` (big endian, as in the Python build). The client asks for
//! one piece at a time; the server checks the piece against its SHA-256
//! before sending and the client checks it again.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use super::transport::{Connection, PResult, PeerError};

pub const MAX_HEADER: usize = 64 * 1024;
pub const MAX_BODY: usize = 40 * 1024 * 1024;
pub const IDLE: Duration = Duration::from_secs(60);

pub fn send_msg(conn: &Connection, header: &Value, body: &[u8]) -> PResult<()> {
    let head = serde_json::to_vec(header).unwrap();
    let mut out = Vec::with_capacity(6 + head.len() + body.len());
    out.extend_from_slice(&(head.len() as u16).to_be_bytes());
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(&head);
    out.extend_from_slice(body);
    conn.send(&out, Duration::from_secs(60))
}

pub fn recv_msg(conn: &Connection, timeout: Duration) -> PResult<(Map<String, Value>, Vec<u8>)> {
    let lens = conn.recv_exact(6, timeout)?;
    let hlen = u16::from_be_bytes([lens[0], lens[1]]) as usize;
    let blen = u32::from_be_bytes([lens[2], lens[3], lens[4], lens[5]]) as usize;
    if hlen > MAX_HEADER || blen > MAX_BODY {
        return Err(PeerError("Message too large".into()));
    }
    let header = match serde_json::from_slice::<Value>(&conn.recv_exact(hlen, timeout)?) {
        Ok(Value::Object(m)) => m,
        _ => return Err(PeerError("Damaged message".into())),
    };
    // big bodies take a while: allow ~1 MB/s at worst before giving up
    let body = if blen > 0 { conn.recv_exact(blen, timeout + Duration::from_secs_f64(blen as f64 / 1_000_000.0))? } else { Vec::new() };
    Ok((header, body))
}

pub type ReadPiece = dyn Fn(&Value, &Map<String, Value>) -> Option<Vec<u8>> + Send + Sync;

/// Answer requests until the other side goes quiet or disconnects.
pub fn serve(conn: Arc<Connection>, read_piece: &ReadPiece, name: &str) {
    loop {
        let Ok((req, _)) = recv_msg(&conn, IDLE) else { break };
        let ok = match req.get("op").and_then(|o| o.as_str()) {
            Some("hello") => send_msg(&conn, &json!({"ok": true, "name": name}), b""),
            Some("piece") => match read_piece(&conn.ctx, &req) {
                Some(data) => send_msg(&conn, &json!({"ok": true}), &data),
                None => send_msg(&conn, &json!({"ok": false, "error": "not here"}), b""),
            },
            Some("bye") => break,
            _ => send_msg(&conn, &json!({"ok": false, "error": "unknown request"}), b""),
        };
        if ok.is_err() {
            break;
        }
    }
    conn.close();
}

/// The client side of one connection. One request at a time; callers that
/// find it busy fetch that piece from Discord instead of waiting.
pub struct PeerLink {
    pub conn: Arc<Connection>,
    pub name: String,
    pub scope: String,
    busy: Mutex<()>,
    pub bytes: AtomicU64,
    pub pieces: AtomicU64,
    pub missing: Mutex<std::collections::HashSet<String>>,
    pub last_used: Mutex<Instant>,
}

impl PeerLink {
    pub fn new(conn: Arc<Connection>, name: String, scope: String) -> PeerLink {
        PeerLink {
            conn,
            name,
            scope,
            busy: Mutex::new(()),
            bytes: AtomicU64::new(0),
            pieces: AtomicU64::new(0),
            missing: Default::default(),
            last_used: Mutex::new(Instant::now()),
        }
    }

    pub fn alive(&self) -> bool {
        !self.conn.closed()
    }

    /// `None` when busy (another piece is on its way).
    pub fn try_request(&self, want: &Value, offset: u64, length: u64, sha256: &str) -> Option<PResult<Option<Vec<u8>>>> {
        let _g = self.busy.try_lock().ok()?;
        Some((|| {
            send_msg(&self.conn, &json!({"op": "piece", "want": want, "offset": offset, "length": length, "sha256": sha256}), b"")?;
            let (h, body) = recv_msg(&self.conn, Duration::from_secs(30))?;
            if !h.get("ok").and_then(|o| o.as_bool()).unwrap_or(false) {
                return Ok(None);
            }
            self.bytes.fetch_add(body.len() as u64, Ordering::SeqCst);
            self.pieces.fetch_add(1, Ordering::SeqCst);
            Ok(Some(body))
        })())
    }

    pub fn close(&self) {
        if let Ok(_g) = self.busy.try_lock() {
            let _ = send_msg(&self.conn, &json!({"op": "bye"}), b"");
        }
        self.conn.close();
    }
}
