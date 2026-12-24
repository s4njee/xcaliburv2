//! xsv5 no-op prototype.
//!
//!   xsv5 noop [options] SRC DST     compare two trees (either may be host:path)
//!   xsv5 index [options] PATH       refresh the local index and print its root hash
//!   xsv5 serve                      the remote end, started over the remote shell
//!
//! Both ends refresh their own index at the same time (journal replay where the platform has
//! one, a parallel walk otherwise), exchange 32-byte Merkle roots, and descend only into
//! directories whose hashes differ. A true no-op costs one round trip after the refreshes.

mod index;
mod journal;

use index::{Config, Entry, Hash, Index, Opts, Report, KIND_DIR};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::Instant;

const VERSION: u32 = 1;

const T_HELLO: u8 = 1;
const T_ROOT: u8 = 2;
const T_LIST: u8 = 3;
const T_DIRS: u8 = 4;
const T_BYE: u8 = 5;
const T_ERR: u8 = 6;

fn die(msg: impl std::fmt::Display) -> ! {
    eprintln!("xsv5: {msg}");
    std::process::exit(2)
}

// ---------------------------------------------------------------------------------------
// Framing

fn put_frame(w: &mut impl Write, tag: u8, payload: &[u8]) -> io::Result<()> {
    w.write_all(&[tag])?;
    w.write_all(&(payload.len() as u32).to_le_bytes())?;
    w.write_all(payload)
}

fn get_frame(r: &mut impl Read) -> io::Result<(u8, Vec<u8>)> {
    let mut h = [0u8; 5];
    r.read_exact(&mut h)?;
    let n = u32::from_le_bytes(h[1..5].try_into().unwrap()) as usize;
    let mut p = vec![0u8; n];
    r.read_exact(&mut p)?;
    if h[0] == T_ERR {
        return Err(io::Error::other(format!(
            "remote: {}",
            String::from_utf8_lossy(&p)
        )));
    }
    Ok((h[0], p))
}

struct Buf(Vec<u8>);
impl Buf {
    fn u8(&mut self, v: u8) -> &mut Self {
        self.0.push(v);
        self
    }
    fn u32(&mut self, v: u32) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn u64(&mut self, v: u64) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn i64(&mut self, v: i64) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn bytes(&mut self, b: &[u8]) -> &mut Self {
        self.u32(b.len() as u32);
        self.0.extend_from_slice(b);
        self
    }
    fn raw(&mut self, b: &[u8]) -> &mut Self {
        self.0.extend_from_slice(b);
        self
    }
}

