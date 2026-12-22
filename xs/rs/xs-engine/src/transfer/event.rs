//! The receiver's output events and progress acknowledgments: the itemized codes and
//! messages `output.cpp` renders, and the snapshot `progress.cpp` sends every 100 ms.

use std::io::{self, Write};
use std::time::{Duration, Instant};

use xs_wire::output::file_type;
use xs_wire::{OutputEvent, ProgressAck};

use crate::output::Output;
use crate::protocol::{self, feature, frame_type, Attrs, EntryMeta, Options, T_BLK, T_CHR, T_DIR, T_LNK, T_REG};
use crate::rsync_options::Topic;

use super::file;
use super::outbox::FrameOut;

pub(super) fn report_event<W: Write + Send + 'static>(
    output: &mut FrameOut<W>,
    local: Option<&mut Output>,
    features: u64,
    opts: &Options,
    event: OutputEvent,
) -> io::Result<()> {
    if opts.am_server && features & feature::OUTPUT != 0 {
        output.send(frame_type::OUTPUT, &crate::charset::event_to_wire(opts, event.clone()).encode(features).payload)?;
    }
    // The client's own output, or a server's log file.
    if let Some(local) = local {
        local.push(event);
    }
    Ok(())
}

/// `Receiver::acknowledge`: at most one snapshot per 100 ms or per MiB, plus the final one.
pub(super) fn progress_ack<W: Write + Send + 'static>(
    output: &mut FrameOut<W>,
    features: u64,
    bytes: u64,
    files: u64,
    force: bool,
    last: &mut (u64, u64, Instant),
) -> io::Result<()> {
    if features & feature::PROGRESS_ACK == 0 {
        return Ok(());
    }
    let changed = bytes != last.0 || files != last.1;
    let now = Instant::now();
    if !force
        && (!changed || (now.duration_since(last.2) < Duration::from_millis(100) && bytes >= last.0 && bytes - last.0 < protocol::BLOCK_TARGET as u64))
    {
        return Ok(());
    }
    let frame = ProgressAck { bytes, files, ..ProgressAck::default() }.encode(features);
    output.send(frame.kind, &frame.payload)?;
    *last = (bytes, files, now);
    Ok(())
}

pub(super) fn taken_event(code: &[u8], path: &[u8], source: &[u8], kind: u8, size: i64, bytes: i64) -> OutputEvent {
    OutputEvent {
        code: code.to_vec(),
        path: path.to_vec(),
        source: source.to_vec(),
        target: Vec::new(),
        kind,
        size,
        bytes,
        time: 0,
        hardlink_target: false,
        mtime: None,
    }
}

/// [`taken_event`] for an entry that is not a transferred file, with its source's time.
pub(super) fn entry_event(code: &[u8], path: &[u8], entry: &EntryMeta) -> OutputEvent {
    OutputEvent { mtime: Some(entry.attrs.mtime), ..taken_event(code, path, &entry.output_source, entry.kind, entry.size, 0) }
}

/// The permission bits an existing `before` should end with, when this transfer manages
/// them: the source's with `-p`; with `-E` alone, a regular file's own bits following the
/// source's executability.
pub(super) fn wanted_perms(opts: &Options, kind: u8, before: &file::Stat, source_mode: u32) -> Option<u32> {
    if kind == T_LNK && !crate::ffi::LINK_MODES {
        // A symlink has none to change here.
        None
    } else if opts.perms {
        Some(source_mode & 0o7777)
    } else if opts.executability && kind == T_REG && before.is_file() {
        Some(crate::perms::execution_mode(source_mode, before.mode()) & 0o7777)
    } else {
        None
    }
}

fn perms_differ(opts: &Options, kind: u8, before: &file::Stat, source_mode: u32) -> bool {
    wanted_perms(opts, kind, before, source_mode).is_some_and(|mode| (mode ^ before.mode()) & item_perm_bits(opts, before) != 0)
}

/// The mode bits a `p` reports. A replaced POSIX access ACL carries the basic ones, and
/// rsync itemizes that as `a`; `p` is left for the special bits (`permission_item_diff`).
fn item_perm_bits(opts: &Options, before: &file::Stat) -> u32 {
    if opts.acls && !opts.dry_run && before.differs().access_acl {
        0o7000
    } else {
        0o7777
    }
}

