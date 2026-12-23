//! Encryption of stored pieces, scheme `aes-256-gcm-v1` (same bytes as the
//! Python build, so existing files and recovery keys keep working):
//!
//! - Master keys (256-bit) live in a keyring folder: `<key_id>.key` holds the
//!   raw 32 bytes, `primary` names the one used for new uploads. `key_id` is
//!   the first 16 hex characters of the key's SHA-256.
//! - Each file has its own random data key, stored in the manifest wrapped
//!   with AES-GCM under the master key, bound to `shard:dek:v1|<file id>`.
//! - Each piece is `nonce (12) || ciphertext || tag (16)` with associated data
//!   `shard:chunk:v1|<file id>|<sequence>`, so swapping or reordering pieces
//!   fails authentication.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use hkdf::Hkdf;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::util;

pub const SCHEME: &str = "aes-256-gcm-v1";
pub const NONCE_BYTES: usize = 12;
pub const TAG_BYTES: usize = 16;
pub const OVERHEAD: usize = NONCE_BYTES + TAG_BYTES;
pub const KEY_BYTES: usize = 32;
pub const DEK_CONTEXT: &[u8] = b"shard:dek:v1|";

/// An AES-256-GCM key. Sealed data is `nonce (12) || ciphertext || tag (16)`
/// with a fresh random nonce.
pub struct Aes256Gcm(LessSafeKey);

impl Aes256Gcm {
    /// Encrypt in place: `buf` holds 12 reserved bytes (for the nonce)
    /// followed by the plaintext; afterwards it is the sealed blob.
    pub fn seal_in_place(&self, buf: &mut Vec<u8>, aad: &[u8]) {
        let nonce = util::random_bytes::<NONCE_BYTES>();
        buf[..NONCE_BYTES].copy_from_slice(&nonce);
        let tag = self
            .0
            .seal_in_place_separate_tag(Nonce::assume_unique_for_key(nonce), Aad::from(aad), &mut buf[NONCE_BYTES..])
            .expect("AES-GCM encryption cannot fail for these sizes");
        buf.extend_from_slice(tag.as_ref());
    }

    /// AES-GCM with a caller-chosen nonce (peer links use packet counters).
    pub fn seal_nonce(&self, nonce: [u8; NONCE_BYTES], data: &[u8], aad: &[u8]) -> Vec<u8> {
        let mut buf = data.to_vec();
        let tag = self
            .0
            .seal_in_place_separate_tag(Nonce::assume_unique_for_key(nonce), Aad::from(aad), &mut buf)
            .expect("AES-GCM encryption cannot fail for these sizes");
        buf.extend_from_slice(tag.as_ref());
        buf
    }

    pub fn open_nonce(&self, nonce: [u8; NONCE_BYTES], ct_and_tag: &[u8], aad: &[u8]) -> Option<Vec<u8>> {
        let mut buf = ct_and_tag.to_vec();
        let n = self.0.open_in_place(Nonce::assume_unique_for_key(nonce), Aad::from(aad), &mut buf).ok()?.len();
        buf.truncate(n);
        Some(buf)
    }

    /// Decrypt a sealed blob in place; returns the plaintext (same buffer).
    pub fn open_owned(&self, mut blob: Vec<u8>, aad: &[u8]) -> Option<Vec<u8>> {
        if blob.len() < OVERHEAD {
            return None;
        }
        let mut nonce = [0u8; NONCE_BYTES];
        nonce.copy_from_slice(&blob[..NONCE_BYTES]);
        let n = self.0.open_within(Nonce::assume_unique_for_key(nonce), Aad::from(aad), &mut blob, NONCE_BYTES..).ok()?.len();
        blob.truncate(n);
        Some(blob)
    }
}

/// AES-256-GCM with a random nonce: `nonce || ct || tag`.
pub fn seal_with(cipher: &Aes256Gcm, data: &[u8], aad: &[u8]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(OVERHEAD + data.len());
    buf.extend_from_slice(&[0u8; NONCE_BYTES]);
    buf.extend_from_slice(data);
    cipher.seal_in_place(&mut buf, aad);
    buf
}

