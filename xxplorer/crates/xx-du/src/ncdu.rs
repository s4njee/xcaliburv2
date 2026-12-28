//! ncdu's JSON export format (`ncdu -o`, format 1.2), read and written as ncdu 2.9 does
//! (plan-ncdu.md §3.5).
//!
//! - A folder is `[{info}, child, child, …]`; anything else is `{info}`.
//! - `asize` and `dsize` are a node's *own* sizes (a folder's entry, not its contents) and are
//!   left out when zero; totals are rebuilt on import.
//! - On Unix, names are bytes: ncdu writes a name's bytes as they are, even when they aren't UTF-8, and
//!   escapes only `"`, `\` and control characters. No standard JSON library round-trips that,
//!   so both directions are byte-level here, and stream with an explicit stack (no recursion
//!   limit on deep trees).
//! - On Windows, reports use Unicode JSON and a marked, printable spelling for isolated UTF-16
//!   surrogates. That spelling is reversible in xxdu and readable by unmodified ncdu.
//! - Every link of a hard-linked file carries its full `dsize` with `ino`, `nlink` and `hlnkc`.
//!   As in ncdu, a folder counts an inode once however many of its links it holds, and folders
//!   that each hold one link each count it ([`crate::flags::HARDLINK`]).

use std::io::{self, Write};
use std::time::SystemTime;

#[cfg(unix)]
use std::collections::HashSet;
#[cfg(unix)]
use xx_core::hidden::HiddenRules;

use crate::classes::Class;
use crate::native_name;
use crate::tree::{Kind, NodeData, NodeId, ROOT, Tree, flags};

#[cfg(windows)]
#[path = "ncdu_windows.rs"]
mod windows;

/// Write `tree` in ncdu's format. Removed nodes are left out.
pub fn export(tree: &Tree, out: &mut impl Write) -> io::Result<()> {
    export_as(tree, out, "xxplorer", env!("CARGO_PKG_VERSION"))
}

/// [`export`], naming the program that writes it (plain names, not escaped).
pub fn export_as(
    tree: &Tree,
    out: &mut impl Write,
    program: &str,
    version: &str,
) -> io::Result<()> {
    #[cfg(unix)]
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    #[cfg(unix)]
    writeln!(
        out,
        "[1,2,{{\"progname\":\"{program}\",\"progver\":\"{version}\",\"timestamp\":{now}}},"
    )?;
    #[cfg(windows)]
    windows::header(tree, out, program, version)?;
    #[cfg(unix)]
    let mut ids = WireIds;
    #[cfg(windows)]
    let mut ids = WireIds::default();
    // (folder, its children, next child) — depth-first without recursion.
    let mut stack: Vec<(NodeId, Vec<NodeId>, usize)> = Vec::new();
    enter(tree, ROOT, out, &mut stack, &mut ids)?;
    while let Some(top) = stack.last_mut() {
        if top.2 < top.1.len() {
            let child = top.1[top.2];
            top.2 += 1;
            out.write_all(b",\n")?;
            enter(tree, child, out, &mut stack, &mut ids)?;
        } else {
            out.write_all(b"]")?;
            stack.pop();
        }
    }
    out.write_all(b"]\n")
}

fn enter(
    tree: &Tree,
    id: NodeId,
    out: &mut impl Write,
    stack: &mut Vec<(NodeId, Vec<NodeId>, usize)>,
    ids: &mut WireIds,
) -> io::Result<()> {
    let dir = tree.is_dir(id);
    if dir {
        out.write_all(b"[")?;
    }
    write_info(tree, id, out, ids)?;
    if dir {
        stack.push((id, tree.children(id).collect(), 0));
    }
    Ok(())
}

#[cfg(windows)]
use windows::WireIds;
#[cfg(unix)]
struct WireIds;

