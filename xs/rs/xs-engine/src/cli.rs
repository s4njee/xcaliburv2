//! The command line the MVP needs: archive bits, `-z`, `-j`, `-e`, `--rsync-path`,
//! `--server`, and the host:path split `parse_remote_spec` performs in C++.
//!
//! As `main.cpp`'s parser does, an option this program does not know is a usage
//! error; it is never silently ignored (the C++ has an explicit unsupported list
//! and an `unknown option` fallthrough). `-j/--jobs` is the worker budget: an
//! explicit value above one also permits splitting one large file into ranges.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};

use crate::protocol::Options;
use crate::rsync_options::{self, Info, Topic};

#[derive(Clone, Debug, Default)]
pub struct Cli {
    /// `--contimeout` or `--password-file`, which rsync refuses without a daemon address.
    pub daemon_only: Option<String>,
    /// `--stderr=all`: informational lines go to stderr too.
    pub all_to_stderr: bool,
    /// Why rsync itself must run this command line (`rsync_options::left_to_rsync`).
    pub left_to_rsync: Option<&'static str>,
    /// `--read-batch`: its one path is a destination, not something to list.
    pub read_batch: bool,
    /// `--old-args`: the remote shell splits remote paths, which only rsync's way of passing
    /// them allows.
    pub old_args: bool,
    /// `-M`/`--remote-option`: options for the remote program alone.
    pub remote_options: Vec<OsString>,
    /// `-4` or `-6`, for the ssh this starts.
    pub ip_version: Option<u8>,
    /// `--stop-at` and `--stop-after`: when to stop, in seconds since 1970.
    pub stop_at: Option<i64>,
    /// `--iconv`: this side's charset and the far side's.
    pub iconv: Option<(Vec<u8>, Vec<u8>)>,
    /// `--info=help` or `--debug=help`: what to print instead of running.
    pub help_text: Option<String>,
    checksum_choice: crate::rsync_options::ChecksumChoice,
    /// `--compress-choice`, which decides about `-z` wherever it stands.
    compress_choice: Option<bool>,
    /// `--old-dirs`: `-r` with `--exclude='/*/*'`.
    old_dirs: bool,
    /// Every option name given, for a server to refuse the ones it cannot honour (`-M`).
    pub named: Vec<String>,
    /// `--suffix`, until it is known whether `--backup-dir` changes its default.
    backup_suffix: Option<Vec<u8>>,
    /// `-F`s seen: the first is `--filter='dir-merge /.rsync-filter'`, the next ones
    /// `--filter='- .rsync-filter'`, as rsync's.
    filter_files: u8,
    pub server: bool,
    pub receiver_sandbox: Option<std::path::PathBuf>,
    pub force_device: bool,
    pub no_verify: bool,
    pub options: Options,
    pub rsh: Option<OsString>,
    pub rsync_path: Option<OsString>,
    /// Parallel data lanes on an explicit xsh transfer.
    pub xsh_lanes: Option<usize>,
    pub files_from: Option<OsString>,
    /// A library run's `--files-from` list, given in memory (`api::Transfer::files`).
    pub files_from_content: Option<Vec<u8>>,
    /// `--files-from=HOST:PATH` or `:PATH`: the list is on the remote host, which reads it.
    pub files_from_remote: Option<(Vec<u8>, Vec<u8>)>,
    /// Filter input consumed while parsing. A fallback must get the same stdin.
    pub(crate) filter_stdin: Option<Vec<u8>>,
    pub paths: Vec<OsString>,
    /// `-v`'s count, or -1 with `-q`.
    pub verbose: i64,
    /// `-v`'s count even with `-q`: rsync's log file still gets `-v`'s totals.
    pub verbose_given: i64,
    pub quiet: bool,
    pub help: bool,
    pub version: bool,
    /// `--install HOST`: install a release on HOST instead of transferring.
    pub install: Option<OsString>,
    pub upgrade: bool,
    pub insecure_mirror: bool,
    /// `--direct` / `--no-direct`; unset leaves it to `direct` in the host's `[host.xs]` table.
    pub direct: Option<bool>,
    /// `--fallback` / `--no-fallback`; unset leaves it to `$XSYNC_FALLBACK`.
    pub fallback: Option<bool>,
    /// `--require-pq` / `--no-require-pq`: the connection must use a post-quantum key exchange,
    /// or fail (ssh's `KexAlgorithms`, xs-helper's XS_HELPER_REQUIRE_PQ). The environment
    /// fills this in when an explicit flag is absent.
    pub require_pq: Option<bool>,
    pub(crate) pq_defaults: Vec<crate::transport::PqRule>,
    recursive_setting: i8,
    relative_explicit: bool,
    dirs_explicit: bool,
    /// Which `--delete-WHEN` options were given: rsync allows one.
    delete_modes: u8,
    /// `--progress`, `-P`, `--info=progress2` or their negations; unset is on for a terminal.
    pub progress: Option<bool>,
    pub progress_mode: crate::progress::Mode,
    /// `-h` levels: 1 is units of 1000, 2 units of 1024.
    pub human: u8,
    /// `--no-h`: listing sizes as plain digits, not grouped with commas.
    pub human_ungrouped: bool,
    /// `--log-file` and `--log-file-format`, on the client only.
    pub log_file: Option<OsString>,
    pub log_file_format: Option<Vec<u8>>,
    /// `--watch`: after the first run, keep running as the source changes (watch.rs).
    pub watch: bool,
    /// `--watch-delay=SECONDS`: how long the source must be quiet before a run; unset is 1.
    pub watch_delay: Option<std::time::Duration>,
    /// `--watch-child[=FILE]`, internal: one run started by `--watch`, which does not watch.
    /// FILE names the directories to list (`watch::Batch`); without it the run is full.
    pub watch_child: bool,
    pub watch_batch: Option<OsString>,
}

impl Cli {
    fn archive(&mut self) {
        self.options.recursive = true;
        self.options.links = true;
        self.options.perms = true;
        self.options.times = true;
        self.options.group = true;
        self.options.owner = true;
        self.options.devices = true;
        self.options.specials = true;
    }

    /// The topics the log file shows: `-v`'s and `--info`'s, `-q` or not.
    pub fn log_info(&self) -> Info {
        let mut info = self.options.info;
        info.settle(self.verbose_given);
        info
    }

    fn set_progress(&mut self, on: bool, mode: crate::progress::Mode) {
        self.progress = Some(on);
        self.progress_mode = mode;
    }

    fn set_long(&mut self, name: &str, value: bool) {
        let on = value;
        match name {
            "archive" => {
                if on {
                    self.archive();
                }
            }
            "recursive" | "recursion" => {
                self.options.recursive = on;
                self.recursive_setting = if on { 1 } else { -1 };
            }
            "dirs" => {
                self.options.dir_requested = on;
                self.dirs_explicit = true;
            }
            "relative" => {
                self.options.relative = on;
                self.relative_explicit = true;
            }
            "from0" => {
                self.options.from0 = on;
                self.options.filters.from0 = on;
            }
            "links" => self.options.links = on,
            "copy-links" => self.options.copy_links = on,
            "safe-links" => self.options.safe_links = on,
            "copy-unsafe-links" => self.options.copy_unsafe_links = on,
            "copy-dirlinks" => self.options.copy_dirlinks = on,
            "keep-dirlinks" => self.options.keep_dirlinks = on,
            "munge-links" => self.options.munge_links = on,
            "perms" => self.options.perms = on,
            "times" => self.options.times = on,
            "omit-dir-times" => self.options.omit_dir_times = on,
            "omit-link-times" => self.options.omit_link_times = on,
            "group" => self.options.group = on,
            "owner" => self.options.owner = on,
            "devices" => self.options.devices = on,
            "specials" => self.options.specials = on,
            "copy-devices" => self.options.copy_devices = on,
            "write-devices" => self.options.write_devices = on,
            "compress" => self.options.compress = on,
            "auto-compress" => self.options.auto_compress = on,
            "numeric-ids" => self.options.numeric_ids = on,
            "hard-links" => self.options.hard_links = on,
            "xattrs" | "X" => {
                if on {
                    self.options.xattrs = (self.options.xattrs + 1).min(2);
                } else {
                    self.options.xattrs = 0;
                }
            }
            "acls" => {
                self.options.acls = on;
                if on {
                    self.options.perms = true;
                }
            }
            "progress" => self.set_progress(on, crate::progress::Mode::Display),
            "stats" => self.options.info.set(Topic::Stats, if on { 2 } else { 0 }),
            "human-readable" | "h" => {
                self.human = if on { self.human.saturating_add(1) } else { 0 };
                self.human_ungrouped = !on;
            }
            "list-only" => self.options.list_only = on,
            "dry-run" => self.options.dry_run = on,
            "inplace" => self.options.inplace = on,
            "partial" => self.options.partial = on,
            "delay-updates" => self.options.delay_updates = on,
            "backup" => self.options.backup = on,
            "remove-source-files" => self.options.remove_source = on,
            "append" => self.options.append = u8::from(on),
            "append-verify" => self.options.append = if on { 2 } else { 0 },
            "mkpath" => self.options.mkpath = on,
            "prune-empty-dirs" => self.options.prune_empty = on,
            "whole-file" | "W" => self.options.whole_file = on,
            "ignore-times" => self.options.ignore_times = on,
            "8-bit-output" => self.options.raw_names = on,
            "local-peer" => self.options.local_peer = on,
            "object-store" => self.options.object_store = on,
            // Accepted no-ops that C++ also accepts: their behaviour is intrinsic
            // to this engine, so there is nothing to switch off.
            "fallback" => self.fallback = Some(on),
            "require-pq" => self.require_pq = Some(on),
            "update" => self.options.update = on,
            "checksum" => self.options.checksum = on,
            "size-only" => self.options.size_only = on,
            "ignore-existing" => self.options.ignore_existing = on,
            "existing" | "ignore-non-existing" => self.options.existing = on,
            "one-file-system" => self.options.one_fs = if on { self.options.one_fs.saturating_add(1) } else { 0 },
            "force" => self.options.force = on,
            "ignore-errors" => self.options.ignore_errors = on,
            "delete" => self.options.del = on,
            "delete-excluded" => {
                self.options.delete_excluded = on;
                self.options.del |= on;
            }
            "del" | "delete-during" | "delete-before" | "delete-delay" | "delete-after" => {
                self.options.del = on;
                if on {
                    self.delete_modes |= match name {
                        "delete-before" => 1,
                        "delete-delay" => 4,
                        "delete-after" => 8,
                        _ => 2,
                    };
                    self.options.delete_before = name == "delete-before";
                    self.options.delete_after = name == "delete-after";
                    self.options.delete_delay = name == "delete-delay";
                }
            }
            "open-noatime" => self.options.open_noatime = on,
            "sparse" | "S" => self.options.sparse = on,
            "fuzzy" => self.options.fuzzy = if on { self.options.fuzzy.saturating_add(1).min(2) } else { 0 },
            "super" => self.options.super_user = Some(on),
            "fake-super" => self.options.fake_super = on,
            "implied-dirs" => self.options.no_implied_dirs = !on,
            "ignore-missing-args" => self.options.missing_args = u8::from(on),
            "delete-missing-args" => self.options.missing_args = if on { 2 } else { 0 },
            "old-dirs" => self.old_dirs = on,
            "old-args" => self.old_args = on,
            "fsync" => self.options.fsync = on,
            "preallocate" => self.options.preallocate = on,
            "journal" => self.options.journal = on,
            "dest-index" => self.options.dest_index = on,
            "watch" => self.watch = on,
            "direct" => {
                self.direct = Some(on);
                self.options.direct = on;
            }
            "executability" => self.options.executability = on,
            "atimes" | "U" => {
                if !on {
                    self.options.atimes = 0;
                } else {
                    self.options.atimes = self.options.atimes.saturating_add(1);
                    if self.options.atimes > 1 {
                        self.options.open_noatime = true;
                    }
                }
            }
            "secluded-args" | "blocking-io" | "motd" | "clone" | "atomic" => {}
            _ => {}
        }
    }

