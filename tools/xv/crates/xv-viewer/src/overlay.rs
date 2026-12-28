//! What xv draws over the picture: connection numbers and a frame-time graph (BL-210, C4.3), a red
//! dot when frames stall or get lost, and short messages.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::menu::glyph;

/// How much of the past the graph shows.
const GRAPH_US: u64 = 5_000_000;
const COLUMNS: usize = 250;
/// How often the numbers are drawn again.
const REFRESH: Duration = Duration::from_millis(100);
const TROUBLE: Duration = Duration::from_secs(3);
const MESSAGE: Duration = Duration::from_secs(5);

/// A colour as full-range luma and chroma, as the shader wants it.
#[derive(Clone, Copy)]
struct Ink(u8, u8, u8);

const PANEL: Ink = Ink(24, 128, 128);
const TEXT: Ink = Ink(235, 128, 128);
const DIM: Ink = Ink(150, 128, 128);
const LINE: Ink = Ink(70, 128, 128);
const GOOD: Ink = Ink(160, 100, 70);
const RED: Ink = Ink(100, 100, 220);
const ORANGE: Ink = Ink(165, 50, 180);
const YELLOW: Ink = Ink(210, 40, 145);
const PURPLE: Ink = Ink(130, 190, 160);

/// An image with one luma byte a pixel and a chroma pair for every two by two of them.
pub(crate) struct Canvas {
    pub size: (u32, u32),
    pub y: Vec<u8>,
    pub uv: Vec<u8>,
}

impl Canvas {
    fn new(width: usize, height: usize) -> Self {
        let (width, height) = (width.next_multiple_of(2), height.next_multiple_of(2));
        let mut canvas = Self {
            size: (width as u32, height as u32),
            y: vec![0; width * height],
            uv: vec![128; width * height / 2],
        };
        canvas.fill(0, 0, width, height, PANEL);
        canvas
    }

    fn fill(&mut self, x: usize, y: usize, w: usize, h: usize, ink: Ink) {
        let (width, height) = (self.size.0 as usize, self.size.1 as usize);
        let (right, bottom) = ((x + w).min(width), (y + h).min(height));
        if x >= right || y >= bottom {
            return;
        }
        for row in y..bottom {
            self.y[row * width + x..row * width + right].fill(ink.0);
        }
        for row in y / 2..bottom.div_ceil(2) {
            for column in x / 2..right.div_ceil(2) {
                let at = row * width + column * 2;
                self.uv[at..at + 2].copy_from_slice(&[ink.1, ink.2]);
            }
        }
    }

    /// Letters are 10 by 14 pixels, 12 apart. A character without a glyph leaves a space.
    fn text(&mut self, x: usize, y: usize, ink: Ink, text: &str) {
        for (i, c) in text.chars().enumerate() {
            let Some(rows) = u8::try_from(c).ok().and_then(glyph) else {
                continue;
            };
            for (row, bits) in rows.iter().enumerate() {
                for column in 0..5 {
                    if bits & (0b10000 >> column) != 0 {
                        self.fill(x + i * 12 + column * 2, y + row * 2, 2, 2, ink);
                    }
                }
            }
        }
    }
}

/// The numbers for the panel.
#[derive(Default)]
pub(crate) struct Numbers {
    pub rtt_ms: f32,
    pub fps: f32,
    pub mbps: f32,
    pub lost: u64,
    pub stream: String,
    pub decoder: String,
    pub path: String,
    pub audio_ms: Option<usize>,
}

struct Frame {
    at: u64,
    micros: u64,
    stall: Option<&'static str>,
}

#[derive(Default)]
pub(crate) struct Overlay {
    pub panel: bool,
    message: Option<(Vec<String>, Instant)>,
    trouble: Option<Instant>,
    frames: VecDeque<Frame>,
    /// The graph shows capture to screen, not arrival to screen.
    whole_way: bool,
    lost: u64,
    drawn: Option<Instant>,
    /// What the renderer shows now.
    visible: Kind,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Kind {
    #[default]
    Nothing,
    Dot,
    Message,
    Panel,
}

pub(crate) enum Change {
    None,
    Hide,
    Show(Canvas),
}

impl Overlay {
    /// Shows a few words for a while, for things the window has no other place to say.
    pub fn say(&mut self, text: &str) {
        self.message = Some((wrap(text, 40), Instant::now()));
        self.drawn = None;
    }

    pub fn clear_message(&mut self) {
        self.message = None;
    }

    pub fn toggle(&mut self) {
        self.panel = !self.panel;
        self.drawn = None;
    }

