//! The command line the MVP needs: archive bits, `-z`, `-j`, `-e`, `--rsync-path`,
//! `--server`, and the host:path split `parse_remote_spec` performs in C++.
//!
//! As `main.cpp`'s parser does, an option this program does not know is a usage
//! error; it is never silently ignored (the C++ has an explicit unsupported list
//! and an `unknown option` fallthrough). `-j/--jobs` is the worker budget: an
//! explicit value above one also permits splitting one large file into ranges.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};

use xs_wire::io_control::Schedule;

use crate::protocol::Options;
use crate::rsync_options::{self, Topic};
use crate::trash::run::{Kind, Request};

/// The two passes of `xs mv` that are runs of xs (mv.rs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Moving {
    Copy,
    Check,
}

#[derive(Clone, Debug, Default)]
pub struct Cli {
    /// `--contimeout` or `--password-file`, which rsync refuses without a daemon address.
    pub daemon_only: Option<String>,
    /// `--suffix`, until it is known whether `--backup-dir` changes its default.
    backup_suffix: Option<Vec<u8>>,
    /// `-F`s seen: the first is `--filter='dir-merge /.rsync-filter'`, the next ones
    /// `--filter='- .rsync-filter'`, as rsync's.
    filter_files: u8,
    pub server: bool,
    /// `--no-fsync`, which takes back what `--immutable` brings along.
    no_fsync: bool,
    /// `xs mirror SRC/ DST/` (UX-U5): `-aHAX --delete --max-delete=50%`, refusing a
    /// destination unrelated to the source, and never handed to rsync.
    pub mirror: bool,
    /// Where `paths` were among the arguments, and the `--` before the last ones, if any:
    /// `xs backup` gives a run the same options with other paths.
    pub path_at: Vec<usize>,
    pub rest_at: Option<usize>,
    /// `--require-same-version` or `--require-version=COMMIT`: refuse a remote of another
    /// build (XDO-05.3).
    pub require_version: Option<RequiredVersion>,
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
    /// `--iconv`: this side's charset and the far side's.
    pub iconv: Option<(Vec<u8>, Vec<u8>)>,
    /// `--no-iconv`, or an `--iconv` that asks for no conversion: `$RSYNC_ICONV` is not used.
    pub no_iconv: bool,
    /// `--files-from=HOST:PATH` or `:PATH`: the list is on the remote host, which reads it.
    pub files_from_remote: Option<(Vec<u8>, Vec<u8>)>,
    /// Filter input consumed while parsing. A fallback must get the same stdin.
    pub(crate) filter_stdin: Option<Vec<u8>>,
    pub paths: Vec<OsString>,
    /// `-v`'s count, or -1 with `-q`.
    pub verbose: i64,
    /// `-v`'s count even with `-q`: rsync's log file still gets `-v`'s totals.
    pub verbose_given: i64,
    /// `--stderr=all`: what goes to stdout goes to stderr too.
    pub all_to_stderr: bool,
    /// `--stop-at` and `--stop-after`: when to stop, in seconds since 1970.
    pub stop_at: Option<i64>,
    /// `--info=help` or `--debug=help`: what to print instead of running.
    pub help_text: Option<String>,
    /// `--old-args`: remote paths are for the remote shell to split.
    pub old_args: bool,
    checksum_choice: rsync_options::ChecksumChoice,
    /// `--old-dirs`: `-r` with `--exclude='/*/*'`.
    old_dirs: bool,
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
    /// `--partial` or `--no-partial`: not left to the default (`Options::keep_large`).
    partial_given: bool,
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
    /// `--trash` (UX-U7): what is replaced or deleted goes to the destination's trash folder.
    pub trash: bool,
    /// `--trash-run=RUN`, internal: the run that this one goes on with, from `--reconnect`.
    trash_run: Option<Request>,
    /// `--moving=copy` or `--moving=check`, internal: a pass of `xs mv`.
    pub moving: Option<Moving>,
    /// `--watch`: after the first run, keep running as the source changes (watch.rs).
    pub watch: bool,
    /// `--watch-delay=SECONDS`: how long the source must be quiet before a run; unset is 1.
    pub watch_delay: Option<std::time::Duration>,
    /// `--reconnect[=N]`: run a remote copy again when its connection is lost, up to N times in
    /// a row (reconnect.rs).
    pub reconnect: Option<u32>,
    /// `--reconnect-child`, internal: one run started by `--reconnect`.
    pub reconnect_child: bool,
    /// `--watch-child[=FILE]`, internal: one run started by `--watch`, which does not watch.
    /// FILE names the directories to list (`watch::Batch`); without it the run is full.
    pub watch_child: bool,
    /// `--mkpath` or `--no-mkpath`: not left to the default (`Options::make_parents`).
    pub mkpath_given: bool,
    /// `--eject` (`eject`).
    pub eject: bool,
    /// An option chose files in a way that rsync does not know.
    pub chosen: bool,
    /// `--then` and `--then-if-changed`: a command for the receiving computer after a copy
    /// without errors, and whether it needs the copy to have changed something.
    pub then: Option<(OsString, bool)>,
    /// `--snapshot-dest`: what a snapshot of the destination's ZFS dataset is called, before
    /// its time (FEAT-F4).
    pub snapshot_dest: Option<OsString>,
    /// `--notify[=CMD]`: say that the run has ended; empty for the desktop's own notification.
    pub notify: Option<OsString>,
    pub allow_sleep: bool,
    /// `--tui`: the whole terminal shows the copy.
    pub tui: bool,
    /// `--metrics`: where the counts are served.
    pub metrics: Option<std::net::SocketAddr>,
    /// `--remote-sudo`: the other end runs as root.
    pub remote_sudo: bool,
    /// `-M--fake-super`.
    pub remote_fake_super: bool,
    /// `-4` or `-6`, as that digit; 0 for either. With `--port` and `--contimeout`, for ssh.
    pub ip_version: u8,
    pub ssh_port: Option<u32>,
    pub ssh_wait: Option<u32>,
    /// `--gitignore` and `--no-git-dir`.
    pub gitignore: bool,
    pub no_git_dir: bool,
    /// `--only` (`select`).
    pub only: Vec<String>,
    /// `--skip=list`.
    pub skip_list: bool,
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

    /// The rsync options with a value that `rsync_options` reads.
    fn valued(&mut self, name: &str, value: OsString) -> Result<(), String> {
        let now = || {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
            now.map_or(0, |elapsed| elapsed.as_secs() as i64)
        };
        match name {
            "max-alloc" => rsync_options::max_alloc(&value)?,
            "iconv" => {
                self.iconv = rsync_options::iconv(&value);
                self.no_iconv = self.iconv.is_none();
            }
            "outbuf" => rsync_options::outbuf(&value)?,
            "stderr" => self.all_to_stderr = rsync_options::stderr_mode(&value)?,
            "checksum-choice" => self.checksum_choice = rsync_options::checksum_choice(&value)?,
            // Which seed the block checksums use shows nowhere.
            "checksum-seed" => drop(rsync_options::integer(name, &value)?),
            // xs speaks its own protocol, or runs rsync with the arguments as given.
            "protocol" => {
                if !(20..=40).contains(&rsync_options::integer(name, &value)?) {
                    return Err(BAD_PROTOCOL.into());
                }
            }
            "stop-after" => self.stop_at = Some(rsync_options::stop_after(&value, now())?),
            "stop-at" => self.stop_at = Some(rsync_options::stop_at(&value, now())?),
            "debug" => match self.options.info.parse_debug(&text(&value)) {
                Err(help) if help == rsync_options::HELP => self.help_text = Some(rsync_options::debug_help()),
                result => result?,
            },
            // `--early-input` is read by an rsync daemon only.
            _ => {}
        }
        Ok(())
    }

