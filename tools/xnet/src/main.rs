use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use clap::builder::NonEmptyStringValueParser;
use clap::{Parser, Subcommand};
use x_term::{exit, fmt};
use xnet::InterfaceSample;

const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), " (", env!("XNET_GIT"), ")");

#[derive(Parser)]
#[command(
    version = VERSION,
    about = "Measure network traffic on local interfaces",
    after_help = "With no subcommand, sample Linux interfaces for one second. Per-process monitoring, link tests and path diagnostics are planned."
)]
struct Cli {
    /// Write interface rates as JSON
    #[arg(long, global = true)]
    json: bool,

    /// Resolve peer names in the process view (planned)
    #[arg(long)]
    names: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Measure throughput in both directions (planned)
    Test {
        /// Host to test
        #[arg(value_parser = NonEmptyStringValueParser::new(), required_unless_present = "hosts")]
        host: Option<String>,

        /// Test every pair in this host selection
        #[arg(long, value_name = "SELECTOR", value_parser = NonEmptyStringValueParser::new(), conflicts_with = "host")]
        hosts: Option<String>,

        /// Test duration in seconds
        #[arg(long, value_name = "SECONDS", default_value_t = 10, value_parser = clap::value_parser!(u64).range(1..))]
        duration: u64,

        /// Cap test traffic at RATE
        #[arg(long, value_name = "RATE", value_parser = NonEmptyStringValueParser::new())]
        limit: Option<String>,
    },

    /// Measure latency and packet loss along a path (planned)
    Path {
        /// Destination to probe
        #[arg(value_parser = NonEmptyStringValueParser::new())]
        host: String,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let unavailable = match cli.command {
        Some(Command::Test { .. }) => Some("link tests are not implemented yet"),
        Some(Command::Path { .. }) => Some("path diagnostics are not implemented yet"),
        None if cli.names => Some("peer name lookup is not implemented yet"),
        None if !cfg!(target_os = "linux") => Some("interface sampling requires Linux"),
        None => None,
    };
    if let Some(message) = unavailable {
        eprintln!("xnet: {message}");
        return ExitCode::from(exit::UNAVAILABLE as u8);
    }

    match show_interfaces(cli.json) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("xnet: interface snapshot failed: {error}");
            ExitCode::from(exit::for_io(error.kind()) as u8)
        }
    }
}

fn show_interfaces(json: bool) -> io::Result<()> {
    let proc = Path::new("/proc");
    let before = InterfaceSample::read(proc)?;
    thread::sleep(Duration::from_secs(1));
    let after = InterfaceSample::read(proc)?;
    let rates = after.rates_since(&before);

    let mut stdout = io::stdout().lock();
    if json {
        serde_json::to_writer(&mut stdout, &rates)?;
        return writeln!(stdout);
    }

    writeln!(
        stdout,
        "{:<16} {:>16} {:>16}",
        "INTERFACE", "RECEIVE", "SEND"
    )?;
    for row in rates {
        let interface = row.interface.escape_debug().to_string();
        let receive = display_rate(row.receive_bytes_per_second);
        let send = display_rate(row.send_bytes_per_second);
        writeln!(stdout, "{interface:<16} {receive:>16} {send:>16}")?;
    }
    Ok(())
}

fn display_rate(bytes_per_second: Option<f64>) -> String {
    bytes_per_second.map_or_else(
        || "unknown".to_owned(),
        |rate| format!("{}/s", fmt::size(rate.round() as u64)),
    )
}

#[cfg(test)]
mod docs_tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn man_page_and_completions() {
        x_docs::check(Cli::command(), include_str!("../man/xnet.roff"));
    }
}
