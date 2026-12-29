mod activation;
mod diagnostics;
mod launcher;
mod measure;
mod settings;
mod shell;
mod tray;
mod window;

use std::io;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use xxv_core::{Appearance, BackgroundTint, Choice};

#[derive(Parser)]
#[command(version, about)]
struct Args {
    /// Open a session on a machine by name or address.
    host: Option<String>,
    /// Use an invitation from the other computer.
    #[arg(long, requires = "host")]
    invited: bool,
    /// Request a specific video codec for the session.
    #[arg(long, requires = "host")]
    codec: Option<String>,

    /// Open Settings.
    #[arg(long)]
    settings: bool,
    /// Select a page when opening Settings.
    #[arg(long, value_enum, requires = "settings")]
    settings_page: Option<settings::Page>,
    /// Open the Sharing page.
    #[arg(long, conflicts_with_all = ["host", "settings"])]
    sharing: bool,
    /// Open the guest invitation dialog.
    #[arg(long, requires = "sharing")]
    invite_guest: bool,
    /// Write timing events to stdout and viewer statistics to a new directory.
    #[arg(long, value_name = "NEW_DIRECTORY")]
    measure_dir: Option<std::path::PathBuf>,
    /// End the measured viewer session after this many presented frames.
    #[arg(long, requires = "measure_dir", default_value_t = 120, value_parser = clap::value_parser!(u64).range(1..))]
    measure_frames: u64,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Run the sharing status item for the current desktop.
    Tray,
    /// Print shareable local diagnostics.
    Diagnostics,
    /// Open an interactive shell using an entry in the suite’s hosts.toml.
    Shell { name: String },
    /// Print or change xxv's appearance settings.
    Appearance {
        /// Set the theme (system, dark, light, blackbird, blackbird-light, macos-dark,
        /// macos-light or high-contrast).
        #[arg(long, value_parser = parse_theme)]
        theme: Option<Choice>,
        /// Set the dark background (theme, neutral, blue, violet, green, teal, red or brown).
        #[arg(long, value_parser = parse_background)]
        background: Option<BackgroundTint>,
    },
}

fn parse_theme(value: &str) -> Result<Choice, String> {
    Choice::from_token(value).ok_or_else(|| format!("unknown theme {value:?}"))
}

fn parse_background(value: &str) -> Result<BackgroundTint, String> {
    BackgroundTint::from_token(value).ok_or_else(|| format!("unknown background {value:?}"))
}

fn main() -> ExitCode {
    let started = std::time::Instant::now();
    let args = Args::parse();
    if let Some(command) = args.command {
        let result = match command {
            Command::Appearance { theme, background } => {
                edit_appearance(theme, background).map(|()| true)
            }
            Command::Shell { name } => shell::run(&name),
            Command::Tray => tray::run().map(|()| true),
            Command::Diagnostics => {
                print!(
                    "{}",
                    diagnostics::report(
                        diagnostics::local_adapter(None).as_ref(),
                        xxv_core::diagnostics::RouteKind::Unknown,
                        &xxv_core::diagnostics::Journal::default(),
                        &xxv_core::diagnostics::Journal::default(),
                    )
                );
                Ok(true)
            }
        };
        return match result {
            Ok(true) => ExitCode::SUCCESS,
            Ok(false) => ExitCode::FAILURE,
            Err(err) => {
                eprintln!("xxv: {err}");
                ExitCode::FAILURE
            }
        };
    }
    let startup = args.host.map(|host| launcher::Startup {
        host,
        invited: args.invited,
        codec: args.codec,
    });
    if let Some(directory) = args.measure_dir {
        if let Err(err) = measure::start(directory, args.measure_frames, started) {
            eprintln!("xxv: could not start measurement: {err}");
            return ExitCode::FAILURE;
        }
    } else {
        tray::launch();
    }
    let settings = args
        .settings
        .then(|| args.settings_page.unwrap_or(settings::Page::Appearance));
    window::run(settings, args.sharing, args.invite_guest, startup);
    ExitCode::SUCCESS
}

fn edit_appearance(theme: Option<Choice>, background: Option<BackgroundTint>) -> io::Result<()> {
    let path = Appearance::config_path().ok_or_else(|| io::Error::other("no config directory"))?;
    if theme.is_some() || background.is_some() {
        Appearance::save(&path, theme, background)?;
    } else {
        let current = Appearance::load(&path)?;
        println!(
            "theme = {:?}\nbackground = {:?}",
            current.theme.token(),
            current.background.token()
        );
    }
    Ok(())
}

#[cfg(test)]
mod docs_tests {
    use clap::CommandFactory;

    #[test]
    fn man_page_and_completions() {
        x_docs::check(
            super::Args::command(),
            include_str!("../../../man/xxv.roff"),
        );
    }
}
