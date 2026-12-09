//! Terminal archive explorer. The viewport materializes metadata only for
//! visible rows and the selected preview, regardless of directory size.
use crate::diagnostics::{self, Diagnostic, Result};
use crate::listing::safe;
use crate::progress::{self, Job, Kind, Mode};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::terminal::{self, EnterAlternateScreen, LeaveAlternateScreen};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};
use ratatui::{Frame, Terminal};
use std::collections::HashSet;
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use xc_core::browse::{
    Access, ArchiveIndex, EntryKind, IndexCache, NodeId, NodeInfo, OpenOptions, TempArea,
};
use xc_core::{Error, ErrorKind};

const PREVIEW_BYTES: usize = 8192;
const PREVIEW_DELAY: Duration = Duration::from_millis(110);

struct TerminalMode;
impl TerminalMode {
    fn enter() -> io::Result<Self> {
        terminal::enable_raw_mode()?;
        let guard = Self;
        crossterm::execute!(io::stdout(), EnterAlternateScreen, crossterm::cursor::Hide)?;
        Ok(guard)
    }
}
impl Drop for TerminalMode {
    fn drop(&mut self) {
        let _ = crossterm::execute!(io::stdout(), crossterm::cursor::Show, LeaveAlternateScreen);
        let _ = terminal::disable_raw_mode();
    }
}

#[derive(Clone, Copy)]
struct Row {
    id: NodeId,
    depth: u16,
}

struct Archive {
    index: ArchiveIndex,
    expanded: HashSet<NodeId>,
    marked: HashSet<NodeId>,
    rows: Vec<Row>,
    selected: usize,
    offset: usize,
    filter: Option<String>,
    preview: String,
    preview_started: Instant,
    preview_done: bool,
    preview_scroll: u16,
}

impl Archive {
    fn new(index: ArchiveIndex) -> Self {
        let mut archive = Self {
            index,
            expanded: HashSet::new(),
            marked: HashSet::new(),
            rows: Vec::new(),
            selected: 0,
            offset: 0,
            filter: None,
            preview: String::new(),
            preview_started: Instant::now(),
            preview_done: false,
            preview_scroll: 0,
        };
        archive.rebuild();
        archive
    }

    fn rebuild(&mut self) {
        self.rows.clear();
        let tree = self.index.tree();
        if let Some(filter) = &self.filter {
            let query = filter.to_lowercase();
            let full_path = query.contains('/');
            self.rows.extend(
                (1..tree.len())
                    .map(|id| NodeId(id as u32))
                    .filter_map(|id| {
                        let matched = if full_path {
                            tree.path(id).to_lowercase().contains(&query)
                        } else {
                            tree.name(id)
                                .is_some_and(|name| name.to_lowercase().contains(&query))
                        };
                        matched.then_some(Row { id, depth: 0 })
                    }),
            );
        } else {
            let mut tree_walk = vec![tree.children(tree.root())];
            while let Some(siblings) = tree_walk.last_mut() {
                if let Some(id) = siblings.next() {
                    self.rows.push(Row {
                        id,
                        depth: (tree_walk.len() - 1).min(u16::MAX as usize) as u16,
                    });
                    if self.expanded.contains(&id) {
                        tree_walk.push(tree.children(id));
                    }
                } else {
                    tree_walk.pop();
                }
            }
        }
        self.selected = self.selected.min(self.rows.len().saturating_sub(1));
        self.changed();
    }

    fn changed(&mut self) {
        self.preview.clear();
        self.preview_started = Instant::now();
        self.preview_done = false;
        self.preview_scroll = 0;
    }

    fn step(&mut self, delta: isize) {
        let old = self.selected;
        self.selected = self
            .selected
            .saturating_add_signed(delta)
            .min(self.rows.len().saturating_sub(1));
        if self.selected != old {
            self.changed();
        }
    }

    fn current(&self) -> Option<NodeId> {
        self.rows.get(self.selected).map(|row| row.id)
    }

    fn pick(&mut self, id: NodeId) {
        if let Some(at) = self.rows.iter().position(|row| row.id == id) {
            self.selected = at;
            self.changed();
        }
    }

    fn open_folder(&mut self, id: NodeId) {
        if self.filter.take().is_some() {
            let tree = self.index.tree();
            let mut at = tree.parent(id);
            while let Some(parent) = at {
                self.expanded.insert(parent);
                at = tree.parent(parent);
            }
            self.expanded.insert(id);
        } else if !self.expanded.remove(&id) {
            self.expanded.insert(id);
        }
        self.rebuild();
        self.pick(id);
    }

