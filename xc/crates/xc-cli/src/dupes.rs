//! `xc manifest --dupes` (MF6.4): members with the same contents, and the space they waste.

use std::io::{self, Write};

use xc_core::manifest::{Algorithm, DuplicateGroup, Source};
use xc_core::resources::binary_size;

fn algorithm_name(algorithm: Algorithm) -> &'static str {
    match algorithm {
        Algorithm::Blake3Keyed => "blake3-keyed",
        Algorithm::Blake3 => "blake3",
        Algorithm::Sha256 => "sha256",
        Algorithm::Sha3_256 => "sha3-256",
        Algorithm::Sha512 => "sha512",
    }
}

/// One block per group, the most wasteful first, then a line that sums them up.
pub(crate) fn report(
    output: &mut dyn Write,
    source: Source,
    groups: &[DuplicateGroup],
) -> io::Result<()> {
    if groups.is_empty() {
        return writeln!(
            output,
            "No duplicate members (found {}).",
            source.describe()
        );
    }
    for group in groups {
        let digest = &group.digest[..group.digest.len().min(12)];
        writeln!(
            output,
            "{} copies of {}, {} wasted ({} {digest}…)",
            group.paths.len(),
            binary_size(group.size),
            binary_size(group.wasted()),
            algorithm_name(group.algorithm),
        )?;
        for path in &group.paths {
            writeln!(output, "  {path}")?;
        }
        writeln!(output)?;
    }
    let members: usize = groups.iter().map(|g| g.paths.len()).sum();
    let wasted: u64 = groups.iter().map(DuplicateGroup::wasted).sum();
    let sets = if groups.len() == 1 {
        "1 set".to_owned()
    } else {
        format!("{} sets", groups.len())
    };
    writeln!(
        output,
        "{members} members in {sets} of copies: {} wasted when extracted (found {}).",
        binary_size(wasted),
        source.describe(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_report_names_copies_waste_and_where_it_looked() {
        let groups = [
            DuplicateGroup {
                algorithm: Algorithm::Blake3,
                digest: "0123456789abcdef".into(),
                size: 2048,
                paths: vec!["a".into(), "b".into(), "c".into()],
            },
            DuplicateGroup {
                algorithm: Algorithm::Blake3,
                digest: "ffff".into(),
                size: 10,
                paths: vec!["x".into(), "y".into()],
            },
        ];
        let mut out = Vec::new();
        report(&mut out, Source::Sidecar, &groups).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.starts_with(
                "3 copies of 2 KiB, 4 KiB wasted (blake3 0123456789ab…)\n  a\n  b\n  c\n\n"
            ),
            "{text}"
        );
        assert!(
            text.ends_with(
                "5 members in 2 sets of copies: 4 KiB wasted when extracted (found from the sidecar manifest).\n"
            ),
            "{text}"
        );
        let mut out = Vec::new();
        report(&mut out, Source::Scanned, &[]).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "No duplicate members (found by reading the archive).\n"
        );
    }
}
