use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use anyhow::{Context, Result, bail, ensure};
use x_hosts::{Hosts, Transport, ssh};
use xs_wire::xsum::{BATCH, Message};

use crate::hash::{Algorithm, Sum};
use crate::tree::{self, Entry, Stamp, Tree};

type Inventory = BTreeMap<PathBuf, Listed>;

struct Side {
    backend: Backend,
    inventory: Inventory,
}

enum Backend {
    Local(Tree),
    Remote(Remote),
}

#[derive(Clone, Copy)]
enum Listed {
    Local(Entry),
    Remote { stamp: Stamp, index: usize },
}

impl Listed {
    fn stamp(self) -> Stamp {
        match self {
            Self::Local(entry) => entry.stamp,
            Self::Remote { stamp, .. } => stamp,
        }
    }
}

#[derive(Clone, Copy)]
pub enum Difference {
    OnlyLeft,
    OnlyRight,
    Changed,
}

pub struct Comparison {
    pub differences: Vec<(PathBuf, Difference)>,
    pub metadata_matches: usize,
    pub compared_by_hash: usize,
}

pub fn compare(
    left: &OsStr,
    right: &OsStr,
    algorithm: Algorithm,
    quick: bool,
    mut progress: impl FnMut(usize, usize),
) -> Result<Comparison> {
    let (left_host, left_path) = endpoint(left)?;
    let (right_host, right_path) = endpoint(right)?;
    let hosts = if left_host.is_some() || right_host.is_some() {
        Hosts::load()?
    } else {
        None
    };
    if let Some(hosts) = &hosts {
        ssh::write_host_options(hosts)?;
    }
    let (left, right) = rayon::join(
        || Side::open(left_host.as_deref(), &left_path, hosts.as_ref(), algorithm),
        || {
            Side::open(
                right_host.as_deref(),
                &right_path,
                hosts.as_ref(),
                algorithm,
            )
        },
    );
    let (mut left, mut right) = (left?, right?);
    let mut differences = Vec::new();
    let mut candidates = Vec::new();
    let mut metadata_matches = 0;
    for (path, &l) in &left.inventory {
        match right.inventory.get(path).copied() {
            None => differences.push((path.clone(), Difference::OnlyLeft)),
            Some(r) if l.stamp().len != r.stamp().len => {
                differences.push((path.clone(), Difference::Changed))
            }
            Some(r) if quick && l.stamp() == r.stamp() => metadata_matches += 1,
            Some(r) => candidates.push((path.as_path(), l, r)),
        }
    }
    for path in right.inventory.keys() {
        if !left.inventory.contains_key(path) {
            differences.push((path.clone(), Difference::OnlyRight));
        }
    }

    progress(0, candidates.len());
    for (index, batch) in candidates.chunks(BATCH).enumerate() {
        let l: Vec<_> = batch.iter().map(|&(path, meta, _)| (path, meta)).collect();
        let r: Vec<_> = batch.iter().map(|&(path, _, meta)| (path, meta)).collect();
        let (left, right) = rayon::join(
            || left.backend.hashes(&l, algorithm),
            || right.backend.hashes(&r, algorithm),
        );
        for ((&(path, _, _), l), r) in batch.iter().zip(left?).zip(right?) {
            if l != r {
                differences.push((path.to_owned(), Difference::Changed));
            }
        }
        progress(index * BATCH + batch.len(), candidates.len());
    }
    left.backend.finish()?;
    right.backend.finish()?;
    differences
        .sort_unstable_by(|(a, _), (b, _)| a.as_os_str().as_bytes().cmp(b.as_os_str().as_bytes()));
    Ok(Comparison {
        differences,
        metadata_matches,
        compared_by_hash: candidates.len(),
    })
}

impl Side {
    fn open(
        host: Option<&str>,
        path: &Path,
        hosts: Option<&Hosts>,
        algorithm: Algorithm,
    ) -> Result<Self> {
        if let Some(name) = host {
            let configured = hosts.and_then(|hosts| hosts.get(name));
            let policy = configured.map_or(Transport::Auto, |host| host.transport);
            let destination = configured.map_or(Some(name), |host| host.ssh.as_deref());
            let open = || -> Result<Option<Remote>> {
                let auto = policy == Transport::Auto;
                if (policy == Transport::Xsh
                    || (auto && destination.is_some() && ssh_program().is_none()))
                    && let Some(remote) = Remote::open_xsh(name, auto)?
                {
                    return Ok(Some(remote));
                }
                destination.map(Remote::open_ssh).transpose()
            };
            if let Some(mut remote) = open().with_context(|| format!("connect to {name}"))? {
                let inventory = remote
                    .inventory(path, algorithm)
                    .map_err(|error| remote.with_diagnostics(error))
                    .with_context(|| format!("scan {name}:{path:?}"))?;
                return Ok(Self {
                    backend: Backend::Remote(remote),
                    inventory,
                });
            }
        }
        let tree = Tree::open(path)?;
        let inventory = tree
            .scan()?
            .into_iter()
            .map(|(path, e)| (path, Listed::Local(e)))
            .collect();
        Ok(Self {
            backend: Backend::Local(tree),
            inventory,
        })
    }
}

