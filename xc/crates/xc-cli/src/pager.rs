//! Display terminal text using a pager without changing stdout's pipe protocol.
use std::io::{self, IsTerminal, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use xc_core::browse::EntryInfo;
use xc_core::error::Context;
use xc_core::{Error, Result};

pub struct Pager {
    child: Child,
    input: Option<ChildStdin>,
}

impl Pager {
    /// A configured command is used verbatim as argv, not interpreted as a shell script.
    pub fn start(name: Option<&str>) -> Result<Option<Self>> {
        // XC_PAGER, then the configuration file's pager, then PAGER.
        let explicit = crate::config::get().pager().map(str::to_owned);
        if let Some(explicit) = explicit {
            let args = shlex::split(&explicit)
                .ok_or_else(|| Error::invalid_request("unclosed quote in pager command"))?;
            let Some((program, args)) = args.split_first() else {
                return Ok(None);
            };
            return Self::spawn(Command::new(program).args(args))
                .map(Some)
                .with_context(|| format!("starting pager {program}"));
        }
        if let Some(name) = name {
            for bat in ["bat", "batcat"] {
                let mut command = Command::new(bat);
                command
                    .args(["--paging=always", "--style=plain", "--file-name"])
                    .arg(name)
                    .arg("-");
                match Self::spawn(&mut command) {
                    Ok(pager) => return Ok(Some(pager)),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error.into()),
                }
            }
        }
        match Self::spawn(Command::new("less").arg("-FRX")) {
            Ok(pager) => Ok(Some(pager)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn spawn(command: &mut Command) -> io::Result<Self> {
        let mut child = command.stdin(Stdio::piped()).spawn()?;
        let input = child.stdin.take().expect("piped pager input");
        Ok(Self {
            child,
            input: Some(input),
        })
    }

    pub fn finish(mut self) -> Result<()> {
        drop(self.input.take());
        let status = self.child.wait()?;
        xc_core::check_interrupt()?;
        if !status.success() {
            return Err(io::Error::other(format!("pager exited with {status}")).into());
        }
        Ok(())
    }
}

impl Write for Pager {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.input.as_mut().expect("open pager input").write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub fn broken_pipe(error: &Error) -> bool {
    error
        .downcast_ref::<io::Error>()
        .is_some_and(|error| error.kind() == io::ErrorKind::BrokenPipe)
}

/// Buffer at most one screen to decide whether the terminal needs a pager.
/// The pipe/opt-out path writes directly, so it never buffers or changes bytes.
pub fn automatic<T>(
    no_pager: bool,
    write: impl FnOnce(&mut dyn Write) -> Result<T>,
) -> Result<Option<T>> {
    let mut out = crate::stdout::stdout();
    let Some((rows, columns)) = (!no_pager && io::stdout().is_terminal())
        .then(|| console::Term::stdout().size_checked())
        .flatten()
        .filter(|&(rows, columns)| rows > 0 && columns > 0)
    else {
        let value = write(&mut out)?;
        out.flush()?;
        return Ok(Some(value));
    };
    let mut buffer = Screen {
        rows: rows.into(),
        columns: columns.into(),
        pending: Vec::new(),
        pager: None,
        direct: false,
        out: &mut out,
    };
    let result = write(&mut buffer);
    if let Some(pager) = buffer.pager.take() {
        let finished = pager.finish();
        match result {
            Err(error) if broken_pipe(&error) => {
                finished?;
                return Ok(None);
            }
            Err(error) => return Err(error),
            Ok(value) => {
                finished?;
                return Ok(Some(value));
            }
        }
    }
    let value = result?;
    buffer.out.write_all(&buffer.pending)?;
    buffer.out.flush()?;
    Ok(Some(value))
}

struct Screen<'a> {
    rows: usize,
    columns: usize,
    pending: Vec<u8>,
    pager: Option<Pager>,
    direct: bool,
    out: &'a mut dyn Write,
}

impl Write for Screen<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if let Some(pager) = &mut self.pager {
            return pager.write(bytes);
        }
        if self.direct {
            return self.out.write(bytes);
        }
        self.pending.extend_from_slice(bytes);
        let taller = self.pending.len() > 1024 * 1024
            || String::from_utf8_lossy(&self.pending)
                .split_terminator('\n')
                .map(|line| {
                    console::measure_text_width(line)
                        .div_ceil(self.columns)
                        .max(1)
                })
                .sum::<usize>()
                > self.rows;
        if taller {
            self.pager = Pager::start(None).map_err(io::Error::other)?;
            let pending = std::mem::take(&mut self.pending);
            if let Some(pager) = &mut self.pager {
                pager.write_all(&pending)?;
            } else {
                self.direct = true;
                self.out.write_all(&pending)?;
            }
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        if self.direct {
            self.out.flush()?;
        }
        Ok(())
    }
}

pub fn view_member(
    input: &mut dyn Read,
    entry: &EntryInfo,
    force: bool,
    out: &mut dyn Write,
) -> Result<()> {
    let mut prefix = Vec::new();
    (&mut *input).take(8192).read_to_end(&mut prefix)?;
    let Some(text) = classify(&prefix) else {
        if force {
            out.write_all(&prefix)?;
            xc_core::copy(input, out)?;
        } else {
            let name = crate::listing::safe(&entry.name);
            writeln!(
                out,
                "{name}: {}, {}. Use --force to show raw bytes.",
                kind(&prefix),
                crate::progress::amount(entry.size)
            )?;
        }
        return Ok(());
    };
    let input = io::Cursor::new(&prefix[text.skip..]).chain(input);
    if let Some(mut pager) = Pager::start(Some(&entry.name))? {
        let written = write_text(input, text.encoding, &mut pager);
        let finished = pager.finish();
        match written {
            Err(error) if !broken_pipe(&error) => Err(error),
            _ => finished,
        }
    } else {
        write_text(input, text.encoding, out)
    }
}

struct Text {
    encoding: Option<&'static encoding_rs::Encoding>,
    skip: usize,
}

fn classify(prefix: &[u8]) -> Option<Text> {
    let (encoding, skip) = if prefix.starts_with(b"\xff\xfe") {
        (Some(encoding_rs::UTF_16LE), 2)
    } else if prefix.starts_with(b"\xfe\xff") {
        (Some(encoding_rs::UTF_16BE), 2)
    } else {
        let skip = if prefix.starts_with(b"\xef\xbb\xbf") {
            3
        } else {
            0
        };
        let utf8 = std::str::from_utf8(&prefix[skip..]);
        if utf8.is_err_and(|error| error.error_len().is_some())
            || prefix[skip..]
                .iter()
                .any(|&b| b < 32 && !b"\r\n\t\x0c\x1b".contains(&b))
        {
            return None;
        }
        (None, skip)
    };
    Some(Text { encoding, skip })
}

fn kind(prefix: &[u8]) -> &'static str {
    for (magic, label) in [
        (&b"\x89PNG\r\n\x1a\n"[..], "PNG image"),
        (&b"\xff\xd8\xff"[..], "JPEG image"),
        (&b"GIF8"[..], "GIF image"),
        (&b"\x7fELF"[..], "ELF binary"),
        (&b"PK\x03\x04"[..], "ZIP archive"),
        (&b"\x1f\x8b"[..], "gzip stream"),
    ] {
        if prefix.starts_with(magic) {
            return label;
        }
    }
    "binary data"
}

pub fn preview(prefix: &[u8]) -> Result<String> {
    let Some(text) = classify(prefix) else {
        return Ok(kind(prefix).to_owned());
    };
    let mut result = Vec::new();
    write_text(&prefix[text.skip..], text.encoding, &mut result)?;
    Ok(String::from_utf8_lossy(&result).into_owned())
}

fn write_text(
    mut reader: impl Read,
    encoding: Option<&'static encoding_rs::Encoding>,
    out: &mut dyn Write,
) -> Result<()> {
    // Even when a text-looking prefix is followed by control bytes, don't send
    // terminal commands to a pager (some allow ANSI escape sequences).
    let write = |bytes: &[u8], out: &mut dyn Write| -> io::Result<()> {
        let mut start = 0;
        for (at, &byte) in bytes.iter().enumerate() {
            if (byte < 32 && !b"\n\r\t".contains(&byte)) || byte == 127 {
                out.write_all(&bytes[start..at])?;
                write!(out, "\\x{byte:02x}")?;
                start = at + 1;
            }
        }
        out.write_all(&bytes[start..])
    };
    let mut decoder = encoding
        .unwrap_or(encoding_rs::UTF_8)
        .new_decoder_without_bom_handling();
    let mut bytes = [0; 8192];
    let mut text = [0; 8192 * 3 + 16];
    loop {
        xc_core::check_interrupt()?;
        let n = match reader.read(&mut bytes) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        let (_, read, written, _) = decoder.decode_to_utf8(&bytes[..n], &mut text, n == 0);
        debug_assert_eq!(read, n);
        write(&text[..written], out)?;
        if n == 0 {
            break;
        }
    }
    out.flush()?;
    Ok(())
}
