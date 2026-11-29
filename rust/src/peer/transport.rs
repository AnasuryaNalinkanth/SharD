//! UDP transport for peer links: STUN, hole punching (PUNCH), the handshake
//! (HELLO/REPLY) and DATA packets carrying a small reliable, encrypted byte
//! stream (numbered segments, cumulative + selective ACKs, retransmission and
//! a TCP-like congestion window). Packet layout is identical to the Python
//! build, so mixed Python/Rust PCs interoperate.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::net::{SocketAddr, SocketAddrV4, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::crypto::{nonce_for, Handshake, CONN_ID_BYTES};
use super::stun;
use crate::crypto::{aes, Aes256Gcm};
use crate::util;

pub const T_PUNCH: u8 = 0x81;
pub const T_HELLO: u8 = 0x90;
pub const T_REPLY: u8 = 0x91;
pub const T_DATA: u8 = 0xA0;
const K_SEG: u8 = 1;
const K_ACK: u8 = 2;
const K_PING: u8 = 3;
const K_PONG: u8 = 4;
const K_CLOSE: u8 = 5;

pub const HEAD: usize = 1 + CONN_ID_BYTES;
pub const DATA_HEAD: usize = HEAD + 8;
pub const MSS: usize = 1150;
const MAX_ACK_RANGES: usize = 8;
const RWND: u32 = 16_384;
const RBUF_MAX: usize = 64 * 1024 * 1024;
const SEND_BUFFER: usize = 4 * 1024 * 1024;
const MAX_CWND: f64 = 4096.0;
const MIN_RTO: f64 = 0.2;
const MAX_RTO: f64 = 3.0;
pub const IDLE_TIMEOUT: f64 = 30.0;
const KEEPALIVE: f64 = 5.0;
const TICK: Duration = Duration::from_millis(10);

#[derive(Debug)]
pub struct PeerError(pub String);

impl std::fmt::Display for PeerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

pub type PResult<T> = std::result::Result<T, PeerError>;
pub type ConnId = [u8; 8];
pub type OnConnection = Arc<dyn Fn(Arc<Connection>) + Send + Sync>;
pub type LossFn = Box<dyn Fn(&[u8], SocketAddr) -> bool + Send + Sync>;

struct Expect {
    psk: Vec<u8>,
    on_connection: OnConnection,
    ctx: Value,
    expires: Instant,
    replies: HashMap<Vec<u8>, Vec<u8>>,
}

struct Dial {
    hs: Handshake,
    conn: Mutex<Option<Arc<Connection>>>,
    cv: Condvar,
}

pub struct PeerSocket {
    sock: UdpSocket,
    pub port: u16,
    loss: Option<LossFn>,
    conns: Mutex<HashMap<ConnId, Arc<Connection>>>,
    serving: Mutex<HashMap<ConnId, Expect>>,
    dialing: Mutex<HashMap<ConnId, Arc<Dial>>>,
    stun_waiters: Mutex<HashMap<[u8; 12], Arc<(Mutex<Vec<SocketAddrV4>>, Condvar)>>>,
    closed: AtomicBool,
    pub last_used: Mutex<Instant>,
}

fn now_s() -> f64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

