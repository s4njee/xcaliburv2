//! The command line (XV-201..XV-206).

use std::path::PathBuf;
use std::sync::LazyLock;

use clap::{Args, Parser, Subcommand};

pub use xv_server::{CONTROL_PORT, MDNS_SERVICE, MEDIA_PORT};

static LONG_VERSION: LazyLock<String> = LazyLock::new(|| {
    format!(
        "{} (git {}, streetlight {}, protocol {}, server backend {})",
        env!("CARGO_PKG_VERSION"),
        env!("XV_GIT_COMMIT"),
        env!("XV_STREETLIGHT_COMMIT"),
        String::from_utf8_lossy(streetlight_proto::control::DESKTOP_ALPN),
        xv_server::BACKEND,
    )
});

pub fn long_version() -> &'static str {
    &LONG_VERSION
}

#[derive(Debug, Parser)]
#[command(
    name = "xv",
    version,
    long_version = long_version(),
    about = "Share this desktop, or open a window on another one.",
    after_help = "Examples:\n  xv server            share this desktop until Ctrl+C\n  xv 192.168.1.20      view and control that server\n  xv list              servers on this network"
)]
pub struct Cli {
    /// Server to view: an address, host:port, a saved host's name, or a name from `xv list`.
    pub host: Option<String>,

    #[command(flatten)]
    pub view: ViewArgs,

    #[command(subcommand)]
    pub command: Option<Command>,

    /// More diagnostics on stderr (-v info, -vv debug, -vvv trace). XV_LOG overrides.
    #[arg(short, long, global = true, action = clap::ArgAction::Count)]
    pub verbose: u8,

    /// Only errors on stderr.
    #[arg(short, long, global = true, conflicts_with = "verbose")]
    pub quiet: bool,

    /// Use this directory for config and identities instead of the per-user default.
    #[arg(long, global = true, env = "XV_CONFIG_DIR", value_name = "DIR")]
    pub config_dir: Option<PathBuf>,

    /// Print how to use xv, written for a language model.
    // `main` answers this one before the command line is read.
    #[arg(long, exclusive = true)]
    pub help_llm: bool,
}

