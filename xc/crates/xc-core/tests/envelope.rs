//! PQ7.1: the age envelope as a library, the way xxbackup will write and read its parts.

use age::secrecy::{ExposeSecret, SecretString};
use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::process::Command;
use xc_core::ErrorKind;
use xc_core::envelope::{
    Header, Seal, Unsealer, generate_identity, parse_identities, passphrase_identity,
};

/// Three chunks and a bit, no two of them alike.
fn plain() -> Vec<u8> {
    (0..200_000u32)
        .map(|i| (i % 251) as u8 ^ (i >> 16) as u8)
        .collect()
}

fn sealed(seal: &Seal, plain: &[u8]) -> Vec<u8> {
    let mut output = seal.wrap(Vec::new()).unwrap();
    output.write_all(plain).unwrap();
    output.finish().unwrap()
}

fn key(classic: bool) -> (SecretString, Unsealer, Seal) {
    let (secret, recipient) = generate_identity(classic);
    let keys = Unsealer::new(parse_identities(secret.expose_secret().as_bytes()).unwrap());
    (secret, keys, Seal::Recipients(vec![recipient]))
}

#[test]
fn parts_read_back_from_the_start_and_at_any_offset() {
    let plain = plain();
    let passphrase = SecretString::from("a phrase for a test".to_owned());
    let (_, classic, to_classic) = key(true);
    let (_, hybrid, to_hybrid) = key(false);
    let phrase = Unsealer::new(vec![passphrase_identity(passphrase.clone())]);
    for (keys, seal, post_quantum) in [
        (classic, to_classic, false),
        (hybrid, to_hybrid, true),
        (phrase, Seal::Passphrase(passphrase, Some(10)), true),
    ] {
        let file = sealed(&seal, &plain);
        let header = Header::read(&file[..]).unwrap().unwrap();
        assert_eq!(header.post_quantum(), post_quantum);

        let mut read = Vec::new();
        keys.stream(&file[..])
            .unwrap()
            .read_to_end(&mut read)
            .unwrap();
        assert!(read == plain);

        // One set of keys serves several threads.
        std::thread::scope(|scope| {
            for at in [0, 65_530, 131_072, 199_990] {
                let (keys, file, plain) = (&keys, file.clone(), &plain);
                scope.spawn(move || {
                    let mut part = keys.seekable(Cursor::new(file)).unwrap();
                    assert_eq!(part.size(), plain.len() as u64);
                    part.seek(SeekFrom::Start(at as u64)).unwrap();
                    let mut read = [0; 10];
                    part.read_exact(&mut read).unwrap();
                    assert_eq!(read, plain[at..at + 10]);
                });
            }
        });
    }
}

#[test]
fn a_damaged_part_and_another_key_are_refused() {
    let plain = plain();
    let (_, keys, seal) = key(false);
    let (_, other, _) = key(false);
    let file = sealed(&seal, &plain);

    let refused = |result: xc_core::Result<()>| result.unwrap_err().kind().clone();
    assert_eq!(
        refused(other.stream(&file[..]).map(drop)),
        ErrorKind::WrongPassword
    );
    assert_eq!(
        refused(other.seekable(Cursor::new(file.clone())).map(drop)),
        ErrorKind::WrongPassword
    );

    // Cut at the end of a chunk, so that every chunk that is left is whole.
    let last = 200_000 % 65_536 + 16;
    let short = &file[..file.len() - last];
    assert!(keys.seekable(Cursor::new(short.to_vec())).is_err());
    let mut stream = keys.stream(short).unwrap();
    assert!(std::io::copy(&mut stream, &mut std::io::sink()).is_err());

    // A changed chunk is refused, and the others can still be read.
    let mut changed = file.clone();
    let at = changed.len() - last - 100;
    changed[at] ^= 1;
    let mut part = keys.seekable(Cursor::new(changed)).unwrap();
    let mut read = [0; 100];
    part.read_exact(&mut read).unwrap();
    assert_eq!(read, plain[..100]);
    part.seek(SeekFrom::Start(140_000)).unwrap();
    assert!(part.read_exact(&mut read).is_err());
}

/// The promise to someone who has to restore without xc or xxbackup. Go age 1.3 was the first
/// with post-quantum keys.
#[test]
fn stock_age_opens_a_post_quantum_part() {
    let works = |output: std::io::Result<std::process::Output>| {
        output.is_ok_and(|output| output.status.success())
    };
    let dir = tempfile::tempdir().unwrap();
    let probe = dir.path().join("probe.key");
    if !works(
        Command::new("age-keygen")
            .arg("-pq")
            .arg("-o")
            .arg(&probe)
            .output(),
    ) {
        eprintln!("skipped: no age-keygen with post-quantum keys");
        return;
    }
    let plain = plain();
    let (secret, _, seal) = key(false);
    let identity = dir.path().join("repository.key");
    std::fs::write(&identity, format!("{}\n", secret.expose_secret())).unwrap();
    let part = dir.path().join("part.age");
    std::fs::write(&part, sealed(&seal, &plain)).unwrap();
    let output = Command::new("age")
        .arg("-d")
        .arg("-i")
        .arg(&identity)
        .arg(&part)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(output.stdout == plain);
}
