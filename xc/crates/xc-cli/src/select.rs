//! The options that choose members by pattern, and those that leave files out.
use clap::Args;
use std::path::PathBuf;
use xc_core::Error;
use xc_core::browse::Encoding;
use xc_core::job::{Exclusions, Matching, MemberSelector};

/// The encodings that `--encoding` takes.
#[derive(Clone, Copy, clap::ValueEnum)]
enum Name {
    Utf8,
    Cp437,
    Cp866,
    ShiftJis,
    Gbk,
}

/// How to read the names in an archive.
#[derive(Args, Clone, Copy, Default)]
pub struct Names {
    /// Read names in this encoding instead of guessing.
    ///
    /// For ZIPs from older Windows and DOS programs, and for tars. A ZIP name that is marked as UTF-8
    /// stays as it is. Without this, xc guesses for a ZIP, and keeps the bytes of a tar's names.
    #[arg(long, value_name = "ENCODING")]
    encoding: Option<Name>,
}

impl Names {
    pub fn encoding(self) -> Option<Encoding> {
        self.encoding.map(|name| match name {
            Name::Utf8 => Encoding::Utf8,
            Name::Cp437 => Encoding::Cp437,
            Name::Cp866 => Encoding::Cp866,
            Name::ShiftJis => Encoding::ShiftJis,
            Name::Gbk => Encoding::Gbk,
        })
    }
}

#[derive(Args, Default)]
pub struct Exclude {
    /// Leave out what matches this name or glob, with everything below it. One without a / matches
    /// at any depth. May be repeated.
    #[arg(long, value_name = "PATTERN")]
    exclude: Vec<String>,
    /// Read exclusions from a file, one on each line.
    #[arg(long, value_name = "FILE")]
    exclude_from: Vec<PathBuf>,
}

impl Exclude {
    fn patterns(self) -> xc_core::Result<Vec<String>> {
        let mut patterns = self.exclude;
        for path in self.exclude_from {
            let text = std::fs::read_to_string(&path)
                .map_err(|error| Error::io(error, "reading", &path))?;
            patterns.extend(
                text.lines()
                    .filter(|line| !line.is_empty())
                    .map(str::to_owned),
            );
        }
        Ok(patterns)
    }

    pub fn resolve(self, ignore_case: bool) -> xc_core::Result<Exclusions> {
        Exclusions::new(&self.patterns()?, ignore_case)
    }
}

#[derive(Args)]
pub struct Patterns {
    /// Match a glob against archive paths. May be repeated.
    #[arg(long, value_name = "PATTERN")]
    glob: Vec<String>,
    #[command(flatten)]
    exclude: Exclude,
    /// Ignore case when matching names and patterns.
    #[arg(short, long)]
    ignore_case: bool,
    /// Do not fail when a name or glob matches nothing.
    #[arg(long)]
    allow_empty: bool,
    #[command(flatten)]
    pub names: Names,
}

/// What to select from an archive.
pub struct Selection {
    pub selectors: Vec<MemberSelector>,
    pub matching: Matching,
}

impl Patterns {
    /// What `members`, each with everything below it, and these options select. None for the
    /// whole archive.
    pub fn resolve(self, members: Vec<PathBuf>) -> xc_core::Result<Option<Selection>> {
        let exclude = self.exclude.patterns()?;
        if members.is_empty() && self.glob.is_empty() && exclude.is_empty() {
            return Ok(None);
        }
        Ok(Some(Selection {
            selectors: members
                .into_iter()
                .map(MemberSelector::Tree)
                .chain(self.glob.into_iter().map(MemberSelector::Glob))
                .collect(),
            matching: Matching {
                exclude,
                ignore_case: self.ignore_case,
                allow_empty: self.allow_empty,
                encoding: self.names.encoding(),
            },
        }))
    }
}
