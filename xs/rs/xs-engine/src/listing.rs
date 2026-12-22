//! `--list-only`, and rsync's "one source and no destination lists it": `src/listing.cpp`.
//!
//! The side that holds the sources walks them as a sender would (the same filters, `-x`,
//! `-R` and `--files-from` selection), but sends no data: a local listing prints each entry
//! at once, a server streams LIST_ENTRY frames and a LIST_END, and the client prints those.
//! Every file type is listed whatever `-l` or `-D` say, and no file is ever opened.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;
use std::sync::Arc;

use xs_wire::{Decoder, Encoder};
use xs_wire::io_control::IoControl;

use crate::filter::FilterList;
use crate::protocol::{self, feature, frame_type, msg_kind, Options, T_BLK, T_DIR, T_LNK, T_REG};
use crate::scan::{self, SourceEntry};
use crate::transfer::outbox::FrameOut;

const MAX_VERIFIED_LIST_BYTES: usize = 64 << 20;

/// One listed entry, as LIST_ENTRY carries it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Item {
    pub path: Vec<u8>,
    pub kind: u8,
    pub mode: u32,
    pub size: i64,
    pub mtime: i64,
    /// A symlink's target; empty for anything else.
    pub target: Vec<u8>,
    /// The absolute source path, for a peer that judges names against its own filters.
    pub source: Vec<u8>,
}

/// What the walk reports: an entry, or a line of rsync's own output (`skipping directory`).
pub enum Event {
    Item(Item),
    Note(String),
}

struct Frame {
    entries: Vec<SourceEntry>,
    rel: Vec<u8>,
    filters: Arc<FilterList>,
    files_done: bool,
    index: usize,
}

fn absolute(path: &Path) -> Vec<u8> {
    let full = if path.is_absolute() { path.to_path_buf() } else { std::env::current_dir().unwrap_or_default().join(path) };
    full.as_os_str().as_bytes().to_vec()
}

fn item(opts: &Options, path: Vec<u8>, entry_kind: u8, attrs: &protocol::Attrs, size: i64, target: Vec<u8>, source: &Path) -> Item {
    Item {
        path,
        kind: entry_kind,
        mode: crate::perms::apply(&opts.chmod_rules, attrs.mode, entry_kind) & 0o7777,
        size: size.max(0),
        mtime: attrs.mtime,
        target: if entry_kind == T_LNK { target } else { Vec::new() },
        source: absolute(source),
    }
}

