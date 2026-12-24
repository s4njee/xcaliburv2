//! Choose a destination before an automatic extraction writes anything.

use crate::diagnostics::{self, Diagnostic, Result};
use crate::progress::{self, Job, Kind, Mode};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, IsTerminal, Read, Seek, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileExt, FileTypeExt};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use xc_core::archive::{Format, NonTarStream};
use xc_core::browse::{ArchiveIndex, EntryKind, OpenOptions};
use xc_core::capabilities::{self, Availability, Build};
use xc_core::codec::Filter;
use xc_core::error::Context;
use xc_core::job::{
    self, Decompress, DestinationChoice, Extract, ExtractOptions, ExtractSummary, PlannedAction,
    PlannedEntry, Request,
};
use xc_core::questions::{Conflict, FileKind, OnConflict};
use xc_core::sandbox::{Created, Left, Plan};
use xc_core::{Error, ErrorKind};

pub(crate) enum Layout {
    Directory(OsString),
    Wrap(&'static str),
    Empty,
}

pub(crate) fn layout(index: &ArchiveIndex, strip: usize) -> xc_core::Result<Layout> {
    layout_with_metadata(index, strip, false)
}

fn layout_with_metadata(index: &ArchiveIndex, strip: usize, keep: bool) -> xc_core::Result<Layout> {
    let mut root = None;
    let mut is_directory = true;
    let mut entries = 0;
    for entry in index.entries() {
        xc_core::check_interrupt()?;
        // ZIP's extractor decodes legacy names before restoring them.
        let name = if index.format() == Format::Zip {
            Path::new(&entry.name)
        } else {
            Path::new(OsStr::from_bytes(&entry.raw_name))
        };
        if !keep && index.format() == Format::Zip && xc_core::entry::is_mac_metadata(name) {
            continue;
        }
        let Some(path) = xc_core::entry::stripped(name, strip)? else {
            continue;
        };
        let mut components = path.iter();
        let Some(first) = components.next() else {
            if entry.kind != EntryKind::Directory {
                return Err(Error::corrupt("empty archive file name").at_member(name));
            }
            // A `.` entry describes the archive root, not a folder to unwrap.
            continue;
        };
        if root.as_ref().is_some_and(|root: &OsString| root != first) {
            return Ok(Layout::Wrap("the archive has several top-level entries"));
        }
        root.get_or_insert_with(|| first.to_owned());
        is_directory &= components.next().is_some() || entry.kind == EntryKind::Directory;
        entries += 1;
    }
    Ok(match root {
        Some(name) if is_directory => Layout::Directory(name),
        Some(_) if entries == 1 => Layout::Wrap("the archive has one top-level entry"),
        Some(_) => Layout::Wrap("the archive has no single top-level directory"),
        None => Layout::Empty,
    })
}

/// Set by `xc` itself.
pub(crate) static CONFINE: AtomicBool = AtomicBool::new(false);

/// Leave this process only what the extraction needs, before it reads the archive. The folders made
/// for it, if there is a destination.
pub(crate) fn confine(
    archive: &Path,
    destination: Option<&Path>,
    (dry_run, left): (bool, Left),
    (network, check): (bool, Option<&crate::expect::Check>),
) -> Result<Option<Created>> {
    // Nothing gives the rights back, so only the program itself gives them up.
    if !CONFINE.load(Ordering::Relaxed) {
        return Ok(None);
    }
    let stream = archive == Path::new("-");
    // What is wrong with an archive or a destination is reported where it is used.
    if !stream && !network && !archive.exists() {
        return Ok(None);
    }
    let (mut plan, created) = if dry_run {
        let folder = destination.unwrap_or(Path::new("."));
        let mut plan = Plan {
            write: vec![std::env::temp_dir()],
            read: Plan::beside(archive),
            names: true,
            programs: xc_core::sandbox::needs_program(archive),
            ..Plan::default()
        };
        if folder.is_dir() {
            plan.read.push(folder.to_owned());
        }
        (plan, None)
    } else {
        let folder = destination.unwrap_or(Path::new("."));
        match Plan::extraction(archive, folder, left) {
            Ok((plan, created)) => (plan, Some(created)),
            Err(_) => return Ok(None),
        }
    };
    // A single compressed file is unpacked next to itself.
    if destination.is_none()
        && !dry_run
        && !stream
        && !network
        && matches!(Format::from_path(archive), None | Some(Format::Tar(_)))
    {
        plan.write.push(xc_core::parent_of(archive).to_owned());
    }
    plan.network = network;
    if let Some(check) = check {
        check.needs(&mut plan);
    }
    if !plan.confine()? && crate::progress::verbose() > 0 {
        eprintln!("xc: extracting without a sandbox, which this system does not offer here");
    }
    Ok(created)
}

pub fn run(
    mut request: Extract,
    automatic: bool,
    mode: Mode,
    no_input: bool,
    keep_mac_metadata: bool,
    mut options: ExtractOptions<'static>,
) -> Result<()> {
    let undo = options.undo.clone();
    let size_hint = options.size_hint;
    let skip_identical = options.skip_identical;
    let before_publish = options.before_publish.clone();
    let archive = request.archive.clone();
    let named = archive != Path::new("-");
    if interactive(&archive, no_input) {
        if request.conflicts == OnConflict::Fail {
            request.conflicts = OnConflict::Ask;
        }
        request.limits.ask = true;
    }
    let open = || File::open(&archive).with_context(|| format!("opening {}", show(&archive)));
    if !automatic {
        let target = show(&request.destination);
        crate::report::output(&request.destination);
        let display = extracting(&archive, target, mode);
        // Of a pipe, the engine applies this only when it turns out to be a ZIP.
        options.skip_mac_metadata = !keep_mac_metadata;
        if !named {
            let summary = restore(&request, None, &display, options)?;
            finish(display, summary, &show(&request.destination), None);
            return Ok(());
        }
        let mut file = open()?;
        if !file.metadata()?.is_file() {
            let summary = restore(&request, Some(file), &display, options)?;
            finish(display, summary, &show(&request.destination), None);
            return Ok(());
        }
        let mut prefix = [0; 8];
        let n = file.read_at(&mut prefix, 0)?;
        options.skip_mac_metadata =
            !keep_mac_metadata && Format::detect(&prefix[..n]) == Format::Zip;
        match run_with_prompt(&request, &display, options, |options| {
            job::extract_frontend(
                &request,
                Some(file.try_clone()?),
                display.progress(),
                options,
            )
        }) {
            Ok(summary) => {
                finish(display, summary, &show(&request.destination), None);
                return Ok(());
            }
            Err(error) => {
                let Some(stream) = error.downcast_ref::<NonTarStream>() else {
                    return Err(restore_error(&request, &display, error, undo.as_ref()));
                };
                // The tar reader rejected the stream before restoring any entry.
                drop(display);
                file.rewind()?;
                check_before(before_publish.as_ref(), &archive)?;
                return unpack_raw(&request, file, stream.0, false, mode, skip_identical);
            }
        }
    }

    let planning = progress::terminal(
        mode,
        Job {
            doing: "Planning extraction of",
            done: "Planned extraction of",
            target: crate::input_name(&archive),
            context: None,
            kind: Kind::Inspection,
        },
    );
    let mut file = if named {
        let file = open()?;
        let metadata = file.metadata()?;
        if metadata.is_file() {
            file
        } else if metadata.file_type().is_fifo() {
            spool_with_hint(file, size_hint, planning.progress())?
        } else {
            return Err(Error::invalid_request(format!(
                "{}: expected an archive file or pipe",
                show(&archive)
            ))
            .into());
        }
    } else {
        spool_with_hint(xc_core::cancel::stdin()?, size_hint, planning.progress())?
    };
    let before = file.metadata()?;
    let index_options = OpenOptions::new().progress(planning.progress().clone());
    let inspect = ArchiveIndex::open_file(&archive, file.try_clone()?, &index_options);
    let (plan, skip_mac, entry_total) = match inspect {
        Ok(index) => {
            if let Availability::NotInBuild { feature } =
                index.format().support_with(&Build::compiled()).extract
            {
                return Err(Error::unsupported_format(format!(
                    "{} extraction needs the {feature} feature",
                    index.format().name()
                ))
                .into());
            }
            let skip_mac = !keep_mac_metadata && index.format() == Format::Zip;
            let entry_total = if !skip_mac && request.strip_components == 0 {
                index.len() as u64
            } else {
                let mut n = 0;
                for entry in index.entries() {
                    xc_core::check_interrupt()?;
                    let path = if index.format() == Format::Zip {
                        Path::new(&entry.name)
                    } else {
                        Path::new(OsStr::from_bytes(&entry.raw_name))
                    };
                    if (!skip_mac || !xc_core::entry::is_mac_metadata(path))
                        && xc_core::entry::stripped(path, request.strip_components)?.is_some()
                    {
                        n += 1;
                    }
                }
                n
            };
            (
                layout_with_metadata(&index, request.strip_components, keep_mac_metadata)
                    .map_err(|error| diagnostics::archive_error(&archive, error))?,
                skip_mac,
                entry_total,
            )
        }
        Err(error) => {
            let Some(stream) = error.downcast_ref::<NonTarStream>() else {
                return Err(diagnostics::archive_error(&archive, error));
            };
            verify_unchanged(&file, &before)?;
            if options.verify_manifest {
                xc_core::manifest::reject_manifest_for_raw_stream(&archive, &mut file)
                    .map_err(|error| diagnostics::archive_error(&archive, error))?;
            }
            drop(planning);
            file.rewind()?;
            check_before(before_publish.as_ref(), &archive)?;
            return unpack_raw(&request, file, stream.0, true, mode, skip_identical);
        }
    };
    verify_unchanged(&file, &before)?;
    drop(planning);
    let empty = matches!(plan, Layout::Empty);
    let reason = match &plan {
        Layout::Directory(_) => "the archive has one top-level directory",
        Layout::Wrap(reason) => reason,
        Layout::Empty => "the archive has no entries to extract",
    };
    let mut reserved = None;
    let destination = match plan {
        Layout::Directory(name) => PathBuf::from(name),
        Layout::Wrap(_) | Layout::Empty => {
            request.destination = reserve_directory(&archive_stem(&archive))?;
            reserved = Some(request.destination.clone());
            request.destination.clone()
        }
    };
    crate::report::output(&destination);
    let destination = format!("{}/", show(&destination));
    let display = extracting(&archive, destination.clone(), mode);
    display.progress().expect_entries(entry_total);
    file.rewind()?;
    options.skip_mac_metadata = skip_mac;
    let mut summary = restore(&request, Some(file), &display, options)
        .inspect_err(|error| release_directory(error, reserved.as_deref()))?;
    // The engine counts an explicit `.` directory marker as an entry. It
    // has no separately restored path in an otherwise empty archive.
    if empty {
        summary.entries = 0;
    }
    finish(display, summary, &destination, Some(reason));
    Ok(())
}

pub(crate) fn run_selection(
    mut request: job::ExtractSelected,
    index: Option<ArchiveIndex>,
    automatic: bool,
    mode: Mode,
    no_input: bool,
    keep_mac_metadata: bool,
    mut options: ExtractOptions<'static>,
) -> Result<()> {
    let archive = request.extract.archive.clone();
    if interactive(&archive, no_input) {
        if request.extract.conflicts == OnConflict::Fail {
            request.extract.conflicts = OnConflict::Ask;
        }
        request.extract.limits.ask = true;
    }
    let selected = match index {
        Some(index) => job::prepare_opened_selection(index, &request),
        None => job::prepare_selection(&request, &xc_core::progress::Progress::default()),
    }
    .map_err(|error| diagnostics::extract_error(&archive, error))?;
    let skip_mac_metadata = selected.is_zip() && !keep_mac_metadata;
    options.skip_mac_metadata = skip_mac_metadata;
    let undo = options.undo.clone();
    let mut reserved = None;
    let target = if automatic {
        if let Some(root) = selected.root(skip_mac_metadata) {
            PathBuf::from(root)
        } else {
            request.extract.destination = reserve_directory(&archive_stem(&archive))?;
            reserved = Some(request.extract.destination.clone());
            request.extract.destination.clone()
        }
    } else {
        request.extract.destination.clone()
    };
    crate::report::output(&target);
    let display = extracting(&archive, show(&target), mode);
    let summary = run_with_prompt(&request.extract, &display, options, |options| {
        job::extract_selected_frontend(&request.extract, &selected, display.progress(), options)
    })
    .map_err(|error| restore_error(&request.extract, &display, error, undo.as_ref()))
    .inspect_err(|error| release_directory(error, reserved.as_deref()))?;
    finish(display, summary, &show(&target), None);
    Ok(())
}

const UNCHECKED: &str =
    "This archive has no checksum for each file, so check the contents of what was recovered.";

/// Extract what can be read of a damaged archive.
pub(crate) fn salvage(
    mut request: job::ExtractSelected,
    automatic: bool,
    mode: Mode,
    no_input: bool,
    keep_mac_metadata: bool,
    mut options: ExtractOptions<'static>,
) -> Result<()> {
    let archive = request.extract.archive.clone();
    // Before a folder is made for it, which can have the same name.
    let file = archive != Path::new("-")
        && fs::metadata(&archive)
            .map_err(|error| Error::from(error).context(format!("opening {}", show(&archive))))?
            .is_file();
    if !file {
        return Err(Error::new(
            ErrorKind::InvalidRequest,
            "--salvage needs an archive in a regular file",
        )
        .into());
    }
    if interactive(&archive, no_input) {
        if request.extract.conflicts == OnConflict::Fail {
            request.extract.conflicts = OnConflict::Ask;
        }
        request.extract.limits.ask = true;
    }
    options.skip_mac_metadata =
        !keep_mac_metadata && Format::from_path(&archive) == Some(Format::Zip);
    let mut reserved = None;
    if automatic {
        // Always a new folder: the archive can't tell its layout reliably.
        request.extract.destination = reserve_directory(&archive_stem(&archive))?;
        reserved = Some(request.extract.destination.clone());
    }
    crate::report::output(&request.extract.destination);
    let target = show(&request.extract.destination);
    let display = extracting(&archive, target.clone(), mode);
    let result = run_with_prompt(&request.extract, &display, options, |options| {
        job::salvage_frontend(&request, display.progress(), options)
    })
    .map_err(|error| restore_error(&request.extract, &display, error, None));
    if let Some(directory) = &reserved {
        // Fails when something was extracted to it, as it should.
        let _ = fs::remove_dir(directory);
    }
    let (summary, failed) = result?;
    crate::report::extracted(&summary);
    if failed.is_empty() {
        let unchecked = summary.unchecked;
        finish(display, summary, &target, None);
        if unchecked {
            crate::warnings::tip(format!("No damage was found. {UNCHECKED}"));
        }
        return Ok(());
    }
    display.clear_live_rows();
    let lossy = |entry: &&job::EntryReport| {
        matches!(
            entry.reason.kind,
            ErrorKind::Corrupt { .. } | ErrorKind::Truncated
        )
    };
    let (damaged, unwritten): (Vec<_>, Vec<_>) = failed.iter().partition(lossy);
    for (kind, entries) in [
        (crate::warnings::Kind::Damaged, &damaged),
        (crate::warnings::Kind::Unwritten, &unwritten),
    ] {
        for entry in entries {
            let (name, reason) = (show(&entry.path).to_string(), &entry.reason.message);
            crate::warnings::note(
                kind,
                if entry.path == archive || reason.starts_with(&name) {
                    reason.clone()
                } else {
                    format!("{name}: {reason}")
                },
            );
        }
    }
    let recovered = match summary.entries {
        0 => "nothing could be recovered".to_owned(),
        1 => format!("recovered 1 entry into {target}"),
        n => format!("recovered {n} entries into {target}"),
    };
    if damaged.is_empty() {
        let kind = unwritten[0].reason.kind.clone();
        let message = format!(
            "{}: {recovered}; {} named above could not be written",
            show(&archive),
            unwritten.len()
        );
        return Err(crate::diagnostics::extract_error(
            &archive,
            Error::new(kind, message),
        ));
    }
    // The others are parts of the archive, which may have held any number.
    let lost = match failed.iter().filter(|entry| entry.path != archive).count() {
        0 => String::new(),
        n => format!("; {n} named above could not be"),
    };
    let message = format!("{} is damaged: {recovered}{lost}", show(&archive));
    let hint = if summary.entries == 0 {
        "The warnings above say what is damaged.".to_owned()
    } else if summary.unchecked {
        format!("The warnings above say what is missing. {UNCHECKED}")
    } else {
        "The warnings above say what is missing. The rest matches its checksums.".to_owned()
    };
    Err(Diagnostic::with_hint(Error::corrupt(message), hint))
}

pub(crate) fn selected(
    index: &ArchiveIndex,
    destination: PathBuf,
    members: Vec<PathBuf>,
    mode: Mode,
) -> Result<()> {
    if members.is_empty() {
        return Ok(());
    }
    let archive = index.path().to_owned();
    let file = index.extraction_input()?;
    let target = show(&destination);
    let display = extracting(&archive, target.clone(), mode);
    let request = Extract {
        archive,
        destination,
        conflicts: if io::stdin().is_terminal() && io::stderr().is_terminal() {
            OnConflict::Ask
        } else {
            OnConflict::Fail
        },
        strip_components: 0,
        members,
        keep_going: false,
        limits: Default::default(),
    };
    let summary = restore(
        &request,
        Some(file),
        &display,
        ExtractOptions {
            skip_mac_metadata: index.format() == Format::Zip,
            undo: Some(Default::default()),
            ..Default::default()
        },
    )?;
    finish(display, summary, &target, None);
    Ok(())
}

/// Whether questions can be asked on the terminal: the archive isn't read from stdin, and both
/// stdin and stderr are a terminal.
fn interactive(archive: &Path, no_input: bool) -> bool {
    archive != Path::new("-")
        && !no_input
        && io::stdin().is_terminal()
        && io::stderr().is_terminal()
}

fn run_with_prompt<T>(
    request: &Extract,
    display: &progress::Display,
    options: ExtractOptions<'static>,
    run: impl FnOnce(ExtractOptions<'_>) -> xc_core::Result<T>,
) -> xc_core::Result<T> {
    let mut ask =
        |question: &Conflict,
         preview: &mut dyn FnMut() -> xc_core::Result<Option<job::Comparison>>| {
            display.with_prompt(|| crate::prompt::conflict(question, preview))
        };
    let mut decision = |path: &Path, reason: &str| {
        display.decision(|| format!("{}: {}", show(path), crate::listing::safe(reason)));
    };
    let mut past_limit = |path: &Path, message: &str| {
        display.with_prompt(|| crate::prompt::exceed_limit(path, message))
    };
    run(ExtractOptions {
        skip_identical: options.skip_identical,
        skip_mac_metadata: options.skip_mac_metadata,
        size_hint: options.size_hint,
        verify_manifest: options.verify_manifest,
        undo: options.undo,
        before_publish: options.before_publish,
        attributes: options.attributes,
        decision: (progress::verbose() >= 2)
            .then_some(&mut decision as &mut job::RestoreDecision<'_>),
        prompt: if request.conflicts == OnConflict::Ask {
            Some(&mut ask)
        } else {
            None
        },
        limit_prompt: request
            .limits
            .ask
            .then_some(&mut past_limit as &mut job::LimitPrompt<'_>),
    })
}

fn restore(
    request: &Extract,
    file: Option<File>,
    display: &progress::Display,
    options: ExtractOptions<'static>,
) -> Result<ExtractSummary> {
    let undo = options.undo.clone();
    run_with_prompt(request, display, options, |options| {
        job::extract_frontend(request, file, display.progress(), options)
    })
    .map_err(|error| restore_error(request, display, error, undo.as_ref()))
}

fn restore_error(
    request: &Extract,
    display: &progress::Display,
    error: Error,
    undo: Option<&Arc<AtomicBool>>,
) -> Diagnostic {
    let undone = undo.is_some_and(|undone| undone.load(Ordering::Relaxed));
    let (done, total) = display.restored();
    let mut diagnostic = if error.is_cancelled() {
        let amount = match total {
            Some(n) => format!("{done} of {n} entries"),
            None if done == 1 => "1 entry".to_owned(),
            None => format!("{done} entries"),
        };
        let destination = show(&request.destination);
        Diagnostic::interrupted(
            error,
            if undone {
                format!("Interrupted. {destination} is as it was before.")
            } else {
                format!("Interrupted after restoring {amount} in {destination}.")
            },
        )
    } else {
        let diagnostic = diagnostics::extract_error(&request.archive, error);
        // A conflict comes with its own ways on.
        if undone && done > 0 && *diagnostic.error.kind() != ErrorKind::Conflict {
            diagnostic
                .after_undo("What was extracted is undone again; --keep-partial would keep it.")
        } else {
            diagnostic
        }
    };
    diagnostic.undone = undone;
    diagnostic
}

/// Take away a folder made for the archive, if its extraction left nothing in it.
fn release_directory(error: &Diagnostic, reserved: Option<&Path>) {
    if error.undone
        && let Some(directory) = reserved
    {
        // Fails when something else is in it, as it should.
        let _ = fs::remove_dir(directory);
    }
}

fn finish(
    display: progress::Display,
    summary: ExtractSummary,
    destination: &str,
    reason: Option<&str>,
) {
    let noun = if summary.entries == 1 {
        "entry"
    } else {
        "entries"
    };
    crate::report::extracted(&summary);
    let where_from = reason.map_or_else(String::new, |reason| format!(" ({reason})"));
    let message = format!(
        "Extracted {} {noun} ({}) into {destination}{where_from} in {}",
        summary.entries,
        progress::amount(summary.bytes),
        display.elapsed()
    );
    display.finish_exact(&message, &details(&summary));
}

fn details(summary: &ExtractSummary) -> Vec<String> {
    let mut details = Vec::new();
    if summary.skipped > 0 {
        details.push(format!(
            "skipped {} existing (use --overwrite to replace)",
            summary.skipped
        ));
    }
    if summary.unchanged > 0 {
        details.push(format!("{} unchanged", summary.unchanged));
    }
    if summary.renamed > 0 {
        details.push(format!("renamed {}", summary.renamed));
    }
    if summary.backed_up > 0 {
        details.push(format!("backed up {}", summary.backed_up));
    }
    // Not the owner: most archives come from someone else.
    let left_out = &summary.left_out;
    if left_out.special_permissions > 0 {
        details.push(format!(
            "left out the setuid, setgid or sticky bits of {}",
            left_out.special_permissions
        ));
    }
    if left_out.attributes > 0 {
        details.push(format!(
            "left out extended attributes or ACLs of {}",
            left_out.attributes
        ));
    }
    details
}

fn extracting(archive: &Path, destination: String, mode: Mode) -> progress::Display {
    progress::terminal(
        mode,
        Job {
            doing: "Extracting",
            done: "Extracted",
            target: crate::input_name(archive),
            context: Some(("into", destination)),
            kind: Kind::Extraction,
        },
    )
}

fn spool_with_hint(
    input: impl Read,
    hint: Option<u64>,
    progress: &xc_core::progress::Progress,
) -> Result<File> {
    progress.begin(hint, xc_core::progress::Phase::Reading);
    spool(progress.reader(input))
}

fn spool(mut input: impl Read) -> Result<File> {
    let mut file =
        tempfile::tempfile().context("creating a temporary copy of the archive stream")?;
    xc_core::copy(&mut input, &mut file).context("copying archive stream to temporary storage")?;
    file.rewind()?;
    Ok(file)
}

fn check_before(check: Option<&job::BeforePublish>, archive: &Path) -> Result<()> {
    match check {
        Some(check) => check(false).map_err(|error| diagnostics::archive_error(archive, error)),
        None => Ok(()),
    }
}

fn verify_unchanged(file: &File, before: &fs::Metadata) -> Result<()> {
    if !xc_core::entry::unchanged_file(before, &file.metadata()?) {
        return Err(Error::source_changed("the archive changed while planning extraction").into());
    }
    Ok(())
}

fn show(path: &Path) -> String {
    path.as_os_str()
        .to_string_lossy()
        .escape_debug()
        .to_string()
}

fn valid_base(name: &OsStr) -> bool {
    !name.is_empty() && name != "." && name != ".."
}

pub(crate) fn without_suffix(
    name: &OsStr,
    suffixes: impl Iterator<Item = &'static str>,
) -> Option<&OsStr> {
    let bytes = name.as_bytes();
    suffixes
        .filter_map(|suffix| {
            let at = bytes.len().checked_sub(suffix.len())?;
            let (stem, ending) = bytes.split_at(at);
            let stem = OsStr::from_bytes(stem);
            (ending.eq_ignore_ascii_case(suffix.as_bytes()) && valid_base(stem)).then_some(stem)
        })
        .min_by_key(|stem| stem.as_bytes().len())
}

fn archive_stem(archive: &Path) -> OsString {
    if archive == Path::new("-") {
        return "archive".into();
    }
    let remote = archive.to_str().filter(|_| crate::remote::is_url(archive));
    let remote = remote.map(|url| PathBuf::from(crate::remote::file_name(url)));
    let archive = remote.as_deref().unwrap_or(archive);
    let Some(name) = archive.file_name() else {
        return "archive".into();
    };
    without_suffix(
        name,
        capabilities::formats()
            .into_iter()
            .flat_map(|format| format.suffixes().iter().copied()),
    )
    .or_else(|| archive.file_stem().filter(|stem| valid_base(stem)))
    .unwrap_or(name)
    .to_owned()
}

fn reserve_directory(stem: &OsStr) -> Result<PathBuf> {
    for number in 1u64.. {
        xc_core::check_interrupt()?;
        let mut name = stem.to_owned();
        if number != 1 {
            name.push(format!("-{number}"));
        }
        let path = PathBuf::from(name);
        // Reserve the candidate atomically. Files and symlinks also count as
        // collisions, regardless of the member overwrite policy.
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(Error::from(error)
                    .context(format!("creating {}", show(&path)))
                    .into());
            }
        }
    }
    unreachable!()
}

fn check_raw(request: &Extract) -> Result<()> {
    if request.strip_components != 0 {
        return Err(Diagnostic::with_hint(
            Error::invalid_request("a raw compressed file has no archive path components"),
            "Omit --strip-components to unpack it.",
        ));
    }
    Ok(())
}

/// Where the contents of a raw compressed file go: the folder, and the name in it.
fn raw_output(request: &Extract, filter: Filter, automatic: bool) -> (&Path, OsString) {
    let downloaded = crate::expect::download().is_some_and(|(local, _)| *local == request.archive);
    let dir = if automatic && downloaded {
        Path::new(".")
    } else if automatic {
        xc_core::parent_of(&request.archive)
    } else {
        &request.destination
    };
    let name = match request
        .archive
        .file_name()
        .filter(|_| request.archive != Path::new("-"))
    {
        Some(name) => without_suffix(name, filter.suffixes().iter().copied())
            .map(OsStr::to_owned)
            .unwrap_or_else(|| {
                let mut output = name.to_owned();
                output.push(".out");
                output
            }),
        None => "stdin.out".into(),
    };
    (dir, name)
}

/// Why a member is refused, in words for people, if it is because it is unsafe (TRUST-1).
fn unsafe_reason(entry: &PlannedEntry) -> Option<String> {
    let PlannedAction::Reject(report) = &entry.action else {
        return None;
    };
    if !matches!(report.kind, ErrorKind::UnsafePath { .. }) {
        return None;
    }
    Some(if entry.member.is_absolute() {
        "its path starts at the root of the file system".into()
    } else if entry
        .member
        .components()
        .any(|part| part == Component::ParentDir)
    {
        "its path leads out of the destination".into()
    } else if report.message.starts_with("refusing symlink")
        || report.message.starts_with("refusing unsafe archive path")
    {
        "it links to something outside the destination".into()
    } else {
        report.message.clone()
    })
}

/// An extraction stops at the first unsafe entry. Name every one, with its reason, so that people
/// see what the archive tried.
pub(crate) fn explain_refusals(
    error: Diagnostic,
    request: Request,
    automatic: bool,
    keep_mac_metadata: bool,
) -> Diagnostic {
    let (Request::Extract(extract)
    | Request::ExtractSelected(job::ExtractSelected { extract, .. })) = &request
    else {
        return error;
    };
    if !matches!(error.error.kind(), ErrorKind::UnsafePath { .. })
        || extract.archive == Path::new("-")
    {
        return error;
    }
    // What cannot be planned is left at the first error.
    let Ok((preview, _)) = job::preview_extraction(request, automatic, !keep_mac_metadata) else {
        return error;
    };
    for entry in &preview.entries {
        if let Some(reason) = unsafe_reason(entry) {
            let message = format!("refused {}: {reason}", entry.member.display());
            crate::warnings::note(crate::warnings::Kind::Refused, message);
        }
    }
    let written = if error.undone {
        "Nothing was extracted."
    } else {
        "Nothing was written outside the destination."
    };
    let mut explained = Diagnostic::with_hint(
        error.error,
        format!(
            "{written} To extract the rest, leave these entries out with --exclude, or name the members you want."
        ),
    );
    explained.undone = error.undone;
    explained
}

/// Say what the extraction would do, and end as it would (SEL-4). Nothing is written.
pub(crate) fn dry_run(
    mut request: Request,
    automatic: bool,
    no_input: bool,
    keep_mac_metadata: bool,
    sync: bool,
) -> Result<()> {
    let (Request::Extract(extract)
    | Request::ExtractSelected(job::ExtractSelected { extract, .. })) = &mut request
    else {
        unreachable!("an extraction");
    };
    if extract.archive == Path::new("-") {
        return Err(Diagnostic::with_hint(
            Error::invalid_request("--dry-run needs an archive file, not standard input"),
            "Save the archive to a file first.",
        ));
    }
    if extract.conflicts == OnConflict::Fail && interactive(&extract.archive, no_input) {
        extract.conflicts = OnConflict::Ask;
    }
    let extract = extract.clone();
    let whole = matches!(request, Request::Extract(_));
    crate::report::dry_run();
    let planned = job::preview_extraction(request.clone(), automatic, !keep_mac_metadata);
    let mut out = crate::stdout::stdout();
    let (preview, stops_at) = match planned {
        Ok(planned) => planned,
        Err(error) => {
            let Some(stream) = error.downcast_ref::<NonTarStream>().filter(|_| whole) else {
                return Err(diagnostics::extract_error(&extract.archive, error));
            };
            return dry_run_raw(&mut out, &extract, stream.0, automatic);
        }
    };
    let base = match &preview.choice {
        DestinationChoice::ArchiveRoot(_) => PathBuf::new(),
        DestinationChoice::Wrapper => preview.destination.file_name().unwrap_or_default().into(),
        _ => extract.destination.clone(),
    };
    let leftovers = if sync {
        job::leftovers(&request, &preview)?
    } else {
        Vec::new()
    };
    if crate::report::on() {
        report_plan(&preview.entries, &base);
        for leftover in &leftovers {
            crate::report::planned(
                &leftover.path,
                "remove",
                None,
                Some(&base.join(&leftover.path)),
                None,
            );
        }
        return match stops_at {
            Some(error) => Err(diagnostics::extract_error(&extract.archive, error)),
            None => Ok(()),
        };
    }
    let mut counts = [0u64; 3];
    for entry in &preview.entries {
        let [replaced, skipped, refused] = &mut counts;
        let named = |path: &Path| {
            let mut name = crate::listing::safe(&path.to_string_lossy());
            if entry.kind == FileKind::Directory && !name.ends_with('/') {
                name.push('/');
            }
            name
        };
        let member = named(&entry.member);
        let target = entry
            .destination
            .as_ref()
            .map_or_else(|| member.clone(), |path| named(&base.join(path)));
        let size = if entry.kind == FileKind::File {
            format!(" ({})", progress::amount(entry.bytes))
        } else {
            String::new()
        };
        match &entry.action {
            PlannedAction::Create => writeln!(out, "Would write {target}{size}")?,
            // The folder is there already.
            PlannedAction::Merge => {}
            PlannedAction::Replace => {
                *replaced += 1;
                writeln!(out, "Would replace {target}{size}")?;
            }
            PlannedAction::Backup => {
                *replaced += 1;
                writeln!(out, "Would replace {target}{size}, keeping a backup")?;
            }
            PlannedAction::KeepBoth => {
                writeln!(out, "Would write {target}{size} for {member}, which exists")?;
            }
            PlannedAction::Ask => {
                writeln!(out, "Would ask about {target}{size}, which exists")?;
            }
            // The archive's own root, which is not a member that anyone chose.
            PlannedAction::Skip(_)
                if entry.destination.is_none() && entry.kind == FileKind::Directory => {}
            PlannedAction::Skip(reason) => {
                *skipped += 1;
                let reason = crate::listing::safe(reason);
                writeln!(out, "Would skip {target}: {reason}")?;
            }
            PlannedAction::Reject(report) => {
                *refused += 1;
                let reason = unsafe_reason(entry).unwrap_or_else(|| report.message.clone());
                let reason = crate::listing::safe(&reason);
                writeln!(out, "Would refuse {target}: {reason}")?;
            }
            _ => writeln!(out, "Would write {target}{size}")?,
        }
    }
    for leftover in &leftovers {
        let slash = if leftover.directory { "/" } else { "" };
        let path = crate::listing::safe(&base.join(&leftover.path).to_string_lossy());
        writeln!(out, "Would remove {path}{slash}")?;
    }
    let mut summary = format!(
        "Dry run: {} {} ({}) into {}",
        preview.write_entries,
        if preview.write_entries == 1 {
            "entry"
        } else {
            "entries"
        },
        progress::amount(preview.write_bytes),
        if base.as_os_str().is_empty() {
            ".".into()
        } else {
            show(&base)
        }
    );
    for (count, what) in counts.iter().zip(["replaced", "skipped", "refused"]) {
        if *count > 0 {
            summary.push_str(&format!(", {count} {what}"));
        }
    }
    if !leftovers.is_empty() {
        summary.push_str(&format!(", {} removed", leftovers.len()));
    }
    let free = progress::amount(preview.available_bytes);
    writeln!(out, "{summary}; {free} free. Nothing was written.")?;
    out.flush()?;
    match stops_at {
        Some(error) => Err(diagnostics::extract_error(&extract.archive, error)),
        None => Ok(()),
    }
}

/// The plan of a dry run, for `--json` and `--jsonl`.
fn report_plan(entries: &[PlannedEntry], base: &Path) {
    crate::report::output(if base.as_os_str().is_empty() {
        Path::new(".")
    } else {
        base
    });
    for entry in entries {
        let (outcome, reason) = match &entry.action {
            PlannedAction::Merge => continue,
            // The archive's own root, which is not a member that anyone chose.
            PlannedAction::Skip(_)
                if entry.destination.is_none() && entry.kind == FileKind::Directory =>
            {
                continue;
            }
            PlannedAction::Replace => ("replace", None),
            PlannedAction::Backup => ("back_up", None),
            PlannedAction::KeepBoth => ("rename", None),
            PlannedAction::Ask => ("ask", None),
            PlannedAction::Skip(reason) => ("skip", Some(reason.to_string())),
            PlannedAction::Reject(report) => (
                "refuse",
                Some(unsafe_reason(entry).unwrap_or_else(|| report.message.clone())),
            ),
            _ => ("write", None),
        };
        let destination = entry.destination.as_ref().map(|path| base.join(path));
        crate::report::planned(
            &entry.member,
            outcome,
            (entry.kind == FileKind::File).then_some(entry.bytes),
            destination.as_deref(),
            reason,
        );
    }
}

fn dry_run_raw(
    out: &mut impl Write,
    request: &Extract,
    filter: Filter,
    automatic: bool,
) -> Result<()> {
    check_raw(request)?;
    let (dir, name) = raw_output(request, filter, automatic);
    let output = dir.join(name);
    let visible = show(&output);
    let line = match (output.symlink_metadata(), request.conflicts) {
        (Err(_), _) => format!("Would write {visible}"),
        (_, OnConflict::Fail) => {
            let error = Error::new(ErrorKind::Conflict, format!("{visible} already exists"));
            return Err(diagnostics::extract_error(
                &request.archive,
                error.at_member(&output),
            ));
        }
        (_, OnConflict::Skip) => format!("Would skip {visible}: it already exists"),
        (_, OnConflict::Replace) => format!("Would replace {visible}"),
        (_, OnConflict::Backup) => format!("Would replace {visible}, keeping a backup"),
        (_, OnConflict::KeepBoth) => {
            format!("Would write under another name, because {visible} exists")
        }
        (_, OnConflict::ReplaceIfNewer) => {
            format!("Would replace {visible} if the archive's copy is newer")
        }
        _ => format!("Would ask about {visible}, which exists"),
    };
    if crate::report::on() {
        let outcome = match (output.symlink_metadata(), request.conflicts) {
            (Err(_), _) => "write",
            (_, OnConflict::Skip) => "skip",
            (_, OnConflict::Replace) => "replace",
            (_, OnConflict::Backup) => "back_up",
            (_, OnConflict::KeepBoth) => "rename",
            (_, OnConflict::ReplaceIfNewer) => "replace_if_newer",
            _ => "ask",
        };
        crate::report::output(dir);
        crate::report::planned(
            Path::new(output.file_name().unwrap_or_default()),
            outcome,
            None,
            Some(&output),
            None,
        );
        return Ok(());
    }
    writeln!(out, "{line}")?;
    writeln!(
        out,
        "Dry run: 1 file, whose size is known only once it is decompressed. Nothing was written."
    )?;
    out.flush()?;
    Ok(())
}

fn unpack_raw(
    request: &Extract,
    file: File,
    filter: Filter,
    automatic: bool,
    mode: Mode,
    skip_identical: bool,
) -> Result<()> {
    check_raw(request)?;
    let (dir, name) = raw_output(request, filter, automatic);
    fs::create_dir_all(dir).with_context(|| format!("creating {}", show(dir)))?;
    let output = dir.join(name);
    let visible = show(&output);
    crate::report::output(&output);
    let request_raw = Decompress {
        input: request.archive.clone(),
        output,
        overwrite: request.conflicts == OnConflict::Replace,
    };
    let display = progress::terminal(
        mode,
        Job {
            doing: "Decompressing",
            done: "Decompressed",
            target: crate::input_name(&request.archive),
            context: Some(("into", visible.clone())),
            kind: Kind::Decompression,
        },
    );
    if skip_identical
        || matches!(
            request.conflicts,
            OnConflict::Ask
                | OnConflict::Backup
                | OnConflict::KeepBoth
                | OnConflict::ReplaceIfNewer
        )
    {
        let options = ExtractOptions {
            skip_identical,
            ..Default::default()
        };
        let summary = run_with_prompt(request, &display, options, |options| {
            job::extract_raw_frontend(
                request,
                &request_raw.output,
                file,
                display.progress(),
                options,
            )
        })
        .map_err(|error| diagnostics::extract_error(&request.archive, error))?;
        crate::report::extracted(&summary);
        let message = if summary.entries == 1 && summary.renamed == 0 {
            format!("Extracted 1 file to {visible}")
        } else {
            format!(
                "Extracted {} {} into {}",
                summary.entries,
                if summary.entries == 1 {
                    "file"
                } else {
                    "files"
                },
                show(dir)
            )
        };
        display.finish_exact(&message, &details(&summary));
        return Ok(());
    }
    let mut past_limit = |path: &Path, message: &str| {
        display.with_prompt(|| crate::prompt::exceed_limit(path, message))
    };
    let progress = display.progress();
    let decoded = job::decompress_opened_within(
        &request_raw,
        file,
        progress,
        request.limits,
        Some(&mut past_limit),
    );
    match decoded {
        Ok(_) => {
            crate::report::extracted(&ExtractSummary {
                entries: 1,
                ..Default::default()
            });
            display.finish_named(&format!("Extracted 1 file to {visible}"));
        }
        Err(error)
            if *error.kind() == ErrorKind::Conflict && request.conflicts == OnConflict::Skip =>
        {
            crate::report::extracted(&ExtractSummary {
                skipped: 1,
                ..Default::default()
            });
            drop(display);
            if progress::enabled(mode) {
                eprintln!("Skipped existing file {visible}");
            }
        }
        Err(error) if *error.kind() == ErrorKind::Conflict => {
            return Err(Diagnostic::with_hint(
                error,
                "Use --overwrite to replace the file, --skip-existing to keep it, or -C another/dir to extract elsewhere.",
            ));
        }
        Err(error) if matches!(error.kind(), ErrorKind::LimitExceeded { .. }) => {
            return Err(diagnostics::extract_error(&request.archive, error));
        }
        Err(error) => {
            return Err(diagnostics::job_error(
                &Request::Decompress(request_raw),
                error,
            ));
        }
    }
    Ok(())
}