    fn left(&mut self) -> bool {
        if self.filter.take().is_some() {
            self.selected = 0;
            self.rebuild();
            return true;
        }
        let Some(id) = self.current() else {
            return false;
        };
        if self.expanded.remove(&id) {
            self.rebuild();
            self.pick(id);
            return true;
        }
        let tree = self.index.tree();
        let Some(parent) = tree.parent(id).filter(|parent| *parent != tree.root()) else {
            return false;
        };
        self.pick(parent);
        true
    }

    fn update_preview(&mut self, force: bool) {
        self.preview_done = true;
        self.preview = match self.load_preview(force) {
            Ok(preview) => preview,
            Err(error) => safe(&error.to_string()),
        };
    }

    fn load_preview(&self, force: bool) -> xc_core::Result<String> {
        let tree = self.index.tree();
        let Some(node) = self.current().and_then(|id| tree.node(id)) else {
            return Ok("No matching members.".into());
        };
        if node.kind == EntryKind::Directory {
            return Ok(format!(
                "{} entries\n{} unpacked\n\nEnter to {} this folder.",
                node.entries,
                progress::amount(node.size),
                if self.expanded.contains(&node.id) {
                    "collapse"
                } else {
                    "expand"
                }
            ));
        }
        let Some(entry) = node.entry else {
            return Ok(String::new());
        };
        let info = self
            .index
            .entry(entry)
            .expect("a node references a valid entry");
        let mut result = format!("{} unpacked", progress::amount(node.size));
        if let Some(target) = info.link_target {
            result.push_str(&format!("\nLink to {}", safe(&target)));
        }
        if matches!(node.kind, EntryKind::File | EntryKind::Hardlink) {
            if !force
                && matches!(self.index.access(entry)?, Access::AfterOthers{before, ..} if before > 8 * 1024 * 1024)
            {
                result.push_str("\n\nPreview needs to decode earlier data. Press p to read it.");
            } else {
                let data = self.index.preview(entry, PREVIEW_BYTES)?;
                result.push_str("\n\n");
                result.push_str(crate::pager::preview(&data)?.as_str());
                if (data.len() as u64) < node.size {
                    result.push_str("\n[preview truncated]");
                }
            }
        }
        Ok(result)
    }

    fn marked_paths(&self) -> Vec<PathBuf> {
        let tree = self.index.tree();
        let mut marked: Vec<_> = self
            .marked
            .iter()
            .map(|&id| PathBuf::from(tree.path(id)))
            .collect();
        marked.sort_unstable();
        marked
    }
}

struct Browser {
    archives: Vec<Archive>,
    search: Option<String>,
    status: String,
    temp: TempArea,
    accent: Style,
    area_height: usize,
}
impl Browser {
    fn current(&self) -> &Archive {
        self.archives.last().expect("an archive is open")
    }
    fn current_mut(&mut self) -> &mut Archive {
        self.archives.last_mut().expect("an archive is open")
    }

    fn open(&mut self) {
        let archive = self.current();
        let Some(node) = archive
            .current()
            .and_then(|id| archive.index.tree().node(id))
        else {
            return;
        };
        if node.kind == EntryKind::Directory || node.children > 0 {
            self.current_mut().open_folder(node.id);
        } else if let Some(entry) = node.entry {
            match self
                .current()
                .index
                .open_member(entry, &self.temp, &OpenOptions::new())
            {
                Ok(inner) => self.archives.push(Archive::new(inner)),
                Err(error) => self.status = safe(&error.to_string()),
            }
        }
    }