    /// A frame reached the screen. `stall` is the cause of the wait before it, if there was one.
    pub fn frame(
        &mut self,
        at: u64,
        arrival_us: u64,
        capture_us: Option<u64>,
        stall: Option<&'static str>,
    ) {
        if stall.is_some() {
            self.trouble = Some(Instant::now());
        }
        if self.whole_way != capture_us.is_some() {
            self.whole_way = capture_us.is_some();
            self.frames.clear();
        }
        self.frames.push_back(Frame {
            at,
            micros: capture_us.unwrap_or(arrival_us),
            stall,
        });
        while self
            .frames
            .front()
            .is_some_and(|f| f.at + GRAPH_US < at || f.at > at)
        {
            self.frames.pop_front();
        }
    }

    /// A new connection counts from nothing.
    pub fn reconnected(&mut self) {
        self.lost = 0;
        self.frames.clear();
    }

    /// Notices new losses. Call it often; it costs nothing.
    pub fn losses(&mut self, lost: u64) {
        if lost > self.lost {
            self.trouble = Some(Instant::now());
        }
        self.lost = lost;
    }

    /// What to draw now, if that has changed. `numbers` is asked for only when they are shown.
    pub fn update(
        &mut self,
        now: Instant,
        now_us: u64,
        themed: bool,
        numbers: impl FnOnce() -> Numbers,
    ) -> Change {
        if self
            .message
            .as_ref()
            .is_some_and(|(_, since)| now.duration_since(*since) >= MESSAGE)
        {
            self.message = None;
        }
        let kind = if self.message.is_some() {
            Kind::Message
        } else if self.panel && !themed {
            Kind::Panel
        } else if self
            .trouble
            .is_some_and(|since| now.duration_since(since) < TROUBLE)
        {
            Kind::Dot
        } else {
            Kind::Nothing
        };
        let stale = self
            .drawn
            .is_none_or(|drawn| now.duration_since(drawn) >= REFRESH);
        if kind == self.visible && !(stale && kind == Kind::Panel) && self.drawn.is_some() {
            return Change::None;
        }
        let was = std::mem::replace(&mut self.visible, kind);
        self.drawn = Some(now);
        match kind {
            Kind::Nothing if was == Kind::Nothing => Change::None,
            Kind::Nothing => Change::Hide,
            Kind::Dot => {
                let mut dot = Canvas::new(16, 16);
                dot.fill(2, 2, 12, 12, RED);
                Change::Show(dot)
            }
            Kind::Message => {
                let lines = &self.message.as_ref().unwrap().0;
                let widest = lines.iter().map(|l| l.chars().count()).max().unwrap_or(0);
                let mut canvas = Canvas::new(widest * 12 + 24, lines.len() * 22 + 18);
                for (i, line) in lines.iter().enumerate() {
                    canvas.text(12, 12 + i * 22, TEXT, line);
                }
                Change::Show(canvas)
            }
            Kind::Panel => Change::Show(self.panel_image(now, now_us, &numbers())),
        }
    }

