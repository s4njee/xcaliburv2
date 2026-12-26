use std::io::{self, IsTerminal, Write};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::path::{Path, PathBuf};
use std::process::ExitCode;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::sync::Arc;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::thread;
use std::time::Duration;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::time::Instant;

use clap::builder::NonEmptyStringValueParser;
use clap::{Parser, Subcommand};
use serde::Serialize;
use x_term::color::ColorChoice;
use x_term::exit;

#[cfg(any(target_os = "linux", target_os = "macos"))]
use xnet::InterfaceSample;
use xnet::hosts;
use xnet::linktest::{self, RateLimit, TestOptions, TestReport};
use xnet::path::{self, PathOptions};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use xnet::resolver::Resolver;
use xnet::ui::{self, Palette};

const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), " (", env!("XNET_GIT"), ")");

#[derive(Parser)]
#[command(
    version = VERSION,
    about = "Monitor network traffic and diagnose links",
    after_help = "With no subcommand, show a live table of each process's TCP download, upload, connections and peers, plus the link total and the remainder for other users, UDP and QUIC. On a pipe or with --once, print one sample. Reserved or unavailable commands exit 69."
)]
struct Cli {
    /// Write machine-readable JSON
    #[arg(long, global = true)]
    json: bool,

    /// Resolve peer names with reverse DNS (sends PTR queries; process view)
    #[arg(long, global = true)]
    names: bool,

    /// When to use colour: auto, always or never
    #[arg(long, global = true, value_name = "WHEN", default_value = "auto")]
    color: ColorChoice,

    /// Show per-interface byte rates instead of the process view
    #[arg(long)]
    interfaces: bool,

    /// Sampling interval in seconds for the traffic view
    #[arg(long, value_name = "SECONDS", default_value_t = 1.0, value_parser = positive_seconds)]
    interval: f64,

    /// Print one sample and exit
    #[arg(long, conflicts_with = "samples")]
    once: bool,

    /// Print this many samples and exit
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u64).range(1..))]
    samples: Option<u64>,

    /// Print this tool's page for language models
    #[arg(long, exclusive = true)]
    help_llm: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Measure throughput in both directions
    Test {
        /// Host to test (a hosts.toml name, or an ssh destination)
        #[arg(value_parser = NonEmptyStringValueParser::new(), required_unless_present = "hosts")]
        host: Option<String>,

        /// Test every pair in this hosts.toml selection sequentially
        #[arg(long, value_name = "SELECTOR", value_parser = NonEmptyStringValueParser::new(), conflicts_with = "host")]
        hosts: Option<String>,

        /// Total test duration in seconds, shared by its phases
        #[arg(long, value_name = "SECONDS", default_value_t = 10.0, value_parser = positive_seconds)]
        duration: f64,

        /// Cap test traffic at RATE (100M = bits/s; 10MB/s, 1MiB/s = bytes/s)
        #[arg(long, value_name = "RATE", value_parser = parse_limit_arg)]
        limit: Option<RateLimit>,

        /// Number of streams in the multi-stream phases (1 runs only single-stream phases)
        #[arg(long, value_name = "N", default_value_t = 4, value_parser = clap::value_parser!(u16).range(1..=64))]
        streams: u16,

        /// Skip the confirmation prompt for --hosts
        #[arg(long, short = 'y')]
        yes: bool,
    },

    /// Measure latency and packet loss along a path
    Path {
        /// Destination to probe
        #[arg(value_parser = NonEmptyStringValueParser::new())]
        host: String,

        /// Maximum number of hops
        #[arg(long, value_name = "N", default_value_t = 30, value_parser = clap::value_parser!(u8).range(1..=64))]
        max_hops: u8,

        /// Probes sent per hop
        #[arg(long, value_name = "N", default_value_t = 3, value_parser = clap::value_parser!(u8).range(1..=10))]
        probes: u8,

        /// Wait this many seconds for each hop's replies
        #[arg(long, value_name = "SECONDS", default_value_t = 1.0, value_parser = positive_seconds)]
        timeout: f64,
    },

    /// Internal run-scoped peer server for xnet test
    #[command(name = "__peer", hide = true)]
    Peer,

    /// Internal remote client for pairs of hosts
    #[command(name = "__client", hide = true)]
    Client,
}

