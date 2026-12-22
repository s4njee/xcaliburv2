use std::ops::RangeInclusive;

use serde::{Deserialize, Serialize};

pub const MAX_OUTPUT_BYTES: u64 = 128 << 20;

#[derive(Debug, Deserialize, Serialize)]
pub struct PrintPlan {
    pub paper: [f32; 2],
    /// Top, right, bottom and left, in points.
    pub margins: [f32; 4],
    pub scale: u32,
    /// Inclusive, zero-based page ranges. An empty list means all pages.
    pub ranges: Vec<RangeInclusive<u32>>,
    /// True for the odd numbered pages shown to the user, false for the even ones.
    pub odd: Option<bool>,
}

impl PrintPlan {
    pub fn parse_ranges(spec: &str) -> Result<Vec<RangeInclusive<u32>>, &'static str> {
        spec.split(',')
            .map(|span| {
                let (first, last) = span.split_once('-').unwrap_or((span, span));
                let parse = |n: &str| n.trim().parse::<u32>().map_err(|_| "Invalid print range");
                let (first, last) = (parse(first)?, parse(last)?);
                if last < first {
                    return Err("Invalid print range");
                }
                Ok(first..=last)
            })
            .collect()
    }

    pub fn pages(&self, count: u32) -> Result<Vec<i32>, &'static str> {
        if self.ranges.len() > 256 || count as usize > crate::pdf::MAX_PAGES {
            return Err("Too many print ranges or pages");
        }
        let mut selected = vec![self.ranges.is_empty(); count as usize];
        for range in &self.ranges {
            let first = *range.start() as usize;
            if first < selected.len() {
                let last = (*range.end() as usize).min(selected.len() - 1);
                if first <= last {
                    selected[first..=last].fill(true);
                }
            }
        }
        let pages: Vec<_> = selected
            .into_iter()
            .enumerate()
            .filter(|(i, selected)| *selected && self.odd.is_none_or(|odd| (i % 2 == 0) == odd))
            .map(|(i, _)| i as i32)
            .collect();
        if pages.is_empty() {
            return Err("The print range contains no pages");
        }
        Ok(pages)
    }

    /// The printable rectangle as left, bottom, width and height, in points.
    pub fn printable(&self) -> Result<[f32; 4], &'static str> {
        let [w, h] = self.paper;
        let [top, right, bottom, left] = self.margins;
        let area = [left, bottom, w - left - right, h - top - bottom];
        if !(1..=400).contains(&self.scale)
            || !self.paper.iter().all(|n| (1. ..=14_400.).contains(n))
            || !self.margins.iter().all(|n| n.is_finite() && *n >= 0.)
            || area[2] <= 0.
            || area[3] <= 0.
        {
            return Err("Invalid print dimensions or scale");
        }
        Ok(area)
    }

    pub fn placement(&self, width: f32, height: f32) -> Result<[f32; 3], &'static str> {
        let [left, bottom, area_width, area_height] = self.printable()?;
        if !width.is_finite() || !height.is_finite() || width <= 0. || height <= 0. {
            return Err("Invalid source page size");
        }
        let scale = (area_width / width).min(area_height / height) * self.scale as f32 / 100.;
        Ok([
            scale,
            left + (area_width - width * scale) / 2.,
            bottom + (area_height - height * scale) / 2.,
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clips_ranges_and_scales_about_the_printable_center() {
        let plan = PrintPlan {
            paper: [500., 600.],
            margins: [10., 30., 30., 10.],
            scale: 50,
            ranges: PrintPlan::parse_ranges("4-20, 0-2,2").unwrap(),
            odd: Some(true),
        };
        assert_eq!(plan.pages(7).unwrap(), [0, 2, 4, 6]);
        assert_eq!(plan.placement(460., 560.).unwrap(), [0.5, 125., 170.]);
        assert!(PrintPlan::parse_ranges("3-1").is_err());
    }
}
