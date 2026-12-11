//! Byte-for-byte reconstruction, fault handling and encryption (ports of
//! test_roundtrip.py, test_faults.py, test_encryption.py).

mod common;

use std::sync::Arc;

use common::*;
use shard::crypto::{FileCipher, Keyring, MasterKey, OVERHEAD};
use shard::engine::chunking::{split_file, SplitOpts};
use shard::engine::reconstruction::reconstruct_file;
use shard::engine::{delete_refs, FileEngine, NO_RETRY};
use shard::error::Error;
use shard::manifest::{expected_chunk_count, Manifest, ManifestStore};
use shard::storage::local::{FaultPlan, LocalStorage};
use shard::storage::DynStorage;
use shard::util;

fn adapter(root: &std::path::Path) -> Arc<LocalStorage> {
    Arc::new(LocalStorage::new(&root.join("storage"), CAP).unwrap())
}

fn opts() -> SplitOpts<'static> {
    SplitOpts { chunk_size: CHUNK, ..Default::default() }
}

#[tokio::test]
async fn roundtrip_is_byte_identical_at_every_boundary() {
    let d = tempfile::tempdir().unwrap();
    let a = adapter(d.path());
    for size in [0usize, 1, 999, 1000, 1001, 3000, 3007, 25_431] {
        let bytes = data(size, size as u64);
        let src = write(&d.path().join("src"), &format!("f{size}.bin"), &bytes);
        let m = split_file(&src, a.clone(), opts()).await.unwrap();
        assert_eq!(m.size_bytes, size as u64);
        assert_eq!(m.chunks.len() as u64, expected_chunk_count(size as u64, CHUNK));
        assert_eq!(m.sha256, util::sha256_hex(&bytes));
        if let Some(last) = m.chunks.last() {
            assert_eq!(last.length, if size % 1000 == 0 { 1000 } else { (size % 1000) as u64 });
        }
        let out = d.path().join(format!("out{size}"));
        reconstruct_file(&m, a.clone(), &out, None, false, NO_RETRY, None, None).await.unwrap();
        assert_eq!(std::fs::read(&out).unwrap(), bytes);
    }
}

#[tokio::test]
async fn zero_byte_file_has_valid_empty_manifest() {
    let d = tempfile::tempdir().unwrap();
    let a = adapter(d.path());
    let m = split_file(&write(d.path(), "e", b""), a.clone(), opts()).await.unwrap();
    assert!(m.chunks.is_empty());
    m.validate().unwrap();
    let out = d.path().join("o");
    reconstruct_file(&m, a, &out, None, false, NO_RETRY, None, None).await.unwrap();
    assert_eq!(std::fs::read(out).unwrap(), b"");
}

#[tokio::test]
async fn pieces_are_separate_objects_and_delete_removes_them() {
    let d = tempfile::tempdir().unwrap();
    let a = adapter(d.path());
    let m = split_file(&write(d.path(), "f", &data(3001, 1)), a.clone(), opts()).await.unwrap();
    assert_eq!(stored_files(&d.path().join("storage")).len(), 4);
    let refs: Vec<String> = m.chunks.iter().map(|c| c.storage_ref.clone()).collect();
    delete_refs(a.as_ref(), &refs).await;
    assert!(stored_files(&d.path().join("storage")).is_empty());
}

#[tokio::test]
async fn reconstruct_refuses_to_overwrite_and_cleans_staging() {
    let d = tempfile::tempdir().unwrap();
    let a = adapter(d.path());
    let m = split_file(&write(d.path(), "f", &data(2500, 2)), a.clone(), opts()).await.unwrap();
    let dest = write(d.path(), "exists.bin", b"keep me");
    assert!(reconstruct_file(&m, a.clone(), &dest, None, false, NO_RETRY, None, None).await.is_err());
    assert_eq!(std::fs::read(&dest).unwrap(), b"keep me");
    let staging = d.path().join("staging");
    reconstruct_file(&m, a, &dest, Some(&staging), true, NO_RETRY, None, None).await.unwrap();
    assert_eq!(std::fs::metadata(&dest).unwrap().len(), 2500);
    assert_eq!(std::fs::read_dir(&staging).unwrap().count(), 0);
}

