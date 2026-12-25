//! Other machines: one on the whole screen (`--host`), or a panel for each (`--hosts`).
//!
//! hosts.toml says how to reach a machine. The sampler is the xtop installed there; a machine
//! paired with xsh that has none still shows its totals, which the xsh daemon there streams.

mod link;
mod serve;
mod top;
mod view;
mod wire;

use std::collections::BTreeMap;
use std::io;
use std::ops::Range;
use std::time::{Duration, Instant};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::Rect;
use serde::{Deserialize, Serialize};
use x_hosts::{stats::HostSample, xsh::JsonStream as Stream};

pub(crate) use link::Feed;
use link::{Link, Route};
pub(crate) use serve::run as sample;

use crate::{
    app::App,
    collectors::Sampler,
    config::{Config, Remote},
    history::Series,
    model::Wall,
    run::{Closed, Input, Readings, Signals, watch},
    terminal::Session,
    theme::Theme,
};

const REFRESH: Duration = Duration::from_secs(5);
/// Samples older than this many intervals are old news.
const STALE: u32 = 3;
const MAX_PEERS: u64 = 16 << 20;

/// A row of `xsh peers --json`.
#[derive(Clone, Deserialize)]
struct Pin {
    name: String,
    reachable: Option<bool>,
    path: Option<String>,
}

/// A line of `xtop --sample host`. A line of `xsh stats` is the same without processes.
#[derive(Serialize, Deserialize)]
struct Summary {
    #[serde(flatten)]
    machine: HostSample,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    top: Vec<top::Top>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    wall: Option<Wall>,
}

struct Peer {
    name: String,
    route: Route,
    /// What xsh knows of it, if it is paired.
    pin: Option<Pin>,
    /// hosts.toml does not name it.
    paired_only: bool,
    /// Its xtop does not answer, so xsh's own statistics are shown.
    stats: bool,
    link: Option<Link<Summary>>,
    sample: Option<(Instant, Summary)>,
    /// The last minute: use of all its CPUs, and bytes a second over its network and disks.
    busy: Series,
    network: Series,
    disk: Series,
    /// Watts at the wall.
    wall: Series,
    error: Option<String>,
    retry: Instant,
}

impl Peer {
    fn new(name: String, route: Route) -> Self {
        Self {
            stats: matches!(route, Route::Xsh(_)),
            name,
            route,
            pin: None,
            paired_only: false,
            link: None,
            sample: None,
            busy: Series::default(),
            network: Series::default(),
            disk: Series::default(),
            wall: Series::default(),
            error: None,
            retry: Instant::now(),
        }
    }

    fn poll(&mut self, config: &Config, clock: Duration) -> bool {
        let mut changed = false;
        if let Some(link) = &mut self.link {
            let ended = link.ended();
            let update = link.take();
            changed = ended.is_some() || update.is_some();
            match update {
                Some(Ok(sample)) => {
                    let host = &sample.machine.host;
                    self.busy.push(clock, view::busy(host));
                    let network = host.net_rx.saturating_add(host.net_tx);
                    self.network.push(clock, Some(network));
                    let disk = host.disk_read.saturating_add(host.disk_write);
                    self.disk.push(clock, Some(disk));
                    let watts = sample.wall.map(|wall| wall.watts.round() as u64);
                    self.wall.push(clock, watts);
                    self.sample = Some((Instant::now(), sample));
                    self.error = None;
                }
                Some(Err(error)) => self.error = Some(error),
                None => {}
            }
            if let Some(result) = ended {
                if self.error.is_none() {
                    self.error = Some(result.err().unwrap_or_else(|| "the sampler ended".into()));
                }
                self.link = None;
                self.retry = Instant::now() + REFRESH;
            }
        }
        // No xtop there, or no way in over ssh; xsh may still have its totals.
        if self.error.is_some() && self.link.is_none() && !self.stats && self.pin.is_some() {
            self.stats = true;
            self.retry = Instant::now();
        }
        if self.link.is_none() && Instant::now() >= self.retry {
            let started = if self.stats {
                Link::stats(&self.name)
            } else {
                Link::summary(&self.route, config)
            };
            match started {
                Ok(link) => self.link = Some(link),
                Err(error) => {
                    self.error = Some(error.to_string());
                    self.retry = Instant::now() + REFRESH;
                }
            }
            changed = true;
        }
        changed
    }