    /// The rsync options with a value that `rsync_options` reads.
    fn valued(&mut self, name: &str, value: OsString) -> Result<(), String> {
        match name {
            "max-alloc" => rsync_options::max_alloc(&value)?,
            "outbuf" => rsync_options::outbuf(&value)?,
            "stderr" => self.all_to_stderr = rsync_options::stderr_mode(&value)?,
            "block-size" => self.options.block_size = rsync_options::block_size(&value)?,
            "checksum-choice" => self.checksum_choice = rsync_options::checksum_choice(&value)?,
            "compress-choice" => self.compress_choice = Some(rsync_options::compresses(&value)?),
            // Which seed the block checksums use shows nowhere: xs picks one for each run.
            "checksum-seed" => {
                rsync_options::integer(name, &value)?;
            }
            // xs speaks its own protocol, or runs rsync with the arguments as given.
            "protocol" => {
                let version = rsync_options::integer(name, &value)?;
                if !(20..=40).contains(&version) {
                    return Err(BAD_PROTOCOL.into());
                }
            }
            "stop-after" => self.stop_at = Some(rsync_options::stop_after(&value, now())?),
            "stop-at" => self.stop_at = Some(rsync_options::stop_at(&value, now())?),
            "usermap" | "groupmap" => {
                let ownership = &mut self.options.ownership;
                let (map, chown) = if name == "usermap" {
                    (&mut ownership.user_map, ownership.user_set)
                } else {
                    (&mut ownership.group_map, ownership.group_set)
                };
                if chown {
                    return Err(format!("--{name} conflicts with prior --chown."));
                }
                if map.is_some() {
                    return Err(format!("You can only specify --{name} once."));
                }
                crate::idmap::check_map(name, value.as_bytes())?;
                *map = Some(value.into_vec());
                // As rsync's: a map asks for the owner or the group by itself.
                if name == "usermap" {
                    self.options.owner = true;
                } else {
                    self.options.group = true;
                }
            }
            "remote-option" => self.remote_options.push(rsync_options::remote_option(value)?),
            "iconv" => self.iconv = rsync_options::iconv(&value),
            "info" => {
                let value = text(&value);
                match self.options.info.parse_info(&value) {
                    Err(help) if help == rsync_options::HELP => self.help_text = Some(rsync_options::info_help()),
                    result => result?,
                }
                if self.options.info.given(Topic::Progress) {
                    match self.options.info.at(Topic::Progress) {
                        0 => self.progress = Some(false),
                        1 => self.set_progress(true, crate::progress::Mode::Display),
                        _ => self.set_progress(true, crate::progress::Mode::Progress2),
                    }
                }
            }
            "debug" => match self.options.info.parse_debug(&text(&value)) {
                Err(help) if help == rsync_options::HELP => self.help_text = Some(rsync_options::debug_help()),
                result => result?,
            },
            // Read by an rsync daemon only.
            "early-input" => {}
            _ => {
                self.left_to_rsync = rsync_options::left_to_rsync(name);
                self.read_batch |= name == "read-batch";
            }
        }
        Ok(())
    }

    fn set_jobs(&mut self, value: &OsStr) -> Result<(), String> {
        let text = text(value);
        self.options.jobs = text.parse().map_err(|_| "--jobs requires an integer".to_string())?;
        Ok(())
    }
}

/// rsync's own answer on Linux, which cannot set a creation time.
const NO_CRTIMES: &str = "This rsync does not support --crtimes (-N)";
/// rsync's answer to a `--protocol` it cannot speak; its exit code is 2.
pub const BAD_PROTOCOL: &str = "protocol version mismatch -- is your shell clean?";

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_secs() as i64)
}

/// The exit code of an argument error, by its message: rsync's 11 for a file it cannot
/// read, 4 for a checksum or compression it does not have, 2 for a protocol, else 1.
pub fn error_code(message: &str) -> i32 {
    if message.starts_with(OPEN_FAILED) {
        11
    } else if [rsync_options::UNKNOWN_CHECKSUM, rsync_options::UNKNOWN_COMPRESS, rsync_options::BAD_CHECKSUM_CHOICE]
        .iter()
        .any(|start| message.starts_with(start))
    {
        4
    } else if message == BAD_PROTOCOL {
        2
    } else {
        1
    }
}

/// The start of an argument error that is rsync's "error in file IO" (11), not a syntax error.
pub const OPEN_FAILED: &str = "failed to open ";

/// rsync's rules for `-b`: `--backup-dir` implies it and makes the suffix empty unless one
/// is given; without a directory the suffix may be neither empty nor hold a slash, directory
/// times are left alone, and `--delete` keeps earlier backups with a protect rule. A relative
/// backup directory, which is inside the destination, is protected too: xs deletes after
/// every file is in place, so the directory this run fills would otherwise go.
fn backup_options(options: &mut Options, suffix: Option<Vec<u8>>) -> Result<(), String> {
    if options.backup_dir.is_some() {
        options.backup = true;
    }
    options.backup_suffix = suffix.unwrap_or_else(|| if options.backup_dir.is_some() { Vec::new() } else { b"~".to_vec() });
    if options.backup_suffix.contains(&b'/') {
        return Err(format!("--suffix cannot contain slashes: {}", String::from_utf8_lossy(&options.backup_suffix)));
    }
    if options.backup_suffix.is_empty() {
        match &options.backup_dir {
            None => return Err("--suffix cannot be empty without a --backup-dir".into()),
            Some(dir) if dir.components().all(|part| part == std::path::Component::CurDir) => {
                return Err("--suffix cannot be empty when --backup-dir is the same as the dest dir".into());
            }
            Some(_) => {}
        }
    }
    if !options.backup {
        return Ok(());
    }
    // Backups beside the files change their directories as the run goes: rsync leaves
    // directory times alone then, as -O does.
    if options.backup_dir.is_none() {
        options.omit_dir_times = true;
    }
    match &options.backup_dir {
        None if options.del && !options.delete_excluded => {
            let mut rule = b"P *".to_vec();
            rule.extend_from_slice(&options.backup_suffix);
            options.filters.add_filter(&rule)?;
        }
        Some(dir) if options.del && dir.is_relative() && !dir.starts_with("..") => {
            let mut rule = b"P /".to_vec();
            rule.extend_from_slice(dir.as_os_str().as_bytes());
            if !rule.ends_with(b"/") {
                rule.push(b'/');
            }
            options.filters.add_filter(&rule)?;
        }
        _ => {}
    }
    Ok(())
}