async fn stored(d: &std::path::Path) -> (Arc<LocalStorage>, Manifest, Vec<u8>) {
    let a = adapter(d);
    let bytes = data(4123, 9);
    let m = split_file(&write(d, "src.bin", &bytes), a.clone(), opts()).await.unwrap();
    (a, m, bytes)
}

fn no_output(d: &std::path::Path, dest: &std::path::Path) {
    assert!(!dest.exists());
    assert!(std::fs::read_dir(d).unwrap().flatten().all(|e| !e.file_name().to_string_lossy().starts_with(".shard-")));
}

#[tokio::test]
async fn missing_corrupt_truncated_swapped_pieces_are_caught() {
    let d = tempfile::tempdir().unwrap();
    let (a, m, _) = stored(d.path()).await;
    let dest = d.path().join("out.bin");
    // missing
    let mut gone = m.clone();
    let p = a.path(&m.chunks[2].storage_ref).unwrap();
    let saved = std::fs::read(&p).unwrap();
    std::fs::remove_file(&p).unwrap();
    assert!(matches!(reconstruct_file(&gone, a.clone(), &dest, Some(d.path()), false, NO_RETRY, None, None).await, Err(Error::ChunkMissing(_))));
    no_output(d.path(), &dest);
    std::fs::write(&p, &saved).unwrap();
    // one bit flipped
    let p1 = a.path(&m.chunks[1].storage_ref).unwrap();
    let mut raw = std::fs::read(&p1).unwrap();
    raw[500] ^= 1;
    std::fs::write(&p1, &raw).unwrap();
    let e = reconstruct_file(&m, a.clone(), &dest, Some(d.path()), false, NO_RETRY, None, None).await.unwrap_err();
    assert!(matches!(e, Error::ChunkCorrupt(ref s) if s.contains("SHA-256")), "{e}");
    no_output(d.path(), &dest);
    raw[500] ^= 1;
    std::fs::write(&p1, &raw).unwrap();
    // truncated
    let p0 = a.path(&m.chunks[0].storage_ref).unwrap();
    let raw0 = std::fs::read(&p0).unwrap();
    std::fs::write(&p0, &raw0[..raw0.len() - 1]).unwrap();
    let e = reconstruct_file(&m, a.clone(), &dest, None, false, NO_RETRY, None, None).await.unwrap_err();
    assert!(matches!(e, Error::ChunkCorrupt(ref s) if s.contains("bytes")), "{e}");
    std::fs::write(&p0, &raw0).unwrap();
    // swapped storage refs
    let (r0, r1) = (gone.chunks[0].storage_ref.clone(), gone.chunks[1].storage_ref.clone());
    gone.chunks[0].storage_ref = r1;
    gone.chunks[1].storage_ref = r0;
    assert!(matches!(reconstruct_file(&gone, a.clone(), &dest, None, false, NO_RETRY, None, None).await, Err(Error::ChunkCorrupt(_))));
    // reordered entries
    let mut re = m.clone();
    re.chunks.swap(0, 1);
    assert!(matches!(reconstruct_file(&re, a.clone(), &dest, None, false, NO_RETRY, None, None).await, Err(Error::Manifest(_))));
    // whole-file hash
    let mut h = m.clone();
    h.sha256 = "0".repeat(64);
    let e = reconstruct_file(&h, a, &dest, Some(d.path()), false, NO_RETRY, None, None).await.unwrap_err();
    assert!(matches!(e, Error::Integrity(ref s) if s.contains("SHA-256")));
    no_output(d.path(), &dest);
}

fn faulty(d: &std::path::Path, plan: FaultPlan) -> Arc<LocalStorage> {
    Arc::new(LocalStorage::new(&d.join("storage"), CAP).unwrap().with_faults(plan))
}

