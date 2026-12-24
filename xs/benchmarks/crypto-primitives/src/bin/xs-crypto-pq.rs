//! Single-worker primitive timings for K40. This binary reads no persistent keys.

use std::hint::black_box;
use std::io;
use std::time::{Duration, Instant};

use aws_lc_rs::encoding::{AsBigEndian, AsRawBytes};
use aws_lc_rs::kem::{Ciphertext, DecapsulationKey, ML_KEM_768};
use aws_lc_rs::signature::{self, Ed25519KeyPair, KeyPair, PqdsaKeyPair, UnparsedPublicKey};
use rustls::crypto::{aws_lc_rs::kx_group, SupportedKxGroup};

const MESSAGE: [u8; 32] = [0x5a; 32];
const BATCH: usize = 128;
const X25519_PRIVATE_BYTES: usize = 32;

struct Sizes {
    public: usize,
    private: usize,
    result: usize,
}

fn print_rate(name: &str, operation: &str, count: u64, elapsed: Duration, sizes: &Sizes) {
    let seconds = elapsed.as_secs_f64();
    println!(
        "{name},{operation},{count},{seconds:.9},{:.6},{},{},{}",
        count as f64 / seconds,
        sizes.public,
        sizes.private,
        sizes.result
    );
}

fn time(name: &str, operation: &str, window: Duration, sizes: &Sizes, mut call: impl FnMut()) {
    call();
    let start = Instant::now();
    let mut count = 0;
    while start.elapsed() < window {
        call();
        count += 1;
    }
    print_rate(name, operation, count, start.elapsed(), sizes);
}

fn tls_exchange(name: &str, group: &dyn SupportedKxGroup, private: usize, window: Duration) {
    let client = group.start().unwrap();
    let public = client.pub_key().to_vec();
    let response = group.start_and_complete(&public).unwrap();
    let sizes = Sizes {
        public: public.len(),
        private,
        result: response.pub_key.len(),
    };
    let client_secret = client.complete(&response.pub_key).unwrap();
    assert!(
        client_secret.secret_bytes() == response.secret.secret_bytes(),
        "{name} secret mismatch"
    );

    time(name, "keygen", window, &sizes, || {
        black_box(group.start().unwrap());
    });
    time(name, "encap", window, &sizes, || {
        black_box(group.start_and_complete(&public).unwrap());
    });

    // Rustls consumes the client exchange on completion. Stage each matching pair
    // outside the clock so the receiver rate excludes both key generation and encapsulation.
    let mut elapsed = Duration::ZERO;
    let mut count = 0;
    while elapsed < window {
        let exchanges: Vec<_> = (0..BATCH)
            .map(|_| {
                let client = group.start().unwrap();
                let peer_public = group.start_and_complete(client.pub_key()).unwrap().pub_key;
                (client, peer_public)
            })
            .collect();
        let start = Instant::now();
        for (client, peer_public) in exchanges {
            black_box(client.complete(&peer_public).unwrap());
        }
        elapsed += start.elapsed();
        count += BATCH as u64;
    }
    print_rate(name, "decap", count, elapsed, &sizes);
}

fn mlkem(window: Duration) -> usize {
    let name = "ML-KEM-768";
    let secret = DecapsulationKey::generate(&ML_KEM_768).unwrap();
    let public = secret.encapsulation_key().unwrap();
    let (ciphertext, sender_secret) = public.encapsulate().unwrap();
    let sizes = Sizes {
        public: public.key_bytes().unwrap().as_ref().len(),
        private: secret.key_bytes().unwrap().as_ref().len(),
        result: ciphertext.as_ref().len(),
    };
    let decap = || {
        secret
            .decapsulate(Ciphertext::from(ciphertext.as_ref()))
            .unwrap()
    };
    assert!(
        decap().as_ref() == sender_secret.as_ref(),
        "{name} secret mismatch"
    );

    time(name, "keygen", window, &sizes, || {
        black_box(DecapsulationKey::generate(&ML_KEM_768).unwrap());
    });
    time(name, "encap", window, &sizes, || {
        black_box(public.encapsulate().unwrap());
    });
    time(name, "decap", window, &sizes, || {
        black_box(decap());
    });
    sizes.private
}

fn ed25519(window: Duration) {
    let name = "Ed25519";
    let key = Ed25519KeyPair::generate().unwrap();
    let public = key.public_key().as_ref();
    let verifier = UnparsedPublicKey::new(&signature::ED25519, public)
        .parse()
        .unwrap();
    let signature = key.sign(&MESSAGE);
    let sizes = Sizes {
        public: public.len(),
        private: key.seed().unwrap().as_be_bytes().unwrap().as_ref().len(),
        result: signature.as_ref().len(),
    };
    time(name, "sign", window, &sizes, || {
        black_box(key.sign(black_box(&MESSAGE)));
    });
    time(name, "verify", window, &sizes, || {
        verifier.verify_sig(&MESSAGE, signature.as_ref()).unwrap();
    });
}

fn mldsa(
    name: &str,
    signing: &'static signature::PqdsaSigningAlgorithm,
    verifying: &'static signature::PqdsaVerificationAlgorithm,
    window: Duration,
) {
    let key = PqdsaKeyPair::generate(signing).unwrap();
    let public = key.public_key().as_ref();
    let verifier = UnparsedPublicKey::new(verifying, public).parse().unwrap();
    let mut signature = vec![0u8; signing.signature_len()];
    let len = key.sign(&MESSAGE, &mut signature).unwrap();
    let sizes = Sizes {
        public: public.len(),
        private: key.private_key().as_raw_bytes().unwrap().as_ref().len(),
        result: len,
    };

    time(name, "sign", window, &sizes, || {
        key.sign(black_box(&MESSAGE), &mut signature).unwrap();
        black_box(&signature);
    });
    time(name, "verify", window, &sizes, || {
        verifier.verify_sig(&MESSAGE, &signature[..len]).unwrap();
    });
}

fn main() -> Result<(), io::Error> {
    let mut args = std::env::args().skip(1);
    let milliseconds = args
        .next()
        .as_deref()
        .unwrap_or("1000")
        .parse::<u64>()
        .ok()
        .filter(|&n| n > 0);
    let Some(milliseconds) = milliseconds.filter(|_| args.next().is_none()) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "usage: xs-crypto-pq [positive milliseconds per operation]",
        ));
    };
    let window = Duration::from_millis(milliseconds);
    println!(
        "algorithm,operation,count,seconds,ops_per_second,public_bytes,private_bytes,result_bytes"
    );
    let mlkem_private = mlkem(window);
    tls_exchange("X25519", kx_group::X25519, X25519_PRIVATE_BYTES, window);
    tls_exchange(
        "X25519MLKEM768",
        kx_group::X25519MLKEM768,
        X25519_PRIVATE_BYTES + mlkem_private,
        window,
    );
    ed25519(window);
    mldsa(
        "ML-DSA-44",
        &signature::ML_DSA_44_SIGNING,
        &signature::ML_DSA_44,
        window,
    );
    mldsa(
        "ML-DSA-65",
        &signature::ML_DSA_65_SIGNING,
        &signature::ML_DSA_65,
        window,
    );
    Ok(())
}