impl PeerSocket {
    pub fn new(host: &str, port: u16, loss: Option<LossFn>) -> std::io::Result<Arc<PeerSocket>> {
        let addr: SocketAddr = format!("{host}:{port}").parse().map_err(std::io::Error::other)?;
        let s2 = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::DGRAM, Some(socket2::Protocol::UDP))?;
        let _ = s2.set_recv_buffer_size(4 * 1024 * 1024); // room for a full window of incoming packets
        let _ = s2.set_send_buffer_size(1024 * 1024);
        s2.bind(&addr.into())?;
        let sock: UdpSocket = s2.into();
        sock.set_read_timeout(Some(Duration::from_millis(250)))?;
        let port = sock.local_addr()?.port();
        let node = Arc::new(PeerSocket {
            sock,
            port,
            loss,
            conns: Mutex::new(HashMap::new()),
            serving: Mutex::new(HashMap::new()),
            dialing: Mutex::new(HashMap::new()),
            stun_waiters: Mutex::new(HashMap::new()),
            closed: AtomicBool::new(false),
            last_used: Mutex::new(Instant::now()),
        });
        let n1 = Arc::downgrade(&node);
        std::thread::Builder::new().name("shard-peer-recv".into()).spawn(move || recv_loop(n1))?;
        let n2 = Arc::downgrade(&node);
        std::thread::Builder::new().name("shard-peer-tick".into()).spawn(move || tick_loop(n2))?;
        Ok(node)
    }

    pub fn sendto(&self, data: &[u8], addr: SocketAddr) {
        if let Some(l) = &self.loss {
            if l(data, addr) {
                return;
            }
        }
        let _ = self.sock.send_to(data, addr); // an unreachable address: other candidates may work
    }

    fn dispatch(self: &Arc<Self>, data: &[u8], addr: SocketAddr) {
        if stun::is_stun(data) {
            if let Some((tx, a)) = stun::parse_response(data) {
                if let Some(w) = self.stun_waiters.lock().unwrap().get(&tx).cloned() {
                    w.0.lock().unwrap().push(a);
                    w.1.notify_all();
                }
            }
            return;
        }
        if data.len() < HEAD {
            return;
        }
        let mut cid = [0u8; 8];
        cid.copy_from_slice(&data[1..HEAD]);
        match data[0] {
            T_DATA => {
                let c = self.conns.lock().unwrap().get(&cid).cloned();
                if let Some(c) = c {
                    c.on_datagram(data, addr);
                }
            }
            T_HELLO => self.on_hello(cid, &data[HEAD..], addr),
            T_REPLY => self.on_reply(cid, &data[HEAD..], addr),
            _ => {} // PUNCH: its only job was to open the sender's router
        }
    }

    fn forget(&self, conn: &Connection) {
        let mut c = self.conns.lock().unwrap();
        if c.get(&conn.conn_id).is_some_and(|x| std::ptr::eq(x.as_ref(), conn)) {
            c.remove(&conn.conn_id);
        }
        *self.last_used.lock().unwrap() = Instant::now();
    }

    pub fn conn_count(&self) -> usize {
        self.conns.lock().unwrap().len()
    }

    pub fn busy(&self) -> bool {
        !self.conns.lock().unwrap().is_empty() || !self.serving.lock().unwrap().is_empty() || !self.dialing.lock().unwrap().is_empty()
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let conns: Vec<Arc<Connection>> = self.conns.lock().unwrap().values().cloned().collect();
        for c in conns {
            c.close();
        }
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// This socket's address as seen from the internet (one per answering server).
    pub fn public_addresses(&self, servers: &[(String, u16)], timeout: Duration) -> Vec<SocketAddrV4> {
        let waiter = Arc::new((Mutex::new(Vec::new()), Condvar::new()));
        let mut txids = Vec::new();
        for (host, port) in servers {
            let Ok(mut addrs) = (host.as_str(), *port).to_socket_addrs() else { continue };
            let Some(ip) = addrs.find(|a| a.is_ipv4()) else { continue };
            let tx = util::random_bytes::<12>();
            self.stun_waiters.lock().unwrap().insert(tx, waiter.clone());
            txids.push(tx);
            self.sendto(&stun::request(&tx), ip);
        }
        if !txids.is_empty() {
            let g = waiter.0.lock().unwrap();
            let (g, _) = waiter.1.wait_timeout_while(g, timeout, |v| v.is_empty()).unwrap();
            let got = !g.is_empty();
            drop(g);
            if got {
                std::thread::sleep(Duration::from_millis(200)); // let the other servers answer too
            }
        }
        let mut out = Vec::new();
        for a in waiter.0.lock().unwrap().iter() {
            if !out.contains(a) {
                out.push(*a);
            }
        }
        let mut w = self.stun_waiters.lock().unwrap();
        for t in txids {
            w.remove(&t);
        }
        out
    }

    // --- serving side -------------------------------------------------------------

    pub fn expect(&self, conn_id: ConnId, psk: &[u8], on_connection: OnConnection, ctx: Value, ttl: Duration) {
        self.serving.lock().unwrap().insert(conn_id, Expect { psk: psk.to_vec(), on_connection, ctx, expires: Instant::now() + ttl, replies: HashMap::new() });
        *self.last_used.lock().unwrap() = Instant::now();
    }

    /// PUNCH the other PC's addresses for a while so its packets get through.
    pub fn punch(self: &Arc<Self>, conn_id: ConnId, candidates: Vec<SocketAddr>, duration: Duration) {
        let me = Arc::downgrade(self);
        let mut packet = vec![T_PUNCH];
        packet.extend_from_slice(&conn_id);
        let _ = std::thread::Builder::new().name("shard-peer-punch".into()).spawn(move || {
            let end = Instant::now() + duration;
            while Instant::now() < end {
                let Some(node) = me.upgrade() else { return };
                if node.is_closed() {
                    return;
                }
                if node.conns.lock().unwrap().get(&conn_id).is_some_and(|c| c.confirmed()) {
                    return;
                }
                for c in &candidates {
                    node.sendto(&packet, *c);
                }
                drop(node);
                std::thread::sleep(Duration::from_millis(200));
            }
        });
    }

    fn on_hello(self: &Arc<Self>, cid: ConnId, body: &[u8], addr: SocketAddr) {
        let mut new = None;
        let reply;
        {
            let mut serving = self.serving.lock().unwrap();
            let Some(exp) = serving.get_mut(&cid) else { return };
            match exp.replies.get(body) {
                Some(r) => reply = r.clone(),
                None => {
                    if self.conns.lock().unwrap().contains_key(&cid) || !exp.replies.is_empty() {
                        return; // one connection per id
                    }
                    let Ok(hs) = Handshake::new(&exp.psk, &cid) else { return };
                    let Ok((r, k_send, k_recv)) = hs.reply(body) else { return };
                    let conn = Connection::new(self, cid, addr, &k_send, &k_recv, exp.ctx.clone(), false);
                    self.conns.lock().unwrap().insert(cid, conn.clone());
                    exp.replies.insert(body.to_vec(), r.clone());
                    reply = r;
                    new = Some((conn, exp.on_connection.clone()));
                }
            }
        }
        let mut pkt = vec![T_REPLY];
        pkt.extend_from_slice(&cid);
        pkt.extend_from_slice(&reply);
        self.sendto(&pkt, addr); // resent for every copy of the hello
        if let Some((conn, cb)) = new {
            let _ = std::thread::Builder::new().name("shard-peer-serve".into()).spawn(move || cb(conn));
        }
    }

    // --- connecting side -------------------------------------------------------------

    /// Handshake with whichever of `candidates` answers first.
    pub fn connect(self: &Arc<Self>, conn_id: ConnId, psk: &[u8], candidates: &[SocketAddr], timeout: Duration) -> PResult<Arc<Connection>> {
        if candidates.is_empty() {
            return Err(PeerError("No address to try".into()));
        }
        let hs = Handshake::new(psk, &conn_id).map_err(|e| PeerError(e.to_string()))?;
        let mut hello = vec![T_HELLO];
        hello.extend_from_slice(&conn_id);
        hello.extend_from_slice(&hs.hello());
        let dial = Arc::new(Dial { hs, conn: Mutex::new(None), cv: Condvar::new() });
        self.dialing.lock().unwrap().insert(conn_id, dial.clone());
        *self.last_used.lock().unwrap() = Instant::now();
        let end = Instant::now() + timeout;
        let result = loop {
            for c in candidates {
                self.sendto(&hello, *c);
            }
            let g = dial.conn.lock().unwrap();
            let (g, _) = dial.cv.wait_timeout_while(g, Duration::from_millis(250), |c| c.is_none()).unwrap();
            if let Some(c) = g.clone() {
                break Ok(c);
            }
            drop(g);
            if Instant::now() > end || self.is_closed() {
                break Err(PeerError("The other PC didn't answer (blocked by a router or firewall)".into()));
            }
        };
        self.dialing.lock().unwrap().remove(&conn_id);
        let conn = result?;
        conn.ping(); // lets the server know the handshake finished
        Ok(conn)
    }

    fn on_reply(self: &Arc<Self>, cid: ConnId, body: &[u8], addr: SocketAddr) {
        let Some(dial) = self.dialing.lock().unwrap().get(&cid).cloned() else { return };
        if dial.conn.lock().unwrap().is_some() {
            return;
        }
        let Some((k_send, k_recv)) = dial.hs.finish(body) else { return }; // not the PC we're looking for
        let mut slot = dial.conn.lock().unwrap();
        if slot.is_some() {
            return;
        }
        let conn = Connection::new(self, cid, addr, &k_send, &k_recv, Value::Null, true);
        self.conns.lock().unwrap().insert(cid, conn.clone());
        *slot = Some(conn);
        dial.cv.notify_all();
    }
}

