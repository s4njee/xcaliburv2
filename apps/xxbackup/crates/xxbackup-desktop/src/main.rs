// Ported from xxtract crates/xxtract/src/main.rs @ 2a7f19a07d; keep in step.

use std::{cell::Cell, env, process::ExitCode, rc::Rc};
use xb_ui::{Mode, Scope, assets::Assets};

const USAGE: &str = "Usage: xxbackup-desktop [--user | --system | --gallery]

  --user       Use only the backup service of this user
  --system     Use only the backup service of this computer
  --gallery    Show the widget gallery with sample data";

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    let (mode, scope) = match (args.next().as_deref(), args.next()) {
        (None, None) => (Mode::Shell, Scope::Any),
        (Some(flag), None) if flag == "--user" => (Mode::Shell, Scope::User),
        (Some(flag), None) if flag == "--system" => (Mode::Shell, Scope::System),
        (Some(flag), None) if flag == "--gallery" => (Mode::Gallery, Scope::Any),
        (Some(flag), None) if flag == "--help" || flag == "-h" => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    let exit = Rc::new(Cell::new(ExitCode::SUCCESS));
    let startup = exit.clone();
    gpui_platform::application()
        .with_assets(Assets)
        .run(move |cx| {
            if let Err(error) = xb_ui::init(cx).and_then(|()| xb_ui::open_window(mode, scope, cx)) {
                eprintln!("Could not open xxbackup: {error:#}");
                startup.set(ExitCode::FAILURE);
                cx.quit();
                return;
            }
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            cx.activate(true);
        });
    exit.get()
}
