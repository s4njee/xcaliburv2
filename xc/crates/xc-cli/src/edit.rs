//! Plan member selections before atomically rewriting a named archive.
use crate::{
    backup,
    diagnostics::{self, Result},
    progress::{self, Job, Kind, Mode},
    rewrite,
};
use globset::{GlobBuilder, GlobMatcher};
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use xc_core::archive;
use xc_core::browse::ArchiveIndex;
use xc_core::entry::{self, WalkDecision, WalkSettings};
use xc_core::job::{Changes, clean_name, clean_names, kept_comment};
use xc_core::{Error, Result as CoreResult, zip_comment};

#[derive(Default, clap::Args)]
pub(crate) struct Options {
    /// Show what would change without writing an archive.
    #[arg(long)]
    pub dry_run: bool,
    /// Ignore case when matching member names.
    #[arg(short = 'i', long)]
    ignore_case: bool,
    #[command(flatten)]
    exclude: crate::select::Exclude,
}
pub enum Edit {
    Add(Vec<PathBuf>),
    Remove(Vec<String>),
    Move(String, PathBuf),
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
    xc_core::job::check_not_age(&fs::File::open(&dest)?)?;
    let index = ArchiveIndex::open(&dest).map_err(|e| diagnostics::archive_error(&path, e))?;
    let target = index.format();
    xc_core::job::check_editable(&index)?;
    let excludes = opts.exclude.resolve(opts.ignore_case)?;
    let paths = clean_names(&index)?;
    let mut changes = Changes::default();
    match edit {
        Edit::Add(files) => {
            let roots = xc_core::tarball::source_roots(files)?;
            let manifest = backup::manifest_path(&dest);
            let checksum = backup::checksum_path(&dest);
            let sources = backup::collect(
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
                    Ok(if excludes.has(member.path) {
                        WalkDecision::Skip
                    } else {
                        WalkDecision::Include
                    })
                },
            )?;
            changes.add(sources, &paths)?;
        }
        Edit::Remove(selectors) => {
            for selector in &selectors {
                let pattern = Pattern::new(selector, opts.ignore_case)?;
                let matching: Vec<_> = paths
                    .iter()
                    .filter(|path| pattern.includes(path) && !excludes.has(path))
                    .cloned()
                    .collect();
                if matching.is_empty() {
                    return Err(Error::no_such_member(format!(
                        "no archive members matched {selector}"
                    ))
                    .into());
                }
                changes.remove.extend(matching);
            }
        }
        Edit::Move(selector, to) => {
            let pattern = Pattern::new(&selector, opts.ignore_case)?;
            let directory = to.as_os_str().as_encoded_bytes().ends_with(b"/");
            let to = clean_name(&to)?;
            if to.as_os_str().is_empty() {
                return Err(
                    Error::invalid_request("rename destination needs a member name").into(),
                );
            }
            let mut renames = HashMap::new();
            let roots: BTreeSet<_> = paths
                .iter()
                .filter(|path| !excludes.has(path))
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
            changes.rename(&renames, &paths, |path| excludes.has(path))?;
        }
    }
    let Changes {
        remove,
        replace,
        moved: mapping,
        sources,
        ..
    } = &changes;
    let added = replace.iter().filter(|path| !paths.contains(*path)).count();
    let summary = format!(
        "added {added}, replaced {}, removed {}, moved {}",
        replace.len() - added,
        remove.len(),
        mapping.len()
    );
    if opts.dry_run {
        let mut out = crate::stdout::stdout();
        for source in sources {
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
    rewrite::warn_of_losses(&index, target);
    crate::warnings::check()?;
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
        None,
        |writer| {
            let progress = display.progress();
            let comment = kept_comment(&index, target);
            let mut writer = progress.writer(writer);
            zip_comment::write(&mut writer, comment.as_deref(), |writer| {
                archive::encode_members_with_index(target, writer, None, progress, |emit| {
                    rewrite::visit_index(&dest, &index, target, None, emit, |original| {
                        changes.apply(original)
                    })?;
                    changes.append(emit)
                })
            })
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
