//! Deterministic test pictures for the loopback benchmarks.

use super::{Scenario, WORK_FPS};

const CODE: &[&[u8]] = &[
    b"fn add(a: u8, b: u8) -> u8 {",
    b"    let n = a + b;",
    b"    n",
    b"}",
    b"",
    b"fn main() {",
    b"    let n = add(1, 2);",
    b"}",
    b"",
];

pub(super) fn draw(scenario: Scenario, phase: usize, y: usize, row: &mut [u8]) {
    match scenario {
        Scenario::Play | Scenario::Input | Scenario::Sweep => {
            for (x, block) in row.chunks_mut(16).enumerate() {
                let tile = (x + phase / 2) ^ ((y + phase * 3) / 16);
                block.fill(if tile & 1 == 0 { 80 } else { 174 });
            }
        }
        Scenario::Video => {
            // Moving bars at a slant, with a second pattern moving across them.
            for (x, luma) in row.iter_mut().enumerate() {
                let bars = ((x + y + phase * 3) / 64) % 5;
                let texture = ((x ^ (y + phase * 2)) / 4) % 16;
                *luma = 24 + (bars * 44 + texture * 2) as u8;
            }
        }
        Scenario::Scroll => {
            let line_height = 20;
            let source_y = y + phase * 2;
            let text = CODE[source_y / line_height % CODE.len()];
            row.fill(36);
            text_row(row, 16, source_y % line_height, text);
        }
        Scenario::Still | Scenario::Drag | Scenario::Typing => {
            row.fill(48);
            let sliding_x = phase % 120;
            let left = 44
                + if matches!(scenario, Scenario::Drag) {
                    sliding_x.min(120 - sliding_x) * 5
                } else {
                    0
                };
            let top = 44;
            let width = 264;
            let height = 172;
            if (top..top + height).contains(&y) {
                row[left..left + width].fill(if y < top + 16 { 102 } else { 36 });
                if let Some(body_y) = y.checked_sub(top + 23) {
                    let line = body_y / 18;
                    if let Some(text) = CODE.get(line) {
                        let text = if matches!(scenario, Scenario::Typing) && line == 1 {
                            let chars = phase / (WORK_FPS as usize / 8) % (text.len() + 8);
                            &text[..text.len().min(chars)]
                        } else {
                            text
                        };
                        text_row(row, left + 12, body_y % 18, text);
                    }
                }
            }
        }
    }
}

fn text_row(row: &mut [u8], left: usize, y: usize, text: &[u8]) {
    let glyph_y = y / 2;
    if glyph_y >= 7 {
        return;
    }
    for (i, &byte) in text.iter().enumerate() {
        let bits = glyph(byte)[glyph_y];
        let start = left + i * 10;
        for x in 0..4 {
            if bits & (1 << (3 - x)) != 0 {
                row[start + x * 2..start + x * 2 + 2].fill(205);
            }
        }
    }
}

fn glyph(byte: u8) -> [u8; 7] {
    match byte {
        b'a' => [0, 0, 6, 1, 7, 9, 7],
        b'b' => [8, 8, 14, 9, 9, 9, 14],
        b'd' => [1, 1, 7, 9, 9, 9, 7],
        b'e' => [0, 0, 6, 9, 15, 8, 7],
        b'f' => [3, 4, 4, 14, 4, 4, 4],
        b'i' => [0, 4, 0, 12, 4, 4, 14],
        b'l' => [12, 4, 4, 4, 4, 4, 6],
        b'm' => [0, 0, 10, 15, 9, 9, 9],
        b'n' => [0, 0, 14, 9, 9, 9, 9],
        b't' => [4, 4, 14, 4, 4, 4, 3],
        b'u' => [0, 0, 9, 9, 9, 9, 7],
        b'1' => [4, 12, 4, 4, 4, 4, 14],
        b'2' => [6, 9, 1, 2, 4, 8, 15],
        b'8' => [6, 9, 9, 6, 9, 9, 6],
        b'(' => [2, 4, 8, 8, 8, 4, 2],
        b')' => [4, 2, 1, 1, 1, 2, 4],
        b'{' => [3, 4, 4, 8, 4, 4, 3],
        b'}' => [12, 2, 2, 1, 2, 2, 12],
        b'=' => [0, 0, 15, 0, 15, 0, 0],
        b'+' => [0, 0, 4, 14, 4, 0, 0],
        b'-' => [0, 0, 0, 15, 0, 0, 0],
        b'>' => [0, 8, 4, 2, 4, 8, 0],
        b':' => [0, 0, 4, 0, 0, 4, 0],
        b';' => [0, 0, 4, 0, 0, 4, 8],
        b',' => [0, 0, 0, 0, 0, 4, 8],
        _ => [0; 7],
    }
}
