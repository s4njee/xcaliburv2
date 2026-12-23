use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::{
    Terminal,
    backend::TestBackend,
    style::{Color, Modifier},
    widgets::BorderType,
};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};
use unicode_width::UnicodeWidthStr;
use xtop::{
    app::{App, Focus, Overlay, Sort},
    config::{ColorMode, Command, Config},
    theme::{Theme, ThemeCatalog},
    ui,
};

fn key(app: &mut App, ch: char) {
    app.handle(Event::Key(KeyEvent::new(
        KeyCode::Char(ch),
        KeyModifiers::NONE,
    )));
}

fn render(app: &mut App, width: u16, height: u16) -> ratatui::buffer::Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|frame| ui::draw(frame, app)).unwrap();
    terminal.backend().buffer().clone()
}

struct Yaml(PathBuf);
impl Yaml {
    fn new(text: &str) -> Self {
        static ID: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "xtop-theme-{}-{}.yaml",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&path, text).unwrap();
        Self(path)
    }
    fn arg(&self) -> String {
        self.0.to_str().unwrap().to_owned()
    }
}
impl Drop for Yaml {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
fn extracted_palettes_render_in_every_color_mode_and_compact_layout() {
    let catalog = ThemeCatalog::default();
    assert_eq!(catalog.names().count(), 18);
    for name in catalog.names() {
        for mode in [ColorMode::Rgb, ColorMode::Indexed, ColorMode::Mono] {
            let mut config = Config {
                color: mode,
                ascii: mode == ColorMode::Mono,
                ..Config::default()
            };
            config.themes.select(name).unwrap();
            let mut app = App::fixture(config);
            for (width, height) in [(120, 40), (80, 24), (60, 18), (40, 12)] {
                let buffer = render(&mut app, width, height);
                assert!(
                    buffer.content.iter().enumerate().all(|(index, cell)| {
                        // ratatui resets the hidden continuation cell after a wide glyph.
                        if index > 0 && buffer.content[index - 1].symbol().width() == 2 {
                            return true;
                        }
                        match mode {
                            ColorMode::Rgb => {
                                matches!((cell.fg, cell.bg), (Color::Rgb(..), Color::Rgb(..)))
                            }
                            ColorMode::Indexed => matches!(
                                (cell.fg, cell.bg),
                                (Color::Indexed(..), Color::Indexed(..))
                            ),
                            ColorMode::Mono => cell.fg == Color::Reset && cell.bg == Color::Reset,
                        }
                    }),
                    "{name} / {mode:?} {width}x{height}"
                );
                if mode == ColorMode::Mono {
                    assert!(!buffer.content.iter().any(|cell| {
                        cell.symbol()
                            .chars()
                            .any(|c| ('\u{2800}'..='\u{28ff}').contains(&c))
                    }));
                    assert!(
                        buffer[(app.table_rows.x, app.table_rows.y)]
                            .modifier
                            .contains(Modifier::REVERSED)
                    );
                }
                if width >= 60 {
                    let header: String = (0..width).map(|x| buffer[(x, 0)].symbol()).collect();
                    assert!(header.contains(&format!("t:{name}")), "{header}");
                }
            }
        }
    }
    let mut config = Config {
        color: ColorMode::Rgb,
        ..Config::default()
    };
    config.themes.select("md7-dracula").unwrap();
    assert_eq!(Theme::new(&config).background, Color::Rgb(40, 42, 54));
    assert_eq!(Theme::new(&config).gpu, Color::Rgb(255, 154, 154));
    config.themes.select("glass").unwrap();
    assert_eq!(Theme::new(&config).border, Color::Rgb(110, 111, 115));
}

#[test]
fn yaml_inherits_tokens_supports_forward_references_and_styles_the_selection() {
    let yaml = r##"
theme: custom
themes:
  custom:
    extends: parent
    colors:
      gpu: {rgb: "#112233", indexed: 123}
      selected: "#eeeeee"
      selected_text: "#010203"
      focused_border: "#ffffff"
    border: double
    emphasis: false
    glyphs: {meter_full: "#", meter_empty: ".", graph_grid: "+", selection: "*"}
  parent:
    extends: md7-dracula
    colors: {cpu: "#00ff00"}
"##;
    let mut config = Config {
        color: ColorMode::Rgb,
        ascii: false,
        themes: ThemeCatalog::default().with_yaml(yaml).unwrap(),
        ..Config::default()
    };
    let theme = Theme::new(&config);
    assert_eq!(config.themes.name(), "custom");
    assert_eq!(theme.cpu, Color::Rgb(0, 255, 0));
    assert_eq!(theme.gpu, Color::Rgb(17, 34, 51));
    assert_eq!(theme.background, Color::Rgb(40, 42, 54));
    assert_eq!(theme.border_type(), BorderType::Double);
    assert!(!theme.value(theme.gpu).add_modifier.contains(Modifier::BOLD));
    let mut app = App::fixture(config.clone());
    app.focus = Focus::Gpu;
    let buffer = render(&mut app, 120, 40);
    let selected = &buffer[(app.table_rows.x, app.table_rows.y)];
    assert_eq!(selected.symbol(), "*");
    assert_eq!(selected.fg, Color::Rgb(1, 2, 3));
    assert_eq!(selected.bg, Color::Rgb(238, 238, 238));
    let gpu = ui::layout::Areas::new(buffer.area).gpu;
    assert_eq!(buffer[(gpu.x, gpu.y)].symbol(), "╔");
    assert_eq!(buffer[(gpu.x, gpu.y)].fg, Color::Rgb(255, 255, 255));
    config.color = ColorMode::Indexed;
    let indexed = Theme::new(&config);
    assert_eq!(indexed.gpu, Color::Indexed(123));
    assert_eq!(indexed.cpu, Color::Indexed(46));
    config.ascii = true;
    assert_eq!(Theme::new(&config).selection_marker, '>');
    assert_eq!(Theme::new(&config).meter_full, '|');
}

#[test]
fn malformed_yaml_and_unsafe_or_unknown_tokens_are_rejected() {
    for yaml in [
        "theme: [",
        "theme: missing",
        "oops: true",
        "themes: {xtop: {}}",
        "themes: {bad: {extends: missing}}",
        "themes: {a: {extends: b}, b: {extends: a}}",
        "themes: {bad: {colour: red}}",
        "themes: {bad: {colors: {cpus: '#ffffff'}}}",
        "themes: {bad: {colors: {cpu: '#xyzxyz'}}}",
        "themes: {bad: {colors: {cpu: '#fff'}}}",
        "themes: {bad: {colors: {cpu: {rgb: '#ffffff', indexed: 256}}}}",
        "themes: {bad: {colors: {cpu: '#000000', cpu: '#ffffff'}}}",
        "themes: {bad: {border: bubbly}}",
        "themes: {bad: {glyphs: {selection: '界'}}}",
        "themes: {bad: {glyphs: {selection: '\u{0301}'}}}",
        "themes: {bad: {glyphs: {selection: '\u{001b}'}}}",
        "themes: {bad: {glyphs: {selection: 'xx'}}}",
        "themes: {BAD: {}}",
        "themes: {bad: {}, bad: {}}",
    ] {
        assert!(
            ThemeCatalog::default().with_yaml(yaml).is_err(),
            "accepted {yaml:?}"
        );
    }
}

#[test]
fn cli_overrides_yaml_preference_and_reports_config_errors_before_terminal_setup() {
    let yaml = Yaml::new(include_str!("../themes/config.example.yaml"));
    let parse = |options: &[&str]| {
        let args = ["--config".to_owned(), yaml.arg()]
            .into_iter()
            .chain(options.iter().map(|s| s.to_string()));
        let Command::Run(config) = Config::parse(args).unwrap() else {
            panic!("expected app config")
        };
        config
    };
    assert_eq!(parse(&[]).themes.name(), "midnight");
    assert_eq!(
        parse(&["--theme=light", "--color=never", "--ascii"])
            .themes
            .name(),
        "light"
    );
    let mono = parse(&["--theme", "high-contrast", "--color", "never", "--ascii"]);
    assert_eq!(Theme::new(&mono).gpu, Color::Reset);
    assert!(Theme::new(&mono).ascii);
    let list = std::process::Command::new(env!("CARGO_BIN_EXE_xtop"))
        .args(["--config", &yaml.arg(), "--list-themes"])
        .output()
        .unwrap();
    assert!(list.status.success());
    assert_eq!(String::from_utf8(list.stdout).unwrap().lines().count(), 19);
    let bad = Yaml::new("themes: {bad: {colors: {gpu: 'nope'}}}");
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_xtop"))
        .args(["--config", &bad.arg(), "--fixture"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains(&bad.arg()));
    assert!(stderr.contains("invalid color"));
    assert!(!stderr.contains('\u{001b}'));
    let huge = Yaml::new(&" ".repeat(65_537));
    assert!(
        ThemeCatalog::default()
            .load(&huge.0)
            .unwrap_err()
            .contains("64 KiB")
    );
}

#[test]
fn theme_keys_wrap_preserve_workflow_and_are_text_in_search() {
    let mut app = App::fixture(Config {
        color: ColorMode::Rgb,
        ascii: false,
        ..Config::default()
    });
    app.sort = Sort::Memory;
    app.descending = false;
    app.focus = Focus::Gpu;
    app.query = "safari".into();
    app.rebuild();
    let selection = app.selected;
    let visible = app.visible.clone();
    let name = app.config.themes.name().to_owned();
    let palette = app.theme.background;
    key(&mut app, 't');
    assert_ne!(app.config.themes.name(), name);
    assert_ne!(app.theme.background, palette);
    assert_eq!(app.sort, Sort::Memory);
    assert!(!app.descending);
    assert_eq!(app.focus, Focus::Gpu);
    assert_eq!(app.selected, selection);
    assert_eq!(app.visible, visible);
    key(&mut app, 'T');
    assert_eq!(app.config.themes.name(), name);
    for _ in 0..app.config.themes.names().count() {
        key(&mut app, 't');
    }
    assert_eq!(app.config.themes.name(), name);
    key(&mut app, 'T'); // wraps backwards from xtop
    let last = app.config.themes.names().last().unwrap().to_owned();
    assert_eq!(app.config.themes.name(), last);
    key(&mut app, 't');
    app.overlay = Some(Overlay::Help);
    key(&mut app, 't');
    assert_eq!(app.overlay, Some(Overlay::Help));
    app.overlay = None;
    app.searching = true;
    let active = app.config.themes.name().to_owned();
    key(&mut app, 't');
    assert_eq!(app.query, "safarit");
    assert_eq!(app.config.themes.name(), active);
    let mut release = KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE);
    release.kind = KeyEventKind::Release;
    assert!(!app.handle(Event::Key(release)));
}
