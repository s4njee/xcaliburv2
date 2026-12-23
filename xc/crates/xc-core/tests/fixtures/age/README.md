# age test vectors

The files without an extension are the test vectors of the [age specification](https://age-encryption.org/v1),
the `age` directory of [CCTV](https://github.com/C2SP/CCTV), byte for byte as the Rust `age` crate 0.13.0
ships them in `tests/testdata/testkit`. That crate is licensed MIT or Apache-2.0.

Each starts with lines that say what must happen (`expect`), the hash of the plaintext and the keys, then a
blank line, then the age file. `the_age_test_vectors_open_or_fail_as_they_say` in `src/envelope.rs` reads
them. The keys are public and protect nothing.