/// `Options::alt_dest`'s options, from 1.
pub const ALT_DESTS: [&str; 3] = ["link-dest", "compare-dest", "copy-dest"];

/// rsync's rules for the destination layout options (P1-11): `--append` writes in place and
/// needs the prefix `-W` turns off, so neither it nor `--inplace` goes with `--delay-updates`
/// or `--partial-dir`; a partial
/// directory implies `--partial`; and a relative one, or `--delay-updates`' `.~tmp~`, is left
/// out of the transfer by a perishable rule after every other.
fn layout_options(options: &mut Options) -> Result<(), String> {
    let partial_dir = options.partial_dir.take().filter(|dir| !dir.is_empty() && dir.as_slice() != b".");
    let writes_in_place = if options.append != 0 { Some("append") } else { options.inplace.then_some("inplace") };
    if let Some(name) = writes_in_place {
        if options.delay_updates {
            return Err(format!("--{name} cannot be used with --delay-updates"));
        }
        if partial_dir.is_some() {
            return Err(format!("--{name} cannot be used with --partial-dir"));
        }
    }
    if options.append != 0 {
        if options.whole_file {
            return Err("--append cannot be used with --whole-file".into());
        }
        options.inplace = true;
    }
    let excluded = partial_dir.as_deref().or(options.delay_updates.then_some(&b".~tmp~"[..]));
    if let Some(dir) = excluded.filter(|dir| !dir.starts_with(b"/")) {
        let mut rule = b"-p ".to_vec();
        rule.extend_from_slice(dir.strip_suffix(b"/").unwrap_or(dir));
        rule.push(b'/');
        options.filters.add_filter(&rule)?;
    }
    if partial_dir.is_some() {
        options.partial = true;
    }
    options.partial_dir = partial_dir;
    Ok(())
}

/// Whether this program runs under rsync's name (a link called `rsync`). xs's own additions to
/// the output (UX-U1, U4, U33, U44) are left out then, so that scripts see what rsync prints.
pub fn as_rsync() -> bool {
    std::env::args_os()
        .next()
        .and_then(|arg0| std::path::Path::new(&arg0).file_name().map(|name| name == "rsync"))
        .unwrap_or(false)
}

/// rsync's long options, for suggestions: each is offered only if the parser takes it.
const RSYNC_LONG: &[&str] = &[
    "verbose", "info", "debug", "stderr", "quiet", "no-motd", "checksum", "archive", "recursive", "relative",
    "no-implied-dirs", "backup", "backup-dir", "suffix", "update", "inplace", "append", "append-verify", "dirs",
    "old-dirs", "mkpath", "links", "copy-links", "copy-unsafe-links", "safe-links", "munge-links", "copy-dirlinks",
    "keep-dirlinks", "hard-links", "perms", "executability", "chmod", "acls", "xattrs", "owner", "group", "devices",
    "copy-devices", "write-devices", "specials", "times", "atimes", "open-noatime", "crtimes", "omit-dir-times",
    "omit-link-times", "super", "fake-super", "sparse", "preallocate", "dry-run", "whole-file", "checksum-choice",
    "one-file-system", "block-size", "rsh", "rsync-path", "existing", "ignore-existing", "remove-source-files", "del",
    "delete", "delete-before", "delete-during", "delete-delay", "delete-after", "delete-excluded",
    "ignore-missing-args", "delete-missing-args", "ignore-errors", "force", "max-delete", "max-size", "min-size",
    "max-alloc", "partial", "partial-dir", "delay-updates", "prune-empty-dirs", "numeric-ids", "usermap", "groupmap",
    "chown", "timeout", "contimeout", "ignore-times", "size-only", "modify-window", "temp-dir", "fuzzy",
    "compare-dest", "copy-dest", "link-dest", "compress", "compress-choice", "compress-level", "skip-compress",
    "cvs-exclude", "filter", "exclude", "exclude-from", "include", "include-from", "files-from", "from0",
    "secluded-args", "protect-args", "copy-as", "address", "port", "sockopts", "blocking-io", "outbuf", "stats",
    "8-bit-output", "human-readable", "progress", "itemize-changes", "remote-option", "out-format", "log-file",
    "log-file-format", "password-file", "list-only", "bwlimit", "stop-after", "stop-at", "fsync", "write-batch",
    "only-write-batch", "read-batch", "protocol", "iconv", "checksum-seed", "ipv4", "ipv6", "version", "help",
];

/// Whether rsync has the option `--name` (one of its names, `no-` or alias).
pub fn known_to_rsync(name: &str) -> bool {
    let known = |name: &str| RSYNC_LONG.contains(&name) || rsync_options::NO_EFFECT.contains(&name);
    let full = rsync_options::canonical(name);
    known(full) || full.strip_prefix("no-").is_some_and(|rest| known(rsync_options::canonical(rest)) || rest.len() == 1)
}

/// Whether `--name` takes its value from the next argument when it has none of its own.
pub fn takes_value(name: &str) -> bool {
    let missing = |error: String| error.ends_with("needs a value") || error.ends_with("missing argument");
    parse(vec![OsString::from(format!("--{name}"))]).err().is_some_and(missing)
}

/// The edit distance between two names, a swap of neighbours counting as one edit.
pub(crate) fn distance(a: &[u8], b: &[u8]) -> usize {
    let mut rows = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in rows.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in rows[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (rows[i - 1][j] + 1).min(rows[i][j - 1] + 1).min(rows[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(rows[i - 2][j - 2] + 1);
            }
            rows[i][j] = best;
        }
    }
    rows[a.len()][b.len()]
}

/// The option meant by an unknown `--name` (UX-U44): the nearest one the parser takes, within
/// two edits (one for short names), or the only one `name` begins. `extra` is more text to take
/// `--names` from, such as `--help`'s.
pub fn did_you_mean(name: &str, extra: &str) -> Option<String> {
    let (negated, bare) = match name.strip_prefix("no-") {
        Some(rest) => ("no-", rest),
        None => ("", name),
    };
    let mut names: Vec<String> = RSYNC_LONG.iter().map(|name| name.to_string()).collect();
    for word in extra.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-')) {
        if let Some(name) = word.strip_prefix("--").filter(|name| name.len() > 1) {
            names.push(name.to_string());
        }
    }
    names.sort();
    names.dedup();
    let known = |candidate: &str| {
        let option = format!("--{negated}{candidate}");
        match parse([option.as_str(), "src", "dst"].iter().map(OsString::from).collect()) {
            Ok(_) => true,
            Err(error) => !error.contains("unknown option") && error != NO_CRTIMES,
        }
    };
    let most = if bare.len() <= 4 { 1 } else { 2 };
    let mut best: Option<(usize, &String)> = None;
    for candidate in &names {
        let edits = distance(bare.as_bytes(), candidate.as_bytes());
        if edits <= most && best.is_none_or(|(least, _)| edits < least) && known(candidate) {
            best = Some((edits, candidate));
        }
    }
    if best.is_none() && bare.len() >= 3 {
        let mut starts = names.iter().filter(|candidate| candidate.starts_with(bare) && known(candidate));
        if let (Some(only), None) = (starts.next(), starts.next()) {
            best = Some((0, only));
        }
    }
    best.map(|(_, candidate)| format!("--{negated}{candidate}"))
}

fn text(arg: &OsStr) -> String {
    arg.to_string_lossy().into_owned()
}

