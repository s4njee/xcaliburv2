//! Extra settings stay within the encoder's numeric controls, not FFmpeg's CLI.
use std::ffi::OsStr;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::{Mutex, TryLockError};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use xx_ops::JobControl;

use crate::process::{Deadline, supervise};
use crate::{Codec, EncodePass, Media, PassMode, Tools, VideoJob, command, run};

const MAX_SAMPLE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Copy)]
enum Value {
    Int(i32, i32),
    Number(f64, f64),
}

impl Value {
    fn valid(self, text: &str) -> bool {
        let decimal = text.strip_prefix('-').unwrap_or(text);
        if decimal.is_empty() || !decimal.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
            return false;
        }
        match self {
            Self::Int(min, max) => text.parse().is_ok_and(|n| (min..=max).contains(&n)),
            Self::Number(min, max) => text.parse().is_ok_and(|n| (min..=max).contains(&n)),
        }
    }

    fn bounds(self) -> String {
        match self {
            Self::Int(0, 1) => "0 or 1".into(),
            Self::Int(min, max) => format!("{min} to {max}"),
            Self::Number(min, max) => format!("{min} to {max}"),
        }
    }
}

type Rules = &'static [(&'static str, Value)];

use Value::{Int, Number};

const SWITCH: Value = Int(0, 1);
const X264: Rules = &[
    ("aq-mode", Int(0, 3)),
    ("aq-strength", Number(0., 3.)),
    ("psy-rd", Number(0., 10.)),
    ("keyint", Int(1, 2500)),
    ("min-keyint", Int(1, 2500)),
    ("scenecut", Int(0, 100)),
    ("rc-lookahead", Int(0, 250)),
    ("bframes", Int(0, 16)),
    ("ref", Int(1, 16)),
];
const X265: Rules = &[
    ("aq-mode", Int(0, 4)),
    ("aq-strength", Number(0., 3.)),
    ("psy-rd", Number(0., 5.)),
    ("psy-rdoq", Number(0., 50.)),
    ("no-sao", SWITCH),
    ("sao", SWITCH),
    ("rd", Int(1, 6)),
    ("rdoq-level", Int(0, 2)),
    ("keyint", Int(1, 2500)),
    ("min-keyint", Int(1, 2500)),
    ("scenecut", Int(0, 100)),
    ("rc-lookahead", Int(0, 250)),
    ("bframes", Int(0, 16)),
    ("ref", Int(1, 16)),
];
const SVT: Rules = &[
    ("film-grain", Int(0, 50)),
    ("film-grain-denoise", SWITCH),
    ("aq-mode", Int(0, 2)),
    ("sharpness", Int(-7, 7)),
    ("enable-tf", SWITCH),
    ("tile-rows", Int(0, 4)),
    ("tile-columns", Int(0, 6)),
];
const VP9: Rules = &[
    ("row-mt", SWITCH),
    ("tile-columns", Int(0, 6)),
    ("tile-rows", Int(0, 2)),
    ("sharpness", Int(0, 7)),
    ("aq-mode", Int(0, 4)),
    ("lag-in-frames", Int(0, 25)),
    ("static-thresh", Int(0, 1000)),
];
const VAAPI: Rules = &[
    ("async_depth", Int(1, 64)),
    ("b_depth", Int(1, 8)),
    ("low_power", SWITCH),
];
const NVENC: Rules = &[
    ("spatial-aq", SWITCH),
    ("temporal-aq", SWITCH),
    ("aq-strength", Int(1, 15)),
    ("rc-lookahead", Int(0, 32)),
];

impl Codec {
    fn extra_rules(self) -> Rules {
        match self {
            Self::H264 => X264,
            Self::Hevc | Self::Hevc10 => X265,
            Self::Av1 | Self::Av1Ten => SVT,
            Self::Vp9 => VP9,
            c if Self::VAAPI.contains(&c) => VAAPI,
            c if Self::NVENC.contains(&c) => NVENC,
            _ => &[],
        }
    }

    pub fn extra_keys(self) -> impl Iterator<Item = &'static str> {
        self.extra_rules().iter().map(|&(key, _)| key)
    }

    pub fn extra_example(self) -> &'static str {
        match self {
            Self::H264 => "aq-mode=3:psy-rd=1.0",
            Self::Hevc | Self::Hevc10 => "aq-mode=3:psy-rd=2.0:no-sao=1",
            Self::Av1 | Self::Av1Ten => "film-grain=5:sharpness=2",
            Self::Vp9 => "row-mt=1:tile-columns=1",
            c if Self::VAAPI.contains(&c) => "async_depth=2",
            c if Self::NVENC.contains(&c) => "spatial-aq=1:aq-strength=8",
            _ => "",
        }
    }

    pub fn check_extra_options(self, text: &str) -> Result<()> {
        Extras::parse(self, text).map(|_| ())
    }
}

#[derive(Default)]
pub(crate) struct Extras<'a>(pub Vec<(&'static str, &'a str)>);