/// Opens `seal_with`'s output; `None` when the tag doesn't match.
pub fn open_with(cipher: &Aes256Gcm, blob: &[u8], aad: &[u8]) -> Option<Vec<u8>> {
    if blob.len() < OVERHEAD {
        return None;
    }
    cipher.open_owned(blob.to_vec(), aad)
}

pub fn aes(key: &[u8]) -> Aes256Gcm {
    Aes256Gcm(LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).expect("AES-256 keys are 32 bytes")))
}

/// HKDF-SHA256 (no salt = zeros, as in Python's `cryptography`).
pub fn hkdf(ikm: &[u8], info: &[u8], salt: Option<&[u8]>, len: usize) -> Vec<u8> {
    let hk = Hkdf::<Sha256>::new(salt, ikm);
    let mut out = vec![0u8; len];
    hk.expand(info, &mut out).expect("HKDF output length is valid");
    out
}

pub fn hkdf32(ikm: &[u8], info: &[u8], salt: Option<&[u8]>) -> [u8; 32] {
    let mut out = [0u8; 32];
    out.copy_from_slice(&hkdf(ikm, info, salt, 32));
    out
}

pub struct MasterKey {
    raw: [u8; KEY_BYTES],
    pub key_id: String,
    cipher: Aes256Gcm,
}

impl std::fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "MasterKey(key_id={:?})", self.key_id) // never print key material
    }
}

impl Clone for MasterKey {
    fn clone(&self) -> Self {
        MasterKey::new(&self.raw).expect("a valid key")
    }
}

impl MasterKey {
    pub fn new(raw: &[u8]) -> Result<Self> {
        if raw.len() != KEY_BYTES {
            return Err(Error::Invalid("master key must be 32 bytes".into()));
        }
        let mut k = [0u8; KEY_BYTES];
        k.copy_from_slice(raw);
        Ok(MasterKey { raw: k, key_id: hex::encode(Sha256::digest(k))[..16].to_string(), cipher: aes(&k) })
    }

    pub fn generate() -> Self {
        MasterKey::new(&util::random_bytes::<KEY_BYTES>()).unwrap()
    }

    pub fn key_ref(&self) -> String {
        format!("master:{}", self.key_id)
    }

    pub fn raw(&self) -> &[u8; KEY_BYTES] {
        &self.raw
    }

    /// 64 hex characters in groups of 8.
    pub fn recovery_key(&self) -> String {
        let h = hex::encode(self.raw);
        (0..8).map(|i| &h[i * 8..i * 8 + 8]).collect::<Vec<_>>().join("-")
    }

    pub fn from_recovery_key(text: &str) -> Result<Self> {
        let h: String = text.chars().filter(|c| !c.is_whitespace() && *c != '-').collect::<String>().to_lowercase();
        if !util::is_hex(&h, 64) {
            return Err(Error::Invalid(
                "A recovery key is 64 letters and digits (0-9, a-f), optionally in groups".into(),
            ));
        }
        MasterKey::new(&hex::decode(h).unwrap())
    }

    /// A separate 32-byte key for another purpose, so the master key itself
    /// is never used outside this type.
    pub fn derive(&self, info: &[u8]) -> [u8; 32] {
        hkdf32(&self.raw, info, None)
    }

    pub fn seal(&self, data: &[u8], context: &[u8]) -> Vec<u8> {
        seal_with(&self.cipher, data, context)
    }

    pub fn open(&self, blob: &[u8], context: &[u8]) -> Option<Vec<u8>> {
        open_with(&self.cipher, blob, context)
    }
}

/// Master keys stored as files, plus which one is primary.
pub struct Keyring {
    pub root: PathBuf,
    keys: RwLock<BTreeMap<String, Arc<MasterKey>>>,
    primary: RwLock<Arc<MasterKey>>,
}