fn positive_seconds(text: &str) -> Result<f64, String> {
    let value: f64 = text
        .parse()
        .map_err(|_| format!("invalid seconds {text:?}: expected a number"))?;
    if !value.is_finite() || value <= 0.0 || value > 86_400.0 {
        return Err(format!(
            "invalid seconds {text:?}: must be greater than 0 and at most 86400"
        ));
    }
    Ok(value)
}

fn parse_limit_arg(text: &str) -> Result<RateLimit, String> {
    linktest::parse_limit(text)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn proc_root() -> PathBuf {
    std::env::var_os("XNET_PROC")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/proc"))
}

fn main() -> ExitCode {
    let mut cli = Cli::parse();
    if cli.help_llm {
        return ExitCode::from(x_term::llm::print(include_str!("../../../docs/llm/xnet.md")) as u8);
    }
    match cli.command.take() {
        Some(Command::Peer) => match linktest::run_peer() {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                eprintln!("xnet peer: {message}");
                ExitCode::from(exit::IO_ERR as u8)
            }
        },
        Some(Command::Client) => match linktest::run_remote_client() {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                eprintln!("xnet client: {message}");
                ExitCode::from(exit::IO_ERR as u8)
            }
        },
        Some(Command::Path {
            host,
            max_hops,
            probes,
            timeout,
        }) => run_path(
            &cli,
            &host,
            PathOptions {
                max_hops,
                probes: probes as usize,
                timeout: Duration::from_secs_f64(timeout),
            },
        ),
        Some(Command::Test {
            host,
            hosts,
            duration,
            limit,
            streams,
            yes,
        }) => run_test(
            &cli,
            host.as_deref(),
            hosts.as_deref(),
            TestOptions {
                duration_seconds: duration,
                multi_streams: streams as usize,
                limit,
            },
            yes,
        ),
        None => {
            if !cfg!(any(target_os = "linux", target_os = "macos")) {
                eprintln!("xnet: traffic sampling requires Linux or macOS");
                return ExitCode::from(exit::UNAVAILABLE as u8);
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            {
                run_traffic(&cli)
            }
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            {
                unreachable!()
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Traffic view (Linux)

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn run_traffic(cli: &Cli) -> ExitCode {
    if cli.interfaces {
        return match show_interfaces(cli.json, cli.color, &proc_root()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("xnet: interface snapshot failed: {error}");
                ExitCode::from(exit::for_io(error.kind()) as u8)
            }
        };
    }
    match run_traffic_view(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("xnet: traffic sampling failed: {error}");
            ExitCode::from(exit::for_io(error.kind()) as u8)
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn show_interfaces(json: bool, color: ColorChoice, proc: &Path) -> io::Result<()> {
    let before = InterfaceSample::read(proc)?;
    thread::sleep(Duration::from_secs(1));
    let after = InterfaceSample::read(proc)?;
    let rates = after.rates_since(&before);

    let mut stdout = io::stdout().lock();
    if json {
        serde_json::to_writer(&mut stdout, &rates)?;
        return writeln!(stdout);
    }
    let tty = io::stdout().is_terminal();
    let palette = Palette::detect(tty, color);
    let (width, _) = output_width(tty);
    let rows: Vec<(String, Option<f64>, Option<f64>)> = rates
        .iter()
        .map(|row| {
            (
                row.interface.to_string(),
                row.receive_bytes_per_second,
                row.send_bytes_per_second,
            )
        })
        .collect();
    for line in ui::render_interfaces(&rows, width, &palette) {
        writeln!(stdout, "{line}")?;
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn apply_names(report: &mut xnet::TrafficReport, resolver: &mut Resolver) {
    for process in &mut report.processes {
        for peer in &mut process.peers {
            if peer.name.is_none() {
                peer.name = resolver.lookup(peer.address);
            }
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn output_width(tty: bool) -> (usize, usize) {
    if tty {
        let (columns, rows) = x_term::live::terminal_size();
        (columns.max(50), rows)
    } else {
        (100, 24)
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn run_traffic_view(cli: &Cli) -> io::Result<()> {
    use std::io::IsTerminal;
    use xnet::TrafficSample;

    let proc = proc_root();
    let tty = io::stdout().is_terminal();
    let palette = Palette::detect(tty, cli.color);
    let interval = Duration::from_secs_f64(cli.interval);
    let mut resolver = cli.names.then(Resolver::from_system);

    if cli.json {
        let before = TrafficSample::read(&proc)?;
        thread::sleep(interval);
        let after = TrafficSample::read(&proc)?;
        let mut report = after.rates_since(&before);
        if let Some(resolver) = resolver.as_mut() {
            apply_names(&mut report, resolver);
        }
        let mut stdout = io::stdout().lock();
        serde_json::to_writer(&mut stdout, &report)?;
        writeln!(stdout)?;
        return Ok(());
    }

    let samples = if cli.once { Some(1) } else { cli.samples };
    if tty && samples.is_none() {
        run_live_traffic(&proc, interval, palette, resolver)
    } else {
        run_static_traffic(&proc, interval, palette, resolver, samples.unwrap_or(1))
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn run_static_traffic(
    proc: &Path,
    interval: Duration,
    palette: Palette,
    mut resolver: Option<Resolver>,
    samples: u64,
) -> io::Result<()> {
    use xnet::TrafficSample;
    let tty = io::stdout().is_terminal();
    let (width, _) = output_width(tty);
    let mut previous = TrafficSample::read(proc)?;
    let mut stdout = io::stdout().lock();
    for sample_no in 1..=samples {
        thread::sleep(interval);
        let current = TrafficSample::read(proc)?;
        let mut report = current.rates_since(&previous);
        if let Some(resolver) = resolver.as_mut() {
            apply_names(&mut report, resolver);
        }
        let subtitle = format!("sample {sample_no} · every {:.1} s", interval.as_secs_f64());
        let max_rows = tty.then(|| {
            let (_, rows) = x_term::live::terminal_size();
            rows.saturating_sub(1).max(8)
        });
        let lines = ui::render_traffic_frame(&report, &subtitle, width, max_rows, &palette, false);
        for line in lines {
            writeln!(stdout, "{line}")?;
        }
        if sample_no < samples {
            writeln!(stdout)?;
        }
        previous = current;
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn run_live_traffic(
    proc: &Path,
    interval: Duration,
    palette: Palette,
    mut resolver: Option<Resolver>,
) -> io::Result<()> {
    use xnet::TrafficSample;

    let (columns, rows) = x_term::live::terminal_size();
    let width = columns.max(50);
    let display_rows = rows.max(8);
    let stop = Arc::new(AtomicBool::new(false));
    let signals = [
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGHUP,
    ];
    for signal in signals {
        let _ = signal_hook::flag::register(signal, stop.clone());
    }
    let mut previous = TrafficSample::read(proc)?;
    let mut live = x_term::Live::new(
        io::stdout(),
        x_term::Theme::plain(true),
        Some((columns, rows)),
    );
    let mut sample_no = 0u64;
    let result: io::Result<()> = (|| {
        loop {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            if !sleep_interruptible(interval, &stop) {
                break;
            }
            let current = TrafficSample::read(proc)?;
            let mut report = current.rates_since(&previous);
            if let Some(resolver) = resolver.as_mut() {
                apply_names(&mut report, resolver);
            }
            sample_no += 1;
            let subtitle = format!("sample {sample_no} · every {:.1} s", interval.as_secs_f64());
            let max_rows = display_rows.saturating_sub(1).max(8);
            let lines =
                ui::render_traffic_frame(&report, &subtitle, width, Some(max_rows), &palette, true);
            live.draw_text(&lines)?;
            previous = current;
        }
        Ok(())
    })();
    let _ = live.finish("");
    result
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn sleep_interruptible(duration: Duration, stop: &AtomicBool) -> bool {
    let deadline = Instant::now() + duration;
    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        if now >= deadline {
            return true;
        }
        let left = deadline - now;
        thread::sleep(left.min(Duration::from_millis(25)));
    }
    false
}

// ---------------------------------------------------------------------------------------------
// Link test

fn run_test(
    cli: &Cli,
    host: Option<&str>,
    hosts_selector: Option<&str>,
    options: TestOptions,
    yes: bool,
) -> ExitCode {
    let tty = io::stdout().is_terminal();
    let palette = Palette::detect(tty, cli.color);
    let (width, _) = if tty {
        let (cols, rows) = x_term::live::terminal_size();
        (cols.max(60), rows)
    } else {
        (110, 24)
    };
    if let Some(selector) = hosts_selector {
        return run_test_hosts(cli, selector, &options, yes, width, palette);
    }
    let Some(host) = host else {
        eprintln!("xnet: a host or --hosts SELECTOR is required");
        return ExitCode::from(exit::USAGE as u8);
    };
    let mut progress = |message: &str| {
        let _ = writeln!(io::stderr(), "xnet: {message}");
    };
    match linktest::run_test_host(host, &options, &mut progress) {
        Ok(report) => emit_test_report(cli.json, &report, width, &palette),
        Err(message) => {
            eprintln!("xnet: {message}");
            ExitCode::from(test_error_code(&message) as u8)
        }
    }
}

fn emit_test_report(json: bool, report: &TestReport, width: usize, palette: &Palette) -> ExitCode {
    if json {
        let mut stdout = io::stdout().lock();
        if serde_json::to_writer(&mut stdout, report).is_err() || writeln!(stdout).is_err() {
            return ExitCode::from(exit::IO_ERR as u8);
        }
    } else {
        let mut stdout = io::stdout().lock();
        for line in ui::render_test_report(report, width, palette) {
            if writeln!(stdout, "{line}").is_err() {
                return ExitCode::from(exit::IO_ERR as u8);
            }
        }
    }
    ExitCode::SUCCESS
}

fn test_error_code(message: &str) -> i32 {
    if message.contains("hosts.toml")
        || message.contains("is invalid")
        || message.starts_with("host ")
        || message.starts_with("ssh options:")
    {
        exit::CONFIG
    } else if message.contains("cannot resolve") {
        68 // sysexits.h EX_NOHOST
    } else {
        exit::UNAVAILABLE
    }
}

#[derive(Serialize)]
struct PairJson {
    pair: [String; 2],
    client: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<TestReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

struct PairOutcome {
    a: String,
    b: String,
    client_is_a: bool,
    result: Result<TestReport, String>,
}

fn run_test_hosts(
    cli: &Cli,
    selector: &str,
    options: &TestOptions,
    yes: bool,
    width: usize,
    palette: Palette,
) -> ExitCode {
    let hosts = match hosts::load_hosts() {
        Ok(Some(hosts)) => hosts,
        Ok(None) => {
            eprintln!("xnet: --hosts {selector}: there is no hosts.toml to read");
            return ExitCode::from(exit::CONFIG as u8);
        }
        Err(message) => {
            eprintln!("xnet: hosts.toml: {message}");
            return ExitCode::from(exit::CONFIG as u8);
        }
    };
    let selected = match hosts.select(selector) {
        Ok(selected) => selected,
        Err(error) => {
            eprintln!("xnet: {error}");
            return ExitCode::from(exit::USAGE as u8);
        }
    };
    if selected.len() < 2 {
        eprintln!(
            "xnet: --hosts {selector}: need at least two hosts for pairs (selected {})",
            selected.len()
        );
        return ExitCode::from(exit::USAGE as u8);
    }
    let mut pairs: Vec<(&x_hosts::Host, &x_hosts::Host)> = Vec::new();
    for i in 0..selected.len() {
        for j in i + 1..selected.len() {
            pairs.push((selected[i], selected[j]));
        }
    }
    let estimate = pairs.len() as f64 * options.duration_seconds;
    let estimate_with_setup = estimate + pairs.len() as f64 * 2.0;
    if !cli.json {
        eprintln!(
            "Testing {} pair(s) sequentially from hosts.toml selection {selector:?}:",
            pairs.len()
        );
        for (i, (a, b)) in pairs.iter().enumerate() {
            eprintln!("  {}. {} <-> {}", i + 1, a.name, b.name);
        }
        eprintln!(
            "Estimated runtime: {} pair(s) × {:.1} s = {:.0} s of tests, about {:.0} s including connection setup",
            pairs.len(),
            options.duration_seconds,
            estimate,
            estimate_with_setup
        );
    } else {
        let _ = writeln!(
            io::stderr(),
            "xnet: {} pair(s), estimated {:.0} s (about {:.0} s with setup)",
            pairs.len(),
            estimate,
            estimate_with_setup
        );
    }
    if !yes {
        let _ = write!(io::stderr(), "Proceed with sequential tests? [y/N] ");
        let _ = io::stderr().flush();
        let mut answer = String::new();
        let _ = io::stdin().read_line(&mut answer);
        if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            eprintln!("Cancelled.");
            return ExitCode::SUCCESS;
        }
    }

    let mut outcomes: Vec<PairOutcome> = Vec::new();
    let mut any_error = false;
    for (index, (a, b)) in pairs.iter().enumerate() {
        let _ = writeln!(
            io::stderr(),
            "xnet: pair {}/{}: {} <-> {}",
            index + 1,
            pairs.len(),
            a.name,
            b.name
        );
        let client_is_a;
        let result: Result<TestReport, String> = if a.is_local() {
            client_is_a = true;
            let mut progress = |message: &str| {
                let _ = writeln!(io::stderr(), "  {message}");
            };
            linktest::run_test_host(&b.name, options, &mut progress)
        } else if b.is_local() {
            client_is_a = false;
            let mut progress = |message: &str| {
                let _ = writeln!(io::stderr(), "  {message}");
            };
            linktest::run_test_host(&a.name, options, &mut progress)
        } else {
            client_is_a = true;
            (|| -> Result<TestReport, String> {
                let route_a = hosts::route_of_host(a)?;
                let route_b = hosts::route_of_host(b)?;
                let peer = linktest::StartedPeer::start(&route_b)?;
                let result = peer.run_client_from(&route_a, &route_b, &b.name, options);
                peer.stop();
                result
            })()
        };
        if let Err(message) = &result {
            any_error = true;
            let _ = writeln!(io::stderr(), "  failed: {message}");
        }
        outcomes.push(PairOutcome {
            a: a.name.clone(),
            b: b.name.clone(),
            client_is_a,
            result,
        });
    }

    if cli.json {
        let payload: Vec<PairJson> = outcomes
            .iter()
            .map(|outcome| PairJson {
                pair: [outcome.a.clone(), outcome.b.clone()],
                client: if outcome.client_is_a {
                    outcome.a.clone()
                } else {
                    outcome.b.clone()
                },
                result: outcome.result.as_ref().ok().cloned(),
                error: outcome.result.as_ref().err().cloned(),
            })
            .collect();
        let mut stdout = io::stdout().lock();
        if serde_json::to_writer(&mut stdout, &payload).is_err() || writeln!(stdout).is_err() {
            return ExitCode::from(exit::IO_ERR as u8);
        }
    } else {
        let summaries: Vec<ui::PairSummary<'_>> = outcomes
            .iter()
            .map(|outcome| ui::PairSummary {
                a: &outcome.a,
                b: &outcome.b,
                client_is_a: outcome.client_is_a,
                result: outcome.result.as_ref().map_err(String::as_str),
            })
            .collect();
        let mut stdout = io::stdout().lock();
        for line in ui::render_pair_summary(&summaries, width, &palette) {
            if writeln!(stdout, "{line}").is_err() {
                return ExitCode::from(exit::IO_ERR as u8);
            }
        }
    }
    if any_error {
        ExitCode::from(exit::PARTIAL as u8)
    } else {
        ExitCode::SUCCESS
    }
}

// ---------------------------------------------------------------------------------------------
// Path diagnostics

fn run_path(cli: &Cli, host: &str, options: PathOptions) -> ExitCode {
    let tty = io::stdout().is_terminal();
    let palette = Palette::detect(tty, cli.color);
    let (width, _) = if tty {
        let (cols, rows) = x_term::live::terminal_size();
        (cols.max(60), rows)
    } else {
        (100, 24)
    };
    match path::probe(host, &options) {
        Ok(report) => {
            if cli.json {
                let mut stdout = io::stdout().lock();
                if serde_json::to_writer(&mut stdout, &report).is_err() || writeln!(stdout).is_err()
                {
                    return ExitCode::from(exit::IO_ERR as u8);
                }
            } else {
                let mut stdout = io::stdout().lock();
                for line in ui::render_path_report(&report, width, &palette) {
                    if writeln!(stdout, "{line}").is_err() {
                        return ExitCode::from(exit::IO_ERR as u8);
                    }
                }
            }
            if report.reached {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(exit::PARTIAL as u8)
            }
        }
        Err(path::PathError::Unavailable(message)) => {
            eprintln!("xnet: path diagnostics unavailable: {message}");
            ExitCode::from(exit::UNAVAILABLE as u8)
        }
        Err(path::PathError::Resolve(message)) => {
            eprintln!("xnet: {message}");
            ExitCode::from(68u8) // sysexits.h EX_NOHOST
        }
        Err(path::PathError::Io(message)) => {
            eprintln!("xnet: path probe failed: {message}");
            ExitCode::from(exit::IO_ERR as u8)
        }
    }
}

#[cfg(test)]
mod docs_tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn man_page_and_completions() {
        x_docs::check(Cli::command(), include_str!("../man/xnet.roff"));
    }

    #[test]
    fn cli_accepts_new_options() {
        assert!(Cli::try_parse_from(["xnet", "--json"]).is_ok());
        assert!(Cli::try_parse_from(["xnet", "--names", "--once"]).is_ok());
        assert!(
            Cli::try_parse_from([
                "xnet",
                "test",
                "apollo",
                "--duration",
                "5",
                "--limit",
                "100M",
                "--streams",
                "4"
            ])
            .is_ok()
        );
        assert!(Cli::try_parse_from(["xnet", "test", "--hosts", "@lan", "--yes"]).is_ok());
        assert!(Cli::try_parse_from(["xnet", "test"]).is_err());
        assert!(Cli::try_parse_from(["xnet", "test", "a", "--hosts", "@lan"]).is_err());
        assert!(Cli::try_parse_from(["xnet", "path", "example.com", "--max-hops", "10"]).is_ok());
        assert!(Cli::try_parse_from(["xnet", "--interval", "0"]).is_err());
    }
}

#[cfg(test)]
mod schedule_tests {
    use super::*;

    #[test]
    fn schedule_module_is_reachable() {
        let _ = xnet::schedule::current();
        let _ = xnet::rate::format_bits(1_000_000.0);
        let _ = xnet::hosts::host_part("a@b");
        let _ = ui::safe_text("x");
    }
}
