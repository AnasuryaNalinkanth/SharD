//! Raw piece throughput: AES-256-GCM encrypt/decrypt and SHA-256 of 20 MB pieces.
use std::time::Instant;

use shard::crypto::{FileCipher, MasterKey};
use shard::util;

fn main() {
    let piece = 20 * 1024 * 1024 - 28;
    let n = 16;
    let mut data = vec![0u8; piece];
    util::fill_random(&mut data);
    let m = MasterKey::generate();
    let (c, _) = FileCipher::create(&m, &util::new_id());
    let total = (piece * n) as f64 / 1e9;

    let t = Instant::now();
    for i in 0..n {
        std::hint::black_box(util::sha256_hex(&data));
        let _ = i;
    }
    println!("sha256   {:.2} GB/s", total / t.elapsed().as_secs_f64());

    let t = Instant::now();
    let mut blobs = Vec::new();
    for i in 0..n {
        blobs.push(c.encrypt(i as u64, &data));
    }
    println!("encrypt  {:.2} GB/s", total / t.elapsed().as_secs_f64());

    let t = Instant::now();
    for (i, b) in blobs.iter().enumerate() {
        std::hint::black_box(c.decrypt(i as u64, b).unwrap());
    }
    println!("decrypt  {:.2} GB/s", total / t.elapsed().as_secs_f64());
}
