//! Turn engine errors into actionable command-line diagnostics.

use crate::help::suffix_label;
use std::fs::{self, File};
use std::io::{self, IsTerminal, Read, Write};
use std::path::Path;
use xc_core::archive::{EmptyInput, Format, NonTarStream};
use xc_core::browse::{self, ProbeKind};
use xc_core::capabilities::{self, Build, LevelUnit, Levels};
use xc_core::codec::Filter;
use xc_core::job::Request;
use xc_core::{Error, ErrorKind};

pub type Result<T> = xc_core::Result<T, Diagnostic>;

/// An error for a program, in `--json` reports and with `--error-format=json`.
#[derive(serde::Serialize)]
pub struct ErrorReport {
    /// The stable name of the kind of error.
    code: &'static str,
    message: String,
    /// What led to it, the nearest first.
    causes: Vec<String>,
    hint: Option<String>,
    /// Whether what the command had written is gone again.
    pub undone: bool,
}

pub struct Diagnostic {
    pub error: Error,
    hint: Option<String>,
    interruption: Option<String>,
    /// What the command had written is gone again.
    pub undone: bool,
}

impl From<Error> for Diagnostic {
    fn from(error: Error) -> Self {
        Self {
            error,
            hint: None,
            interruption: None,
            undone: false,
        }
    }
}

impl From<io::Error> for Diagnostic {
    fn from(error: io::Error) -> Self {
        Error::from(error).into()
    }
}

impl Diagnostic {
    pub fn with_hint(error: Error, hint: impl Into<String>) -> Self {
        Self {
            error,
            hint: Some(hint.into()),
            interruption: None,
            undone: false,
        }
    }

    pub fn interrupted(error: Error, message: String) -> Self {
        Self {
            error,
            hint: None,
            interruption: Some(message),
            undone: false,
        }
    }

    /// Say after the hint, if there is one, that the command left nothing behind.
    pub fn after_undo(mut self, note: &str) -> Self {
        let hint = self.hint.take();
        let hint = hint.or_else(|| self.error.suggestion().map(str::to_owned));
        self.hint = Some(hint.map_or_else(|| note.to_owned(), |hint| format!("{hint} {note}")));
        self
    }

    pub fn report_interruption(&self) {
        if crate::report::json_errors() {
            write_error(&self.report_of());
            return;
        }
        let stderr = io::stderr();
        let theme = crate::theme::detect(stderr.is_terminal());
        let _ = writeln!(
            stderr.lock(),
            "{} {}",
            theme.paint(crate::theme::Role::Accent, theme.failed()),
            self.interruption.as_deref().unwrap_or("Interrupted.")
        );
    }

    pub fn report_of(&self) -> ErrorReport {
        let (code, _, hint) = self.parts();
        let mut causes = self.layers();
        ErrorReport {
            code,
            message: causes.remove(0),
            causes,
            hint: self.interruption.clone().or(hint),
            undone: self.undone,
        }
    }

    fn layers(&self) -> Vec<String> {
        let shown = |layer: &String| {
            // `read_exact`'s implementation detail doesn't tell a user what failed.
            single_line(if layer == "failed to fill whole buffer" {
                "unexpected end of input"
            } else {
                layer
            })
        };
        self.error.layers().iter().map(shown).collect()
    }

    /// The error's stable code, its message (every layer, outermost first) and its hint.
    pub fn parts(&self) -> (&'static str, String, Option<String>) {
        let layers: Vec<_> = self
            .error
            .layers()
            .iter()
            .map(|layer| single_line(layer))
            .collect();
        let hint = self
            .hint
            .as_deref()
            .or_else(|| self.error.suggestion())
            .map(single_line);
        (self.error.code(), layers.join(": "), hint)
    }