fn write_info(tree: &Tree, id: NodeId, out: &mut impl Write, ids: &mut WireIds) -> io::Result<()> {
    out.write_all(b"{\"name\":")?;
    #[cfg(unix)]
    write_str(tree.name(id), out)?;
    #[cfg(windows)]
    windows::write_name(tree.name(id), out)?;
    let (a, d) = (
        tree.own_size(id, crate::SizeMode::Apparent),
        tree.own_size(id, crate::SizeMode::Allocated),
    );
    if a > 0 {
        write!(out, ",\"asize\":{a}")?;
    }
    if d > 0 {
        write!(out, ",\"dsize\":{d}")?;
    }
    #[cfg(unix)]
    {
        let _ = ids;
        if let Some(dev) = tree.dev(id) {
            write!(out, ",\"dev\":{dev}")?;
        }
        if let Some((ino, nlink)) = tree.hardlink(id) {
            write!(out, ",\"ino\":{ino},\"hlnkc\":true,\"nlink\":{nlink}")?;
        }
    }
    #[cfg(windows)]
    ids.write(tree, id, out)?;
    let f = interchange_flags(tree.flags(id));
    if f & (flags::READ_ERROR | flags::STALLED | flags::INCOMPLETE) != 0 {
        out.write_all(b",\"read_error\":true")?;
    }
    if f & flags::EXCLUDED != 0 {
        out.write_all(b",\"excluded\":\"pattern\"")?;
    } else if f & flags::OTHER_FS != 0 {
        out.write_all(b",\"excluded\":\"otherfs\"")?;
    } else if f & flags::KERNEL_FS != 0 {
        out.write_all(b",\"excluded\":\"kernfs\"")?;
    } else if f & flags::FIRMLINKED != 0 {
        out.write_all(b",\"excluded\":\"firmlink\"")?;
    }
    let online_only = cfg!(windows) && f & flags::ONLINE_ONLY != 0;
    if matches!(tree.kind(id), Kind::Symlink | Kind::Other) || online_only {
        out.write_all(b",\"notreg\":true")?;
    }
    if let Some(t) = tree.mtime(id)
        && let Ok(d) = t.duration_since(SystemTime::UNIX_EPOCH)
    {
        write!(out, ",\"mtime\":{}", d.as_secs())?;
    }
    out.write_all(b"}")
}

/// A JSON string of raw bytes: `"`, `\` and control characters escaped, everything else as is.
fn write_str(bytes: &[u8], out: &mut impl Write) -> io::Result<()> {
    out.write_all(b"\"")?;
    let mut start = 0;
    for (i, &b) in bytes.iter().enumerate() {
        let esc: Option<&[u8]> = match b {
            b'"' => Some(b"\\\""),
            b'\\' => Some(b"\\\\"),
            b'\n' => Some(b"\\n"),
            b'\r' => Some(b"\\r"),
            b'\t' => Some(b"\\t"),
            0x08 => Some(b"\\b"),
            0x0c => Some(b"\\f"),
            _ => None,
        };
        if esc.is_some() || b < 0x20 {
            out.write_all(&bytes[start..i])?;
            match esc {
                Some(e) => out.write_all(e)?,
                None => write!(out, "\\u{b:04x}")?,
            }
            start = i + 1;
        }
    }
    out.write_all(&bytes[start..])?;
    out.write_all(b"\"")
}

/// Why an export couldn't be read.
#[derive(Debug, PartialEq, Eq)]
pub struct ParseError {
    pub offset: usize,
    pub message: String,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ncdu export, byte {}: {}", self.offset, self.message)
    }
}

impl std::error::Error for ParseError {}

#[derive(Default)]
struct Info {
    name: Vec<u8>,
    asize: u64,
    dsize: u64,
    dev: Option<u64>,
    ino: u64,
    nlink: u64,
    hlnkc: bool,
    read_error: bool,
    excluded: Option<Vec<u8>>,
    notreg: bool,
    mtime: i64,
}

struct Frame {
    node: NodeId,
    dev: u64,
    kids: Vec<NodeId>,
    apparent: i128,
    allocated: i128,
    newest: u32,
    #[cfg(windows)]
    names: std::collections::HashSet<Vec<u8>>,
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
    #[cfg(windows)]
    escaped_windows_names: bool,
}

