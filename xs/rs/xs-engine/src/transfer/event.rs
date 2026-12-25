//! The receiver's output events and progress acknowledgments: the itemized codes and
//! messages `output.cpp` renders, and the snapshot `progress.cpp` sends every 100 ms.

use std::io::{self, Write};
use std::time::{Duration, Instant};

use xs_wire::output::file_type;
use xs_wire::{OutputEvent, ProgressAck};

use crate::output::Output;
use crate::protocol::{self, feature, frame_type, Attrs, EntryMeta, Options, T_BLK, T_CHR, T_DIR, T_LNK, T_REG};

use super::file;
use super::outbox::FrameOut;
use super::receiver::dir::{same_mtime, same_secs};

pub(super) fn report_event<W: Write + Send + 'static>(
    output: &mut FrameOut<W>,
    local: Option<&mut Output>,
    features: u64,
    opts: &Options,
    event: OutputEvent,
) -> io::Result<()> {
    if opts.am_server {
        if features & feature::OUTPUT != 0 {
            output.send(frame_type::OUTPUT, &crate::charset::event_to_wire(opts, event).encode(features).payload)?;
        }
    } else if let Some(local) = local {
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
        && (!changed
            || (now.duration_since(last.2) < Duration::from_millis(100)
                && bytes >= last.0
                && bytes - last.0 < protocol::BLOCK_TARGET as u64))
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
        digest: None,
    }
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
    opts.preserve_crtime(kind) && !same_secs(opts, before.crtime(), attrs.crtime)
}

/// The access and creation time column: `u`, `n`, or `b` for both.
fn time_column(opts: &Options, kind: u8, before: &file::Stat, attrs: &Attrs) -> u8 {
    // As rsync, which tells of a link's even when -J has it left alone.
    let made = crtime_differs(opts, kind, before, attrs)
        || kind == T_LNK && opts.crtimes && !same_secs(opts, before.crtime(), attrs.crtime);
    match (atime_differs(opts, kind, before, attrs), made) {
        (true, true) => b'b',
        (true, false) => b'u',
        (false, true) => b'n',
        (false, false) => b'.',
    }
}

/// `--fileflags`: whether the flags differ. A symlink's are left alone.
pub(super) fn flags_differ(opts: &Options, kind: u8, before: &file::Stat, attrs: &Attrs) -> bool {
    opts.fileflags && kind != T_LNK && before.flags() != attrs.flags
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
    let flags = !created && before.is_some_and(|before| flags_differ(opts, T_DIR, before, attrs));
    if created {
        code = *b"cd+++++++++";
    } else if let Some(before) = before {
        if opts.preserve_mtime(T_DIR) && !same_mtime(opts, before, attrs) {
            code[4] = b't';
            changed = true;
        }
        if opts.perms && before.mode() & 0o7777 != attrs.mode & 0o7777 {
            code[5] = b'p';
            changed = true;
        }
        if opts.sets_owner() && before.uid() != attrs.uid {
            code[6] = b'o';
            changed = true;
        }
        if opts.sets_group() && before.gid() != attrs.gid {
            code[7] = b'g';
            changed = true;
        }
        code[8] = time_column(opts, T_DIR, before, attrs);
        changed |= code[8] != b'.';
        changed |= metadata_columns(&mut code, before);
        changed |= flags;
    }
    if !changed && !opts.output_unchanged {
        return None;
    }
    if !changed {
        code[2..].fill(b' ');
    } else if !created && !opts.output_attrs {
        return None;
    }
    let mut code = code.to_vec();
    if flags {
        code.push(b'f');
    }
    Some(taken_event(&code, path, source, file_type::DIR, attrs.size, 0))
}

pub(super) fn transferred_code(opts: &Options, before: Option<&file::Stat>, entry: &EntryMeta) -> Vec<u8> {
    let mut code = if opts.pushing { *b"<f+++++++++" } else { *b">f+++++++++" };
    // A device written into (--write-devices) is updated as a file would be.
    let updated = |before: &&file::Stat| before.is_file() || (opts.write_devices && matches!(before.kind(), T_CHR | T_BLK));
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
        } else if !same_mtime(opts, before, &entry.attrs) {
            code[4] = b't';
        }
        // A rewritten file reports its mode as `p` whatever its ACL does (only a metadata
        // update moves that to `a`).
        if wanted_perms(opts, T_REG, before, entry.attrs.mode).is_some_and(|mode| mode != before.mode() & 0o7777) {
            code[5] = b'p';
        }
        // As rsync: only root can give a file its owner, so only root reports `o`.
        if opts.gives_owner(T_REG) && before.uid() != entry.attrs.uid {
            code[6] = b'o';
        }
        if opts.sets_group() && before.gid() != entry.attrs.gid {
            code[7] = b'g';
        }
        code[8] = time_column(opts, T_REG, before, &entry.attrs);
        metadata_columns(&mut code, before);
        if flags_differ(opts, T_REG, before, &entry.attrs) {
            return [&code[..], b"f"].concat();
        }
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
    if !opts.preserve_mtime(T_LNK) {
        code[4] = b'T';
    } else if !same_mtime(opts, before, &entry.attrs) {
        code[4] = b't';
    }
    if opts.sets_group() && before.gid() != entry.attrs.gid {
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

/// The columns for what differs besides the contents, and whether anything does.
fn metadata_changes(opts: &Options, kind: u8, before: &file::Stat, entry: &EntryMeta) -> (Vec<u8>, bool) {
    let letter = match kind {
        T_REG => b'f',
        T_LNK => b'L',
        T_DIR => b'd',
        T_CHR | T_BLK => b'D',
        _ => b'S',
    };
    let mut code = *b".f.........";
    code[1] = letter;
    let mut changed = false;
    if opts.preserve_mtime(kind) && !same_mtime(opts, before, &entry.attrs) {
        code[4] = b't';
        changed = true;
    }
    if perms_differ(opts, kind, before, entry.attrs.mode) {
        code[5] = b'p';
        changed = true;
    }
    if opts.gives_owner(kind) && before.uid() != entry.attrs.uid {
        code[6] = b'o';
        changed = true;
    }
    if opts.sets_group() && before.gid() != entry.attrs.gid {
        code[7] = b'g';
        changed = true;
    }
    code[8] = time_column(opts, kind, before, &entry.attrs);
    changed |= code[8] != b'.';
    changed |= metadata_columns(&mut code, before);
    let mut code = code.to_vec();
    if flags_differ(opts, kind, before, &entry.attrs) {
        code.push(b'f');
        changed = true;
    }
    (code, changed)
}

/// Whether this transfer would change something of an entry whose contents stay.
pub(super) fn metadata_differs(opts: &Options, kind: u8, before: &file::Stat, entry: &EntryMeta) -> bool {
    metadata_changes(opts, kind, before, entry).1
}

pub(super) fn metadata_code(opts: &Options, kind: u8, before: &file::Stat, entry: &EntryMeta) -> Option<Vec<u8>> {
    let (mut code, changed) = metadata_changes(opts, kind, before, entry);
    if changed && opts.output_attrs {
        Some(code)
    } else if !changed && opts.output_unchanged {
        code[2..].fill(b' ');
        Some(code)
    } else {
        None
    }
}