    pub fn report(&self) {
        if crate::events::on() {
            let (code, message, hint) = self.parts();
            let fingerprint = match self.error.kind() {
                ErrorKind::UnknownSigner { fingerprint }
                | ErrorKind::SignerOutOfScope { fingerprint } => Some(fingerprint.as_str()),
                _ => None,
            };
            crate::events::error(code, &message, hint.as_deref(), fingerprint);
            return;
        }
        if crate::report::json_errors() {
            write_error(&self.report_of());
            return;
        }
        let layers = self.layers();
        let hint = self
            .hint
            .as_deref()
            .or_else(|| self.error.suggestion())
            .map(single_line);
        let stderr = io::stderr();
        let mut stderr_lock = stderr.lock();
        let theme = crate::theme::detect(stderr.is_terminal());
        if stderr.is_terminal() {
            let _ = write!(
                stderr_lock,
                "{}",
                theme.error(self.error.code(), &layers, hint.as_deref())
            );
        } else {
            if *self.error.kind() == ErrorKind::WrongPassword {
                let _ = writeln!(stderr_lock, "xc: error: wrong_password");
            }
            let prefix = theme.bold(crate::theme::Role::Accent, "xc:");
            let _ = writeln!(stderr_lock, "{prefix} {}", layers.join(": "));
            if let Some(hint) = hint {
                let _ = writeln!(stderr_lock, "xc: hint: {hint}");
            }
        }
    }
}

/// One line on stderr.
fn write_error(error: &ErrorReport) {
    if let Ok(line) = serde_json::to_string(&crate::report::versioned(error)) {
        let _ = writeln!(io::stderr().lock(), "{line}");
    }
}

/// A command line that could not be read.
pub fn usage_error(error: &clap::Error) {
    let text = error.render().to_string();
    let mut parts = text.split("\n\n");
    let line = |part: &str| part.split_whitespace().collect::<Vec<_>>().join(" ");
    let message = line(parts.next().unwrap_or_default());
    let hint = parts
        .map(line)
        .find_map(|part| part.strip_prefix("tip: ").map(str::to_owned));
    write_error(&ErrorReport {
        code: "invalid_request",
        message: message
            .strip_prefix("error: ")
            .unwrap_or(&message)
            .to_owned(),
        causes: Vec::new(),
        hint,
        undone: false,
    });
}

fn single_line(text: &str) -> String {
    let mut line = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() {
            line.extend(c.escape_default());
        } else {
            line.push(c);
        }
    }
    line
}

pub fn validation_error(request: &Request, error: Error) -> Diagnostic {
    if *error.kind() != ErrorKind::InvalidRequest {
        return error.into();
    }
    match request {
        Request::Create(create) => {
            let Some(format) = create.format.or_else(|| Format::from_path(&create.archive)) else {
                return suffix_error(
                    &create.archive,
                    "archive",
                    capabilities::formats().into_iter().map(Format::suffixes),
                );
            };
            if let Some(level) = create.level {
                let support = format.support_with(&Build::compiled());
                return level_error(
                    format.name(),
                    level,
                    support.levels,
                    matches!(format, Format::Tar(_)),
                );
            }
        }
        Request::Compress(compress) => {
            let Some(filter) = compress
                .format
                .or_else(|| Filter::from_suffix(&compress.output))
            else {
                return suffix_error(
                    &compress.output,
                    "compression",
                    Filter::STREAMS.into_iter().map(Filter::suffixes),
                );
            };
            if let Some(level) = compress.level {
                return level_error(filter.name(), level, filter.levels(), false);
            }
        }
        _ => {}
    }
    error.into()
}

fn suffix_error(
    path: &Path,
    kind: &str,
    suffixes: impl Iterator<Item = &'static [&'static str]>,
) -> Diagnostic {
    let suffixes = suffixes.map(suffix_label).collect::<Vec<_>>().join(", ");
    Diagnostic::with_hint(
        Error::invalid_request(format!("{}: unknown {kind} suffix", path.display())),
        format!("Use --format or one of these suffixes: {suffixes}."),
    )
}