struct Cur<'a>(&'a [u8], usize);
impl<'a> Cur<'a> {
    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        if self.1 + n > self.0.len() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "short frame"));
        }
        let s = &self.0[self.1..self.1 + n];
        self.1 += n;
        Ok(s)
    }
    fn u8(&mut self) -> io::Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> io::Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn i64(&mut self) -> io::Result<i64> {
        Ok(i64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn bytes(&mut self) -> io::Result<Vec<u8>> {
        let n = self.u32()? as usize;
        Ok(self.take(n)?.to_vec())
    }
    fn hash(&mut self) -> io::Result<Hash> {
        Ok(self.take(32)?.try_into().unwrap())
    }
}

// ---------------------------------------------------------------------------------------
// What one side reports about a directory's entries during descent.

#[derive(Clone, Debug)]
struct Item {
    name: Vec<u8>,
    kind: u8,
    mode: u32,
    size: u64,
    mtime: (i64, u32),
    hash: Hash,
    /// For a directory, the hash of its contents alone (without its own metadata).
    contents: Hash,
}

fn items_of(idx: &Index, rel: &[u8]) -> Option<Vec<Item>> {
    let dirs = idx.dirs.as_ref().unwrap();
    let node = dirs.get(rel)?;
    Some(
        node.entries
            .iter()
            .map(|e: &Entry| Item {
                name: e.name.clone(),
                kind: e.kind,
                mode: e.mode,
                size: e.size,
                mtime: e.mtime,
                hash: e.hash,
                contents: if e.kind == KIND_DIR {
                    dirs.get(&index::join(rel, &e.name))
                        .map(|n| n.contents)
                        .unwrap_or([0; 32])
                } else {
                    [0; 32]
                },
            })
            .collect(),
    )
}

fn encode_items(b: &mut Buf, items: &Option<Vec<Item>>) {
    match items {
        None => {
            b.u8(0);
        }
        Some(v) => {
            b.u8(1).u32(v.len() as u32);
            for it in v {
                b.bytes(&it.name)
                    .u8(it.kind)
                    .u32(it.mode)
                    .u64(it.size)
                    .i64(it.mtime.0)
                    .u32(it.mtime.1)
                    .raw(&it.hash)
                    .raw(&it.contents);
            }
        }
    }
}

fn decode_items(c: &mut Cur) -> io::Result<Option<Vec<Item>>> {
    if c.u8()? == 0 {
        return Ok(None);
    }
    let n = c.u32()? as usize;
    let mut v = Vec::with_capacity(n);
    for _ in 0..n {
        v.push(Item {
            name: c.bytes()?,
            kind: c.u8()?,
            mode: c.u32()?,
            size: c.u64()?,
            mtime: (c.i64()?, c.u32()?),
            hash: c.hash()?,
            contents: c.hash()?,
        });
    }
    Ok(Some(v))
}

#[derive(Clone)]
struct RootInfo {
    hash: Hash,
    contents: Hash,
    mode: u32,
    mtime: (i64, u32),
    report: String,
}

// ---------------------------------------------------------------------------------------
// Peers

trait Peer {
    fn root(&mut self) -> io::Result<RootInfo>;
    /// Needed only when the roots differ; a journal no-op never loads its body otherwise.
    fn list(&mut self, dirs: &[Vec<u8>]) -> io::Result<Vec<Option<Vec<Item>>>>;
    fn finish(&mut self) -> io::Result<()>;
}

struct LocalPeer {
    idx: Index,
    rep: Report,
}

impl Peer for LocalPeer {
    fn root(&mut self) -> io::Result<RootInfo> {
        // The contents hash is only needed for a diff; read the body lazily.
        Ok(RootInfo {
            hash: self.idx.head.hash,
            contents: [0; 32],
            mode: self.idx.head.root_entry.mode,
            mtime: self.idx.head.root_entry.mtime,
            report: self.rep.summary(),
        })
    }
    fn list(&mut self, dirs: &[Vec<u8>]) -> io::Result<Vec<Option<Vec<Item>>>> {
        self.idx.ensure_body()?;
        Ok(dirs.iter().map(|d| items_of(&self.idx, d)).collect())
    }
    fn finish(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct RemotePeer {
    child: Child,
    w: BufWriter<ChildStdin>,
    r: BufReader<ChildStdout>,
    root: Option<RootInfo>,
}

impl RemotePeer {
    fn start(
        rsh: &[String],
        host: &str,
        bin: &str,
        path: &str,
        opts: Opts,
        cfg_flags: u8,
        threads: u32,
    ) -> io::Result<RemotePeer> {
        let mut cmd = Command::new(&rsh[0]);
        cmd.args(&rsh[1..]).arg(host).arg(bin).arg("serve");
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        let mut child = cmd.spawn()?;
        let mut w = BufWriter::new(child.stdin.take().unwrap());
        let r = BufReader::new(child.stdout.take().unwrap());
        let mut b = Buf(Vec::new());
        b.u32(VERSION)
            .raw(&opts.encode())
            .u8(cfg_flags)
            .u32(threads)
            .bytes(path.as_bytes());
        put_frame(&mut w, T_HELLO, &b.0)?;
        w.flush()?;
        Ok(RemotePeer {
            child,
            w,
            r,
            root: None,
        })
    }
    fn read_root(&mut self) -> io::Result<RootInfo> {
        let (t, p) = get_frame(&mut self.r)?;
        if t != T_ROOT {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "expected ROOT"));
        }
        let mut c = Cur(&p, 0);
        Ok(RootInfo {
            hash: c.hash()?,
            contents: c.hash()?,
            mode: c.u32()?,
            mtime: (c.i64()?, c.u32()?),
            report: String::from_utf8_lossy(&c.bytes()?).into_owned(),
        })
    }
}

impl Peer for RemotePeer {
    fn root(&mut self) -> io::Result<RootInfo> {
        if self.root.is_none() {
            self.root = Some(self.read_root()?);
        }
        Ok(self.root.clone().unwrap())
    }
    fn list(&mut self, dirs: &[Vec<u8>]) -> io::Result<Vec<Option<Vec<Item>>>> {
        let mut b = Buf(Vec::new());
        b.u32(dirs.len() as u32);
        for d in dirs {
            b.bytes(d);
        }
        put_frame(&mut self.w, T_LIST, &b.0)?;
        self.w.flush()?;
        let (t, p) = get_frame(&mut self.r)?;
        if t != T_DIRS {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "expected DIRS"));
        }
        let mut c = Cur(&p, 0);
        let n = c.u32()? as usize;
        (0..n).map(|_| decode_items(&mut c)).collect()
    }
    fn finish(&mut self) -> io::Result<()> {
        put_frame(&mut self.w, T_BYE, &[])?;
        self.w.flush()?;
        // The server acknowledges after any index save it still owes.
        let (t, _) = get_frame(&mut self.r)?;
        if t != T_BYE {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "expected BYE"));
        }
        let st = self.child.wait()?;
        if !st.success() {
            return Err(io::Error::other(format!("remote exited with {st}")));
        }
        Ok(())
    }
}