    /// What the summary at the end holds, for `progress::summary`: `--stats`' part, and its
    /// `verbose`.
    pub fn summary_level(&self, verbose: i64) -> (bool, i64) {
        let level = self.options.info.at(Topic::Stats, verbose);
        (level > 1, if verbose < 0 { verbose } else { i64::from(level.min(1)) })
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
            "from0" => self.options.from0 = on,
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
            "partial" => {
                self.options.partial = on;
                self.partial_given = true;
            }
            "delay-updates" => self.options.delay_updates = on,
            "backup" => self.options.backup = on,
            "remove-source-files" => self.options.remove_source = on,
            "append" => self.options.append = u8::from(on),
            "append-verify" => self.options.append = if on { 2 } else { 0 },
            "mkpath" => {
                self.options.mkpath = on;
                self.mkpath_given = true;
            }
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
                    self.options.deletions_last = matches!(name, "delete-after" | "delete-delay");
                }
            }
            "open-noatime" => self.options.open_noatime = on,
            "sparse" | "S" => self.options.sparse = on,
            "fsync" => (self.options.fsync, self.no_fsync) = (on, !on),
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
            "implied-dirs" => self.options.no_implied_dirs = !on,
            "ignore-missing-args" => self.options.missing_args = u8::from(on),
            "delete-missing-args" => self.options.missing_args = if on { 2 } else { 0 },
            "old-dirs" => self.old_dirs = on,
            "old-args" => self.old_args = on,
            "secluded-args" | "blocking-io" | "motd" => {}
            "clone" => self.options.no_clone = !on,
            "atomic" => self.options.direct_new = !on,
            _ => {}
        }
    }

    fn set_jobs(&mut self, value: &OsStr) -> Result<(), String> {
        let text = text(value);
        self.options.jobs = text.parse().map_err(|_| "--jobs requires an integer".to_string())?;
        Ok(())
    }
}

const NO_FILE_FLAGS: &str = "--fileflags is not supported on this platform";
const NO_CRTIMES: &str = "-N/--crtimes is not supported on this platform";
/// The start of an argument error that is rsync's "error in file IO" (11), not a syntax error.
pub const OPEN_FAILED: &str = "failed to open ";

/// rsync's answer to a `--protocol` it cannot speak; its exit code is 2.
const BAD_PROTOCOL: &str = "protocol version mismatch -- is your shell clean?";

/// The options with a value that [`Cli::valued`] takes.
const VALUED: &[&str] = &[
    "max-alloc",
    "iconv",
    "outbuf",
    "stderr",
    "checksum-choice",
    "checksum-seed",
    "protocol",
    "stop-after",
    "stop-at",
    "debug",
    "early-input",
];

/// The options without one that take back an option with a value, or need more than `set_long`.
const NEGATIONS: &[&str] =
    &["no-iconv", "no-bwlimit", "no-timeout", "no-contimeout", "msgs2stderr", "no-msgs2stderr", "new-compress", "old-compress"];

/// The exit code of an argument error, by its message: rsync's 11 for a file it cannot
/// read, 4 for a checksum or compression it does not have, 2 for a protocol, else 1.
pub fn error_code(message: &str) -> i32 {
    use rsync_options::{BAD_CHECKSUM_CHOICE, UNKNOWN_CHECKSUM, UNKNOWN_COMPRESS};
    if message.starts_with(OPEN_FAILED) {
        11
    } else if [UNKNOWN_CHECKSUM, UNKNOWN_COMPRESS, BAD_CHECKSUM_CHOICE].iter().any(|start| message.starts_with(start)) {
        4
    } else if message == BAD_PROTOCOL {
        2
    } else {
        1
    }
}

/// Options `main.cpp` names explicitly as unsupported. They are refused rather
/// than ignored, before a destination is touched.
const UNSUPPORTED: &[&str] = &["daemon", "write-batch", "read-batch", "only-write-batch", "copy-as"];

/// `--immutable`: what is there is whole and stays, so nothing may ever have its final name
/// before it is whole, on the disk included.
fn immutable_options(cli: &mut Cli) -> Result<(), String> {
    let options = &mut cli.options;
    if !options.immutable || cli.server {
        return Ok(());
    }
    let refused = [
        (cli.moving.is_some(), "xs mv"),
        (options.inplace || options.append != 0, "--inplace or --append"),
        (options.direct_new, "--no-atomic"),
        (options.write_devices || options.copy_devices, "--write-devices or --copy-devices"),
        (options.dedup, "--dedup"),
        (options.alt_dest != 0, "--link-dest, --copy-dest or --compare-dest"),
        (options.existing, "--existing"),
        (options.checksum, "--checksum: it looks at no file that is there"),
    ];
    if let Some((_, what)) = refused.iter().find(|(refused, _)| *refused) {
        return Err(format!("--immutable does not work with {what}"));
    }
    options.ignore_existing = true;
    options.fsync = !cli.no_fsync;
    if options.partial && options.partial_dir.is_none() {
        // Not under the file's own name, where the next run would take it for whole.
        options.partial_dir = Some(crate::protocol::KEEP_LARGE_DIR.to_vec());
    }
    // rsync would check nothing.
    cli.fallback = Some(false);
    Ok(())
}

/// `--trash`'s rules, and what the passes of `xs mv` do.
fn trash_options(cli: &mut Cli) -> Result<(), String> {
    let options = &mut cli.options;
    if cli.moving == Some(Moving::Check) {
        options.verify = Some(Request::new(Kind::Move));
        options.dry_run = true;
        options.checksum = true;
        options.remove_source = true;
        // What the copy left alone for being there, or newer, may still be the same.
        options.update = false;
        options.existing = false;
        options.ignore_existing = false;
        options.trash_request = None;
        // The copy has said what there is to say; this only tells what went wrong.
        options.itemize_level = 0;
        options.out_format.clear();
        cli.quiet = true;
        cli.progress = Some(false);
        cli.progress_mode = Default::default();
        options.info.set(Topic::Stats, 0);
        cli.log_file = None;
        return Ok(());
    }
    let refused = [
        (options.inplace || options.append != 0, "--inplace or --append"),
        (options.sparse || options.preallocate, "--sparse or --preallocate"),
        (options.delay_updates, "--delay-updates"),
        (options.write_devices || options.copy_devices, "--write-devices or --copy-devices"),
        (options.no_clone, "--no-clone"),
        (options.object_store, "an s3:// address"),
    ];
    if let Some((_, what)) = refused.iter().find(|(refused, _)| options.dedup && *refused) {
        return Err(format!("--dedup does not work with {what}"));
    }
    if !cli.trash || cli.server {
        return Ok(());
    }
    let refused = [
        (options.backup || options.backup_dir.is_some(), "-b or --backup-dir: each keeps the older files in its own way"),
        (options.inplace || options.append != 0, "--inplace or --append, which write into the file it would keep"),
        (options.write_devices, "--write-devices: a device's contents do not go to a trash folder"),
    ];
    if let Some((_, what)) = refused.iter().find(|(refused, _)| *refused) {
        return Err(format!("--trash does not work with {what}"));
    }
    if options.partial && options.partial_dir.is_none() {
        // Beside the file, not in its place, which would lose what is there.
        options.partial_dir = Some(crate::protocol::KEEP_LARGE_DIR.to_vec());
    }
    let kind = if cli.moving == Some(Moving::Copy) { Kind::Move } else { Kind::Copy };
    options.trash_request = Some(cli.trash_run.take().unwrap_or_else(|| Request::new(kind)));
    Ok(())
}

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
            None => return Err("--suffix cannot be empty without --backup-dir".into()),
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