/// Viewer options, for `xv HOST` and `xv connect HOST`.
#[derive(Debug, Args, Default)]
pub struct ViewArgs {
    /// Take versioned JSON session commands on stdin and send events on stdout.
    #[arg(long, conflicts_with_all = ["kms", "headless"])]
    pub session_pipe: bool,
    /// Use the work or play stream profile.
    #[arg(long, value_enum)]
    pub mode: Option<crate::config::Mode>,
    /// Request auto, av1, hevc, h264, or h264-444. An explicit codec allows software.
    #[arg(long, value_name = "CODEC")]
    pub codec: Option<String>,
    /// Request 8-bit or 10-bit SDR. A 10-bit stream requires a matching codec and capture source.
    #[arg(long, value_name = "8|10", value_parser = parse_bit_depth)]
    pub bit_depth: Option<u8>,
    /// Request HDR10 playback, with SDR tone mapping when needed.
    #[arg(long, conflicts_with = "bit_depth")]
    pub hdr: bool,
    /// Play HDR10 on an SDR surface even if the viewer can present HDR.
    #[arg(long, requires = "hdr", conflicts_with = "headless")]
    pub tone_map: bool,
    /// Override presentation sync for this session.
    #[arg(long, value_name = "on|off|vrr")]
    pub vsync: Option<xv_viewer::render::Vsync>,
    /// How the picture fits the window: fit, fill (cuts the edges) or actual (pixel for pixel).
    #[arg(long, value_name = "fit|fill|actual")]
    pub scaling: Option<xv_viewer::render::Scaling>,
    /// Request a fixed stream frame rate.
    #[arg(long, value_name = "FPS", value_parser = clap::value_parser!(u32).range(1..=240))]
    pub fps: Option<u32>,
    /// Maximum width and height to request, in pixels.
    #[arg(long, value_name = "WIDTHxHEIGHT", value_parser = parse_size)]
    pub size: Option<(u32, u32)>,
    /// Request a virtual display at the viewer's initial pixel size and scale.
    #[arg(long)]
    pub resize_remote: bool,
    /// Blank the server's local monitors for this session. Requires the curtain grant.
    #[arg(long, conflicts_with = "display")]
    pub curtain: bool,
    /// Let the server's local keyboard and mouse operate during curtain mode.
    #[arg(long, requires = "curtain")]
    pub curtain_local_input: bool,
    /// Display to show: a number from the server's list, or "all".
    #[arg(long, value_name = "N|all")]
    pub display: Option<String>,
    /// Create a remote virtual monitor for each local monitor and fill them fullscreen.
    #[arg(long, value_enum, conflicts_with_all = ["display", "resize_remote", "size", "headless"])]
    pub displays: Option<DisplayMode>,
    /// Send no keyboard or mouse input.
    #[arg(long)]
    pub view_only: bool,
    /// Use an invitation from `xv server invite`: asks for its PIN.
    #[arg(long)]
    pub invited: bool,
    /// Start fullscreen (Ctrl+Alt+Shift+F toggles).
    #[arg(long)]
    pub fullscreen: bool,
    /// Present Raspberry Pi HEVC directly on a KMS display from a Linux console.
    #[arg(long, conflicts_with_all = ["headless", "displays", "hdr", "software_decode"])]
    pub kms: bool,
    /// Do not request audio.
    #[arg(long)]
    pub no_audio: bool,
    /// Let the server hear this computer's default microphone, if it allows it.
    #[arg(long, conflicts_with = "view_only")]
    pub mic: bool,
    /// Send a tone instead of the microphone (for tests).
    #[arg(long, hide = true, requires = "mic")]
    pub mic_tone: bool,
    /// Never sync the local clipboard with this host.
    #[arg(long)]
    pub no_clipboard: bool,
    /// Play sound on the output device whose name contains NAME; "list" shows them.
    #[arg(long, value_name = "NAME|list")]
    pub audio_device: Option<String>,
    /// Connect only through this address, or only through this local interface (for example
    /// enp4s0), instead of the fastest route to a saved host.
    #[arg(long, value_name = "ADDR|IFACE")]
    pub via: Option<String>,
    /// Keep the last 30 seconds in memory; Ctrl+Alt+Shift+I saves them as an MP4 file.
    #[arg(long, conflicts_with_all = ["headless", "kms"])]
    pub instant_replay: bool,
    /// Keep a private thumbnail of the last frame shown for a paired host.
    #[arg(long, conflicts_with_all = ["headless", "kms", "invited"])]
    pub save_last_frame: bool,
    /// Write stream statistics as JSON to FILE, every 5 seconds and on exit.
    #[arg(long, value_name = "FILE")]
    pub stats_json: Option<std::path::PathBuf>,
    /// Exit after this many frames: shown, or received with --headless (for tests).
    #[arg(long, hide = true, value_name = "N")]
    pub frames: Option<u64>,
    /// Exit after this many seconds (soak runs).
    #[arg(long, hide = true, value_name = "SECONDS")]
    pub duration: Option<f64>,
    /// Print statistics every this many seconds.
    #[arg(long, hide = true, value_name = "SECONDS")]
    pub stats_every: Option<f64>,
    /// Decode in software even where VA-API works.
    #[arg(long, hide = true)]
    pub software_decode: bool,
    /// No window: count what arrives without decoding (for tests).
    #[arg(long, hide = true)]
    pub headless: bool,
    /// Give up on pairing after this many seconds (default 60; for tests).
    #[arg(long, hide = true, value_name = "SECONDS")]
    pub pair_timeout: Option<u64>,
}

/// What `xv shot` and `xv record` take from a host.
#[derive(Debug, Default, clap::Args)]
pub struct SourceArgs {
    /// Display to capture: a number from the server's list, or "all".
    #[arg(long, value_name = "N|all")]
    pub display: Option<String>,
    /// Maximum width and height, in pixels.
    #[arg(long, value_name = "WIDTHxHEIGHT", value_parser = parse_size)]
    pub size: Option<(u32, u32)>,
    /// Request auto, av1, hevc or h264 (the default).
    #[arg(long, value_name = "CODEC", default_value = "h264")]
    pub codec: String,
    /// Connect only through this address or local interface.
    #[arg(long, value_name = "ADDR|IFACE")]
    pub via: Option<String>,
    /// Give up on pairing after this many seconds (default 60; for tests).
    #[arg(long, hide = true, value_name = "SECONDS")]
    pub pair_timeout: Option<u64>,
}