/// Walk `sources` and report each entry in rsync's listing order: the root (`.`) when a
/// source ended in `/`, then each directory's files before its subdirectories, depth first.
/// Returns the exit code the walk earned (23 when something could not be read).
pub fn walk(sources: &[OsString], opts: &Options, emit: &mut dyn FnMut(Event) -> io::Result<()>) -> io::Result<i32> {
    // `dir/..` names the directory above, contents and all, as `dir/../` does.
    let mut sources: Vec<OsString> = sources
        .iter()
        .map(|source| {
            let bytes = source.as_bytes();
            if bytes == b".." || bytes.ends_with(b"/..") {
                let mut slashed = bytes.to_vec();
                slashed.push(b'/');
                OsString::from_vec(slashed)
            } else {
                source.clone()
            }
        })
        .collect();
    let selecting = opts.relative || opts.files_from_set;
    let (kept, skipped) = scan::skip_directories(&sources, opts);
    for text in skipped {
        emit(Event::Note(text))?;
    }
    sources = kept;
    if sources.is_empty() {
        return Ok(crate::errors::code());
    }
    let root = if selecting {
        let names = if opts.files_from_set { Some(opts.file_names.as_slice()) } else { None };
        scan::build_selection(&sources, names, opts, &opts.filters)?
    } else {
        scan::build_root(&sources, opts)?
    };
    let selection = root.selection.as_ref();
    if let Some(attrs) = &root.attrs {
        let source = root.base.join(".");
        emit(Event::Item(item(opts, b".".to_vec(), T_DIR, attrs, attrs.size, Vec::new(), &source)))?;
    }
    let root_filters =
        if selection.is_some() { FilterList::default() } else { opts.filters.in_directory(&root.base, b"", false) };
    let root_dev = root.attrs.as_ref().map_or(0, |attrs| attrs.hdev);
    let mut stack = vec![Frame {
        entries: prepare(opts, root.entries, b"", &root_filters, selection.is_some(), root_dev),
        rel: Vec::new(),
        filters: Arc::new(root_filters),
        files_done: false,
        index: 0,
    }];
    while let Some(frame) = stack.last_mut() {
        if !frame.files_done {
            for entry in frame.entries.iter().filter(|entry| entry.meta.kind != T_DIR) {
                let meta = &entry.meta;
                let path = scan::join_rel(&frame.rel, &meta.name);
                emit(Event::Item(item(opts, path, meta.kind, &meta.attrs, meta.size, meta.link.clone(), &entry.path)))?;
            }
            frame.files_done = true;
        }
        while frame.index < frame.entries.len() && frame.entries[frame.index].meta.kind != T_DIR {
            frame.index += 1;
        }
        if frame.index == frame.entries.len() {
            stack.pop();
            continue;
        }
        let entry = &frame.entries[frame.index];
        frame.index += 1;
        let meta = &entry.meta;
        let rel = scan::join_rel(&frame.rel, &meta.name);
        emit(Event::Item(item(opts, rel.clone(), T_DIR, &meta.attrs, meta.size, Vec::new(), &entry.path)))?;
        // A mount point under -x is listed, never entered.
        if !(opts.recursive || selection.is_some()) || meta.rdev == 1 {
            continue;
        }
        let (entries, filters) = match selection {
            Some(selection) => {
                (selection.dirs.get(&rel).map(|dir| dir.entries.clone()).unwrap_or_default(), Arc::new(FilterList::default()))
            }
            None => {
                let own = Arc::new(entry.filters.as_ref().unwrap_or(&frame.filters).in_directory(&entry.path, &rel, false));
                let mut listed = Vec::new();
                for dir in std::iter::once(&entry.path).chain(&entry.also) {
                    match scan::scan_dir_filtered(dir, opts, &own, &rel) {
                        Ok(found) => listed.extend(found),
                        Err(error) => crate::errors::opendir_failed(dir, &error),
                    }
                }
                let listed = if entry.also.is_empty() { listed } else { scan::merge_sources(listed) };
                (listed, own)
            }
        };
        let entries = prepare(opts, entries, &rel, &filters, selection.is_some(), meta.attrs.hdev);
        stack.push(Frame { entries, rel, filters, files_done: false, index: 0 });
    }
    Ok(crate::errors::code())
}

/// A directory's entries as the sender keeps them: its filters (a selection is filtered
/// already), and `-x`, which marks a mount point once and leaves it out twice.
fn prepare(opts: &Options, entries: Vec<SourceEntry>, rel: &[u8], filters: &FilterList, selected: bool, dev: u64) -> Vec<SourceEntry> {
    let mut entries: Vec<SourceEntry> = if selected {
        entries
    } else {
        entries
            .into_iter()
            .filter(|entry| {
                !entry
                    .filters
                    .as_deref()
                    .unwrap_or(filters)
                    .excluded(&scan::join_rel(rel, &entry.meta.name), entry.meta.kind == T_DIR)
            })
            .collect()
    };
    if opts.one_fs > 0 && dev != 0 {
        entries.retain_mut(|entry| {
            if entry.meta.kind != T_DIR || entry.meta.attrs.hdev == dev {
                return true;
            }
            entry.meta.rdev = 1;
            opts.one_fs < 2
        });
    }
    entries
}

