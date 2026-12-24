use super::{
    Algorithm, Archive, DEFAULT_ALGORITHMS, DigestKey, Digests, MemberOptions,
    PARALLEL_MEMBER_THRESHOLD, outboard,
};
use crate::stream::tap::{Blake3, Sha256, Tap, TapWriter};
use rayon::{ThreadPool, ThreadPoolBuilder};
use sha2::Sha512;
use sha3::Sha3_256;
use std::io::{self, Write};

pub(crate) struct Hashers {
    blake3: Option<Blake3>,
    /// Whether that one takes a key.
    is_keyed: bool,
    sha256: Option<Sha256>,
    sha3_256: Option<Sha3_256>,
    sha512: Option<Sha512>,
}

impl Hashers {
    pub(crate) fn new(algorithms: &[Algorithm]) -> Self {
        Self::keyed(algorithms, None)
    }

    /// Without the key, the digest that needs one is left out.
    pub(crate) fn keyed(algorithms: &[Algorithm], key: Option<&DigestKey>) -> Self {
        let key = key.filter(|_| {
            algorithms.contains(&Algorithm::Blake3Keyed) && !algorithms.contains(&Algorithm::Blake3)
        });
        Self {
            blake3: algorithms
                .contains(&Algorithm::Blake3)
                .then(Blake3::default)
                .or_else(|| key.map(DigestKey::hasher)),
            is_keyed: key.is_some(),
            sha256: algorithms
                .contains(&Algorithm::Sha256)
                .then(Sha256::default),
            sha3_256: algorithms
                .contains(&Algorithm::Sha3_256)
                .then(Sha3_256::default),
            sha512: algorithms
                .contains(&Algorithm::Sha512)
                .then(Sha512::default),
        }
    }

    fn update_sha(&mut self, bytes: &[u8]) {
        if let Some(hash) = &mut self.sha256 {
            sha2::Digest::update(hash, bytes);
        }
        if let Some(hash) = &mut self.sha3_256 {
            sha3::Digest::update(hash, bytes);
        }
        if let Some(hash) = &mut self.sha512 {
            sha2::Digest::update(hash, bytes);
        }
    }
}

impl Tap for Hashers {
    type Digest = Digests;

    fn update(&mut self, bytes: &[u8]) {
        if let Some(hash) = &mut self.blake3 {
            hash.update(bytes);
        }
        self.update_sha(bytes);
    }

    fn finish(self) -> Digests {
        let mut digests = Digests::new();
        if let Some(hash) = self.blake3 {
            let algorithm = if self.is_keyed {
                Algorithm::Blake3Keyed
            } else {
                Algorithm::Blake3
            };
            digests.insert(algorithm, hash.finalize().to_hex().to_string());
        }
        if let Some(hash) = self.sha256 {
            digests.insert(
                Algorithm::Sha256,
                format!("{:x}", sha2::Digest::finalize(hash)),
            );
        }
        if let Some(hash) = self.sha3_256 {
            let digest = sha3::Digest::finalize(hash)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            digests.insert(Algorithm::Sha3_256, digest);
        }
        if let Some(hash) = self.sha512 {
            digests.insert(
                Algorithm::Sha512,
                format!("{:x}", sha2::Digest::finalize(hash)),
            );
        }
        digests
    }
}

const HASH_BATCH: usize = 2 << 20;

/// The worker pool and staging buffer are reused across members of one archive.
pub(crate) struct MemberHashing {
    threads: usize,
    parallel: Option<ParallelMember>,
}

impl MemberHashing {
    pub(crate) fn new(threads: usize) -> Self {
        Self {
            threads,
            parallel: None,
        }
    }

    pub(crate) fn start(
        &mut self,
        size: u64,
        options: MemberOptions<'_>,
    ) -> io::Result<MemberTap<'_>> {
        let outboard =
            (options.outboard && size > outboard::THRESHOLD).then(|| outboard::Builder::new(size));
        let mut hashes = Hashers::keyed(options.algorithms, options.key);
        if outboard.is_some() {
            hashes.blake3 = None;
        }
        let parallel = if outboard.is_none()
            && self.threads > 1
            && size > PARALLEL_MEMBER_THRESHOLD
            && hashes.blake3.is_some()
        {
            if self.parallel.is_none() {
                let pool = ThreadPoolBuilder::new()
                    .num_threads(self.threads)
                    .stack_size(512 << 10)
                    .thread_name(|index| format!("xc-blake3-{index}"))
                    .build()
                    .map_err(io::Error::other)?;
                self.parallel = Some(ParallelMember {
                    pool,
                    pending: Vec::with_capacity(HASH_BATCH),
                });
            }
            if let Some(parallel) = &mut self.parallel {
                parallel.pending.clear();
            }
            self.parallel.as_mut()
        } else {
            None
        };
        Ok(MemberTap {
            hashes,
            parallel,
            outboard,
        })
    }
}

struct ParallelMember {
    pool: ThreadPool,
    pending: Vec<u8>,
}

impl ParallelMember {
    fn update(&mut self, hash: &mut Blake3, mut bytes: &[u8]) {
        if !self.pending.is_empty() {
            let needed = (HASH_BATCH - self.pending.len()).min(bytes.len());
            self.pending.extend_from_slice(&bytes[..needed]);
            bytes = &bytes[needed..];
            if self.pending.len() == HASH_BATCH {
                self.pool.install(|| {
                    hash.update_rayon(&self.pending);
                });
                self.pending.clear();
            }
        }
        let (blocks, remainder) = bytes.as_chunks::<HASH_BATCH>();
        for block in blocks {
            self.pool.install(|| {
                hash.update_rayon(block);
            });
        }
        self.pending.extend_from_slice(remainder);
    }
}