    fn status(&self, interval: Duration) -> &'static str {
        // `xsh stats` has an interval of its own, of a second.
        let stale = interval.max(Duration::from_secs(1)) * STALE;
        match &self.sample {
            Some((at, _)) if at.elapsed() < stale && self.error.is_none() => "Live",
            Some(_) => "Stale",
            None if self.error.is_some() => "Unavailable",
            None => "Connecting",
        }
    }
}

#[derive(Default)]
struct Catalog {
    stream: Option<Stream<Vec<Pin>>>,
    checked: Option<Instant>,
    error: Option<String>,
    /// There is no xsh here.
    missing: bool,
}

impl Catalog {
    fn poll(&mut self) -> (bool, Option<Vec<Pin>>) {
        let mut changed = false;
        let mut peers = None;
        if let Some(stream) = &mut self.stream {
            let ended = stream.ended().or_else(|| {
                (stream.age() >= REFRESH).then(|| Err("xsh peer list timed out".into()))
            });
            if let Some(ended) = ended {
                match ended.and_then(|()| {
                    stream
                        .take()
                        .unwrap_or_else(|| Err("xsh returned no peer list".into()))
                }) {
                    Ok(rows) => {
                        peers = Some(rows);
                        self.error = None;
                    }
                    Err(error) => self.error = Some(error),
                }
                self.stream = None;
                self.checked = Some(Instant::now());
                changed = true;
            }
        }
        if self.stream.is_none()
            && !self.missing
            && self.checked.is_none_or(|at| at.elapsed() >= REFRESH)
        {
            match Stream::start(&["peers", "--json"], MAX_PEERS) {
                Ok(stream) => self.stream = Some(stream),
                Err(error) => {
                    self.missing = error.kind() == io::ErrorKind::NotFound;
                    self.error = Some(format!("start xsh: {error}"));
                    self.checked = Some(Instant::now());
                }
            }
            changed = true;
        }
        (changed, peers)
    }
}

struct Monitor {
    peers: Vec<Peer>,
    /// The peers xsh has paired.
    catalog: Catalog,
    /// Show those hosts.toml does not name too.
    everything: bool,
    /// One machine's statistics on the whole screen, with no overview behind it.
    single: bool,
    config: Config,
    started: Instant,
    selected: usize,
    detail: bool,
    /// Enter was pressed: open the selected machine's own screen.
    open: bool,
    notice: Option<String>,
}

impl Monitor {
    fn new(peers: Vec<Peer>, everything: bool, mut config: Config) -> Self {
        // This machine's interface name means nothing on the others.
        config.interface = None;
        Self {
            peers,
            catalog: Catalog::default(),
            everything,
            single: false,
            config,
            started: Instant::now(),
            selected: 0,
            detail: false,
            open: false,
            notice: None,
        }
    }

    /// The machines of `selector`, and for `all` this one too.
    fn select(selector: &str, config: Config) -> Result<Self, String> {
        let hosts = link::load()?;
        let everything = selector == "all";
        let mut peers = Vec::new();
        match &hosts {
            Some(hosts) => {
                for host in hosts.select(selector).map_err(|error| error.to_string())? {
                    peers.push(Peer::new(host.name.clone(), Route::of(host)));
                }
            }
            None if everything => {}
            None => {
                return Err(format!(
                    "--hosts {selector}: there is no hosts.toml to read"
                ));
            }
        }
        if everything && peers.iter().all(|peer| peer.route != Route::Here) {
            peers.insert(0, Peer::new("this machine".into(), Route::Here));
        }
        Ok(Self::new(peers, everything, config))
    }

