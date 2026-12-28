//! The terminal with the shells Windows has.
#![cfg(windows)]

use std::fs;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use xx_term::{Event, Key, Modifiers, Shell, Size, Terminal};

const SIZE: Size = Size {
    columns: 100,
    rows: 20,
    cell: (8, 16),
};

fn start(shell: Shell, folder: &std::path::Path) -> (Terminal, Receiver<Event>) {
    let (tx, rx) = channel();
    let tell = move |event| {
        let _ = tx.send(event);
    };
    (Terminal::start(shell, folder, SIZE, tell).unwrap(), rx)
}

fn shown(terminal: &Terminal) -> String {
    let rows = terminal.screen().rows;
    rows.iter().map(|row| row.text() + "\n").collect()
}

fn until(what: &str, terminal: &Terminal, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(
            Instant::now() < end,
            "waited for {what}:\n{}",
            shown(terminal)
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// PowerShell drops what is typed while it is still busy with Ctrl+C, so wait as a person would.
fn until_prompt(terminal: &Terminal) {
    until("the prompt", terminal, || {
        shown(terminal).trim_end().ends_with('>')
    });
}

fn enter(terminal: &mut Terminal, text: &str) {
    terminal.text(text);
    assert!(terminal.key(Key::Enter, Modifiers::default()));
}

#[test]
fn each_shell_goes_to_folders_with_any_name() {
    let dir = tempfile::tempdir().unwrap();
    let windows = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    let system = |name: &str| windows.join("System32").join(name).display().to_string();
    for (at, program) in [
        Shell::of_user().program().to_owned(),
        system(r"WindowsPowerShell\v1.0\powershell.exe"),
        system("cmd.exe"),
    ]
    .into_iter()
    .enumerate()
    {
        let first = dir.path().join(format!("first {at}"));
        let odd = dir
            .path()
            .join(format!("it's; $(x) & [a] \u{e9}\u{2019} {at}"));
        fs::create_dir(&first).unwrap();
        fs::create_dir(&odd).unwrap();
        let (mut terminal, events) = start(Shell::new(program.clone()), &first);
        assert_eq!(terminal.folder().unwrap(), first);
        enter(&mut terminal, "echo one > here");
        until("the first file", &terminal, || first.join("here").exists());
        assert_eq!(terminal.folder(), None, "a command may have changed it");
        until("the prompt", &terminal, || terminal.is_idle());

        terminal.text("half");
        assert!(!terminal.go_to(&odd), "something is typed");
        until("what is typed", &terminal, || {
            shown(&terminal).trim_end().ends_with("half")
        });
        terminal.key(Key::Char('c'), Modifiers::CONTROL);
        until_prompt(&terminal);
        assert!(terminal.go_to(&odd), "{program}");
        assert_eq!(terminal.folder().unwrap(), odd);
        enter(&mut terminal, "echo two > here");
        until("the second file", &terminal, || odd.join("here").exists());

        enter(&mut terminal, "ping -n 60 127.0.0.1");
        until("the program", &terminal, || !terminal.is_idle());
        assert!(!terminal.go_to(&first));
        terminal.key(Key::Char('c'), Modifiers::CONTROL);
        until("its end", &terminal, || terminal.is_idle());
        until_prompt(&terminal);
        enter(&mut terminal, "exit");
        until("the shell's end", &terminal, || {
            events.try_iter().any(|event| event == Event::Ended)
        });
    }
}