pub fn parse(args: Vec<OsString>) -> Result<Cli, String> {
    let mut cli = Cli::default();
    let mut iter = args.into_iter().peekable();
    let mut rest = false;
    let mut compression_none = false;
    while let Some(arg) = iter.next() {
        let s = text(&arg);
        if rest {
            cli.paths.push(arg);
            continue;
        }
        if s == "--" {
            rest = true;
            continue;
        }
        if s == "--server" {
            cli.server = true;
            continue;
        }
        if s == "--browse" {
            // `xs-rs --browse` alone is served before parsing (lib.rs `main`).
            return Err("--browse takes no other options or paths".into());
        }
        if s == "--help" {
            cli.help = true;
            continue;
        }
        if s == "--version" {
            cli.version = true;
            continue;
        }
        if let Some(long) = s.strip_prefix("--") {
            let (name, inline) = match long.split_once('=') {
                Some((name, _)) => {
                    let value = arg.as_bytes().splitn(2, |&byte| byte == b'=').nth(1).unwrap();
                    (name, Some(OsStr::from_bytes(value).to_owned()))
                }
                None => (long, None),
            };
            let name = rsync_options::canonical(name);
            cli.named.push(name.to_string());
            if inline.is_none() && rsync_options::NO_EFFECT.contains(&name) {
                continue;
            }
            // The options below with a value: `=VALUE`, or the next argument.
            if matches!(
                name,
                "max-alloc"
                    | "outbuf"
                    | "stderr"
                    | "block-size"
                    | "checksum-choice"
                    | "checksum-seed"
                    | "stop-after"
                    | "stop-at"
                    | "usermap"
                    | "groupmap"
                    | "remote-option"
                    | "iconv"
                    | "debug"
                    | "protocol"
                    | "copy-as"
                    | "early-input"
                    | "write-batch"
                    | "only-write-batch"
                    | "read-batch"
                    | "compress-choice"
                    | "info"
            ) {
                let value = match inline {
                    Some(value) => value,
                    None => iter.next().ok_or_else(|| format!("--{name}: missing argument"))?,
                };
                cli.valued(name, value)?;
                continue;
            }
            match name {
                "no-bwlimit" => cli.options.bwlimit = 0,
                "no-timeout" => cli.options.timeout = 0,
                "no-contimeout" => cli.daemon_only = None,
                "no-iconv" => cli.iconv = None,
                "msgs2stderr" => cli.all_to_stderr = true,
                "no-msgs2stderr" => cli.all_to_stderr = false,
                "ipv4" => cli.ip_version = Some(4),
                "ipv6" => cli.ip_version = Some(6),
                // rsync's older zlib streams; xs compresses with zstd whichever is asked for.
                "new-compress" | "old-compress" => {
                    cli.options.compress = true;
                    compression_none = false;
                }
                _ => {}
            }
            if matches!(
                name,
                "no-bwlimit"
                    | "no-timeout"
                    | "no-contimeout"
                    | "no-iconv"
                    | "msgs2stderr"
                    | "no-msgs2stderr"
                    | "ipv4"
                    | "ipv6"
                    | "new-compress"
                    | "old-compress"
            ) {
                continue;
            }
            // For an rsync daemon, which xs leaves to rsync with the arguments as given. Over
            // a remote shell rsync ignores them, and so does xs.
            if matches!(name, "port" | "address" | "sockopts" | "contimeout" | "password-file") {
                if inline.is_none() {
                    iter.next().ok_or_else(|| format!("--{name} needs a value"))?;
                }
                if matches!(name, "contimeout" | "password-file") {
                    cli.daemon_only = Some(name.to_string());
                }
                continue;
            }
            if inline.is_none() && matches!(name, "force-device" | "no-verify") {
                if name == "force-device" {
                    cli.force_device = true;
                } else {
                    cli.no_verify = true;
                }
                continue;
            }
            if name == "jobs" {
                let value = match inline {
                    Some(value) => value,
                    None => iter.next().ok_or_else(|| "--jobs needs a value".to_string())?,
                };
                cli.set_jobs(&value)?;
                continue;
            }
            if matches!(name, "rsh" | "rsync-path" | "receiver-sandbox") {
                let value = match inline {
                    Some(value) => value,
                    None => iter.next().ok_or_else(|| format!("--{name} needs a value"))?,
                };
                match name {
                    "rsh" => cli.rsh = Some(value),
                    "rsync-path" => cli.rsync_path = Some(value),
                    _ if !value.is_empty() => cli.receiver_sandbox = Some(value.into()),
                    _ => return Err("--receiver-sandbox needs a directory".into()),
                }
                continue;
            }
            if name == "chown" {
                let value = match inline {
                    Some(value) => value,
                    None => iter.next().ok_or_else(|| "--chown needs a value".to_string())?,
                };
                let text = value.as_bytes();
                let colon = text.iter().position(|&byte| byte == b':');
                let user = &text[..colon.unwrap_or(text.len())];
                let group = colon.map(|at| &text[at + 1..]).unwrap_or(&[]);
                let ownership = &mut cli.options.ownership;
                for (kind, name, map, given, out) in [
                    ("user", user, &ownership.user_map, &mut ownership.user_set, &mut ownership.user),
                    ("group", group, &ownership.group_map, &mut ownership.group_set, &mut ownership.group),
                ] {
                    if name.is_empty() {
                        continue;
                    }
                    if map.is_some() {
                        return Err(format!("--chown conflicts with prior --{kind}map."));
                    }
                    if *given {
                        return Err(format!("You can only specify a {kind}-affecting --chown once."));
                    }
                    // rsync makes it the map `*:NAME`, in which a comma starts another rule.
                    if name.contains(&b',') {
                        let rest = name.splitn(2, |&byte| byte == b',').nth(1).unwrap_or_default();
                        return Err(format!("No colon found in --{kind}map: {}", String::from_utf8_lossy(rest)));
                    }
                    *out = name.to_vec();
                    *given = true;
                }
                cli.options.owner |= !user.is_empty();
                cli.options.group |= !group.is_empty();
                continue;
            }
            if matches!(name, "backup-dir" | "suffix") {
                let value = match inline {
                    Some(value) => value,
                    None => iter.next().ok_or_else(|| format!("--{name} needs a value"))?,
                };
                if name == "suffix" {
                    cli.backup_suffix = Some(value.into_vec());
                } else {
                    cli.options.backup_dir = Some(std::path::PathBuf::from(value));
                }
                continue;
            }
            if matches!(name, "temp-dir" | "partial-dir") {
                let value = match inline {
                    Some(value) => value,
                    None => iter.next().ok_or_else(|| format!("--{name} needs a value"))?,
                };
                if name == "temp-dir" {
                    cli.options.temp_dir = Some(std::path::PathBuf::from(value));
                } else {
                    cli.options.partial_dir = Some(value.into_vec());
                }
                continue;
            }
            if matches!(name, "bwlimit" | "timeout" | "max-size" | "min-size") {
                let value = match inline {
                    Some(value) => value,
                    None => iter.next().ok_or_else(|| format!("--{name} needs a value"))?,
                };
                let value = text(&value);
                match name {
                    "bwlimit" => cli.options.bwlimit = xs_wire::io_control::parse_rate(&value)?,
                    "timeout" => cli.options.timeout = rsync_options::integer(name, OsStr::new(&value))?.max(0) as u32,
                    "max-size" => cli.options.max_size = xs_wire::io_control::parse_size(&value, name)?,
                    _ => cli.options.min_size = xs_wire::io_control::parse_size(&value, name)?,
                }
                continue;
            }
            if name == "compress-level" {
                let value = match inline {
                    Some(value) => value,
                    None => iter.next().ok_or_else(|| "--compress-level needs a value".to_string())?,
                };
                cli.options.compress_level =
                    text(&value).parse().map_err(|_| "--compress-level requires an integer".to_string())?;
                cli.options.compress_level_explicit = true;
                cli.options.compress = true;
                continue;
            }
            if name == "skip-compress" {
                let value = match inline {
                    Some(value) => value,
                    None => iter.next().ok_or_else(|| "--skip-compress needs a value".to_string())?,
                };
                let list = value.as_bytes().to_vec();
                // rsync takes a malformed list too, and what it can of it; here the default stays.
                if xs_wire::Suffixes::default().assign(&list) {
                    cli.options.skip_compress = list;
                    cli.options.skip_compress_set = true;
                }
                continue;
            }
            if name == "log-file" || name == "log-file-format" {
                let value = match inline {
                    Some(value) => value,
                    None => iter.next().ok_or_else(|| format!("--{name} needs a value"))?,
                };
                if name == "log-file" {
                    cli.log_file = Some(value);
                } else {
                    cli.log_file_format = Some(value.as_bytes().to_vec());
                }
                continue;
            }
            if name == "out-format" {
                let value = match inline {
                    Some(value) => value,
                    None => iter.next().ok_or_else(|| format!("--{name} needs a value"))?,
                };
                cli.options.out_format = value.as_bytes().to_vec();
                cli.options.out_format_set = true;
                continue;
            }
            if name == "progress" {
                // rsync's flag, or the suite's --progress=WHEN (plan.md §5.2): auto leaves the
                // default, always is the flag, never turns it off, json writes the events.
                match inline.as_ref().map(|value| value.as_bytes()) {
                    None | Some(b"always") => cli.set_progress(true, crate::progress::Mode::Display),
                    Some(b"json") => cli.set_progress(true, crate::progress::Mode::Json),
                    Some(b"never") => cli.set_progress(false, crate::progress::Mode::Display),
                    Some(b"auto") => {}
                    Some(_) => return Err("--progress accepts auto, always, never or json".into()),
                }
                continue;
            }
            if name == "cvs-exclude" {
                cli.options.cvs_exclude = true;
                continue;
            }
            if matches!(name, "filter" | "exclude" | "include" | "include-from" | "exclude-from") {
                let value = match inline {
                    Some(value) => value,
                    None => iter.next().ok_or_else(|| format!("--{name} needs a value"))?,
                };
                let result = match name {
                    "filter" => cli.options.filters.add_filter(value.as_bytes()),
                    "include-from" | "exclude-from" => {
                        use std::io::Read;
                        let content = if value == "-" {
                            let mut input = Vec::new();
                            std::io::stdin().lock().read_to_end(&mut input)
                                .map_err(|error| format!("--{name}: {error}"))?;
                            cli.options.filters.read_patterns(&input, name == "include-from", cli.options.from0)?;
                            cli.filter_stdin.get_or_insert(input);
                            continue;
                        } else {
                            std::fs::read(&value).map_err(|error| {
                                let kind = if name == "include-from" { "include" } else { "exclude" };
                                let error = crate::errors::describe(&error);
                                format!("{OPEN_FAILED}{kind} file {}: {error}", value.to_string_lossy())
                            })?
                        };
                        cli.options.filters.read_patterns(&content, name == "include-from", cli.options.from0)
                    }
                    "include" => {
                        let _ = cli.options.filters.add_old_style(value.as_bytes(), true);
                        Ok(())
                    }
                    _ => {
                        let _ = cli.options.filters.add_old_style(value.as_bytes(), false);
                        Ok(())
                    }
                };
                result?;
                continue;
            }
            if name == "install" {
                let value = match inline {
                    Some(value) => value,
                    None => iter.next().ok_or_else(|| "--install needs a host".to_string())?,
                };
                cli.install = Some(value);
                continue;
            }
            if name == "upgrade" && inline.is_none() {
                cli.upgrade = true;
                continue;
            }
            if name == "insecure-mirror" && inline.is_none() {
                cli.insecure_mirror = true;
                continue;
            }
            if name == "watch-delay" {
                let value = match inline {
                    Some(value) => value,
                    None => iter.next().ok_or_else(|| "--watch-delay needs a value".to_string())?,
                };
                let seconds: f64 = text(&value).parse().map_err(|_| "--watch-delay needs a number of seconds".to_string())?;
                if !(0.0..=3600.0).contains(&seconds) {
                    return Err("--watch-delay must be between 0 and 3600 seconds".into());
                }
                cli.watch_delay = Some(std::time::Duration::from_secs_f64(seconds));
                continue;
            }
            if name == "direct-port" {
                let value = match inline {
                    Some(value) => value,
                    None => iter.next().ok_or_else(|| "--direct-port needs a value".to_string())?,
                };
                cli.options.direct_port = text(&value).parse().map_err(|_| "--direct-port needs a port number".to_string())?;
                cli.direct = Some(true);
                cli.options.direct = true;
                continue;
            }
            if name == "lanes" {
                let value = match inline {
                    Some(value) => value,
                    None => iter.next().ok_or_else(|| "--lanes needs a value".to_string())?,
                };
                let count = text(&value).parse::<usize>().ok().filter(|&count| count <= 16)
                    .ok_or_else(|| "--lanes needs a number from 0 to 16".to_string())?;
                cli.xsh_lanes = Some(count);
                continue;
            }
            if name == "watch-child" {
                // Only ever written by `--watch` itself, as `--watch-child` or `--watch-child=FILE`.
                cli.watch_child = true;
                cli.watch_batch = inline;
                continue;
            }
            if name == "max-delete" || name == "modify-window" {
                let value = match inline {
                    Some(value) => value,
                    None => iter.next().ok_or_else(|| format!("--{name} needs a value"))?,
                };
                let number = rsync_options::integer(name, &value)?;
                if name == "max-delete" {
                    // rsync's -1 deletes nothing and says what it would have, as 0 does.
                    cli.options.max_delete = number.max(0);
                } else {
                    cli.options.modify_window = number;
                }
                continue;
            }
            if name == "files-from" {
                let value = match inline {
                    Some(value) => value,
                    None => iter.next().ok_or_else(|| "--files-from needs a value".to_string())?,
                };
                cli.files_from = Some(value);
                cli.options.files_from_set = true;
                continue;
            }
            // Options xs itself supports but this port does not implement yet are
            // refused rather than silently doing something else.
            if let Some(kind) = ALT_DESTS.iter().position(|alt| *alt == name) {
                let value = match inline {
                    Some(value) => value,
                    None => iter.next().ok_or_else(|| format!("--{name} needs a directory"))?,
                };
                let kind = kind as u8 + 1;
                let options = &mut cli.options;
                if options.alt_dest != 0 && options.alt_dest != kind {
                    let first = ALT_DESTS[usize::from(options.alt_dest - 1)];
                    return Err(format!("ERROR: the --{name} option conflicts with the --{first} option"));
                }
                if options.alt_dirs.len() == xs_wire::config::MAX_LINK_DEST as usize {
                    return Err(format!("ERROR: at most {} --{name} args may be specified", xs_wire::config::MAX_LINK_DEST));
                }
                options.alt_dest = kind;
                options.alt_dirs.push(std::path::PathBuf::from(value));
                continue;
            }
            if name == "chmod" {
                let value = match inline {
                    Some(value) => value,
                    None => iter.next().ok_or_else(|| "--chmod needs a value".to_string())?,
                };
                if !crate::perms::parse(&value.to_string_lossy(), &mut cli.options.chmod_rules) {
                    return Err(format!("Invalid argument passed to --chmod ({})", value.to_string_lossy()));
                }
                continue;
            }
            if matches!(name, "crtimes" | "no-crtimes" | "N") {
                if name != "no-crtimes" && !crate::ffi::HAS_CRTIMES {
                    return Err(NO_CRTIMES.into());
                }
                cli.options.crtimes = name != "no-crtimes";
                continue;
            }
            if let Some(value) = &inline {
                if name != "no-progress" {
                    return Err(format!("--{name}={}: option does not take an argument", value.to_string_lossy()));
                }
            }
            let (base, on) = match name.strip_prefix("no-") {
                Some(base) => (base, false),
                None => (name, true),
            };
            match base {
                "verbose" => {
                    if on {
                        cli.verbose += 1;
                    } else {
                        cli.verbose = 0;
                    }
                }
                "quiet" => cli.quiet = on,
                "itemize-changes" => {
                    if on {
                        cli.options.itemize_level += 1;
                    } else {
                        cli.options.itemize_level = 0;
                    }
                }
                "progress" => cli.set_progress(on, crate::progress::Mode::Display),
                "D" => {
                    cli.options.devices = on;
                    cli.options.specials = on;
                }
                "R" | "relative" => {
                    cli.options.relative = on;
                    cli.relative_explicit = true;
                }
                // What xs does anyway may be asked for; the other way it has not (XS-N3).
                "atomic" if !on => {
                    return Err("--no-atomic: xs puts a file in place whole; --inplace writes over the old one".into());
                }
                "clone" if on => return Err("--clone: xs copies the data and makes no clones".into()),
                // `set_long` owns every other boolean and documented no-op.
                "archive"
                | "recursive"
                | "recursion"
                | "dirs"
                | "links"
                | "copy-links"
                | "safe-links"
                | "copy-unsafe-links"
                | "copy-dirlinks"
                | "keep-dirlinks"
                | "munge-links"
                | "perms"
                | "times"
                | "omit-dir-times"
                | "omit-link-times"
                | "group"
                | "owner"
                | "devices"
                | "specials"
                | "copy-devices"
                | "write-devices"
                | "compress"
                | "auto-compress"
                | "numeric-ids"
                | "hard-links"
                | "xattrs"
                | "X"
                | "acls"
                | "dry-run"
                | "inplace"
                | "delay-updates"
                | "backup"
                | "remove-source-files"
                | "append"
                | "append-verify"
                | "mkpath"
                | "prune-empty-dirs"
                | "partial"
                | "8-bit-output"
                | "local-peer"
                | "object-store"
                | "whole-file"
                | "W"
                | "S"
                | "ignore-times"
                | "secluded-args"
                | "fuzzy"
                | "super"
                | "fake-super"
                | "implied-dirs"
                | "ignore-missing-args"
                | "delete-missing-args"
                | "old-dirs"
                | "old-args"
                | "blocking-io"
                | "open-noatime"
                | "sparse"
                | "fsync"
                | "preallocate"
                | "journal"
                | "dest-index"
                | "watch"
                | "direct"
                | "require-pq"
                | "executability"
                | "atimes"
                | "U"
                | "motd"
                | "clone"
                | "atomic"
                | "fallback"
                | "from0"
                | "update"
                | "checksum"
                | "size-only"
                | "ignore-existing"
                | "existing"
                | "one-file-system"
                | "force"
                | "ignore-errors"
                | "delete"
                | "del"
                | "delete-during"
                | "delete-before"
                | "delete-delay"
                | "delete-after"
                | "delete-excluded"
                | "stats"
                | "list-only"
                | "human-readable" => cli.set_long(base, on),
                // `--no-h`, as rsync spells `--no-human-readable`; there is no `--h`.
                "h" if !on => cli.set_long(base, on),
                _ => return Err(format!("--{name}: unknown option")),
            }
            continue;
        }
        if s.len() > 1 && s.starts_with('-') {
            let bytes = arg.as_bytes();
            let mut index = 1;
            while index < bytes.len() {
                let ch = bytes[index] as char;
                index += 1;
                match ch {
                    'a' => cli.archive(),
                    'r' => {
                        cli.options.recursive = true;
                        cli.recursive_setting = 1;
                    }
                    'l' => cli.options.links = true,
                    'p' => cli.options.perms = true,
                    't' => cli.options.times = true,
                    'g' => cli.options.group = true,
                    'o' => cli.options.owner = true,
                    'D' => {
                        cli.options.devices = true;
                        cli.options.specials = true;
                    }
                    'd' => {
                        cli.options.dir_requested = true;
                        cli.dirs_explicit = true;
                    }
                    'R' => {
                        cli.options.relative = true;
                        cli.relative_explicit = true;
                    }
                    'L' => cli.options.copy_links = true,
                    'k' => cli.options.copy_dirlinks = true,
                    'K' => cli.options.keep_dirlinks = true,
                    'W' => cli.options.whole_file = true,
                    'I' => cli.options.ignore_times = true,
                    'C' => cli.options.cvs_exclude = true,
                    'F' => {
                        let rule: &[u8] = if cli.filter_files == 0 { b"dir-merge /.rsync-filter" } else { b"- .rsync-filter" };
                        cli.filter_files = cli.filter_files.saturating_add(1);
                        cli.options.filters.add_filter(rule)?;
                    }
                    '0' => cli.set_long("from0", true),
                    // -s (protect-args) is what xs-rs always does.
                    's' => {}
                    'u' => cli.options.update = true,
                    'E' => cli.options.executability = true,
                    'U' => cli.set_long("atimes", true),
                    'N' if crate::ffi::HAS_CRTIMES => cli.options.crtimes = true,
                    'N' => return Err(NO_CRTIMES.into()),
                    'c' => cli.options.checksum = true,
                    'x' => cli.options.one_fs = cli.options.one_fs.saturating_add(1),
                    'O' => cli.options.omit_dir_times = true,
                    'J' => cli.options.omit_link_times = true,
                    'S' => cli.options.sparse = true,
                    'm' => cli.options.prune_empty = true,
                    'A' => {
                        cli.options.acls = true;
                        cli.options.perms = true;
                    }
                    'X' => cli.options.xattrs = (cli.options.xattrs + 1).min(2),
                    'z' => cli.options.compress = true,
                    'H' => cli.options.hard_links = true,
                    'n' => cli.options.dry_run = true,
                    'i' => cli.options.itemize_level += 1,
                    '8' => cli.options.raw_names = true,
                    'P' => {
                        cli.options.partial = true;
                        cli.set_progress(true, crate::progress::Mode::Display);
                    }
                    'h' => {
                        cli.human = cli.human.saturating_add(1);
                        cli.human_ungrouped = false;
                    }
                    'q' => cli.quiet = true,
                    'v' => cli.verbose += 1,
                    'j' => {
                        let value = if index < bytes.len() {
                            let value = OsString::from_vec(bytes[index..].to_vec());
                            index = bytes.len();
                            value
                        } else {
                            iter.next().ok_or_else(|| "-j needs a value".to_string())?
                        };
                        cli.set_jobs(&value)?;
                    }
                    'e' => {
                        let value = if index < bytes.len() {
                            let value = OsString::from_vec(bytes[index..].to_vec());
                            index = bytes.len();
                            value
                        } else {
                            iter.next().ok_or_else(|| "-e needs a command".to_string())?
                        };
                        cli.rsh = Some(value);
                    }
                    'f' => {
                        let value = if index < bytes.len() {
                            let value = OsString::from_vec(bytes[index..].to_vec());
                            index = bytes.len();
                            value
                        } else {
                            iter.next().ok_or_else(|| "-f needs a rule".to_string())?
                        };
                        cli.options.filters.add_filter(value.as_bytes())?;
                    }
                    '4' => cli.ip_version = Some(4),
                    '6' => cli.ip_version = Some(6),
                    'V' => cli.version = true,
                    'T' => {
                        let value = if index < bytes.len() {
                            let value = OsString::from_vec(bytes[index..].to_vec());
                            index = bytes.len();
                            value
                        } else {
                            iter.next().ok_or_else(|| "-T needs a directory".to_string())?
                        };
                        cli.options.temp_dir = Some(std::path::PathBuf::from(value));
                    }
                    // rsync's -@ is --modify-window.
                    'B' | 'M' | '@' => {
                        let value = if index < bytes.len() {
                            // popt takes `-B=700` as well as `-B700`.
                            let start = if bytes[index] == b'=' { index + 1 } else { index };
                            let value = OsString::from_vec(bytes[start..].to_vec());
                            index = bytes.len();
                            value
                        } else {
                            iter.next().ok_or_else(|| format!("-{ch}: missing argument"))?
                        };
                        match ch {
                            'B' => cli.valued("block-size", value)?,
                            'M' => cli.valued("remote-option", value)?,
                            _ => cli.options.modify_window = rsync_options::integer("modify-window", &value)?,
                        }
                    }
                    'b' => cli.options.backup = true,
                    'y' => cli.set_long("fuzzy", true),
                    _ => return Err(format!("-{ch}: unknown option")),
                }
            }
            continue;
        }
        cli.paths.push(arg);
    }
    if let Some(compress) = cli.compress_choice {
        cli.options.compress = compress;
    }
    if compression_none {
        cli.options.compress = false;
    }
    if cli.checksum_choice.no_transfer {
        cli.options.whole_file = true;
    }
    if cli.options.checksum && cli.checksum_choice.no_checksum {
        return Err(format!("{}none", rsync_options::BAD_CHECKSUM_CHOICE));
    }
    if cli.old_dirs {
        cli.options.filters.add_filter(b"- /*/*")?;
        cli.options.recursive = true;
        cli.recursive_setting = 1;
    }
    // Only `%C` shows which checksum -c used: xs compares with XXH3-128 whatever the choice.
    let shows_checksum = |format: &Option<&[u8]>| format.is_some_and(|format| has_escape(format, b'C'));
    if cli.checksum_choice.other
        && [Some(cli.options.out_format.as_slice()), cli.log_file_format.as_deref()].iter().any(shows_checksum)
    {
        cli.left_to_rsync = Some("%C with this --checksum-choice is left to rsync");
    }
    if cli.iconv.is_none() && !cli.named.iter().any(|name| name.ends_with("iconv")) {
        cli.iconv = std::env::var_os("RSYNC_ICONV").and_then(|value| rsync_options::iconv(&value));
    }
    if cli.options.partial && cli.options.partial_dir.is_none() && !cli.server {
        cli.options.partial_dir = std::env::var_os("RSYNC_PARTIAL_DIR").filter(|dir| !dir.is_empty()).map(OsString::into_vec);
    }
    cli.old_args |= !cli.named.iter().any(|name| name.ends_with("old-args"))
        && std::env::var("RSYNC_OLD_ARGS").is_ok_and(|value| rsync_options::integer("", OsStr::new(&value)).is_ok_and(|n| n > 0));
    // -A implies -p however the options were ordered: rsync settles it after parsing, so
    // `-A --no-perms` still keeps permissions.
    if cli.options.acls {
        cli.options.perms = true;
    }
    // -C: rsync's CVS list and each directory's .cvsignore, after every other rule
    // (`add_cvs_option`), so an include given anywhere can keep a name.
    if cli.options.cvs_exclude {
        let _ = cli.options.filters.add_filter(b":C");
        let _ = cli.options.filters.add_filter(b"-C");
    }
    if cli.options.files_from_set {
        cli.options.recursive = cli.recursive_setting == 1;
        if !cli.relative_explicit {
            cli.options.relative = true;
        }
        if !cli.dirs_explicit {
            cli.options.dir_requested = true;
        }
    }
    let options = &cli.options;
    if options.del && !options.recursive && !options.dir_requested && !cli.server {
        return Err("--delete does not work without --recursive (-r) or --dirs (-d).".into());
    }
    backup_options(&mut cli.options, cli.backup_suffix.take())?;
    layout_options(&mut cli.options)?;
    if cli.delete_modes & cli.delete_modes.wrapping_sub(1) != 0 {
        return Err("You may not combine multiple --delete-WHEN options.".into());
    }
    if cli.install.is_some() && !cli.paths.is_empty() {
        return Err("--install takes a host and no paths".into());
    }
    if cli.upgrade && (cli.install.is_some() || cli.server || !cli.paths.is_empty()) {
        return Err("--upgrade takes no paths and runs separately from --install or --server".into());
    }
    if cli.insecure_mirror && cli.install.is_none() && !cli.upgrade {
        return Err("--insecure-mirror requires --install or --upgrade".into());
    }
    if cli.receiver_sandbox.is_some() && (!cli.server || cli.options.object_store || cli.install.is_some()) {
        return Err("--receiver-sandbox requires a filesystem --server".into());
    }
    // One path and no destination lists it, as rsync does; an explicit --list-only
    // ignores a destination given anyway.
    if !cli.server && cli.install.is_none() && cli.paths.len() == 1 {
        cli.options.list_only = true;
    } else if cli.options.list_only && !cli.server && cli.paths.len() > 1 {
        cli.paths.pop();
    }
    if cli.options.list_only && !cli.server && !cli.dirs_explicit && !cli.options.recursive {
        cli.options.dir_requested = true;
    }
    if cli.log_file.is_some() && !cli.server {
        let format = cli.log_file_format.clone().unwrap_or_else(|| b"%i %n%L".to_vec());
        cli.options.log_format = (!format.is_empty()).then_some(format);
    }
    // As rsync, -q wins over -v whichever comes first.
    cli.verbose_given = cli.verbose;
    if cli.quiet {
        cli.verbose = -1;
        cli.options.info = Info::default();
    } else {
        cli.options.info.settle(cli.verbose);
    }
    let itemized = cli.options.itemize_level > 0 || has_escape(&cli.options.out_format, b'i');
    cli.options.announce_created = cli.log_info().shows(Topic::Name, 1) || itemized;
    cli.options.configure_output();
    Ok(cli)
}

