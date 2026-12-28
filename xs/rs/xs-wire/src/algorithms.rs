//! Algorithm identities and suite selection for the xs transfer protocol.
//!
//! The engine supplies the implementations. An absent extension bit keeps the legacy
//! algorithm and wire representation for that part of the transfer.

use crate::codec::{DecodeError, Decoder, Encoder};
use crate::consts::feature;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Checksum64 {
    Xxh3,
}

impl Checksum64 {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Xxh3 => "XXH3-64",
        }
    }
}

/// A file digest. XXH3-128 has two words, low and high, and leaves the others zero; BLAKE3 has
/// its 32 bytes in order, each word little-endian.
pub type Sum = [u64; 4];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileDigest {
    Xxh3_128,
    Blake3,
}

impl FileDigest {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Xxh3_128 => "XXH3-128",
            Self::Blake3 => "BLAKE3",
        }
    }

    pub const fn bytes(self) -> usize {
        match self {
            Self::Xxh3_128 => 16,
            Self::Blake3 => 32,
        }
    }

    /// The file digest carried in a directory entry or at the end of a delta.
    pub fn put(self, e: &mut Encoder, sum: Sum) {
        for word in &sum[..self.bytes() / 8] {
            e.raw(&word.to_le_bytes());
        }
    }

    pub fn get(self, d: &mut Decoder<'_>) -> Result<Sum, DecodeError> {
        let mut sum = Sum::default();
        for (word, bytes) in sum.iter_mut().zip(d.raw(self.bytes())?.as_chunks().0) {
            *word = u64::from_le_bytes(*bytes);
        }
        Ok(sum)
    }

    /// As `xxh128sum` (the high half first) and `b3sum` print it.
    pub fn hex(self, sum: Sum) -> String {
        match self {
            Self::Xxh3_128 => format!("{:016x}{:016x}", sum[1], sum[0]),
            Self::Blake3 => sum.iter().map(|word| format!("{:016x}", word.swap_bytes())).collect(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RollingChecksum {
    Rsync,
}

impl RollingChecksum {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Rsync => "rsync rolling checksum",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeltaChecksums {
    pub rolling: RollingChecksum,
    pub strong: Checksum64,
    pub digest: FileDigest,
    pub seeded: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChecksumSuite {
    pub frame: Checksum64,
    pub xattr: Checksum64,
    pub whole_file: FileDigest,
    pub resume_prefix: FileDigest,
    pub delta: DeltaChecksums,
}

impl ChecksumSuite {
    pub const LEGACY: Self = Self {
        frame: Checksum64::Xxh3,
        xattr: Checksum64::Xxh3,
        whole_file: FileDigest::Xxh3_128,
        resume_prefix: FileDigest::Xxh3_128,
        delta: DeltaChecksums {
            rolling: RollingChecksum::Rsync,
            strong: Checksum64::Xxh3,
            digest: FileDigest::Xxh3_128,
            seeded: false,
        },
    };

    pub const fn from_features(features: u64) -> Self {
        let required = feature::DELTA | feature::DELTA_SEED;
        let file = if features & feature::BLAKE3 != 0 { FileDigest::Blake3 } else { FileDigest::Xxh3_128 };
        Self {
            whole_file: file,
            resume_prefix: file,
            delta: DeltaChecksums { seeded: features & required == required, digest: file, ..Self::LEGACY.delta },
            ..Self::LEGACY
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Aead {
    Aes256Gcm,
    ChaCha20Poly1305,
}

impl Aead {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Aes256Gcm => "AES-256-GCM",
            Self::ChaCha20Poly1305 => "ChaCha20-Poly1305",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectKeySchedule {
    RawKey,
    HkdfSha256,
}

impl DirectKeySchedule {
    pub const fn name(self) -> &'static str {
        match self {
            Self::RawKey => "SSH offer key",
            Self::HkdfSha256 => "HKDF-SHA-256",
        }
    }
}

/// The discriminants are bound into the direct TCP setup transcript.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectSuite {
    LegacyAes = 0,
    Aes = 1,
    ChaCha = 2,
}

impl DirectSuite {
    pub const fn from_features(features: u64) -> Self {
        if features & feature::DIRECT_KEYS_V2 == 0 {
            Self::LegacyAes
        } else if features & feature::AES_HARDWARE != 0 {
            Self::Aes
        } else {
            Self::ChaCha
        }
    }

    pub const fn aead(self) -> Aead {
        match self {
            Self::LegacyAes | Self::Aes => Aead::Aes256Gcm,
            Self::ChaCha => Aead::ChaCha20Poly1305,
        }
    }

    pub const fn key_schedule(self) -> DirectKeySchedule {
        match self {
            Self::LegacyAes => DirectKeySchedule::RawKey,
            Self::Aes | Self::ChaCha => DirectKeySchedule::HkdfSha256,
        }
    }

    pub const fn name(self) -> &'static str {
        self.aead().name()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_file_digest_keeps_the_v4_byte_order() {
        let digest = ChecksumSuite::LEGACY.whole_file;
        let words = [0x0807_0605_0403_0201, 0x100f_0e0d_0c0b_0a09, 0, 0];
        let mut e = Encoder::new();
        digest.put(&mut e, words);
        assert_eq!(e.bytes, [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]);
        assert_eq!(digest.get(&mut Decoder::new(&e.bytes)).unwrap(), words);
    }

    #[test]
    fn the_delta_extension_changes_only_the_delta_seed() {
        let baseline = ChecksumSuite::from_features(feature::DELTA);
        assert_eq!(baseline, ChecksumSuite::LEGACY);
        assert_eq!(ChecksumSuite::from_features(feature::DELTA_SEED), baseline);
        let current = ChecksumSuite::from_features(feature::DELTA | feature::DELTA_SEED);
        assert_eq!(current, ChecksumSuite { delta: DeltaChecksums { seeded: true, ..baseline.delta }, ..baseline });
    }

    #[test]
    fn blake3_replaces_every_file_digest_and_no_block_check() {
        let suite = ChecksumSuite::from_features(feature::BLAKE3 | feature::DELTA | feature::DELTA_SEED);
        assert_eq!([suite.whole_file, suite.resume_prefix, suite.delta.digest], [FileDigest::Blake3; 3]);
        assert_eq!((suite.frame, suite.xattr, suite.delta.strong), (Checksum64::Xxh3, Checksum64::Xxh3, Checksum64::Xxh3));
        assert!(suite.delta.seeded);
        let sum = [0x0807_0605_0403_0201, 0x100f_0e0d_0c0b_0a09, 0x1817_1615_1413_1211, 0x201f_1e1d_1c1b_1a19];
        let mut e = Encoder::new();
        suite.whole_file.put(&mut e, sum);
        assert_eq!(e.bytes, (1..=32).collect::<Vec<u8>>());
        assert_eq!(suite.whole_file.get(&mut Decoder::new(&e.bytes)).unwrap(), sum);
        assert_eq!(suite.whole_file.hex(sum), e.bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>());
        assert!(suite.whole_file.get(&mut Decoder::new(&e.bytes[..31])).is_err());
    }

    #[test]
    fn direct_suite_ids_and_algorithms_match_hello_features() {
        let legacy = DirectSuite::from_features(feature::DIRECT_TCP | feature::AES_HARDWARE);
        let aes = DirectSuite::from_features(feature::DIRECT_KEYS_V2 | feature::AES_HARDWARE);
        let chacha = DirectSuite::from_features(feature::DIRECT_KEYS_V2);
        assert_eq!((legacy as u8, aes as u8, chacha as u8), (0, 1, 2));
        assert_eq!((legacy.aead(), legacy.key_schedule()), (Aead::Aes256Gcm, DirectKeySchedule::RawKey));
        assert_eq!((aes.aead(), aes.key_schedule()), (Aead::Aes256Gcm, DirectKeySchedule::HkdfSha256));
        assert_eq!((chacha.aead(), chacha.key_schedule()), (Aead::ChaCha20Poly1305, DirectKeySchedule::HkdfSha256));
    }
}
