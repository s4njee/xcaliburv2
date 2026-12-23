use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::SyncSender;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use tempfile::TempDir;
use x_hosts::{
    Host,
    ssh::{Ssh, sh_quote, sh_quote_os},
};
use xdis::fingerprint::{self, Fingerprint, MISSING};

use crate::output::Event;
use crate::process::{self, CONTROL_TIMEOUT, Control, INTERRUPTED};

pub enum Work<'a> {
    Exec {
        argv: &'a [OsString],
        stage: Option<&'a Stage>,
    },
    Check(&'a [String]),
}

#[derive(Default)]
pub struct ResultData {
    pub code: i32,
    pub spool: Option<File>,
    pub fingerprint: Option<Fingerprint>,
    pub problems: Vec<String>,
}

pub struct Stage {
    source: TempDir,
    names: Vec<OsString>,
}

impl Stage {
    pub fn new(root: &Path, paths: &[PathBuf]) -> Result<Self> {
        let source = tempfile::Builder::new()
            .prefix("inputs-")
            .tempdir_in(root)?;
        let mut names = Vec::with_capacity(paths.len());
        let mut seen = BTreeSet::new();
        for path in paths {
            let name = path
                .file_name()
                .with_context(|| format!("invalid input file {path:?}"))?;
            ensure!(seen.insert(name), "duplicate --put basename {name:?}");
            copy_file(path, &source.path().join(name))
                .with_context(|| format!("stage {path:?}"))?;
            names.push(name.to_owned());
        }
        Ok(Self { source, names })
    }

    fn copy_to(&self, directory: &Path) -> Result<()> {
        for name in &self.names {
            copy_file(&self.source.path().join(name), &directory.join(name))
                .with_context(|| format!("copy {name:?} to local scratch"))?;
        }
        Ok(())
    }

    fn push(&self, ssh: &Ssh, scratch: &str, host: &Host, control: &Control) -> xs_engine::Report {
        let mut src = self.source.path().as_os_str().to_owned();
        src.push("/");
        let dest = format!("{}:{scratch}/", transfer_host(&ssh.host));
        let mut transfer = xs_engine::Transfer::new(src, dest)
            .archive()
            .rsh(ssh.rsh_os())
            .files(&self.names);
        if let Some(path) = host
            .tool("xon")
            .and_then(|config| config.get("xs_rs"))
            .and_then(|value| value.as_str())
            .map(OsString::from)
            .or_else(|| std::env::var_os("XCAL_XON_REMOTE_XS_RS"))
        {
            // xs interprets the override as a remote shell command, so pass one literal word.
            transfer = transfer.rsync_path(sh_quote_os(&path));
        }
        transfer.run(&control.transfers, |_| {})
    }
}

fn copy_file(source: &Path, destination: &Path) -> Result<()> {
    let mut input = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(source)?;
    let mode = input.metadata()?;
    ensure!(mode.is_file(), "expected a regular file");
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)?;
    io::copy(&mut input, &mut output)?;
    output.set_permissions(fs::Permissions::from_mode(
        mode.permissions().mode() & 0o777,
    ))?;
    Ok(())
}

fn transfer_host(host: &str) -> String {
    let (login, name) = host
        .rsplit_once('@')
        .map_or(("", host), |(user, name)| (user, name));
    let name = name
        .strip_prefix('[')
        .and_then(|n| n.strip_suffix(']'))
        .unwrap_or(name);
    if !name.contains(':') {
        return host.to_owned();
    }
    if login.is_empty() {
        format!("[{name}]")
    } else {
        format!("{login}@[{name}]")
    }
}

pub struct Worker<'a> {
    pub index: usize,
    pub host: &'a Host,
    pub root: &'a Path,
    pub control: &'a Control,
    pub send: &'a SyncSender<Event>,
    pub streaming: bool,
}