impl Keyring {
    pub fn open(root: &Path) -> Result<Keyring> {
        fs::create_dir_all(root)?;
        let mut keys = BTreeMap::new();
        let mut order = Vec::new();
        for entry in fs::read_dir(root)? {
            let p = entry?.path();
            if p.extension().and_then(|e| e.to_str()) == Some("key") {
                if let Ok(raw) = fs::read(&p) {
                    if raw.len() == KEY_BYTES {
                        let k = MasterKey::new(&raw)?;
                        order.push(k.key_id.clone());
                        keys.insert(k.key_id.clone(), Arc::new(k));
                    }
                }
            }
        }
        let primary_file = root.join("primary");
        let mut primary_id = fs::read_to_string(&primary_file).map(|s| s.trim().to_string()).unwrap_or_default();
        if !keys.contains_key(&primary_id) {
            if let Some(first) = order.first() {
                primary_id = first.clone();
            } else {
                let k = MasterKey::generate();
                write_key(root, &k)?;
                primary_id = k.key_id.clone();
                keys.insert(k.key_id.clone(), Arc::new(k));
            }
            fs::write(&primary_file, &primary_id)?;
        }
        let primary = keys[&primary_id].clone();
        Ok(Keyring { root: root.to_path_buf(), keys: RwLock::new(keys), primary: RwLock::new(primary) })
    }

    pub fn primary(&self) -> Arc<MasterKey> {
        self.primary.read().unwrap().clone()
    }

    pub fn add(&self, key: MasterKey) -> Result<Arc<MasterKey>> {
        write_key(&self.root, &key)?;
        let key = Arc::new(key);
        self.keys.write().unwrap().insert(key.key_id.clone(), key.clone());
        Ok(key)
    }

    /// New uploads (and the file-list backup) use this key from now on.
    pub fn set_primary(&self, key_id: &str) -> Result<()> {
        let key = self.keys.read().unwrap().get(key_id).cloned().ok_or_else(|| Error::MissingKey(key_id.into()))?;
        util::atomic_write(&self.root.join("primary"), key_id.as_bytes(), false)?;
        *self.primary.write().unwrap() = key;
        Ok(())
    }

    /// Forget a key on this PC (after a key change). Never the primary.
    pub fn remove(&self, key_id: &str) -> Result<()> {
        if key_id == self.primary().key_id {
            return Err(Error::Invalid("The key in use can't be removed".into()));
        }
        self.keys.write().unwrap().remove(key_id);
        let _ = fs::remove_file(self.root.join(format!("{key_id}.key")));
        Ok(())
    }

    pub fn get(&self, key_ref: Option<&str>) -> Result<Arc<MasterKey>> {
        let r = key_ref.unwrap_or("");
        let id = r.strip_prefix("master:").unwrap_or(r);
        self.keys.read().unwrap().get(id).cloned().ok_or_else(|| {
            Error::MissingKey(
                format!("This file was encrypted with a key this {} doesn't have. Add its recovery key under Storage.", crate::util::PC),
            )
        })
    }

    pub fn all(&self) -> Vec<Arc<MasterKey>> {
        self.keys.read().unwrap().values().cloned().collect()
    }
}

fn write_key(root: &Path, key: &MasterKey) -> Result<()> {
    let path = root.join(format!("{}.key", key.key_id));
    if !path.exists() {
        let tmp = root.join(format!("{}.tmp", key.key_id));
        fs::write(&tmp, key.raw)?;
        util::replace(&tmp, &path)?;
    }
    Ok(())
}

/// Encrypts and decrypts one file's pieces with its own data key.
pub struct FileCipher {
    cipher: Aes256Gcm,
    uid: Vec<u8>,
}

impl FileCipher {
    pub fn new(data_key: &[u8], file_uid: &str) -> FileCipher {
        FileCipher { cipher: aes(data_key), uid: file_uid.as_bytes().to_vec() }
    }

    fn aad(&self, sequence: u64) -> Vec<u8> {
        let mut a = Vec::with_capacity(16 + self.uid.len() + 20);
        a.extend_from_slice(b"shard:chunk:v1|");
        a.extend_from_slice(&self.uid);
        a.push(b'|');
        a.extend_from_slice(sequence.to_string().as_bytes());
        a
    }

    /// A new data key; the cipher and the wrapped key (base64).
    pub fn create(master: &MasterKey, file_uid: &str) -> (FileCipher, String) {
        let dek = util::random_bytes::<KEY_BYTES>();
        let wrapped = wrap_key(master, file_uid, &dek);
        (FileCipher::new(&dek, file_uid), wrapped)
    }