fn level_error(name: &str, level: u32, levels: Option<Levels>, tar: bool) -> Diagnostic {
    let mut hint = match levels {
        Some(Levels {
            min,
            max,
            default,
            unit,
        }) => {
            let unit = if unit == LevelUnit::BlockMib {
                " MiB"
            } else {
                ""
            };
            format!(
                "{name} accepts --level {min} to {max}{unit} (default {default}{unit}). Omit --level for the default."
            )
        }
        None => format!(
            "{name} does not use compression levels. Omit --level or choose a compressed format."
        ),
    };
    // The named USE-5 flags aren't implemented yet. Show their usable settings.
    if tar {
        hint.push_str(" For fast tar compression use --format tar.zst --level 3, or --format tar.zst --level 19 for a smaller archive.");
    } else if let Some(Levels {
        min,
        max,
        unit: LevelUnit::Effort,
        ..
    }) = levels
    {
        let fast = min.max(1);
        hint.push_str(&format!(
            " Try --level {fast} for speed or --level {max} for size."
        ));
    }
    Diagnostic::with_hint(
        Error::invalid_request(format!("invalid compression level {level} for {name}")),
        hint,
    )
}

pub fn job_error(request: &Request, error: Error) -> Diagnostic {
    match request {
        Request::Extract(extract) => return extract_error(&extract.archive, error),
        Request::ExtractSelected(request) => return extract_error(&request.extract.archive, error),
        _ => {}
    }
    if *error.kind() == ErrorKind::Conflict {
        return Diagnostic::with_hint(
            error,
            "Use --overwrite to replace the output, or choose another output path.",
        );
    }
    match request {
        Request::List(list) => read_error(&list.archive, error, false),
        Request::Decompress(decompress) => read_error(&decompress.input, error, true),
        Request::Test(test) => archive_error(&test.archive, error),
        Request::TestSelected(test) => archive_error(&test.archive, error),
        _ => error.into(),
    }
}

/// The error of a failed test, after a line for each damaged member when there are several.
pub fn test_error(
    request: &Request,
    archive: &Path,
    error: Error,
    damage: &xc_core::job::Damage,
) -> Diagnostic {
    let damaged = damage
        .members
        .iter()
        .filter(|member| {
            matches!(
                member.reason.kind,
                ErrorKind::Corrupt { .. } | ErrorKind::Truncated
            )
        })
        .collect::<Vec<_>>();
    if damaged.len() < 2 || error.is_cancelled() {
        let mut diagnostic = job_error(request, error);
        if damaged.len() == 1 && damage.incomplete {
            diagnostic.hint = Some(
                "The archive is damaged, and the members after this one could not be checked. Get a fresh copy, or extract what can be read."
                    .to_owned(),
            );
        }
        return diagnostic;
    }
    if !crate::report::json_errors() {
        let mut stderr = io::stderr().lock();
        for member in &damaged {
            let _ = writeln!(stderr, "xc: {}", single_line(&member.reason.message));
        }
    }
    if error.kind() != &damaged[0].reason.kind {
        return job_error(request, error);
    }
    let rest = if damage.incomplete {
        "; the archive could not be read to its end, so there may be more"
    } else {
        ""
    };
    let message = format!("{} members are damaged{rest}", damaged.len());
    archive_error(archive, Error::new(error.kind().clone(), message))
}

pub fn archive_error(path: &Path, error: Error) -> Diagnostic {
    read_error(path, error, false)
}

pub fn extract_error(path: &Path, error: Error) -> Diagnostic {
    if let ErrorKind::LimitExceeded { limit } = error.kind() {
        let hint = crate::limits_args::hint(limit);
        return Diagnostic::with_hint(error, hint);
    }
    if *error.kind() == ErrorKind::Conflict {
        let hint = if error.member().is_some() {
            "Use --overwrite to replace existing files, --skip-existing to keep them, or -C another/dir to extract elsewhere."
        } else {
            "Use -C another/dir to extract elsewhere."
        };
        Diagnostic::with_hint(error, hint)
    } else if matches!(
        error.kind(),
        ErrorKind::Truncated | ErrorKind::Corrupt { .. }
    ) && path != Path::new("-")
    {
        let mut diagnostic = archive_error(path, error);
        diagnostic.hint = Some(
            "The archive is damaged. Get a fresh copy, or use --salvage to extract what can be read."
                .to_owned(),
        );
        diagnostic
    } else {
        archive_error(path, error)
    }
}