fn recv_loop(node: std::sync::Weak<PeerSocket>) {
    let mut buf = vec![0u8; 65535];
    loop {
        let Some(n) = node.upgrade() else { return };
        if n.is_closed() {
            return;
        }
        match n.sock.recv_from(&mut buf) {
            Ok((len, addr)) => n.dispatch(&buf[..len], addr),
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::ConnectionReset) => {}
            Err(_) => {
                if n.is_closed() {
                    return;
                }
            }
        }
    }
}

fn tick_loop(node: std::sync::Weak<PeerSocket>) {
    loop {
        std::thread::sleep(TICK);
        let Some(n) = node.upgrade() else { return };
        if n.is_closed() {
            return;
        }
        let now = Instant::now();
        n.serving.lock().unwrap().retain(|_, e| e.expires >= now);
        let conns: Vec<Arc<Connection>> = n.conns.lock().unwrap().values().cloned().collect();
        let t = now_s();
        for c in conns {
            c.tick(t);
        }
    }
}

struct Inflight {
    payload: Vec<u8>,
    sent_at: f64,
    times: u32,
}

struct ConnState {
    addr: SocketAddr,
    ctr: u64,
    last_recv: f64,
    last_send: f64,
    confirmed: bool,
    closed: bool,
    error: String,
    queue: VecDeque<Vec<u8>>,
    queued: usize,
    next_seq: u32,
    inflight: BTreeMap<u32, Inflight>,
    cwnd: f64,
    ssthresh: f64,
    srtt: Option<f64>,
    rttvar: f64,
    rto: f64,
    backoff: u32,
    recover: i64,
    rcv_next: u32,
    ooo: BTreeMap<u32, Vec<u8>>,
    rbuf: VecDeque<u8>,
    unacked_rx: u32,
    ack_due: f64,
    retransmits: u64,
}