    pub fn open(master: &MasterKey, file_uid: &str, wrapped_key: &str) -> Result<FileCipher> {
        let dek = unwrap_key(master, file_uid, wrapped_key)?;
        Ok(FileCipher::new(&dek, file_uid))
    }

    pub fn encrypt(&self, sequence: u64, plaintext: &[u8]) -> Vec<u8> {
        seal_with(&self.cipher, plaintext, &self.aad(sequence))
    }

    /// `buf` = 12 reserved bytes + plaintext; becomes the stored piece.
    pub fn encrypt_in_place(&self, sequence: u64, buf: &mut Vec<u8>) {
        self.cipher.seal_in_place(buf, &self.aad(sequence))
    }

    pub fn decrypt(&self, sequence: u64, blob: &[u8]) -> Result<Vec<u8>> {
        self.decrypt_owned(sequence, blob.to_vec())
    }

    /// Decrypt without copying the (up to 20 MB) piece.
    pub fn decrypt_owned(&self, sequence: u64, blob: Vec<u8>) -> Result<Vec<u8>> {
        if blob.len() < OVERHEAD {
            return Err(Error::ChunkCorrupt(format!("Chunk {sequence} is too short to be valid")));
        }
        self.cipher.open_owned(blob, &self.aad(sequence)).ok_or_else(|| {
            Error::ChunkCorrupt(format!("Chunk {sequence} failed authentication (corrupted, swapped or tampered)"))
        })
    }
}

pub fn dek_context(file_uid: &str) -> Vec<u8> {
    let mut c = DEK_CONTEXT.to_vec();
    c.extend_from_slice(file_uid.as_bytes());
    c
}

pub fn wrap_key(master: &MasterKey, file_uid: &str, dek: &[u8]) -> String {
    util::b64(&master.seal(dek, &dek_context(file_uid)))
}

pub fn unwrap_key(master: &MasterKey, file_uid: &str, wrapped: &str) -> Result<Vec<u8>> {
    let bad = || Error::Manifest("The file's key could not be unwrapped (wrong key or tampered manifest)".into());
    let blob = util::unb64(wrapped).map_err(|_| bad())?;
    master.open(&blob, &dek_context(file_uid)).ok_or_else(bad)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn piece_round_trip_and_binding() {
        let m = MasterKey::generate();
        let (c, wrapped) = FileCipher::create(&m, "ab");
        let blob = c.encrypt(3, b"hello");
        assert_eq!(blob.len(), 5 + OVERHEAD);
        assert_eq!(c.decrypt(3, &blob).unwrap(), b"hello");
        assert!(c.decrypt(4, &blob).is_err());
        let c2 = FileCipher::open(&m, "ab", &wrapped).unwrap();
        assert_eq!(c2.decrypt(3, &blob).unwrap(), b"hello");
        assert!(FileCipher::open(&m, "ac", &wrapped).is_err());
    }

    #[test]
    fn recovery_key_round_trip() {
        let m = MasterKey::generate();
        let r = m.recovery_key();
        assert_eq!(r.len(), 71);
        let back = MasterKey::from_recovery_key(&r.to_uppercase().replace('-', " ")).unwrap();
        assert_eq!(back.key_id, m.key_id);
        assert!(MasterKey::from_recovery_key("zz").is_err());
    }

    #[test]
    fn keyring_persists_primary() {
        let dir = tempfile::tempdir().unwrap();
        let kr = Keyring::open(dir.path()).unwrap();
        let first = kr.primary().key_id.clone();
        let k2 = kr.add(MasterKey::generate()).unwrap();
        kr.set_primary(&k2.key_id).unwrap();
        let again = Keyring::open(dir.path()).unwrap();
        assert_eq!(again.primary().key_id, k2.key_id);
        assert_eq!(again.all().len(), 2);
        again.remove(&first).unwrap();
        assert!(again.remove(&k2.key_id).is_err());
        assert!(again.get(Some(&format!("master:{first}"))).is_err());
    }
}