fn parse_duration(text: &str) -> Result<std::time::Duration, &'static str> {
    const WHY: &str = "expected a time such as 30s, 5m or 1h";
    let (number, unit) = match text.char_indices().last() {
        Some((at, 's')) => (&text[..at], 1.0),
        Some((at, 'm')) => (&text[..at], 60.0),
        Some((at, 'h')) => (&text[..at], 3600.0),
        _ => (text, 1.0),
    };
    let seconds = number.parse::<f64>().map_err(|_| WHY)? * unit;
    if !(1.0..=86_400.0).contains(&seconds) {
        return Err("expected between 1s and 24h");
    }
    Ok(std::time::Duration::from_secs_f64(seconds))
}

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
pub enum DisplayMode {
    Match,
}

fn parse_bit_depth(text: &str) -> Result<u8, &'static str> {
    match text {
        "8" => Ok(8),
        "10" => Ok(10),
        _ => Err("expected 8 or 10"),
    }
}

fn parse_size(text: &str) -> Result<(u32, u32), &'static str> {
    let size = text.split_once(['x', 'X']).and_then(|(width, height)| {
        Some((width.parse::<u32>().ok()?, height.parse::<u32>().ok()?))
    });
    size.filter(|(width, height)| (64..=3840).contains(width) && (64..=2160).contains(height))
        .ok_or("expected WIDTHxHEIGHT between 64x64 and 3840x2160")
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Read or edit config.toml without losing comments.
    Config {
        /// Use a single machine's viewer settings.
        #[arg(long, global = true)]
        host: Option<String>,
        #[command(subcommand)]
        action: ConfigAction,
    },

    /// Run a repeatable local streaming workload and print a JSON report.
    #[command(hide = true)]
    Bench {
        #[arg(value_enum)]
        scenario: crate::bench::Scenario,
        /// Length of the measured interval, in seconds.
        #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u64).range(2..=60))]
        seconds: u64,
    },
    /// View a server (the same as `xv HOST`, for host names that clash with a command).
    #[command(
        after_help = "Examples:\n  xv connect list         view the host called \"list\"\n  xv connect desk --view-only"
    )]
    Connect {
        host: String,
        #[command(flatten)]
        view: ViewArgs,
    },
    /// Send files or folders to a host. The host approves each destination.
    Send {
        host: String,
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Write one JSON record per transfer update.
        #[arg(long)]
        json: bool,
        /// With --json, accept a line containing "cancel" on stdin.
        #[arg(long, requires = "json")]
        control_stdin: bool,
    },
    /// Receive the host's offered file or folder into a local directory.
    Recv {
        host: String,
        /// Defaults to your Downloads directory.
        directory: Option<PathBuf>,
    },
    /// Save a picture of a host's screen as a PNG file.
    #[command(
        after_help = "Examples:\n  xv shot desk screen.png\n  xv shot desk left.png --display 1"
    )]
    Shot {
        host: String,
        /// The file to write. A file that is there already is never replaced.
        #[arg(value_name = "FILE.png")]
        file: PathBuf,
        #[command(flatten)]
        source: SourceArgs,
    },
    /// Record a host's screen and sound into an MP4 or MKV file, as they arrive.
    #[command(
        after_help = "Examples:\n  xv record desk demo.mp4 --for 30s\n  xv record desk demo.mkv --no-audio    until Ctrl+C"
    )]
    Record {
        host: String,
        /// The file to write. A file that is there already is never replaced.
        #[arg(value_name = "FILE.mp4")]
        file: PathBuf,
        /// Stop after this long, for example 30s, 5m or 1h. The default is until Ctrl+C.
        #[arg(long = "for", value_name = "TIME", value_parser = parse_duration)]
        length: Option<std::time::Duration>,
        /// Leave the sound out.
        #[arg(long)]
        no_audio: bool,
        #[command(flatten)]
        source: SourceArgs,
    },
    /// Copy files or folders into a host's shared folder, which is its Downloads unless set.
    #[command(
        after_help = "Examples:\n  xv cp notes.txt desk:              into the shared folder\n  xv cp notes.txt desk:old.txt       under another name\n  xv cp a.txt b.txt desk:work/       into a folder there\n\nA file that is there already is never replaced. The device needs the files\npermission: on the server, `xv server allow DEVICE files`."
    )]
    Cp {
        #[arg(required = true, value_name = "FILE")]
        files: Vec<std::ffi::OsString>,
        /// Where to: a host, a colon and a path in its shared folder.
        #[arg(required = true, value_name = "HOST:PATH")]
        to: String,
    },
    /// List a host's shared folder.
    #[command(after_help = "Examples:\n  xv ls desk:\n  xv ls desk:~/Downloads/work --json")]
    Ls {
        #[arg(value_name = "HOST:PATH")]
        from: String,
        /// One JSON object per entry.
        #[arg(long)]
        json: bool,
    },
    /// Copy a file or folder from a host's shared folder to this computer.
    #[command(after_help = "Examples:\n  xv get desk:report.pdf\n  xv get desk:work ~/Desktop")]
    Get {
        #[arg(value_name = "HOST:PATH")]
        from: String,
        /// The folder to save it in.
        #[arg(default_value = ".")]
        directory: PathBuf,
    },
    /// Open a web address in a host's browser. Needs `xv server allow DEVICE open` there.
    Open {
        host: String,
        #[arg(value_name = "URL")]
        url: String,
    },
    /// List the launchable apps announced by a server.
    Apps {
        host: String,
        /// One JSON object per app.
        #[arg(long)]
        json: bool,
        /// List only apps from an already paired host.
        #[arg(long)]
        paired_only: bool,
        /// Write available host-supplied covers to an existing local directory.
        #[arg(long, requires = "json")]
        artwork_dir: Option<PathBuf>,
    },
    /// Launch a server app and connect using the play profile.
    Play {
        host: String,
        app: String,
        #[command(flatten)]
        view: ViewArgs,
    },
    /// Print local controller input as JSON lines.
    ControllerEvents {
        /// Stop the controller stream when the parent closes stdin.
        #[arg(long)]
        control_stdin: bool,
    },
    /// Wake a saved host locally or through an awake paired server and wait for it to answer.
    Wake { host: String },
    /// Use this computer's keyboard and mouse on a paired desktop without video.
    Kvm {
        /// Paired desktop to control when the pointer crosses the edge.
        host: String,
        /// Put that desktop to the right of this local computer.
        #[arg(long, value_name = "LOCAL_HOST")]
        right_of: String,
        /// Keep each desktop's clipboard separate.
        #[arg(long)]
        no_clipboard: bool,
    },
    #[cfg(all(target_os = "linux", feature = "linux-server"))]
    /// Wrap a Steam game's launch command for a pending headless streaming session.
    SteamRun {
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<std::ffi::OsString>,
    },
    /// Share this desktop until stopped, or manage the running server.
    #[command(
        args_conflicts_with_subcommands = true,
        after_help = "Examples:\n  xv server                      share as this computer's name on UDP 47810\n  xv server --name studio --view-only\n  xv server pair 4821            approve the viewer showing 4821\n  xv server devices              who may connect, and what they may do\n  xv server allow 3f2a clipboard\n  xv server stop"
    )]
    Server(ServerArgs),
    /// View a machine you can ssh to, with no PIN: ssh starts a server there and vouches for it.
    #[command(
        after_help = "Examples:\n  xv ssh me@studio\n  xv ssh -e 'ssh -p 2222' me@studio\n  xv ssh studio -- --view-only        flags after -- go to the remote xv server\n\nThe remote needs xv on its PATH (or --xv PATH) and a graphical session that\nssh can reach. Video still goes over UDP: ssh only carries the trust."
    )]
    Ssh(SshArgs),
    /// Servers announcing themselves on this network.
    #[command(after_help = "Examples:\n  xv list\n  xv list --wait 5 --json | jq .address")]
    List {
        /// How long to listen, in seconds.
        #[arg(long, default_value_t = 2.0, value_name = "SECONDS")]
        wait: f64,
        /// One JSON object per line.
        #[arg(long)]
        json: bool,
    },
    /// How the last session went: frame times, worst stalls, codec, bitrate and path.
    #[command(
        after_help = "Examples:\n  xv last              the most recent session\n  xv last desk         the most recent one with \"desk\"\n  xv last --list       every session on record (the last 20 per host)"
    )]
    Last {
        /// Only sessions with this saved host, name or address.
        host: Option<String>,
        /// One line per session instead of one full report.
        #[arg(long)]
        list: bool,
        /// JSON: the session, or with --list one object per line.
        #[arg(long)]
        json: bool,
    },
    /// Write down what went wrong, with the current or latest session's report attached.
    #[command(
        after_help = "Examples:\n  xv note \"typing lagged for a few seconds\"\n  xv note              show the notes\n  xv note --json       the notes with their session reports"
    )]
    Note {
        /// The note. Leave it out to show the notes.
        text: Vec<String>,
        /// Show the notes as one JSON object per line.
        #[arg(long, conflicts_with = "text")]
        json: bool,
    },
    /// Saved hosts: list, rename, change address, forget.
    #[command(
        after_help = "Examples:\n  xv hosts\n  xv hosts rename desk-pc studio\n  xv hosts set-address studio studio.lan\n  xv hosts forget studio          pair again on the next connection"
    )]
    Hosts {
        #[command(subcommand)]
        action: Option<HostsAction>,
        /// One JSON object per line (for the list).
        #[arg(long)]
        json: bool,
    },
    /// Check this computer's network, and with HOST, every route to it and why it is slow or
    /// failing.
    #[command(
        after_help = "Examples:\n  xv doctor\n  xv doctor mac            every route to the saved host \"mac\"\n  xv doctor 192.168.1.84 --no-stream"
    )]
    Doctor {
        /// A saved host, name or address to check the path to.
        host: Option<String>,
        #[arg(long)]
        json: bool,
        /// Skip the two-second test stream (it takes over the server's session).
        #[arg(long)]
        no_stream: bool,
        /// Open System Settings at each permission xv is missing (macOS).
        #[arg(long)]
        fix: bool,
    },
    /// Print a shell completion script.
    #[command(
        after_help = "Examples:\n  xv completions bash > ~/.local/share/bash-completion/completions/xv\n  xv completions zsh > ~/.zfunc/_xv"
    )]
    Completions { shell: clap_complete::Shell },
    /// Print the man page (roff) to stdout.
    #[command(hide = true)]
    Man,
}