/// Whether `format` has the escape `%[-][width]letter`.
fn has_escape(format: &[u8], letter: u8) -> bool {
    let mut index = 0;
    while let Some(at) = format[index..].iter().position(|&byte| byte == b'%') {
        index += at + 1;
        while index < format.len() && (format[index] == b'-' || format[index] == b'\'' || format[index].is_ascii_digit()) {
            index += 1;
        }
        match format.get(index) {
            Some(&byte) if byte == letter => return true,
            Some(_) => index += 1,
            None => return false,
        }
    }
    false
}

#[derive(Clone, Debug)]
pub struct RemoteSpec {
    pub remote: bool,
    pub host: Vec<u8>,
    pub path: Vec<u8>,
    /// `iroh:ID/PATH` or `iroh:ID:PATH`: `host` is the peer's xs-helper ID, reached over iroh
    /// with `xs-helper connect` as the remote shell (F8).
    pub iroh: bool,
    /// `xsh:PEER/PATH` or `xsh:PEER:PATH`: an identity pinned in xsh's trust store.
    pub xsh: bool,
}

/// `iroh:` then the peer's ID, then `/PATH` (from the peer's home directory) or `:PATH` (as
/// ssh's `host:PATH`, so it may be absolute). Nothing after the ID is the home directory.
fn parse_key_address(rest: &[u8], xsh: bool) -> RemoteSpec {
    let split = rest.iter().position(|&b| b == b'/' || b == b':');
    let (id, path) = match split {
        Some(at) => (&rest[..at], &rest[at + 1..]),
        None => (rest, &[][..]),
    };
    let path = if path.is_empty() { b".".to_vec() } else { path.to_vec() };
    RemoteSpec { remote: true, host: id.to_vec(), path, iroh: !xsh, xsh }
}

