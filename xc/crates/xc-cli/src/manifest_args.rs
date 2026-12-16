use xc_core::manifest::{Algorithm, DEFAULT_ALGORITHMS, ExportFormat, MemberOptions};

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
}

impl HashOptions {
    pub(crate) fn member_options<'a>(
        &self,
        selection: Option<&'a [Algorithm]>,
    ) -> MemberOptions<'a> {
        MemberOptions {
            algorithms: selection.unwrap_or(DEFAULT_ALGORITHMS),
            outboard: self.outboard,
        }
    }

    pub(crate) fn is_explicit(&self) -> bool {
        self.outboard || !self.algorithms.is_empty()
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