/// `-B`: what delta blocks can be. rsync's own sizes start lower.
fn block_size(value: &str) -> Result<u32, String> {
    let size = xs_wire::io_control::parse_size(value, "block-size")?;
    match u32::try_from(size) {
        Ok(0) => Ok(0),
        Ok(size) if size <= crate::delta::DELTA_MAX_BLOCK => Ok(size.max(1024)),
        _ => Err(format!("--block-size must be at most 256K: {value}")),
    }
}

/// `-M`: an option for the other end only, of the few that differ from one end to the other.
fn remote_option(cli: &mut Cli, option: &str) -> Result<(), String> {
    match option {
        "--fake-super" => cli.remote_fake_super = true,
        "--no-fake-super" => cli.remote_fake_super = false,
        "--super" => cli.options.super_user = Some(true),
        "--no-super" => cli.options.super_user = Some(false),
        _ => return Err(format!("-M{option}: xs sends only --fake-super and --super to the other end by themselves")),
    }
    Ok(())
}

/// What the backlog plans for an option xs refuses, for its error message (UX-U44).
fn planned(name: &str) -> Option<&'static str> {
    Some(match name {
        "fake-super" => "planned",
        _ => return None,
    })
}

/// `--name is not supported by xs`, and whether it is planned.
fn refused(name: &str, by: &str) -> String {
    match planned(name) {
        Some(plan) => format!("--{name} is not supported by {by} yet ({plan})"),
        None => format!("--{name} is not supported by {by}"),
    }
}

/// `--tui` is a display: what goes with it, and what does not.
fn full_screen_options(cli: &mut Cli) -> Result<(), String> {
    if !cli.tui || cli.server {
        return Ok(());
    }
    let clash = [
        (cli.progress_mode == crate::progress::Mode::Json, "--progress=json"),
        (cli.progress == Some(false), "--no-progress"),
        (cli.quiet, "-q"),
        (cli.options.list_only, "--list-only"),
        (cli.watch, "--watch"),
    ];
    if let Some((_, option)) = clash.iter().find(|(given, _)| *given) {
        return Err(format!("--tui cannot be combined with {option}"));
    }
    cli.progress = Some(true);
    Ok(())
}

impl Cli {
    /// With `--tui`, what the copy is called there: its paths as they were given.
    pub fn full_screen_title(&self) -> Option<Vec<u8>> {
        let (destination, sources) = self.paths.split_last().filter(|_| self.tui)?;
        let mut title = sources.iter().map(|path| path.as_bytes()).collect::<Vec<_>>().join(&b' ');
        title.extend_from_slice(b" -> ");
        title.extend_from_slice(destination.as_bytes());
        Some(title)
    }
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
    "verbose",
    "info",
    "debug",
    "stderr",
    "quiet",
    "no-motd",
    "checksum",
    "archive",
    "recursive",
    "relative",
    "no-implied-dirs",
    "backup",
    "backup-dir",
    "suffix",
    "update",
    "inplace",
    "append",
    "append-verify",
    "dirs",
    "old-dirs",
    "mkpath",
    "links",
    "copy-links",
    "copy-unsafe-links",
    "safe-links",
    "munge-links",
    "copy-dirlinks",
    "keep-dirlinks",
    "hard-links",
    "perms",
    "executability",
    "chmod",
    "acls",
    "xattrs",
    "owner",
    "group",
    "devices",
    "copy-devices",
    "write-devices",
    "specials",
    "times",
    "atimes",
    "open-noatime",
    "crtimes",
    "fileflags",
    "omit-dir-times",
    "omit-link-times",
    "super",
    "fake-super",
    "sparse",
    "preallocate",
    "dry-run",
    "whole-file",
    "checksum-choice",
    "one-file-system",
    "block-size",
    "rsh",
    "rsync-path",
    "existing",
    "ignore-existing",
    "remove-source-files",
    "del",
    "delete",
    "delete-before",
    "delete-during",
    "delete-delay",
    "delete-after",
    "delete-excluded",
    "ignore-missing-args",
    "delete-missing-args",
    "ignore-errors",
    "force",
    "max-delete",
    "max-size",
    "min-size",
    "max-alloc",
    "partial",
    "partial-dir",
    "delay-updates",
    "prune-empty-dirs",
    "numeric-ids",
    "usermap",
    "groupmap",
    "chown",
    "timeout",
    "contimeout",
    "ignore-times",
    "size-only",
    "modify-window",
    "temp-dir",
    "fuzzy",
    "compare-dest",
    "copy-dest",
    "link-dest",
    "compress",
    "compress-choice",
    "compress-level",
    "skip-compress",
    "cvs-exclude",
    "filter",
    "exclude",
    "exclude-from",
    "include",
    "include-from",
    "files-from",
    "from0",
    "secluded-args",
    "protect-args",
    "copy-as",
    "address",
    "port",
    "sockopts",
    "blocking-io",
    "outbuf",
    "stats",
    "8-bit-output",
    "human-readable",
    "progress",
    "itemize-changes",
    "remote-option",
    "out-format",
    "log-file",
    "log-file-format",
    "password-file",
    "list-only",
    "bwlimit",
    "stop-after",
    "stop-at",
    "fsync",
    "write-batch",
    "only-write-batch",
    "read-batch",
    "protocol",
    "iconv",
    "checksum-seed",
    "ipv4",
    "ipv6",
    "version",
    "help",
];

/// The edit distance between two names, a swap of neighbours counting as one edit.
fn distance(a: &[u8], b: &[u8]) -> usize {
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
            Err(error) => !error.contains("unknown option") && !error.contains("not supported"),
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

fn unsupported(name: &str) -> bool {
    let bare = name.strip_prefix("no-").unwrap_or(name);
    UNSUPPORTED.contains(&name) || UNSUPPORTED.contains(&bare)
}

fn text(arg: &OsStr) -> String {
    arg.to_string_lossy().into_owned()
}

/// `--max-delete=N%`: the share, from `0%` to `100%` with up to two decimals, in hundredths
/// of a percent (`2.5%` is 250).
fn parse_share(value: &str) -> Result<u32, String> {
    let bad = || format!("--max-delete={value}: a share runs from 0% to 100%, as in 10% or 2.5%");
    let number = value.strip_suffix('%').ok_or_else(bad)?;
    let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
    let digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    if whole.is_empty() || whole.len() > 3 || fraction.len() > 2 || !digits(whole) || !digits(fraction) {
        return Err(bad());
    }
    let hundredths =
        whole.parse::<u32>().map_err(|_| bad())? * 100 + format!("{fraction:0<2}").parse::<u32>().map_err(|_| bad())?;
    if hundredths > 10_000 {
        return Err(bad());
    }
    Ok(hundredths)
}

/// `part` of `total` as a share over `limit` (hundredths of a percent): to the nearest tenth
/// of a percent, or hundredth when the tenth would not show it is over (`27.3%`, `10.01%`).
pub fn share_over(part: u64, total: u64, limit: u32) -> String {
    let exact = u128::from(part) * 10_000;
    let total = u128::from(total.max(1));
    let tenths = ((exact + total * 5) / (total * 10) * 10).min(10_000) as u32;
    if tenths > limit {
        return share_text(tenths);
    }
    share_text(exact.div_ceil(total).min(10_000) as u32)
}

/// A share in hundredths of a percent as the user would write it: `10%`, `2.5%`.
pub fn share_text(hundredths: u32) -> String {
    let text = format!("{}.{:02}", hundredths / 100, hundredths % 100);
    format!("{}%", text.trim_end_matches('0').trim_end_matches('.'))
}

/// The remote build a transfer insists on (XDO-05.3), checked once the server's HELLO is read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RequiredVersion {
    /// Exactly this build: the remote's `--version` line equals this one's.
    Same,
    /// A git commit: a prefix of at least 7 hex digits of a clean build's hash, or the
    /// whole `git` field as `--version` shows it (`745b6211719b-dirty`).
    Commit(String),
}

