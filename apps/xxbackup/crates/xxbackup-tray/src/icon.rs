//! The icon, drawn here so that it needs no icon theme. Each mood has a shape
//! of its own, for those who do not tell the colors apart.

use crate::state::Mood;

/// ARGB in network byte order, as StatusNotifierItem wants it.
pub fn draw(mood: Mood, size: i32) -> Vec<u8> {
    let mut data = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            // Four by four samples in each pixel make smooth edges.
            let mut sum = [0_u32; 4];
            for sample in 0..16 {
                let at = |pixel: i32, part: i32| {
                    (pixel as f32 + (part as f32 + 0.5) / 4.) / size as f32 * 2. - 1.
                };
                let [a, r, g, b] = color(mood, at(x, sample % 4), at(y, sample / 4));
                let a = u32::from(a);
                for (sum, value) in sum.iter_mut().zip([255, r, g, b]) {
                    *sum += a * u32::from(value) / 255;
                }
            }
            let alpha = sum[0] / 16;
            let part = |value: u32| (value * 255).checked_div(sum[0]).unwrap_or(0) as u8;
            data.extend([alpha as u8, part(sum[1]), part(sum[2]), part(sum[3])]);
        }
    }
    data
}

/// At a point between -1 and 1.
fn color(mood: Mood, x: f32, y: f32) -> [u8; 4] {
    const NONE: [u8; 4] = [0; 4];
    // The sign is in the corner, with a gap around it.
    let (dx, dy) = (x - 0.5, y - 0.5);
    let far = dx.hypot(dy);
    let sign = match mood {
        Mood::Good => None,
        Mood::Running => Some((far < 0.42 && far > 0.18, [255, 78, 154, 255])),
        Mood::Warning => Some((
            dy < 0.36 && dy > -0.42 && dx.abs() < (dy + 0.42) * 0.6,
            [255, 245, 190, 60],
        )),
        Mood::Failed => {
            let cross = (dx.abs() - dy.abs()).abs() < 0.2 && dx.abs().max(dy.abs()) < 0.4;
            Some((cross, [255, 255, 80, 88]))
        }
    };
    if let Some((inside, color)) = sign {
        if inside {
            return color;
        }
        if far < 0.55 {
            return NONE;
        }
    }
    // The rounded frame of the app.
    let frame = |half: f32, radius: f32| {
        let side = |v: f32| (v.abs() - half + radius).max(0.);
        side(x).hypot(side(y)) < radius
    };
    if frame(0.82, 0.36) && !frame(0.54, 0.12) {
        [255, 225, 225, 228]
    } else {
        NONE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_mood_looks_different() {
        let all = [Mood::Good, Mood::Running, Mood::Warning, Mood::Failed];
        let all = all.map(|mood| draw(mood, 22));
        for (index, one) in all.iter().enumerate() {
            assert_eq!(one.len(), 22 * 22 * 4);
            assert!(all[index + 1..].iter().all(|other| other != one));
            // The corners are clear and the frame is not.
            assert_eq!(one[0], 0);
            assert_eq!(one[(11 * 22 + 3) * 4], 255);
        }
    }
}
