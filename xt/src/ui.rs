use std::io::{self, IsTerminal, Write};
use std::time::Duration;

use crossterm::{
    cursor,
    event::{self, Event, KeyCode, KeyModifiers},
    execute, terminal,
};
use x_term::{
    Role, Theme,
    event::{Events, Kind, Value},
};
use x_time::format_short;

use crate::cli::{Cli, Progress, VERSION};
use crate::clock::{Clock, FRAME};
use crate::process::{Outcome, Signals};

pub struct Status {
    progress: Progress,
    quiet: bool,
    verbose: bool,
    events: Option<Events<Box<dyn Write>>>,
    pub theme: Theme,
}

impl Status {
    pub fn new(cli: &Cli, payload: bool) -> Self {
        let events = (cli.progress == Progress::Json).then(|| {
            let out: Box<dyn Write> = if payload {
                Box::new(io::stderr())
            } else {
                Box::new(io::stdout())
            };
            Events::new(out, "xt", VERSION, None)
        });
        Self {
            progress: cli.progress,
            quiet: cli.quiet,
            verbose: cli.verbose,
            events,
            theme: Theme::detect(io::stderr().is_terminal(), cli.color, None),
        }
    }

    pub fn live(&self) -> Option<x_term::Live> {
        (!self.quiet
            && matches!(self.progress, Progress::Auto | Progress::Always)
            && (self.progress == Progress::Always || io::stderr().is_terminal()))
        .then(|| x_term::Live::stderr(self.theme))
    }

    pub fn emit(&mut self, kind: Kind, fields: &[(&str, Value)]) {
        if let Some(events) = &mut self.events {
            let _ = events.emit(kind, fields);
        }
    }

    pub fn message(&mut self, message: &str) {
        self.emit(Kind::Item, &[("message", message.into())]);
        if self.events.is_none() && !self.quiet {
            eprintln!("xt: {message}");
        }
    }

    pub fn trace(&mut self, message: &str) {
        if self.verbose {
            self.message(message);
        }
    }

    pub fn warning(&mut self, message: &str) {
        if let Some(events) = &mut self.events {
            let _ = events.warning(message, &[]);
        } else {
            eprintln!("xt: {message}");
        }
    }

    pub fn error(&mut self, message: &str) {
        if let Some(events) = &mut self.events {
            let _ = events.error("xt", message, &[]);
        } else {
            eprintln!("xt: {message}");
        }
    }

    pub fn question(&mut self, message: &str) {
        if let Some(events) = &mut self.events {
            let _ = events.question("far-future", message, &["yes", "no"]);
        }
    }

    pub fn done(&mut self, code: i32) {
        if let Some(events) = &mut self.events {
            let _ = events.done(code, &[]);
        }
    }

    pub fn remaining(
        &mut self,
        remaining: Duration,
        live: &mut Option<x_term::Live>,
    ) -> io::Result<()> {
        self.emit(
            Kind::Progress,
            &[("remaining_ms", (remaining.as_millis() as u64).into())],
        );
        if let Some(live) = live {
            let label = live.theme().bold(Role::Accent, &format_short(remaining));
            live.draw_text(&[x_term::text::truncate(
                &format!("Remaining  {label}"),
                live.columns(),
                live.theme().ellipsis(),
            )])?;
        }
        Ok(())
    }
}

pub fn stopwatch(clock: Clock, signals: &Signals, status: &mut Status) -> anyhow::Result<i32> {
    let started = clock.now()?;
    let _raw = Raw::new()?;
    let mut live = status.live();
    let mut laps = Vec::new();
    let code = loop {
        if signals.received().is_some() {
            break 20;
        }
        let elapsed = clock.now()?.saturating_sub(started);
        if let Some(live) = &mut live {
            let mut row = format!("{}  Space lap  q quit", format_short(elapsed));
            if let Some(last) = laps.last() {
                row.push_str(&format!("  Lap {}  {}", laps.len(), format_short(*last)));
            }
            live.draw_text(&[x_term::text::truncate(
                &row,
                live.columns(),
                live.theme().ellipsis(),
            )])?;
        }
        match read_key(FRAME)? {
            Some(KeyCode::Char('q') | KeyCode::Esc) => break 0,
            Some(KeyCode::Null) => break 20,
            Some(KeyCode::Char(' ')) => {
                let lap = clock.now()?.saturating_sub(started);
                laps.push(lap);
                status.emit(
                    Kind::Item,
                    &[
                        ("lap", laps.len().into()),
                        ("elapsed_ms", (lap.as_millis() as u64).into()),
                    ],
                );
            }
            _ => {}
        }
    };
    drop(live);
    drop(_raw);
    if status.events.is_none() {
        let mut out = io::stdout().lock();
        let mut previous = Duration::ZERO;
        for (i, lap) in laps.into_iter().enumerate() {
            writeln!(
                out,
                "Lap {}  {}  (+{})",
                i + 1,
                format_short(lap),
                format_short(lap - previous)
            )?;
            previous = lap;
        }
        writeln!(
            out,
            "Elapsed  {}",
            format_short(clock.now()?.saturating_sub(started))
        )?;
    }
    Ok(code)
}

pub struct Raw(bool);

impl Raw {
    fn new() -> io::Result<Self> {
        let tty = io::stdin().is_terminal();
        if tty {
            terminal::enable_raw_mode()?;
        }
        Ok(Self(tty))
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        if self.0 {
            let _ = terminal::disable_raw_mode();
        }
    }
}