#[tokio::test]
async fn injected_failures() {
    let d = tempfile::tempdir().unwrap();
    // corruption on read and a failed read during restore
    let a = faulty(d.path(), FaultPlan::default());
    let src = write(d.path(), "f", &data(3000, 3));
    let m = split_file(&src, a.clone(), SplitOpts { chunk_size: CHUNK, skip_verify: true, ..Default::default() }).await.unwrap();
    a.faults.lock().unwrap().corrupt_get_calls = [2].into();
    assert!(matches!(reconstruct_file(&m, a.clone(), &d.path().join("o1"), None, false, NO_RETRY, None, None).await, Err(Error::ChunkCorrupt(_))));
    a.get_calls.store(0, std::sync::atomic::Ordering::SeqCst);
    *a.faults.lock().unwrap() = FaultPlan { fail_get_calls: [3].into(), ..Default::default() };
    let dest = d.path().join("o2");
    assert!(matches!(reconstruct_file(&m, a.clone(), &dest, Some(d.path()), false, NO_RETRY, None, None).await, Err(Error::Transient(_))));
    no_output(d.path(), &dest);

    // a failed put mid-split leaves no orphans
    let d2 = tempfile::tempdir().unwrap();
    let a = faulty(d2.path(), FaultPlan { fail_put_calls: [3].into(), ..Default::default() });
    let src = write(d2.path(), "f", &data(5000, 4));
    let e = split_file(&src, a, opts()).await.unwrap_err();
    assert!(matches!(e, Error::Transient(ref s) if s.contains("call 3")));
    assert!(stored_files(&d2.path().join("storage")).is_empty());

    // read-back corruption during the split is caught and cleaned
    let d3 = tempfile::tempdir().unwrap();
    let a = faulty(d3.path(), FaultPlan { corrupt_get_calls: [2].into(), ..Default::default() });
    let src = write(d3.path(), "f", &data(4000, 5));
    let e = split_file(&src, a, opts()).await.unwrap_err();
    assert!(matches!(e, Error::ChunkCorrupt(ref s) if s.contains("read-back")), "{e}");
    assert!(stored_files(&d3.path().join("storage")).is_empty());
}

#[tokio::test]
async fn transient_puts_are_retried_and_lost_acks_become_orphans_reconcile_removes() {
    let d = tempfile::tempdir().unwrap();
    let a: Arc<LocalStorage> = faulty(d.path(), FaultPlan { fail_put_calls: [2].into(), lost_ack_put_calls: [4].into(), ..Default::default() });
    let store = ManifestStore::open(&d.path().join("m")).unwrap();
    let engine = FileEngine::new(a.clone(), store, CHUNK, &d.path().join("st"), FAST, vec![], None, false).unwrap();
    let src = write(d.path(), "f", &data(3500, 6));
    let (fid, m) = engine.store_file(&src, None).await.unwrap();
    assert_eq!(m.chunks.len(), 4);
    assert_eq!(stored_files(&d.path().join("storage")).len(), 5, "the lost-ack write left a duplicate");
    let r = engine.reconcile(false, &Default::default()).await.unwrap();
    assert_eq!(r.orphans_removed, 1);
    let out = d.path().join("o");
    engine.restore_file(&fid, &out, false, None).await.unwrap();
    assert_eq!(std::fs::read(out).unwrap(), std::fs::read(src).unwrap());
}

fn enc_engine(d: &std::path::Path) -> FileEngine {
    let a: DynStorage = adapter(d);
    FileEngine::new(a, ManifestStore::open(&d.join("m")).unwrap(), CHUNK, &d.join("st"), FAST, vec![], Some(Arc::new(Keyring::open(&d.join("keys")).unwrap())), true).unwrap()
}