fn serve() -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut r = BufReader::new(stdin.lock());
    let mut w = BufWriter::new(stdout.lock());
    let (t, p) = get_frame(&mut r)?;
    if t != T_HELLO {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "expected HELLO"));
    }
    let mut c = Cur(&p, 0);
    let ver = c.u32()?;
    if ver != VERSION {
        let msg = format!("protocol {ver} not supported (have {VERSION})");
        put_frame(&mut w, T_ERR, msg.as_bytes())?;
        w.flush()?;
        return Err(io::Error::other(msg));
    }
    let opts = Opts::decode(c.take(4)?);
    let flags = c.u8()?;
    let threads = c.u32()? as usize;
    let path = String::from_utf8_lossy(&c.bytes()?).into_owned();
    let cfg = Config {
        cache: default_cache(),
        threads,
        full: flags & 1 != 0,
        no_journal: flags & 2 != 0,
    };
    let (mut idx, rep) = match Index::refresh(Path::new(&path), opts, &cfg) {
        Ok(v) => v,
        Err(e) => {
            put_frame(&mut w, T_ERR, format!("{path}: {e}").as_bytes())?;
            w.flush()?;
            return Err(e);
        }
    };
    // Send the root first; its contents hash is only filled in if the body is in memory,
    // and the client asks for listings when it needs more.
    let ri = RootInfo {
        hash: idx.head.hash,
        contents: idx
            .dirs
            .as_ref()
            .map(|d| d[&Vec::new()].contents)
            .unwrap_or([0; 32]),
        mode: idx.head.root_entry.mode,
        mtime: idx.head.root_entry.mtime,
        report: rep.summary(),
    };
    let mut b = Buf(Vec::new());
    b.raw(&ri.hash)
        .raw(&ri.contents)
        .u32(ri.mode)
        .i64(ri.mtime.0)
        .u32(ri.mtime.1)
        .bytes(ri.report.as_bytes());
    put_frame(&mut w, T_ROOT, &b.0)?;
    w.flush()?;
    loop {
        let (t, p) = get_frame(&mut r)?;
        match t {
            T_LIST => {
                if let Err(e) = idx.ensure_body() {
                    put_frame(&mut w, T_ERR, format!("index body: {e}").as_bytes())?;
                    w.flush()?;
                    return Err(e);
                }
                let mut c = Cur(&p, 0);
                let n = c.u32()? as usize;
                let mut b = Buf(Vec::new());
                b.u32(n as u32);
                for _ in 0..n {
                    let d = c.bytes()?;
                    encode_items(&mut b, &items_of(&idx, &d));
                }
                put_frame(&mut w, T_DIRS, &b.0)?;
                w.flush()?;
            }
            T_BYE => {
                put_frame(&mut w, T_BYE, &[])?;
                w.flush()?;
                return Ok(());
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unexpected frame",
                ))
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// Descent

#[derive(Default)]
struct Diff {
    lines: Vec<String>,
    count: usize,
    rounds: usize,
    dirs_listed: usize,
}

fn show(rel: &[u8], name: &[u8], dir: bool) -> String {
    let mut s = String::from_utf8_lossy(&index::join(rel, name)).into_owned();
    if dir {
        s.push('/');
    }
    s
}

fn reasons(o: &Opts, a: &Item, b: &Item) -> String {
    let mut r = Vec::new();
    if a.kind != b.kind {
        r.push("type");
    } else {
        if a.size != b.size {
            r.push("size");
        }
        if o.mtime(a.mtime) != o.mtime(b.mtime) && a.kind != index::KIND_LINK {
            r.push("time");
        }
        if a.mode & 0o7777 != b.mode & 0o7777 && a.kind != index::KIND_LINK {
            r.push("perms");
        }
        if r.is_empty() {
            r.push(match a.kind {
                index::KIND_LINK => "target",
                KIND_DIR => "contents",
                _ if o.checksum => "content",
                _ => "owner",
            });
        }
    }
    r.join(",")
}

/// `src` is the side whose tree is the source of the transfer.
fn descend(
    o: &Opts,
    src: &mut dyn Peer,
    dst: &mut dyn Peer,
    sr: &RootInfo,
    dr: &RootInfo,
    limit: usize,
) -> io::Result<Diff> {
    let mut d = Diff::default();
    let mut note = |d: &mut Diff, s: String| {
        d.count += 1;
        if d.lines.len() < limit {
            d.lines.push(s);
        }
    };
    if o.mtime(sr.mtime) != o.mtime(dr.mtime) || sr.mode & 0o7777 != dr.mode & 0o7777 {
        note(&mut d, "~ ./ (root metadata)".into());
    }
    let mut level: Vec<Vec<u8>> = vec![Vec::new()];
    while !level.is_empty() {
        d.rounds += 1;
        d.dirs_listed += level.len();
        let a = src.list(&level)?;
        let b = dst.list(&level)?;
        let mut next = Vec::new();
        for ((rel, la), lb) in level.iter().zip(a).zip(b) {
            let la = la.unwrap_or_default();
            let lb = lb.unwrap_or_default();
            let (mut i, mut j) = (0, 0);
            while i < la.len() || j < lb.len() {
                let ord = match (la.get(i), lb.get(j)) {
                    (Some(x), Some(y)) => x.name.cmp(&y.name),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    _ => std::cmp::Ordering::Greater,
                };
                match ord {
                    std::cmp::Ordering::Less => {
                        let x = &la[i];
                        note(
                            &mut d,
                            format!("+ {}", show(rel, &x.name, x.kind == KIND_DIR)),
                        );
                        i += 1;
                    }
                    std::cmp::Ordering::Greater => {
                        let y = &lb[j];
                        note(
                            &mut d,
                            format!("- {}", show(rel, &y.name, y.kind == KIND_DIR)),
                        );
                        j += 1;
                    }
                    std::cmp::Ordering::Equal => {
                        let (x, y) = (&la[i], &lb[j]);
                        if x.hash != y.hash {
                            if x.kind == KIND_DIR && y.kind == KIND_DIR {
                                if x.contents != y.contents {
                                    next.push(index::join(rel, &x.name));
                                }
                                if o.mtime(x.mtime) != o.mtime(y.mtime)
                                    || x.mode & 0o7777 != y.mode & 0o7777
                                {
                                    note(
                                        &mut d,
                                        format!(
                                            "~ {} ({})",
                                            show(rel, &x.name, true),
                                            reasons(o, x, y)
                                        ),
                                    );
                                }
                            } else {
                                note(
                                    &mut d,
                                    format!(
                                        "~ {} ({})",
                                        show(rel, &x.name, x.kind == KIND_DIR),
                                        reasons(o, x, y)
                                    ),
                                );
                            }
                        }
                        i += 1;
                        j += 1;
                    }
                }
            }
        }
        level = next;
    }
    Ok(d)
}

// ---------------------------------------------------------------------------------------
// CLI

fn default_cache() -> PathBuf {
    if let Some(c) = std::env::var_os("XSV5_CACHE") {
        return PathBuf::from(c);
    }
    if let Some(c) = std::env::var_os("XDG_CACHE_HOME") {
        return PathBuf::from(c).join("xsv5");
    }
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_else(|| "/tmp".into()));
    if cfg!(target_os = "macos") {
        home.join("Library/Caches/xsv5")
    } else {
        home.join(".cache/xsv5")
    }
}