/// `listing_output`: `drwxr-x--T          4,096 2020/09/13 12:26:40 name`, or `None` when
/// the time cannot be shown (reported, and the entry left out).
pub fn line(item: &Item, links: bool, ungrouped: bool, raw_names: bool) -> Option<Vec<u8>> {
    const TYPES: &[u8; 8] = b"?-dlpscb";
    let mut mode = [b'-'; 10];
    mode[0] = if item.kind <= T_BLK { TYPES[item.kind as usize] } else { b'?' };
    for (i, slot) in mode[1..].iter_mut().enumerate() {
        if item.mode & (1 << (8 - i)) != 0 {
            *slot = b"rwx"[i % 3];
        }
    }
    if item.mode & 0o4000 != 0 {
        mode[3] = if item.mode & 0o100 != 0 { b's' } else { b'S' };
    }
    if item.mode & 0o2000 != 0 {
        mode[6] = if item.mode & 0o010 != 0 { b's' } else { b'S' };
    }
    if item.mode & 0o1000 != 0 {
        mode[9] = if item.mode & 0o001 != 0 { b't' } else { b'T' };
    }
    let (size, width) = if ungrouped {
        (item.size.to_string(), 11)
    } else {
        (crate::output::fmt_num(item.size as u64), 14)
    };
    let time = crate::ffi::local_time(item.mtime);
    if time == "?" {
        crate::errors::report(
            crate::errors::PARTIAL,
            &format!("cannot represent listing modification time for \"{}\"", String::from_utf8_lossy(&item.path)),
        );
        return None;
    }
    let mut out = mode.to_vec();
    out.extend_from_slice(format!(" {size:>width$} {time} ").as_bytes());
    out.extend(crate::output::escape_name(&item.path, raw_names));
    if item.kind == T_LNK && links {
        out.extend_from_slice(b" -> ");
        out.extend(crate::output::escape_name(&item.target, raw_names));
    }
    out.push(b'\n');
    Some(out)
}

/// What the client prints: each entry counted for `--stats`, and shown unless `-q`.
pub struct Printer {
    pub links: bool,
    pub ungrouped: bool,
    pub raw_names: bool,
    pub quiet: bool,
}

impl Printer {
    pub fn print(&self, item: &Item) {
        crate::progress::seen(item.kind, if item.kind == T_DIR { 0 } else { item.size });
        let Some(text) = line(item, self.links, self.ungrouped, self.raw_names) else { return };
        crate::logfile::line_bytes(&text[..text.len() - 1]);
        if !self.quiet {
            crate::progress::ui_write(false, &text);
        }
    }

    pub fn note(&self, text: &str) {
        crate::logfile::line(text);
        if !self.quiet {
            crate::progress::ui_write(false, format!("{text}\n").as_bytes());
        }
    }
}

/// A local listing, run in this process.
pub fn local(sources: &[OsString], opts: &Options, printer: &Printer) -> io::Result<i32> {
    let mut pending = Vec::new();
    let mut pending_bytes = 0;
    let code = walk(sources, opts, &mut |event| {
        match event {
            Event::Item(item) if opts.prune_empty => buffer_item(item, &mut pending, &mut pending_bytes)?,
            Event::Item(item) => printer.print(&item),
            Event::Note(text) => printer.note(&text),
        }
        Ok(())
    })?;
    print_pending(&pending, opts, printer);
    Ok(code)
}

fn buffer_item(item: Item, pending: &mut Vec<Item>, bytes: &mut usize) -> io::Result<()> {
    *bytes += std::mem::size_of::<Item>() + item.path.len() + item.target.len() + item.source.len();
    if *bytes > MAX_VERIFIED_LIST_BYTES {
        return protocol::bad("protocol error: verified listing exceeds its memory limit");
    }
    pending.push(item);
    Ok(())
}

fn print_pending(pending: &[Item], opts: &Options, printer: &Printer) {
    if !opts.prune_empty {
        pending.iter().for_each(|item| printer.print(item));
        return;
    }
    let mut directory: HashMap<&[u8], bool> = pending.iter().filter(|item| item.kind == T_DIR)
        .map(|item| (item.path.as_slice(), item.path == b"."
            || opts.filters.protected(&item.path, true, opts.delete_excluded, false)))
        .collect();
    for item in pending {
        let mut path = item.path.as_slice();
        if item.kind == T_DIR && !directory[path] {
            continue;
        }
        while let Some(slash) = path.iter().rposition(|&byte| byte == b'/') {
            path = &path[..slash];
            if let Some(keep) = directory.get_mut(path) {
                *keep = true;
            }
        }
    }
    for item in pending {
        if item.kind != T_DIR || directory[item.path.as_slice()] {
            printer.print(item);
        }
    }
}

/// Whether the peer expects each entry's source path: it judges names by its own filters.
fn carries_source(features: u64) -> bool {
    features & (feature::CVS_FILTERS | feature::RELATIVE | feature::FILES_FROM) != 0
}

