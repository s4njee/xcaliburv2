//! Plays finished files through, here and on the workers, to find damage (backlog.md G22.1).

use std::fs::File;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use anyhow::{Context, Result, ensure};
use xdis_pipeline::ResolvedTools;

use crate::deploy::{Machine, run};

/// Every frame and all sound, as fast as it goes. Repeated or left out frames would hide damage.
const DECODE: &str =
    "-map 0:V:0 -map 0:a? -fps_mode passthrough -progress pipe:1 -nostats -f null -";

/// Something that decodes files.
pub enum Player {
    Here(ResolvedTools),
    There {
        machine: Box<Machine>,
        ffmpeg: String,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum Played {
    /// The number of frames, when nothing was wrong.
    Frames(u64),
    Damaged(String),
    /// The machine is away, which says nothing about the file.
    Away(String),
}

impl Player {
    /// The machine must have FFmpeg, in the runtime or on its PATH.
    pub fn there(machine: Machine) -> Result<Self> {
        let out = run(
            machine.ssh(),
            &format!(
                r#"runtime={}
for tool in "$runtime/bin/ffmpeg" "$runtime/tools/ffmpeg" "$(command -v ffmpeg)"; do
    if [ -x "$tool" ]; then printf '%s\n' "$tool"; exit 0; fi
done
printf 'no ffmpeg\n' >&2
exit 1
"#,
                machine.runtime_path()
            ),
        )?;
        let ffmpeg = out.trim_end_matches('\n').to_owned();
        ensure!(ffmpeg.starts_with('/'), "{} has no ffmpeg", machine.name);
        Ok(Self::There {
            machine: Box::new(machine),
            ffmpeg,
        })
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Here(_) => "this machine",
            Self::There { machine, .. } => &machine.name,
        }
    }

    /// Sends the file to a worker as it is decoded, so that nothing stays there.
    pub fn play(&self, file: &Path) -> Result<Played> {
        let output = match self {
            Self::Here(tools) => Command::new("nice")
                .args(["-n", "10"])
                .arg(&tools.ffmpeg)
                .args(["-nostdin", "-hide_banner", "-v", "error", "-i"])
                .arg(file)
                .args(DECODE.split(' '))
                .stdin(Stdio::null())
                .output()
                .context("start ffmpeg")?,
            Self::There { machine, ffmpeg } => machine
                .ssh()
                .command(&format!(
                    "exec nice -n 10 {} -hide_banner -v error -i pipe:0 {}",
                    x_hosts::ssh::sh_quote(ffmpeg),
                    DECODE.replace("0:a?", "'0:a?'")
                ))
                .stdin(File::open(file).with_context(|| file.display().to_string())?)
                .output()
                .with_context(|| format!("start SSH to {}", machine.name))?,
        };
        let remote = matches!(self, Self::There { .. });
        Ok(read(&output, remote))
    }
}

fn read(output: &Output, remote: bool) -> Played {
    let errors = String::from_utf8_lossy(&output.stderr);
    // The first line says what broke; the rest often follows from it.
    let first = errors.lines().find(|line| !line.trim().is_empty());
    let said = |fallback: String| first.map_or(fallback, |line| line.trim().to_owned());
    // SSH's own failure, and a stop by a signal, are not the file's.
    if output
        .status
        .code()
        .is_none_or(|code| remote && code >= 128)
    {
        return Played::Away(said(format!("stopped with {}", output.status)));
    }
    if !output.status.success() || first.is_some() {
        return Played::Damaged(said(format!("ffmpeg exited with {}", output.status)));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let ended = text.lines().any(|line| line == "progress=end");
    let frames = text
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix("frame=")?.trim().parse().ok());
    match frames.filter(|_| ended) {
        Some(frames) => Played::Frames(frames),
        None => Played::Damaged("ffmpeg did not say how many frames it read".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;
    use std::process::ExitStatus;

    #[test]
    fn a_lost_connection_is_not_damage() {
        let output = |raw, stdout: &str, stderr: &str| Output {
            status: ExitStatus::from_raw(raw),
            stdout: stdout.into(),
            stderr: stderr.into(),
        };
        let whole = "frame=10\nprogress=continue\nframe=  24\nprogress=end\n";
        assert_eq!(read(&output(0, whole, ""), true), Played::Frames(24));
        assert!(matches!(
            read(&output(0, whole, "corrupt\nmore"), true),
            Played::Damaged(why) if why == "corrupt"
        ));
        assert!(matches!(
            read(&output(0, "frame=10\n", ""), false),
            Played::Damaged(_)
        ));
        assert!(matches!(
            read(&output(255 << 8, "", "closed"), true),
            Played::Away(_)
        ));
        assert!(matches!(
            read(&output(255 << 8, "", ""), false),
            Played::Damaged(_)
        ));
        assert!(matches!(read(&output(9, "", ""), false), Played::Away(_)));
    }
}