    fn handle(&mut self, key: KeyEvent) -> xc_core::Result<Next> {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return Err(Error::new(
                ErrorKind::Cancelled,
                "archive browsing cancelled",
            ));
        }
        if let Some(input) = &mut self.search {
            match key.code {
                KeyCode::Esc => self.search = None,
                KeyCode::Enter => {
                    let filter = self.search.take().filter(|value| !value.is_empty());
                    let archive = self.current_mut();
                    archive.filter = filter;
                    archive.selected = 0;
                    archive.offset = 0;
                    archive.rebuild();
                }
                KeyCode::Backspace => {
                    input.pop();
                }
                KeyCode::Char(c) if !c.is_control() && input.len() < 512 => input.push(c),
                _ => {}
            }
            return Ok(Next::Stay);
        }
        self.status.clear();
        match key.code {
            KeyCode::Char('q') => return Ok(Next::Quit),
            KeyCode::Esc | KeyCode::Backspace => {
                if !self.current_mut().left() {
                    if self.archives.len() > 1 {
                        self.archives.pop();
                    } else if key.code == KeyCode::Esc {
                        return Ok(Next::Quit);
                    }
                }
            }
            KeyCode::Left | KeyCode::Char('h') => {
                self.current_mut().left();
            }
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => self.open(),
            KeyCode::Down | KeyCode::Char('j') => self.current_mut().step(1),
            KeyCode::Up | KeyCode::Char('k') => self.current_mut().step(-1),
            KeyCode::Home => self.current_mut().step(isize::MIN),
            KeyCode::End => self.current_mut().step(isize::MAX),
            KeyCode::PageDown => {
                let count = self.area_height as isize;
                self.current_mut().step(count);
            }
            KeyCode::PageUp => {
                let count = self.area_height as isize;
                self.current_mut().step(-count);
            }
            KeyCode::Char('[') => {
                let archive = self.current_mut();
                archive.preview_scroll = archive.preview_scroll.saturating_sub(5);
            }
            KeyCode::Char(']') => {
                let archive = self.current_mut();
                archive.preview_scroll = archive.preview_scroll.saturating_add(5);
            }
            KeyCode::Char('p') => self.current_mut().update_preview(true),
            KeyCode::Char('/') => {
                self.search = Some(self.current().filter.clone().unwrap_or_default())
            }
            KeyCode::Char(' ') => {
                let archive = self.current_mut();
                if let Some(id) = archive.current() {
                    let name = archive.index.tree().node(id);
                    if name.is_some_and(|node| node.unsafe_name.is_some()) {
                        self.status = "This name cannot be safely extracted.".into();
                    } else if !archive.marked.remove(&id) {
                        archive.marked.insert(id);
                    }
                }
            }
            KeyCode::Char('x') if !self.current().marked.is_empty() => return Ok(Next::Extract),
            KeyCode::Char('x') => self.status = "Mark a member with Space first.".into(),
            _ => {}
        }
        Ok(Next::Stay)
    }

    fn draw(&mut self, frame: &mut Frame<'_>) {
        let [header, body, footer] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(0),
            Constraint::Length(2),
        ])
        .areas(frame.area());
        let [tree_rect, preview] =
            Layout::horizontal([Constraint::Percentage(45), Constraint::Percentage(55)])
                .areas(body);
        let visible = usize::from(tree_rect.height.saturating_sub(2)).max(1);
        self.area_height = visible;
        let title = self.accent;
        let marked = self.current().marked.len();
        let status = match &self.search {
            Some(text) => format!("/{text}  (Enter to search, Esc to cancel)"),
            None if !self.status.is_empty() => self.status.clone(),
            None => format!(
                "{marked} marked · ↑↓ move · Enter open · / search · Space mark · x extract · q quit"
            ),
        };
        let extra = "Backspace back · p load preview · [ ] scroll preview";
        let archive = self.current_mut();
        if archive.selected < archive.offset {
            archive.offset = archive.selected;
        }
        if archive.selected >= archive.offset + visible {
            archive.offset = archive.selected + 1 - visible;
        }
        let tree = archive.index.tree();
        let prefix = safe(&archive.index.path().to_string_lossy());
        frame.render_widget(
            Paragraph::new(format!(
                " xc browse  ·  {} entries  ·  {prefix}",
                archive.index.len()
            ))
            .style(title),
            header,
        );
        let list_title = archive
            .filter
            .as_ref()
            .map(|filter| format!(" Search: {} ({}) ", safe(filter), archive.rows.len()))
            .unwrap_or_else(|| " Folders and files ".into());
        let lines: Vec<_> = archive
            .rows
            .iter()
            .enumerate()
            .skip(archive.offset)
            .take(visible)
            .filter_map(|(at, row)| tree.node(row.id).map(|node| (at, row, node)))
            .map(|(at, row, node)| row_line(archive, at, row, &node, title, tree_rect))
            .collect();
        frame.render_widget(
            Paragraph::new(lines).block(Block::default().borders(Borders::ALL).title(list_title)),
            tree_rect,
        );
        let preview_title = archive
            .current()
            .and_then(|id| tree.name(id))
            .map(safe)
            .unwrap_or_else(|| "Preview".into());
        let shown = if archive.preview_done {
            archive.preview.as_str()
        } else {
            "Loading preview…"
        };
        frame.render_widget(
            Paragraph::new(shown)
                .wrap(Wrap { trim: false })
                .scroll((archive.preview_scroll, 0))
                .block(Block::default().borders(Borders::ALL).title(preview_title)),
            preview,
        );
        frame.render_widget(
            Paragraph::new(vec![Line::from(status), Line::from(extra)]),
            footer,
        );
    }
}