impl Parser<'_> {
    fn err<T>(&self, message: impl Into<String>) -> Result<T, ParseError> {
        Err(ParseError {
            offset: self.i,
            message: message.into(),
        })
    }

    fn ws(&mut self) {
        while self.i < self.s.len() && matches!(self.s[self.i], b' ' | b'\n' | b'\r' | b'\t') {
            self.i += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.ws();
        self.s.get(self.i).copied()
    }

    fn expect(&mut self, c: u8) -> Result<(), ParseError> {
        if self.peek() == Some(c) {
            self.i += 1;
            Ok(())
        } else {
            self.err(format!("expected '{}'", c as char))
        }
    }

    #[cfg(windows)]
    fn number(&mut self) -> Result<i64, ParseError> {
        self.json()
    }

    #[cfg(unix)]
    fn number(&mut self) -> Result<i64, ParseError> {
        self.ws();
        let start = self.i;
        if self.s.get(self.i) == Some(&b'-') {
            self.i += 1;
        }
        while self.i < self.s.len()
            && matches!(
                self.s[self.i],
                b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-'
            )
        {
            self.i += 1;
        }
        let text = std::str::from_utf8(&self.s[start..self.i]).unwrap_or("");
        match text.parse::<i64>() {
            Ok(n) => Ok(n),
            Err(_) => match text.parse::<f64>() {
                Ok(f) => Ok(f as i64),
                Err(_) => self.err("expected a number"),
            },
        }
    }

    /// A string as raw bytes, escapes decoded (`\uXXXX` as UTF-8).
    #[cfg(windows)]
    fn string(&mut self) -> Result<Vec<u8>, ParseError> {
        self.json::<String>().map(String::into_bytes)
    }

    #[cfg(unix)]
    fn string(&mut self) -> Result<Vec<u8>, ParseError> {
        self.expect(b'"')?;
        let mut out = Vec::new();
        loop {
            let Some(&b) = self.s.get(self.i) else {
                return self.err("unterminated string");
            };
            self.i += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    let Some(&e) = self.s.get(self.i) else {
                        return self.err("unterminated escape");
                    };
                    self.i += 1;
                    match e {
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'b' => out.push(0x08),
                        b'f' => out.push(0x0c),
                        b'u' => {
                            let hex = self.s.get(self.i..self.i + 4).unwrap_or(b"");
                            let Some(cp) = std::str::from_utf8(hex)
                                .ok()
                                .and_then(|h| u32::from_str_radix(h, 16).ok())
                            else {
                                return self.err("bad \\u escape");
                            };
                            self.i += 4;
                            // Below 0x80 is the byte itself (ncdu's control characters).
                            if cp < 0x80 {
                                out.push(cp as u8);
                            } else {
                                let c = char::from_u32(cp).unwrap_or('\u{fffd}');
                                let mut buf = [0u8; 4];
                                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                            }
                        }
                        other => out.push(other),
                    }
                }
                _ => out.push(b),
            }
        }
    }

    /// Skip any JSON value.
    #[cfg(windows)]
    fn skip(&mut self) -> Result<(), ParseError> {
        self.json::<serde_json::Value>().map(drop)
    }

    #[cfg(unix)]
    fn skip(&mut self) -> Result<(), ParseError> {
        match self.peek() {
            Some(b'"') => self.string().map(|_| ()),
            Some(b'{') => {
                self.i += 1;
                if self.peek() == Some(b'}') {
                    self.i += 1;
                    return Ok(());
                }
                loop {
                    self.string()?;
                    self.expect(b':')?;
                    self.skip()?;
                    match self.peek() {
                        Some(b',') => self.i += 1,
                        Some(b'}') => {
                            self.i += 1;
                            return Ok(());
                        }
                        _ => return self.err("expected ',' or '}'"),
                    }
                }
            }
            Some(b'[') => {
                self.i += 1;
                if self.peek() == Some(b']') {
                    self.i += 1;
                    return Ok(());
                }
                loop {
                    self.skip()?;
                    match self.peek() {
                        Some(b',') => self.i += 1,
                        Some(b']') => {
                            self.i += 1;
                            return Ok(());
                        }
                        _ => return self.err("expected ',' or ']'"),
                    }
                }
            }
            Some(b't') if self.s[self.i..].starts_with(b"true") => {
                self.i += 4;
                Ok(())
            }
            Some(b'f') if self.s[self.i..].starts_with(b"false") => {
                self.i += 5;
                Ok(())
            }
            Some(b'n') if self.s[self.i..].starts_with(b"null") => {
                self.i += 4;
                Ok(())
            }
            Some(_) => self.number().map(|_| ()),
            None => self.err("unexpected end"),
        }
    }

    fn boolean(&mut self) -> Result<bool, ParseError> {
        match self.peek() {
            Some(b't') if self.s[self.i..].starts_with(b"true") => {
                self.i += 4;
                Ok(true)
            }
            Some(b'f') if self.s[self.i..].starts_with(b"false") => {
                self.i += 5;
                Ok(false)
            }
            _ => self.err("expected true or false"),
        }
    }

    fn info(&mut self) -> Result<Info, ParseError> {
        self.expect(b'{')?;
        let mut info = Info::default();
        if self.peek() == Some(b'}') {
            self.i += 1;
            return Ok(info);
        }
        loop {
            let key = self.string()?;
            self.expect(b':')?;
            match key.as_slice() {
                b"name" => info.name = self.name()?,
                b"asize" => info.asize = self.size()?,
                b"dsize" => info.dsize = self.size()?,
                b"dev" => info.dev = Some(self.unsigned()?),
                b"ino" => info.ino = self.unsigned()?,
                b"nlink" => info.nlink = self.unsigned()?,
                b"mtime" => info.mtime = self.number()?,
                b"hlnkc" => info.hlnkc = self.boolean()?,
                b"read_error" => info.read_error = self.boolean()?,
                b"notreg" => info.notreg = self.boolean()?,
                b"excluded" => {
                    info.excluded = Some(if self.peek() == Some(b'"') {
                        self.string()?
                    } else {
                        // Very old exports wrote `true`.
                        self.skip()?;
                        b"pattern".to_vec()
                    })
                }
                _ => self.skip()?,
            }
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(b'}') => {
                    self.i += 1;
                    return Ok(info);
                }
                _ => return self.err("expected ',' or '}'"),
            }
        }
    }
}