/// The `a` and `x` columns; true when either is set.
fn metadata_columns(code: &mut [u8; 11], before: &file::Stat) -> bool {
    let differs = before.differs();
    if differs.acl {
        code[9] = b'a';
    }
    if differs.xattr {
        code[10] = b'x';
    }
    differs.acl || differs.xattr
}

/// `-U`: the access time of anything but a directory or symlink (`preserve_atime`).
pub(super) fn atime_differs(opts: &Options, kind: u8, before: &file::Stat, attrs: &Attrs) -> bool {
    opts.atimes > 0 && kind != T_DIR && kind != T_LNK && before.atime() != attrs.atime
}

/// `-N`: the creation time.
pub(super) fn crtime_differs(opts: &Options, kind: u8, before: &file::Stat, attrs: &Attrs) -> bool {
    opts.preserve_crtime(kind) && !crate::attributes::same_crtime(before.crtime(), attrs.crtime, opts)
}

/// The access and creation time column: `u`, `n`, or `b` for both.
fn time_column(opts: &Options, kind: u8, before: &file::Stat, attrs: &Attrs) -> u8 {
    // As rsync, which tells of a link's even when -J has it left alone.
    let made = crtime_differs(opts, kind, before, attrs)
        || kind == T_LNK && opts.crtimes && !crate::attributes::same_crtime(before.crtime(), attrs.crtime, opts);
    match (atime_differs(opts, kind, before, attrs), made) {
        (true, true) => b'b',
        (true, false) => b'u',
        (false, true) => b'n',
        (false, false) => b'.',
    }
}

/// Whether two times are one to this transfer: to the second, within `--modify-window`, or
/// with a negative one to the nanosecond.
pub(super) fn same_mtime(opts: &Options, before: (i64, i64), attrs: &Attrs) -> bool {
    match opts.modify_window {
        0 => before.0 == attrs.mtime,
        window if window < 0 => before == (attrs.mtime, attrs.mtime_ns as i64),
        window => before.0.abs_diff(attrs.mtime) <= window as u64,
    }
}

pub(super) fn time_kept(opts: &Options, before: &file::Stat, attrs: &Attrs) -> bool {
    same_mtime(opts, (before.mtime(), before.mtime_nsec()), attrs)
}

/// The event for a directory, if the output asks for one.
pub(super) fn directory_event(
    opts: &Options,
    path: &[u8],
    source: &[u8],
    attrs: &Attrs,
    before: Option<&file::Stat>,
    created: bool,
) -> Option<OutputEvent> {
    let mut code = *b".d.........";
    let mut changed = created;
    if created {
        code = *b"cd+++++++++";
    } else if let Some(before) = before {
        if opts.preserve_mtime(T_DIR) && !time_kept(opts, before, attrs) {
            code[4] = b't';
            changed = true;
        }
        if opts.perms && before.mode() & 0o7777 != attrs.mode & 0o7777 {
            code[5] = b'p';
            changed = true;
        }
        if opts.owner && opts.acts_as_root() && before.uid() != attrs.uid {
            code[6] = b'o';
            changed = true;
        }
        if opts.group && before.gid() != attrs.gid && opts.may_set_gid(attrs.gid) {
            code[7] = b'g';
            changed = true;
        }
        code[8] = time_column(opts, T_DIR, before, attrs);
        changed |= code[8] != b'.';
        changed |= metadata_columns(&mut code, before);
    }
    if !changed && !opts.output_unchanged {
        return None;
    }
    if !changed {
        code[2..].fill(b' ');
    }
    Some(OutputEvent { mtime: Some(attrs.mtime), ..taken_event(&code, path, source, file_type::DIR, attrs.size, 0) })
}

