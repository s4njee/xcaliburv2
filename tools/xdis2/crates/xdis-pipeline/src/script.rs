//! A profile's own VapourSynth script (backlog.md G21.5). It runs after the frame source, gets the
//! whole source as `clip`, and changes that variable. Its text is part of the job.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use xdis_core::Decision;

use crate::check;
use crate::layout::Layout;
use crate::tools::{ResolvedTools, expand};

/// The frame source with the script after it.
fn whole(source: &str, script: &str) -> String {
    format!("{source}\n{script}\nclip.set_output()\n")
}

impl Layout {
    /// The frame source of the encoder: with the profile's script, if it has one.
    pub fn picture_vpy(&self, decision: &Decision) -> PathBuf {
        match &decision.script {
            Some(script) => {
                let hash = xdis_core::hash_hex(whole(crate::FRAMES_VPY, script).as_bytes());
                self.runtime().join(format!("script-{}.vpy", &hash[..16]))
            }
            None => self.frames_vpy(),
        }
    }

    /// Writes that file if it is not there.
    pub fn install_picture(&self, decision: &Decision) -> std::io::Result<()> {
        let path = self.picture_vpy(decision);
        match &decision.script {
            Some(script) if !path.exists() => {
                let text = whole(crate::FRAMES_VPY, script);
                crate::files::write_atomic(&path, text.as_bytes())
            }
            _ => Ok(()),
        }
    }
}

/// Reads the script and runs it on an empty clip like the source, which takes no time. It must keep
/// the number of frames, their rate and their size.
pub(crate) fn read(
    tools: &ResolvedTools,
    path: &str,
    decision: &Decision,
    ten_bits: bool,
) -> Result<String, String> {
    let shown = expand(path);
    if !shown.is_absolute() {
        return Err(format!(
            "video.script must be an absolute path or start with ~, not {path:?}"
        ));
    }
    let script = std::fs::read_to_string(&shown)
        .map_err(|error| format!("video.script {}: {error}", shown.display()))?;
    let out = run(tools, &script, decision, ten_bits)
        .map_err(|error| format!("video.script {}: {error}", shown.display()))?;
    let info = check::vspipe_info(&out).ok_or_else(|| format!("vspipe --info said {out:?}"))?;
    let size = (field(&out, "Width"), field(&out, "Height"));
    let wanted = (Some(decision.width), Some(decision.height));
    if info.0 != decision.frames || !info.1.close_to(decision.rate) || size != wanted {
        let number = |n: Option<u32>| n.map_or("?".into(), |n| n.to_string());
        return Err(format!(
            "video.script {} makes {} frames of {}x{} at {} from {} of {}x{} at {}; it must keep \
             them (video.height and video.crop change the size)",
            shown.display(),
            info.0,
            number(size.0),
            number(size.1),
            info.1,
            decision.frames,
            decision.width,
            decision.height,
            decision.rate,
        ));
    }
    Ok(script)
}

fn field(out: &str, name: &str) -> Option<u32> {
    let line = out.lines().find_map(|line| line.strip_prefix(name))?;
    line.strip_prefix(':')?.trim().parse().ok()
}

fn run(
    tools: &ResolvedTools,
    script: &str,
    d: &Decision,
    ten_bits: bool,
) -> std::io::Result<String> {
    let (head, _) = crate::FRAMES_VPY
        .split_once("clip = vs.core.bs.VideoSource")
        .expect("the frame source opens a video");
    let blank = format!(
        "clip = vs.core.std.BlankClip(width={}, height={}, format=vs.{}, length={}, fpsnum={}, \
         fpsden={})",
        d.width,
        d.height,
        if ten_bits { "YUV420P10" } else { "YUV420P8" },
        d.frames,
        d.rate.num,
        d.rate.den
    );
    let mut file = tempfile::Builder::new()
        .prefix("xdis2-script-")
        .suffix(".vpy")
        .tempfile()?;
    file.write_all(whole(&format!("{head}{blank}"), script).as_bytes())?;
    let mut runtime = std::ffi::OsString::from("runtime=");
    runtime.push(tools.runtime.as_deref().unwrap_or(Path::new("")));
    let done = Command::new(&tools.vspipe)
        .arg("--arg")
        .arg(runtime)
        .arg("--info")
        .arg(file.path())
        .arg("-")
        .stdin(Stdio::null())
        .output()?;
    if !done.status.success() {
        let error = String::from_utf8_lossy(&done.stderr);
        let mut lines = error.lines().filter(|line| !line.trim().is_empty());
        let last = lines.next_back().unwrap_or("vspipe failed").trim();
        return Err(std::io::Error::other(last.to_owned()));
    }
    Ok(String::from_utf8_lossy(&done.stdout).into_owned())
}
