//! Direct PC-to-PC transfers: STUN, UDP hole punching, a PSK-authenticated
//! X25519 handshake and a reliable AES-256-GCM stream. Signaling is one
//! sealed Discord message. No relay or TURN server, ever.

pub mod crypto;
pub mod errand;
pub mod protocol;
pub mod service;
pub mod signaling;
pub mod stun;
pub mod transport;
