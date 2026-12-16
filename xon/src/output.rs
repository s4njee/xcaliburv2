use std::io::{self, Write};
use std::os::unix::fs::FileExt;

use base64::{Engine, engine::general_purpose::STANDARD};
use x_hosts::Host;
use x_term::event::{Events, Value};
use xdis::{doctor, fingerprint};

use crate::fleet::ResultData;

#[derive(Clone, Copy)]
pub enum Stream {
    Stdout,
    Stderr,
}

pub enum Event {
    Start(usize),
    Output {
        host: usize,
        stream: Stream,
        bytes: Vec<u8>,
    },
    Note(usize, String),
    Done(usize, ResultData),
}

#[derive(Clone, Copy, Default, clap::ValueEnum)]
pub enum Progress {
    #[default]
    Auto,
    Always,
    Never,
    Json,
}

pub enum Mode<W: Write> {
    Grouped(W),
    Prefix(W),
    Json(Events<W>),
}

pub struct Output<'a, W: Write, E: Write> {
    names: &'a [&'a Host],
    mode: Mode<W>,
    errors: E,
    quiet: bool,
    report_notes: bool,
    finished: usize,
}

impl<'a, W: Write, E: Write> Output<'a, W, E> {
    pub fn new(names: &'a [&'a Host], stdout: W, stderr: E, options: &crate::Cli) -> Self {
        let mode = if matches!(options.progress, Progress::Json) {
            Mode::Json(Events::new(stdout, "xon", crate::VERSION, None))
        } else if options.prefix {
            Mode::Prefix(stdout)
        } else {
            Mode::Grouped(stdout)
        };
        Self {
            names,
            mode,
            errors: stderr,
            quiet: options.quiet,
            report_notes: !options.quiet
                && (options.verbose || matches!(options.progress, Progress::Always)),
            finished: 0,
        }
    }

    pub fn start(&mut self) -> io::Result<()> {
        if let Mode::Json(events) = &mut self.mode {
            events.start(&[("hosts", self.names.len().into())])?;
        }
        Ok(())
    }

    pub fn host_started(&mut self, host: usize) -> io::Result<()> {
        let name = self.names[host].name.as_str();
        if let Mode::Json(events) = &mut self.mode {
            events.item(&[("host", name.into()), ("state", "started".into())])?;
        } else if self.report_notes {
            writeln!(self.errors, "xon: {name}: started")?;
        }
        Ok(())
    }

    pub fn note(&mut self, host: usize, text: &str) -> io::Result<()> {
        let name = self.names[host].name.as_str();
        if let Mode::Json(events) = &mut self.mode {
            events.item(&[("host", name.into()), ("message", text.into())])?;
        } else if self.report_notes {
            writeln!(self.errors, "xon: {name}: {text}")?;
        }
        Ok(())
    }

    pub fn chunk(&mut self, host: usize, stream: Stream, bytes: &[u8]) -> io::Result<()> {
        let name = self.names[host].name.as_str();
        match &mut self.mode {
            Mode::Prefix(out) => prefix(out, name, stream, bytes),
            Mode::Json(events) => {
                let stream = match stream {
                    Stream::Stdout => "stdout",
                    Stream::Stderr => "stderr",
                };
                let (key, value) = match std::str::from_utf8(bytes) {
                    Ok(text) => ("data", text.into()),
                    Err(_) => ("data_base64", STANDARD.encode(bytes).into()),
                };
                events.item(&[
                    ("host", name.into()),
                    ("stream", stream.into()),
                    (key, value),
                ])
            }
            Mode::Grouped(_) => Ok(()),
        }
    }

    pub fn finished(&mut self, host: usize, result: &ResultData) -> io::Result<()> {
        self.finished += 1;
        let name = self.names[host].name.as_str();
        match &mut self.mode {
            Mode::Json(events) => {
                if let Some(fp) = &result.fingerprint {
                    events.item(&[
                        ("host", name.into()),
                        ("fingerprint", Value::Raw(fp.to_json().to_string())),
                    ])?;
                }
                for problem in &result.problems {
                    events.error("host-run", problem, &[("host", name.into())])?;
                }
                events.item(&[
                    ("host", name.into()),
                    ("state", "finished".into()),
                    ("exit_code", result.code.into()),
                ])?;
                events.progress(&[
                    ("hosts_done", self.finished.into()),
                    ("hosts_total", self.names.len().into()),
                ])?;
            }
            Mode::Prefix(out) => {
                if let Some(fp) = &result.fingerprint {
                    let mut bytes = Vec::new();
                    doctor::write_fingerprint(&mut bytes, fp)?;
                    for line in bytes.split_inclusive(|&b| b == b'\n') {
                        prefix(out, name, Stream::Stdout, line)?;
                    }
                }
                for problem in &result.problems {
                    writeln!(self.errors, "xon: {name}: {problem}")?;
                }
            }
            Mode::Grouped(_) => {}
        }
        if self.report_notes && !matches!(self.mode, Mode::Json(_)) {
            writeln!(self.errors, "xon: {name}: exit {}", result.code)?;
        }
        Ok(())
    }

    pub fn finish(mut self, results: &mut [ResultData], code: i32) -> io::Result<()> {
        match &mut self.mode {
            Mode::Json(events) => events.done(code, &[])?,
            Mode::Grouped(out) => {
                for (host, result) in self.names.iter().zip(results.iter_mut()) {
                    writeln!(out, "== {} ==", host.name)?;
                    if let Some(fp) = &result.fingerprint {
                        doctor::write_fingerprint(out, fp)?;
                    }
                    if let Some(mut data) = result.spool.take() {
                        let len = data.metadata()?.len();
                        io::copy(&mut data, out)?;
                        let mut tail = [0];
                        if len > 0 && data.read_at(&mut tail, len - 1)? == 1 && tail != *b"\n" {
                            writeln!(out)?;
                        }
                    }
                    for problem in &result.problems {
                        writeln!(out, "  PROBLEM: {problem}")?;
                    }
                }
                if let Some((baseline, base)) = self
                    .names
                    .iter()
                    .zip(results.iter())
                    .find_map(|(name, result)| result.fingerprint.as_ref().map(|fp| (name, fp)))
                {
                    for (host, result) in self.names.iter().zip(results.iter()) {
                        if host.name != baseline.name
                            && let Some(fp) = &result.fingerprint
                        {
                            let diff = fingerprint::compare(base, fp);
                            if !diff.is_empty() {
                                writeln!(out, "\n{} compared with {}:", host.name, baseline.name)?;
                                write!(out, "{}", fingerprint::table(&diff))?;
                            }
                        }
                    }
                }
                out.flush()?;
            }
            Mode::Prefix(out) => out.flush()?,
        }
        if !matches!(self.mode, Mode::Json(_)) && (!self.quiet || code != 0) {
            write!(self.errors, "xon: exit codes")?;
            for (host, result) in self.names.iter().zip(results) {
                write!(self.errors, "  {}={}", host.name, result.code)?;
            }
            writeln!(self.errors)?;
        }
        Ok(())
    }
}

fn prefix(out: &mut impl Write, host: &str, stream: Stream, data: &[u8]) -> io::Result<()> {
    let label = match stream {
        Stream::Stdout => "",
        Stream::Stderr => " stderr",
    };
    write!(out, "[{host}{label}] ")?;
    out.write_all(data)?;
    if !data.ends_with(b"\n") {
        out.write_all(b"\n")?;
    }
    out.flush()
}
