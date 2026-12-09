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
}

/// Viewer options, for `xv HOST` and `xv connect HOST`.
#[derive(Debug, Args, Default)]
pub struct ViewArgs {
    /// Display to show: a number from the server's list, or "all".
    #[arg(long, value_name = "N|all")]
    pub display: Option<String>,
    /// Send no keyboard or mouse input.
    #[arg(long)]
    pub view_only: bool,
    /// Start fullscreen (Ctrl+Alt+Shift+F toggles).
    #[arg(long)]
    pub fullscreen: bool,
    /// Do not request audio.
    #[arg(long)]
    pub no_audio: bool,
    /// Play sound on the output device whose name contains NAME; "list" shows them.
    #[arg(long, value_name = "NAME|list")]
    pub audio_device: Option<String>,
    /// Connect only through this address, or only through this local interface (for example
    /// enp4s0), instead of the fastest route to a saved host.
    #[arg(long, value_name = "ADDR|IFACE")]
    pub via: Option<String>,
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

#[derive(Debug, Subcommand)]
pub enum Command {
    /// View a server (the same as `xv HOST`, for host names that clash with a command).
    #[command(
        after_help = "Examples:\n  xv connect list         view the host called \"list\"\n  xv connect desk --view-only"
    )]
    Connect {
        host: String,
        #[command(flatten)]
        view: ViewArgs,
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
pub enum ServerAction {
    /// Approve the waiting pairing request with the PIN its viewer shows.
    Pair {
        pin: String,
        /// This connection only, view only; nothing is remembered.
        #[arg(long)]
        guest: bool,
    },
    /// Refuse the waiting pairing request.
    Refuse,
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
    /// Let a device do more: view, control, audio, clipboard, files, chat or all.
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
    /// End the current session without changing what the device may do.
    Kick,
    /// Stop the running server.
    Stop,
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
    /// Do not announce this server over mDNS (`xv list` won't show it).
    #[arg(long)]
    pub no_advertise: bool,
    /// Never send audio, whatever a device may do.
    #[arg(long)]
    pub no_audio: bool,
    /// Never share the clipboard, whatever a device may do.
    #[arg(long)]
    pub no_clipboard: bool,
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
            action: Some(ServerAction::Pair { pin, guest: true }),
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
