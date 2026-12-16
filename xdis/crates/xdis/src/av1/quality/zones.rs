use super::*;

#[derive(Debug, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::av1) struct Zones {
    #[serde(default, rename = "zone")]
    zones: Vec<Zone>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Zone {
    scene: Option<usize>,
    start_frame: Option<u64>,
    end_frame: Option<u64>,
    #[serde(flatten)]
    overrides: Overrides,
}

#[derive(Debug, Default, Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::av1) struct Overrides {
    crf: Option<u8>,
    preset: Option<u8>,
    grain: Option<u8>,
    filters: Option<String>,
}

impl Overrides {
    pub(in crate::av1) fn encoding(&self, base: Encoding) -> Encoding {
        Encoding {
            crf: self.crf.unwrap_or(base.crf),
            preset: self.preset.unwrap_or(base.preset),
            grain: self.grain,
            filters: self.filters.clone(),
        }
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            self.crf.is_none_or(|n| (1..=63).contains(&n)),
            "zone CRF must be 1 to 63 (FFmpeg treats 0 as unset)"
        );
        ensure!(self.preset.is_none_or(|n| n <= 12), "zone preset must be 0 to 12");
        ensure!(self.grain.is_none_or(|n| n <= 50), "zone grain must be 0 to 50");
        if let Some(filters) = &self.filters {
            ensure!(
                !filters.trim().is_empty() && !filters.contains([';', '[', ']', '\n', '\r', '\0']),
                "zone filters must be a single linear FFmpeg video filter chain"
            );
        }
        Ok(())
    }
}

impl Zones {
    pub(in crate::av1) fn load(path: Option<&Path>) -> Result<Self> {
        let Some(path) = path else {
            return Ok(Self::default());
        };
        let zones: Self = toml::from_str(&fs::read_to_string(path)?)
            .with_context(|| format!("read zones from {}", path.display()))?;
        for zone in &zones.zones {
            zone.overrides.validate()?;
        }
        Ok(zones)
    }

    pub(in crate::av1) fn apply(
        &self,
        chunks: &[split::Chunk],
        rate: Rational,
        preview: bool,
    ) -> Result<(Vec<split::Chunk>, Vec<Overrides>)> {
        let total = chunks.last().map_or(0, |c| c.start_frame + c.frames);
        let mut regions = Vec::new();
        let mut bounds: BTreeSet<_> = chunks.iter().map(|c| c.start_frame).chain([total]).collect();
        for zone in &self.zones {
            let (start, end) = match (zone.scene, zone.start_frame, zone.end_frame) {
                (Some(i), None, None) => {
                    if preview {
                        continue;
                    }
                    let c = chunks
                        .get(i)
                        .with_context(|| format!("no scene {i} in this plan"))?;
                    (c.start_frame, c.start_frame + c.frames)
                }
                (None, Some(a), Some(b)) if a < b && b <= total => (a, b),
                _ => bail!("each zone needs a zero-based scene or a valid [start_frame, end_frame) range"),
            };
            bounds.extend([start, end]);
            regions.push((start, end, &zone.overrides));
        }
        regions.sort_unstable_by_key(|r| r.0);
        ensure!(
            regions.windows(2).all(|w| w[0].1 <= w[1].0),
            "zones cannot overlap"
        );
        let mut zones = regions.into_iter().peekable();
        let mut spans = Vec::new();
        let mut overrides = Vec::new();
        let mut bounds = bounds.into_iter().peekable();
        while let (Some(start), Some(&end)) = (bounds.next(), bounds.peek()) {
            while zones.peek().is_some_and(|(_, b, _)| *b <= start) {
                zones.next();
            }
            spans.push(span(start, end, rate));
            overrides.push(
                zones
                    .peek()
                    .filter(|(a, b, _)| *a <= start && end <= *b)
                    .map_or_else(Overrides::default, |(_, _, overrides)| (*overrides).clone()),
            );
        }
        Ok((spans, overrides))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_at_range_boundaries_and_apply_only_there() {
        let rate = Rational { num: 24, den: 1 };
        let zones: Zones = toml::from_str(
            r#"
[[zone]]
start_frame = 10
end_frame = 25
crf = 18
preset = 6
grain = 4
filters = "hflip"
[[zone]]
scene = 2
crf = 35
"#,
        )
        .unwrap();
        let (chunks, settings) = zones
            .apply(
                &[span(0, 20, rate), span(20, 30, rate), span(30, 40, rate)],
                rate,
                false,
            )
            .unwrap();
        assert_eq!(
            chunks
                .iter()
                .map(|c| (c.start_frame, c.frames))
                .collect::<Vec<_>>(),
            [(0, 10), (10, 10), (20, 5), (25, 5), (30, 10)]
        );
        assert_eq!(
            settings.iter().map(|s| s.crf).collect::<Vec<_>>(),
            [None, Some(18), Some(18), None, Some(35)]
        );
        assert_eq!(settings[1].filters.as_deref(), Some("hflip"));
        assert!(toml::from_str::<Zones>("[[zone]]\nscene=0\nprset=5").is_err());
    }
}
