//! Metric commands run in the encode workspace, including when it is on SSH.
use super::*;

use std::process::Stdio;

// Netflix/vmaf v3.0.0, model/vmaf_v0.6.1.json. See models/LICENSE.
const VMAF_MODEL: &[u8] = include_bytes!("../models/vmaf_v0.6.1.json");
const VMAF_NAME: &str = "vmaf-model.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(in crate::av1) struct Score {
    // JSON null represents positive infinity (an exactly matching XPSNR frame).
    value: Option<f64>,
    pub(super) frames: u64,
    backend: String,
}

impl Score {
    pub(super) fn value(&self) -> f64 {
        self.value.unwrap_or(f64::INFINITY)
    }

    #[cfg(test)]
    pub(super) fn test(value: f64) -> Self {
        Self {
            value: Some(value),
            frames: 1,
            backend: "test".into(),
        }
    }
}

impl fmt::Display for Score {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let value = self.value();
        write!(f, "{value:.2}")
    }
}

pub(super) fn model_id(metric: Metric) -> Option<String> {
    (metric == Metric::Vmaf).then(|| format!("vmaf_v0.6.1/{:032x}", xxhash_rust::xxh3::xxh3_128(VMAF_MODEL)))
}

fn cuda(worker: &Worker, opts: &Options) -> bool {
    opts.gpu_host.iter().any(|n| n == worker.name())
}

pub(in crate::av1) fn check_worker(worker: &Worker, opts: &Options, cancel: &CancelToken) -> Result<()> {
    let Some(target) = opts.target else { return Ok(()) };
    let filter = match target.metric {
        Metric::Vmaf if cuda(worker, opts) => "libvmaf_cuda",
        Metric::Vmaf => "libvmaf",
        Metric::Xpsnr => "xpsnr",
        Metric::Ssimulacra2 => {
            let script = "command -v ssimulacra2 >/dev/null";
            let mut cmd = match worker {
                Worker::Local => {
                    let mut cmd = Command::new("sh");
                    cmd.args(["-c", script]);
                    cmd
                }
                Worker::Ssh(ssh) => ssh.command(script),
            };
            process::run(&mut cmd, cancel).context("install libjxl's ssimulacra2 on the worker PATH")?;
            return Ok(());
        }
    };
    let out = worker.ffmpeg(opts, &["-hide_banner", "-h", &format!("filter={filter}")], cancel)?;
    ensure!(
        out.combined().contains(&format!("Filter {filter}\n")),
        "FFmpeg does not provide {filter}"
    );
    if cuda(worker, opts) {
        worker
            .ffmpeg(
                opts,
                &[
                    "-hide_banner",
                    "-v",
                    "error",
                    "-init_hw_device",
                    "cuda=xdis",
                    "-f",
                    "lavfi",
                    "-i",
                    "color=size=64x64:d=0.1",
                    "-frames:v",
                    "1",
                    "-f",
                    "null",
                    "-",
                ],
                cancel,
            )
            .context("initialize the tagged worker's CUDA device")?;
    }
    Ok(())
}

fn rank(mut scores: Vec<f64>, percentile: u8, expected: u64, backend: &str) -> Result<Score> {
    ensure!(
        scores.len() as u64 == expected && expected > 0,
        "{backend} measured {} frames, expected {expected}",
        scores.len()
    );
    ensure!(
        scores
            .iter()
            .all(|n| n.is_finite() || (backend == "xpsnr" && *n == f64::INFINITY)),
        "{backend} returned an invalid score"
    );
    scores.sort_unstable_by(f64::total_cmp);
    let index = (u128::from(expected) * u128::from(percentile))
        .div_ceil(100)
        .saturating_sub(1) as usize;
    let value = scores[index];
    Ok(Score {
        value: value.is_finite().then_some(value),
        frames: expected,
        backend: backend.into(),
    })
}

fn vmaf_scores(out: &[u8]) -> Result<Vec<f64>> {
    #[derive(Deserialize)]
    struct Log {
        frames: Vec<LogFrame>,
    }
    #[derive(Deserialize)]
    struct LogFrame {
        metrics: LogMetrics,
    }
    #[derive(Deserialize)]
    struct LogMetrics {
        vmaf: f64,
    }
    let log: Log = serde_json::from_slice(out).context("parse per-frame VMAF log")?;
    Ok(log.frames.into_iter().map(|f| f.metrics.vmaf).collect())
}

fn xpsnr_scores(out: &[u8]) -> Result<Vec<f64>> {
    std::str::from_utf8(out)?
        .lines()
        .filter(|line| line.trim_start().starts_with("n:"))
        .map(|line| {
            let values = line
                .split("XPSNR ")
                .skip(1)
                .map(|field| -> Result<f64> {
                    let (_, value) = field.split_once(':').context("missing XPSNR plane value")?;
                    let value = value
                        .split_whitespace()
                        .next()
                        .context("empty XPSNR score")?
                        .parse::<f64>()?;
                    ensure!(!value.is_nan(), "XPSNR returned NaN");
                    Ok(value)
                })
                .collect::<Result<Vec<_>>>()?;
            values
                .into_iter()
                .min_by(f64::total_cmp)
                .context("XPSNR frame had no plane scores")
        })
        .collect()
}

