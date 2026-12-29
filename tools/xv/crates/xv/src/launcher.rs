//! Terminal launcher for the console and the desktop, backed by xv's paired host store.
use std::io::{self, IsTerminal, Write};
use std::time::Duration;

use anyhow::Result;
use crossterm::{
    cursor::{Hide, MoveTo, Show},
    event::{self, Event, KeyCode, KeyEventKind, KeyModifiers},
    execute, queue,
    style::Print,
    terminal::{self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen},
};
use xv_viewer::{MenuController, MenuPress};

use crate::config::{Config, Paths};
use crate::hosts::Hosts;
use crate::view::Target;

pub fn available() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal()
}

struct Entry {
    title: String,
    search: String,
    target: Target,
    app: Option<String>,
}

fn entries(paths: &Paths, config: &Config) -> Vec<Entry> {
    let hosts = Hosts::load(&paths.viewer_dir());
    let discovered = crate::list::browse(Duration::from_millis(600), &hosts);
    let mut entries = Vec::new();
    for host in hosts.list() {
        let awake = discovered
            .iter()
            .any(|server| server.saved_as.as_deref() == Some(&host.name));
        let state = if awake {
            " · online"
        } else if !host.wake_targets.is_empty() {
            " · Wake-on-LAN"
        } else {
            ""
        };
        let default = config
            .viewer_profile(&host.name, Some(crate::config::Mode::Play))
            .settings
            .launch_app;
        let desktop_row = default.is_some();
        let target = || Target {
            label: host.name.clone(),
            address: host.address.clone(),
            saved: Some(host.clone()),
        };
        entries.push(Entry {
            title: match &default {
                Some(app) => format!("{} · {app}{state}", host.name),
                None => format!("{}{state}", host.name),
            },
            search: format!("{} {}", host.name, default.as_deref().unwrap_or("")).to_lowercase(),
            target: target(),
            app: default,
        });
        for app in host
            .apps
            .iter()
            .filter(|app| app.id != "desktop" || desktop_row)
        {
            entries.push(Entry {
                title: format!("    {}", app.name),
                search: format!("{} {}", host.name, app.name).to_lowercase(),
                target: target(),
                app: Some(app.id.clone()),
            });
        }
    }
    for server in discovered.into_iter().filter(|server| !server.paired) {
        entries.push(Entry {
            search: server.name.to_lowercase(),
            title: format!("{} · online", server.name),
            target: Target {
                label: server.name,
                address: server.address,
                saved: None,
            },
            app: None,
        });
    }
    entries
}

struct Terminal;

impl Terminal {
    fn open() -> Result<Self> {
        terminal::enable_raw_mode()?;
        let guard = Self;
        execute!(io::stdout(), EnterAlternateScreen, Hide)?;
        Ok(guard)
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), Show, LeaveAlternateScreen);
        let _ = terminal::disable_raw_mode();
    }
}

pub fn pick(paths: &Paths, config: &Config) -> Result<Option<(Target, Option<String>)>> {
    let mut entries = entries(paths, config);
    let mut filtered: Vec<_> = (0..entries.len()).collect();
    let mut query = String::new();
    let mut selected = 0usize;
    let mut pad = MenuController::new().ok();
    let _terminal = Terminal::open()?;
    let mut redraw = true;
    loop {
        if redraw {
            draw(&entries, &filtered, &query, selected, pad.is_some())?;
            redraw = false;
        }
        let mut action = pad.as_mut().and_then(MenuController::poll);
        if event::poll(Duration::from_millis(35))? {
            match event::read()? {
                Event::Key(key) if key.kind != KeyEventKind::Release => match key.code {
                    KeyCode::Up => action = Some(MenuPress::Up),
                    KeyCode::Down => action = Some(MenuPress::Down),
                    KeyCode::Enter => action = Some(MenuPress::Accept),
                    KeyCode::Esc => action = Some(MenuPress::Back),
                    KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        return Ok(None);
                    }
                    KeyCode::Char(ch) if !ch.is_control() && query.len() < 160 => {
                        query.push(ch);
                        redraw = true;
                    }
                    KeyCode::Backspace => redraw = query.pop().is_some(),
                    _ => {}
                },
                Event::Resize(..) => draw(&entries, &filtered, &query, selected, pad.is_some())?,
                _ => {}
            }
        }
        if redraw {
            let search = query.to_lowercase();
            filtered = entries
                .iter()
                .enumerate()
                .filter_map(|(index, entry)| entry.search.contains(&search).then_some(index))
                .collect();
            selected = 0;
        }
        match action {
            Some(MenuPress::Up) => {
                selected = selected.saturating_sub(1);
                redraw = true;
            }
            Some(MenuPress::Down) => {
                selected = (selected + 1).min(filtered.len().saturating_sub(1));
                redraw = true;
            }
            Some(MenuPress::Accept) if filtered.get(selected).is_some() => {
                let entry = entries.swap_remove(filtered[selected]);
                return Ok(Some((entry.target, entry.app)));
            }
            Some(MenuPress::Back) => return Ok(None),
            _ => {}
        }
    }
}

