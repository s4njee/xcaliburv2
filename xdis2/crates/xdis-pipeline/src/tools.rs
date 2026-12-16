//! Where each tool is. A tool set in `[tools]` is used as written (`~/` expanded). Otherwise the
//! runtime bundle is looked in (`bin/`, or legacy's `tools/` and `ocr-venv/`), then `PATH`.

use std::path::{Path, PathBuf};
use std::process::Command;

use xdis_core::Tools;

#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    #[error("could not run {tool}: {source}")]
    Spawn {
        tool: String,
        source: std::io::Error,
    },
    #[error("{tool}: {message}")]
    Output { tool: String, message: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedTools {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
    pub vspipe: PathBuf,
    pub ocr_python: PathBuf,
    /// Passed to frames.vpy, which loads `plugins/*.so` and `python/` from it.
    pub runtime: Option<PathBuf>,
    pub tessdata: Option<PathBuf>,
}

/// `~/x` to `$HOME/x`.
pub fn expand(path: &str) -> PathBuf {
    match (path.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => Path::new(&home).join(rest),
        _ => PathBuf::from(path),
    }
}

pub fn default_runtime() -> PathBuf {
    match std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
    {
        Some(data) => data.join("xdis-runtime"),
        None => expand("~/.local/share/xdis-runtime"),
    }
}

impl ResolvedTools {
    pub fn resolve(tools: &Tools) -> ResolvedTools {
        let runtime = tools.runtime.as_deref().map(expand).or_else(|| {
            let path = default_runtime();
            path.is_dir().then_some(path)
        });
        Self::with_runtime(tools, runtime)
    }

    pub fn with_runtime(tools: &Tools, runtime: Option<PathBuf>) -> ResolvedTools {
        let runtime = runtime.map(|path| path.canonicalize().unwrap_or(path));
        let find = |set: &Option<String>, places: &[&str], name: &str| -> PathBuf {
            if let Some(p) = set {
                return expand(p);
            }
            if let Some(root) = &runtime {
                for place in places {
                    let p = root.join(place);
                    if p.is_file() {
                        return p;
                    }
                }
            }
            PathBuf::from(name)
        };
        ResolvedTools {
            ffmpeg: find(&tools.ffmpeg, &["bin/ffmpeg", "tools/ffmpeg"], "ffmpeg"),
            ffprobe: find(&tools.ffprobe, &["bin/ffprobe", "tools/ffprobe"], "ffprobe"),
            vspipe: find(&tools.vspipe, &["bin/vspipe"], "vspipe"),
            ocr_python: find(&tools.ocr_python, &["ocr-venv/bin/python"], "python3"),
            tessdata: tools.tessdata.as_deref().map(expand),
            runtime,
        }
    }

    /// The word after `ffmpeg version`: every host working on a job must report the same.
    pub fn ffmpeg_version(&self) -> Result<String, ToolError> {
        let tool = self.ffmpeg.display().to_string();
        let out = Command::new(&self.ffmpeg)
            .arg("-version")
            .output()
            .map_err(|source| ToolError::Spawn {
                tool: tool.clone(),
                source,
            })?;
        let text = String::from_utf8_lossy(&out.stdout);
        let words: Vec<&str> = text
            .lines()
            .next()
            .unwrap_or("")
            .split_whitespace()
            .collect();
        match words[..] {
            ["ffmpeg", "version", v, ..] if out.status.success() => Ok(v.to_string()),
            _ => Err(ToolError::Output {
                tool,
                message: "unexpected -version output".into(),
            }),
        }
    }
}
