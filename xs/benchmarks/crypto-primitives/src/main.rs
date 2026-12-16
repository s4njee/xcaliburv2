//! In-memory primitive throughput for the crypto backlog (K37).

use std::ffi::c_void;
use std::hint::black_box;
use std::time::{Duration, Instant};

use aws_lc_rs::aead::{self, Aad, LessSafeKey, Nonce, UnboundKey};
use sha2::{Digest, Sha256};

const WINDOW: Duration = Duration::from_millis(250);
const BLAKE3_WORKERS: usize = 4;

#[repr(C)]
struct Xxh128 {
    low: u64,
    high: u64,
}

unsafe extern "C" {
    fn XXH3_64bits(input: *const c_void, length: usize) -> u64;
    fn XXH3_128bits(input: *const c_void, length: usize) -> Xxh128;
}

fn report(name: &str, bytes: usize, workers: usize, mut operation: impl FnMut(u64)) {
    let mut sequence = 0u64;
    operation(sequence);
    let mut rates = [0u64; 5];
    for rate in &mut rates {
        let start = Instant::now();
        let first = sequence;
        while start.elapsed() < WINDOW {
            sequence += 1;
            operation(sequence);
        }
        *rate = ((sequence - first) as f64 * bytes as f64 / start.elapsed().as_secs_f64()) as u64;
    }
    rates.sort_unstable();
    println!(
        "{name},{bytes},{workers},{},{},{}",
        rates[rates.len() / 2],
        rates[0],
        rates[rates.len() - 1]
    );
}

fn aead_report(name: &str, algorithm: &'static aead::Algorithm, data: &[u8]) {
    let mut bytes = data.to_vec();
    let mut secret = vec![0; algorithm.key_len()];
    aws_lc_rs::rand::fill(&mut secret).unwrap();
    let key = LessSafeKey::new(UnboundKey::new(algorithm, &secret).unwrap());
    report(name, bytes.len(), 1, |sequence| {
        let mut nonce = [0u8; 12];
        nonce[..8].copy_from_slice(&sequence.to_le_bytes());
        let tag = key
            .seal_in_place_separate_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::empty(),
                &mut bytes,
            )
            .unwrap();
        let _ = black_box(tag);
    });
}

fn main() {
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(BLAKE3_WORKERS)
        .build()
        .unwrap();
    println!("algorithm,buffer_bytes,workers,median_bytes_per_second,min_bytes_per_second,max_bytes_per_second");
    for size in [256 << 10, 1 << 20] {
        let mut data = vec![0u8; size];
        aws_lc_rs::rand::fill(&mut data).unwrap();
        report("xxh3-64", size, 1, |_| {
            let bytes = black_box(data.as_slice());
            // SAFETY: the pointer and length describe a live slice for the call.
            black_box(unsafe { XXH3_64bits(bytes.as_ptr().cast(), bytes.len()) });
        });
        report("xxh3-128", size, 1, |_| {
            let bytes = black_box(data.as_slice());
            // SAFETY: the pointer and length describe a live slice for the call.
            black_box(unsafe { XXH3_128bits(bytes.as_ptr().cast(), bytes.len()) });
        });
        report("blake3", size, 1, |_| {
            black_box(blake3::hash(black_box(&data)));
        });
        pool.install(|| {
            report("blake3", size, BLAKE3_WORKERS, |_| {
                black_box(
                    blake3::Hasher::new()
                        .update_rayon(black_box(&data))
                        .finalize(),
                );
            });
        });
        report("sha256", size, 1, |_| {
            black_box(Sha256::digest(black_box(&data)));
        });
        aead_report("aes128-gcm", &aead::AES_128_GCM, &data);
        aead_report("aes256-gcm", &aead::AES_256_GCM, &data);
        aead_report("chacha20-poly1305", &aead::CHACHA20_POLY1305, &data);
    }
}