struct Args {
    opts: Opts,
    threads: usize,
    full: bool,
    no_journal: bool,
    rsh: Vec<String>,
    remote_bin: String,
    stats: bool,
    quiet: bool,
    limit: usize,
    positional: Vec<String>,
}

fn parse(args: &[String]) -> Args {
    let ncpu = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let mut a = Args {
        opts: Opts {
            checksum: false,
            owner: false,
            group: false,
            mtime_res: 2,
        },
        threads: ncpu.min(16),
        full: false,
        no_journal: false,
        rsh: vec!["ssh".into()],
        remote_bin: "xsv5".into(),
        stats: false,
        quiet: false,
        limit: 50,
        positional: Vec::new(),
    };
    let mut it = args.iter();
    while let Some(s) = it.next() {
        let mut val = |name: &str| -> String {
            it.next()
                .cloned()
                .unwrap_or_else(|| die(format!("{name} needs a value")))
        };
        match s.as_str() {
            "-c" | "--checksum" => a.opts.checksum = true,
            "--owner" => a.opts.owner = true,
            "--group" => a.opts.group = true,
            "--mtime-res" => {
                a.opts.mtime_res = match val("--mtime-res").as_str() {
                    "ns" => 0,
                    "us" => 1,
                    "s" => 2,
                    v => die(format!("--mtime-res: {v}: want ns, us or s")),
                }
            }
            "-j" | "--threads" => {
                a.threads = val("--threads")
                    .parse()
                    .unwrap_or_else(|_| die("--threads: not a number"))
            }
            "--full" => a.full = true,
            "--no-journal" => a.no_journal = true,
            "-e" | "--rsh" => a.rsh = val("--rsh").split_whitespace().map(String::from).collect(),
            "--remote-bin" => a.remote_bin = val("--remote-bin"),
            "--stats" => a.stats = true,
            "-q" | "--quiet" => a.quiet = true,
            "--max-lines" => {
                a.limit = val("--max-lines")
                    .parse()
                    .unwrap_or_else(|_| die("--max-lines: not a number"))
            }
            x if x.starts_with('-') => die(format!("unknown option {x}")),
            x => a.positional.push(x.to_string()),
        }
    }
    a
}