fn row_line(
    archive: &Archive,
    at: usize,
    row: &Row,
    node: &NodeInfo,
    accent: Style,
    size: Rect,
) -> Line<'static> {
    let depth = usize::from(row.depth).min(size.width.saturating_sub(8) as usize / 2);
    let cursor = if at == archive.selected { ">" } else { " " };
    let mark = if archive.marked.contains(&row.id) {
        "*"
    } else {
        " "
    };
    let folder = node.kind == EntryKind::Directory || node.children > 0;
    let expand = if folder {
        if archive.expanded.contains(&row.id) {
            "-"
        } else {
            "+"
        }
    } else {
        " "
    };
    let name = if archive.filter.is_some() {
        &node.path
    } else {
        &node.name
    };
    let name = format!(
        "{cursor}{mark} {}{expand} {}{}",
        "  ".repeat(depth),
        safe(name),
        if folder { "/" } else { "" }
    );
    let style = if at == archive.selected {
        accent.add_modifier(Modifier::BOLD | Modifier::REVERSED)
    } else if node.unsafe_name.is_some() {
        accent
    } else if folder {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default()
    };
    Line::from(Span::styled(name, style))
}

enum Next {
    Stay,
    Extract,
    Quit,
}

fn session(browser: &mut Browser) -> xc_core::Result<Next> {
    let _mode = TerminalMode::enter()?;
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    let mut redraw = true;
    loop {
        xc_core::check_interrupt()?;
        if !browser.current().preview_done
            && browser.current().preview_started.elapsed() >= PREVIEW_DELAY
        {
            browser.current_mut().update_preview(false);
            redraw = true;
        }
        if redraw {
            terminal.draw(|frame| browser.draw(frame))?;
            redraw = false;
        }
        if !event::poll(Duration::from_millis(55))? {
            continue;
        }
        match event::read()? {
            Event::Key(key) if key.kind != KeyEventKind::Release => match browser.handle(key)? {
                Next::Stay => {
                    redraw = true;
                }
                next => return Ok(next),
            },
            Event::Resize(..) => {
                redraw = true;
            }
            _ => {}
        }
    }
}

pub fn run(path: &Path, dest: PathBuf, mode: Mode) -> Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(Diagnostic::with_hint(
            Error::invalid_request("xc browse needs a terminal"),
            "Use xc list --tree for redirected output.",
        ));
    }
    let display = progress::terminal(
        mode,
        Job {
            doing: "Opening",
            done: "Opened",
            target: crate::input_name(path),
            context: None,
            kind: Kind::Inspection,
        },
    );
    let mut options = OpenOptions::new().progress(display.progress().clone());
    if let Some(dir) = IndexCache::default_location() {
        options = options.cache(IndexCache::new(dir));
    }
    let index = ArchiveIndex::open_with(path, &options)
        .map_err(|error| diagnostics::archive_error(path, error))?;
    let entries = index.len() as u64;
    let archive = Archive::new(index);
    display.finish(Some(entries));
    let accent = crate::theme::tui_colour(&crate::theme::detect(true), crate::theme::Role::Accent)
        .map_or_else(Style::default, |color| Style::default().fg(color));
    let mut browser = Browser {
        archives: vec![archive],
        search: None,
        status: String::new(),
        temp: TempArea::default(),
        accent,
        area_height: 1,
    };
    while let Next::Extract = session(&mut browser)? {
        let archive = browser.current();
        let members = archive.marked_paths();
        let n = members.len();
        match crate::extract::selected(&archive.index, dest.clone(), members, mode) {
            Ok(()) => {
                browser.current_mut().marked.clear();
                browser.status = format!(
                    "Processed {n} marked paths in {}.",
                    safe(&dest.to_string_lossy())
                );
            }
            Err(error) => browser.status = safe(&error.error.to_string()),
        }
    }
    Ok(())
}
