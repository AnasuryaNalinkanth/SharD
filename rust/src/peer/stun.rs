//! Minimal STUN (RFC 5389) Binding client: this PC's public IPv4 address and
//! port as seen from outside its router, from free public STUN servers. No
//! TURN or relay is ever used.

use std::net::{Ipv4Addr, SocketAddrV4};

pub const MAGIC: u32 = 0x2112A442;
const BINDING_REQUEST: u16 = 0x0001;
const BINDING_SUCCESS: u16 = 0x0101;
const ATTR_MAPPED: u16 = 0x0001;
const ATTR_XOR_MAPPED: u16 = 0x0020;

pub const DEFAULT_SERVERS: [(&str, u16); 3] = [("stun.l.google.com", 19302), ("stun1.l.google.com", 19302), ("stun.cloudflare.com", 3478)];

pub fn request(txid: &[u8; 12]) -> Vec<u8> {
    let mut v = Vec::with_capacity(20);
    v.extend_from_slice(&BINDING_REQUEST.to_be_bytes());
    v.extend_from_slice(&0u16.to_be_bytes());
    v.extend_from_slice(&MAGIC.to_be_bytes());
    v.extend_from_slice(txid);
    v
}

pub fn is_stun(data: &[u8]) -> bool {
    data.len() >= 20 && data[0] < 2 && u32::from_be_bytes([data[4], data[5], data[6], data[7]]) == MAGIC
}

/// `(transaction id, address)` from a Binding success.
pub fn parse_response(data: &[u8]) -> Option<([u8; 12], SocketAddrV4)> {
    if !is_stun(data) {
        return None;
    }
    let mtype = u16::from_be_bytes([data[0], data[1]]);
    let length = u16::from_be_bytes([data[2], data[3]]) as usize;
    if mtype != BINDING_SUCCESS || 20 + length > data.len() {
        return None;
    }
    let mut txid = [0u8; 12];
    txid.copy_from_slice(&data[8..20]);
    let (mut pos, end) = (20, 20 + length);
    let mut found = None;
    while pos + 4 <= end {
        let atype = u16::from_be_bytes([data[pos], data[pos + 1]]);
        let alen = u16::from_be_bytes([data[pos + 2], data[pos + 3]]) as usize;
        let value = &data[pos + 4..(pos + 4 + alen).min(data.len())];
        pos += 4 + alen + ((4 - alen % 4) % 4);
        if value.len() < 8 || value[1] != 0x01 {
            continue; // IPv4 only
        }
        let mut port = u16::from_be_bytes([value[2], value[3]]);
        let mut ip = [value[4], value[5], value[6], value[7]];
        if atype == ATTR_XOR_MAPPED {
            port ^= (MAGIC >> 16) as u16;
            for (b, m) in ip.iter_mut().zip(MAGIC.to_be_bytes()) {
                *b ^= m;
            }
            return Some((txid, SocketAddrV4::new(Ipv4Addr::from(ip), port)));
        }
        if atype == ATTR_MAPPED && found.is_none() {
            found = Some(SocketAddrV4::new(Ipv4Addr::from(ip), port));
        }
    }
    found.map(|a| (txid, a))
}

/// A Binding success answer (tests and a local fake server).
pub fn success(txid: &[u8; 12], addr: SocketAddrV4) -> Vec<u8> {
    let port = addr.port() ^ (MAGIC >> 16) as u16;
    let mut ip = addr.ip().octets();
    for (b, m) in ip.iter_mut().zip(MAGIC.to_be_bytes()) {
        *b ^= m;
    }
    let mut attr = Vec::new();
    attr.extend_from_slice(&ATTR_XOR_MAPPED.to_be_bytes());
    attr.extend_from_slice(&8u16.to_be_bytes());
    attr.extend_from_slice(&[0, 1]);
    attr.extend_from_slice(&port.to_be_bytes());
    attr.extend_from_slice(&ip);
    let mut v = Vec::new();
    v.extend_from_slice(&BINDING_SUCCESS.to_be_bytes());
    v.extend_from_slice(&(attr.len() as u16).to_be_bytes());
    v.extend_from_slice(&MAGIC.to_be_bytes());
    v.extend_from_slice(txid);
    v.extend_from_slice(&attr);
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let tx = [7u8; 12];
        let a = SocketAddrV4::new(Ipv4Addr::new(203, 0, 113, 5), 40000);
        assert_eq!(parse_response(&success(&tx, a)), Some((tx, a)));
        assert!(is_stun(&request(&tx)));
        assert!(parse_response(&request(&tx)).is_none());
    }
}
