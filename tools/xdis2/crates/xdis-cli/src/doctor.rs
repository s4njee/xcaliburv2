use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, ensure};
use x_term::exit;
use xdis_core::{Settings, Tools};
use xdis_pipeline::{
    ResolvedTools,
    plan::{TitlePlan, plan_file},
    tools::expand,
};

use crate::cli::Env;

#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// Fleet host names [default: all]
    hosts: Vec<String>,
    /// Report checks as JSON
    #[arg(long)]
    json: bool,
    /// Coordinator scratch directory
    #[arg(long, value_name = "DIR")]
    scratch: Option<PathBuf>,
}

/// How to check: see [`xdis_fleet::doctor::Options`].
#[derive(Default)]
pub(crate) struct How {
    pub scratch: Option<PathBuf>,
    pub fleet: Option<x_hosts::Hosts>,
    pub strict: bool,
}

pub(crate) fn check(
    env: &Env,
    hosts: &[String],
    how: How,
    on_check: &dyn Fn(&str, &xdis_fleet::doctor::Check),
) -> Result<Vec<xdis_fleet::doctor::HostReport>> {
    let scratch = how
        .scratch
        .or_else(|| env.config.fleet.coordinator_scratch.clone())
        .or_else(|| env.cache())
        .context("no coordinator scratch directory; pass --scratch")?;
    let scratch = std::path::absolute(expand(&scratch.to_string_lossy()))?;
    let work = tempfile::Builder::new()
        .prefix("xdis2-doctor-sample-")
        .tempdir()?;
    let source = work.path().join("sample.mkv");
    let tools = ResolvedTools::resolve(&env.config.tools);
    make_sample(&tools, &source)?;
    let mut settings = Settings::default();
    settings.video.crf = 36;
    settings.video.preset = 11;
    settings.video.lp = 2;
    let version = tools.ffmpeg_version()?;
    let sample = plan_file(
        &tools,
        &source,
        &TitlePlan {
            title: "xdis2 diagnostic",
            output_dir: work.path(),
            settings: &settings,
            output_names: &BTreeMap::new(),
            names: &BTreeMap::new(),
            ffmpeg_version: &version,
            probe_cache: None,
            tools: &Tools::default(),
        },
    )
    .context("plan the diagnostic sample")?
    .spec;
    let runtime = tools
        .runtime
        .as_deref()
        .map(crate::runtime::fingerprint)
        .transpose()?;
    xdis_fleet::doctor::run(
        xdis_fleet::doctor::Options {
            executable: &std::env::current_exe()?,
            config: &std::path::absolute(&env.config_path)?,
            scratch: &scratch,
            runtime_fingerprint: runtime.as_deref(),
            hosts,
            fleet: how.fleet,
            strict: how.strict,
            on_check,
        },
        &tools,
        &sample,
    )
}

pub(crate) fn run(env: &Env, args: Args) -> Result<i32> {
    let how = How {
        scratch: args.scratch,
        ..How::default()
    };
    let reports = check(env, &args.hosts, how, &|_, _| {})?;
    if args.json {
        println!("{}", serde_json::to_string(&reports)?);
    } else {
        print!("{}", shown(&reports));
    }
    Ok(
        if reports
            .iter()
            .flat_map(|host| &host.checks)
            .all(|check| check.ok)
        {
            exit::OK
        } else {
            exit::PARTIAL
        },
    )
}

fn shown(reports: &[xdis_fleet::doctor::HostReport]) -> String {
    let mut text = String::new();
    for host in reports {
        text += &format!("{}\n", host.host);
        for check in &host.checks {
            let status = if check.ok { "ok" } else { "failed" };
            text += &format!("  {} {status} · {}\n", check.name, check.detail);
        }
    }
    text
}

fn make_sample(tools: &ResolvedTools, source: &Path) -> Result<()> {
    let output = Command::new(&tools.ffmpeg)
        .args([
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x240:rate=50",
            "-vf",
            "tinterlace=mode=interleave_top",
            "-frames:v",
            "50",
            "-an",
            "-c:v",
            "libx264",
            "-threads",
            "2",
            "-flags",
            "+ilme+ildct",
            "-field_order",
            "tt",
            "-x264-params",
            "tff=1",
        ])
        .arg(source)
        .output()
        .context("run FFmpeg for the diagnostic sample; check [tools] ffmpeg")?;
    ensure!(
        output.status.success(),
        "cannot generate the diagnostic sample; check FFmpeg and libx264: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use xdis_fleet::doctor::{Check, HostReport};

    #[test]
    fn the_guide_shows_what_doctor_says() {
        let host = |name: &str, checks: &[(&'static str, bool, &str)]| HostReport {
            host: name.into(),
            checks: checks
                .iter()
                .map(|&(name, ok, detail)| Check {
                    name,
                    ok,
                    detail: detail.into(),
                })
                .collect(),
        };
        let build = "0.1.0+03e550162cac662a5afd28b36c2ddfa0 (x86_64-linux)";
        let reports = [
            host(
                "workstation1",
                &[
                    ("reachable", true, "Linux x86_64"),
                    ("agent", true, build),
                    ("runtime", true, "a0a4849a1334d941"),
                    ("FFmpeg", true, "n8.0"),
                    (
                        "scratch",
                        true,
                        "753016750080 bytes free at /fast-disk/xdis2",
                    ),
                    ("push", true, "48211 checked bytes"),
                    ("encode", true, "100 checked AV1 frames"),
                    ("pull", true, "90536 verified bytes and 100 AV1 frames"),
                ],
            ),
            host(
                "workstation2",
                &[(
                    "reachable",
                    false,
                    "ssh: connect to host workstation2 port 22: No route to host",
                )],
            ),
        ];
        crate::pages::assert_shown("docs/guides/machines.md", "doctor", &shown(&reports));
    }
}