fn read_key(wait: Duration) -> io::Result<Option<KeyCode>> {
    if !io::stdin().is_terminal() {
        std::thread::sleep(wait);
        return Ok(None);
    }
    if event::poll(wait)?
        && let Event::Key(key) = event::read()?
    {
        return Ok(Some(
            if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
                KeyCode::Null
            } else {
                key.code
            },
        ));
    }
    Ok(None)
}

pub struct OutputWatch {
    screen: bool,
    previous: Option<Vec<u8>>,
    theme: Theme,
}

impl OutputWatch {
    pub fn new(cli: &Cli) -> io::Result<Self> {
        let screen = io::stdout().is_terminal();
        let watch = Self {
            screen,
            previous: None,
            theme: Theme::detect(screen, cli.color, None),
        };
        if screen {
            execute!(io::stdout(), terminal::EnterAlternateScreen, cursor::Hide)?;
        }
        Ok(watch)
    }

    pub fn show(&mut self, result: &mut Outcome, label: &str, diff: bool) -> io::Result<bool> {
        let bytes = result.output.take().unwrap_or_default();
        let changed = self
            .previous
            .as_ref()
            .is_some_and(|previous| *previous != bytes);
        let mut out = io::stdout().lock();
        if self.screen {
            use crossterm::queue;

            let (cols, rows) = terminal::size()?;
            let cols = usize::from(cols.saturating_sub(1));
            let now = x_time::now();
            let header = format!(
                "{:02}:{:02}:{:02}  exit {}  {label}",
                now.hour(),
                now.minute(),
                now.second(),
                result.code,
            );
            queue!(
                out,
                cursor::MoveTo(0, 0),
                terminal::Clear(terminal::ClearType::All)
            )?;
            out.write_all(x_term::text::clip(&printable(&header), cols).as_bytes())?;
            let current = String::from_utf8_lossy(&bytes);
            let previous = self.previous.as_deref().map(String::from_utf8_lossy);
            let mut old = previous.as_deref().map(str::lines);
            for (i, line) in current
                .lines()
                .take(usize::from(rows.saturating_sub(1)))
                .enumerate()
            {
                let before = old.as_mut().map(|lines| lines.next().unwrap_or(""));
                queue!(out, cursor::MoveTo(0, (i + 1) as u16))?;
                let line = printable(line);
                let rendered = if diff && let Some(before) = before {
                    highlight(&line, &printable(before), cols, &self.theme)
                } else {
                    x_term::text::clip(&line, cols)
                };
                out.write_all(rendered.as_bytes())?;
            }
        } else {
            out.write_all(&bytes)?;
        }
        out.flush()?;
        self.previous = Some(bytes);
        Ok(changed)
    }
}

impl Drop for OutputWatch {
    fn drop(&mut self) {
        if self.screen {
            let _ = execute!(io::stdout(), cursor::Show, terminal::LeaveAlternateScreen);
        }
    }
}

fn printable(line: &str) -> String {
    let mut result = String::new();
    for ch in line.chars() {
        match ch {
            '\t' => result.push_str("    "),
            ch if !ch.is_control() => result.push(ch),
            _ => result.push('�'),
        }
    }
    result
}

// Bound the edit matrix to visible text. Very wide edits use the shared prefix and suffix.
fn highlight(line: &str, before: &str, cols: usize, theme: &Theme) -> String {
    if line == before || !theme.colored() {
        return x_term::text::clip(line, cols);
    }
    let prefix: usize = line
        .chars()
        .zip(before.chars())
        .take_while(|(a, b)| a == b)
        .map(|(ch, _)| ch.len_utf8())
        .sum();
    let suffix: usize = line[prefix..]
        .chars()
        .rev()
        .zip(before[prefix..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(ch, _)| ch.len_utf8())
        .sum();
    let end = line.len() - suffix;
    let clipped = x_term::text::clip(line, cols);
    let old_end = before.len() - suffix;
    let old: Vec<_> = before[prefix..old_end].chars().take(257).collect();
    let prefix = prefix.min(clipped.len());
    let end = end.min(clipped.len());
    let visible = &clipped[prefix..end];
    let new: Vec<_> = visible.chars().take(257).collect();
    let change = if old.len() > 256 || new.len() > 256 {
        theme.bold(Role::Accent, visible)
    } else {
        render_edits(&old, &new, theme)
    };
    format!("{}{change}{}", &clipped[..prefix], &clipped[end..])
}

fn render_edits(old: &[char], new: &[char], theme: &Theme) -> String {
    let stride = new.len() + 1;
    let mut common = vec![0_u16; (old.len() + 1) * stride];
    for (i, &a) in old.iter().enumerate().rev() {
        for (j, &b) in new.iter().enumerate().rev() {
            let down = (i + 1) * stride + j;
            let right = i * stride + j + 1;
            common[i * stride + j] = if a == b {
                1 + common[down + 1]
            } else {
                common[down].max(common[right])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut added = String::new();
    let mut output = String::new();
    while j < new.len() {
        if old.get(i) == Some(&new[j]) {
            if !added.is_empty() {
                output.push_str(&theme.bold(Role::Accent, &added));
                added.clear();
            }
            output.push(new[j]);
            i += 1;
            j += 1;
        } else if i < old.len() && common[(i + 1) * stride + j] >= common[i * stride + j + 1] {
            i += 1;
        } else {
            added.push(new[j]);
            j += 1;
        }
    }
    if !added.is_empty() {
        output.push_str(&theme.bold(Role::Accent, &added));
    }
    output
}