    /// One paired machine that has no xtop.
    fn one(name: String, config: Config) -> Self {
        let mut monitor = Self::new(
            vec![Peer::new(name.clone(), Route::Xsh(name))],
            false,
            config,
        );
        monitor.single = true;
        monitor.detail = true;
        monitor
    }

    fn refresh_pins(&mut self, pins: Vec<Pin>) {
        let mut pins: BTreeMap<_, _> = pins
            .into_iter()
            .map(|pin| (pin.name.clone(), pin))
            .collect();
        let selected = self.peers.get(self.selected).map(|peer| peer.name.clone());
        for peer in &mut self.peers {
            peer.pin = pins.remove(&peer.name);
        }
        if self.everything {
            // Those here only because they were paired go when they no longer are.
            let listed = |peer: &Peer| peer.pin.is_some() || !peer.paired_only;
            self.peers.retain(listed);
            for (name, pin) in pins {
                let mut peer = Peer::new(name.clone(), Route::Xsh(name));
                peer.paired_only = true;
                peer.pin = Some(pin);
                self.peers.push(peer);
            }
        }
        match selected.and_then(|name| self.peers.iter().position(|peer| peer.name == name)) {
            Some(i) => self.selected = i,
            None => {
                self.selected = self.selected.min(self.peers.len().saturating_sub(1));
                self.detail = false;
            }
        }
    }

    fn visible(&self, area: Rect) -> Range<usize> {
        let (columns, rows) = view::grid(area, self.peers.len());
        let count = if self.detail { 1 } else { columns * rows };
        let start = self.selected / count * count;
        start..(start + count).min(self.peers.len())
    }

    fn poll(&mut self, area: Rect) -> bool {
        let mut changed = false;
        let (updated, pins) = self.catalog.poll();
        changed |= updated;
        if let Some(pins) = pins {
            self.refresh_pins(pins);
        }
        let visible = self.visible(area);
        for (index, peer) in self.peers.iter_mut().enumerate() {
            if !visible.contains(&index)
                && let Some(link) = &mut peer.link
            {
                link.request_stop();
            }
        }
        let clock = self.started.elapsed();
        for (index, peer) in self.peers.iter_mut().enumerate() {
            if visible.contains(&index) {
                changed |= peer.poll(&self.config, clock);
            } else if peer.link.take().is_some() {
                peer.retry = Instant::now();
                changed = true;
            }
        }
        changed
    }

    fn key(&mut self, key: KeyEvent, area: Rect) -> bool {
        if key.code == KeyCode::Char('q')
            || (key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL))
        {
            return false;
        }
        if self.detail {
            if key.code == KeyCode::Esc && !self.single {
                self.detail = false;
            }
            return true;
        }
        self.notice = None;
        let (columns, rows) = view::grid(area, self.peers.len());
        let last = self.peers.len().saturating_sub(1);
        self.selected = match key.code {
            KeyCode::Left | KeyCode::Char('k') => self.selected.saturating_sub(1),
            KeyCode::Right | KeyCode::Char('j') => (self.selected + 1).min(last),
            KeyCode::Up => self.selected.saturating_sub(columns),
            KeyCode::Down => (self.selected + columns).min(last),
            KeyCode::PageUp => self.selected.saturating_sub(columns * rows),
            KeyCode::PageDown => (self.selected + columns * rows).min(last),
            KeyCode::Home => 0,
            KeyCode::End => last,
            KeyCode::Enter if !self.peers.is_empty() => {
                self.open = true;
                self.selected
            }
            _ => self.selected,
        };
        true
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        for peer in &mut self.peers {
            if let Some(link) = &mut peer.link {
                link.request_stop();
            }
        }
    }
}