/// The server's side: stream the listing, then LIST_END with the code and the count.
pub fn serve<W: Write + Send + 'static>(
    writer: W, sources: &[OsString], opts: &Options, features: u64, control: Arc<IoControl>,
) -> io::Result<i32> {
    let output = FrameOut::new(writer, None, control);
    output.route_diagnostics();
    let tx = output.tx();
    let mut count = 0u64;
    let wire = |text: &[u8]| crate::charset::to_wire_or_same(opts, text).into_owned();
    let code = walk(sources, opts, &mut |event| {
        match event {
            Event::Item(item) => {
                let mut e = Encoder::new();
                e.str(wire(&item.path))
                    .byte(item.kind)
                    .var(u64::from(item.mode))
                    .var(item.size as u64)
                    .svar(item.mtime)
                    .str(wire(&item.target));
                if carries_source(features) {
                    e.str(wire(&item.source));
                }
                tx.send_bounded(frame_type::LIST_ENTRY, e.bytes)?;
                count += 1;
            }
            Event::Note(text) => {
                let message = xs_wire::Message { kind: msg_kind::OUT, code: 0, text };
                tx.send_bounded(frame_type::MSG, message.encode())?;
            }
        }
        Ok(())
    })?;
    let mut e = Encoder::new();
    e.var(code as u64).var(count);
    tx.send_bounded(frame_type::LIST_END, e.bytes)?;
    output.finish()?;
    Ok(code)
}

/// `listing_path_valid`: `.`, or a relative path of plain names.
pub fn path_valid(path: &[u8]) -> bool {
    if path == b"." {
        return true;
    }
    if path.is_empty() || path.contains(&0) {
        return false;
    }
    path.split(|&b| b == b'/').all(|part| {
        !part.is_empty() && part.len() <= protocol::MAX_COMPONENT_BYTES && part != b"." && part != b".."
    })
}

fn decode(payload: &[u8], opts: &Options, features: u64) -> Option<Item> {
    let mut d = Decoder::new(payload);
    let path = protocol::path_field(&mut d, protocol::MAX_PATH_BYTES).ok()?;
    let kind = d.byte().ok()?;
    let mode = d.var().ok()?;
    let size = d.var().ok()?;
    let mtime = d.svar().ok()?;
    let target = protocol::path_field(&mut d, protocol::MAX_PATH_BYTES).ok()?;
    let source = if carries_source(features) { protocol::path_field(&mut d, protocol::MAX_PATH_BYTES).ok()? } else { &[] };
    let valid = d.is_empty()
        && path_valid(path)
        && mode <= 0o7777
        && (T_REG..=T_BLK).contains(&kind)
        && size <= i64::MAX as u64
        && !target.contains(&0)
        && !source.contains(&0)
        && (kind == T_LNK || target.is_empty());
    let own = |text: &[u8]| crate::charset::from_wire(opts, text.to_vec());
    valid.then(|| Item {
        path: own(path),
        kind,
        mode: mode as u32,
        size: size as i64,
        mtime,
        target: own(target),
        source: own(source),
    })
}

