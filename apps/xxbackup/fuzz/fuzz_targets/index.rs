//! The index beside a part. The first two bytes are the length of the index, and the tar follows it.
#![no_main]

use common::{MOST, config, repository};
use libfuzzer_sys::fuzz_target;
use std::collections::BTreeMap;
use xb_format::snapshot::PartRef;

mod common;

fuzz_target!(|bytes: &[u8]| {
    let _threads = common::ThreadsEnd::new();
    let Some((len, rest)) = bytes.split_first_chunk::<2>() else {
        return;
    };
    let (index, tar) = rest.split_at(rest.len().min(u16::from_le_bytes(*len).into()));
    let part = PartRef {
        id: blake3::hash(tar).to_string(),
        size: tar.len() as u64,
        idx_b3: blake3::hash(index).to_string(),
        idx_size: index.len() as u64,
    };
    let (Ok(tar_key), Ok(index_key)) = (part.tar_key(), part.index_key()) else {
        return;
    };
    let config = serde_json::to_vec(&config()).unwrap();
    let objects = BTreeMap::from([
        ("config.json".to_owned(), config.into()),
        (tar_key, tar.into()),
        (index_key, index.into()),
    ]);
    let (_, repo) = repository(objects);
    let _ = repo.verify_part(&part);
    let Ok(mut reader) = repo.part_reader(&part) else {
        return;
    };
    let rows: Vec<_> = reader
        .records()
        .iter()
        .map(|row| row.header_offset)
        .collect();
    for offset in rows.into_iter().take(100) {
        let _ = reader.read_at(offset, MOST, std::io::sink());
    }
});