impl Worker<'_> {
    pub fn run(&self, work: &Work<'_>) -> ResultData {
        let _ = self.send.send(Event::Start(self.index));
        if self.control.stopped() {
            return ResultData {
                code: INTERRUPTED,
                ..ResultData::default()
            };
        }
        match self.run_inner(work) {
            Ok(result) => result,
            Err(error) => {
                let code = if self.control.stopped() {
                    INTERRUPTED
                } else {
                    match error.downcast_ref::<io::Error>().map(io::Error::kind) {
                        Some(io::ErrorKind::NotFound) => 127,
                        Some(io::ErrorKind::PermissionDenied) => 126,
                        _ => 1,
                    }
                };
                ResultData {
                    code,
                    problems: vec![format!("{error:#}")],
                    ..ResultData::default()
                }
            }
        }
    }

    fn run_inner(&self, work: &Work<'_>) -> Result<ResultData> {
        let ssh = self
            .host
            .ssh
            .as_ref()
            .map(|_| Ssh::for_host(self.root, self.host))
            .transpose()?;
        match work {
            Work::Check(tools) => self.check(tools, ssh.as_ref()),
            Work::Exec { argv, stage } => self.exec(argv, *stage, ssh.as_ref()),
        }
    }

    fn check(&self, tools: &[String], ssh: Option<&Ssh>) -> Result<ResultData> {
        let mut script = OsString::from("set --");
        append_words(&mut script, tools.iter().map(OsStr::new));
        script.push("\n");
        script.push(fingerprint::tool_probe_script());
        let mut command = shell(ssh, &script);
        let capture = process::capture(&mut command, self.control, Duration::from_secs(30))?;
        if capture.code != 0 {
            return Ok(failed_capture(capture, "probe tools"));
        }
        let report = fingerprint::tool_probe_report(tools, &capture.stdout)?;
        let problems = tools
            .iter()
            .filter_map(|tool| {
                let key = format!("tool.{tool}");
                if report.fields.get(&key).is_some_and(|path| path == MISSING) {
                    Some(format!("tool {tool:?} is missing"))
                } else if report
                    .fields
                    .get(&format!("{key}.version"))
                    .is_none_or(|version| version == "unknown")
                {
                    Some(format!("tool {tool:?} did not report a version"))
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        Ok(ResultData {
            code: i32::from(!problems.is_empty()),
            fingerprint: Some(report),
            problems,
            ..ResultData::default()
        })
    }

    fn exec(
        &self,
        argv: &[OsString],
        stage: Option<&Stage>,
        ssh: Option<&Ssh>,
    ) -> Result<ResultData> {
        match (ssh, stage) {
            (Some(ssh), Some(stage)) => self.exec_remote_staged(argv, stage, ssh),
            (Some(ssh), None) => {
                self.execute(&mut ssh.command_os(&command_script(argv, None)), true)
            }
            (None, Some(stage)) => {
                let directory = tempfile::Builder::new()
                    .prefix("local-")
                    .tempdir_in(self.root)?;
                stage.copy_to(directory.path())?;
                self.execute(local(argv).current_dir(directory.path()), false)
            }
            (None, None) => self.execute(&mut local(argv), false),
        }
    }

    fn exec_remote_staged(
        &self,
        argv: &[OsString],
        stage: &Stage,
        ssh: &Ssh,
    ) -> Result<ResultData> {
        let run = self
            .root
            .file_name()
            .and_then(OsStr::to_str)
            .context("invalid scratch identifier")?;
        let scratch = format!("/tmp/{run}-{}", self.index);
        let data = format!("{scratch}/data");
        let root = sh_quote(&scratch);
        let dir = sh_quote(&data);
        let setup = format!("umask 077; mkdir {root} && : > {root}/.xon-owned && mkdir {dir}");
        let execution = (|| {
            let mut command = ssh.command(&setup);
            let setup = process::capture(&mut command, self.control, CONTROL_TIMEOUT)?;
            if setup.code != 0 {
                return Ok(failed_capture(setup, "create remote scratch"));
            }
            let _ = self.send.send(Event::Note(
                self.index,
                "staging files with xs-engine".into(),
            ));
            let transfer = stage.push(ssh, &data, self.host, self.control);
            if !transfer.success() {
                return Ok(ResultData {
                    code: transfer.exit_code.max(1),
                    problems: vec![format!("transfer staged files: {}", transfer.describe())],
                    ..ResultData::default()
                });
            }
            self.execute(
                &mut ssh.command_os(&command_script(argv, Some(OsStr::new(&data)))),
                true,
            )
        })();
        // This reconnect uses its own cancellation token so Ctrl-C also cleans transferred files.
        let cleanup =
            format!("if [ ! -L {root} ] && [ -f {root}/.xon-owned ]; then rm -rf {root}; fi");
        let cleaned = process::capture(
            &mut ssh.command(&cleanup),
            &Control::default(),
            CONTROL_TIMEOUT,
        );
        let mut result = execution.unwrap_or_else(|error: anyhow::Error| ResultData {
            code: 1,
            problems: vec![format!("{error:#}")],
            ..ResultData::default()
        });
        match cleaned {
            Ok(capture) if capture.code != 0 => {
                let failed = failed_capture(capture, &format!("remove remote scratch {scratch}"));
                result.code = result.code.max(failed.code);
                result.problems.extend(failed.problems);
            }
            Err(error) => {
                result.code = result.code.max(1);
                result
                    .problems
                    .push(format!("remove remote scratch {scratch}: {error:#}"));
            }
            _ => {}
        }
        Ok(result)
    }

    fn execute(&self, command: &mut Command, ssh: bool) -> Result<ResultData> {
        if self.control.stopped() {
            return Ok(ResultData {
                code: INTERRUPTED,
                ..ResultData::default()
            });
        }
        let (code, spool) = process::execute(
            command,
            self.control,
            self.streaming,
            ssh,
            self.index,
            self.send,
        )?;
        Ok(ResultData {
            code,
            spool,
            ..ResultData::default()
        })
    }
}

fn shell(ssh: Option<&Ssh>, script: &OsStr) -> Command {
    if let Some(ssh) = ssh {
        ssh.command_os(script)
    } else {
        let mut cmd = Command::new("/bin/sh");
        cmd.arg("-c").arg(script);
        cmd
    }
}

fn local(argv: &[OsString]) -> Command {
    let mut command = Command::new(&argv[0]);
    command.args(&argv[1..]);
    command
}

fn command_script(argv: &[OsString], dir: Option<&OsStr>) -> OsString {
    let mut script = OsString::new();
    if let Some(dir) = dir {
        script.push("cd ");
        script.push(sh_quote_os(dir));
        script.push(" || exit 1; ");
    }
    script.push("set --");
    append_words(&mut script, argv.iter().map(OsString::as_os_str));
    script.push(
        r#"
# Keep a descriptor for the SSH input, even in the background watcher. The job gets EOF.
exec 3<&0
if command -v setsid >/dev/null 2>&1 && setsid -w true >/dev/null 2>&1; then
    setsid -w -- "$@" </dev/null 3<&- &
    job=$!
    target=-$job
else
    "$@" </dev/null 3<&- &
    job=$!
    target=$job
fi
(
    IFS= read -r unused <&3
    kill -TERM "$target" 2>/dev/null || kill -TERM "$job" 2>/dev/null
    sleep 0.25
    kill -KILL "$target" 2>/dev/null || kill -KILL "$job" 2>/dev/null
) </dev/null >/dev/null 2>&1 &
watcher=$!
exec 3<&-
wait "$job"
status=$?
kill "$watcher" 2>/dev/null
wait "$watcher" 2>/dev/null
exit "$status"
"#,
    );
    script
}

fn append_words<'a>(script: &mut OsString, words: impl IntoIterator<Item = &'a OsStr>) {
    for word in words {
        script.push(" ");
        script.push(sh_quote_os(word));
    }
}

fn failed_capture(output: process::Capture, phase: &str) -> ResultData {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stderr = stderr.trim();
    let detail = if stderr.is_empty() {
        String::new()
    } else {
        format!(": {stderr}")
    };
    ResultData {
        code: output.code,
        problems: vec![format!("{phase} exited {}{detail}", output.code)],
        ..ResultData::default()
    }
}
