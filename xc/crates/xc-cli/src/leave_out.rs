//! What `xc create` leaves out of an archive (backlog SEL-2).
use crate::select::Exclude;
use clap::Args;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use std::collections::BTreeMap;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use xc_core::entry::WalkMember;
use xc_core::error::Context;
use xc_core::job::Exclusions;
use xc_core::{Error, Result};

/// Read in every folder that goes into an archive, without an option.
const OWN: &str = ".xcignore";
const GIT: &str = ".gitignore";

/// What version control keeps in a working tree, by any program: the list that `tar` has.
const VCS: [&str; 21] = [
    "CVS",
    ".cvsignore",
    "RCS",
    "SCCS",
    ".svn",
    ".git",
    ".gitignore",
    ".gitattributes",
    ".gitmodules",
    ".arch-ids",
    "{arch}",
    "=RELEASE-ID",
    "=meta-update",
    "=update",
    ".bzr",
    ".bzrignore",
    ".bzrtags",
    ".hg",
    ".hgignore",
    ".hgtags",
    "_darcs",
];

#[derive(Args, Default)]
pub struct LeaveOut {
    #[command(flatten)]
    exclude: Exclude,
    /// Leave out the files and folders of version control systems, such as .git.
    #[arg(long)]
    exclude_vcs: bool,
    /// Leave out what the .gitignore files in and above the inputs say.
    #[arg(long, conflicts_with = "git")]
    gitignore: bool,
    /// Do not read .xcignore files.
    #[arg(long)]
    no_xcignore: bool,
}

/// The rules of one ignore file, for what is below its folder.
struct Rules {
    file: &'static str,
    /// The folder on disk that the walk entered, and the path to it from the file's folder.
    base: PathBuf,
    above: PathBuf,
    matcher: Gitignore,
}

pub struct Filter {
    exclusions: Exclusions,
    vcs: bool,
    files: Vec<&'static str>,
    /// From the outermost folder to the one the walk is in.
    rules: Vec<Rules>,
    counts: BTreeMap<&'static str, u64>,
}

impl LeaveOut {
    pub fn filter(self) -> Result<Filter> {
        Ok(Filter {
            exclusions: self.exclude.resolve(false)?,
            vcs: self.exclude_vcs,
            // The later one has the last word.
            files: [(self.gitignore, GIT), (!self.no_xcignore, OWN)]
                .into_iter()
                .filter_map(|(used, file)| used.then_some(file))
                .collect(),
            rules: Vec::new(),
            counts: BTreeMap::new(),
        })
    }
}

impl Filter {
    /// Why `member` is left out, if it is.
    pub fn reason(&mut self, member: &WalkMember<'_>) -> Result<Option<&'static str>> {
        if member.directory {
            // It was looked at before; now its own rules count for what is in it.
            self.enter(member.disk, member.depth)?;
            return Ok(None);
        }
        let reason = if self.exclusions.has(member.path) {
            Some("--exclude")
        } else if self.vcs
            && member
                .path
                .components()
                .any(|name| VCS.iter().any(|vcs| name.as_os_str() == *vcs))
        {
            Some("--exclude-vcs")
        } else if member.depth > 0 {
            // An input that is named goes in, whatever an ignore file says.
            self.ignored(member.disk)
        } else {
            None
        };
        if let Some(reason) = reason {
            *self.counts.entry(reason).or_default() += 1;
        }
        Ok(reason)
    }

    fn ignored(&mut self, disk: &Path) -> Option<&'static str> {
        while self
            .rules
            .pop_if(|rules| !disk.starts_with(&rules.base))
            .is_some()
        {}
        if self.rules.is_empty() {
            return None;
        }
        // A pattern that ends in / is for folders only.
        let directory = disk.symlink_metadata().is_ok_and(|found| found.is_dir());
        for rules in self.rules.iter().rev() {
            let below = disk.strip_prefix(&rules.base).expect("checked above");
            let found = rules.matcher.matched(rules.above.join(below), directory);
            if found.is_ignore() {
                return Some(rules.file);
            } else if found.is_whitelist() {
                return None;
            }
        }
        None
    }

    fn enter(&mut self, disk: &Path, depth: usize) -> Result<()> {
        if depth == 0 {
            self.rules.clear();
            if self.files.contains(&GIT) {
                self.enter_repository(disk)?;
            }
        }
        for file in self.files.clone() {
            self.read(file, disk, disk, PathBuf::new())?;
        }
        Ok(())
    }

    /// Git also goes by the files between the top of the working tree and the input.
    fn enter_repository(&mut self, disk: &Path) -> Result<()> {
        let input =
            std::fs::canonicalize(disk).with_context(|| format!("resolving {}", disk.display()))?;
        let Some(top) = input
            .ancestors()
            .find(|folder| folder.join(".git").symlink_metadata().is_ok())
        else {
            return Ok(());
        };
        let mut between: Vec<_> = input
            .ancestors()
            .skip(1)
            .take_while(|folder| folder.starts_with(top))
            .collect();
        between.reverse();
        for folder in between {
            let above = input.strip_prefix(folder).expect("an ancestor").to_owned();
            self.read(GIT, folder, disk, above)?;
        }
        Ok(())
    }

    fn read(
        &mut self,
        file: &'static str,
        folder: &Path,
        base: &Path,
        above: PathBuf,
    ) -> Result<()> {
        let path = folder.join(file);
        // In a folder that cannot be entered, the walk itself says so.
        if !path.metadata().is_ok_and(|found| found.is_file()) {
            return Ok(());
        }
        // Not an unreadable input, which would only be skipped: without its rules, nobody knows
        // what belongs in the archive.
        let text = std::fs::read(&path).map_err(|error| {
            Error::invalid_request(format!("cannot read {}: {error}", path.display()))
        })?;
        let mut rules = GitignoreBuilder::new("");
        for line in text.split(|&byte| byte == b'\n') {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            let line = std::ffi::OsStr::from_bytes(line).to_string_lossy();
            // Like git, go on past a pattern that makes no sense, but say so.
            if let Err(error) = rules.add_line(None, &line) {
                crate::warnings::tip(format!("{}: {error}", path.display()));
            }
        }
        let matcher = rules
            .build()
            .map_err(|error| Error::invalid_request(format!("{}: {error}", path.display())))?;
        if !matcher.is_empty() {
            self.rules.push(Rules {
                file,
                base: base.to_owned(),
                above,
                matcher,
            });
        }
        Ok(())
    }

    /// Say what was left out: nothing goes missing in silence.
    pub fn report(&self) {
        if self.counts.is_empty() {
            return;
        }
        let total: u64 = self.counts.values().sum();
        let by: Vec<_> = self
            .counts
            .iter()
            .map(|(reason, count)| {
                if self.counts.len() == 1 {
                    format!("by {reason}")
                } else {
                    format!("{count} by {reason}")
                }
            })
            .collect();
        let noun = if total == 1 {
            "file or folder"
        } else {
            "files and folders"
        };
        crate::warnings::tip(format!(
            "left out {total} {noun}, {}; -vv names them",
            by.join(" and ")
        ));
    }
}
