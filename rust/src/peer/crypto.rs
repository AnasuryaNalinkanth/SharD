//! Keys for peer links (same derivations as the Python build, so a Rust PC
//! and a Python PC can talk). Who may connect is decided by a pre-shared key:
//! derived from the master key between your own PCs, from the link key for a
//! share link. The handshake is ephemeral X25519 with the PSK mixed into HKDF;
//! everything after it is AES-256-GCM with per-direction keys and a packet
//! counter as nonce. Signaling notes are sealed with a key from the same PSK.

use serde_json::Value;
use x25519_dalek::{PublicKey, StaticSecret};

use crate::crypto::{self, MasterKey};
use crate::error::{Error, Result};
use crate::util;

pub const KEY_BYTES: usize = 32;
pub const CONN_ID_BYTES: usize = 8;
pub const RANDOM_BYTES: usize = 16;
pub const PUB_BYTES: usize = 32;
pub const TAG_BYTES: usize = 16;
pub const SIGNAL_AAD: &[u8] = b"shard:peer:signal:v1";

pub fn own_psk(master: &MasterKey) -> [u8; 32] {
    master.derive(b"shard:peer:own:v1")
}

pub fn link_psk(link_key: &[u8], share_id: &str) -> [u8; 32] {
    crypto::hkdf32(link_key, &[b"shard:peer:link:v1|".as_slice(), share_id.as_bytes()].concat(), None)
}

pub fn signal_key(psk: &[u8]) -> [u8; 32] {
    crypto::hkdf32(psk, b"shard:peer:signal-key:v1", None)
}

pub fn seal_signal(psk: &[u8], obj: &Value) -> String {
    let body = serde_json::to_vec(obj).unwrap();
    util::b64(&crypto::seal_with(&crypto::aes(&signal_key(psk)), &body, SIGNAL_AAD))
}

pub fn open_signal(psk: &[u8], text: &str) -> Result<serde_json::Map<String, Value>> {
    let bad = || Error::Invalid("not a SharD signal for this key".into());
    let raw = util::unb64(text).map_err(|_| bad())?;
    let data = crypto::open_with(&crypto::aes(&signal_key(psk)), &raw, SIGNAL_AAD).ok_or_else(bad)?;
    match serde_json::from_slice(&data) {
        Ok(Value::Object(m)) => Ok(m),
        _ => Err(Error::Invalid("damaged signal".into())),
    }
}

pub fn nonce_for(counter: u64) -> [u8; 12] {
    let mut n = [0u8; 12];
    n[4..].copy_from_slice(&counter.to_be_bytes());
    n
}

/// One side's half of the handshake: the client sends `hello`, the server
/// answers with `reply`, the client checks it with `finish`.
pub struct Handshake {
    psk: [u8; 32],
    pub conn_id: [u8; 8],
    eph: StaticSecret,
    pub pub_key: [u8; 32],
    pub rand: [u8; 16],
}

impl Handshake {
    pub fn new(psk: &[u8], conn_id: &[u8]) -> Result<Handshake> {
        if psk.len() != KEY_BYTES || conn_id.len() != CONN_ID_BYTES {
            return Err(Error::Invalid("bad psk or connection id".into()));
        }
        let eph = StaticSecret::from(util::random_bytes::<32>());
        let pub_key = PublicKey::from(&eph).to_bytes();
        let mut p = [0u8; 32];
        p.copy_from_slice(psk);
        let mut c = [0u8; 8];
        c.copy_from_slice(conn_id);
        Ok(Handshake { psk: p, conn_id: c, eph, pub_key, rand: util::random_bytes::<16>() })
    }

    fn keys(&self, peer_pub: &[u8], transcript: &[u8]) -> ([u8; 32], [u8; 32]) {
        let mut pk = [0u8; 32];
        pk.copy_from_slice(peer_pub);
        let shared = self.eph.diffie_hellman(&PublicKey::from(pk));
        let okm = crypto::hkdf(shared.as_bytes(), &[b"shard:peer:session:v1|".as_slice(), transcript].concat(), Some(&self.psk), 64);
        let (mut a, mut b) = ([0u8; 32], [0u8; 32]);
        a.copy_from_slice(&okm[..32]);
        b.copy_from_slice(&okm[32..]);
        (a, b) // client->server, server->client
    }

    pub fn hello(&self) -> Vec<u8> {
        [self.pub_key.as_slice(), &self.rand].concat()
    }

    /// Server side: `(reply, send key, recv key)`.
    pub fn reply(&self, hello: &[u8]) -> Result<(Vec<u8>, [u8; 32], [u8; 32])> {
        if hello.len() != PUB_BYTES + RANDOM_BYTES {
            return Err(Error::Invalid("bad hello".into()));
        }
        let (c_pub, c_rand) = hello.split_at(PUB_BYTES);
        let transcript = [self.conn_id.as_slice(), c_pub, &self.pub_key, c_rand, &self.rand].concat();
        let (c2s, s2c) = self.keys(c_pub, &transcript);
        let confirm = crypto::aes(&s2c).seal_nonce(nonce_for(0), b"", &transcript);
        Ok(([self.pub_key.as_slice(), &self.rand, &confirm].concat(), s2c, c2s))
    }

    /// Client side: `(send key, recv key)`, or an error when the server
    /// doesn't know the PSK.
    pub fn finish(&self, reply: &[u8]) -> Option<([u8; 32], [u8; 32])> {
        if reply.len() != PUB_BYTES + RANDOM_BYTES + TAG_BYTES {
            return None;
        }
        let s_pub = &reply[..PUB_BYTES];
        let s_rand = &reply[PUB_BYTES..PUB_BYTES + RANDOM_BYTES];
        let confirm = &reply[reply.len() - TAG_BYTES..];
        let transcript = [self.conn_id.as_slice(), &self.pub_key, s_pub, &self.rand, s_rand].concat();
        let (c2s, s2c) = self.keys(s_pub, &transcript);
        crypto::aes(&s2c).open_nonce(nonce_for(0), confirm, &transcript)?;
        Some((c2s, s2c))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handshake_and_signals() {
        let psk = util::random_bytes::<32>();
        let cid = util::random_bytes::<8>();
        let client = Handshake::new(&psk, &cid).unwrap();
        let server = Handshake::new(&psk, &cid).unwrap();
        let (reply, s_send, s_recv) = server.reply(&client.hello()).unwrap();
        let (c_send, c_recv) = client.finish(&reply).unwrap();
        assert_eq!(c_send, s_recv);
        assert_eq!(c_recv, s_send);
        let wrong = Handshake::new(&util::random_bytes::<32>(), &cid).unwrap();
        let (reply, _, _) = wrong.reply(&client.hello()).unwrap();
        assert!(client.finish(&reply).is_none());
        let s = seal_signal(&psk, &serde_json::json!({"t": "offer"}));
        assert_eq!(open_signal(&psk, &s).unwrap()["t"], "offer");
        assert!(open_signal(&util::random_bytes::<32>(), &s).is_err());
    }
}
