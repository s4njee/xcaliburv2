use xc_core::manifest::{
    Algorithm, DEFAULT_ALGORITHMS, DigestKey, ExportFormat, MemberOptions, SEALED_ALGORITHMS,
};

#[derive(Clone, Copy, clap::ValueEnum)]
pub(crate) enum ManifestExport {
    #[value(name = "b3sum")]
    B3sum,
    #[value(name = "sha256sum")]
    Sha256sum,
    Mtree,
}

impl From<ManifestExport> for ExportFormat {
    fn from(format: ManifestExport) -> Self {
        match format {
            ManifestExport::B3sum => Self::B3sum,
            ManifestExport::Sha256sum => Self::Sha256sum,
            ManifestExport::Mtree => Self::Mtree,
        }
    }
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum HashAlgorithm {
    Blake3,
    Sha256,
    #[value(name = "sha3-256")]
    Sha3_256,
    Sha512,
}

impl From<HashAlgorithm> for Algorithm {
    fn from(value: HashAlgorithm) -> Self {
        match value {
            HashAlgorithm::Blake3 => Self::Blake3,
            HashAlgorithm::Sha256 => Self::Sha256,
            HashAlgorithm::Sha3_256 => Self::Sha3_256,
            HashAlgorithm::Sha512 => Self::Sha512,
        }
    }
}

#[derive(clap::Args, Default)]
pub(crate) struct HashOptions {
    /// Select manifest hashes. Repeat this option or separate values with commas.
    #[arg(
        long = "hash",
        value_enum,
        value_delimiter = ',',
        value_name = "ALGORITHM"
    )]
    algorithms: Vec<HashAlgorithm>,
    /// Record BLAKE3 range proofs for members larger than 64 MiB.
    #[arg(long)]
    pub(crate) outboard: bool,
    /// For an archive inside age, record the hashes of its files as other tools compute them. By
    /// default they take the key of the archive, so that the manifest inside doesn't tell someone
    /// without the files which known files they are.
    #[arg(long)]
    pub(crate) plain_hashes: bool,
}

impl HashOptions {
    pub(crate) fn member_options<'a>(
        &self,
        selection: Option<&'a [Algorithm]>,
    ) -> MemberOptions<'a> {
        MemberOptions {
            algorithms: selection.unwrap_or(DEFAULT_ALGORITHMS),
            outboard: self.outboard,
            key: None,
        }
    }

    /// What the manifest inside an age archive records, when the one beside it has `outside`.
    pub(crate) fn inside_options<'a>(
        &self,
        outside: MemberOptions<'a>,
        key: &'a DigestKey,
    ) -> MemberOptions<'a> {
        if self.plain_hashes {
            return outside;
        }
        MemberOptions {
            algorithms: SEALED_ALGORITHMS,
            outboard: false,
            key: Some(key),
        }
    }

    pub(crate) fn is_explicit(&self) -> bool {
        self.outboard || self.plain_hashes || !self.algorithms.is_empty()
    }

    pub(crate) fn selection(&self) -> Option<Vec<Algorithm>> {
        if self.algorithms.is_empty() {
            return None;
        }
        let mut algorithms: Vec<_> = self
            .algorithms
            .iter()
            .copied()
            .map(Algorithm::from)
            .collect();
        algorithms.sort_unstable();
        algorithms.dedup();
        Some(algorithms)
    }
}