fn read_error(path: &Path, error: Error, raw: bool) -> Diagnostic {
    if let ErrorKind::LimitExceeded { limit } = error.kind() {
        let hint = crate::limits_args::hint(limit);
        return Diagnostic::with_hint(error, hint);
    }
    let name = crate::input_name(path);
    if *error.kind() != ErrorKind::NotAnArchive {
        return if matches!(
            error.kind(),
            ErrorKind::Truncated | ErrorKind::Corrupt { .. }
        ) {
            error.context(name).into()
        } else {
            error.into()
        };
    }
    let diagnose = |message, hint| {
        Diagnostic::with_hint(
            Error::new(ErrorKind::NotAnArchive, message).in_archive(path),
            hint,
        )
    };
    if let Some(stream) = error.downcast_ref::<NonTarStream>() {
        return diagnose(
            format!("{name} is {stream}"),
            "Use xc decompress INPUT to unpack the stream.",
        );
    }
    if path == Path::new("-") && error.downcast_ref::<EmptyInput>().is_some() {
        return diagnose(
            EmptyInput.to_string(),
            "Check the command before the pipe: it wrote nothing.",
        );
    }
    // Don't reopen stdin, a FIFO, or other special file to improve an error.
    let metadata = (path != Path::new("-"))
        .then(|| fs::metadata(path).ok())
        .flatten()
        .filter(fs::Metadata::is_file);
    if let Some(info) = metadata.as_ref().and_then(|_| browse::probe(path)) {
        if raw && info.kind == ProbeKind::Archive {
            return diagnose(
                format!(
                    "{name} is a {} archive, not a raw compressed stream",
                    info.name
                ),
                "Use xc extract to unpack the archive.",
            );
        }
        if !raw && info.format == Some(Format::ReadOnly) {
            return diagnose(
                format!("{name}: {error}"),
                "If it is a single compressed file, unpack it with the program that made it, such as xz -d for .lzma.",
            );
        }
        if !raw && info.format.is_some() && !info.by_name {
            // A recognizable signature with missing archive structure (for
            // example a ZIP with no central directory) is archive damage.
            return error
                .with_kind(ErrorKind::Corrupt {
                    entry: None,
                    offset: None,
                })
                .context(name)
                .into();
        }
        if !raw
            && (info.kind == ProbeKind::DiskImage
                || info.kind == ProbeKind::Archive && info.format.is_none())
        {
            return diagnose(
                format!(
                    "{name} is {} {}, which xc cannot open as an archive",
                    if info.name.starts_with('A') {
                        "an"
                    } else {
                        "a"
                    },
                    if info.name.ends_with("image") {
                        info.name
                    } else {
                        format!("{} file", info.name)
                    }
                ),
                if info.mime == "application/x-apple-diskimage" {
                    "On a Mac, open it with hdiutil attach. Elsewhere, 7-Zip can unpack it."
                } else {
                    "Use a tool that supports this format, or choose a tar, ZIP, 7z, or RAR archive."
                },
            );
        }
    }
    let expected = if raw {
        "a compressed stream"
    } else {
        "an archive"
    };
    let message = match metadata {
        Some(meta) if meta.len() == 0 => format!("{name} is empty, not {expected}"),
        Some(_) if is_text(path) => format!("{name} is UTF-8 text, not {expected}"),
        _ => format!("{name} is not {expected} xc recognizes"),
    };
    let hint = if raw {
        "Give xc decompress a gzip, bzip2, bzip3, xz, zstd, or LZ4 stream."
    } else {
        "Give xc a tar, ZIP, 7z, or RAR archive. For a raw compressed stream, use xc decompress INPUT."
    };
    diagnose(message, hint)
}

fn is_text(path: &Path) -> bool {
    let mut head = Vec::new();
    if File::open(path)
        .and_then(|file| file.take(browse::PROBE_BLOCK as u64).read_to_end(&mut head))
        .is_err()
    {
        return false;
    }
    let text = match std::str::from_utf8(&head) {
        Ok(text) => text,
        Err(error) if head.len() == browse::PROBE_BLOCK && error.error_len().is_none() => {
            std::str::from_utf8(&head[..error.valid_up_to()]).unwrap_or_default()
        }
        Err(_) => return false,
    };
    !text.is_empty()
        && text
            .chars()
            .all(|c| !c.is_control() || matches!(c, '\t' | '\n' | '\r'))
}
