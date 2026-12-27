//! 3D models. Nothing beside the file is opened: the models have no folder here.
#![no_main]

use libfuzzer_sys::fuzz_target;
use xx_preview::model;

fuzz_target!(|bytes: &[u8]| {
    let _ = model::stl(bytes);
    let _ = model::glb(bytes, None);
    // The text, then the numbers it points into.
    let split = bytes.iter().position(|&byte| byte == 0);
    let (json, numbers) = split.map_or((bytes, None), |at| (&bytes[..at], Some(&bytes[at + 1..])));
    let _ = model::gltf(json, numbers, None);
});