/// The client's side of a remote listing (`receive_listing`): print each entry with this
/// side's `--chmod`, and return the code LIST_END carries. When the names must be checked
/// against what this side asked for (`--files-from`) or would exclude itself (`-R`, `-C`),
/// nothing is printed until the whole listing has passed.
pub fn receive<R: Read>(input: &mut R, opts: &Options, features: u64, printer: &Printer) -> io::Result<i32> {
    let keepalive = features & feature::IO_CONTROL != 0;
    let verify = opts.relative || opts.files_from_set || opts.filters.has_cvs();
    let requests = opts.files_from_set.then(|| scan::FileRequests::new(opts));
    let mut pending: Vec<Item> = Vec::new();
    let mut pending_bytes = 0;
    let mut count = 0u64;
    loop {
        let Some(frame) = protocol::read_checked(input, keepalive, features)? else {
            return Ok(12);
        };
        match frame.kind {
            frame_type::MSG => {
                let message = xs_wire::Message::decode(&frame.payload).map_err(protocol::decode_err)?;
                match message.kind {
                    msg_kind::FATAL => {
                        if !message.text.is_empty() {
                            crate::progress::eprint(&format!("xs-rs: {}", message.text));
                        }
                        return Ok(message.code as i32);
                    }
                    msg_kind::OUT => printer.note(&message.text),
                    _ if !message.text.is_empty() => crate::progress::eprint(&format!("xs-rs: {}", message.text)),
                    _ => {}
                }
            }
            frame_type::LIST_END => {
                let mut d = Decoder::new(&frame.payload);
                let code = d.var().map_err(protocol::decode_err)?;
                let expected = d.var().map_err(protocol::decode_err)?;
                if !d.is_empty() || code > 255 || expected != count {
                    return protocol::bad("protocol error: malformed listing completion");
                }
                for item in pending.iter().filter(|_| verify) {
                    let directory = item.kind == T_DIR;
                    let reason = if requests.as_ref().is_some_and(|requests| !requests.permits(&item.path, directory)) {
                        "unrequested"
                    } else if item.path != b"." && opts.filters.excluded(&item.path, directory) {
                        "excluded"
                    } else {
                        continue;
                    };
                    let name = String::from_utf8_lossy(&item.path);
                    crate::progress::eprint(&format!("xs-rs: rejecting {reason} file-list name: {name}"));
                    return Ok(4);
                }
                print_pending(&pending, opts, printer);
                return Ok(code as i32);
            }
            frame_type::LIST_ENTRY => {
                let Some(mut item) = decode(&frame.payload, opts, features) else {
                    return protocol::bad("protocol error: malformed listing entry");
                };
                item.mode = crate::perms::apply(&opts.chmod_rules, item.mode, item.kind) & 0o7777;
                if verify || opts.prune_empty {
                    buffer_item(item, &mut pending, &mut pending_bytes)?;
                } else {
                    printer.print(&item);
                }
                count = count.checked_add(1).ok_or_else(|| protocol::io_err("listing count"))?;
            }
            other => return protocol::bad(format!("protocol error: unexpected listing frame {other}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(kind: u8, mode: u32) -> Item {
        Item { path: b"a b".to_vec(), kind, mode, size: 2_012_345, mtime: 1_600_000_000, target: b"t".to_vec(), source: Vec::new() }
    }

    #[test]
    fn lines_read_as_rsync_prints_them() {
        extern "C" {
            fn tzset();
        }
        std::env::set_var("TZ", "UTC");
        // SAFETY: a plain call; another test may have looked at the clock with the zone before.
        unsafe { tzset() };
        let text = |item: &Item, links, ungrouped| String::from_utf8(line(item, links, ungrouped, false).unwrap()).unwrap();
        assert_eq!(text(&sample(T_REG, 0o644), false, false), "-rw-r--r--      2,012,345 2020/09/13 12:26:40 a b\n");
        assert_eq!(text(&sample(T_DIR, 0o1750), false, true), "drwxr-x--T     2012345 2020/09/13 12:26:40 a b\n");
        assert_eq!(text(&sample(T_LNK, 0o777), true, false), "lrwxrwxrwx      2,012,345 2020/09/13 12:26:40 a b -> t\n");
        assert_eq!(text(&sample(T_LNK, 0o777), false, false), "lrwxrwxrwx      2,012,345 2020/09/13 12:26:40 a b\n");
        assert!(text(&sample(T_REG, 0o6755), false, false).starts_with("-rwsr-sr-x "));
        assert!(text(&sample(T_FIFO_TEST, 0o6644), false, false).starts_with("prwSr-Sr-- "));
    }

    const T_FIFO_TEST: u8 = protocol::T_FIFO;

    #[test]
    fn entries_round_trip_and_bad_ones_are_refused() {
        let mut item = sample(T_LNK, 0o777);
        item.source = b"/abs/a b".to_vec();
        for features in [0, feature::RELATIVE] {
            let mut e = Encoder::new();
            e.str(&item.path).byte(item.kind).var(u64::from(item.mode)).var(item.size as u64).svar(item.mtime).str(&item.target);
            if carries_source(features) {
                e.str(&item.source);
            }
            let mut expected = item.clone();
            if features == 0 {
                expected.source.clear();
            }
            assert_eq!(decode(&e.bytes, &Options::default(), features), Some(expected));
        }
        for path in [&b"../x"[..], b"/x", b"a//b", b"a/./b", b"", b"a/"] {
            assert!(!path_valid(path), "{path:?}");
        }
        assert!(path_valid(b".") && path_valid(b"a/b c"));
        let mut e = Encoder::new();
        e.str(b"f").byte(T_REG).var(0o644).var(1).svar(0).str(b"target");
        assert_eq!(decode(&e.bytes, &Options::default(), 0), None, "a target on a regular file");
    }
}