    fn panel_image(&self, now: Instant, now_us: u64, n: &Numbers) -> Canvas {
        let mut canvas = Canvas::new(COLUMNS * 2 + 24, 238);
        let trouble = self
            .trouble
            .is_some_and(|since| now.duration_since(since) < TROUBLE);
        if trouble {
            canvas.fill(COLUMNS * 2, 12, 12, 12, RED);
        }
        let columns = COLUMNS * 2 / 12;
        for (i, (ink, line)) in [
            (
                TEXT,
                format!(
                    "{:.0} FPS  {:.1} MBIT/S  RTT {:.1} MS",
                    n.fps, n.mbps, n.rtt_ms
                ),
            ),
            (TEXT, n.stream.clone()),
            (DIM, format!("DECODER {}", n.decoder)),
            (DIM, n.path.clone()),
            (
                DIM,
                format!(
                    "AUDIO BUFFER {}  LOST {}",
                    n.audio_ms.map_or("-".into(), |ms| format!("{ms} MS")),
                    n.lost
                ),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let line: String = line.chars().take(columns).collect();
            canvas.text(12, 12 + i * 22, ink, &line);
        }
        self.graph(&mut canvas, now_us, 12, 146, 80);
        let highest = self.frames.iter().map(|f| f.micros).max().unwrap_or(0);
        canvas.text(
            12,
            126,
            DIM,
            &format!(
                "{} TO SCREEN, PEAK {:.0} MS",
                if self.whole_way { "CAPTURE" } else { "ARRIVAL" },
                highest as f64 / 1000.0
            ),
        );
        canvas
    }

    pub fn samples(&self, now_us: u64) -> [(f32, bool); 80] {
        const BARS: usize = 80;
        let mut bars: [(f32, bool); BARS] = [(0., false); BARS];
        let top = self
            .frames
            .iter()
            .map(|f| f.micros)
            .max()
            .unwrap_or(0)
            .max(50_000) as f32;
        for frame in &self.frames {
            let age = now_us.saturating_sub(frame.at);
            if age >= GRAPH_US {
                continue;
            }
            let column = BARS - 1 - (age as usize * BARS / GRAPH_US as usize);
            let stalled = frame.stall.is_some();
            let height = if stalled {
                1.
            } else {
                (frame.micros as f32 / top).max(0.04)
            };
            let (previous, was_stalled) = &mut bars[column];
            *previous = previous.max(height);
            *was_stalled |= stalled;
        }
        bars
    }

    /// One bar for each frame, newest on the right, as tall as the frame took. The wait before a
    /// stalled frame is a full-height bar in its cause's colour.
    fn graph(&self, canvas: &mut Canvas, now_us: u64, x: usize, y: usize, height: usize) {
        canvas.fill(x, y + height, COLUMNS * 2, 2, LINE);
        // At least 50 ms from top to bottom, so a good connection looks like one.
        let top = self
            .frames
            .iter()
            .map(|f| f.micros)
            .max()
            .unwrap_or(0)
            .max(50_000);
        let mut bars: Vec<(usize, Option<&'static str>)> = vec![(0, None); COLUMNS];
        for frame in &self.frames {
            let age = now_us.saturating_sub(frame.at);
            if age >= GRAPH_US {
                continue;
            }
            let column = COLUMNS - 1 - (age as usize * COLUMNS / GRAPH_US as usize);
            let tall = (frame.micros as usize * height / top as usize).max(2);
            bars[column].0 = bars[column].0.max(tall);
            bars[column].1 = bars[column].1.or(frame.stall);
        }
        for (column, (tall, stall)) in bars.into_iter().enumerate() {
            let (tall, ink) = match stall {
                Some(cause) => (height, stall_ink(cause)),
                None => (tall, GOOD),
            };
            canvas.fill(x + column * 2, y + height - tall, 2, tall, ink);
        }
    }
}

fn stall_ink(cause: &str) -> Ink {
    match cause {
        "network_loss" => RED,
        "waiting_for_keyframe" => YELLOW,
        "decode_stall" => ORANGE,
        _ => PURPLE,
    }
}

fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = vec![String::new()];
    for word in text.split_whitespace() {
        let line = lines.last_mut().unwrap();
        if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > width {
            lines.push(word.into());
        } else {
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(change: Change) -> Canvas {
        match change {
            Change::Show(canvas) => canvas,
            _ => panic!("nothing new to show"),
        }
    }

    #[test]
    fn a_red_dot_comes_and_goes_with_trouble() {
        let mut overlay = Overlay::default();
        let now = Instant::now();
        assert!(matches!(
            overlay.update(now, 0, false, Numbers::default),
            Change::None
        ));
        overlay.losses(3);
        let dot = shown(overlay.update(Instant::now(), 0, false, Numbers::default));
        assert_eq!(dot.size, (16, 16));
        overlay.losses(3);
        assert!(matches!(
            overlay.update(Instant::now(), 0, false, Numbers::default),
            Change::None
        ));
        let later = Instant::now() + TROUBLE;
        assert!(matches!(
            overlay.update(later, 0, false, Numbers::default),
            Change::Hide
        ));
    }

    #[test]
    fn a_stall_is_drawn_in_the_colour_of_its_cause() {
        let mut overlay = Overlay::default();
        overlay.toggle();
        for n in 0..60 {
            overlay.frame(n * 16_667, 8_000, None, None);
        }
        overlay.frame(1_200_000, 9_000, None, Some("decode_stall"));
        let canvas = shown(overlay.update(Instant::now(), 1_200_000, false, Numbers::default));
        // The newest column of the graph, near its top.
        let (x, y) = (12 + COLUMNS * 2 - 2, 148);
        let width = canvas.size.0 as usize;
        assert_eq!(canvas.y[y * width + x], ORANGE.0);
        let at = y / 2 * width + x;
        assert_eq!(&canvas.uv[at..at + 2], [ORANGE.1, ORANGE.2]);
    }

    #[test]
    fn a_message_wraps_and_a_long_word_cannot_overrun() {
        let mut overlay = Overlay::default();
        overlay.say("type 340 characters in 3 lines? press the shortcut again within 5 seconds");
        let canvas = shown(overlay.update(Instant::now(), 0, false, Numbers::default));
        assert_eq!(canvas.size, (37 * 12 + 24, 2 * 22 + 18));
        assert_eq!(canvas.y.len(), canvas.uv.len() * 2);
    }
}