#[tokio::test]
async fn encrypted_pieces_are_not_plaintext_and_roundtrip() {
    let d = tempfile::tempdir().unwrap();
    let e = enc_engine(d.path());
    let mut marker = b"SECRET-MARKER-".repeat(100);
    marker.extend_from_slice(b"tail");
    let src = write(d.path(), "s.bin", &marker);
    let (fid, m) = e.store_file(&src, None).await.unwrap();
    assert!(m.encrypted() && m.key_ref.as_deref() == Some(&*e.keyring().unwrap().primary().key_ref()) && m.file_uid == fid);
    let files = stored_files(&d.path().join("storage"));
    for p in &files {
        assert!(!std::fs::read(p).unwrap().windows(6).any(|w| w == b"SECRET"));
    }
    let mut sizes: Vec<u64> = files.iter().map(|p| std::fs::metadata(p).unwrap().len()).collect();
    let mut want: Vec<u64> = m.chunks.iter().map(|c| c.length + OVERHEAD as u64).collect();
    sizes.sort();
    want.sort();
    assert_eq!(sizes, want);
    for size in [0usize, 1, 999, 1000, 1001, 3000] {
        let b = data(size, 40 + size as u64);
        let (fid, _) = e.store_file(&write(d.path(), &format!("b{size}"), &b), None).await.unwrap();
        let out = d.path().join(format!("o{size}"));
        e.restore_file(&fid, &out, false, None).await.unwrap();
        assert_eq!(std::fs::read(out).unwrap(), b);
    }
    let out = d.path().join("o");
    e.restore_file(&fid, &out, false, None).await.unwrap();
    assert_eq!(std::fs::read(out).unwrap(), marker);
}

#[tokio::test]
async fn tampering_is_detected() {
    let d = tempfile::tempdir().unwrap();
    let e = enc_engine(d.path());
    let local = LocalStorage::new(&d.path().join("storage"), CAP).unwrap();
    let (fid, m) = e.store_file(&write(d.path(), "a", &data(2500, 7)), None).await.unwrap();
    let p = local.path(&m.chunks[1].storage_ref).unwrap();
    let mut raw = std::fs::read(&p).unwrap();
    raw[40] ^= 1;
    std::fs::write(&p, &raw).unwrap();
    let err = e.restore_file(&fid, &d.path().join("o"), false, None).await.unwrap_err();
    assert!(matches!(err, Error::ChunkCorrupt(ref s) if s.contains("authentication")));
    assert_eq!(e.check_file(&fid).await.unwrap().corrupt, vec![1]);

    // swapped pieces
    let (fid2, mut m2) = e.store_file(&write(d.path(), "b", &data(2000, 8)), None).await.unwrap();
    let (r0, r1) = (m2.chunks[0].storage_ref.clone(), m2.chunks[1].storage_ref.clone());
    m2.chunks[0].storage_ref = r1;
    m2.chunks[1].storage_ref = r0;
    e.store.save(&fid2, &m2).unwrap();
    assert_eq!(e.check_file(&fid2).await.unwrap().corrupt, vec![0, 1]);

    // a piece moved between files
    let (_, ma) = e.store_file(&write(d.path(), "c", &data(1000, 9)), None).await.unwrap();
    let (b, mut mb) = e.store_file(&write(d.path(), "dd", &data(1000, 10)), None).await.unwrap();
    mb.chunks[0].storage_ref = ma.chunks[0].storage_ref.clone();
    mb.chunks[0].sha256 = ma.chunks[0].sha256.clone();
    e.store.save(&b, &mb).unwrap();
    assert_eq!(e.check_file(&b).await.unwrap().corrupt, vec![0]);

    // a wrapped key from another master key
    let (fid3, mut m3) = e.store_file(&write(d.path(), "e", &data(500, 11)), None).await.unwrap();
    m3.wrapped_key = Some(FileCipher::create(&MasterKey::generate(), &fid3).1);
    e.store.save(&fid3, &m3).unwrap();
    let err = e.restore_file(&fid3, &d.path().join("o3"), false, None).await.unwrap_err();
    assert!(matches!(err, Error::Manifest(ref s) if s.contains("unwrapped")));
}