pub(in crate::av1) fn measure(
    job: &Job,
    worker: &Worker,
    dir: &TaskDir,
    chunk: &ChunkSource,
    encoding: &Encoding,
    probe: bool,
) -> Result<Score> {
    let opts = job.opts;
    let metric = opts.target.expect("measure only with a quality target").metric;
    let ssim = metric == Metric::Ssimulacra2;
    // For SSIMULACRA2 the external image tool needs paired PNGs. Bound those
    // even for a long scene. FFmpeg's native filters score the entire final scene.
    let frames = if ssim {
        chunk.frames.min(PROBE_FRAMES)
    } else {
        chunk.frames
    };
    let offset = (chunk.frames - frames) / 2;
    let timebase = format!("{}/{}", job.plan.rate.den, job.plan.rate.num);
    let start = chunk.trim_start;
    let ref_chain = timeline(
        start,
        start + chunk.frames,
        &timebase,
        encoding.filters.as_deref(),
    );
    let (dist, reference) = if ssim && offset > 0 {
        let select = timeline(offset, offset + frames, &timebase, None);
        (select.clone(), format!("{ref_chain},{select}"))
    } else {
        (timeline(0, chunk.frames, &timebase, None), ref_chain)
    };
    let pix_fmt = job.plan.probe.video.as_ref().unwrap().pix_fmt.as_deref().unwrap();
    let use_cuda = cuda(worker, opts);
    let mut args = vec![
        "-nostdin",
        "-hide_banner",
        "-v",
        "error",
        "-xerror",
        "-y",
        "-filter_complex_threads",
        "1",
    ];
    if use_cuda {
        args.extend(["-init_hw_device", "cuda=xdis", "-filter_hw_device", "xdis"]);
    }
    args.extend([
        "-threads",
        "2",
        "-i",
        "encoded.mkv",
        "-threads",
        "2",
        "-f",
        "concat",
        "-safe",
        "1",
        "-i",
        "input.ffconcat",
    ]);
    let (backend, filter) = match metric {
        Metric::Vmaf => {
            dir.write(VMAF_NAME, VMAF_MODEL)?;
            let name = if use_cuda { "libvmaf_cuda" } else { "libvmaf" };
            let mut filter = format!("{name}=model=path={VMAF_NAME}:log_fmt=json:log_path=/dev/stdout");
            if !use_cuda {
                filter.push_str(&format!(":n_threads={}", opts.cpus_per_task));
            }
            (name, filter)
        }
        Metric::Xpsnr => ("xpsnr", "xpsnr=stats_file=-".into()),
        Metric::Ssimulacra2 => ("ssimulacra2", String::new()),
    };
    let tail = if use_cuda { ",hwupload_cuda" } else { "" };
    let graph = if ssim {
        format!("[0:v]{dist},format=rgb48be[d];[1:v]{reference},format={pix_fmt},format=rgb48be[r]")
    } else {
        format!("[0:v]{dist},format={pix_fmt}{tail}[d];[1:v]{reference},format={pix_fmt}{tail}[r];[d][r]{filter}:shortest=1:repeatlast=0[out]")
    };
    args.extend(["-filter_complex", &graph]);
    if ssim {
        args.extend([
            "-map",
            "[d]",
            "-fps_mode",
            "passthrough",
            "-threads",
            "1",
            "-start_number",
            "1",
            "dist-%05d.png",
            "-map",
            "[r]",
            "-fps_mode",
            "passthrough",
            "-threads",
            "1",
            "-start_number",
            "1",
            "ref-%05d.png",
        ]);
    } else {
        args.extend(["-map", "[out]", "-fps_mode", "passthrough", "-f", "null", "-"]);
    }
    let args: Vec<_> = args.into_iter().map(str::to_owned).collect();
    let out = process::run(&mut dir.ffmpeg(&args)?, job.cancel).with_context(|| {
        format!(
            "measure {backend} on {} {}",
            if probe { "probe" } else { "final scene" },
            chunk.index
        )
    })?;
    let scores = if ssim {
        // Check both sequence lengths before scoring. Globs only see files we created.
        let script = format!(
            "set -e; set -- dist-*.png; [ \"$#\" -eq {frames} ]; set -- ref-*.png; [ \"$#\" -eq {frames} ]; for ref do ssimulacra2 \"$ref\" \"dist-${{ref#ref-}}\"; done"
        );
        let out = process::run_io(&mut dir.shell(&script), job.cancel, Stdio::null(), Stdio::piped())?;
        std::str::from_utf8(&out.stdout)?
            .lines()
            .map(|s| Ok(s.trim().parse::<f64>()?))
            .collect::<Result<_>>()?
    } else if metric == Metric::Vmaf {
        vmaf_scores(&out.stdout)?
    } else {
        xpsnr_scores(&out.stdout)?
    };
    rank(scores, opts.percentile.unwrap_or(5), frames, backend)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_rank_not_mean_and_exact_count() {
        let values = (1..=40).map(f64::from).rev().collect::<Vec<_>>();
        assert_eq!(rank(values.clone(), 5, 40, "vmaf").unwrap().value(), 2.0);
        assert_eq!(rank(values.clone(), 0, 40, "vmaf").unwrap().value(), 1.0);
        assert_eq!(rank(values.clone(), 100, 40, "vmaf").unwrap().value(), 40.0);
        assert!(rank(values, 5, 41, "vmaf").is_err());
    }

    #[test]
    fn xpsnr_uses_weakest_plane_and_keeps_perfect_match_json() {
        let scores = xpsnr_scores(b"n:    1 XPSNR y: 30.2 XPSNR u: inf XPSNR v: 39.3\nn:    2 XPSNR y: inf XPSNR u: inf XPSNR v: inf\n\nXPSNR average, 2 frames y: 33.2").unwrap();
        assert_eq!(scores, [30.2, f64::INFINITY]);
        let perfect = rank(scores, 100, 2, "xpsnr").unwrap();
        let round: Score = serde_json::from_str(&serde_json::to_string(&perfect).unwrap()).unwrap();
        assert_eq!(round.value(), f64::INFINITY);
    }
}
