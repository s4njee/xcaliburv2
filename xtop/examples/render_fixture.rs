use ratatui::{
    Terminal,
    backend::{CrosstermBackend, TestBackend},
    buffer::Buffer,
};
use std::{
    fs,
    io::{self, Write},
};
use unicode_width::UnicodeWidthStr;
use xtop::{
    app::App,
    config::{Command, Config},
    ui,
};

/// Export the actual ratatui cell buffer as text and ANSI for terminal QA.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let width: u16 = args.first().map_or("120", String::as_str).parse()?;
    let height: u16 = args.get(1).map_or("40", String::as_str).parse()?;
    let destination = args.get(2).map_or("target/fixture", String::as_str);
    let options = [
        "--color".to_owned(),
        "rgb".to_owned(),
        "--no-mouse".to_owned(),
    ]
    .into_iter()
    .chain(
        args.iter()
            .skip(3)
            .filter(|arg| *arg != "--live" && !arg.starts_with("--view="))
            .cloned(),
    );
    let Command::Run(mut config) = Config::parse(options)? else {
        return Err(
            "render_fixture expects app options after width, height and destination".into(),
        );
    };
    // Buffer exports use Unicode by default, even from a TERM=dumb build runner.
    config.ascii = args.iter().skip(3).any(|arg| arg == "--ascii");
    let mut app = if args.iter().any(|arg| arg == "--live") {
        use xtop::collectors::{LiveSource, Source};
        let mut source = LiveSource::new(config.clone());
        source.sample()?;
        std::thread::sleep(config.interval);
        let mut app = App::new(config);
        app.update_snapshot(source.sample()?);
        app
    } else {
        App::fixture(config)
    };
    if let Some(view) = args.iter().find_map(|arg| arg.strip_prefix("--view=")) {
        use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
        let keys = match view {
            "settings" => vec![KeyCode::Char('s')], "detail" => vec![KeyCode::Enter],
            "tree" => vec![KeyCode::Char('v')], "pause" => vec![KeyCode::Char('p')],
            "help" => vec![KeyCode::Char('?')],
            "cores"=>vec![KeyCode::Char('C')],
            "disk"=>vec![KeyCode::Tab,KeyCode::Tab,KeyCode::Tab,KeyCode::Tab,KeyCode::Char('z')],
            "network"=>vec![KeyCode::BackTab,KeyCode::Char('z')],
            "sparklines"=>vec![KeyCode::Char('i')],
            "action" => vec![KeyCode::Char('x')],
            "force-confirm" => vec![KeyCode::Char('x'), KeyCode::Down, KeyCode::Enter],
            _ => return Err("unknown --view; choose settings, detail, tree, pause, help, action, or force-confirm".into()),
        };
        for key in keys {
            app.handle(Event::Key(KeyEvent::new(key, KeyModifiers::NONE)));
        }
    }
    let mut terminal = Terminal::new(TestBackend::new(width, height))?;
    terminal.draw(|frame| ui::draw(frame, &mut app))?;
    let buffer = terminal.backend().buffer();
    let mut text = String::new();
    for y in 0..height {
        let mut x = 0;
        while x < width {
            let symbol = buffer[(x, y)].symbol();
            text.push_str(symbol);
            x += symbol.width().max(1) as u16;
        }
        text.push('\n');
    }
    fs::write(format!("{destination}.txt"), text)?;
    let mut cells = format!("{width}\t{height}\n");
    for cell in &buffer.content {
        cells.push_str(&format!(
            "{}\t{:?}\t{:?}\n",
            cell.symbol(),
            cell.fg,
            cell.bg
        ));
    }
    fs::write(format!("{destination}.cells"), cells)?;
    let mut ansi = Vec::new();
    let mut backend = CrosstermBackend::new(&mut ansi);
    let blank = Buffer::empty(buffer.area);
    ratatui::backend::Backend::draw(&mut backend, blank.diff(buffer).into_iter())?;
    ansi.write_all(b"\x1b[0m")?;
    fs::write(format!("{destination}.ansi"), ansi)?;
    writeln!(
        io::stdout(),
        "{destination}.txt, {destination}.ansi, and {destination}.cells"
    )?;
    Ok(())
}