/// `s3://BUCKET/PREFIX`: object storage (F12), which objstore.rs serves.
/// `host::module/path` or `rsync://host/module/path`: an rsync daemon.
pub fn daemon_address(arg: &OsStr) -> bool {
    let bytes = arg.as_bytes();
    if bytes.starts_with(b"rsync://") {
        return true;
    }
    // Past USER@ and a bracketed IPv6 host, whose colons are not the separator.
    let mut rest = match bytes.iter().position(|&b| matches!(b, b'@' | b':' | b'/')) {
        Some(at) if bytes[at] == b'@' => &bytes[at + 1..],
        _ => bytes,
    };
    if rest.starts_with(b"[") {
        let Some(end) = rest.iter().position(|&b| b == b']') else { return false };
        rest = &rest[end + 1..];
    }
    rest.iter().position(|&b| b == b':' || b == b'/').is_some_and(|i| rest[i..].starts_with(b"::"))
}

pub fn object_url(arg: &OsStr) -> bool {
    arg.as_bytes().starts_with(b"s3://")
}

pub fn parse_remote(arg: &OsStr) -> RemoteSpec {
    let bytes = arg.as_bytes();
    if object_url(arg) {
        return RemoteSpec { remote: true, host: Vec::new(), path: bytes.to_vec(), iroh: false, xsh: false };
    }
    if bytes.starts_with(b"rsync://") {
        return RemoteSpec { remote: true, host: Vec::new(), path: Vec::new(), iroh: false, xsh: false };
    }
    // An IPv6 host must be bracketed in host:path syntax. OpenSSH takes the host without brackets.
    let host_start = bytes.iter().position(|&b| matches!(b, b'@' | b'[' | b':' | b'/'))
        .filter(|&i| bytes[i] == b'@').map_or(0, |i| i + 1);
    if let Some(end) = bytes[host_start..].strip_prefix(b"[")
        .and_then(|address| address.windows(2).position(|part| part == b"]:"))
    {
        let end = host_start + 1 + end;
        let address = &bytes[host_start + 1..end];
        if address.contains(&b':') && !address.contains(&b'/') {
            let host = [&bytes[..host_start], address].concat();
            let path = &bytes[end + 2..];
            let path = if path.is_empty() { b"." } else { path };
            return RemoteSpec { remote: true, host, path: path.to_vec(), iroh: false, xsh: false };
        }
    }
    for (i, &ch) in bytes.iter().enumerate() {
        if ch == b'/' {
            break;
        }
        if ch == b':' {
            if i + 1 < bytes.len() && bytes[i + 1] == b':' {
                return RemoteSpec { remote: true, host: bytes[..i].to_vec(), path: bytes[i + 2..].to_vec(), iroh: false, xsh: false };
            }
            match &bytes[..i] {
                b"iroh" => return parse_key_address(&bytes[i + 1..], false),
                b"xsh" => return parse_key_address(&bytes[i + 1..], true),
                _ => {}
            }
            let mut path = bytes[i + 1..].to_vec();
            if path.is_empty() {
                path.push(b'.');
            }
            return RemoteSpec { remote: true, host: bytes[..i].to_vec(), path, iroh: false, xsh: false };
        }
    }
    RemoteSpec { remote: false, host: bytes.to_vec(), path: bytes.to_vec(), iroh: false, xsh: false }
}