impl Backend {
    fn hashes(&mut self, batch: &[(&Path, Listed)], algorithm: Algorithm) -> Result<Vec<Sum>> {
        match self {
            Self::Local(tree) => {
                let batch: Vec<_> = batch
                    .iter()
                    .map(|&(path, listed)| {
                        let Listed::Local(entry) = listed else {
                            unreachable!("local inventory")
                        };
                        (path, entry)
                    })
                    .collect();
                tree.hashes(&batch, algorithm)
            }
            Self::Remote(remote) => {
                let ids = batch
                    .iter()
                    .map(|&(_, listed)| {
                        let Listed::Remote { index, .. } = listed else {
                            unreachable!("remote inventory")
                        };
                        index
                    })
                    .collect();
                remote
                    .hashes(ids, algorithm)
                    .map_err(|error| remote.with_diagnostics(error))
                    .with_context(|| format!("hash on {}", remote.host))
            }
        }
    }

    fn finish(&mut self) -> Result<()> {
        if let Self::Remote(remote) = self {
            remote
                .finish()
                .map_err(|error| remote.with_diagnostics(error))
                .with_context(|| format!("finish comparison on {}", remote.host))?;
        }
        Ok(())
    }
}

fn endpoint(value: &OsStr) -> Result<(Option<String>, PathBuf)> {
    let bytes = value.as_bytes();
    let slash = bytes.iter().position(|&b| b == b'/').unwrap_or(bytes.len());
    let bracket = bytes[..slash].iter().position(|&b| b == b'[');
    let colon = bracket
        .and_then(|start| {
            bytes[start..slash]
                .windows(2)
                .position(|b| b == b"]:")
                .map(|end| start + end + 1)
        })
        .or_else(|| bytes[..slash].iter().position(|&b| b == b':'));
    let Some(index) = colon else {
        return Ok((None, value.into()));
    };
    let host = std::str::from_utf8(&bytes[..index]).context("host name must be UTF-8")?;
    ensure!(
        !host.is_empty()
            && !host.starts_with('-')
            && host.bytes().all(|b| b.is_ascii_alphanumeric()
                || matches!(b, b'-' | b'_' | b'.' | b'@' | b':' | b'[' | b']' | b'%')),
        "invalid SSH host {host:?}; use ./ for a local path containing a colon"
    );
    let path = &bytes[index + 1..];
    let path = if path.is_empty() { b"." } else { path };
    // ssh takes raw IPv6 literals, while brackets distinguish the host from the path here.
    Ok((
        Some(host.replace(['[', ']'], "")),
        PathBuf::from(OsString::from_vec(path.to_vec())),
    ))
}

struct Remote {
    host: String,
    transport: &'static str,
    child: Child,
    send: Option<BufWriter<ChildStdin>>,
    receive: BufReader<ChildStdout>,
    diagnostics: File,
    _config: Option<tempfile::TempDir>,
    done: bool,
}

fn ssh_program() -> Option<String> {
    std::env::var("XCAL_XSUM_REMOTE_BIN")
        .ok()
        .filter(|name| !name.is_empty())
}

impl Remote {
    fn open_ssh(host: &str) -> Result<Self> {
        let config = tempfile::tempdir()?;
        let connection = ssh::Ssh::new(config.path(), "peer", host)?;
        let script = ssh_program().map_or_else(
            || "if command -v xsum >/dev/null 2>&1; then exec xsum __peer; else exec xcalibur xsum __peer; fi".to_owned(),
            |bin| format!("exec {} __peer", ssh::sh_quote(&bin)),
        );
        Self::spawn(&mut connection.command(&script), host, "SSH", Some(config))
            .context("start SSH peer")
    }

