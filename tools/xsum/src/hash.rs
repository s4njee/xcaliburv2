use std::fmt;
use std::io::{self, Read};

use aws_lc_rs::digest;
use shake::{ExtendableOutput, Shake256, Update, XofReader};
use xxhash_rust::xxh3::Xxh3;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum Algorithm {
    #[default]
    Blake3,
    Xxh3,
    #[value(name = "sha256", alias = "sha-256")]
    Sha256,
    #[value(name = "sha512", alias = "sha-512")]
    Sha512,
    #[value(name = "sha3-512")]
    Sha3_512,
    #[value(name = "shake256-512")]
    Shake256_512,
}

impl Algorithm {
    pub fn name(self) -> &'static str {
        match self {
            Self::Blake3 => "blake3",
            Self::Xxh3 => "xxh3",
            Self::Sha256 => "sha256",
            Self::Sha512 => "sha512",
            Self::Sha3_512 => "sha3-512",
            Self::Shake256_512 => "shake256-512",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        use clap::ValueEnum;
        Self::value_variants()
            .iter()
            .copied()
            .find(|a| a.name() == name)
    }

    pub fn digest_len(self) -> usize {
        match self {
            Self::Xxh3 => 16,
            Self::Blake3 | Self::Sha256 => 32,
            Self::Sha512 | Self::Sha3_512 | Self::Shake256_512 => 64,
        }
    }
}

enum State {
    Blake3(Box<blake3::Hasher>),
    Xxh3(Box<Xxh3>),
    Sha(digest::Context),
    Shake(Box<Shake256>),
}

#[derive(Clone, Eq, PartialEq)]
pub struct Sum(Box<[u8]>);

impl Sum {
    pub fn from_bytes(algorithm: Algorithm, bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() == algorithm.digest_len() {
            Ok(Self(bytes.into()))
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "incorrect digest length",
            ))
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Display for Sum {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.as_bytes() {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

pub fn reader(algorithm: Algorithm, mut file: impl Read, buffer: &mut Vec<u8>) -> io::Result<Sum> {
    let mut state = match algorithm {
        Algorithm::Blake3 => State::Blake3(Box::default()),
        Algorithm::Xxh3 => State::Xxh3(Box::default()),
        Algorithm::Sha256 => State::Sha(digest::Context::new(&digest::SHA256)),
        Algorithm::Sha512 => State::Sha(digest::Context::new(&digest::SHA512)),
        Algorithm::Sha3_512 => State::Sha(digest::Context::new(&digest::SHA3_512)),
        Algorithm::Shake256_512 => State::Shake(Box::default()),
    };
    if buffer.is_empty() {
        let size = if algorithm == Algorithm::Blake3 {
            1 << 20
        } else {
            128 << 10
        };
        buffer.resize(size, 0);
    }
    loop {
        let len = match file.read(buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        let bytes = &buffer[..len];
        match &mut state {
            State::Blake3(state) => {
                state.update_rayon(bytes);
            }
            State::Xxh3(state) => state.update(bytes),
            State::Sha(state) => state.update(bytes),
            State::Shake(state) => state.update(bytes),
        }
    }
    Ok(match state {
        State::Blake3(state) => Sum(state.finalize().as_bytes().as_slice().into()),
        State::Xxh3(state) => Sum(state.digest128().to_be_bytes().as_slice().into()),
        State::Sha(state) => Sum(state.finish().as_ref().into()),
        State::Shake(state) => {
            let mut bytes = [0; 64];
            state.finalize_xof().read(&mut bytes);
            Sum(bytes.as_slice().into())
        }
    })
}