fn draw(
    entries: &[Entry],
    filtered: &[usize],
    query: &str,
    selected: usize,
    pad: bool,
) -> Result<()> {
    let (width, height) = terminal::size()?;
    let limit = usize::from(height).saturating_sub(4).max(1);
    let first = selected.saturating_sub(limit - 1);
    let row = |text: &str| {
        text.chars()
            .filter(|ch| !ch.is_control())
            .take(usize::from(width).saturating_sub(1))
            .collect::<String>()
    };
    let mut out = io::stdout().lock();
    queue!(
        out,
        MoveTo(0, 0),
        Clear(ClearType::All),
        Print(row("xv hosts")),
        MoveTo(0, 1),
        Print(row(if pad {
            "↑↓ / D-pad select · Enter / A open · Esc / B exit"
        } else {
            "↑↓ to select · Enter to open · Esc to exit"
        }))
    )?;
    queue!(out, MoveTo(0, 2), Print(row(&format!("Filter: {query}"))))?;
    if filtered.is_empty() {
        queue!(
            out,
            MoveTo(0, 3),
            Print(row(if query.is_empty() {
                "No saved or discovered hosts"
            } else {
                "No matching hosts or games"
            }))
        )?;
    }
    for (line, &index) in filtered.iter().skip(first).take(limit).enumerate() {
        let prefix = if line + first == selected {
            "› "
        } else {
            "  "
        };
        queue!(
            out,
            MoveTo(0, 3 + line as u16),
            Print(row(&format!("{prefix}{}", entries[index].title)))
        )?;
    }
    out.flush()?;
    Ok(())
}

/// Drive another local launcher without linking it to SDL or the viewer.
pub fn controller_events(config: &Config, control_stdin: bool) -> Result<()> {
    use std::io::Write;
    let profile = config.viewer_profile("", Some(crate::config::Mode::Play));
    let shortcut = xv_viewer::MenuShortcut::new(
        profile.settings.menu_buttons.as_ref(),
        profile.settings.menu_hold_ms,
    )?;
    let mut controller = MenuController::new()?;
    crate::signal::install();
    if control_stdin {
        std::thread::spawn(|| {
            use std::io::Read;
            let _ = io::stdin().read(&mut [0]);
            crate::signal::request_stop();
        });
    }
    let mut output = io::stdout().lock();
    let mut last = None;
    while !crate::signal::stopping() {
        let (connected, press) = controller.poll_launcher(shortcut, std::time::Instant::now());
        let event = if last != Some(connected) {
            last = Some(connected);
            Some(if connected {
                "connected"
            } else {
                "disconnected"
            })
        } else {
            None
        };
        let press = press.map(|press| match press {
            MenuPress::Up => "up",
            MenuPress::Down => "down",
            MenuPress::Left => "left",
            MenuPress::Right => "right",
            MenuPress::Accept => "accept",
            MenuPress::Back => "back",
            MenuPress::Menu => "menu",
        });
        for event in event.into_iter().chain(press) {
            let written = writeln!(output, "\"{event}\"").and_then(|()| output.flush());
            match written {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::BrokenPipe => return Ok(()),
                Err(error) => return Err(error.into()),
            }
        }
        std::thread::sleep(Duration::from_millis(if connected { 25 } else { 250 }));
    }
    Ok(())
}