#[derive(Debug, Subcommand)]
pub enum HostsAction {
    /// Ask a paired host for its displays and whether it is in use, without starting video.
    Inspect {
        name: String,
        #[arg(long)]
        json: bool,
    },
    /// Show the resolved stream profile and where its settings came from.
    Show {
        name: String,
        #[arg(long, value_enum)]
        mode: Option<crate::config::Mode>,
    },
    /// Give a saved host a new name.
    Rename { old: String, new: String },
    /// Change where a saved host is reached. Its pinned identity stays.
    SetAddress {
        name: String,
        /// An address, host name or host:port.
        address: String,
    },
    /// Forget a saved host and its identity; the next connection pairs again.
    #[command(visible_alias = "rm")]
    Forget { name: String },
}

#[derive(Debug, Args)]
pub struct SshArgs {
    /// Where to ssh: [user@]host, or a Host from ~/.ssh/config.
    pub destination: String,
    /// The ssh command to run, split on spaces (default "ssh").
    #[arg(
        short = 'e',
        long = "rsh",
        value_name = "COMMAND",
        default_value = "ssh"
    )]
    pub rsh: String,
    /// xv's path on the remote machine.
    #[arg(long = "xv", value_name = "PATH", default_value = "xv")]
    pub remote_xv: String,
    #[command(flatten)]
    pub view: ViewArgs,
    /// Extra flags for the remote `xv server`.
    #[arg(last = true, value_name = "SERVER FLAGS")]
    pub server_args: Vec<String>,
}