#[tokio::test]
async fn missing_key_explains_and_recovery_key_restores_access() {
    let d = tempfile::tempdir().unwrap();
    let e = enc_engine(d.path());
    let b = data(1500, 12);
    let (fid, _) = e.store_file(&write(d.path(), "a", &b), None).await.unwrap();
    let other = |kr: Keyring| {
        let a: DynStorage = adapter(d.path());
        FileEngine::new(a, ManifestStore::open(&d.path().join("m")).unwrap(), CHUNK, &d.path().join("st2"), FAST, vec![], Some(Arc::new(kr)), true).unwrap()
    };
    let stranger = other(Keyring::open(&d.path().join("other-keys")).unwrap());
    let err = stranger.restore_file(&fid, &d.path().join("x"), false, None).await.unwrap_err();
    assert!(matches!(err, Error::MissingKey(ref s) if s.contains("recovery key")));
    let rk = e.keyring().unwrap().primary().recovery_key();
    let kr = Keyring::open(&d.path().join("new-pc-keys")).unwrap();
    kr.add(MasterKey::from_recovery_key(&rk.to_uppercase().replace('-', " ")).unwrap()).unwrap();
    let out = d.path().join("y");
    other(kr).restore_file(&fid, &out, false, None).await.unwrap();
    assert_eq!(std::fs::read(out).unwrap(), b);
    for bad in ["", "abc", &"g".repeat(64), &"0".repeat(63)] {
        assert!(MasterKey::from_recovery_key(bad).is_err());
    }
    assert!(!format!("{:?}", e.keyring().unwrap().primary()).contains(&hex::encode(e.keyring().unwrap().primary().raw())));
}

#[tokio::test]
async fn unencrypted_files_stay_readable_and_overhead_counts_against_cap() {
    let d = tempfile::tempdir().unwrap();
    let a: DynStorage = adapter(d.path());
    let plain = FileEngine::new(a.clone(), ManifestStore::open(&d.path().join("m")).unwrap(), CHUNK, &d.path().join("st"), FAST, vec![], None, true).unwrap();
    let b = data(1234, 13);
    let (fid, m) = plain.store_file(&write(d.path(), "a", &b), None).await.unwrap();
    assert!(!m.encrypted());
    let enc = enc_engine(d.path());
    let out = d.path().join("o");
    enc.restore_file(&fid, &out, false, None).await.unwrap();
    assert_eq!(std::fs::read(out).unwrap(), b);

    let tight: DynStorage = Arc::new(LocalStorage::new(&d.path().join("t"), 1010).unwrap());
    let e = FileEngine::new(tight, ManifestStore::open(&d.path().join("m2")).unwrap(), CHUNK, &d.path().join("st"), FAST, vec![], Some(Arc::new(Keyring::open(&d.path().join("k2")).unwrap())), true).unwrap();
    let err = e.store_file(&write(d.path(), "z", &data(10, 1)), None).await.unwrap_err();
    assert!(matches!(err, Error::TooLarge(ref s) if s.contains("encryption")));

    let (_, mut m) = enc.store_file(&write(d.path(), "w", &data(10, 2)), None).await.unwrap();
    m.wrapped_key = None;
    assert!(m.validate().is_err());
    m.wrapped_key = Some("x".into());
    assert_eq!(Manifest::from_json(&m.to_json()).unwrap().wrapped_key.as_deref(), Some("x"));
}

#[tokio::test]
async fn manifest_store_rejects_bad_ids_and_cleans_temp_files() {
    let d = tempfile::tempdir().unwrap();
    let s = ManifestStore::open(&d.path().join("m")).unwrap();
    for bad in ["../x", "ABC", "0".repeat(31).as_str(), ""] {
        assert!(s.path(bad).is_err());
    }
    std::fs::create_dir_all(d.path().join("m")).unwrap();
    std::fs::write(d.path().join("m").join(format!("{}.json.tmp", util::new_id())), b"half").unwrap();
    assert_eq!(s.remove_stale_temp_files(), 1);
    assert!(matches!(Manifest::from_json("{not json"), Err(Error::Manifest(_))));
    assert!(matches!(Manifest::from_json(r#"{"original_filename":"a","size_bytes":5,"sha256":"x","chunk_size":1,"provider":"local"}"#), Err(Error::Manifest(_))));
}