pub(crate) struct MemberTap<'a> {
    hashes: Hashers,
    parallel: Option<&'a mut ParallelMember>,
    outboard: Option<outboard::Builder>,
}

#[derive(Default)]
pub(crate) struct MemberIntegrity {
    pub digests: Digests,
    pub extensions: std::collections::BTreeMap<String, serde_json::Value>,
}

impl MemberTap<'_> {
    pub(crate) fn preferred_buffer(&self) -> usize {
        if self.parallel.is_some() {
            HASH_BATCH
        } else {
            256 * 1024
        }
    }
}

impl Tap for MemberTap<'_> {
    type Digest = crate::Result<MemberIntegrity>;

    fn update(&mut self, bytes: &[u8]) {
        self.hashes.update_sha(bytes);
        if let Some(outboard) = &mut self.outboard {
            outboard.update(bytes);
        }
        if let Some(hash) = &mut self.hashes.blake3 {
            if let Some(parallel) = &mut self.parallel {
                parallel.update(hash, bytes);
            } else {
                hash.update(bytes);
            }
        }
    }

    fn update_zeros(&mut self, mut size: u64) -> io::Result<()> {
        static ZEROS: [u8; HASH_BATCH] = [0; HASH_BATCH];
        while size != 0 {
            crate::check_interrupt()?;
            // Fill the partial batch first so whole zero batches can bypass staging.
            let chunk = self
                .parallel
                .as_ref()
                .map_or(64 * 1024, |parallel| HASH_BATCH - parallel.pending.len());
            let len = size.min(chunk as u64) as usize;
            self.update(&ZEROS[..len]);
            size -= len as u64;
        }
        Ok(())
    }

    fn finish(mut self) -> Self::Digest {
        if let (Some(parallel), Some(hash)) = (&mut self.parallel, &mut self.hashes.blake3) {
            hash.update(&parallel.pending);
            parallel.pending.clear();
        }
        let mut integrity = MemberIntegrity {
            digests: self.hashes.finish(),
            ..Default::default()
        };
        if let Some(outboard) = self.outboard {
            let (root, proof) = outboard.finish()?;
            integrity
                .digests
                .insert(Algorithm::Blake3, root.to_hex().to_string());
            integrity
                .extensions
                .insert(outboard::OUTBOARD_EXTENSION.into(), proof);
        }
        Ok(integrity)
    }
}

/// Hashes the archive bytes accepted by the underlying writer.
pub struct ArchiveWriter<W>(TapWriter<W, Hashers>);

impl<W> ArchiveWriter<W> {
    /// Start hashing at byte zero of the archive output.
    pub fn new(inner: W) -> Self {
        Self::with_algorithms(inner, DEFAULT_ALGORITHMS)
    }

    /// Start hashing at byte zero with the specified algorithms.
    pub fn with_algorithms(inner: W, algorithms: &[Algorithm]) -> Self {
        Self(TapWriter::new(inner, Hashers::new(algorithms)))
    }

    /// Start hashing at byte zero with the algorithms and the key of `options`.
    pub fn with_options(inner: W, options: MemberOptions<'_>) -> Self {
        let hashers = Hashers::keyed(options.algorithms, options.key);
        Self(TapWriter::new(inner, hashers))
    }

    /// Return the unwrapped writer and the digest and length computed so far.
    pub fn finish(self) -> (W, Archive) {
        let (inner, digests, bytes) = self.0.finish();
        (inner, Archive { bytes, digests })
    }
}

impl<W: Write> Write for ArchiveWriter<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parallel_members_match_serial_hashes_across_batches_and_sparse_holes() {
        let algorithms = [Algorithm::Blake3, Algorithm::Sha256];
        let mut workers = MemberHashing::new(2);
        assert!(
            workers
                .start(
                    PARALLEL_MEMBER_THRESHOLD,
                    MemberOptions {
                        algorithms: &algorithms,
                        outboard: false,
                        key: None,
                    }
                )
                .unwrap()
                .parallel
                .is_none()
        );
        assert!(
            workers
                .start(
                    PARALLEL_MEMBER_THRESHOLD + 1,
                    MemberOptions {
                        algorithms: &[Algorithm::Sha256],
                        outboard: false,
                        key: None,
                    }
                )
                .unwrap()
                .parallel
                .is_none()
        );

        let expected = {
            let mut serial = Hashers::new(&algorithms);
            serial.update(b"first extent");
            serial.update_zeros((3 * HASH_BATCH + 13) as u64).unwrap();
            serial.update(b"last extent");
            serial.finish()
        };
        for _ in 0..2 {
            let mut parallel = workers
                .start(
                    PARALLEL_MEMBER_THRESHOLD + 1,
                    MemberOptions {
                        algorithms: &algorithms,
                        outboard: false,
                        key: None,
                    },
                )
                .unwrap();
            assert_eq!(
                parallel
                    .parallel
                    .as_ref()
                    .unwrap()
                    .pool
                    .current_num_threads(),
                2
            );
            parallel.update(b"first extent");
            parallel.update_zeros((3 * HASH_BATCH + 13) as u64).unwrap();
            parallel.update(b"last extent");
            assert_eq!(parallel.finish().unwrap().digests, expected);
        }
    }
}