/// `host:path` → (Some(host), path). A path with a slash before the colon is local.
fn split_remote(s: &str) -> (Option<&str>, &str) {
    match s.find(':') {
        Some(i) if !s[..i].contains('/') && i > 0 => (Some(&s[..i]), &s[i + 1..]),
        _ => (None, s),
    }
}

fn hex8(h: &Hash) -> String {
    h[..8].iter().map(|b| format!("{b:02x}")).collect()
}

fn cmd_index(a: &Args) -> io::Result<i32> {
    if a.positional.len() != 1 {
        die("usage: xsv5 index [options] PATH");
    }
    let cfg = Config {
        cache: default_cache(),
        threads: a.threads,
        full: a.full,
        no_journal: a.no_journal,
    };
    let (idx, rep) = Index::refresh(Path::new(&a.positional[0]), a.opts, &cfg)?;
    println!(
        "{} files={} dirs={} {}",
        hex8(&idx.head.hash),
        idx.head.files,
        idx.head.dirs,
        rep.summary()
    );
    Ok(0)
}

fn cmd_noop(a: &Args) -> io::Result<i32> {
    if a.positional.len() != 2 {
        die("usage: xsv5 noop [options] SRC DST");
    }
    let t0 = Instant::now();
    let (sh, sp) = split_remote(&a.positional[0]);
    let (dh, dp) = split_remote(&a.positional[1]);
    if sh.is_some() && dh.is_some() {
        die("at most one side may be remote");
    }
    let cfg = Config {
        cache: default_cache(),
        threads: a.threads,
        full: a.full,
        no_journal: a.no_journal,
    };
    let flags = (a.full as u8) | ((a.no_journal as u8) << 1);

    // Start the remote first so its refresh overlaps ours.
    let mut remote = match (sh, dh) {
        (Some(h), _) => Some(RemotePeer::start(
            &a.rsh,
            h,
            &a.remote_bin,
            sp,
            a.opts,
            flags,
            a.threads as u32,
        )?),
        (_, Some(h)) => Some(RemotePeer::start(
            &a.rsh,
            h,
            &a.remote_bin,
            dp,
            a.opts,
            flags,
            a.threads as u32,
        )?),
        _ => None,
    };
    let (mut src, mut dst): (Box<dyn Peer>, Box<dyn Peer>) = match (&mut remote, sh.is_some()) {
        (Some(_), remote_is_src) => {
            let local_path = if remote_is_src { dp } else { sp };
            let (idx, rep) = Index::refresh(Path::new(local_path), a.opts, &cfg)?;
            let r = remote.take().unwrap();
            let l: Box<dyn Peer> = Box::new(LocalPeer { idx, rep });
            if remote_is_src {
                (Box::new(r), l)
            } else {
                (l, Box::new(r))
            }
        }
        (None, _) => {
            let (s, d) = std::thread::scope(|sc| {
                let hs = sc.spawn(|| Index::refresh(Path::new(sp), a.opts, &cfg));
                let hd = sc.spawn(|| Index::refresh(Path::new(dp), a.opts, &cfg));
                (hs.join().unwrap(), hd.join().unwrap())
            });
            let (si, sr) = s?;
            let (di, dr) = d?;
            (
                Box::new(LocalPeer { idx: si, rep: sr }),
                Box::new(LocalPeer { idx: di, rep: dr }),
            )
        }
    };
    let t_ready = t0.elapsed();
    let sr = src.root()?;
    let dr = dst.root()?;
    let t_roots = t0.elapsed();
    let mut code = 0;
    let mut descent = None;
    if sr.hash == dr.hash {
        if !a.quiet {
            println!("no-op: roots match ({})", hex8(&sr.hash));
        }
    } else {
        let d = descend(&a.opts, src.as_mut(), dst.as_mut(), &sr, &dr, a.limit)?;
        if !a.quiet {
            for l in &d.lines {
                println!("{l}");
            }
            if d.count > d.lines.len() {
                println!("... {} more", d.count - d.lines.len());
            }
            println!(
                "{} difference(s); roots {} vs {}",
                d.count,
                hex8(&sr.hash),
                hex8(&dr.hash)
            );
        }
        code = 1;
        descent = Some((d.rounds, d.dirs_listed));
    }
    src.finish()?;
    dst.finish()?;
    if a.stats {
        eprintln!("src: {}", sr.report);
        eprintln!("dst: {}", dr.report);
        let mut s = format!(
            "client: refreshed {:.1}ms, roots {:.1}ms, total {:.1}ms",
            t_ready.as_secs_f64() * 1e3,
            t_roots.as_secs_f64() * 1e3,
            t0.elapsed().as_secs_f64() * 1e3
        );
        if let Some((r, n)) = descent {
            s += &format!(", descent {r} rounds over {n} dirs");
        }
        eprintln!("{s}");
    }
    Ok(code)
}

