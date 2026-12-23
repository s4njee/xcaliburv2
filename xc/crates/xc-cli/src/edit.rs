//! Plan member selections before atomically rewriting a named archive.
use crate::{
    backup,
    diagnostics::{self, Result},
    progress::{self, Job, Kind, Mode},
    rewrite,
};
use globset::{GlobBuilder, GlobMatcher};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{self, Write};
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use xc_core::archive::{self, Format};
use xc_core::browse::ArchiveIndex;
use xc_core::entry::{self, Kind as EntryKind, WalkDecision, WalkSettings};
use xc_core::{Error, Result as CoreResult};

#[derive(Default, clap::Args)]
pub(crate) struct Options {
    /// Show what would change without writing an archive.
    #[arg(long)]
    pub dry_run: bool,
    /// Ignore case when matching member names.
    #[arg(short = 'i', long)]
    ignore_case: bool,
    /// Exclude members matching this glob (repeatable).
    #[arg(long, value_name = "GLOB")]
    exclude: Vec<String>,
    /// Read excludes from a newline-delimited file.
    #[arg(long, value_name = "FILE")]
    exclude_from: Vec<PathBuf>,
}
pub enum Edit {
    Add(Vec<PathBuf>),
    Remove(Vec<String>),
    Move(String, PathBuf),
}

fn clean(path: &Path) -> CoreResult<PathBuf> {
    Ok(entry::stripped(path, 0)?.expect("zero components stripped"))
}
struct Pattern {
    literal: Option<String>,
    glob: Option<GlobMatcher>,
    ignore_case: bool,
}
impl Pattern {
    fn new(value: &str, ignore_case: bool) -> CoreResult<Self> {
        let literal = !value.bytes().any(|b| b"*?[]{}".contains(&b));
        let value = value.trim_start_matches("./").trim_end_matches('/');
        if value.is_empty() {
            return Err(Error::invalid_request("empty member selection"));
        }
        let glob = if literal {
            None
        } else {
            Some(
                GlobBuilder::new(value)
                    .case_insensitive(ignore_case)
                    .literal_separator(true)
                    .build()
                    .map_err(|e| Error::invalid_request(e.to_string()))?
                    .compile_matcher(),
            )
        };
        Ok(Self {
            literal: literal.then(|| {
                if ignore_case {
                    value.to_lowercase()
                } else {
                    value.to_owned()
                }
            }),
            glob,
            ignore_case,
        })
    }
    fn matches(&self, path: &Path) -> bool {
        self.glob.as_ref().is_some_and(|p| p.is_match(path))
            || self.literal.as_deref().is_some_and(|name| {
                if self.ignore_case {
                    path.to_string_lossy().to_lowercase() == name
                } else {
                    path.as_os_str() == name
                }
            })
    }
    fn includes(&self, path: &Path) -> bool {
        path.ancestors().any(|prefix| self.matches(prefix))
    }
}
fn excluded(excludes: &[Pattern], path: &Path) -> bool {
    excludes.iter().any(|p| p.includes(path))
}
fn moved(path: &Path, map: &HashMap<PathBuf, PathBuf>) -> Option<PathBuf> {
    for prefix in path.ancestors() {
        if let Some(to) = map.get(prefix) {
            let tail = path.strip_prefix(prefix).expect("ancestor");
            return Some(if tail.as_os_str().is_empty() {
                to.clone()
            } else {
                to.join(tail)
            });
        }
    }
    None
}
fn shown(path: &Path) -> String {
    crate::listing::safe(&path.to_string_lossy())
}