#[cfg(unix)]
impl Parser<'_> {
    fn name(&mut self) -> Result<Vec<u8>, ParseError> {
        self.string()
    }
    fn size(&mut self) -> Result<u64, ParseError> {
        self.unsigned()
    }
    fn unsigned(&mut self) -> Result<u64, ParseError> {
        Ok(self.number()?.max(0) as u64)
    }
}

fn node_data(info: &Info, is_dir: bool, #[cfg(unix)] rules: &HiddenRules) -> NodeData {
    let mut f = 0;
    if info.read_error {
        f |= flags::READ_ERROR;
    }
    match info.excluded.as_deref() {
        Some(b"otherfs") | Some(b"othfs") => f |= flags::OTHER_FS,
        Some(b"kernfs") => f |= flags::KERNEL_FS,
        Some(_) => f |= flags::EXCLUDED,
        None => {}
    }
    #[cfg(unix)]
    if rules.is_hidden(&String::from_utf8_lossy(&info.name), &HashSet::new()) {
        f |= flags::HIDDEN;
    }
    let kind = if is_dir {
        Kind::Dir
    } else if info.notreg {
        // ncdu doesn't say which kind of non-regular file; a symlink is the common one.
        Kind::Symlink
    } else {
        Kind::File
    };
    if kind == Kind::File && info.asize > 0 && info.dsize + 4096 < info.asize {
        f |= flags::SPARSE;
    }
    NodeData {
        kind,
        apparent: info.asize,
        allocated: info.dsize,
        mtime: info.mtime,
        flags: f,
        class: if kind == Kind::File {
            Class::of(&native_name::class_bytes(&info.name), info.asize, None)
        } else {
            Class::Other
        },
    }
}