impl<'a> Extras<'a> {
    pub fn parse(codec: Codec, text: &'a str) -> Result<Self> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(Self::default());
        }
        ensure!(
            text.len() <= 1024,
            "Extra options can be at most 1024 bytes"
        );
        let rules = codec.extra_rules();
        ensure!(
            !rules.is_empty(),
            "{} does not offer extra options",
            codec.label()
        );
        let mut args: Vec<(&str, &str)> = Vec::new();
        for pair in text.split(':') {
            ensure!(args.len() < 16, "Set at most 16 extra options");
            let (key, value) = pair
                .split_once('=')
                .context("Use key=value pairs separated by colons")?;
            let key = key.trim();
            let value = value.trim();
            ensure!(!key.is_empty(), "Enter an option name before =");
            let Some(&(key, rule)) = rules.iter().find(|&&(allowed, _)| allowed == key) else {
                bail!(
                    "{} does not offer “{}” as an extra option",
                    codec.label(),
                    clean(key, 64)
                );
            };
            ensure!(!value.is_empty(), "Enter a value for {key}");
            let same =
                |s: &str| s == key || matches!((s, key), ("sao", "no-sao") | ("no-sao", "sao"));
            ensure!(
                !args.iter().any(|&(prior, _)| same(prior)),
                "Set {key} only once"
            );
            ensure!(rule.valid(value), "{key} must be {}", rule.bounds());
            args.push((key, value));
        }
        Ok(Self(args))
    }
}

fn clean(value: &str, len: usize) -> String {
    value
        .chars()
        .filter(|c| !c.is_control())
        .take(len)
        .collect()
}

impl VideoJob {
    pub fn has_extra_options(&self) -> bool {
        !self.extra_options.trim().is_empty()
    }

    /// Only retain settings that can affect the validation frame. Output names and
    /// stream rows do not make the editor repeat an otherwise identical test.
    pub fn extra_validation_job(&self) -> Self {
        let mut test = self.clone();
        test.audio = false;
        test.audio_tracks = None;
        test.audio_codec = Default::default();
        test.audio_kbps = None;
        test.audio_passthrough = Default::default();
        test.output = Default::default();
        test.subtitles.clear();
        test.metadata = None;
        test.keep_metadata = false;
        test.faststart = false;
        test.passes = PassMode::Single;
        test
    }
}

fn native_diagnostic(stderr: &str, failed: bool) -> Option<String> {
    // Some native wrappers log a rejected parameter but return exit 0, then
    // encode with a default. Treat that as a rejection rather than validation.
    let reason = stderr.lines().find(|line| {
        let lower = line.to_ascii_lowercase();
        [
            "[error]",
            "[err]",
            "error parsing option",
            "unknown option",
            "invalid value",
            "invalid quality level",
            "unrecognized option",
            "bad value for",
        ]
        .iter()
        .any(|needle| lower.contains(needle))
    });
    reason
        .or_else(|| failed.then(|| stderr.lines().next()).flatten())
        .map(|line| clean(line.trim(), 300))
        .filter(|line| !line.is_empty())
}