    fn open_xsh(host: &str, auto: bool) -> Result<Option<Self>> {
        let program = std::env::var_os("XS_XSH_BIN")
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "xsh".into());
        let mut cmd = Command::new(program);
        cmd.arg("__stdio");
        if auto {
            cmd.arg("--auto");
        }
        cmd.args(["--", host, "xsum"]);
        let mut remote = match Self::spawn(&mut cmd, host, "xsh", None) {
            Ok(remote) => remote,
            Err(error) if auto && error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).context("start xsh connector"),
        };
        let mut ready = [0];
        match remote.receive.read_exact(&mut ready) {
            Ok(()) if ready == [0] => Ok(Some(remote)),
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
                let status = remote.child.wait()?;
                remote.done = true;
                if auto && (status.success() || status.code() == Some(2)) {
                    // Older xsh connectors return clap's usage exit code for __stdio.
                    return Ok(None);
                }
                Err(remote
                    .with_diagnostics(anyhow::anyhow!("xsh service did not connect ({status})")))
            }
            Err(error) => Err(remote.with_diagnostics(error.into())),
            Ok(()) => bail!("invalid response from xsh connector"),
        }
    }

    fn spawn(
        command: &mut Command,
        host: &str,
        transport: &'static str,
        config: Option<tempfile::TempDir>,
    ) -> io::Result<Self> {
        let diagnostics = tempfile::tempfile()?;
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(diagnostics.try_clone()?)
            .spawn()?;
        let send = BufWriter::new(child.stdin.take().expect("piped stdin"));
        let receive = BufReader::new(child.stdout.take().expect("piped stdout"));
        Ok(Self {
            host: host.into(),
            transport,
            child,
            send: Some(send),
            receive,
            diagnostics,
            _config: config,
            done: false,
        })
    }

    fn with_diagnostics(&self, error: anyhow::Error) -> anyhow::Error {
        let mut buffer = [0; 8192];
        if let Ok(n) = self.diagnostics.read_at(&mut buffer, 0)
            && n > 0
        {
            return error.context(format!(
                "{} diagnostic {:?}",
                self.transport,
                String::from_utf8_lossy(&buffer[..n]).trim()
            ));
        }
        error
    }

    fn inventory(&mut self, root: &Path, algorithm: Algorithm) -> Result<Inventory> {
        self.request(&Message::Open {
            path: root.as_os_str().as_bytes().to_vec(),
            algorithm: algorithm.name().into(),
        })?;
        let mut inventory = BTreeMap::new();
        loop {
            match Message::receive(&mut self.receive)? {
                Message::ListEnd => break,
                Message::File { path, stamp } => {
                    let raw = OsStr::from_bytes(&path);
                    let path = tree::relative(Path::new(raw))?;
                    ensure!(path.as_os_str() == raw, "noncanonical path from xsum peer");
                    let index = inventory.len();
                    ensure!(
                        inventory
                            .insert(path, Listed::Remote { stamp, index })
                            .is_none(),
                        "duplicate path from xsum peer"
                    );
                }
                _ => bail!("unexpected xsum inventory frame"),
            }
        }
        Ok(inventory)
    }

    fn request(&mut self, message: &Message) -> Result<()> {
        let send = self
            .send
            .as_mut()
            .context("xsum request stream is closed")?;
        message.send(send)?;
        send.flush()?;
        Ok(())
    }

    fn hashes(&mut self, ids: Vec<usize>, algorithm: Algorithm) -> Result<Vec<Sum>> {
        let count = ids.len();
        self.request(&Message::Need(ids))?;
        let Message::Hash(sums) = Message::receive(&mut self.receive)? else {
            bail!("expected xsum hashes")
        };
        ensure!(
            sums.len() == count,
            "incorrect number of hashes from xsum peer"
        );
        sums.into_iter()
            .map(|bytes| Ok(Sum::from_bytes(algorithm, &bytes)?))
            .collect()
    }

    fn finish(&mut self) -> Result<()> {
        self.request(&Message::Done)?;
        drop(self.send.take());
        ensure!(
            Message::receive(&mut self.receive)? == Message::Done,
            "missing xsum acknowledgement"
        );
        let result = self.child.wait()?;
        self.done = true;
        ensure!(
            result.success(),
            "{} peer exited with {result}",
            self.transport
        );
        Ok(())
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        if !self.done {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

pub fn serve() -> Result<()> {
    let mut input = BufReader::new(io::stdin().lock());
    let mut output = BufWriter::new(io::stdout().lock());
    let Message::Open { path, algorithm } = Message::receive(&mut input)? else {
        bail!("expected xsum OPEN")
    };
    let algorithm = Algorithm::parse(&algorithm).context("unsupported checksum algorithm")?;
    let tree = Tree::open(Path::new(OsStr::from_bytes(&path)))?;
    let files = tree.scan()?;
    let entries: Vec<_> = files.iter().map(|(p, &e)| (p.as_path(), e)).collect();
    for &(path, entry) in &entries {
        Message::File {
            path: path.as_os_str().as_bytes().to_vec(),
            stamp: entry.stamp,
        }
        .send(&mut output)?;
    }
    Message::ListEnd.send(&mut output)?;
    output.flush()?;
    loop {
        match Message::receive(&mut input)? {
            Message::Need(ids) => {
                let batch = ids
                    .into_iter()
                    .map(|index| {
                        entries
                            .get(index)
                            .copied()
                            .context("invalid xsum inventory index")
                    })
                    .collect::<Result<Vec<_>>>()?;
                let sums = tree.hashes(&batch, algorithm)?;
                Message::Hash(sums.iter().map(|sum| sum.as_bytes().to_vec()).collect())
                    .send(&mut output)?;
                output.flush()?;
            }
            Message::Done => {
                Message::Done.send(&mut output)?;
                output.flush()?;
                return Ok(());
            }
            _ => bail!("unexpected xsum request"),
        }
    }
}
