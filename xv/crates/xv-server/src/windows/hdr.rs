use std::sync::OnceLock;

use half::f16;
use streetlight_proto::hdr::Metadata;

const SCRGB_WHITE_NITS: f64 = 80.0;
const PQ_PEAK_NITS: f64 = 10_000.0;

/// Convert linear Rec.709 gamut scRGB to nonlinear RGB48 before scaling to P010.
/// Retain negative scRGB channels through the gamut transform because they can
/// represent valid BT.2020 colors outside the Rec.709 gamut.
pub(super) fn encode_rgb48(source: &[u8], dest: &mut [u16], hdr: bool) {
    static LINEAR: OnceLock<Box<[f32]>> = OnceLock::new();
    static PQ: OnceLock<Box<[u16]>> = OnceLock::new();
    static BT709: OnceLock<Box<[u16]>> = OnceLock::new();
    let linear = LINEAR.get_or_init(|| {
        (0..=u16::MAX)
            .map(|bits| {
                let value = f16::from_bits(bits).to_f32();
                if value.is_finite() { value } else { 0.0 }
            })
            .collect()
    });
    let limit = if hdr {
        (PQ_PEAK_NITS / SCRGB_WHITE_NITS) as f32
    } else {
        1.0
    };
    let curve = if hdr { &PQ } else { &BT709 }.get_or_init(|| {
        (0..=f16::from_f32(limit).to_bits())
            .map(|bits| {
                let value = f16::from_bits(bits).to_f64();
                let signal = if hdr {
                    pq(value * SCRGB_WHITE_NITS)
                } else {
                    bt709(value)
                };
                (signal * f64::from(u16::MAX)).round() as u16
            })
            .collect()
    });
    for (input, output) in source.chunks_exact(8).zip(dest.chunks_exact_mut(3)) {
        let read = |channel: usize| {
            linear[u16::from_le_bytes([input[2 * channel], input[2 * channel + 1]]) as usize]
        };
        let [r, g, b] = [read(0), read(1), read(2)];
        let rgb = if hdr {
            [
                0.627404 * r + 0.329283 * g + 0.043313 * b,
                0.069097 * r + 0.919540 * g + 0.011363 * b,
                0.016391 * r + 0.088013 * g + 0.895596 * b,
            ]
        } else {
            [r, g, b]
        };
        for (dest, value) in output.iter_mut().zip(rgb) {
            *dest = curve[(f16::from_f32(value.clamp(0.0, limit)).to_bits() & 0x7fff) as usize];
        }
    }
}

fn pq(nits: f64) -> f64 {
    let value = (nits / PQ_PEAK_NITS).powf(2610.0 / 16384.0);
    ((3424.0 / 4096.0 + 2413.0 / 128.0 * value) / (1.0 + 2392.0 / 128.0 * value))
        .powf(2523.0 / 32.0)
}

fn bt709(linear: f64) -> f64 {
    if linear < 0.018 {
        4.5 * linear
    } else {
        1.099 * linear.powf(0.45) - 0.099
    }
}

/// Build an Annex B prefix SEI NAL for HEVC, with HEVC's G, B, R ordering.
pub(super) fn hevc_sei(metadata: &Metadata) -> Vec<u8> {
    let mut rbsp = vec![137, 24]; // mastering_display_colour_volume
    for [x, y] in [
        metadata.primaries[1],
        metadata.primaries[2],
        metadata.primaries[0],
        metadata.white_point,
    ] {
        rbsp.extend_from_slice(&(x as u16).to_be_bytes());
        rbsp.extend_from_slice(&(y as u16).to_be_bytes());
    }
    rbsp.extend_from_slice(&metadata.max_luminance.to_be_bytes());
    rbsp.extend_from_slice(&metadata.min_luminance.to_be_bytes());
    rbsp.extend_from_slice(&[144, 4]); // content_light_level_info
    rbsp.extend_from_slice(&(metadata.max_cll as u16).to_be_bytes());
    rbsp.extend_from_slice(&(metadata.max_fall as u16).to_be_bytes());
    rbsp.push(0x80); // rbsp_trailing_bits

    let mut nal = vec![0, 0, 0, 1, 39 << 1, 1];
    let mut zeros = 0;
    for byte in rbsp {
        if zeros == 2 && byte <= 3 {
            nal.push(3);
            zeros = 0;
        }
        nal.push(byte);
        zeros = if byte == 0 { zeros + 1 } else { 0 };
    }
    nal
}

pub(super) fn insert_prefix_sei(packet: &[u8], sei: &[u8]) -> Vec<u8> {
    let first_vcl = packet
        .windows(4)
        .position(|bytes| bytes[..3] == [0, 0, 1] && bytes[3] & 0x7e < 64);
    let Some(offset) = first_vcl else {
        return packet.to_vec();
    };
    let offset = if offset > 0 && packet[offset - 1] == 0 {
        offset - 1
    } else {
        offset
    };
    let mut result = Vec::with_capacity(packet.len() + sei.len());
    result.extend_from_slice(&packet[..offset]);
    result.extend_from_slice(sei);
    result.extend_from_slice(&packet[offset..]);
    result
}

pub(super) fn pattern_metadata() -> Metadata {
    Metadata {
        primaries: [[35400, 14600], [8500, 39850], [6550, 2300]],
        white_point: [15635, 16450],
        min_luminance: 50,
        max_luminance: 10_000_000,
        max_cll: 1000,
        max_fall: 400,
    }
}

#[cfg(test)]
#[test]
fn scrgb_conversion_preserves_highlights_and_wide_gamut() {
    let pixels: Vec<u8> = [
        [1.0, 1.0, 1.0, 1.0],
        [12.5, 12.5, 12.5, 1.0],
        [1.5, -0.125, -0.02, 1.0],
        [-0.0, f32::INFINITY, f32::NAN, 1.0],
    ]
    .into_iter()
    .flatten()
    .flat_map(|value| f16::from_f32(value).to_le_bytes())
    .collect();
    let mut converted = [0u16; 12];
    encode_rgb48(&pixels, &mut converted, true);
    for (pixel, nits) in converted.chunks_exact(3).zip([80.0, 1000.0]) {
        let expected = (pq(nits) * f64::from(u16::MAX)).round() as u16;
        assert!(
            pixel.iter().all(|value| value.abs_diff(expected) <= 4),
            "{pixel:?}"
        );
    }
    // This red crosses the Rec.709 gamut boundary. Negative source channels
    // must contribute to the matrix before destination gamut clipping.
    assert!(converted[6] > 30_000);
    assert_eq!(converted[7..], [0; 5]);
}