pub fn run(path: PathBuf, edit: Edit, opts: Options, mode: Mode) -> Result<()> {
    let dest = xc_core::canonical_output(&path)?
        .ok_or_else(|| Error::invalid_request("editing needs a named archive"))?;
    let before = fs::symlink_metadata(&dest)?;
    if !before.is_file() {
        return Err(Error::invalid_request("editing needs a regular archive file").into());
    }
    let index = ArchiveIndex::open(&dest).map_err(|e| diagnostics::archive_error(&path, e))?;
    let target = index.format();
    if !matches!(target, Format::Tar(_) | Format::Zip | Format::SevenZip) {
        return Err(Error::unsupported_format("editing supports tar, ZIP and 7z").into());
    }
    target.check_create(None)?;
    let mut excludes = opts.exclude;
    for exclusions in opts.exclude_from {
        excludes.extend(
            fs::read_to_string(exclusions)?
                .lines()
                .filter(|line| !line.is_empty())
                .map(str::to_owned),
        );
    }
    let excludes = excludes
        .iter()
        .map(|s| Pattern::new(s, opts.ignore_case))
        .collect::<CoreResult<Vec<_>>>()?;
    let paths = index
        .entries()
        .map(|item| {
            if target == Format::Zip {
                clean(Path::new(&item.name))
            } else {
                clean(&PathBuf::from(std::ffi::OsString::from_vec(item.raw_name)))
            }
        })
        .collect::<CoreResult<BTreeSet<_>>>()?;
    let mut replace = HashSet::new();
    let mut remove = HashSet::new();
    let mut renames = HashMap::new();
    let mut mapping = HashMap::new();
    let mut sources = Vec::new();
    match edit {
        Edit::Add(files) => {
            let roots = xc_core::tarball::source_roots(files)?;
            let manifest = backup::manifest_path(&dest);
            let checksum = backup::checksum_path(&dest);
            sources = backup::collect(
                roots,
                &[&dest, &manifest, &checksum],
                WalkSettings {
                    depth_limit: usize::MAX,
                    ..WalkSettings::default()
                },
                backup::Scan {
                    recover: false,
                    progress: &Default::default(),
                },
                |member| {
                    Ok(if excluded(&excludes, member.path) {
                        WalkDecision::Skip
                    } else {
                        WalkDecision::Include
                    })
                },
            )?;
            for source in &sources {
                let source_path = clean(&source.entry.path)?;
                if !replace.insert(source_path.clone()) {
                    return Err(Error::invalid_request(format!(
                        "two files would write {}",
                        shown(&source_path)
                    ))
                    .into());
                }
                if !matches!(source.entry.kind, EntryKind::Directory) {
                    remove.extend(
                        paths
                            .iter()
                            .filter(|path| path.starts_with(&source_path) && **path != source_path)
                            .cloned(),
                    );
                }
            }
        }
        Edit::Remove(selectors) => {
            for selector in &selectors {
                let pattern = Pattern::new(selector, opts.ignore_case)?;
                let matching: Vec<_> = paths
                    .iter()
                    .filter(|path| pattern.includes(path) && !excluded(&excludes, path))
                    .cloned()
                    .collect();
                if matching.is_empty() {
                    return Err(Error::no_such_member(format!(
                        "no archive members matched {selector}"
                    ))
                    .into());
                }
                remove.extend(matching);
            }
        }
        Edit::Move(selector, to) => {
            let pattern = Pattern::new(&selector, opts.ignore_case)?;
            let directory = to.as_os_str().as_encoded_bytes().ends_with(b"/");
            let to = clean(&to)?;
            if to.as_os_str().is_empty() {
                return Err(
                    Error::invalid_request("rename destination needs a member name").into(),
                );
            }
            let roots: BTreeSet<_> = paths
                .iter()
                .filter(|path| !excluded(&excludes, path))
                .filter_map(|path| {
                    path.ancestors()
                        .filter(|part| pattern.matches(part))
                        .last()
                        .map(Path::to_owned)
                })
                .collect();
            if roots.is_empty() {
                return Err(Error::no_such_member(format!(
                    "no archive members matched {selector}"
                ))
                .into());
            }
            if roots.len() > 1 && !directory {
                return Err(Error::invalid_request(
                    "multiple selected paths need a destination ending in /",
                )
                .into());
            }
            for root in roots {
                if to.starts_with(&root) && to != root {
                    return Err(Error::invalid_request("cannot move a member inside itself").into());
                }
                let new =
                    if directory {
                        to.join(root.file_name().ok_or_else(|| {
                            Error::invalid_request("cannot move the archive root")
                        })?)
                    } else {
                        to.clone()
                    };
                renames.insert(root, new);
            }
            let mut used = HashSet::new();
            for path in &paths {
                let new = (!excluded(&excludes, path))
                    .then(|| moved(path, &renames))
                    .flatten();
                if !used.insert(new.as_ref().unwrap_or(path).clone()) {
                    return Err(Error::invalid_request(format!(
                        "rename would collide at {}",
                        shown(new.as_ref().unwrap_or(path))
                    ))
                    .into());
                }
                if let Some(new) = new {
                    mapping.insert(path.clone(), new);
                }
            }
        }
    }
    let added = replace.iter().filter(|path| !paths.contains(*path)).count();
    let summary = format!(
        "added {added}, replaced {}, removed {}, moved {}",
        replace.len() - added,
        remove.len(),
        mapping.len()
    );
    if opts.dry_run {
        let mut out = crate::stdout::stdout();
        for source in &sources {
            writeln!(out, "Would write {}", shown(&source.entry.path))?;
        }
        let removed: BTreeSet<_> = remove.iter().collect();
        for member in removed {
            writeln!(out, "Would remove {}", shown(member))?;
        }
        for member in &paths {
            if let Some(new) = mapping.get(member) {
                writeln!(out, "Would move {} → {}", shown(member), shown(new))?;
            }
        }
        writeln!(out, "Dry run: {summary}")?;
        return Ok(());
    }
    let display = progress::terminal(
        mode,
        Job {
            doing: "Editing",
            done: "Edited",
            target: shown(&path),
            context: None,
            kind: Kind::Compression,
        },
    );
    let embedded = rewrite::embedded_header(&dest, target)?;
    let targets = rewrite::Targets::new(&dest, true, embedded.is_some())?;
    let header = targets.existing_manifest_header()?.or(embedded);
    let stage = rewrite::StagedRewrite::build(
        &dest,
        &before,
        target,
        None,
        header
            .as_ref()
            .map(xc_core::manifest::Header::member_options),
        |writer| {
            archive::encode_members_with_index(
                target,
                &mut display.progress().writer(writer),
                None,
                display.progress(),
                |emit| {
                    rewrite::visit_index(&dest, &index, target, None, emit, |original| {
                        let member = clean(&original.path)?;
                        if remove.contains(&member) || replace.contains(&member) {
                            return Ok(None);
                        }
                        let mut entry = original.clone();
                        if let Some(new) = mapping.get(&member) {
                            entry.path = new.clone();
                        }
                        if let EntryKind::Hardlink(target) = &entry.kind {
                            let target = clean(target)?;
                            if let Some(new) = mapping.get(&target) {
                                entry.kind = EntryKind::Hardlink(new.clone());
                            } else if remove.contains(&target) || replace.contains(&target) {
                                entry.kind = EntryKind::File;
                            }
                        }
                        Ok(Some(entry))
                    })?;
                    for source in &sources {
                        if matches!(source.entry.kind, EntryKind::File) {
                            let mut file = source.open()?;
                            emit(&source.entry, None, &mut file)?;
                            source.check_file(&file)?;
                        } else {
                            emit(&source.entry, None, &mut io::empty())?;
                        }
                    }
                    Ok(())
                },
            )
        },
    )?;
    stage
        .archive
        .as_file()
        .set_permissions(before.permissions())?;
    if !entry::unchanged_file(&before, &fs::symlink_metadata(&dest)?) {
        return Err(Error::source_changed("archive changed while preparing the edit").into());
    }
    targets.publish(stage)?;
    display.progress().finish();
    display.finish_named(&format!("Edited {} ({summary})", shown(&path)));
    Ok(())
}