/// What a remote of another build exits with: a code rsync does not use.
pub const DIFFERENT_BUILD: i32 = 15;

impl RequiredVersion {
    pub fn commit(value: &str) -> Result<Self, String> {
        let hash = value.strip_suffix("-dirty").unwrap_or(value);
        if hash.len() < 7 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("--require-version needs a git commit of at least 7 hex digits, not {value:?}"));
        }
        Ok(Self::Commit(value.to_ascii_lowercase()))
    }

    /// Whether `remote`, a server's `--version` line (`None` from a server too old to send
    /// one), is acceptable; the reason when it is not. `ours` is this build's line.
    pub fn check(&self, remote: Option<&str>, ours: &str) -> Result<(), String> {
        let Some(remote) = remote else {
            return Err("the remote xs is too old to report its build".to_string());
        };
        let accepted = match self {
            Self::Same => remote == ours,
            Self::Commit(commit) => {
                let field = git_field(remote).unwrap_or("");
                field == commit || (!field.contains('-') && field.starts_with(commit.as_str()))
            }
        };
        if accepted {
            return Ok(());
        }
        Err(match self {
            Self::Same => format!("the remote is a different build ({remote}) from this one ({ours})"),
            Self::Commit(commit) => format!("the remote is a different build ({remote}), not git {commit}"),
        })
    }
}

/// The `git` field of a `--version` line: `xs 0.1.0 (protocol 4, git 745b6211719b)`.
fn git_field(line: &str) -> Option<&str> {
    let rest = &line[line.find("git ")? + 4..];
    Some(rest.split(')').next().unwrap_or(rest).trim())
}

/// `xs mirror` takes one source directory, written `SRC/` so that its contents mirror DST,
/// and a destination; and it is a copy, not a server or a listing.
fn mirror_paths(cli: &Cli) -> Result<(), String> {
    if cli.server || cli.install.is_some() || cli.upgrade || cli.options.list_only {
        return Err("mirror copies one directory: xs mirror [options] SRC/ DST/".into());
    }
    match cli.paths.as_slice() {
        [source, _] if source.as_bytes().ends_with(b"/") => Ok(()),
        [source, _] => {
            let source = source.to_string_lossy();
            Err(format!(
                "mirror: write the source as {source}/ so that its contents mirror the destination (without the slash they would go into a folder {source} inside it)"
            ))
        }
        _ => Err("mirror takes one source and one destination: xs mirror [options] SRC/ DST/".into()),
    }
}

/// What `xs mirror` puts before the user's own options, which may override them.
pub const MIRROR_PRESET: [&str; 6] = ["-a", "-H", "-A", "-X", "--delete", "--max-delete=50%"];

/// `mirror` as the first argument (after `--watch-child` or `--reconnect-child`, which come first) is the
/// command: its preset takes its place.
fn expand_mirror(mut args: Vec<OsString>) -> (Vec<OsString>, bool) {
    let at = args
        .iter()
        .position(|arg| !arg.as_bytes().starts_with(b"--watch-child") && arg != "--reconnect-child")
        .unwrap_or(args.len());
    if args.get(at).is_none_or(|arg| arg != "mirror") {
        return (args, false);
    }
    args.splice(at..=at, MIRROR_PRESET.iter().map(OsString::from));
    (args, true)
}

