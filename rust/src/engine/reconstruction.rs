//! Rebuild a file from its manifest, verifying every piece and the result.
//! Pieces are fetched several at once and written at their offsets; the
//! destination only appears once the full size and SHA-256 match.

use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use bytes::Bytes;
use sha2::{Digest, Sha256};
use tokio::task::JoinSet;

use super::{cipher_for, cpu, read_chunk, DynSource, RetryPolicy, STAGING_PREFIX, STAGING_SUFFIX};
use crate::crypto::{FileCipher, Keyring};
use crate::error::{Error, Result};
use crate::manifest::{ChunkEntry, Manifest};
use crate::storage::{workers_for, DynStorage};
use crate::util;

pub type OnProgress<'a> = &'a (dyn Fn(u64, u64) -> Result<()> + Send + Sync);

#[allow(clippy::too_many_arguments)]
pub async fn reconstruct_file(
    manifest: &Manifest,
    adapter: DynStorage,
    dest: &Path,
    staging: Option<&Path>,
    overwrite: bool,
    retry: RetryPolicy,
    keyring: Option<Arc<Keyring>>,
    peer: Option<DynSource>,
) -> Result<PathBuf> {
    manifest.validate()?;
    cipher_for(manifest, keyring.as_deref())?; // fail before any work if the key is missing
    if dest.exists() && !overwrite {
        return Err(Error::Invalid(format!("{} already exists", dest.display())));
    }
    let staging = staging.map(|p| p.to_path_buf()).unwrap_or_else(|| dest.parent().unwrap_or(Path::new(".")).to_path_buf());
    fs::create_dir_all(&staging)?;
    let tmp = staging.join(format!("{STAGING_PREFIX}{}{STAGING_SUFFIX}", &util::new_id()[..12]));
    let res = restore_resumable(manifest, adapter, &tmp, retry, keyring, None, peer).await;
    match res {
        Ok(_) => {
            move_into_place(&tmp, dest)?;
            Ok(dest.to_path_buf())
        }
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// Move a finished file to `dest` (copy if it is on another drive).
pub fn move_into_place(src: &Path, dest: &Path) -> Result<()> {
    if util::replace(src, dest).is_err() {
        fs::copy(src, dest)?;
        let _ = fs::remove_file(src);
    }
    Ok(())
}

/// Fetch, decrypt and verify `chunks`, several at once when the adapter
/// allows it, handing each to `write` as it arrives (any order). At most
/// about 2 x workers pieces are held in memory. `peer` is asked first for
/// each piece; it can speed a download up but never break it.
pub async fn fetch_pieces(
    adapter: DynStorage,
    chunks: Vec<ChunkEntry>,
    cipher: Option<Arc<FileCipher>>,
    retry: RetryPolicy,
    peer: Option<DynSource>,
    mut write: impl FnMut(&ChunkEntry, Bytes) -> Result<()>,
) -> Result<()> {
    if chunks.is_empty() {
        return Ok(());
    }
    if chunks.len() > 1 {
        let refs: Vec<String> = chunks.iter().map(|c| c.storage_ref.clone()).collect();
        adapter.prefetch(&refs).await;
    }
    let workers = workers_for(adapter.as_ref());
    let fetch = move |c: ChunkEntry, adapter: DynStorage, cipher: Option<Arc<FileCipher>>, peer: Option<DynSource>| async move {
        if let Some(p) = &peer {
            if let Some(data) = p.fetch(&c).await {
                return Ok((c, data));
            }
        }
        let _slot = match adapter.parallel() {
            Some(p) => Some(p.slot().await),
            None => None,
        };
        let data = read_chunk(adapter.as_ref(), &c, cipher, retry).await?;
        Ok::<_, Error>((c, data))
    };
    if workers <= 1 {
        for c in chunks {
            let (c, data) = fetch(c, adapter.clone(), cipher.clone(), peer.clone()).await?;
            write(&c, data)?;
        }
        return Ok(());
    }
    let window = 2 * workers;
    let mut todo = chunks.into_iter();
    let mut running = JoinSet::new();
    for c in todo.by_ref().take(window) {
        running.spawn(fetch(c, adapter.clone(), cipher.clone(), peer.clone()));
    }
    while let Some(done) = running.join_next().await {
        let (c, data) = match done {
            Ok(Ok(x)) => x,
            Ok(Err(e)) => {
                running.abort_all();
                return Err(e);
            }
            Err(e) => {
                running.abort_all();
                return Err(Error::Storage(format!("download task failed: {e}")));
            }
        };
        if let Err(e) = write(&c, data) {
            running.abort_all();
            return Err(e);
        }
        if let Some(next) = todo.next() {
            running.spawn(fetch(next, adapter.clone(), cipher.clone(), peer.clone()));
        }
    }
    Ok(())
}

/// Rebuild `manifest` into `part`, continuing a partial earlier attempt:
/// pieces already in `part` are re-checked and kept, only missing or bad
/// ones are fetched. `on_progress(done_chunks, done_bytes)` runs after every
/// piece and may return an error to cancel.
pub async fn restore_resumable(
    manifest: &Manifest,
    adapter: DynStorage,
    part: &Path,
    retry: RetryPolicy,
    keyring: Option<Arc<Keyring>>,
    on_progress: Option<OnProgress<'_>>,
    peer: Option<DynSource>,
) -> Result<PathBuf> {
    manifest.validate()?;
    let cipher = cipher_for(manifest, keyring.as_deref())?;
    if let Some(p) = part.parent() {
        fs::create_dir_all(p)?;
    }
    let mut out = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(part)?;
    let have = out.metadata()?.len();
    let mut missing = Vec::new();
    let (mut done_chunks, mut done_bytes) = (0u64, 0u64);
    {
        let mut buf = vec![0u8; manifest.chunk_size.min(64 * 1024 * 1024) as usize];
        for c in &manifest.chunks {
            if c.offset + c.length <= have {
                let slice = &mut buf[..c.length as usize];
                let ok = util::blocking(|| -> std::io::Result<bool> {
                    out.seek(SeekFrom::Start(c.offset))?;
                    out.read_exact(slice)?;
                    Ok(util::sha256_hex(slice) == c.sha256)
                })?;
                if ok {
                    done_chunks += 1;
                    done_bytes += c.length;
                    continue;
                }
            }
            missing.push(c.clone());
        }
    }
    out.set_len(manifest.size_bytes)?;
    if let Some(cb) = on_progress {
        cb(done_chunks, done_bytes)?;
    }
    fetch_pieces(adapter, missing, cipher, retry, peer, |c, data| {
        util::blocking(|| -> std::io::Result<()> {
            out.seek(SeekFrom::Start(c.offset))?;
            out.write_all(&data)
        })?;
        done_chunks += 1;
        done_bytes += data.len() as u64;
        if let Some(cb) = on_progress {
            cb(done_chunks, done_bytes)?;
        }
        Ok(())
    })
    .await?;
    out.flush()?;
    out.sync_all()?;
    drop(out);

    let path = part.to_path_buf();
    let (written, digest) = cpu(move || -> std::io::Result<(u64, String)> {
        let mut f = fs::File::open(&path)?;
        let mut h = Sha256::new();
        let mut buf = vec![0u8; 4 * 1024 * 1024];
        let mut n = 0u64;
        loop {
            let got = f.read(&mut buf)?;
            if got == 0 {
                break;
            }
            h.update(&buf[..got]);
            n += got as u64;
        }
        Ok((n, hex::encode(h.finalize())))
    })
    .await?;
    if written != manifest.size_bytes {
        return Err(Error::Integrity(format!("Restored {written} bytes, expected {}", manifest.size_bytes)));
    }
    if digest != manifest.sha256 {
        let _ = fs::remove_file(part); // don't resume from a bad copy
        return Err(Error::Integrity("Restored file SHA-256 does not match manifest".into()));
    }
    Ok(part.to_path_buf())
}
