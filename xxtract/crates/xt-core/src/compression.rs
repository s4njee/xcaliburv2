//! Map the Add and Convert controls to the levels the engine advertises.

use xc_core::capabilities::Levels;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CompressionPreset {
    Store,
    Fastest,
    Fast,
    #[default]
    Normal,
    Maximum,
    Ultra,
}

impl CompressionPreset {
    pub const ALL: [Self; 6] = [
        Self::Store,
        Self::Fastest,
        Self::Fast,
        Self::Normal,
        Self::Maximum,
        Self::Ultra,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Store => "Store",
            Self::Fastest => "Fastest",
            Self::Fast => "Fast",
            Self::Normal => "Normal",
            Self::Maximum => "Maximum",
            Self::Ultra => "Ultra",
        }
    }

    /// Interim mapping until xc exposes named presets (CRT-2).
    ///
    /// | Preset | Level |
    /// | --- | --- |
    /// | Store | Zero, only if the range includes it |
    /// | Fastest | Lowest level below or equal to Normal, reserving zero for Store when possible |
    /// | Fast | Midpoint of Fastest and Normal, rounded down |
    /// | Normal | Engine default |
    /// | Maximum | Midpoint of Normal and Ultra, rounded up |
    /// | Ultra | Engine maximum |
    ///
    /// Small ranges can have equal neighboring levels. Without a range there
    /// is no numeric control, and the request should omit its level (plain TAR).
    pub fn level(self, levels: Option<Levels>) -> Option<u32> {
        let Levels {
            min, max, default, ..
        } = levels?;
        let fastest = min.max(1).min(default);
        match self {
            Self::Store => (min == 0).then_some(0),
            Self::Fastest => Some(fastest),
            Self::Fast => Some(u32::midpoint(fastest, default)),
            Self::Normal => Some(default),
            Self::Maximum => Some(default + (max - default).div_ceil(2)),
            Self::Ultra => Some(max),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::caps::Caps;
    use xc_core::{archive::Format, capabilities::LevelUnit};

    #[test]
    fn presets_follow_every_format_capability() {
        for support in Caps::load(None).unwrap().formats() {
            let values = CompressionPreset::ALL.map(|preset| preset.level(support.levels));
            if let Some(levels) = support.levels {
                assert_eq!(
                    values[0].is_some(),
                    levels.contains(0),
                    "{:?}",
                    support.format
                );
                assert_eq!(values[3], Some(levels.default), "{:?}", support.format);
                let mut previous = 0;
                for level in values.into_iter().flatten() {
                    assert!(
                        levels.contains(level) && level >= previous,
                        "{:?}",
                        support.format
                    );
                    previous = level;
                }
            } else {
                assert_eq!(values, [None; 6], "{:?}", support.format);
            }
        }
    }

    #[test]
    fn zip_spreads_around_default_and_small_ranges_can_share_a_value() {
        let caps = Caps::load(None).unwrap();
        let zip = caps
            .formats()
            .iter()
            .find(|support| support.format == Format::Zip)
            .unwrap();
        assert_eq!(
            CompressionPreset::ALL.map(|preset| preset.level(zip.levels)),
            [Some(0), Some(1), Some(3), Some(6), Some(8), Some(9)]
        );
        let small = Levels {
            min: 1,
            max: 2,
            default: 1,
            unit: LevelUnit::Effort,
        };
        assert_eq!(
            CompressionPreset::ALL.map(|preset| preset.level(Some(small))),
            [None, Some(1), Some(1), Some(1), Some(2), Some(2)]
        );
    }
}