pub fn parse(args: Vec<OsString>) -> Result<Cli, String> {
    let mut cli = Cli::default();
    let (args, mirror) = expand_mirror(args);
    cli.mirror = mirror;
    cli.options.refuse_unrelated = mirror;
    let count = args.len();
    let mut iter = args.into_iter().peekable();
    let mut rest = false;
    let mut compression_none = false;
    while let Some(arg) = iter.next() {
        let s = text(&arg);
        let at = count - iter.len() - 1;
        if rest {
            cli.path_at.push(at);
            cli.paths.push(arg);
            continue;
        }
        if s == "--" {
            cli.rest_at = Some(at);
            rest = true;
            continue;
        }
        if s == "--server" {
            cli.server = true;
            continue;
        }
        if s == "--browse" {
            // `xs --browse` alone is served before parsing (lib.rs `main`).
            return Err("--browse takes no other options or paths".into());
        }
        if s == crate::HELP_LLM && !as_rsync() {
            // `xs --help-llm` alone is served before parsing, too.
            return Err("--help-llm takes no other options or paths".into());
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
            if inline.is_none() && rsync_options::NO_EFFECT.contains(&name) {
                continue;
            }
            if unsupported(name) {
                return Err(refused(name.strip_prefix("no-").unwrap_or(name), "xs"));
            }
            // For an rsync daemon, which xs leaves to rsync with the arguments as given. Over
            // a remote shell rsync ignores them, and so does xs.
            if !as_rsync()
                && inline.is_none()
                && matches!(name, "allow-sleep" | "remote-sudo" | "nice" | "no-nice" | "tui" | "no-tui")
            {
                match name {
                    "allow-sleep" => cli.allow_sleep = true,
                    "tui" | "no-tui" => cli.tui = name == "tui",
                    "remote-sudo" => cli.remote_sudo = true,
                    _ => cli.options.nice = name == "nice",
                }
                continue;
            }
            if !as_rsync() && name == "snapshot-dest" {
                let name = inline.unwrap_or_else(|| "copy".into());
                let plain = |byte: &u8| byte.is_ascii_alphanumeric() || b"_.:-".contains(byte);
                // `xs-` is what --journal calls its own, which it also removes.
                if name.is_empty()
                    || !name.as_bytes().iter().all(plain)
                    || name.as_bytes().starts_with(b"-")
                    || name.as_bytes().starts_with(b"xs-")
                {
                    return Err(
                        "--snapshot-dest=NAME needs a name of letters, digits and _.:- that does not start with - or xs-".into(),
                    );
                }
                cli.snapshot_dest = Some(name);
                continue;
            }
            if !as_rsync() && name == "notify" {
                cli.notify = Some(inline.unwrap_or_default());
                continue;
            }
            if !as_rsync() && name == "metrics" {
                let value = match inline {
                    Some(value) => value,
                    None => iter.next().ok_or("--metrics needs a port")?,
                };
                cli.metrics = Some(crate::metrics::parse(&value.to_string_lossy())?);
                continue;
            }
            if !as_rsync() && matches!(name, "then" | "then-if-changed") {
                let value = match inline {
                    Some(value) => value,
                    None => iter.next().ok_or_else(|| format!("--{name} needs a command"))?,
                };
                if value.is_empty() || cli.then.is_some() {
                    return Err(format!("--{name} needs one command, and is given once"));
                }
                cli.then = Some((value, name == "then-if-changed"));
                continue;
            }
            if inline.is_none() && matches!(name, "fake-super" | "no-fake-super") {
                cli.options.fake_super = name == "fake-super";
                continue;
            }
            if name == "remote-option" {
                let value = match inline {
                    Some(value) => value,
                    None => iter.next().ok_or_else(|| format!("--{name} needs a value"))?,
                };
                remote_option(&mut cli, &text(&value))?;
                continue;
            }
            if inline.is_none() && matches!(name, "super" | "no-super") {
                cli.options.super_user = Some(name == "super");
                continue;
            }
            if matches!(name, "usermap" | "groupmap") {
                let value = match inline {
                    Some(value) => value,
                    None => iter.next().ok_or_else(|| format!("--{name} needs a value"))?,
                };
                let user = name == "usermap";
                let ownership = &mut cli.options.ownership;
                let (map, set) = if user {
                    (&mut ownership.user_map, ownership.user_set)
                } else {
                    (&mut ownership.group_map, ownership.group_set)
                };
                if set || !map.is_empty() || value.is_empty() || value.as_bytes().contains(&0) {
                    return Err(format!("Invalid or repeated --{name} ({})", text(&value)));
                }
                crate::idmap::rules(value.as_bytes(), name, |_| Some(0))?;
                *map = value.into_vec();
                *(if user { &mut cli.options.owner } else { &mut cli.options.group }) = true;
                continue;
            }
            if !as_rsync() && inline.is_none() && matches!(name, "detect-renames" | "no-detect-renames") {
                cli.options.detect_renames = name == "detect-renames";
                continue;
            }
            if !as_rsync() && inline.is_none() && matches!(name, "dedup" | "no-dedup") {
                cli.options.dedup = name == "dedup";
                continue;
            }
            if !as_rsync() && inline.is_none() && matches!(name, "immutable" | "no-immutable") {
                cli.options.immutable = name == "immutable";
                continue;
            }
            if inline.is_none() && matches!(name, "fuzzy" | "no-fuzzy") {
                cli.options.fuzzy = name == "fuzzy";
                continue;
            }
            if inline.is_none() && matches!(name, "ipv4" | "ipv6") {
                cli.ip_version = name.as_bytes()[3];
                continue;
            }
            if VALUED.contains(&name) {
                let value = match inline {
                    Some(value) => value,
                    None => iter.next().ok_or_else(|| format!("--{name} needs a value"))?,
                };
                cli.valued(name, value)?;
                continue;
            }
            if inline.is_none() && NEGATIONS.contains(&name) {
                match name {
                    "no-iconv" => (cli.iconv, cli.no_iconv) = (None, true),
                    "no-bwlimit" => (cli.options.bwlimit, cli.options.rates) = (0, None),
                    "no-timeout" => cli.options.timeout = 0,
                    "no-contimeout" => {
                        cli.daemon_only = None;
                        cli.ssh_wait = None;
                    }
                    "msgs2stderr" | "no-msgs2stderr" => cli.all_to_stderr = name == "msgs2stderr",
                    // rsync's zlib streams. xs compresses with zstd whichever is asked for.
                    _ => {
                        cli.options.compress = true;
                        compression_none = false;
                    }
                }
                continue;
            }
            if name == "block-size" {
                let value = match inline {
                    Some(value) => value,
                    None => iter.next().ok_or_else(|| format!("--{name} needs a value"))?,
                };
                cli.options.block_size = block_size(&text(&value))?;
                continue;
            }
            if matches!(name, "port" | "address" | "sockopts" | "contimeout" | "password-file") {
                let value = match inline {
                    Some(value) => value,
                    None => iter.next().ok_or_else(|| format!("--{name} needs a value"))?,
                };
                // ssh has these two as well.
                if matches!(name, "port" | "contimeout") && !as_rsync() {
                    let number = value.to_str().and_then(|value| value.parse::<u32>().ok());
                    let most = if name == "port" { 65535 } else { i32::MAX as u32 };
                    let number = number.filter(|&number| number > 0 && number <= most);
                    let number =
                        number.ok_or_else(|| format!("--{name} needs a number from 1 to {most}: {}", value.to_string_lossy()))?;
                    *(if name == "port" { &mut cli.ssh_port } else { &mut cli.ssh_wait }) = Some(number);
                    continue;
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
                let supported = {
                    let text = value.as_bytes();
                    let colon = text.iter().position(|&byte| byte == b':');
                    let user = &text[..colon.unwrap_or(text.len())];
                    let group = colon.map(|at| &text[at + 1..]).unwrap_or(&[]);
                    let ownership = &mut cli.options.ownership;
                    if text.contains(&b',')
                        || text.contains(&0)
                        || (!user.is_empty() && (ownership.user_set || !ownership.user_map.is_empty()))
                        || (!group.is_empty() && (ownership.group_set || !ownership.group_map.is_empty()))
                    {
                        false
                    } else {
                        if !user.is_empty() {
                            ownership.user = user.to_vec();
                            ownership.user_set = true;
                            cli.options.owner = true;
                        }
                        if !group.is_empty() {
                            ownership.group = group.to_vec();
                            ownership.group_set = true;
                            cli.options.group = true;
                        }
                        true
                    }
                };
                if !supported {
                    return Err(format!("Invalid or repeated --chown ({})", text(&value)));
                }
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
            if matches!(name, "bwlimit" | "timeout" | "max-size" | "min-size" | "memory") {
                let value = match inline {
                    Some(value) => value,
                    None => iter.next().ok_or_else(|| format!("--{name} needs a value"))?,
                };
                let value = text(&value);
                match name {
                    "bwlimit" => {
                        let rates = !as_rsync() && Schedule::is(&value);
                        cli.options.rates = rates.then(|| Schedule::parse(&value)).transpose()?;
                        cli.options.bwlimit = match &cli.options.rates {
                            Some(rates) => rates.rate_at(crate::second_of_day()),
                            None => xs_wire::io_control::parse_rate(&value)?,
                        };
                    }
                    "timeout" => cli.options.timeout = rsync_options::integer(name, OsStr::new(&value))?.max(0) as u32,
                    "memory" => {
                        let bytes = xs_wire::io_control::parse_size(&value, name)?;
                        cli.options.memory = u64::try_from(bytes)
                            .ok()
                            .filter(|&bytes| bytes >= crate::memory::MIN)
                            .ok_or_else(|| format!("--memory must be at least 32M: {value}"))?;
                    }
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
                let level =
                    rsync_options::integer(name, &value).map_err(|_| "--compress-level requires an integer".to_string())?;
                cli.options.compress_level = level;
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
            if name == "compress-choice" {
                let value = match inline {
                    Some(value) => value,
                    None => iter.next().ok_or_else(|| "--compress-choice needs a value".to_string())?,
                };
                compression_none = !rsync_options::compresses(&value)?;
                cli.options.compress |= !compression_none;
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
            if name == "info" {
                let value = match inline {
                    Some(value) => value,
                    None => iter.next().ok_or_else(|| "--info needs a value".to_string())?,
                };
                match cli.options.info.parse_info(&text(&value)) {
                    Err(help) if help == rsync_options::HELP => cli.help_text = Some(rsync_options::info_help()),
                    result => result?,
                }
                match cli.options.info.given(Topic::Progress) {
                    None => {}
                    Some(0) => cli.progress = Some(false),
                    Some(1) => cli.set_progress(true, crate::progress::Mode::Display),
                    Some(_) => cli.set_progress(true, crate::progress::Mode::Progress2),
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
                            std::io::stdin().lock().read_to_end(&mut input).map_err(|error| format!("--{name}: {error}"))?;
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
                let count = text(&value)
                    .parse::<usize>()
                    .ok()
                    .filter(|&count| count <= 16)
                    .ok_or_else(|| "--lanes needs a number from 0 to 16".to_string())?;
                cli.xsh_lanes = Some(count);
                continue;
            }
            if name == "reconnect" {
                let attempts = match inline {
                    Some(value) => text(&value)
                        .parse()
                        .ok()
                        .filter(|count| (1..=1000).contains(count))
                        .ok_or_else(|| "--reconnect needs a number from 1 to 1000".to_string())?,
                    None => crate::reconnect::ATTEMPTS,
                };
                cli.reconnect = Some(attempts);
                continue;
            }
            if name == "no-reconnect" {
                cli.reconnect = None;
                continue;
            }
            // `defaults::expand` puts it before what it has added.
            if name == "eject" {
                cli.eject = true;
                continue;
            }
            if name == "gitignore" || name == "no-gitignore" {
                cli.gitignore = name == "gitignore";
                cli.chosen |= cli.gitignore;
                continue;
            }
            if name == "no-git-dir" || name == "git-dir" {
                cli.no_git_dir = name == "no-git-dir";
                cli.chosen |= cli.no_git_dir;
                continue;
            }
            if matches!(name, "skip" | "only" | "newer-than" | "older-than") {
                cli.chosen = true;
                let value = match inline {
                    Some(value) => value,
                    None => iter.next().ok_or_else(|| format!("--{name} needs a value"))?,
                };
                let value = value.to_str().ok_or_else(|| format!("--{name}: {} is not UTF-8", value.to_string_lossy()))?;
                match name {
                    "skip" if value == "list" => cli.skip_list = true,
                    "skip" => crate::select::skip(&mut cli.options.filters, value)?,
                    "only" => cli.only.extend(crate::select::only(value)?),
                    _ => {
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map_or(0, |now| now.as_secs() as i64);
                        let moment = crate::select::moment(name, value, now)?;
                        let (from, before) = cli.options.age.get_or_insert((i64::MIN, i64::MAX));
                        *(if name == "newer-than" { from } else { before }) = moment;
                    }
                }
                continue;
            }
            if name == "no-defaults" {
                continue;
            }
            if name == "reconnect-child" {
                cli.reconnect_child = true;
                continue;
            }
            if matches!(name, "trash" | "no-trash") && inline.is_none() {
                cli.trash = name == "trash";
                continue;
            }
            if name == "trash-run" {
                let run = inline.as_deref().and_then(OsStr::to_str).and_then(Request::parse);
                cli.trash_run = Some(run.ok_or("--trash-run is written by --reconnect itself")?);
                continue;
            }
            if name == "moving" {
                cli.moving = Some(match inline.as_deref().and_then(OsStr::to_str) {
                    Some("copy") => Moving::Copy,
                    Some("check") => Moving::Check,
                    _ => return Err("--moving is written by xs mv itself".into()),
                });
                continue;
            }
            if name == "watch-child" {
                // Only ever written by `--watch` itself, as `--watch-child` or `--watch-child=FILE`.
                cli.watch_child = true;
                cli.watch_batch = inline;
                continue;
            }
            if name == "require-same-version" && inline.is_none() {
                cli.require_version = Some(RequiredVersion::Same);
                continue;
            }
            if name == "require-version" {
                let value = match inline {
                    Some(value) => value,
                    None => iter.next().ok_or_else(|| "--require-version needs a commit".to_string())?,
                };
                cli.require_version = Some(RequiredVersion::commit(&text(&value))?);
                continue;
            }
            // `plan::run` and `confirm::run` take these from a command line before it is parsed.
            if matches!(name, "plan" | "apply" | "confirm" | "explain" | "explain-cmd") {
                return Err(format!("--{name} works only on a command line of its own"));
            }
            if name == "max-delete" || name == "modify-window" {
                let value = match inline {
                    Some(value) => value,
                    None => iter.next().ok_or_else(|| format!("--{name} needs a value"))?,
                };
                if name == "max-delete" && text(&value).ends_with('%') {
                    cli.options.max_delete_share = Some(parse_share(&text(&value))?);
                    continue;
                }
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
            if matches!(name, "fileflags" | "no-fileflags") {
                if name == "fileflags" && !crate::ffi::HAS_FILE_FLAGS {
                    return Err(NO_FILE_FLAGS.into());
                }
                cli.options.fileflags = name == "fileflags";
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
                | "old-dirs"
                | "implied-dirs"
                | "ignore-missing-args"
                | "delete-missing-args"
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
                | "ignore-non-existing"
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
                    '0' => cli.options.from0 = true,
                    // -s (protect-args) is what xs always does.
                    's' => {}
                    // Not implemented yet, and each changes what a transfer does: refused like
                    // their long forms, never silently ignored.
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
                    '4' | '6' => cli.ip_version = bytes[index - 1],
                    'B' => {
                        let value = if index < bytes.len() {
                            let value = OsString::from_vec(bytes[index..].to_vec());
                            index = bytes.len();
                            value
                        } else {
                            iter.next().ok_or_else(|| "-B needs a size".to_string())?
                        };
                        // popt takes `-B=700` as well as `-B700`.
                        let value = text(&value);
                        cli.options.block_size = block_size(value.strip_prefix('=').unwrap_or(&value))?;
                    }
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
                    'M' => {
                        let value = if index < bytes.len() {
                            let value = OsString::from_vec(bytes[index..].to_vec());
                            index = bytes.len();
                            value
                        } else {
                            iter.next().ok_or_else(|| "-M needs an option".to_string())?
                        };
                        remote_option(&mut cli, &text(&value))?;
                    }
                    // rsync's -@ is --modify-window.
                    '@' => {
                        let value = if index < bytes.len() {
                            let start = if bytes[index] == b'=' { index + 1 } else { index };
                            let value = OsString::from_vec(bytes[start..].to_vec());
                            index = bytes.len();
                            value
                        } else {
                            iter.next().ok_or_else(|| "-@ needs a number of seconds".to_string())?
                        };
                        cli.options.modify_window = rsync_options::integer("modify-window", &value)?;
                    }
                    'V' => cli.version = true,
                    'b' => cli.options.backup = true,
                    'y' => cli.options.fuzzy = true,
                    _ => return Err(format!("-{ch}: unknown option")),
                }
            }
            continue;
        }
        cli.path_at.push(at);
        cli.paths.push(arg);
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
    if cli.checksum_choice.blake3 {
        cli.options.blake3 = true;
        // rsync has none, and a weaker check would go unnoticed.
        cli.fallback = Some(false);
    }
    // For other names xs compares with XXH3-128, which only `%C` shows.
    let shows_checksum = |format: Option<&[u8]>| format.is_some_and(|format| has_escape(format, b'C'));
    if cli.checksum_choice.other
        && (shows_checksum(Some(&cli.options.out_format)) || shows_checksum(cli.log_file_format.as_deref()))
    {
        return Err("%C shows xs's own checksum, xxh128, and no other --checksum-choice".into());
    }
    if cli.old_dirs {
        cli.options.filters.add_filter(b"- /*/*")?;
        cli.options.recursive = true;
        cli.recursive_setting = 1;
    }
    if cli.iconv.is_none() && !cli.no_iconv && !cli.server {
        cli.iconv = std::env::var_os("RSYNC_ICONV").and_then(|value| rsync_options::iconv(&value));
    }
    if cli.options.partial && cli.options.partial_dir.is_none() && !cli.server {
        cli.options.partial_dir = std::env::var_os("RSYNC_PARTIAL_DIR").filter(|dir| !dir.is_empty()).map(OsString::into_vec);
    }
    // -A implies -p however the options were ordered: rsync settles it after parsing, so
    // `-A --no-perms` still keeps permissions.
    if cli.options.acls {
        cli.options.perms = true;
    }
    if cli.options.acls && (cli.options.fake_super || cli.remote_fake_super) {
        return Err("--fake-super does not keep ACLs, so it cannot be used with -A".into());
    }
    // -C: rsync's CVS list and each directory's .cvsignore, after every other rule
    // (`add_cvs_option`), so an include given anywhere can keep a name.
    if cli.options.cvs_exclude {
        let _ = cli.options.filters.add_filter(b":C");
        let _ = cli.options.filters.add_filter(b"-C");
    }
    // After the rules given, which can keep what these leave out.
    if cli.no_git_dir {
        let _ = cli.options.filters.add_old_style(b".git", false);
    }
    if cli.gitignore {
        cli.options.filters.add_gitignore();
    }
    if !cli.only.is_empty() {
        if cli.options.relative || cli.files_from.is_some() || cli.options.delete_excluded {
            return Err("--only cannot be combined with --relative, --files-from or --delete-excluded".into());
        }
        let sources = if cli.paths.len() > 1 { &cli.paths[..cli.paths.len() - 1] } else { &cli.paths[..] };
        crate::select::only_rules(&mut cli.options.filters, &cli.only, sources)?;
    }
    if cli.options.age.is_some_and(|(from, before)| from >= before) {
        return Err("no file is both newer than --newer-than and older than --older-than".into());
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
    full_screen_options(&mut cli)?;
    immutable_options(&mut cli)?;
    trash_options(&mut cli)?;
    backup_options(&mut cli.options, cli.backup_suffix.take())?;
    layout_options(&mut cli.options)?;
    if cli.delete_modes & cli.delete_modes.wrapping_sub(1) != 0 {
        return Err("You may not combine multiple --delete-WHEN options.".into());
    }
    // A share is of the whole destination, which a run listing only some of the source
    // (what changed, or a list of names) does not see. 100% checks nothing.
    if cli.options.max_delete_share.is_some_and(|share| share < 10_000) && cli.options.del {
        let partial = if cli.options.journal {
            Some(("--journal", "it lists only what changed"))
        } else if cli.watch || cli.watch_child {
            Some(("--watch", "its runs list only what changed"))
        } else if cli.files_from.is_some() {
            Some(("--files-from", "it lists only the names given"))
        } else {
            None
        };
        if let Some((option, why)) = partial {
            return Err(if cli.mirror {
                format!(
                    "mirror checks what share of the destination would be deleted, which {option} cannot see ({why}); add --max-delete=100% to mirror without that check"
                )
            } else {
                format!("--max-delete=N% cannot be combined with {option} ({why}); use a count")
            });
        }
    }
    if cli.mirror {
        mirror_paths(&cli)?;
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
    }
    let itemized = cli.options.itemize_level > 0 || has_escape(&cli.options.out_format, b'i');
    let info = cli.options.info;
    cli.options.announce_created = info.at(Topic::Name, cli.verbose_given) > 0 || itemized;
    cli.options.name_unchanged = cli.verbose >= 0 && info.at(Topic::Name, cli.verbose) > 1;
    cli.options.filters.say = cli.verbose >= 0 && info.at(Topic::DebugFilter, cli.verbose) > 0 && !cli.server;
    cli.options.configure_output();
    // UX-U30, where no option says what becomes of a file whose copy stops, or how it is
    // written. rsync keeps nothing it was not asked to.
    let options = &cli.options;
    cli.options.keep_large = !(cli.partial_given
        || options.partial
        || options.partial_dir.is_some()
        || options.inplace
        || options.append != 0
        || options.delay_updates
        || options.direct_new
        || options.whole_file
        || options.write_devices
        || options.dry_run
        || options.list_only
        || as_rsync());
    cli.options.device_numbers = cli.options.devices;
    cli.options.want_mac_acls = cli.options.acls && cfg!(target_os = "macos");
    // `xs mirror` stops at a wrong path rather than make it.
    cli.options.fit_disk = !as_rsync();
    cli.options.make_parents = !(cli.mkpath_given || cli.mirror || as_rsync());
    // How much a sparse file takes is not known, nor what a device holds.
    cli.options.free_space =
        !(cli.verbose < 0 || cli.options.sparse || cli.options.write_devices || cli.options.list_only || as_rsync());
    cli.options.announce_resumed = cli.options.keep_large && cli.verbose >= 0;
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
    let host_start =
        bytes.iter().position(|&b| matches!(b, b'@' | b'[' | b':' | b'/')).filter(|&i| bytes[i] == b'@').map_or(0, |i| i + 1);
    if let Some(end) =
        bytes[host_start..].strip_prefix(b"[").and_then(|address| address.windows(2).position(|part| part == b"]:"))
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
                return RemoteSpec {
                    remote: true,
                    host: bytes[..i].to_vec(),
                    path: bytes[i + 2..].to_vec(),
                    iroh: false,
                    xsh: false,
                };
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
    #[test]
    fn required_versions_match_as_documented() {
        let clean = "xs 0.1.0 (protocol 4, git 745b6211719b)";
        let dirty = "xs 0.1.0 (protocol 4, git 745b6211719b-dirty)";
        let commit = |value: &str| RequiredVersion::commit(value).unwrap();
        assert!(commit("745b621").check(Some(clean), dirty).is_ok());
        assert!(commit("745B6211719B").check(Some(clean), dirty).is_ok());
        assert!(commit("745b622").check(Some(clean), dirty).is_err());
        // A dirty build is not the commit, unless named as --version names it.
        assert!(commit("745b6211719b").check(Some(dirty), clean).is_err());
        assert!(commit("745b6211719b-dirty").check(Some(dirty), clean).is_ok());
        assert!(RequiredVersion::Same.check(Some(clean), clean).is_ok());
        assert!(RequiredVersion::Same.check(Some(dirty), clean).is_err());
        // An older server's line still has its git field.
        assert!(commit("745b621").check(Some("xs-rs 0.1.0 (protocol 4, git 745b6211719b)"), clean).is_ok());
        // A remote too old to say is refused.
        assert!(RequiredVersion::Same.check(None, clean).unwrap_err().contains("too old"));
        assert!(RequiredVersion::commit("745b62").is_err());
        assert!(RequiredVersion::commit("main").is_err());
        let cli = parse(["--require-version=745b621", "src", "host:dst"].map(OsString::from).to_vec()).unwrap();
        assert_eq!(cli.require_version, Some(RequiredVersion::Commit("745b621".into())));
        let cli = parse(["--require-same-version", "src", "host:dst"].map(OsString::from).to_vec()).unwrap();
        assert_eq!(cli.require_version, Some(RequiredVersion::Same));
    }

    #[test]
    fn mirror_is_a_preset_with_its_own_checks() {
        let parse_args = |list: &[&str]| parse(list.iter().map(OsString::from).collect());
        let cli = parse_args(&["mirror", "src/", "dst/"]).unwrap();
        let o = &cli.options;
        assert!(cli.mirror && o.refuse_unrelated && o.del && o.recursive && o.hard_links && o.acls && o.xattrs == 1);
        assert_eq!(o.max_delete_share, Some(5000));
        // The user's options come after the preset's, and win.
        let cli = parse_args(&["mirror", "--max-delete=90%", "--no-acls", "src/", "dst/"]).unwrap();
        assert_eq!((cli.options.max_delete_share, cli.options.acls), (Some(9000), false));
        // A watch's runs put --watch-child first.
        let cli = parse_args(&["--watch-child", "mirror", "--max-delete=100%", "src/", "dst/"]).unwrap();
        assert!(cli.mirror && cli.watch_child);
        // A file named mirror is still a file, once it is not the first argument.
        let cli = parse_args(&["./mirror", "dst/"]).unwrap();
        assert!(!cli.mirror && !cli.options.del);
        for (args, error) in [
            (&["mirror", "src", "dst/"][..], "write the source as src/"),
            (&["mirror", "src/"][..], "one source and one destination"),
            (&["mirror", "a/", "b/", "dst/"][..], "one source and one destination"),
            (&["mirror", "--journal", "src/", "dst/"][..], "add --max-delete=100%"),
            (&["mirror", "--watch", "src/", "dst/"][..], "add --max-delete=100%"),
        ] {
            let got = parse_args(args).err().unwrap_or_default();
            assert!(got.contains(error), "{args:?}: {got}");
        }
        assert!(parse_args(&["mirror", "--journal", "--max-delete=100%", "src/", "dst/"]).is_ok());
    }

    #[test]
    fn max_delete_takes_a_count_or_a_share_of_the_destination() {
        assert_eq!(parse_share("10%"), Ok(1000));
        assert_eq!(parse_share("2.5%"), Ok(250));
        assert_eq!(parse_share("0.05%"), Ok(5));
        assert_eq!(parse_share("100%"), Ok(10_000));
        assert_eq!(parse_share("0%"), Ok(0));
        for bad in ["101%", "10", "%", "-1%", "1.234%", "1e2%", ".5%", "x%"] {
            assert!(parse_share(bad).is_err(), "{bad}");
        }
        assert_eq!(share_text(1000), "10%");
        assert_eq!(share_text(250), "2.5%");
        assert_eq!(share_text(5), "0.05%");
        assert_eq!(share_over(6, 22, 1000), "27.3%");
        assert_eq!(share_over(3, 22, 1000), "13.6%");
        assert_eq!(share_over(22, 22, 5000), "100%");
        assert_eq!(share_over(1001, 10_000, 1000), "10.01%");
        let cli = parse(["--delete", "--max-delete=10%", "--max-delete=50", "a/", "b/"].map(OsString::from).to_vec()).unwrap();
        assert_eq!((cli.options.max_delete_share, cli.options.max_delete), (Some(1000), 50));
        assert!(parse(["--max-delete=200%", "a/", "b/"].map(OsString::from).to_vec()).is_err());
        assert!(parse(["--delete", "--max-delete=10%", "--journal", "a/", "b/"].map(OsString::from).to_vec()).is_err());
        assert!(parse(["--delete", "--max-delete=10%", "--files-from=list", "a/", "b/"].map(OsString::from).to_vec()).is_err());
    }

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
        for (option, announced) in
            [("-i", true), ("-v", true), ("--out-format=%-10i %n", true), ("--out-format=%n 100%%i", false)]
        {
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
        for option in [
            "--block-size=1M",
            "--copy-as=me",
            "--max-alloc=1K",
            "--stop-at=x",
            "-B1x",
            "--cc=nope",
            "--port=0",
            "--contimeout=x",
        ] {
            assert!(parse(args(&[option, "src", "dst"])).is_err(), "{option}");
        }
        assert!(parse(args(&["--jobs", "src", "dst"])).is_err());
    }

    #[test]
    fn a_refused_option_says_whether_it_is_planned() {
        assert_eq!(parse(args(&["--daemon", "src", "dst"])).unwrap_err(), "--daemon is not supported by xs");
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
            (&["-b", "--suffix="], "--suffix cannot be empty without --backup-dir"),
            (&["-b", "--suffix=a/b"], "--suffix cannot contain slashes: a/b"),
        ] {
            assert_eq!(parsed(args).err().as_deref(), Some(error), "{args:?}");
        }
        let many: Vec<String> = (0..21).map(|i| format!("--copy-dest=d{i}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        assert_eq!(parsed(&many).err().as_deref(), Some("ERROR: at most 20 --copy-dest args may be specified"));
        let cli = parsed(&["--link-dest", "../a", "--link-dest=/b"]).unwrap();
        assert_eq!((cli.options.alt_dest, cli.options.alt_dirs.len()), (1, 2));
        let cli = parsed(&["-b", "--delete"]).unwrap();
        assert!(cli.options.backup && cli.options.omit_dir_times && cli.options.backup_suffix == b"~");
        assert_eq!(cli.options.filters.to_strings(), [b"P *~".to_vec()]);
        let cli = parsed(&["--backup-dir=old", "--delete"]).unwrap();
        assert!(cli.options.backup && !cli.options.omit_dir_times && cli.options.backup_suffix.is_empty());
        assert_eq!(cli.options.filters.to_strings(), [b"P /old/".to_vec()]);
        assert!(parsed(&["--backup-dir=/var/old", "--delete"]).unwrap().options.filters.to_strings().is_empty());
        assert!(!parsed(&["--suffix=.x"]).unwrap().options.backup);
    }

    #[test]
    fn a_typo_suggests_the_nearest_option() {
        assert_eq!(did_you_mean("exlude", "").as_deref(), Some("--exclude"));
        assert_eq!(did_you_mean("dleete", "").as_deref(), Some("--delete"));
        assert_eq!(did_you_mean("no-prems", "").as_deref(), Some("--no-perms"));
        assert_eq!(did_you_mean("progres", "").as_deref(), Some("--progress"));
        assert_eq!(did_you_mean("ignore-exist", "").as_deref(), Some("--ignore-existing"));
        assert_eq!(did_you_mean("lanez", "      --lanes=N   lanes").as_deref(), Some("--lanes"));
        // Refused options are not suggested; nonsense gets nothing.
        assert_eq!(did_you_mean("daemom", ""), None);
        assert_eq!(did_you_mean("frobnicate", ""), None);
    }

    #[test]
    fn transfer_flags_and_delete_timing() {
        for option in ["-ah", "-u", "-c", "-x", "-xx", "-avuc", "-aS", "--no-W", "-axhPO", "-avuJ", "-avm", "--mkpath"] {
            assert!(parse(args(&[option, "src", "dst"])).is_ok(), "{option}");
        }
        assert_eq!(parse(args(&["-axx", "src", "dst"])).unwrap().options.one_fs, 2);
        let error = parse(args(&["--delete-before", "--delete-after", "src", "dst"])).unwrap_err();
        assert!(error.contains("You may not combine multiple --delete-WHEN options."), "{error}");
    }

    #[test]
    fn large_files_are_kept_unless_an_option_says_what_becomes_of_them() {
        let keeps = |option: &str| parse(args(&["-a", option, "src", "dst"])).unwrap().options.keep_large;
        for option in ["-v", "-q", "--delete", "--backup", "-Tscratch", "-z", "--no-clone"] {
            assert!(keeps(option), "{option}");
        }
        for option in [
            "--partial",
            "--no-partial",
            "-P",
            "--partial-dir=.p",
            "--inplace",
            "--append",
            "--delay-updates",
            "--no-atomic",
            "-W",
            "-n",
        ] {
            assert!(!keeps(option), "{option}");
        }
    }

    #[test]
    fn clone_and_atomic_are_kept() {
        let options = parse(args(&["--no-clone", "--no-atomic", "src", "dst"])).unwrap().options;
        assert!(options.no_clone && options.direct_new);
        let options = parse(args(&["--no-clone", "--clone", "--no-atomic", "--atomic", "src", "dst"])).unwrap().options;
        assert!(!options.no_clone && !options.direct_new);
    }

    #[test]
    fn documented_no_ops_are_still_accepted() {
        for option in ["-s", "-W", "--protect-args", "--blocking-io", "--no-blocking-io", "--no-motd"] {
            assert!(parse(args(&[option, "src", "dst"])).is_ok(), "{option}");
        }
    }
}