pub fn split_words(command: &OsStr) -> Vec<OsString> {
    let bytes = command.as_bytes();
    let mut words = Vec::new();
    let mut word = Vec::new();
    let mut quote = 0u8;
    let mut present = false;
    let mut i = 0;
    while i < bytes.len() {
        let ch = bytes[i];
        i += 1;
        if ch == b'\\' && quote != b'\'' {
            if i == bytes.len() {
                break;
            }
            word.push(bytes[i]);
            present = true;
            i += 1;
        } else if quote != 0 {
            if ch == quote {
                quote = 0;
            } else {
                word.push(ch);
            }
        } else if ch == b'\'' || ch == b'"' {
            quote = ch;
            present = true;
        } else if matches!(ch, b' ' | b'\t' | b'\n') {
            if present {
                words.push(OsString::from_vec(std::mem::take(&mut word)));
                present = false;
            }
        } else {
            word.push(ch);
            present = true;
        }
    }
    if present {
        words.push(OsString::from_vec(word));
    }
    words
}

pub fn expand_home(path: &[u8]) -> Vec<u8> {
    if !path.starts_with(b"~") {
        return path.to_vec();
    }
    let slash = path.iter().position(|&b| b == b'/');
    let user = &path[1..slash.unwrap_or(path.len())];
    let home = if user.is_empty() {
        std::env::var_os("HOME").map(|v| v.into_vec()).unwrap_or_default()
    } else {
        // A user name lookup outside the MVP; leave it unchanged rather than guessing.
        return path.to_vec();
    };
    if home.is_empty() {
        return path.to_vec();
    }
    let mut out = home;
    if let Some(slash) = slash {
        out.extend_from_slice(&path[slash..]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    #[test]
    fn bracketed_ipv6_addresses_are_ssh_hosts() {
        for (arg, host, path) in [
            ("[fd00::5]:/tmp/tree", "fd00::5", "/tmp/tree"),
            ("user@[fe80::1%eth0]:tree", "user@fe80::1%eth0", "tree"),
            ("[::1]:", "::1", "."),
        ] {
            let spec = parse_remote(OsStr::new(arg));
            assert!(spec.remote && !spec.iroh, "{arg}");
            assert_eq!(spec.host, host.as_bytes(), "{arg}");
            assert_eq!(spec.path, path.as_bytes(), "{arg}");
        }
    }

    #[test]
    fn iroh_addresses_name_the_peer_and_a_path() {
        let spec = |text: &str| {
            let spec = parse_remote(OsStr::new(text));
            (spec.remote, spec.iroh, String::from_utf8(spec.host).unwrap(), String::from_utf8(spec.path).unwrap())
        };
        let r = |host: &str, path: &str| (true, true, host.to_string(), path.to_string());
        assert_eq!(spec("iroh:abc123/dst/"), r("abc123", "dst/"), "from the peer's home");
        assert_eq!(spec("iroh:abc123:/mnt/dst/"), r("abc123", "/mnt/dst/"), "as ssh's host:PATH");
        assert_eq!(spec("iroh:abc123:dst"), r("abc123", "dst"));
        assert_eq!(spec("iroh:abc123"), r("abc123", "."));
        assert_eq!(spec("iroh:abc123/"), r("abc123", "."));
        assert_eq!(spec("iroh:"), r("", "."), "no ID: refused when the run starts");
        // Anything else is as before.
        assert_eq!(spec("host:dst"), (true, false, "host".to_string(), "dst".to_string()));
        assert_eq!(spec("./iroh:x"), (false, false, "./iroh:x".to_string(), "./iroh:x".to_string()));
    }

    #[test]
    fn quiet_wins_over_verbose_and_the_log_keeps_its_own_format() {
        for order in [["-q", "-v"], ["-v", "-q"]] {
            let cli = parse(args(&[order[0], order[1], "src", "dst"])).unwrap();
            assert_eq!((cli.verbose, cli.verbose_given), (-1, 1), "{order:?}");
        }
        let cli = parse(args(&["--log-file=l", "src", "dst"])).unwrap();
        assert_eq!(cli.options.log_format.as_deref(), Some(&b"%i %n%L"[..]));
        assert!(!cli.options.announce_created);
        let cli = parse(args(&["--log-file=l", "--log-file-format=", "src", "dst"])).unwrap();
        assert_eq!(cli.options.log_format, None);
        for (option, announced) in [("-i", true), ("-v", true), ("--out-format=%-10i %n", true), ("--out-format=%n 100%%i", false)] {
            assert_eq!(parse(args(&[option, "src", "dst"])).unwrap().options.announce_created, announced, "{option}");
        }
    }

    #[test]
    fn jobs_is_a_wire_integer_in_every_spelling() {
        for value in ["-j4", "-aj4"] {
            assert_eq!(parse(args(&[value, "src", "dst"])).unwrap().options.jobs, 4);
        }
        assert_eq!(parse(args(&["-j", "7", "src", "dst"])).unwrap().options.jobs, 7);
        assert_eq!(parse(args(&["--jobs=2", "src", "dst"])).unwrap().options.jobs, 2);
        assert_eq!(parse(args(&["--jobs", "3", "src", "dst"])).unwrap().options.jobs, 3);
        assert_eq!(parse(args(&["-a", "src", "dst"])).unwrap().options.jobs, 0);
    }

    #[test]
    fn an_unknown_or_unsupported_option_is_refused() {
        for option in ["--bogus", "--bogus=1", "-Z"] {
            assert!(parse(args(&[option, "src", "dst"])).is_err(), "{option}");
        }
        for option in ["--archive=1", "--block-size=1G", "-Bx", "--timeout=3s", "--iconv", "--outbuf=x"] {
            assert!(parse(args(&[option])).is_err(), "{option}");
        }
        assert_eq!(parse(args(&["-aN", "src", "dst"])).is_ok(), crate::ffi::HAS_CRTIMES);
        assert!(parse(args(&["--jobs", "src", "dst"])).is_err());
    }

    #[test]
    fn rsyncs_spellings_reach_the_same_options() {
        let parsed = |args: &[&str]| parse(args.iter().chain(&["src", "dst"]).map(OsString::from).collect()).unwrap();
        let cli = parsed(&["-a", "--no-o", "--no-g", "--no-p", "--no-t", "--no-l", "--no-D"]);
        let o = &cli.options;
        assert!(o.recursive && !(o.owner || o.group || o.perms || o.times || o.links || o.devices || o.specials));
        let cli = parsed(&["-yy", "-B=1K", "-@2", "--delete-missing-args", "--no-i-d", "--super", "-4", "-M--fake-super"]);
        let o = &cli.options;
        assert_eq!((o.fuzzy, o.block_size, o.modify_window, o.missing_args), (2, 1024, 2, 2));
        assert!(o.no_implied_dirs && o.super_user == Some(true) && !o.fake_super);
        assert_eq!((cli.ip_version, cli.remote_options), (Some(4), vec![OsString::from("--fake-super")]));
        let cli = parsed(&["--old-dirs"]);
        assert!(cli.options.recursive);
        assert_eq!(cli.options.filters.to_strings(), [b"- /*/*".to_vec()]);
        assert!(parsed(&["--zc=lz4"]).options.compress && !parsed(&["-z", "--zc=none"]).options.compress);
        assert!(parsed(&["--cc=none"]).options.whole_file);
        assert!(parsed(&["--write-batch=b"]).left_to_rsync.is_some() && parsed(&["--copy-as", "me"]).left_to_rsync.is_some());
        assert!(parsed(&["--cc=md5", "--out-format=%C"]).left_to_rsync.is_some());
        assert_eq!(error_code(&parse(args(&["-c", "--cc=none", "a", "b"])).unwrap_err()), 4);
        assert_eq!(error_code(&parse(args(&["--protocol=5", "a", "b"])).unwrap_err()), 2);
        assert_eq!(
            parse(args(&["--usermap=1:2", "--chown=me", "a", "b"])).unwrap_err(),
            "--chown conflicts with prior --usermap."
        );
    }

    #[test]
    fn the_layout_options_follow_rsyncs_rules() {
        let parsed = |args: &[&str]| parse(args.iter().chain(&["src", "dst"]).map(OsString::from).collect());
        for (args, error) in [
            (&["--append", "--delay-updates"][..], "--append cannot be used with --delay-updates"),
            (&["--inplace", "--partial-dir=.p"], "--inplace cannot be used with --partial-dir"),
            (&["--append-verify", "--partial-dir", ".p"], "--append cannot be used with --partial-dir"),
            (&["-W", "--append"], "--append cannot be used with --whole-file"),
        ] {
            assert_eq!(parsed(args).err().as_deref(), Some(error), "{args:?}");
        }
        let cli = parsed(&["--append"]).unwrap();
        assert!(cli.options.append == 1 && cli.options.inplace);
        assert_eq!(parsed(&["--append-verify"]).unwrap().options.append, 2);
        let cli = parsed(&["--partial-dir=.p/", "-Tscratch"]).unwrap();
        assert!(cli.options.partial);
        assert_eq!(cli.options.partial_dir.as_deref(), Some(&b".p/"[..]));
        assert_eq!(cli.options.temp_dir.as_deref(), Some(std::path::Path::new("scratch")));
        assert_eq!(cli.options.filters.to_strings(), [b"-p .p/".to_vec()]);
        let cli = parsed(&["--delay-updates"]).unwrap();
        assert!(cli.options.delay_updates && !cli.options.partial);
        assert_eq!(cli.options.filters.to_strings(), [b"-p .~tmp~/".to_vec()]);
        assert!(parsed(&["--partial-dir=/var/tmp/p"]).unwrap().options.filters.to_strings().is_empty());
        assert_eq!(parsed(&["-T", "/tmp", "--partial-dir=."]).unwrap().options.partial_dir, None);
    }

    #[test]
    fn a_daemon_address_is_told_apart() {
        for (arg, daemon) in [
            ("host::mod/dst", true),
            ("user@host::mod", true),
            ("rsync://host/mod", true),
            ("[fe80::1]::mod", true),
            ("[fe80::1]:dst", false),
            ("user@[::1]:dst", false),
            ("host:dst", false),
            ("dir/a::b", false),
            ("plain", false),
        ] {
            assert_eq!(daemon_address(OsStr::new(arg)), daemon, "{arg}");
        }
    }

    #[test]
    fn backups_and_earlier_snapshots_follow_rsyncs_rules() {
        let parsed = |args: &[&str]| parse(args.iter().chain(&["src", "dst"]).map(OsString::from).collect());
        for (args, error) in [
            (
                &["--link-dest=a", "--compare-dest=b"][..],
                "ERROR: the --compare-dest option conflicts with the --link-dest option",
            ),
            (&["-b", "--suffix="], "--suffix cannot be empty without a --backup-dir"),
            (&["-b", "--suffix=a/b"], "--suffix cannot contain slashes: a/b"),
        ] {
            assert_eq!(parsed(args).err().as_deref(), Some(error), "{args:?}");
        }
        let many: Vec<String> = (0..21).map(|i| format!("--copy-dest=d{i}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        assert_eq!(parsed(&many).err().as_deref(), Some("ERROR: at most 20 --copy-dest args may be specified"));
        let cli = parsed(&["--link-dest", "../a", "--link-dest=/b"]).unwrap();
        assert_eq!((cli.options.alt_dest, cli.options.alt_dirs.len()), (1, 2));
        let cli = parsed(&["-rb", "--delete"]).unwrap();
        assert!(cli.options.backup && cli.options.omit_dir_times && cli.options.backup_suffix == b"~");
        assert_eq!(cli.options.filters.to_strings(), [b"P *~".to_vec()]);
        let cli = parsed(&["-r", "--backup-dir=old", "--delete"]).unwrap();
        assert!(cli.options.backup && !cli.options.omit_dir_times && cli.options.backup_suffix.is_empty());
        assert_eq!(cli.options.filters.to_strings(), [b"P /old/".to_vec()]);
        assert!(parsed(&["-r", "--backup-dir=/var/old", "--delete"]).unwrap().options.filters.to_strings().is_empty());
        assert!(!parsed(&["--suffix=.x"]).unwrap().options.backup);
    }

    #[test]
    fn what_xs_cannot_do_is_refused() {
        for (args, word) in [(["--no-atomic"], "--inplace"), (["--clone"], "no clones")] {
            assert!(parse(args.iter().map(OsString::from).collect()).err().unwrap().contains(word), "{args:?}");
        }
        assert!(parse(["--atomic", "--no-clone"].iter().map(OsString::from).collect()).is_ok());
    }

    #[test]
    fn a_typo_suggests_the_nearest_option() {
        assert_eq!(did_you_mean("exlude", "").as_deref(), Some("--exclude"));
        assert_eq!(did_you_mean("dleete", "").as_deref(), Some("--delete"));
        assert_eq!(did_you_mean("no-prems", "").as_deref(), Some("--no-perms"));
        assert_eq!(did_you_mean("progres", "").as_deref(), Some("--progress"));
        assert_eq!(did_you_mean("ignore-exist", "").as_deref(), Some("--ignore-existing"));
        assert_eq!(did_you_mean("lanez", "      --lanes=N   lanes").as_deref(), Some("--lanes"));
        assert_eq!(did_you_mean("fuzy", "").as_deref(), Some("--fuzzy"));
        assert_eq!(did_you_mean("frobnicate", ""), None);
    }

    #[test]
    fn transfer_flags_and_delete_timing() {
        for option in ["-ah", "-u", "-c", "-x", "-xx", "-avuc", "-aS", "--no-W", "-axhPO", "-avuJ", "-avm", "--mkpath"] {
            assert!(parse(args(&[option, "src", "dst"])).is_ok(), "{option}");
        }
        assert_eq!(parse(args(&["-axx", "src", "dst"])).unwrap().options.one_fs, 2);
        let error = parse(args(&["-r", "--delete-before", "--delete-after", "src", "dst"])).unwrap_err();
        assert!(error.contains("You may not combine multiple --delete-WHEN options."), "{error}");
    }

    #[test]
    fn documented_no_ops_are_still_accepted() {
        for option in ["-s", "-W", "--protect-args", "--blocking-io", "--no-blocking-io", "--no-motd", "--no-clone"] {
            assert!(parse(args(&[option, "src", "dst"])).is_ok(), "{option}");
        }
    }
}