/// A reliable, ordered, encrypted byte stream to one peer.
pub struct Connection {
    node: std::sync::Weak<PeerSocket>,
    pub conn_id: ConnId,
    pub ctx: Value,
    seal: Aes256Gcm,
    open: Aes256Gcm,
    st: Mutex<ConnState>,
    cv: Condvar,
}

impl Connection {
    fn new(node: &Arc<PeerSocket>, conn_id: ConnId, addr: SocketAddr, k_send: &[u8], k_recv: &[u8], ctx: Value, initiator: bool) -> Arc<Connection> {
        let t = now_s();
        Arc::new(Connection {
            node: Arc::downgrade(node),
            conn_id,
            ctx,
            seal: aes(k_send),
            open: aes(k_recv),
            st: Mutex::new(ConnState {
                addr,
                ctr: 1,
                last_recv: t,
                last_send: t,
                confirmed: initiator, // serving side: once a valid packet arrived
                closed: false,
                error: String::new(),
                queue: VecDeque::new(),
                queued: 0,
                next_seq: 0,
                inflight: BTreeMap::new(),
                cwnd: 16.0,
                ssthresh: MAX_CWND,
                srtt: None,
                rttvar: 0.0,
                rto: 0.5,
                backoff: 0,
                recover: -1,
                rcv_next: 0,
                ooo: BTreeMap::new(),
                rbuf: VecDeque::new(),
                unacked_rx: 0,
                ack_due: 0.0,
                retransmits: 0,
            }),
            cv: Condvar::new(),
        })
    }

    pub fn confirmed(&self) -> bool {
        self.st.lock().unwrap().confirmed
    }

    pub fn closed(&self) -> bool {
        self.st.lock().unwrap().closed
    }

    pub fn addr(&self) -> SocketAddr {
        self.st.lock().unwrap().addr
    }

    fn raw(&self, st: &mut ConnState, inner: &[u8]) {
        let ctr = st.ctr;
        st.ctr += 1;
        let mut head = Vec::with_capacity(DATA_HEAD + inner.len() + 16);
        head.push(T_DATA);
        head.extend_from_slice(&self.conn_id);
        head.extend_from_slice(&ctr.to_be_bytes());
        let ct = self.seal.seal_nonce(nonce_for(ctr), inner, &head);
        head.extend_from_slice(&ct);
        if let Some(n) = self.node.upgrade() {
            n.sendto(&head, st.addr);
        }
        st.last_send = now_s();
    }

