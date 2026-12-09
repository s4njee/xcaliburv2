//! Forecast a batch using multiple whole-image encodes. The selected preview is
//! not assumed to represent the texture or compression of the other sources.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use xx_ops::JobControl;

use crate::{
    ImageHeader, ImageJob, Tools, estimate_image_bytes, preview::measure_image, probe_image,
};

const MAX_SAMPLES: usize = 12;

#[derive(Clone, Debug)]
pub struct BatchImage {
    pub path: PathBuf,
    pub bytes: u64,
    pub header: Option<ImageHeader>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ImageBatchEstimate {
    pub bytes: u64,
    pub measured_images: usize,
    pub total_images: usize,
}

impl ImageBatchEstimate {
    pub fn is_measured(self) -> bool {
        self.measured_images == self.total_images
    }
}

struct Candidate {
    index: usize,
    pixels: u64,
    proxy: f64,
}

struct Stratum {
    images: Vec<Candidate>,
    pixels: u64,
}

impl Stratum {
    fn new(mut images: Vec<Candidate>) -> Self {
        images.sort_by(|a, b| {
            a.proxy
                .total_cmp(&b.proxy)
                .then(a.pixels.cmp(&b.pixels))
                .then(a.index.cmp(&b.index))
        });
        let pixels = images
            .iter()
            .fold(0u64, |sum, photo| sum.saturating_add(photo.pixels));
        Self { images, pixels }
    }

    fn priority(&self) -> f64 {
        let proxy_range = self.images.last().unwrap().proxy - self.images[0].proxy;
        self.pixels as f64 * (1. + proxy_range.max(0.))
    }

    fn median(&self) -> usize {
        let mut area = 0u64;
        self.images
            .iter()
            .position(|image| {
                area = area.saturating_add(image.pixels);
                area >= self.pixels.div_ceil(2)
            })
            .unwrap_or(0)
    }
}

pub fn estimate_image_batch(
    tools: &Tools,
    photos: &[BatchImage],
    job: &ImageJob,
    control: &JobControl,
) -> Result<ImageBatchEstimate> {
    ensure!(!photos.is_empty(), "Select images to estimate");
    let mut job = job.clone();
    if job.uses_dimension_tokens() {
        job.geometry = Some(job.geometry());
    }
    // Samples may write only under their temporary directory.
    job.output = Default::default();
    job.trash_originals = false;

    let mut bytes = 0u64;
    let measured_images;
    if photos.len() <= MAX_SAMPLES {
        for photo in photos {
            bytes = bytes.saturating_add(measure(tools, photo, &job, control)?);
        }
        measured_images = photos.len();
    } else {
        let strata = stratify(tools, photos, &job, control)?;
        measured_images = strata.len();
        for stratum in strata {
            let sample = &stratum.images[stratum.median()];
            let actual = measure(tools, &photos[sample.index], &job, control)?;
            let rest = stratum.pixels.saturating_sub(sample.pixels);
            bytes = bytes
                .saturating_add(actual)
                .saturating_add(estimate_image_bytes(actual, sample.pixels, rest).unwrap_or(0));
        }
    }
    control.check()?;
    Ok(ImageBatchEstimate {
        bytes,
        measured_images,
        total_images: photos.len(),
    })
}

fn measure(tools: &Tools, photo: &BatchImage, job: &ImageJob, control: &JobControl) -> Result<u64> {
    measure_image(tools, &photo.path, job, control)
        .with_context(|| format!("Could not estimate {}", photo.path.display()))
}

fn area((width, height): (u32, u32)) -> u64 {
    u64::from(width) * u64::from(height)
}

fn codec_group(path: &Path) -> Vec<u8> {
    match path
        .extension()
        .map(|suffix| suffix.as_encoded_bytes().to_ascii_lowercase())
        .as_deref()
    {
        Some(b"jpg" | b"jpeg" | b"jpe") => b"jpeg".to_vec(),
        Some(b"heic" | b"heif") => b"heif".to_vec(),
        Some(b"tiff" | b"tif") => b"tiff".to_vec(),
        Some(other) => other.to_vec(),
        None => Vec::new(),
    }
}

fn stratify(
    tools: &Tools,
    photos: &[BatchImage],
    job: &ImageJob,
    control: &JobControl,
) -> Result<Vec<Stratum>> {
    let mut groups = BTreeMap::<Vec<u8>, Vec<Candidate>>::new();
    let geometry = job.geometry();
    for (index, photo) in photos.iter().enumerate() {
        control.check()?;
        let header = photo
            .header
            .map_or_else(|| probe_image(tools, &photo.path, control), Ok)
            .with_context(|| format!("Could not read dimensions of {}", photo.path.display()))?;
        let source = area(header.dimensions);
        let pixels = area(geometry.plan(header)?.output);
        ensure!(source > 0 && pixels > 0, "Image dimensions are unknown");
        // Compare compressed density within an input format. Reduce the proxy
        // when the requested output discards a large share of the input pixels.
        let density = photo.bytes as f64 / source as f64;
        let scale = (pixels as f64 / source as f64).min(1.).sqrt();
        let proxy = (1. + density * scale).ln();
        groups
            .entry(codec_group(&photo.path))
            .or_default()
            .push(Candidate {
                index,
                pixels,
                proxy,
            });
    }
    let mut strata: Vec<_> = groups.into_values().map(Stratum::new).collect();
    if strata.len() > MAX_SAMPLES {
        // Keep high-weight formats separate. Share one sample among the long tail.
        strata.sort_by_key(|group| std::cmp::Reverse(group.pixels));
        let tail = strata
            .split_off(MAX_SAMPLES - 1)
            .into_iter()
            .flat_map(|group| group.images)
            .collect();
        strata.push(Stratum::new(tail));
    }
    while strata.len() < MAX_SAMPLES {
        let Some(index) = strata
            .iter()
            .enumerate()
            .filter(|(_, group)| group.images.len() > 1)
            .max_by(|(_, a), (_, b)| a.priority().total_cmp(&b.priority()))
            .map(|(index, _)| index)
        else {
            break;
        };
        let mut group = strata.remove(index);
        let middle = group.median();
        let right = group
            .images
            .split_off((middle + 1).min(group.images.len() - 1));
        strata.push(Stratum::new(group.images));
        strata.push(Stratum::new(right));
    }
    Ok(strata)
}
