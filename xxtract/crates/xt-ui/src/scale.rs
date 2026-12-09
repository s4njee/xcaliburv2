// Ported from xxplorer crates/xx-ui/src/scale.rs @ c53afb29f2a7d11389812b5275e2858875dc9576; keep in step.

use std::sync::atomic::{AtomicU32, Ordering};

static SCALE: AtomicU32 = AtomicU32::new(1.0_f32.to_bits());

pub fn get() -> f32 {
    f32::from_bits(SCALE.load(Ordering::Relaxed))
}

/// Set XXTRACT_SCALE=150 to test 150% layout independently of the compositor scale.
pub fn init() {
    let scale = std::env::var("XXTRACT_SCALE")
        .ok()
        .and_then(|value| value.trim().parse::<f32>().ok())
        .filter(|value| value.is_finite())
        .map_or(1., |value| (value / 100.).clamp(0.8, 1.6));
    SCALE.store(scale.to_bits(), Ordering::Relaxed);
}

pub fn px(design: f32) -> gpui::Pixels {
    gpui::px(design * get())
}