/// Read an ncdu export into a tree. File classes come from names alone (a folder's context,
/// such as `node_modules`, is applied too).
pub fn import(data: &[u8]) -> Result<Tree, ParseError> {
    #[cfg(unix)]
    let rules = HiddenRules::default();
    let mut p = Parser {
        s: data,
        i: 0,
        #[cfg(windows)]
        escaped_windows_names: false,
    };
    p.expect(b'[')?;
    let major = p.number()?;
    if major != 1 {
        return p.err(format!("unsupported major version {major}"));
    }
    p.expect(b',')?;
    p.number()?;
    p.expect(b',')?;
    #[cfg(unix)]
    p.skip()?; // metadata
    #[cfg(windows)]
    let started = p.read_header()?;
    p.expect(b',')?;

    // The root.
    let root_is_dir = p.peek() == Some(b'[');
    if root_is_dir {
        p.i += 1;
    }
    let info = p.info()?;
    let root_dev = info.dev.unwrap_or(0);
    #[cfg(windows)]
    if info.name.is_empty() {
        return p.err("missing root name");
    }
    let root_data = node_data(
        &info,
        root_is_dir,
        #[cfg(unix)]
        &rules,
    );
    let mut tree = Tree::new(&info.name, root_data, device(root_dev));
    tree.info.imported = true;
    tree.info.complete = true;
    #[cfg(windows)]
    let mut totals = windows::Totals::root(&info, &mut tree, started);
    let mut contexts: Vec<Option<Class>> = vec![None];
    let mut stack: Vec<Frame> = Vec::new();
    if root_is_dir {
        stack.push(Frame {
            node: ROOT,
            dev: root_dev,
            kids: Vec::new(),
            apparent: 0,
            allocated: 0,
            newest: 0,
            #[cfg(windows)]
            names: Default::default(),
        });
    }
    while let Some(top) = stack.last() {
        let (parent, dev) = (top.node, top.dev);
        match p.peek() {
            Some(b']') => {
                p.i += 1;
                let f = stack.pop().expect("a frame");
                contexts.pop();
                let n = f.kids.len() as i64;
                tree.set_children(f.node, f.kids);
                tree.add_totals(f.node, f.apparent, f.allocated, n, f.newest);
                continue;
            }
            #[cfg(unix)]
            Some(b',') => {
                p.i += 1;
                continue;
            }
            _ => {}
        }
        #[cfg(windows)]
        p.expect(b',')?;
        let is_dir = p.peek() == Some(b'[');
        if is_dir {
            p.i += 1;
        }
        let info = p.info()?;
        #[cfg(windows)]
        if !windows::is_component(&info.name)
            || !stack
                .last_mut()
                .expect("a frame")
                .names
                .insert(info.name.clone())
        {
            return p.err("invalid or duplicate Windows component name");
        }
        let mut data = node_data(
            &info,
            is_dir,
            #[cfg(unix)]
            &rules,
        );
        let context = contexts.last().copied().flatten();
        if data.kind == Kind::File && context.is_some() {
            data.class = Class::of(&native_name::class_bytes(&info.name), info.asize, context);
        }
        let child_dev = info.dev.unwrap_or(dev);
        let linked = (info.hlnkc || cfg!(windows) && info.nlink > 1) && !is_dir;
        #[cfg(windows)]
        {
            totals.add(&p, &info, child_dev, linked)?;
            tree.info.errors += u64::from(info.read_error);
        }
        if linked {
            data.flags |= flags::HARDLINK;
        }
        let id = tree.alloc();
        tree.write(id, parent, &info.name, data);
        if linked {
            let nlink = info.nlink.min(u64::from(u32::MAX)) as u32;
            tree.add_link(id, device(child_dev), inode(info.ino), nlink);
        }
        if let Some(d) = info.dev
            && d != dev
        {
            tree.set_dev(id, device(d));
        }
        let (a, b) = tree.counted_own(id);
        let top = stack.last_mut().expect("a frame");
        top.kids.push(id);
        top.apparent += i128::from(a);
        top.allocated += i128::from(b);
        top.newest = top.newest.max(crate::tree::mtime_u32(info.mtime));
        if is_dir {
            contexts.push(Class::of_folder(&native_name::class_bytes(&info.name)).or(context));
            stack.push(Frame {
                node: id,
                dev: child_dev,
                kids: Vec::new(),
                apparent: 0,
                allocated: 0,
                newest: 0,
                #[cfg(windows)]
                names: Default::default(),
            });
        }
    }
    p.expect(b']')?;
    #[cfg(windows)]
    if p.peek().is_some() {
        return p.err("trailing data");
    }
    Ok(tree)
}

