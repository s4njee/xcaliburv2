use crate::{
    actions::{ActionRequest, ProcessAction, current_uid},
    config::{Config, FilterMode},
    history::Histories,
    model::{Gpu, Process, ProcessId, Snapshot},
    theme::Theme,
};
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, MouseEventKind};
use ratatui::{layout::Rect, widgets::TableState};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Processes,
    Cpu,
    Gpu,
    Memory,
    Disk,
    Network,
}

impl Focus {
    pub fn next(self, backwards: bool) -> Self {
        let panels = [
            Self::Processes,
            Self::Cpu,
            Self::Gpu,
            Self::Memory,
            Self::Disk,
            Self::Network,
        ];
        let i = panels.iter().position(|p| *p == self).unwrap_or(0);
        panels[(i + if backwards { panels.len() - 1 } else { 1 }) % panels.len()]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Sort {
    #[default]
    Cpu,
    Memory,
    Disk,
    Pid,
    Name,
    Owner,
    Threads,
    MemoryPercent,
    State,
    Elapsed,
    Command,
    Gpu,
}
impl Sort {
    pub const ALL: [Self; 12] = [
        Self::Cpu,
        Self::Memory,
        Self::Disk,
        Self::Pid,
        Self::Name,
        Self::Owner,
        Self::Threads,
        Self::MemoryPercent,
        Self::State,
        Self::Elapsed,
        Self::Command,
        Self::Gpu,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::Memory => "RSS",
            Self::Disk => "I/O",
            Self::Pid => "PID",
            Self::Name => "Name",
            Self::Owner => "User",
            Self::Threads => "Threads",
            Self::MemoryPercent => "Mem %",
            Self::State => "State",
            Self::Elapsed => "Elapsed",
            Self::Command => "Command",
            Self::Gpu => "GPU",
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub enum ClickAction {
    Sort(Sort),
    Box(usize),
    Interval(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overlay {
    Help,
    Detail,
    Settings,
    Action,
    Preset,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    All,
    Mine,
}
impl Scope {
    pub fn name(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Mine => "mine",
        }
    }
}

pub struct App {
    pub snapshot: Snapshot,
    pub theme: Theme,
    pub config: Config,
    pub table: TableState,
    pub visible: Vec<usize>,
    pub selected: Option<ProcessId>,
    pub focus: Focus,
    pub sort: Sort,
    pub descending: bool,
    pub query: String,
    pub searching: bool,
    pub overlay: Option<Overlay>,
    pub quit: bool,
    /// Ctrl+Z: stop until the shell continues xtop.
    pub suspend: bool,
    pub table_rows: Rect,
    pub paused: bool,
    pub scope: Scope,
    pub tree: bool,
    pub depths: HashMap<usize, usize>,
    pub tree_parents: HashSet<u32>,
    pub collapsed: HashSet<ProcessId>,
    pub current_uid: Option<u32>,
    pub detail_id: Option<ProcessId>,
    pub action_target: Option<Process>,
    pub action_kind: ProcessAction,
    pub action_confirming: bool,
    pub pending_action: Option<ActionRequest>,
    pub settings_row: usize,
    pub save_requested: bool,
    pub notice: Option<String>,
    pub process_captured: Option<std::time::SystemTime>,
    pub viewport: Rect,
    pub detail_scroll: u16,
    /// Which of `snapshot.gpus` the GPU panel shows; `g` cycles it.
    pub gpu_index: usize,
    /// The one that `g` chose. Cards come and go, and the others then change places.
    gpu_chosen: Option<String>,
    /// The chosen interface. While it is gone the busiest one stands in for it.
    pub network_name: Option<String>,
    /// What each interface had received and sent when its totals were set to zero.
    network_since: HashMap<String, (u64, u64)>,
    pub disk_index: Option<usize>,
    pub drives: crate::drive_view::DriveView,
    pub hit_regions: Vec<(Rect, ClickAction)>,
    pub filter_error: Option<String>,
    pub aggregates: HashMap<usize, (Option<f64>, Option<u64>)>,
    pub preset_name: String,
    pub expanded: bool,
    pub resource_scroll: usize,
    /// The other machine whose snapshots these are. Its processes cannot be signalled from here.
    pub remote: Option<String>,
    /// Opened from the overview, where Esc returns.
    pub nested: bool,
    pub back: bool,
    latest_processes: Option<Vec<Process>>,
    histories: Histories,
    /// The histories as they were when the processes were paused.
    frozen: Option<Histories>,
    all_disk: crate::model::IoStats,
    auto_select_first_cpu: bool,
}

impl App {
    pub fn new(config: Config) -> Self {
        let workspace = config.workspace.clone();
        // --interface fixes the one that is sampled for.
        let interface = workspace.interface.filter(|_| config.interface.is_none());
        let mut app = Self {
            snapshot: Snapshot {
                status: "starting sampler".into(),
                gpu: Gpu {
                    name: "GPU".into(),
                    status: "starting".into(),
                    ..Default::default()
                },
                ..Snapshot::default()
            },
            theme: Theme::new(&config),
            query: config.filter.clone(),
            config,
            table: TableState::default(),
            visible: Vec::new(),
            selected: None,
            focus: Focus::Processes,
            sort: workspace.sort,
            descending: !workspace.ascending,
            searching: false,
            overlay: None,
            quit: false,
            suspend: false,
            table_rows: Rect::default(),
            paused: false,
            scope: Scope::All,
            tree: workspace.tree,
            depths: HashMap::new(),
            tree_parents: HashSet::new(),
            collapsed: HashSet::new(),
            current_uid: current_uid(),
            detail_id: None,
            action_target: None,
            action_kind: ProcessAction::Quit,
            action_confirming: false,
            pending_action: None,
            settings_row: 0,
            save_requested: false,
            notice: None,
            process_captured: None,
            viewport: Rect::new(0, 0, 120, 40),
            detail_scroll: 0,
            gpu_index: 0,
            gpu_chosen: None,
            network_name: interface,
            network_since: HashMap::new(),
            disk_index: None,
            drives: Default::default(),
            hit_regions: Vec::new(),
            filter_error: None,
            aggregates: HashMap::new(),
            preset_name: String::new(),
            expanded: false,
            resource_scroll: 0,
            remote: None,
            nested: false,
            back: false,
            latest_processes: None,
            histories: Histories::default(),
            frozen: None,
            all_disk: Default::default(),
            auto_select_first_cpu: true,
        };
        app.rebuild();
        app
    }

    pub fn fixture(config: Config) -> Self {
        let mut app = Self::new(config);
        app.show_fixture(Snapshot::fixture());
        app
    }

    pub(crate) fn show_fixture(&mut self, snapshot: Snapshot) {
        self.current_uid = Some(501); // deterministic sample-user scope on every host
        self.update_snapshot(snapshot);
    }

    pub fn update_snapshot(&mut self, mut snapshot: Snapshot) {
        if self.auto_select_first_cpu && (snapshot.cpu_total.is_some() || snapshot.fixture) {
            self.selected = None;
            self.auto_select_first_cpu = false;
        }
        if snapshot.fixture {
            self.histories = Histories::fixture(&snapshot.processes);
        } else {
            self.histories.push(snapshot.at, &snapshot.processes);
        }
        if self.paused {
            self.latest_processes = Some(std::mem::take(&mut snapshot.processes));
            snapshot.processes = std::mem::take(&mut self.snapshot.processes);
        } else {
            self.process_captured = snapshot.captured;
        }
        self.config.drives.apply(&mut snapshot);
        self.all_disk = snapshot.disk_stats.clone();
        self.snapshot = snapshot;
        self.select_gpu();
        self.select_resources();
        self.rebuild();
    }

    /// The last minute of the processes on screen.
    pub fn histories(&self) -> &Histories {
        self.frozen.as_ref().unwrap_or(&self.histories)
    }

    fn select_gpu(&mut self) {
        let gpus = &self.snapshot.gpus;
        if !gpus.is_empty() {
            // While the chosen card is away the first one is shown.
            let chosen = |gpu: &Gpu| self.gpu_chosen.as_ref() == Some(&gpu.device_key);
            if !gpus.get(self.gpu_index).is_some_and(chosen) {
                self.gpu_index = gpus.iter().position(chosen).unwrap_or(0);
            }
            self.snapshot.gpu = gpus[self.gpu_index].clone();
        }
    }

    pub fn selected_process(&self) -> Option<&Process> {
        self.selected
            .and_then(|id| self.snapshot.processes.iter().find(|p| p.id == id))
    }

    pub fn detail_process(&self) -> Option<&Process> {
        self.detail_id
            .and_then(|id| self.snapshot.processes.iter().find(|p| p.id == id))
    }

    pub fn toggle_pause(&mut self) {
        self.paused = !self.paused;
        self.frozen = self.paused.then(|| self.histories.clone());
        if !self.paused {
            if let Some(processes) = self.latest_processes.take() {
                self.snapshot.processes = processes;
            }
            self.process_captured = self.snapshot.captured;
            self.rebuild();
        }
    }

    pub fn rebuild(&mut self) {
        let query = self.query.to_lowercase();
        let numeric_query = !query.is_empty() && query.bytes().all(|b| b.is_ascii_digit());
        let queried_pid = query.parse::<u32>().ok();
        self.filter_error = None;
        let regex = if !query.is_empty()
            && !numeric_query
            && self.config.view.filter == FilterMode::Regex
        {
            match regex::RegexBuilder::new(&self.query)
                .case_insensitive(true)
                .size_limit(1 << 20)
                .build()
            {
                Ok(regex) => Some(regex),
                Err(error) => {
                    self.filter_error = Some(error.to_string());
                    None
                }
            }
        } else {
            None
        };
        let allowed: HashSet<usize> = self
            .snapshot
            .processes
            .iter()
            .enumerate()
            .filter(|(_, p)| {
                self.scope == Scope::All || (p.uid.is_some() && p.uid == self.current_uid)
            })
            .map(|(i, _)| i)
            .collect();
        self.visible = allowed
            .iter()
            .copied()
            .filter(|&i| {
                let p = &self.snapshot.processes[i];
                if numeric_query {
                    return queried_pid == Some(p.id.pid);
                }
                if query.is_empty() {
                    return true;
                }
                if self.filter_error.is_some() {
                    return false;
                }
                [
                    p.name.as_str(),
                    p.owner.as_str(),
                    p.path.as_deref().unwrap_or(""),
                    p.command.as_deref().unwrap_or(""),
                ]
                .iter()
                .any(|field| match self.config.view.filter {
                    FilterMode::Regex => regex.as_ref().is_some_and(|r| r.is_match(field)),
                    FilterMode::Literal => field.to_lowercase().contains(&query),
                    FilterMode::Fuzzy => {
                        let lower = field.to_lowercase();
                        let mut chars = lower.chars();
                        query.chars().all(|c| chars.by_ref().any(|v| v == c))
                    }
                })
            })
            .collect();
        let processes = &self.snapshot.processes;
        if self.tree && self.config.view.tree_context && !query.is_empty() && !numeric_query {
            let by_pid: HashMap<_, _> = allowed.iter().map(|&i| (processes[i].id.pid, i)).collect();
            let mut included: HashSet<_> = self.visible.iter().copied().collect();
            for &index in &self.visible {
                let mut current = index;
                let mut visited = HashSet::new();
                while visited.insert(current) {
                    let Some(parent) = processes[current]
                        .parent
                        .and_then(|pid| by_pid.get(&pid))
                        .copied()
                    else {
                        break;
                    };
                    included.insert(parent);
                    current = parent;
                }
            }
            self.visible = included.into_iter().collect();
        }
        let averages: HashMap<ProcessId, Option<f64>> =
            if self.config.view.average_cpu && self.sort == Sort::Cpu {
                let histories = self.histories();
                (self.visible.iter().map(|&i| processes[i].id))
                    .map(|id| (id, histories.average_cpu(id)))
                    .collect()
            } else {
                HashMap::new()
            };
        let metric = |p: &Process| match self.sort {
            Sort::Cpu if self.config.view.average_cpu => averages.get(&p.id).copied().flatten(),
            Sort::Cpu => p.cpu,
            Sort::Memory | Sort::MemoryPercent => p.rss_mib.map(|v| v as f64),
            Sort::Disk => p.disk_mib,
            Sort::Pid => Some(p.id.pid as f64),
            Sort::Threads => p.threads.map(|v| v as f64),
            Sort::Elapsed => p.elapsed.map(|v| v as f64),
            Sort::Gpu => p.gpu,
            _ => None,
        };
        self.visible.sort_by(|a, b| {
            let left = &processes[*a];
            let right = &processes[*b];
            let text = |p: &Process| match self.sort {
                Sort::Name => Some(p.name.clone()),
                Sort::Owner => Some(p.owner.clone()),
                Sort::State => Some(p.status.clone()),
                Sort::Command => p.command.clone(),
                _ => None,
            };
            let order = if matches!(
                self.sort,
                Sort::Name | Sort::Owner | Sort::State | Sort::Command
            ) {
                match (text(left), text(right)) {
                    (Some(a), Some(b)) => {
                        if self.descending {
                            b.cmp(&a)
                        } else {
                            a.cmp(&b)
                        }
                    }
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    _ => std::cmp::Ordering::Equal,
                }
            } else {
                match (metric(left), metric(right)) {
                    (Some(a), Some(b)) => {
                        if self.descending {
                            b.total_cmp(&a)
                        } else {
                            a.total_cmp(&b)
                        }
                    }
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => std::cmp::Ordering::Equal,
                }
            };
            order.then_with(|| left.id.pid.cmp(&right.id.pid))
        });
        self.aggregates.clear();
        self.depths.clear();
        self.tree_parents.clear();
        self.collapsed
            .retain(|id| processes.iter().any(|p| p.id == *id));
        if self.tree {
            self.tree_parents
                .extend(self.visible.iter().filter_map(|&i| processes[i].parent));
            let by_pid: HashMap<_, _> = self
                .visible
                .iter()
                .map(|&i| (processes[i].id.pid, i))
                .collect();
            let mut children: HashMap<usize, Vec<usize>> = HashMap::new();
            let mut roots = Vec::new();
            for &index in &self.visible {
                match processes[index]
                    .parent
                    .and_then(|pid| by_pid.get(&pid))
                    .filter(|&&i| i != index)
                {
                    Some(&parent) => children.entry(parent).or_default().push(index),
                    None => roots.push(index),
                }
            }
            let mut ordered = Vec::new();
            let mut visited = HashSet::new();
            // Leftovers also root cycles; iterative traversal avoids unbounded recursion.
            roots.extend(self.visible.iter().copied());
            for root in roots {
                if visited.contains(&root) {
                    continue;
                }
                let mut stack = vec![(root, 0)];
                while let Some((index, depth)) = stack.pop() {
                    if !visited.insert(index) {
                        continue;
                    }
                    ordered.push(index);
                    self.depths.insert(index, depth);
                    if let Some(child_list) = children.get(&index) {
                        if self.collapsed.contains(&processes[index].id) && query.is_empty() {
                            // Mark hidden descendants so they aren't subsequently treated as roots.
                            let mut total = (processes[index].cpu, processes[index].rss_mib);
                            let mut hidden = child_list.clone();
                            while let Some(child) = hidden.pop() {
                                if visited.insert(child) {
                                    total.0 = total.0.zip(processes[child].cpu).map(|(a, b)| a + b);
                                    total.1 = total
                                        .1
                                        .zip(processes[child].rss_mib)
                                        .map(|(a, b)| a.saturating_add(b));
                                    if let Some(descendants) = children.get(&child) {
                                        hidden.extend(descendants);
                                    }
                                }
                            }
                            self.aggregates.insert(index, total);
                        } else {
                            stack.extend(child_list.iter().rev().map(|&child| (child, depth + 1)));
                        }
                    }
                }
            }
            self.visible = ordered;
        }
        let index = self
            .selected
            .and_then(|id| self.visible.iter().position(|i| processes[*i].id == id))
            .or_else(|| (!self.visible.is_empty()).then_some(0));
        self.table.select(index);
        self.selected = index.map(|i| processes[self.visible[i]].id);
    }

    fn move_selection(&mut self, delta: isize) {
        if self.visible.is_empty() {
            return;
        }
        let current = self.table.selected().unwrap_or(0);
        let next = current
            .saturating_add_signed(delta)
            .min(self.visible.len() - 1);
        self.table.select(Some(next));
        self.selected = Some(self.snapshot.processes[self.visible[next]].id);
        self.focus = Focus::Processes;
    }

    /// Returns whether input changed the display; release events never repeat actions.
    pub fn handle(&mut self, event: Event) -> bool {
        let changed = self.act(event);
        if !(self.expanded && self.focus == Focus::Disk) {
            self.drives.close();
        }
        changed
    }

    fn act(&mut self, event: Event) -> bool {
        match event {
            Event::Resize(_, _) => true,
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                self.auto_select_first_cpu = false;
                if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
                    self.quit = true;
                    return true;
                }
                if key.code == KeyCode::Char('z') && key.modifiers.contains(KeyModifiers::CONTROL) {
                    self.suspend = true;
                    return true;
                }
                if self.overlay.is_some() {
                    if self.overlay != Some(Overlay::Preset)
                        && matches!(key.code, KeyCode::Char('t' | 'T'))
                    {
                        self.cycle_theme(key.code == KeyCode::Char('T'));
                        return true;
                    }
                    if self.overlay == Some(Overlay::Preset) {
                        match key.code {
                            KeyCode::Esc => self.overlay = None,
                            KeyCode::Backspace => {
                                self.preset_name.pop();
                            }
                            KeyCode::Enter if !self.preset_name.trim().is_empty() => {
                                self.config.presets.insert(
                                    self.preset_name.trim().into(),
                                    crate::config::NamedLayout {
                                        layout: self.config.layout,
                                        boxes: self.config.view.boxes,
                                    },
                                );
                                self.save_requested = true;
                                self.overlay = None;
                            }
                            KeyCode::Char(ch)
                                if !ch.is_control() && self.preset_name.len() < 64 =>
                            {
                                self.preset_name.push(ch)
                            }
                            _ => {}
                        }
                        return true;
                    }
                    if self.overlay == Some(Overlay::Settings) {
                        return self.handle_settings(key.code);
                    }
                    if self.overlay == Some(Overlay::Action) {
                        return self.handle_action(key.code);
                    }
                    if key.code == KeyCode::Char('p') {
                        self.toggle_pause();
                        return true;
                    }
                    if self.overlay == Some(Overlay::Detail) && key.code == KeyCode::Char('x') {
                        let target = self.detail_process().cloned();
                        self.open_action(target);
                        return true;
                    }
                    if matches!(self.overlay, Some(Overlay::Detail | Overlay::Help)) {
                        match key.code {
                            KeyCode::Down | KeyCode::PageDown | KeyCode::Char('j') => {
                                self.detail_scroll = (self.detail_scroll + 1).min(256);
                                return true;
                            }
                            KeyCode::Up | KeyCode::PageUp | KeyCode::Char('k') => {
                                self.detail_scroll = self.detail_scroll.saturating_sub(1);
                                return true;
                            }
                            _ => {}
                        }
                    }
                    match key.code {
                        KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') | KeyCode::Char('?') => {
                            self.overlay = None
                        }
                        _ => return false,
                    }
                    return true;
                }
                if self.searching {
                    match key.code {
                        KeyCode::Esc | KeyCode::Enter => self.searching = false,
                        KeyCode::Backspace => {
                            self.query.pop();
                            self.rebuild();
                        }
                        KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                            self.query.clear();
                            self.rebuild();
                        }
                        KeyCode::Char(ch)
                            if !key
                                .modifiers
                                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                        {
                            if self.query.len() < 256 {
                                self.query.push(ch);
                                self.rebuild();
                            }
                        }
                        _ => return false,
                    }
                    return true;
                }
                if self.shows_drives()
                    && !key.modifiers.contains(KeyModifiers::CONTROL)
                    && self.drives.handle(key.code, &self.snapshot)
                {
                    return true;
                }
                if self.expanded && self.focus == Focus::Disk {
                    match key.code {
                        KeyCode::Down | KeyCode::PageDown => {
                            self.resource_scroll = (self.resource_scroll + 1)
                                .min(self.snapshot.mounts.len().saturating_sub(1));
                            return true;
                        }
                        KeyCode::Up | KeyCode::PageUp => {
                            self.resource_scroll = self.resource_scroll.saturating_sub(1);
                            return true;
                        }
                        _ => {}
                    }
                }
                match key.code {
                    KeyCode::Char('+') | KeyCode::Char('=') => self.adjust_interval(false),
                    KeyCode::Char('-') => self.adjust_interval(true),
                    KeyCode::Char('z') => self.expanded = !self.expanded,
                    KeyCode::Char('C') => self.config.view.cores = !self.config.view.cores,
                    KeyCode::Char('G') => self.config.view.all_gpus = !self.config.view.all_gpus,
                    KeyCode::Char('%') => self.config.view.total_cpu = !self.config.view.total_cpu,
                    KeyCode::Char('i') => {
                        self.config.view.sparklines = !self.config.view.sparklines
                    }
                    KeyCode::Char('a') => {
                        self.config.view.average_cpu = !self.config.view.average_cpu;
                        self.sort = Sort::Cpu;
                        self.descending = true;
                        self.rebuild();
                    }
                    KeyCode::Char('S') => {
                        let scale = &mut self.config.view.network_scale;
                        *scale = scale.next(false);
                    }
                    KeyCode::Char('R') => self.reset_totals(),
                    KeyCode::Char('f') => {
                        self.config.view.filter = self.config.view.filter.next();
                        self.rebuild();
                    }
                    KeyCode::Char('A') => {
                        self.collapsed = self.snapshot.processes.iter().map(|p| p.id).collect();
                        self.tree = true;
                        self.rebuild();
                    }
                    KeyCode::Char('E') => {
                        self.collapsed.clear();
                        self.rebuild();
                    }
                    KeyCode::Char('b' | 'n') => {
                        self.cycle_interface(key.code == KeyCode::Char('b'))
                    }
                    KeyCode::Char('D') => {
                        let n = self.snapshot.disks.len();
                        self.disk_index = match self.disk_index {
                            None if n > 0 => Some(0),
                            Some(i) if i + 1 < n => Some(i + 1),
                            _ => None,
                        };
                        self.select_resources();
                    }
                    KeyCode::Char('L') => self.cycle_preset(),
                    KeyCode::Char('N') => {
                        let target = self.selected_process().cloned();
                        let nice = target.as_ref().and_then(|p| p.nice).unwrap_or(0);
                        self.open_action(target);
                        self.action_kind = ProcessAction::Renice(nice);
                    }
                    KeyCode::Char('[' | ']') => {
                        let i = Sort::ALL.iter().position(|s| *s == self.sort).unwrap_or(0);
                        self.sort = Sort::ALL[(i + if key.code == KeyCode::Char('[') {
                            Sort::ALL.len() - 1
                        } else {
                            1
                        }) % Sort::ALL.len()];
                        self.rebuild();
                    }
                    KeyCode::Char('p') => self.toggle_pause(),
                    KeyCode::Char('o') => {
                        self.scope = if self.scope == Scope::All {
                            Scope::Mine
                        } else {
                            Scope::All
                        };
                        self.rebuild();
                    }
                    KeyCode::Char('v') => {
                        self.tree = !self.tree;
                        self.rebuild();
                    }
                    KeyCode::Char(' ') if self.tree => {
                        if let Some(id) = self.selected {
                            if !self.collapsed.remove(&id) {
                                self.collapsed.insert(id);
                            }
                            self.rebuild();
                        }
                    }
                    KeyCode::Char('g') if self.snapshot.gpus.len() > 1 => {
                        let next = (self.gpu_index + 1) % self.snapshot.gpus.len();
                        self.gpu_chosen = Some(self.snapshot.gpus[next].device_key.clone());
                        self.gpu_index = next;
                        self.select_gpu();
                    }
                    KeyCode::Char('s') => self.overlay = Some(Overlay::Settings),
                    KeyCode::Char('x') => self.open_action(self.selected_process().cloned()),
                    KeyCode::Char('t' | 'T') => self.cycle_theme(key.code == KeyCode::Char('T')),
                    KeyCode::Char('q') => self.quit = true,
                    KeyCode::Char('?') => {
                        self.detail_scroll = 0;
                        self.overlay = Some(Overlay::Help);
                    }
                    KeyCode::Char('/') => {
                        self.searching = true;
                        self.focus = Focus::Processes;
                    }
                    KeyCode::Esc
                        if self.nested
                            && !self.expanded
                            && self.notice.is_none()
                            && self.query.is_empty() =>
                    {
                        self.back = true;
                    }
                    KeyCode::Esc => {
                        self.expanded = false;
                        self.notice = None;
                        self.query.clear();
                        self.rebuild();
                        self.focus = Focus::Processes;
                    }
                    KeyCode::Down | KeyCode::Char('j') => self.move_selection(1),
                    KeyCode::Up | KeyCode::Char('k') => self.move_selection(-1),
                    KeyCode::PageDown => {
                        self.move_selection(self.table_rows.height.max(1) as isize)
                    }
                    KeyCode::PageUp => {
                        self.move_selection(-(self.table_rows.height.max(1) as isize))
                    }
                    KeyCode::Home => self.move_selection(-(self.visible.len() as isize)),
                    KeyCode::End => self.move_selection(self.visible.len() as isize),
                    KeyCode::Tab => {
                        self.focus = self.focus.next(key.modifiers.contains(KeyModifiers::SHIFT))
                    }
                    KeyCode::BackTab => self.focus = self.focus.next(true),
                    KeyCode::Char('1') => {
                        self.focus = Focus::Cpu;
                        self.config.view.boxes[0] = !self.config.view.boxes[0];
                    }
                    KeyCode::Char('2') => {
                        self.focus = Focus::Memory;
                        self.config.view.boxes[2] = !self.config.view.boxes[2];
                    }
                    KeyCode::Char('3') => {
                        self.focus = Focus::Disk;
                        self.config.view.boxes[3] = !self.config.view.boxes[3];
                    }
                    KeyCode::Char('4') => {
                        self.focus = Focus::Network;
                        self.config.view.boxes[4] = !self.config.view.boxes[4];
                    }
                    KeyCode::Char('5') => {
                        self.focus = Focus::Gpu;
                        self.config.view.boxes[1] = !self.config.view.boxes[1];
                    }
                    KeyCode::Enter if self.selected.is_some() => {
                        self.detail_id = self.selected;
                        self.detail_scroll = 0;
                        self.overlay = Some(Overlay::Detail)
                    }
                    KeyCode::Char('c' | 'm' | 'd') => {
                        self.sort = match key.code {
                            KeyCode::Char('m') => Sort::Memory,
                            KeyCode::Char('d') => Sort::Disk,
                            _ => Sort::Cpu,
                        };
                        self.descending = true;
                        self.rebuild();
                    }
                    KeyCode::Char('r') => {
                        self.descending = !self.descending;
                        self.selected = None;
                        *self.table.offset_mut() = 0;
                        self.rebuild();
                        self.focus = Focus::Processes;
                    }
                    _ => return false,
                }
                true
            }
            Event::Paste(text) if self.searching => {
                for ch in text.chars().filter(|ch| !ch.is_control()) {
                    if self.query.len() >= 256 {
                        break;
                    }
                    self.query.push(ch);
                }
                self.rebuild();
                true
            }
            Event::Mouse(mouse)
                if self.config.mouse
                    && self.overlay.is_none()
                    && !self.searching
                    && !(self.expanded && self.focus != Focus::Processes) =>
            {
                self.auto_select_first_cpu = false;
                match mouse.kind {
                    MouseEventKind::ScrollDown => self.move_selection(3),
                    MouseEventKind::ScrollUp => self.move_selection(-3),
                    MouseEventKind::Down(crossterm::event::MouseButton::Left)
                        if self
                            .hit_regions
                            .iter()
                            .any(|(r, _)| r.contains((mouse.column, mouse.row).into())) =>
                    {
                        let action = self
                            .hit_regions
                            .iter()
                            .find(|(r, _)| r.contains((mouse.column, mouse.row).into()))
                            .unwrap()
                            .1;
                        match action {
                            ClickAction::Sort(sort) => {
                                if self.sort == sort {
                                    self.descending = !self.descending;
                                } else {
                                    self.sort = sort;
                                    self.descending = true;
                                }
                                self.rebuild();
                            }
                            ClickAction::Box(i) => {
                                self.config.view.boxes[i] = !self.config.view.boxes[i]
                            }
                            ClickAction::Interval(back) => self.adjust_interval(back),
                        }
                    }
                    MouseEventKind::Down(crossterm::event::MouseButton::Left)
                        if self.table_rows.contains((mouse.column, mouse.row).into()) =>
                    {
                        let row = self.table.offset() + (mouse.row - self.table_rows.y) as usize;
                        if row < self.visible.len() {
                            self.table.select(Some(row));
                            self.selected = Some(self.snapshot.processes[self.visible[row]].id);
                            self.focus = Focus::Processes;
                        }
                    }
                    _ => return false,
                }
                true
            }
            _ => false,
        }
    }

    /// The list of drives, or one of them, is over the overview.
    pub fn shows_drives(&self) -> bool {
        self.expanded && self.focus == Focus::Disk && !self.snapshot.drives.is_empty()
    }

    fn cycle_theme(&mut self, backwards: bool) {
        self.config.themes.cycle(backwards);
        self.theme = Theme::new(&self.config);
    }

    fn open_action(&mut self, target: Option<Process>) {
        if let Some(name) = &self.remote {
            self.notice = Some(format!(
                "Process actions work only on this machine, not on {name}"
            ));
            return;
        }
        if target.is_none() {
            self.notice = Some("Process exited or no process is selected".into());
            return;
        }
        self.action_target = target;
        self.action_kind = ProcessAction::Quit;
        self.action_confirming = false;
        self.overlay = Some(Overlay::Action);
    }

    fn handle_action(&mut self, code: KeyCode) -> bool {
        match code {
            KeyCode::Esc | KeyCode::Char('n' | 'q') => {
                self.overlay = None;
                self.action_target = None;
            }
            KeyCode::Up | KeyCode::Down | KeyCode::Left | KeyCode::Right
                if !self.action_confirming =>
            {
                let backwards = matches!(code, KeyCode::Up | KeyCode::Left);
                self.action_kind = match self.action_kind {
                    ProcessAction::Renice(n) => {
                        ProcessAction::Renice((n + if backwards { -1 } else { 1 }).clamp(-20, 19))
                    }
                    ProcessAction::Quit => {
                        if backwards {
                            ProcessAction::Signal(crate::actions::signal_max())
                        } else {
                            ProcessAction::ForceQuit
                        }
                    }
                    ProcessAction::ForceQuit => {
                        if backwards {
                            ProcessAction::Quit
                        } else {
                            ProcessAction::Signal(1)
                        }
                    }
                    ProcessAction::Signal(n) => {
                        if backwards {
                            if n == 1 {
                                ProcessAction::ForceQuit
                            } else {
                                ProcessAction::Signal(crate::actions::adjacent_signal(n, true))
                            }
                        } else if n == crate::actions::signal_max() {
                            ProcessAction::Quit
                        } else {
                            ProcessAction::Signal(crate::actions::adjacent_signal(n, false))
                        }
                    }
                };
            }
            KeyCode::Enter if !self.action_confirming => self.action_confirming = true,
            KeyCode::Char('y') if self.action_confirming => {
                if self.viewport.width < 40 || self.viewport.height < 12 {
                    self.notice =
                        Some("Resize to at least 40 x 12 before confirming an action".into());
                    self.action_confirming = false;
                    return true;
                }
                if self.snapshot.fixture {
                    self.notice = Some("Fixture data: no process signal sent".into());
                } else if let Some(target) = &self.action_target {
                    self.pending_action = Some(ActionRequest {
                        id: target.id,
                        uid: target.uid,
                        action: self.action_kind,
                    });
                }
                self.overlay = None;
                self.action_target = None;
            }
            _ => return false,
        }
        true
    }

    fn handle_settings(&mut self, code: KeyCode) -> bool {
        match code {
            KeyCode::Esc | KeyCode::Char('q' | 's') => self.overlay = None,
            KeyCode::Up | KeyCode::Char('k') => {
                self.settings_row = self.settings_row.saturating_sub(1)
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.settings_row = (self.settings_row + 1).min(30)
            }
            KeyCode::Char('w') => self.save_requested = true,
            KeyCode::Char('P') => {
                self.preset_name.clear();
                self.overlay = Some(Overlay::Preset);
            }
            KeyCode::Left | KeyCode::Right | KeyCode::Enter | KeyCode::Char(' ') => {
                let backwards = code == KeyCode::Left;
                match self.settings_row {
                    0 => self.cycle_theme(backwards),
                    1 => self.config.cycle_interval(backwards),
                    2 => {
                        self.config.layout = if backwards {
                            self.config.layout.next().next()
                        } else {
                            self.config.layout.next()
                        }
                    }
                    3 => self.config.columns.pid = !self.config.columns.pid,
                    4 => self.config.columns.owner = !self.config.columns.owner,
                    5 => self.config.columns.io = !self.config.columns.io,
                    6 => self.config.columns.threads = !self.config.columns.threads,
                    7 => self.config.columns.memory_percent = !self.config.columns.memory_percent,
                    8 => self.config.columns.state = !self.config.columns.state,
                    9 => self.config.columns.elapsed = !self.config.columns.elapsed,
                    10 => self.config.columns.command = !self.config.columns.command,
                    11 => self.config.columns.gpu = !self.config.columns.gpu,
                    12 => self.config.view.total_cpu = !self.config.view.total_cpu,
                    13 => self.config.view.cores = !self.config.view.cores,
                    14 => self.config.view.all_gpus = !self.config.view.all_gpus,
                    15 => {
                        self.config.view.filter = if backwards {
                            self.config.view.filter.next().next()
                        } else {
                            self.config.view.filter.next()
                        }
                    }
                    16 => self.config.view.tree_context = !self.config.view.tree_context,
                    17 => self.config.view.sparklines = !self.config.view.sparklines,
                    18..=22 => {
                        let i = self.settings_row - 18;
                        self.config.view.graphs[i] = if backwards {
                            self.config.view.graphs[i].next().next()
                        } else {
                            self.config.view.graphs[i].next()
                        };
                    }
                    23 => self.config.view.boxes[0] = !self.config.view.boxes[0],
                    24 => self.config.view.boxes[1] = !self.config.view.boxes[1],
                    25 => self.config.view.boxes[2] = !self.config.view.boxes[2],
                    26 => self.config.view.boxes[3] = !self.config.view.boxes[3],
                    27 => self.config.view.boxes[4] = !self.config.view.boxes[4],
                    28 => self.config.view.average_cpu = !self.config.view.average_cpu,
                    29 => {
                        let scale = &mut self.config.view.network_scale;
                        *scale = scale.next(backwards);
                    }
                    _ => self.cycle_preset(),
                }
                self.rebuild();
            }
            _ => return false,
        }
        true
    }

    fn adjust_interval(&mut self, backwards: bool) {
        let intervals = [500, 1000, 2000, 5000];
        let i = intervals
            .iter()
            .position(|&v| v == self.config.interval.as_millis())
            .unwrap_or(1);
        let i = if backwards {
            i.saturating_sub(1)
        } else {
            (i + 1).min(3)
        };
        self.config.interval = std::time::Duration::from_millis(intervals[i] as u64);
    }
    /// Count what the shown interface receives and sends from now on.
    fn reset_totals(&mut self) {
        let stats = &self.snapshot.network_stats;
        if let Some(now) = stats.received.zip(stats.transmitted) {
            self.network_since.insert(stats.label.clone(), now);
        }
    }

    /// What the shown interface received and sent since xtop started or the totals were reset.
    pub fn network_totals(&self) -> (Option<u64>, Option<u64>) {
        let stats = &self.snapshot.network_stats;
        let (received, sent) = self
            .network_since
            .get(&stats.label)
            // A replaced interface counts from zero again.
            .filter(|(r, s)| stats.received >= Some(*r) && stats.transmitted >= Some(*s))
            .copied()
            .unwrap_or_default();
        (
            stats.received.map(|now| now - received),
            stats.transmitted.map(|now| now - sent),
        )
    }

    /// Put what the next start should open with into the settings to save.
    pub fn save_preferences(&mut self) -> Result<String, String> {
        self.config.workspace = crate::config::Workspace {
            sort: self.sort,
            ascending: !self.descending,
            tree: self.tree,
            interface: self.network_name.clone(),
        };
        self.config.save_preferences()
    }

    /// The file system to name in the overview: the first, unless another is nearly full.
    pub fn telling_mount(&self) -> Option<&crate::model::Mount> {
        let used = |mount: &crate::model::Mount| {
            let used = mount.total.saturating_sub(mount.free);
            used as f64 / mount.total.max(1) as f64
        };
        let mounts = &self.snapshot.mounts;
        // Images that are only read are always full.
        (mounts.iter().filter(|mount| !mount.read_only))
            .filter(|mount| used(mount) >= 0.85)
            .max_by(|a, b| used(a).total_cmp(&used(b)))
            .or(mounts.first())
    }

    fn cycle_interface(&mut self, backwards: bool) {
        let list = &self.snapshot.interfaces;
        if list.is_empty() {
            return;
        }
        let i = list
            .iter()
            .position(|n| n.label == self.snapshot.network_stats.label)
            .unwrap_or(0);
        let next = (i + if backwards { list.len() - 1 } else { 1 }) % list.len();
        self.network_name = Some(list[next].label.clone());
        self.select_resources();
    }
    fn select_resources(&mut self) {
        if let Some(name) = &self.network_name
            && let Some(stats) = self.snapshot.interfaces.iter().find(|s| &s.label == name)
        {
            self.snapshot.network_stats = stats.clone();
        }
        if self.disk_index.is_none() {
            self.snapshot.disk_stats = self.all_disk.clone();
        }
        if let Some(i) = self.disk_index {
            if let Some(stats) = self.snapshot.disks.get(i) {
                self.snapshot.disk_stats = stats.clone();
            } else {
                self.disk_index = None;
            }
        }
    }
    fn cycle_preset(&mut self) {
        let names: Vec<_> = self.config.presets.keys().cloned().collect();
        if names.is_empty() {
            self.notice = Some("Settings: P saves a named layout".into());
            return;
        }
        let next = names
            .iter()
            .position(|s| *s == self.preset_name)
            .map_or(0, |i| (i + 1) % names.len());
        self.preset_name = names[next].clone();
        let preset = &self.config.presets[&self.preset_name];
        self.config.layout = preset.layout;
        self.config.view.boxes = preset.boxes;
    }
}