#[derive(Debug, Subcommand)]
pub enum ConfigAction {
    /// Print the config path.
    Path,
    /// Report effective settings and their sources as JSON.
    Show,
    /// Set one value using TOML syntax.
    Set { key: String, value: String },
    /// Remove one explicit value and inherit its default.
    Reset { key: String },
}

#[derive(Debug, Subcommand)]
pub enum ServerAction {
    /// Approve the waiting pairing request with the PIN its viewer shows.
    Pair {
        #[arg(required_unless_present = "stdin", conflicts_with = "stdin")]
        pin: Option<String>,
        /// Read the PIN from stdin for the named pending device.
        #[arg(long, requires = "fingerprint")]
        stdin: bool,
        /// Fingerprint of the waiting device from `xv server status --json`.
        #[arg(long, requires = "stdin")]
        fingerprint: Option<String>,
        /// This connection only, view only; nothing is remembered.
        #[arg(long)]
        guest: bool,
    },
    /// Refuse the waiting pairing request.
    Refuse {
        /// Refuse only if this fingerprint is still waiting.
        #[arg(long)]
        fingerprint: Option<String>,
    },
    /// Make a one-time PIN that lets one guest watch for a while without pairing.
    #[command(
        after_help = "Examples:\n  xv server invite --for 30m\n  xv server invite --cancel\n\nThe guest runs `xv HOST --invited` and types the PIN. A guest can only watch."
    )]
    Invite {
        /// How long the guest may stay, from now, for example 30m or 1h.
        #[arg(long = "for", value_name = "TIME", value_parser = parse_duration, default_value = "1h")]
        length: std::time::Duration,
        /// Guests can only watch, so this is always so.
        #[arg(long)]
        view_only: bool,
        /// Withdraw the invitation, and end its guest's session.
        #[arg(long, conflicts_with_all = ["length", "view_only"])]
        cancel: bool,
    },
    /// The running server: ports, viewer, waiting requests.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Paired viewers and what each may do.
    Devices {
        #[arg(long)]
        json: bool,
    },
    /// Let a device do more: view, control, gamepad, audio, clipboard, files, open, chat, apps, wake, curtain, microphone or all.
    Allow {
        /// Device id (from `devices`), fingerprint prefix or name.
        device: String,
        #[arg(required = true)]
        permissions: Vec<String>,
    },
    /// Let a device do less. Denying view denies everything.
    Deny {
        device: String,
        #[arg(required = true)]
        permissions: Vec<String>,
    },
    /// Forget a device and end its session; it must pair again.
    Revoke { device: String },
    /// Who connected in the last 90 days, from where, for how long and what they did.
    Log {
        /// Only this device: its name or fingerprint.
        device: Option<String>,
        /// One JSON object per session.
        #[arg(long)]
        json: bool,
        /// Print the path of the local audit log.
        #[arg(long, conflicts_with_all = ["device", "json"])]
        path: bool,
    },
    /// Manage the user's start-at-sign-in service.
    Agent {
        #[command(subcommand)]
        action: AgentAction,
    },
    /// Start sharing in a separate local process.
    Start {
        #[arg(long, hide = true)]
        fake_capture: bool,
        #[arg(long)]
        port: Option<u16>,
    },
    /// Print the initial local status and each subsequent change.
    Events {
        /// Print one JSON status object per line.
        #[arg(long)]
        json: bool,
    },
    /// Stop sharing temporarily and restart automatically.
    Pause {
        #[arg(long = "for", default_value = "1h", value_parser = parse_duration)]
        length: std::time::Duration,
    },
    /// End a sharing pause immediately.
    Resume,
    /// Manage file offers for the current viewer session.
    Files {
        #[command(subcommand)]
        action: FilesAction,
    },
    /// End the current session without changing what the device may do.
    Kick,
    /// Stop the running server.
    Stop,
    /// Manage the Windows Firewall rule for this xv executable.
    #[cfg(windows)]
    Firewall {
        #[command(subcommand)]
        action: FirewallAction,
    },
}

