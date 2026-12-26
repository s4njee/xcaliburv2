//! The configuration frames that follow HELLO: reading and applying the
//! negotiated IO, compression, ownership and output settings.

use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;

use xs_wire::config::{decode_files_end, files_data, files_end, Config};
use xs_wire::consts::extended;
use xs_wire::io_control::{IoControl, Schedule};
use xs_wire::Frame;

use crate::protocol::{self, feature, frame_type, Options};

/// One configuration frame, with the header bound checked before its body is read: a
/// hostile peer cannot make us wait for a megabyte it never sends. Legal keep-alives are
/// swallowed here, exactly as `Conn::read_frame` does.
fn read_config_frame<R: Read>(reader: &mut R, allow_keepalive: bool) -> io::Result<Option<Frame>> {
    loop {
        let mut header = [0u8; xs_wire::HEADER_LEN];
        let mut filled = 0;
        while filled < header.len() {
            match reader.read(&mut header[filled..]) {
                Ok(0) if filled == 0 => return Ok(None),
                Ok(0) => return protocol::bad("connection closed inside a configuration frame"),
                Ok(n) => filled += n,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        let len = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
        let kind = header[4];
        if kind == frame_type::IO_CONFIG && len > 20 {
            return protocol::bad("protocol error: malformed I/O configuration (oversized)");
        }
        if kind == frame_type::KEEPALIVE && len != 0 {
            return protocol::bad("protocol error: invalid or unnegotiated keep-alive");
        }
        if kind == frame_type::COMPRESS_CONFIG && len > 65536 + 16 {
            return protocol::bad("protocol error: oversized or unnegotiated compression configuration");
        }
        if kind == frame_type::CHOWN_CONFIG && len > 1024 * 1024 {
            return protocol::bad("protocol error: oversized ownership configuration");
        }
        if kind == frame_type::XATTR_CONFIG && len != 1 {
            return protocol::bad("protocol error: malformed or unnegotiated xattr configuration");
        }
        if kind == frame_type::ACL_CONFIG && len != 1 {
            return protocol::bad("protocol error: malformed or unnegotiated ACL configuration");
        }
        if kind == frame_type::LINKDEST_CONFIG && len > 1024 * 1024 {
            return protocol::bad("protocol error: oversized link-dest configuration");
        }
        if kind == frame_type::SPARSE_CONFIG && len != 1 {
            return protocol::bad("protocol error: malformed or unnegotiated sparse configuration");
        }
        if len > protocol::frame_limit(kind, 0).min(protocol::frame_limit(frame_type::HELLO, 0)) {
            return protocol::bad("protocol error: oversized frame");
        }
        let mut payload = Vec::new();
        payload.try_reserve_exact(len as usize).map_err(|error| io::Error::new(io::ErrorKind::OutOfMemory, error))?;
        payload.resize(len as usize, 0);
        reader.read_exact(&mut payload).map_err(|error| match error.kind() {
            io::ErrorKind::UnexpectedEof => io::Error::new(io::ErrorKind::InvalidData, "connection closed inside a frame"),
            _ => error,
        })?;
        let frame = Frame::new(kind, payload);
        if frame.kind == frame_type::KEEPALIVE {
            if !allow_keepalive || !frame.payload.is_empty() {
                return protocol::bad("protocol error: invalid or unnegotiated keep-alive");
            }
            continue;
        }
        return Ok(Some(frame));
    }
}

type ConfigResult<T> = Result<T, (i32, String)>;

fn config_frame<R: Read>(reader: &mut R, allow_keepalive: bool) -> ConfigResult<Frame> {
    match read_config_frame(reader, allow_keepalive) {
        Ok(Some(frame)) => Ok(frame),
        Ok(None) => Err((12, "connection closed inside a configuration frame".into())),
        Err(error) => Err((2, error.to_string())),
    }
}

/// Read the optional seed confirmation and the negotiated configuration frames in wire order.
pub(crate) fn read_configuration<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    options: &mut Options,
    features: u64,
    role: u8,
    control: &IoControl,
) -> ConfigResult<()> {
    if features & feature::DELTA_SEED != 0 {
        let frame = config_frame(reader, false)?;
        let Config::DeltaSeed(seed) =
            Config::decode(frame.kind, &frame.payload, features).map_err(|error| (2, format!("protocol error: {error}")))?
        else {
            return Err((2, "protocol error: expected delta checksum seed".into()));
        };
        options.delta_seed = seed.get();
    }
    let mut schedule = None;
    if features & feature::EXTENDED != 0 {
        let frame = config_frame(reader, false)?;
        let Ok(Config::Extended { word, memory, age, block, maps, run, charset, rates }) =
            Config::decode(frame.kind, &frame.payload, features)
        else {
            return Err((2, "protocol error: expected extended features".into()));
        };
        options.extended = word & crate::EXTENDED_SUPPORTED;
        options.foreign_acls = (word ^ crate::EXTENDED_SUPPORTED) & extended::MAC_ACLS != 0;
        options.memory = memory.unwrap_or(0);
        options.age = age;
        options.fuzzy = options.extended & extended::FUZZY != 0;
        options.detect_renames = options.extended & extended::RENAMES != 0;
        options.immutable = options.extended & extended::IMMUTABLE != 0;
        options.fake_super |= options.extended & extended::FAKE_SUPER != 0;
        if options.extended & extended::SUPER != 0 {
            options.super_user = Some(true);
        } else if options.extended & extended::NO_SUPER != 0 {
            options.super_user = Some(false);
        }
        if let Some((users, groups)) = maps {
            (options.ownership.user_map, options.ownership.group_map) = (users, groups);
        }
        options.missing_args = match options.extended & (extended::IGNORE_MISSING | extended::DELETE_MISSING) {
            0 => 0,
            extended::IGNORE_MISSING => 1,
            _ => 2,
        };
        options.iconv = charset;
        options.nice = options.extended & extended::BACKGROUND != 0;
        if let Some((second, text)) = rates {
            let rates = std::str::from_utf8(&text).ok().and_then(|text| Schedule::parse(text).ok());
            let rates = rates.ok_or((2, "protocol error: malformed bandwidth schedule".to_string()))?;
            options.rates = Some(rates.clone());
            schedule = Some((rates, second as u32));
        }
        options.no_implied_dirs = options.extended & extended::NO_IMPLIED_DIRS != 0;
        options.block_size = block.map_or(0, |block| u32::try_from(block).unwrap_or(u32::MAX));
        if let Some(run) = run {
            let run = std::str::from_utf8(&run).ok().and_then(crate::trash::run::Request::parse);
            let run = run.ok_or((2, "protocol error: malformed run".to_string()))?;
            options.verify = (options.extended & extended::VERIFY != 0).then(|| run.clone());
            options.trash_request = (options.extended & extended::TRASH != 0).then_some(run);
        }
    }
    if features & feature::IO_CONTROL != 0 {
        let frame = config_frame(reader, false)?;
        if frame.kind != frame_type::IO_CONFIG {
            return Err((2, "protocol error: malformed I/O configuration".into()));
        }
        let config =
            Config::decode(frame.kind, &frame.payload, features).map_err(|error| (2, format!("protocol error: {error}")))?;
        let Config::Io { bwlimit, timeout } = config else {
            return Err((2, "protocol error: malformed I/O configuration".into()));
        };
        options.bwlimit = bwlimit;
        options.timeout = timeout as u32;
        control.configure(bwlimit, timeout as u32, true);
    }
    if let Some((rates, second)) = schedule {
        control.follow(rates, second);
    }
    if features & feature::COMPRESS_POLICY != 0 {
        let frame = config_frame(reader, control.keepalive_enabled())?;
        if frame.kind != frame_type::COMPRESS_CONFIG {
            return Err((2, "protocol error: malformed compression configuration".into()));
        }
        let config =
            Config::decode(frame.kind, &frame.payload, features).map_err(|error| (2, format!("protocol error: {error}")))?;
        match config {
            Config::Compress { explicit_level, skip_compress } => {
                if !options.compress {
                    return Err((2, "protocol error: malformed compression configuration".into()));
                }
                options.compress_level_explicit = explicit_level;
                options.skip_compress = skip_compress;
                options.skip_compress_set = true;
            }
            _ => return Err((2, "protocol error: malformed compression configuration".into())),
        }
    }
    if features & feature::XATTRS != 0 {
        let frame = config_frame(reader, control.keepalive_enabled())?;
        if frame.kind != frame_type::XATTR_CONFIG {
            return Err((2, "protocol error: malformed xattr configuration".into()));
        }
        let config =
            Config::decode(frame.kind, &frame.payload, features).map_err(|error| (2, format!("protocol error: {error}")))?;
        let Config::Xattr(mode) = config else {
            return Err((2, "protocol error: malformed xattr configuration".into()));
        };
        options.xattrs = mode;
    }
    if features & xs_wire::config::NATIVE_ACL != 0 {
        let frame = config_frame(reader, control.keepalive_enabled())?;
        if frame.kind != frame_type::ACL_CONFIG {
            return Err((2, "protocol error: malformed ACL configuration".into()));
        }
        let config =
            Config::decode(frame.kind, &frame.payload, features).map_err(|error| (2, format!("protocol error: {error}")))?;
        if config != Config::Acl {
            return Err((2, "protocol error: malformed ACL configuration".into()));
        }
        options.acls = true;
    }
    if features & feature::CHOWN != 0 {
        let frame = config_frame(reader, control.keepalive_enabled())?;
        if frame.kind != frame_type::CHOWN_CONFIG {
            return Err((2, "protocol error: malformed ownership configuration".into()));
        }
        let config =
            Config::decode(frame.kind, &frame.payload, features).map_err(|error| (2, format!("protocol error: {error}")))?;
        let Config::Chown { user, group } = config else {
            return Err((2, "protocol error: malformed ownership configuration".into()));
        };
        // A pushing client names its overrides; a pulling client's fields are empty.
        let wrong_side = if role == b'R' { user.is_empty() && group.is_empty() } else { !user.is_empty() || !group.is_empty() };
        if wrong_side {
            return Err((2, "protocol error: malformed ownership configuration".into()));
        }
        if (!user.is_empty() && options.ownership.user_set) || (!group.is_empty() && options.ownership.group_set) {
            return Err((1, "You can only specify a user/group-affecting --chown once".into()));
        }
        if !user.is_empty() {
            options.ownership.user = user;
            options.ownership.user_set = true;
        }
        if !group.is_empty() {
            options.ownership.group = group;
            options.ownership.group_set = true;
        }
    }
    if features & feature::SPARSE != 0 {
        let frame = config_frame(reader, control.keepalive_enabled())?;
        let config =
            Config::decode(frame.kind, &frame.payload, features).map_err(|error| (2, format!("protocol error: {error}")))?;
        if frame.kind != frame_type::SPARSE_CONFIG || config != Config::Sparse {
            return Err((2, "protocol error: malformed sparse configuration".into()));
        }
        // Only a receiving server writes; a sender has nothing to lay out.
        options.sparse = role == b'R';
    }
    if features & feature::LINK_DEST != 0 {
        let frame = config_frame(reader, control.keepalive_enabled())?;
        let config =
            Config::decode(frame.kind, &frame.payload, features).map_err(|error| (2, format!("protocol error: {error}")))?;
        let (frame_type::LINKDEST_CONFIG, Config::LinkDest { dirs }) = (frame.kind, config) else {
            return Err((2, "protocol error: malformed link-dest configuration".into()));
        };
        // A pulling C++ client sends none: its own receiver looks.
        if role == b'R' && !dirs.is_empty() {
            options.alt_dirs = dirs.into_iter().map(|dir| PathBuf::from(OsString::from_vec(dir))).collect();
            if options.alt_dest == 0 {
                options.alt_dest = 1;
            }
        }
    }
    if features & feature::RELATIVE != 0 {
        let frame = config_frame(reader, control.keepalive_enabled())?;
        if frame.kind != frame_type::RELATIVE_CONFIG {
            return Err((2, "protocol error: malformed relative configuration".into()));
        }
        let config =
            Config::decode(frame.kind, &frame.payload, features).map_err(|error| (2, format!("protocol error: {error}")))?;
        if config != Config::Relative {
            return Err((2, "protocol error: malformed relative configuration".into()));
        }
        options.relative = true;
    }
    if features & feature::FILES_FROM != 0 {
        let frame = config_frame(reader, control.keepalive_enabled())?;
        if frame.kind != frame_type::FILES_CONFIG {
            return Err((2, "protocol error: malformed files-from configuration".into()));
        }
        let config =
            Config::decode(frame.kind, &frame.payload, features).map_err(|error| (2, format!("protocol error: {error}")))?;
        let Config::Files { mode, from0, path } = config else {
            return Err((2, "protocol error: malformed files-from configuration".into()));
        };
        options.files_from_set = true;
        if role == b'S' {
            options.dir_requested = true;
        }
        if mode == 1 && role == b'S' {
            options.from0 = true;
        }
        if mode == 2 {
            options.from0 |= from0;
        }
        let record_from0 = if mode == 2 { options.from0 } else { from0 };
        let ack = Frame::new(frame_type::FILES_CONFIG, vec![u8::from(record_from0)]);
        xs_wire::write_frame(writer, ack.kind, &ack.payload).map_err(|error| (2, format!("protocol error: {error}")))?;
        writer.flush().map_err(|error| (2, format!("protocol error: {error}")))?;
        if mode == 1 {
            options.file_names = receive_files(reader, record_from0, role == b'S')?;
        } else {
            let path = if path.is_empty() {
                if role == b'S' {
                    b".".to_vec()
                } else {
                    Vec::new()
                }
            } else {
                path
            };
            send_files(
                writer,
                &PathBuf::from(OsString::from_vec(path)),
                record_from0,
                if role == b'S' { Some(&mut options.file_names) } else { None },
            )?;
        }
    }
    if features & feature::FILTERS != 0 {
        let frame = config_frame(reader, control.keepalive_enabled())?;
        if frame.kind != frame_type::FILTER_CONFIG {
            return Err((2, "protocol error: malformed filter configuration".into()));
        }
        let config =
            Config::decode(frame.kind, &frame.payload, features).map_err(|error| (2, format!("protocol error: {error}")))?;
        let Config::Filter { cvs, rules } = config else {
            return Err((2, "protocol error: malformed filter configuration".into()));
        };
        if !options.filters.empty() {
            return Err((2, "protocol error: malformed filter configuration".into()));
        }
        for rule in &rules {
            options.filters.add_filter(rule).map_err(|error| (2, format!("protocol error: bad configured filter: {error}")))?;
        }
        // The client's -C (`add_cvs_option`): a C++ client leaves its rules out of the list.
        if cvs == Some(true) && role == b'S' {
            if !options.filters.has_cvs_merge() {
                let _ = options.filters.add_filter(b":C");
            }
            if !options.filters.has_cvs() {
                let _ = options.filters.add_filter(b"-C");
            }
        }
    }
    if features & feature::DELETE_AFTER != 0 {
        let frame = config_frame(reader, control.keepalive_enabled())?;
        let config = Config::decode(frame.kind, &frame.payload, features).ok();
        if frame.kind != frame_type::DELETE_CONFIG || config != Some(Config::Delete) || !options.del {
            return Err((2, "protocol error: malformed delete-after configuration".into()));
        }
        options.delete_after = true;
    }
    if features & feature::PRUNE_EMPTY != 0 {
        let frame = config_frame(reader, control.keepalive_enabled())?;
        let config = Config::decode(frame.kind, &frame.payload, features).ok();
        if frame.kind != frame_type::PRUNE_CONFIG || config != Some(Config::Prune) {
            return Err((2, "protocol error: malformed prune-empty configuration".into()));
        }
        options.prune_empty = true;
    }
    if features & feature::DIR_OUTPUT != 0 {
        let frame = config_frame(reader, control.keepalive_enabled())?;
        if frame.kind != frame_type::OUTPUT_CONFIG {
            return Err((2, "protocol error: malformed output configuration".into()));
        }
        let config =
            Config::decode(frame.kind, &frame.payload, features).map_err(|error| (2, format!("protocol error: {error}")))?;
        let Config::Output { attrs, unchanged, mkpath, delete_before } = config else {
            return Err((2, "protocol error: malformed output configuration".into()));
        };
        options.output_attrs = attrs;
        options.output_unchanged = unchanged;
        options.mkpath = mkpath;
        options.delete_before = delete_before;
    }
    if features & feature::DELETE_GUARD != 0 {
        let frame = config_frame(reader, control.keepalive_enabled())?;
        let config = Config::decode(frame.kind, &frame.payload, features).ok();
        let wanted = frame.kind == frame_type::DELETE_GUARD_CONFIG && options.del;
        let Some(Config::DeleteGuard { share, unrelated }) = config.filter(|_| wanted) else {
            return Err((2, "protocol error: malformed deletion guard".into()));
        };
        options.max_delete_share = share;
        options.refuse_unrelated = unrelated;
    }
    Ok(())
}

pub(crate) fn parse_names(content: &[u8], from0: bool, names: &mut Vec<Vec<u8>>, record: &mut Vec<u8>) {
    feed_names(content, from0, names, record, true);
}

fn feed_names(chunk: &[u8], from0: bool, names: &mut Vec<Vec<u8>>, record: &mut Vec<u8>, final_chunk: bool) {
    fn flush(record: &mut Vec<u8>, names: &mut Vec<Vec<u8>>) {
        let line = &record[..record.iter().position(|&b| b == 0).unwrap_or(record.len())];
        if !line.is_empty() && !matches!(line[0], b'#' | b';') {
            names.push(line.to_vec());
        }
        record.clear();
    }
    for &byte in chunk {
        if (from0 && byte == 0) || (!from0 && (byte == b'\r' || byte == b'\n')) {
            flush(record, names);
        } else if !from0 && byte == 0 {
        } else if record.len() < 1024 * 1024 {
            record.push(byte);
        }
    }
    if final_chunk {
        flush(record, names);
    }
}

pub(crate) fn receive_files<R: Read>(reader: &mut R, from0: bool, names: bool) -> ConfigResult<Vec<Vec<u8>>> {
    let mut out = Vec::new();
    let mut record = Vec::new();
    let mut bytes = 0u64;
    loop {
        let frame = config_frame(reader, true)?;
        match frame.kind {
            frame_type::FILES_DATA => {
                if frame.payload.is_empty() || frame.payload.len() > 65536 {
                    return Err((2, "protocol error: malformed files-from data frame".into()));
                }
                bytes += frame.payload.len() as u64;
                if names {
                    feed_names(&frame.payload, from0, &mut out, &mut record, false);
                }
            }
            frame_type::FILES_END => {
                let expected = decode_files_end(&frame.payload).map_err(|error| (2, format!("protocol error: {error}")))?;
                if expected != bytes {
                    return Err((2, "protocol error: incomplete files-from stream".into()));
                }
                if names {
                    feed_names(&[], from0, &mut out, &mut record, true);
                }
                return Ok(out);
            }
            frame_type::MSG => {}
            _ => return Err((2, "protocol error: unexpected files-from frame".into())),
        }
    }
}

fn send_files<W: Write>(writer: &mut W, path: &PathBuf, from0: bool, names: Option<&mut Vec<Vec<u8>>>) -> ConfigResult<()> {
    let content = if path.as_os_str().is_empty() {
        Vec::new()
    } else {
        std::fs::read(path).map_err(|error| (12, format!("failed to open files-from file {}: {error}", path.display())))?
    };
    if let Some(names) = names {
        let mut record = Vec::new();
        feed_names(&content, from0, names, &mut record, true);
    }
    let mut written = 0;
    while written < content.len() {
        let end = (written + 65536).min(content.len());
        let frame = files_data(&content[written..end]).map_err(|error| (2, format!("protocol error: {error}")))?;
        xs_wire::write_frame(writer, frame.kind, &frame.payload).map_err(|error| (2, format!("protocol error: {error}")))?;
        written = end;
    }
    let end = files_end(content.len() as u64);
    xs_wire::write_frame(writer, end.kind, &end.payload).map_err(|error| (2, format!("protocol error: {error}")))?;
    writer.flush().map_err(|error| (2, format!("protocol error: {error}")))?;
    Ok(())
}