/// Opens the actual selected encoder at the planned settings and muxes one
/// video frame in private scratch space. No name, audio or text metadata reaches
/// the user's destination, and no first- or second-pass stats are consumed.
pub fn validate_video_extras(
    tools: &Tools,
    path: &Path,
    media: &Media,
    job: &VideoJob,
    control: &JobControl,
) -> Result<()> {
    let parsed = Extras::parse(job.codec, &job.extra_options)?;
    if parsed.0.is_empty() {
        return Ok(());
    }
    static VALIDATING: Mutex<()> = Mutex::new(());
    let _slot = loop {
        control.check()?;
        match VALIDATING.try_lock() {
            Ok(lock) => break lock,
            Err(TryLockError::Poisoned(error)) => break error.into_inner(),
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(30)),
        }
    };
    let ffmpeg = tools
        .ffmpeg
        .as_ref()
        .context("Install FFmpeg to test extra options")?;
    let path = std::path::absolute(path)?;
    let before = fs::metadata(&path)?;
    ensure!(
        before.is_file(),
        "Extra options need a regular video source"
    );
    let test = job.extra_validation_job();
    let extras = command::VideoExtras {
        crop: run::measure_crop(tools, &test, media, &path, control)?,
        ..Default::default()
    };
    let stage = tempfile::Builder::new().prefix("xx-validate-").tempdir()?;
    let name = OsStr::new("sample");
    let mut argv = command::ffmpeg(&test, media, &path, name, &extras, EncodePass::Single)?;
    let insert = argv.len() - 1;
    argv.splice(
        insert..insert,
        [
            "-frames:v".into(),
            "1".into(),
            "-fs".into(),
            MAX_SAMPLE_BYTES.to_string().into(),
        ],
    );
    let mut frames = 0u64;
    let capture = supervise(
        Command::new(ffmpeg).args(argv).current_dir(stage.path()),
        control,
        Deadline::Wall(Duration::from_secs(20)),
        true,
        |line| {
            if let Some(count) = line
                .strip_prefix("frame=")
                .and_then(|n| n.trim().parse().ok())
            {
                frames = frames.max(count);
            }
            false
        },
    )?;
    if let Some(message) = native_diagnostic(&capture.stderr, !capture.status.success()) {
        bail!("{message}");
    }
    ensure!(
        capture.status.success(),
        "Encoder test ended with {}",
        capture.status
    );
    ensure!(
        frames == 1,
        "The selected range did not produce a test frame"
    );
    let output = stage.path().join(name).metadata()?;
    ensure!(
        output.is_file() && (1..MAX_SAMPLE_BYTES).contains(&output.len()),
        "The one-frame test did not produce a usable sample"
    );
    ensure!(
        run::same_source(&before, &fs::metadata(&path)?),
        "The source changed during the encoder test"
    );
    Ok(())
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn only_supported_numeric_encoder_keys_reach_ffmpeg() {
        let allowed = Extras::parse(Codec::Hevc, " aq-mode = 3 : psy-rd=2.0:no-sao=1 ").unwrap();
        assert_eq!(
            allowed.0,
            [("aq-mode", "3"), ("psy-rd", "2.0"), ("no-sao", "1")]
        );
        for text in [
            "psy-rd",
            "psy-rd=",
            "psy-rd=3e0",
            "psy-rd=NaN",
            "aq-mode=3:aq-mode=1",
            "sao=1:no-sao=1",
            "level-idc=20",
            "pix_fmt=1",
            "pass=1",
            "slow-firstpass=0",
            "stats=1",
            "csv=9",
            "analysis-save=1",
            "output=8",
            "protocol_whitelist=1",
            "psy-rd=$(touch /tmp/leak)",
            "aq-mode=2\n-y",
            "no-sao=1\\:stats=7",
            "psy-rd=3;2",
            "-aq-mode=3",
            "aq-mode=1::psy-rd=2",
        ] {
            assert!(Extras::parse(Codec::Hevc, text).is_err(), "{text:?}");
        }
        assert!(Extras::parse(Codec::Copy, "aq-mode=2").is_err());
        assert!(Extras::parse(Codec::Hevc, "no-sao=2").is_err());
        assert!(Extras::parse(Codec::H264, "aq-mode=4").is_err());
        assert!(Extras::parse(Codec::Vp9, "row-mt=1:tile-columns=2").is_ok());
        assert!(Extras::parse(Codec::VaapiH264, "async_depth=2").is_ok());
    }

    #[test]
    fn considers_native_rejection_an_error_even_if_ffmpeg_exits_successfully() {
        let stderr = "Svt[info]: init\n[libsvtav1 @ 0x1] Error parsing option sharpness: 8.\nSvt[warn]: preset changed";
        assert_eq!(
            native_diagnostic(stderr, false).as_deref(),
            Some("[libsvtav1 @ 0x1] Error parsing option sharpness: 8.")
        );
        assert!(
            native_diagnostic(
                "Svt[warn]: default quality\nx265 [info]: encoded 1 frames",
                false
            )
            .is_none()
        );
    }

    #[cfg(unix)]
    #[test]
    fn cancellation_removes_the_private_validation_stage() {
        let test = tempfile::tempdir().unwrap();
        let idle = test.path().join("mock-ffmpeg");
        let source = test.path().join("source.mkv");
        let marker = test.path().join("stage");
        fs::write(&source, b"original").unwrap();
        Tools::test_program(
            &idle,
            "#!/bin/sh\n/bin/pwd > \"$0.stage\"\nexec /bin/sleep 30\n",
        );
        // The path is passed as the worker executable, not interpolated in the script.
        let started = idle.with_extension("stage");
        let tools = Tools::test_video(idle, marker);
        let media = Media {
            dimensions: Some((320, 180)),
            ..Default::default()
        };
        let job = VideoJob {
            extra_options: "aq-mode=2".into(),
            ..Default::default()
        };
        let control = JobControl::default();
        let stop = control.clone();
        let result = std::thread::scope(|scope| {
            let thread =
                scope.spawn(|| validate_video_extras(&tools, &source, &media, &job, &stop));
            let deadline = std::time::Instant::now() + Duration::from_secs(20);
            let stage = loop {
                if let Ok(path) = fs::read_to_string(&started)
                    && !path.trim().is_empty()
                {
                    break Some(path);
                }
                // It ended without starting the tool, or the machine is very busy.
                if thread.is_finished() || std::time::Instant::now() >= deadline {
                    break None;
                }
                std::thread::sleep(Duration::from_millis(15));
            };
            control.cancel();
            (stage, thread.join().unwrap())
        });
        let (stage, result) = result;
        let error = result.unwrap_err();
        let stage = stage.unwrap_or_else(|| panic!("the validation process started: {error:#}"));
        assert!(!Path::new(stage.trim()).exists());
        assert_eq!(fs::read(source).unwrap(), b"original");
    }
}