/// `--host` and `--hosts`.
pub(crate) fn run(
    config: Config,
    selection: Remote,
    signals: &Signals,
) -> Result<(), Box<dyn std::error::Error>> {
    match selection {
        Remote::Select(selector) => {
            let monitor = Monitor::select(&selector, config)?;
            let mut session = Session::enter(monitor.config.mouse)?;
            let mut input = Input::new();
            let result = overview(&mut session, monitor, &mut input, signals);
            drop(input);
            result.and(session.finish())?;
        }
        Remote::Host(name) => {
            let route = Route::named(&name)?;
            let mut session = Session::enter(config.mouse)?;
            let mut app = App::new(config);
            let mut input = Input::new();
            let closed = open(&mut session, &mut app, &mut input, &name, &route, signals)?;
            if let Closed::Unreachable(error) = closed {
                if !matches!(route, Route::Xsh(_)) && !link::paired(&name) {
                    session.finish()?;
                    return Err(error.into());
                }
                let monitor = Monitor::one(name, app.config);
                overview(&mut session, monitor, &mut input, signals)?;
            }
            drop(input);
            session.finish()?;
        }
    }
    Ok(())
}

/// One machine on the whole screen, as xtop shows this one.
fn open(
    session: &mut Session,
    app: &mut App,
    input: &mut Input,
    name: &str,
    route: &Route,
    signals: &Signals,
) -> io::Result<Closed> {
    if *route != Route::Here {
        app.remote = Some(name.into());
        app.snapshot.status = format!("connecting to {name}");
    }
    watch(session, app, input, signals, |config, wake| {
        Ok(match route {
            Route::Here => Readings::Live(Sampler::start_notifying(config.clone(), wake)?),
            _ => Readings::Remote(Box::new(Feed::new(
                name.into(),
                route.clone(),
                config.clone(),
                wake,
            ))),
        })
    })
}

fn overview(
    session: &mut Session,
    mut monitor: Monitor,
    input: &mut Input,
    signals: &Signals,
) -> io::Result<()> {
    let mut theme = Theme::new(&monitor.config);
    let mut dirty = true;
    let mut drawn = Instant::now();
    let mut suspend = false;
    while !signals.stopped() {
        dirty |= signals.job_control(session, std::mem::take(&mut suspend))?;
        let size = session.terminal.size()?;
        let area = Rect::new(0, 0, size.width, size.height);
        dirty |= monitor.poll(area);
        if dirty || drawn.elapsed() >= Duration::from_secs(1) {
            session
                .terminal
                .draw(|frame| view::draw(frame, &monitor, theme))?;
            dirty = false;
            drawn = Instant::now();
        }
        match input.next()? {
            Some(Event::Key(key)) if key.kind != KeyEventKind::Release => {
                if key.code == KeyCode::Char('z') && key.modifiers.contains(KeyModifiers::CONTROL) {
                    suspend = true;
                } else if matches!(key.code, KeyCode::Char('t' | 'T')) {
                    let backwards = key.code == KeyCode::Char('T');
                    monitor.config.themes.cycle(backwards);
                    theme = Theme::new(&monitor.config);
                } else if !monitor.key(key, area) {
                    break;
                }
                dirty = true;
            }
            Some(Event::Resize(_, _)) => dirty = true,
            Some(_) => {}
            None => std::thread::park_timeout(Duration::from_millis(100)),
        }
        if std::mem::take(&mut monitor.open) {
            let peer = &mut monitor.peers[monitor.selected];
            // Its xtop did not answer a moment ago.
            if peer.stats && !matches!(peer.route, Route::Xsh(_)) {
                monitor.detail = true;
                continue;
            }
            let mut app = App::new(monitor.config.clone());
            app.nested = true;
            match open(session, &mut app, input, &peer.name, &peer.route, signals)? {
                Closed::Quit => break,
                Closed::Back => {}
                Closed::Unreachable(error) if peer.pin.is_none() && !peer.stats => {
                    monitor.notice = Some(error);
                }
                Closed::Unreachable(_) => monitor.detail = true,
            }
            monitor.config.themes = app.config.themes;
            theme = Theme::new(&monitor.config);
            dirty = true;
        }
    }
    Ok(())
}