/// Takes a fence, waits WAIT seconds while the volume carries on as usual, then times the
/// replay from that fence: the cost a journal no-op pays after WAIT seconds between syncs.
#[cfg(target_os = "macos")]
fn journal_cost(args: &[String]) -> io::Result<i32> {
    let root = std::fs::canonicalize(
        args.first()
            .unwrap_or_else(|| die("usage: xsv5 journal-cost PATH WAIT...")),
    )?;
    let cache = default_cache();
    std::fs::create_dir_all(&cache)?;
    for wait in &args[1..] {
        let wait: f64 = wait.parse().unwrap_or_else(|_| die("WAIT: seconds"));
        let start = journal::replay(&root, &cache, None)?.fence_id;
        std::thread::sleep(std::time::Duration::from_secs_f64(wait));
        let t = Instant::now();
        let r = journal::replay(&root, &cache, Some(start))?;
        let ms = t.elapsed().as_secs_f64() * 1e3;
        let spanned = r.fence_id.saturating_sub(start);
        println!(
            "wait={wait:>6}s volume_event_ids={spanned:>9} ({:.0}/s) events_in_tree={} replay={ms:.1}ms",
            spanned as f64 / wait.max(1e-9),
            r.events.len()
        );
    }
    Ok(0)
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = argv.first() else {
        die("usage: xsv5 noop|index|serve ...")
    };
    let rest = &argv[1..];
    let r = match cmd.as_str() {
        "serve" => serve().map(|_| 0),
        "index" => cmd_index(&parse(rest)),
        "noop" => cmd_noop(&parse(rest)),
        #[cfg(target_os = "macos")]
        "journal-cost" => journal_cost(rest),
        x => die(format!("unknown command {x}")),
    };
    match r {
        Ok(c) => std::process::exit(c),
        Err(e) => die(e),
    }
}