    fn on_datagram(&self, data: &[u8], addr: SocketAddr) {
        if data.len() < DATA_HEAD + 16 {
            return;
        }
        let head = &data[..DATA_HEAD];
        let ctr = u64::from_be_bytes(data[HEAD..DATA_HEAD].try_into().unwrap());
        if ctr == 0 {
            return;
        }
        let Some(inner) = self.open.open_nonce(nonce_for(ctr), &data[DATA_HEAD..], head) else { return };
        if inner.is_empty() {
            return;
        }
        let mut st = self.st.lock().unwrap();
        if st.closed {
            return;
        }
        st.addr = addr; // keep using whichever path works
        st.confirmed = true;
        st.last_recv = now_s();
        match inner[0] {
            K_SEG if inner.len() > 5 => {
                let seq = u32::from_be_bytes(inner[1..5].try_into().unwrap());
                self.on_seg(&mut st, seq, &inner[5..]);
            }
            K_ACK => self.on_ack(&mut st, &inner[1..]),
            K_PING => self.raw(&mut st, &[K_PONG]),
            K_CLOSE => self.shutdown(&mut st, "The other PC closed the connection"),
            _ => {}
        }
    }

    fn on_seg(&self, st: &mut ConnState, seq: u32, payload: &[u8]) {
        if seq < st.rcv_next {
            self.send_ack(st); // a duplicate: our ACK was probably lost
            return;
        }
        if st.rbuf.len() > RBUF_MAX {
            return; // reader is behind; the sender will resend
        }
        if seq == st.rcv_next {
            st.rbuf.extend(payload);
            st.rcv_next += 1;
            while let Some(p) = st.ooo.remove(&st.rcv_next) {
                st.rbuf.extend(p);
                st.rcv_next += 1;
            }
            self.cv.notify_all();
            st.unacked_rx += 1;
            if !st.ooo.is_empty() || st.unacked_rx >= 8 {
                self.send_ack(st);
            } else if st.ack_due == 0.0 {
                st.ack_due = now_s() + TICK.as_secs_f64();
            }
        } else if seq - st.rcv_next < RWND {
            st.ooo.entry(seq).or_insert_with(|| payload.to_vec());
            self.send_ack(st);
        }
    }

    fn send_ack(&self, st: &mut ConnState) {
        let mut ranges: Vec<(u32, u32)> = Vec::new();
        let keys: Vec<u32> = st.ooo.keys().copied().collect();
        if let Some(&first) = keys.first() {
            let (mut start, mut prev) = (first, first);
            let mut broke = false;
            for &k in &keys[1..] {
                if k != prev + 1 {
                    ranges.push((start, prev + 1));
                    if ranges.len() >= MAX_ACK_RANGES {
                        broke = true;
                        break;
                    }
                    start = k;
                }
                prev = k;
            }
            if !broke {
                ranges.push((start, prev + 1));
            }
        }
        let mut body = vec![K_ACK];
        body.extend_from_slice(&st.rcv_next.to_be_bytes());
        body.push(ranges.len() as u8);
        for (s, e) in ranges {
            body.extend_from_slice(&s.to_be_bytes());
            body.extend_from_slice(&e.to_be_bytes());
        }
        self.raw(st, &body);
        st.unacked_rx = 0;
        st.ack_due = 0.0;
    }

    pub fn recv_exact(&self, n: usize, timeout: Duration) -> PResult<Vec<u8>> {
        let end = Instant::now() + timeout;
        let mut st = self.st.lock().unwrap();
        while st.rbuf.len() < n {
            if st.closed {
                return Err(PeerError(if st.error.is_empty() { "Connection closed".into() } else { st.error.clone() }));
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(PeerError("The other PC stopped sending".into()));
            }
            st = self.cv.wait_timeout(st, left).unwrap().0;
        }
        Ok(st.rbuf.drain(..n).collect())
    }