#[cfg(unix)]
fn device(raw: u64) -> u64 {
    raw
}
#[cfg(unix)]
fn inode(raw: u64) -> u64 {
    raw
}
#[cfg(windows)]
use windows::{device, inode};

fn interchange_flags(f: u16) -> u16 {
    #[cfg(unix)]
    {
        f
    }
    #[cfg(windows)]
    {
        windows::projected_flags(f)
    }
}

/// Differences between two trees of the same folder, matched by name: kind, own sizes, read
/// errors and exclusions, and per-folder totals. At most `limit` are returned, as path: what.
pub fn compare(a: &Tree, b: &Tree, limit: usize) -> Vec<String> {
    let mut diffs = Vec::new();
    let mut stack = vec![(ROOT, ROOT)];
    let skipped = flags::READ_ERROR | flags::SKIPPED;
    while let Some((x, y)) = stack.pop() {
        if diffs.len() >= limit {
            break;
        }
        let path = || a.plain_path(x).display().to_string();
        if a.is_dir(x) != b.is_dir(y) {
            diffs.push(format!("{}: folder in one, not the other", path()));
            continue;
        }
        for mode in [crate::SizeMode::Apparent, crate::SizeMode::Allocated] {
            if a.own_size(x, mode) != b.own_size(y, mode) {
                diffs.push(format!(
                    "{}: own {mode:?} {} vs {}",
                    path(),
                    a.own_size(x, mode),
                    b.own_size(y, mode)
                ));
            }
            if a.is_dir(x) && a.size(x, mode) != b.size(y, mode) {
                diffs.push(format!(
                    "{}: total {mode:?} {} vs {}",
                    path(),
                    a.size(x, mode),
                    b.size(y, mode)
                ));
            }
        }
        let (flags_a, flags_b) = (interchange_flags(a.flags(x)), interchange_flags(b.flags(y)));
        if flags_a & skipped != flags_b & skipped {
            diffs.push(format!(
                "{}: flags {:#x} vs {:#x}",
                path(),
                flags_a & skipped,
                flags_b & skipped
            ));
        }
        if !a.is_dir(x) {
            continue;
        }
        let theirs: std::collections::HashMap<&[u8], NodeId> =
            b.children(y).map(|c| (b.name(c), c)).collect();
        let mut seen = 0;
        for c in a.children(x) {
            match theirs.get(a.name(c)) {
                Some(&d) => {
                    seen += 1;
                    stack.push((c, d));
                }
                None => diffs.push(format!("{}: only in the first", a.plain_path(c).display())),
            }
        }
        if seen != theirs.len() {
            diffs.push(format!(
                "{}: {} entries only in the second",
                path(),
                theirs.len() - seen
            ));
        }
    }
    diffs.truncate(limit);
    diffs
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::SizeMode;
    use std::path::PathBuf;

    /// The export ncdu 2.9.2 wrote for an edge-case folder (bytes, as it wrote them).
    const NCDU: &[u8] =
        b"[1,2,{\"progname\":\"ncdu\",\"progver\":\"2.9.2\",\"timestamp\":1796167411},\n\
[{\"name\":\"/t\",\"asize\":200,\"dev\":63},\n\
{\"name\":\"pipe\",\"notreg\":true},\n\
{\"name\":\"sparse.bin\",\"asize\":1048576},\n\
{\"name\":\"\xc3\xbcn\xc3\xaf.txt\",\"asize\":1,\"dsize\":4096},\n\
{\"name\":\"new\\nline\",\"asize\":1,\"dsize\":4096},\n\
{\"name\":\"bad\xffname\",\"asize\":1,\"dsize\":4096},\n\
{\"name\":\"a.txt\",\"asize\":5,\"dsize\":4096},\n\
[{\"name\":\"locked\",\"asize\":40,\"read_error\":true}],\n\
[{\"name\":\"sub\",\"asize\":120},\n\
{\"name\":\"link\",\"asize\":8,\"notreg\":true},\n\
{\"name\":\"hard\",\"asize\":5000,\"dsize\":8192,\"ino\":3368257,\"hlnkc\":true,\"nlink\":2},\n\
{\"name\":\"big\",\"asize\":5000,\"dsize\":8192,\"ino\":3368257,\"hlnkc\":true,\"nlink\":2},\n\
[{\"name\":\"deep\",\"asize\":40}]]]]\n";

    #[test]
    fn reads_what_ncdu_writes() {
        let t = import(NCDU).unwrap();
        assert_eq!(t.info.root, PathBuf::from("/t"));
        let names: Vec<&[u8]> = t.children(ROOT).map(|c| t.name(c)).collect();
        assert_eq!(names.len(), 8);
        assert!(
            names.contains(&&b"bad\xffname"[..]),
            "a non-UTF-8 name, byte for byte"
        );
        assert!(names.contains(&&b"new\nline"[..]));
        let sub = t.find(std::path::Path::new("/t/sub")).unwrap();
        // The hard link counts once: 120 + 8 + 5000 (+0) + 40.
        assert_eq!(t.size(sub, SizeMode::Apparent), 120 + 8 + 5000 + 40);
        assert_eq!(t.size(sub, SizeMode::Allocated), 8192);
        assert_eq!(t.items(ROOT), 12);
        let locked = t.find(std::path::Path::new("/t/locked")).unwrap();
        assert!(t.flags(locked) & flags::READ_ERROR != 0);
        let sparse = t.find(std::path::Path::new("/t/sparse.bin")).unwrap();
        assert!(t.flags(sparse) & flags::SPARSE != 0);
    }

    #[test]
    fn export_round_trips_byte_for_byte_names_and_sizes() {
        let t = import(NCDU).unwrap();
        let mut out = Vec::new();
        export(&t, &mut out).unwrap();
        let back = import(&out).unwrap();
        assert_eq!(compare(&t, &back, 20), Vec::<String>::new());
        // Names that aren't UTF-8 are written as their bytes, as ncdu does.
        assert!(out.windows(8).any(|w| w == b"bad\xffname"));
        assert!(out.windows(10).any(|w| w == b"new\\nline\""));
    }

    #[test]
    fn deep_trees_dont_recurse() {
        let depth = 5_000;
        let mut s = b"[1,2,{},".to_vec();
        for i in 0..depth {
            s.extend_from_slice(format!("[{{\"name\":\"d{i}\",\"asize\":1}},").as_bytes());
        }
        s.extend_from_slice(b"{\"name\":\"leaf\",\"asize\":7}");
        s.extend(std::iter::repeat_n(b']', depth));
        s.push(b']');
        let t = import(&s).unwrap();
        assert_eq!(t.items(ROOT), depth as u64);
        assert_eq!(t.size(ROOT, SizeMode::Apparent), depth as u64 + 7);
        let mut out = Vec::new();
        export(&t, &mut out).unwrap();
        assert_eq!(import(&out).unwrap().items(ROOT), depth as u64);
    }

    #[test]
    fn malformed_input_is_an_error_not_a_panic() {
        for bad in [
            &b""[..],
            b"[2,0,{},{\"name\":\"x\"}]",
            b"[1,2,{},[{\"name\":\"x\"}",
            b"[1,2,{},{\"name\":\"x}]",
            b"[1,2,{},{\"name\":\"x\",\"asize\":}]",
        ] {
            assert!(import(bad).is_err(), "{}", String::from_utf8_lossy(bad));
        }
    }
}