#[derive(Debug, Clone, Copy, Subcommand)]
pub enum AgentAction {
    /// Enable sharing at the next graphical sign-in.
    Install,
    /// Remove the sign-in job.
    Uninstall,
    /// Show whether a sign-in job is enabled.
    Status {
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum FilesAction {
    /// Show incoming and outgoing offers, including their IDs.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Cancel an incoming offer or an outgoing transfer by ID.
    Cancel {
        id: u64,
        #[arg(long)]
        outgoing: bool,
    },
    /// Offer a locally selected file or folder to the current viewer.
    Offer { path: PathBuf },
    /// Approve one incoming offer into an existing local directory.
    Approve {
        id: u64,
        directory: PathBuf,
        /// Save the offer with a different name.
        #[arg(long, value_name = "NAME")]
        rename: Option<String>,
    },
}

#[cfg(windows)]
#[derive(Debug, Subcommand)]
pub enum FirewallAction {
    /// Allow the configured UDP ports on private networks after elevation.
    Add,
}

#[derive(Debug, Args)]
pub struct ServerArgs {
    #[command(subcommand)]
    pub action: Option<ServerAction>,
    /// UDP port for QUIC control; media uses the next port. Default 47810.
    #[arg(long)]
    pub port: Option<u16>,
    /// Name shown to viewers (default: this computer's name).
    #[arg(long)]
    pub name: Option<String>,
    /// Viewers may watch but not control.
    #[arg(long)]
    pub view_only: bool,
    /// Share one existing application window by title or ID.
    #[arg(long, value_name = "TITLE|ID", conflicts_with = "fake_capture")]
    pub window: Option<String>,
    /// Do not announce this server over mDNS (`xv list` won't show it).
    #[arg(long)]
    pub no_advertise: bool,
    /// Never send audio, whatever a device may do.
    #[arg(long)]
    pub no_audio: bool,
    /// Never share the clipboard, whatever a device may do.
    #[arg(long)]
    pub no_clipboard: bool,
    /// Choose the Windows encoder backend: auto, nvenc, amf, qsv, mf, mf-software, or x264.
    #[cfg(windows)]
    #[arg(long, value_name = "NAME", conflicts_with = "fake_capture")]
    pub encoder: Option<xv_server::platform::EncoderChoice>,
    /// Request administrator access to control elevated Windows applications.
    #[cfg(windows)]
    #[arg(long)]
    pub elevated: bool,
    /// Download and install the signed ViGEmBus Xbox controller driver after a prompt.
    #[cfg(windows)]
    #[arg(long, conflicts_with_all = ["port", "name", "view_only", "window", "no_advertise", "no_audio", "no_clipboard", "encoder", "elevated", "once", "print_pairing", "viewer", "pair_timeout", "fake_capture"])]
    pub install_gamepad_driver: bool,
    /// Stop after the first viewer leaves, or when stdin closes.
    #[arg(long)]
    pub once: bool,
    /// Print a one-time pairing ticket as JSON on stdout and accept only the viewer given by
    /// --viewer (used by `xv ssh`).
    #[arg(long, requires = "viewer")]
    pub print_pairing: bool,
    /// The fingerprint of the viewer --print-pairing accepts.
    #[arg(long, value_name = "FINGERPRINT")]
    pub viewer: Option<String>,
    /// Refuse unanswered pairing requests after this many seconds (default 62; for tests).
    #[arg(long, hide = true, value_name = "SECONDS")]
    pub pair_timeout: Option<u64>,
    /// Run without capturing anything: placeholder frames, for testing.
    #[arg(long, hide = true)]
    pub fake_capture: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    fn parse(args: &[&str]) -> Cli {
        Cli::try_parse_from(std::iter::once("xv").chain(args.iter().copied())).unwrap()
    }

    #[test]
    fn definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn bare_host_connects() {
        let cli = parse(&["192.168.1.20", "--display", "all", "--view-only"]);
        assert_eq!(cli.host.as_deref(), Some("192.168.1.20"));
        assert_eq!(cli.view.display.as_deref(), Some("all"));
        assert!(cli.view.view_only && cli.command.is_none());
    }

    #[test]
    fn server_port_is_optional_so_config_can_set_it() {
        let Some(Command::Server(args)) = parse(&["server"]).command else {
            panic!()
        };
        assert_eq!(args.port, None);
        assert_eq!(CONTROL_PORT, 47810);
    }

    #[test]
    fn server_actions_and_flags() {
        let Some(Command::Server(ServerArgs {
            action:
                Some(ServerAction::Pair {
                    pin: Some(pin),
                    guest: true,
                    ..
                }),
            ..
        })) = parse(&["server", "pair", "1234", "--guest"]).command
        else {
            panic!()
        };
        assert_eq!(pin, "1234");
        let Some(Command::Server(args)) = parse(&["server", "--port", "47820", "--once"]).command
        else {
            panic!()
        };
        assert!(args.action.is_none() && args.once && args.port == Some(47820));
        assert!(Cli::try_parse_from(["xv", "server", "--port", "1", "stop"]).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn server_encoder_flag_requires_a_known_backend() {
        let Some(Command::Server(args)) = parse(&["server", "--encoder", "amf"]).command else {
            panic!()
        };
        assert_eq!(args.encoder, Some(xv_server::platform::EncoderChoice::Amf));
        assert!(Cli::try_parse_from(["xv", "server", "--encoder", "unknown"]).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn requires_an_explicit_elevated_server_flag() {
        let Some(Command::Server(ordinary)) = parse(&["server"]).command else {
            panic!()
        };
        let Some(Command::Server(elevated)) = parse(&["server", "--elevated"]).command else {
            panic!()
        };
        assert!(!ordinary.elevated && elevated.elevated);
        assert!(Cli::try_parse_from(["xv", "server", "--elevated", "stop"]).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn gamepad_driver_installation_is_a_standalone_server_action() {
        let Some(Command::Server(args)) = parse(&["server", "--install-gamepad-driver"]).command
        else {
            panic!("expected a server action");
        };
        assert!(args.install_gamepad_driver && args.action.is_none());
        for suffix in [&["--fake-capture"][..], &["--elevated"], &["stop"]] {
            let mut args = vec!["xv", "server", "--install-gamepad-driver"];
            args.extend(suffix);
            assert!(Cli::try_parse_from(args).is_err());
        }
    }

    #[test]
    fn ssh_passes_flags_after_dashes_to_the_server() {
        let Some(Command::Ssh(args)) = parse(&[
            "ssh",
            "-e",
            "ssh -p 2222",
            "me@studio",
            "--view-only",
            "--",
            "--port",
            "47820",
        ])
        .command
        else {
            panic!()
        };
        assert_eq!(
            (args.destination.as_str(), args.rsh.as_str()),
            ("me@studio", "ssh -p 2222")
        );
        assert!(args.view.view_only);
        assert_eq!(args.server_args, ["--port", "47820"]);
    }

    #[test]
    fn hosts_actions() {
        let Some(Command::Hosts {
            action: Some(HostsAction::Forget { name }),
            ..
        }) = parse(&["hosts", "rm", "desk"]).command
        else {
            panic!()
        };
        assert_eq!(name, "desk");
        assert!(matches!(
            parse(&["hosts", "--json"]).command,
            Some(Command::Hosts {
                action: None,
                json: true
            })
        ));
    }

    #[test]
    fn host_named_like_a_command_uses_connect() {
        let Some(Command::Connect { host, .. }) = parse(&["connect", "list"]).command else {
            panic!()
        };
        assert_eq!(host, "list");
    }

    #[test]
    fn global_flags_after_subcommand() {
        let cli = parse(&["list", "-vv", "--json"]);
        assert_eq!(cli.verbose, 2);
        assert!(matches!(
            cli.command,
            Some(Command::List { json: true, .. })
        ));
    }

    #[test]
    fn subcommand_after_global_flag() {
        assert!(matches!(
            parse(&["-vv", "list"]).command,
            Some(Command::List { .. })
        ));
        assert!(matches!(
            parse(&["--config-dir", "/tmp/x", "server"]).command,
            Some(Command::Server(_))
        ));
    }

    #[test]
    fn viewer_flag_before_host() {
        let cli = parse(&["--view-only", "desk"]);
        assert_eq!(cli.host.as_deref(), Some("desk"));
        assert!(cli.view.view_only);
    }

    #[test]
    fn version_names_both_commits_and_protocol() {
        let v = long_version();
        assert!(
            v.contains("streetlight") && v.contains("streetlight/4"),
            "{v}"
        );
    }
}