pub(super) fn transferred_code(opts: &Options, before: Option<&file::Stat>, entry: &EntryMeta) -> Vec<u8> {
    let mut code = if opts.pushing { *b"<f+++++++++" } else { *b">f+++++++++" };
    // A device written into (--write-devices) is updated as a file would be.
    // One it may not read gives no blocks, and rsync has it as new.
    let whole = opts.whole_file || (opts.am_server && !opts.pushing);
    let updated = |before: &&file::Stat| {
        before.is_file() && (whole || before.readable()) || (opts.write_devices && matches!(before.kind(), T_CHR | T_BLK))
    };
    if let Some(before) = before.filter(updated) {
        code[2..].fill(b'.');
        // -c compared the contents of every file it sends over an existing one.
        if opts.checksum {
            code[2] = b'c';
        }
        if before.len() as i64 != entry.size {
            code[3] = b's';
        }
        if !opts.times {
            code[4] = b'T';
        } else if !time_kept(opts, before, &entry.attrs) {
            code[4] = b't';
        }
        // A rewritten file reports its mode as `p` whatever its ACL does (only a metadata
        // update moves that to `a`).
        if wanted_perms(opts, T_REG, before, entry.attrs.mode).is_some_and(|mode| mode != before.mode() & 0o7777) {
            code[5] = b'p';
        }
        // As rsync: only root can give a file its owner, so only root reports `o`.
        if opts.owner && opts.acts_as_root() && before.uid() != entry.attrs.uid {
            code[6] = b'o';
        }
        if opts.group && before.gid() != entry.attrs.gid && opts.may_set_gid(entry.attrs.gid) {
            code[7] = b'g';
        }
        code[8] = time_column(opts, T_REG, before, &entry.attrs);
        metadata_columns(&mut code, before);
    }
    code.to_vec()
}

/// A symlink made or replaced: `cL+++++++++`, or over an older symlink `cLc` and what
/// else differs (the `link_code` of fs.cpp).
pub(super) fn link_code(opts: &Options, before: Option<&file::Stat>, entry: &EntryMeta) -> Vec<u8> {
    let Some(before) = before.filter(|before| before.is_symlink()) else {
        return b"cL+++++++++".to_vec();
    };
    let mut code = *b"cLc........";
    if !opts.times {
        code[4] = b'T';
    } else if !opts.preserve_mtime(T_LNK) {
        // -J: rsync has it as changed.
        code[4] = b't';
    } else if !time_kept(opts, before, &entry.attrs) {
        code[4] = b't';
    }
    if opts.group && before.gid() != entry.attrs.gid && opts.may_set_gid(entry.attrs.gid) {
        code[7] = b'g';
    }
    if perms_differ(opts, T_LNK, before, entry.attrs.mode) {
        code[5] = b'p';
    }
    code[8] = time_column(opts, T_LNK, before, &entry.attrs);
    if before.differs().xattr {
        code[10] = b'x';
    }
    code.to_vec()
}

/// What an entry with its contents in place has to say of its attributes.
pub(super) enum Kept {
    /// An item, with its code.
    Item(Vec<u8>),
    /// Nothing differs, and no item says so.
    Same,
    /// Something differs that no item shows (`-v` alone names no file for its attributes).
    Changed,
}

pub(super) fn metadata_code(opts: &Options, kind: u8, before: &file::Stat, entry: &EntryMeta) -> Kept {
    let letter = kind_letter(kind);
    let mut code = *b".f.........";
    code[1] = letter;
    let mut changed = false;
    if opts.preserve_mtime(kind) && !time_kept(opts, before, &entry.attrs) {
        code[4] = b't';
        changed = true;
    }
    if perms_differ(opts, kind, before, entry.attrs.mode) {
        code[5] = b'p';
        changed = true;
    }
    if opts.owner && opts.acts_as_root() && before.uid() != entry.attrs.uid {
        code[6] = b'o';
        changed = true;
    }
    if opts.group && before.gid() != entry.attrs.gid && opts.may_set_gid(entry.attrs.gid) {
        code[7] = b'g';
        changed = true;
    }
    code[8] = time_column(opts, kind, before, &entry.attrs);
    changed |= code[8] != b'.';
    changed |= metadata_columns(&mut code, before);
    if changed {
        if opts.output_attrs || opts.info.shows(Topic::Name, 2) {
            Kept::Item(code.to_vec())
        } else {
            Kept::Changed
        }
    } else if opts.output_unchanged {
        code[2..].fill(b' ');
        Kept::Item(code.to_vec())
    } else {
        Kept::Same
    }
}

/// The type column of an item.
pub(super) fn kind_letter(kind: u8) -> u8 {
    match kind {
        T_REG => b'f',
        T_LNK => b'L',
        T_DIR => b'd',
        T_CHR | T_BLK => b'D',
        _ => b'S',
    }
}
