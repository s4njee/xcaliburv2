//! A task sees the same filenames and FFmpeg argv on either architecture.
use std::fs::{self, File};
use std::io::{Seek, Write};
use std::process::{Command, Stdio};

use anyhow::{ensure, Result};

use super::*;

pub(super) struct TaskDir<'a> {
    job: &'a Job<'a>,
    local: tempfile::TempDir,
    ssh: Option<(&'a remote::Ssh, String)>,
}

impl<'a> TaskDir<'a> {
    pub(super) fn stage(job: &'a Job<'a>, worker: &'a Worker, chunk: &ChunkSource) -> Result<Self> {
        let mut dir = Self {
            job,
            local: tempfile::tempdir_in(job.parts)?,
            ssh: None,
        };
        if let Worker::Ssh(ssh) = worker {
            let prefix = "/tmp/xdis-av1.";
            let path = ssh
                .run("umask 077; mktemp -d /tmp/xdis-av1.XXXXXXXX", job.cancel)
                .map_err(anyhow::Error::msg)?;
            let path = path.trim();
            ensure!(
                path.strip_prefix(prefix)
                    .is_some_and(|t| t.len() == 8 && t.bytes().all(|b| b.is_ascii_alphanumeric())),
                "unexpected scratch path from SSH worker"
            );
            dir.ssh = Some((ssh, remote::sh_quote(path)));
        }
        for i in chunk.segments() {
            let name = job.plan.layout.segments[i as usize].file_name();
            let source = job.source_parts.join(&name);
            if dir.ssh.is_some() {
                dir.upload(&name, File::open(source)?)?;
            } else {
                fs::hard_link(source, dir.local.path().join(name))?;
            }
        }
        dir.write("input.ffconcat", job.plan.layout.concat_list(chunk).as_bytes())?;
        Ok(dir)
    }

    fn upload(&self, name: &str, file: File) -> Result<()> {
        let (ssh, path) = self.ssh.as_ref().expect("upload only over SSH");
        process::run_io(
            &mut ssh.command(&format!("cd {path} && cat > {}", remote::sh_quote(name))),
            self.job.cancel,
            file.into(),
            Stdio::null(),
        )?;
        Ok(())
    }

    pub(super) fn write(&self, name: &str, bytes: &[u8]) -> Result<()> {
        if self.ssh.is_some() {
            let mut file = tempfile::tempfile()?;
            file.write_all(bytes)?;
            file.rewind()?;
            self.upload(name, file)?;
        } else {
            fs::write(self.local.path().join(name), bytes)?;
        }
        Ok(())
    }

    fn remote_ffmpeg(&self, path: &str, args: &[String]) -> String {
        let mut script = format!("cd {path} && {}", remote::sh_path(&self.job.opts.remote_ffmpeg));
        for arg in args {
            script.push(' ');
            script.push_str(&remote::sh_quote(arg));
        }
        script
    }

    pub(super) fn ffmpeg(&self, args: &[String]) -> Result<Command> {
        if let Some((ssh, path)) = &self.ssh {
            Ok(ssh.command(&self.remote_ffmpeg(path, args)))
        } else {
            let ffmpeg = &self.job.opts.ffmpeg;
            let exe = if !ffmpeg.is_absolute() && ffmpeg.components().count() > 1 {
                std::env::current_dir()?.join(ffmpeg)
            } else {
                ffmpeg.clone()
            };
            let mut cmd = Command::new(exe);
            cmd.current_dir(self.local.path()).args(args);
            Ok(cmd)
        }
    }

    pub(super) fn shell(&self, script: &str) -> Command {
        if let Some((ssh, path)) = &self.ssh {
            ssh.command(&format!("cd {path} && {script}"))
        } else {
            let mut cmd = Command::new("sh");
            cmd.current_dir(self.local.path()).args(["-c", script]);
            cmd
        }
    }

    pub(super) fn encode_and_pull(
        &self,
        args: &[String],
        observer: &Observer,
        measure: impl FnOnce() -> Result<Option<quality::Score>>,
        measured: bool,
    ) -> Result<(PathBuf, Option<quality::Score>, Option<String>)> {
        let encoded = self.local.path().join("encoded.mkv");
        if let Some((ssh, path)) = self.ssh.as_ref().filter(|_| !measured) {
            let mut script = self.remote_ffmpeg(path, args);
            script.push_str(&format!(
                " && printf '%s\\n' {} >&2 && cat encoded.mkv",
                remote::sh_quote(progress::PULL_MARKER)
            ));
            let result = process::run_observed(
                &mut ssh.command(&script),
                self.job.cancel,
                File::create_new(&encoded)?.into(),
                observer.tap(),
            )?;
            return Ok((encoded, None, svt_version(&result.stderr)));
        }
        let result = process::run_observed(
            &mut self.ffmpeg(args)?,
            self.job.cancel,
            Stdio::null(),
            observer.tap(),
        )?;
        let score = measure()?;
        if let Some((ssh, path)) = &self.ssh {
            observer.stage(ChunkPhase::Pulling);
            process::run_io(
                &mut ssh.command(&format!("cd {path} && cat encoded.mkv")),
                self.job.cancel,
                Stdio::null(),
                File::create_new(&encoded)?.into(),
            )?;
        }
        Ok((encoded, score, svt_version(&result.stderr)))
    }
}

impl Drop for TaskDir<'_> {
    fn drop(&mut self) {
        if let Some((ssh, path)) = &self.ssh {
            // The name came from mktemp and was validated before use. This also removes
            // metric logs and PNGs left by an interrupted task, without following symlinks.
            let _ = ssh.run(&format!("rm -rf -- {path}"), &CancelToken::new());
        }
    }
}
