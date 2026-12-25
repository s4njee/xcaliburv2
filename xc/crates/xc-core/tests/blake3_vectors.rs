//! CR1.3: BLAKE3's official test vectors, for the three modes that xc uses, through its own taps.

use std::collections::BTreeMap;
use std::io::{self, Write};
use xc_core::stream::tap::{Blake3, TapWriter};

#[derive(serde::Deserialize)]
struct Vectors {
    key: String,
    context_string: String,
    cases: Vec<Case>,
}

#[derive(serde::Deserialize)]
struct Case {
    input_len: usize,
    #[serde(flatten)]
    expected: BTreeMap<String, String>,
}

#[test]
fn digests_are_the_official_ones() {
    let vectors: Vectors =
        serde_json::from_str(include_str!("fixtures/blake3/test_vectors.json")).unwrap();
    let key = vectors.key.as_bytes().try_into().unwrap();
    assert!(vectors.cases.len() >= 35);
    for case in &vectors.cases {
        let input: Vec<u8> = (0..case.input_len).map(|at| (at % 251) as u8).collect();
        let modes = [
            ("hash", Blake3::new()),
            ("keyed_hash", Blake3::new_keyed(key)),
            (
                "derive_key",
                Blake3::new_derive_key(&vectors.context_string),
            ),
        ];
        for (mode, hash) in modes {
            let mut output = TapWriter::new(io::sink(), hash);
            // Not at the boundaries of BLAKE3's chunks.
            for piece in input.chunks(1000) {
                output.write_all(piece).unwrap();
            }
            // Each expected output is longer, which is BLAKE3's extended output.
            let digest = output.finish().1.to_hex();
            let expected = &case.expected[mode][..digest.len()];
            assert_eq!(&digest[..], expected, "{mode} of {}", case.input_len);
        }
    }
}