    fn send_seg(&self, st: &mut ConnState, seq: u32, now: f64) {
        let Some(e) = st.inflight.get(&seq) else { return };
        let mut inner = Vec::with_capacity(5 + e.payload.len());
        inner.push(K_SEG);
        inner.extend_from_slice(&seq.to_be_bytes());
        inner.extend_from_slice(&e.payload);
        let resend = e.times > 0;
        self.raw(st, &inner);
        if resend {
            st.retransmits += 1;
        }
        let e = st.inflight.get_mut(&seq).unwrap();
        e.sent_at = now;
        e.times += 1;
    }

    fn pump(&self, st: &mut ConnState) {
        let now = now_s();
        while !st.queue.is_empty() && st.inflight.len() < st.cwnd as usize {
            let payload = st.queue.pop_front().unwrap();
            st.queued -= payload.len();
            let seq = st.next_seq;
            st.next_seq += 1;
            st.inflight.insert(seq, Inflight { payload, sent_at: now, times: 0 });
            self.send_seg(st, seq, now);
        }
        self.cv.notify_all();
    }

    pub fn send(&self, data: &[u8], timeout: Duration) -> PResult<()> {
        let end = Instant::now() + timeout;
        let mut pos = 0;
        let mut st = self.st.lock().unwrap();
        while pos < data.len() {
            while st.queued >= SEND_BUFFER && !st.closed {
                let left = end.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err(PeerError("The other PC stopped receiving".into()));
                }
                st = self.cv.wait_timeout(st, left).unwrap().0;
            }
            if st.closed {
                return Err(PeerError(if st.error.is_empty() { "Connection closed".into() } else { st.error.clone() }));
            }
            let seg = data[pos..(pos + MSS).min(data.len())].to_vec();
            pos += seg.len();
            st.queued += seg.len();
            st.queue.push_back(seg);
            if st.queue.len() >= 64 {
                self.pump(&mut st);
            }
        }
        self.pump(&mut st);
        Ok(())
    }

    fn rtt_sample(st: &mut ConnState, sent_at: f64, times: u32, now: f64) {
        if times != 1 {
            return; // Karn: no samples from resent packets
        }
        let rtt = (now - sent_at).max(1e-4);
        match st.srtt {
            None => {
                st.srtt = Some(rtt);
                st.rttvar = rtt / 2.0;
            }
            Some(s) => {
                st.rttvar = 0.75 * st.rttvar + 0.25 * (s - rtt).abs();
                st.srtt = Some(0.875 * s + 0.125 * rtt);
            }
        }
        st.rto = (st.srtt.unwrap() + 4.0 * st.rttvar).clamp(MIN_RTO, MAX_RTO);
    }

    fn on_ack(&self, st: &mut ConnState, body: &[u8]) {
        if body.len() < 5 {
            return;
        }
        let cum = u32::from_be_bytes(body[..4].try_into().unwrap());
        let n = body[4] as usize;
        let mut ranges = Vec::new();
        for i in 0..n.min(MAX_ACK_RANGES) {
            let off = 5 + 8 * i;
            if off + 8 > body.len() {
                break;
            }
            ranges.push((u32::from_be_bytes(body[off..off + 4].try_into().unwrap()), u32::from_be_bytes(body[off + 4..off + 8].try_into().unwrap())));
        }
        let now = now_s();
        let mut acked = 0u32;
        while let Some((&seq, _)) = st.inflight.iter().next() {
            if seq >= cum {
                break;
            }
            let e = st.inflight.remove(&seq).unwrap();
            Self::rtt_sample(st, e.sent_at, e.times, now);
            acked += 1;
        }
        let mut highest: i64 = -1;
        for (s, e) in ranges {
            if e.wrapping_sub(s) > RWND || e < s {
                continue;
            }
            for seq in s.max(cum)..e {
                if let Some(en) = st.inflight.remove(&seq) {
                    Self::rtt_sample(st, en.sent_at, en.times, now);
                    acked += 1;
                }
            }
            highest = highest.max(e as i64 - 1);
        }
        if acked > 0 {
            st.backoff = 0;
            if st.cwnd < st.ssthresh {
                st.cwnd += acked as f64;
            } else {
                st.cwnd += acked as f64 / st.cwnd;
            }
            st.cwnd = st.cwnd.min(MAX_CWND);
        }
        if highest >= 0 {
            // packets well below the highest acknowledged one were lost
            let wait = st.srtt.unwrap_or(0.05).max(0.02);
            let mut lost_from: Option<u32> = None;
            let cand: Vec<(u32, f64)> = st.inflight.iter().map(|(s, e)| (*s, e.sent_at)).collect();
            for (seq, sent_at) in cand {
                if seq as i64 >= highest - 2 {
                    break;
                }
                if now - sent_at > wait {
                    lost_from.get_or_insert(seq);
                    self.send_seg(st, seq, now);
                }
            }
            if let Some(l) = lost_from {
                if l as i64 > st.recover {
                    st.ssthresh = (st.cwnd / 2.0).max(8.0);
                    st.cwnd = st.ssthresh;
                    st.recover = st.next_seq as i64;
                }
            }
        }
        self.pump(st);
    }

    pub fn tick(&self, now: f64) {
        let mut st = self.st.lock().unwrap();
        if st.closed {
            return;
        }
        if now - st.last_recv > IDLE_TIMEOUT {
            self.shutdown(&mut st, "The other PC stopped answering");
            return;
        }
        if st.ack_due != 0.0 && now >= st.ack_due {
            self.send_ack(&mut st);
        }
        if let Some((_, e)) = st.inflight.iter().next() {
            if now - e.sent_at > st.rto * 2f64.powi(st.backoff.min(4) as i32) {
                st.ssthresh = (st.cwnd / 2.0).max(8.0);
                st.cwnd = 4.0;
                st.backoff += 1;
                st.recover = st.next_seq as i64;
                let seqs: Vec<u32> = st.inflight.keys().take(32).copied().collect();
                for s in seqs {
                    self.send_seg(&mut st, s, now);
                }
            }
        } else if st.queue.is_empty() && now - st.last_send > KEEPALIVE {
            self.raw(&mut st, &[K_PING]);
        }
    }

    pub fn ping(&self) {
        let mut st = self.st.lock().unwrap();
        if !st.closed {
            self.raw(&mut st, &[K_PING]);
        }
    }

    pub fn retransmits(&self) -> u64 {
        self.st.lock().unwrap().retransmits
    }

    fn shutdown(&self, st: &mut ConnState, why: &str) {
        if st.closed {
            return;
        }
        st.closed = true;
        st.error = why.into();
        self.cv.notify_all();
        if let Some(n) = self.node.upgrade() {
            n.forget(self);
        }
    }

    pub fn close(&self) {
        let mut st = self.st.lock().unwrap();
        if st.closed {
            return;
        }
        self.raw(&mut st, &[K_CLOSE]);
        self.shutdown(&mut st, "Connection closed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handshake_and_stream_over_loopback() {
        let server = PeerSocket::new("127.0.0.1", 0, None).unwrap();
        let client = PeerSocket::new("127.0.0.1", 0, None).unwrap();
        let psk = util::random_bytes::<32>();
        let cid = util::random_bytes::<8>();
        let got = Arc::new(Mutex::new(Vec::new()));
        let g2 = got.clone();
        server.expect(
            cid,
            &psk,
            Arc::new(move |c: Arc<Connection>| {
                let data = c.recv_exact(300_000, Duration::from_secs(10)).unwrap();
                *g2.lock().unwrap() = data;
                c.send(b"ok", Duration::from_secs(5)).unwrap();
            }),
            Value::Null,
            Duration::from_secs(10),
        );
        let addr: SocketAddr = format!("127.0.0.1:{}", server.port).parse().unwrap();
        let conn = client.connect(cid, &psk, &[addr], Duration::from_secs(5)).unwrap();
        let mut payload = vec![0u8; 300_000];
        util::fill_random(&mut payload);
        conn.send(&payload, Duration::from_secs(10)).unwrap();
        assert_eq!(conn.recv_exact(2, Duration::from_secs(10)).unwrap(), b"ok");
        assert_eq!(*got.lock().unwrap(), payload);
        // a wrong key never connects
        let cid2 = util::random_bytes::<8>();
        server.expect(cid2, &psk, Arc::new(|_c| {}), Value::Null, Duration::from_secs(5));
        assert!(client.connect(cid2, &util::random_bytes::<32>(), &[addr], Duration::from_millis(800)).is_err());
        server.close();
        client.close();
    }
}
