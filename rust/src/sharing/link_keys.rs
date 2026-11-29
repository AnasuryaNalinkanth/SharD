//! How a share link carries its key (the part after `#`, never sent anywhere):
//! plain (43 base64url chars), password (`p.`: scrypt then AES-256-GCM) or
//! person (`r.`: sealed to one SharD user's X25519 key). A user's SharD ID
//! is derived from their master key, so the recovery key brings it back.

use scrypt::{scrypt, Params};
use sha2::{Digest, Sha256};
use x25519_dalek::{PublicKey, StaticSecret};

use crate::crypto::{self, MasterKey};
use crate::error::{Error, Result};
use crate::util::{self, b64u, unb64u};

pub const KEY_BYTES: usize = 32;
pub const NONCE: usize = 12;
pub const SALT: usize = 16;
pub const MIN_PASSWORD: usize = 8;
pub const PASSWORD_AAD: &[u8] = b"shard:link-password:v1";
pub const PERSON_INFO: &[u8] = b"shard:link-person:v1";

pub fn identity_private(master: &MasterKey) -> StaticSecret {
    StaticSecret::from(crypto::hkdf32(master.raw(), b"shard:identity:v1", None))
}

pub fn public_bytes(s: &StaticSecret) -> [u8; 32] {
    PublicKey::from(s).to_bytes()
}

/// The text a user hands to people who want to share with them.
pub fn my_id(master: &MasterKey, name: &str) -> String {
    let clean: String = name.chars().filter(|c| (*c as u32) >= 0x20 && *c != '#').take(60).collect();
    let base = format!("shard://id/{}", b64u(&public_bytes(&identity_private(master))));
    if clean.is_empty() {
        base
    } else {
        format!("{base}#{clean}")
    }
}

pub fn parse_id(text: &str) -> Result<([u8; 32], String)> {
    let bad = || Error::Invalid("That isn't a SharD ID. It starts with shard://id/".into());
    let t = text.trim();
    let rest = t.strip_prefix("shard://id/").ok_or_else(bad)?;
    let (key, name) = match rest.split_once('#') {
        Some((k, n)) => (k, n),
        None => (rest, ""),
    };
    if key.len() != 43 || !key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-') || name.chars().count() > 100 {
        return Err(bad());
    }
    let raw = unb64u(key).map_err(|_| bad())?;
    if raw.len() != 32 {
        return Err(Error::Invalid("That SharD ID is incomplete".into()));
    }
    let mut k = [0u8; 32];
    k.copy_from_slice(&raw);
    Ok((k, name.trim().to_string()))
}

/// Short code both people can compare to be sure the ID is right.
pub fn fingerprint(pub_key: &[u8]) -> String {
    let d = hex::encode(Sha256::digest(pub_key));
    let d = &d[..16];
    (0..4).map(|i| &d[i * 4..i * 4 + 4]).collect::<Vec<_>>().join(" ")
}

fn scrypt_key(password: &str, salt: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    scrypt(password.as_bytes(), salt, &Params::new(15, 8, 1, 32).unwrap(), &mut out).expect("scrypt output length");
    out
}

pub fn lock_with_password(key: &[u8], password: &str) -> Result<String> {
    if password.chars().count() < MIN_PASSWORD {
        return Err(Error::Invalid(format!("Use a password of at least {MIN_PASSWORD} characters")));
    }
    let salt = util::random_bytes::<SALT>();
    let sealed = crypto::seal_with(&crypto::aes(&scrypt_key(password, &salt)), key, PASSWORD_AAD);
    Ok(format!("p.{}", b64u(&[salt.as_slice(), &sealed].concat())))
}

fn person_key(shared: &[u8], eph: &[u8], recipient: &[u8]) -> [u8; 32] {
    crypto::hkdf32(shared, PERSON_INFO, Some(&[eph, recipient].concat()))
}

pub fn lock_for_person(key: &[u8], recipient_pub: &[u8; 32]) -> String {
    let eph = StaticSecret::from(util::random_bytes::<32>());
    let eph_pub = public_bytes(&eph);
    let shared = eph.diffie_hellman(&PublicKey::from(*recipient_pub));
    let sealed = crypto::seal_with(&crypto::aes(&person_key(shared.as_bytes(), &eph_pub, recipient_pub)), key, recipient_pub);
    format!("r.{}", b64u(&[eph_pub.as_slice(), &sealed].concat()))
}

pub fn kind_of(fragment: &str) -> &'static str {
    if fragment.starts_with("p.") {
        "password"
    } else if fragment.starts_with("r.") {
        "person"
    } else {
        "plain"
    }
}

/// The link key, or `Error::LinkLocked` saying what is missing.
pub fn unlock(fragment: &str, password: Option<&str>, masters: &[std::sync::Arc<MasterKey>]) -> Result<Vec<u8>> {
    let incomplete = || Error::Invalid("That SharD link is incomplete".into());
    let key = match kind_of(fragment) {
        "plain" => unb64u(fragment)?,
        "password" => {
            let raw = unb64u(&fragment[2..])?;
            if raw.len() != SALT + NONCE + KEY_BYTES + 16 {
                return Err(incomplete());
            }
            let Some(pw) = password.filter(|p| !p.is_empty()) else {
                return Err(Error::LinkLocked { needs: "password", message: "This link is protected with a password".into() });
            };
            let cipher = crypto::aes(&scrypt_key(pw, &raw[..SALT]));
            crypto::open_with(&cipher, &raw[SALT..], PASSWORD_AAD)
                .ok_or_else(|| Error::LinkLocked { needs: "password", message: "That password is wrong".into() })?
        }
        _ => {
            let raw = unb64u(&fragment[2..])?;
            if raw.len() != 32 + NONCE + KEY_BYTES + 16 {
                return Err(incomplete());
            }
            let mut eph = [0u8; 32];
            eph.copy_from_slice(&raw[..32]);
            let mut found = None;
            for m in masters {
                let priv_ = identity_private(m);
                let mine = public_bytes(&priv_);
                let shared = priv_.diffie_hellman(&PublicKey::from(eph));
                if let Some(k) = crypto::open_with(&crypto::aes(&person_key(shared.as_bytes(), &eph, &mine)), &raw[32..], &mine) {
                    found = Some(k);
                    break;
                }
            }
            found.ok_or_else(|| Error::LinkLocked {
                needs: "person",
                message: "This link was shared with someone else, so it can't be opened here".into(),
            })?
        }
    };
    if key.len() != KEY_BYTES {
        return Err(incomplete());
    }
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn password_and_person_round_trip() {
        let key = util::random_bytes::<32>();
        let frag = lock_with_password(&key, "correct horse").unwrap();
        assert_eq!(unlock(&frag, Some("correct horse"), &[]).unwrap(), key);
        assert!(matches!(unlock(&frag, None, &[]), Err(Error::LinkLocked { needs: "password", .. })));
        assert!(matches!(unlock(&frag, Some("wrong pass"), &[]), Err(Error::LinkLocked { .. })));
        assert!(lock_with_password(&key, "short").is_err());

        let me = Arc::new(MasterKey::generate());
        let (pub_key, name) = parse_id(&my_id(&me, "Ana #1")).unwrap();
        assert_eq!(name, "Ana 1");
        let frag = lock_for_person(&key, &pub_key);
        assert_eq!(unlock(&frag, None, &[me.clone()]).unwrap(), key);
        let other = Arc::new(MasterKey::generate());
        assert!(matches!(unlock(&frag, None, &[other]), Err(Error::LinkLocked { needs: "person", .. })));
        assert_eq!(fingerprint(&pub_key).len(), 19);
    }
}
