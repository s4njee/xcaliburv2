use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use streetlight_client_core::{GamepadState, InputEvent, pad_buttons as button};

use crate::gamepads::{MenuPress, SLOTS, menu_press};

/// A reserved modifier, followed by a second button held with it.
#[derive(Clone, Copy, Debug)]
pub struct MenuShortcut {
    modifier: u32,
    button: u32,
    hold: Duration,
}

impl Default for MenuShortcut {
    fn default() -> Self {
        Self {
            modifier: button::GUIDE,
            button: button::START,
            hold: Duration::from_millis(500),
        }
    }
}

impl MenuShortcut {
    pub fn new(buttons: Option<&[String; 2]>, hold_ms: Option<u16>) -> Result<Self> {
        let mut shortcut = Self::default();
        if let Some([modifier, trigger]) = buttons {
            shortcut.modifier = parse_button(modifier)?;
            shortcut.button = parse_button(trigger)?;
            ensure!(
                shortcut.modifier != shortcut.button,
                "menu_buttons must be different"
            );
        }
        if let Some(ms) = hold_ms {
            ensure!(ms > 0, "menu_hold_ms must be greater than zero");
            shortcut.hold = Duration::from_millis(ms.into());
        }
        Ok(shortcut)
    }
}

fn parse_button(name: &str) -> Result<u32> {
    [
        ("a", button::A),
        ("b", button::B),
        ("x", button::X),
        ("y", button::Y),
        ("lb", button::LB),
        ("rb", button::RB),
        ("back", button::BACK),
        ("start", button::START),
        ("guide", button::GUIDE),
        ("ls", button::LS),
        ("rs", button::RS),
        ("up", button::UP),
        ("down", button::DOWN),
        ("left", button::LEFT),
        ("right", button::RIGHT),
    ]
    .into_iter()
    .find_map(|(key, mask)| (key == name).then_some(mask))
    .with_context(|| format!("unknown button {name:?} in menu_buttons"))
}

#[derive(Default)]
struct Pad {
    state: Option<GamepadState>,
    sent: Option<GamepadState>,
    chord_at: Option<Instant>,
    blocked: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Change {
    None,
    Redraw,
    Quit,
    AnswerRate(bool),
}

#[derive(Default)]
pub(crate) struct SessionMenu {
    pads: [Pad; SLOTS],
    pub open: bool,
    pub quit_selected: bool,
    pub rate_prompt: bool,
}

impl SessionMenu {
    pub fn toggle(&mut self) {
        self.open = !self.open;
        self.rate_prompt = false;
        self.quit_selected = false;
        for pad in &mut self.pads {
            if let Some(state) = pad.state {
                pad.blocked |= state.buttons;
            }
            pad.chord_at = None;
        }
    }

    pub fn sync_rate_prompt(&mut self, pending: bool) -> bool {
        if (pending && !self.open) || (!pending && self.rate_prompt) {
            self.toggle();
            self.rate_prompt = pending;
            return true;
        }
        false
    }

    pub fn press(&mut self, press: MenuPress) -> Change {
        if self.rate_prompt && matches!(press, MenuPress::Accept | MenuPress::Back) {
            let allow = matches!(press, MenuPress::Accept) && self.quit_selected;
            self.toggle();
            return Change::AnswerRate(allow);
        }
        match press {
            MenuPress::Accept if self.quit_selected => return Change::Quit,
            MenuPress::Accept | MenuPress::Back => self.toggle(),
            MenuPress::Up | MenuPress::Down => self.quit_selected = !self.quit_selected,
        }
        Change::Redraw
    }

    pub fn update(
        &mut self,
        events: Vec<InputEvent>,
        now: Instant,
        shortcut: MenuShortcut,
    ) -> Change {
        let chord = shortcut.modifier | shortcut.button;
        let mut pressed = 0;
        for event in events {
            match event {
                InputEvent::Gamepad(state) => {
                    let pad = &mut self.pads[usize::from(state.id)];
                    let old_buttons = pad.state.map_or(state.buttons, |old| old.buttons);
                    if pad.state.is_none() {
                        pad.blocked = state.buttons;
                    }
                    let rising = state.buttons & !old_buttons;
                    pad.state = Some(state);
                    pad.blocked &= state.buttons;
                    if self.open {
                        pressed |= rising;
                        pad.blocked |= state.buttons;
                    } else if state.buttons & chord != chord {
                        pad.chord_at = None;
                    } else if rising & shortcut.button != 0 && pad.blocked & chord == 0 {
                        pad.chord_at = Some(now);
                        pad.blocked |= shortcut.button;
                    }
                }
                InputEvent::GamepadDisconnected { id } => {
                    let pad = &mut self.pads[usize::from(id)];
                    pad.state = None;
                    pad.chord_at = None;
                    pad.blocked = 0;
                }
                _ => {}
            }
        }
        if self.open {
            return menu_press(pressed).map_or(Change::None, |press| self.press(press));
        }
        if self.pads.iter().any(|pad| {
            pad.chord_at
                .is_some_and(|start| now.duration_since(start) >= shortcut.hold)
        }) {
            self.toggle();
            return Change::Redraw;
        }
        Change::None
    }

    pub fn forward(
        &mut self,
        enabled: bool,
        shortcut: MenuShortcut,
    ) -> impl Iterator<Item = InputEvent> + '_ {
        let enabled = enabled && !self.open;
        self.pads.iter_mut().filter_map(move |pad| {
            let next = pad.state.filter(|_| enabled).map(|mut state| {
                state.buttons &= !(shortcut.modifier | pad.blocked);
                state
            });
            if next == pad.sent {
                return None;
            }
            let old = std::mem::replace(&mut pad.sent, next);
            match next {
                Some(state) => Some(InputEvent::Gamepad(state)),
                None => old.map(|prior| InputEvent::GamepadDisconnected { id: prior.id }),
            }
        })
    }

    pub fn reset_input(&mut self) {
        self.pads = Default::default();
    }
}

// A small grayscale menu shared by the window and the direct TV scanout.
pub(crate) const SIZE: (u32, u32) = (240, 144);

pub(crate) fn image(quit_selected: bool, rate_prompt: bool) -> Vec<u8> {
    let mut canvas = vec![16; (SIZE.0 * SIZE.1) as usize];
    fill(&mut canvas, (20, 12, 200, 120), 28);
    let (title, first, second) = if rate_prompt {
        ("WEAK CONNECTION", "KEEP FPS", "USE 30 FPS")
    } else {
        ("SESSION MENU", "RESUME", "DISCONNECT")
    };
    label(&mut canvas, 32, 24, 2, 245, title);
    for (quit, y, title) in [(false, 48, first), (true, 78, second)] {
        let selected = quit == quit_selected;
        fill(
            &mut canvas,
            (30, y, 180, 24),
            if selected { 230 } else { 47 },
        );
        label(
            &mut canvas,
            36,
            y + 5,
            2,
            if selected { 20 } else { 238 },
            title,
        );
    }
    label(&mut canvas, 32, 112, 1, 190, "D PAD MOVE  A SELECT  B BACK");
    canvas
}

fn fill(canvas: &mut [u8], (x, y, w, h): (usize, usize, usize, usize), shade: u8) {
    for row in canvas
        .as_chunks_mut::<{ SIZE.0 as usize }>()
        .0
        .iter_mut()
        .skip(y)
        .take(h)
    {
        row[x..x + w].fill(shade);
    }
}

fn label(canvas: &mut [u8], x: usize, y: usize, scale: usize, shade: u8, text: &str) {
    for (i, byte) in text.bytes().enumerate() {
        let Some(glyph) = glyph(byte) else {
            continue;
        };
        for (row, &bits) in glyph.iter().enumerate() {
            for column in 0..5 {
                if bits & (0b10000 >> column) != 0 {
                    fill(
                        canvas,
                        (x + (i * 6 + column) * scale, y + row * scale, scale, scale),
                        shade,
                    );
                }
            }
        }
    }
}

/// Five pixels wide, top row first. Small letters look like capitals.
pub(crate) fn glyph(byte: u8) -> Option<&'static [u8; 7]> {
    Some(match byte.to_ascii_uppercase() {
        letter @ b'A'..=b'Z' => &GLYPHS[usize::from(letter - b'A')],
        digit @ b'0'..=b'9' => &DIGITS[usize::from(digit - b'0')],
        b'.' => &[0, 0, 0, 0, 0, 12, 12],
        b',' => &[0, 0, 0, 0, 12, 4, 8],
        b':' => &[0, 12, 12, 0, 12, 12, 0],
        b'/' => &[1, 1, 2, 4, 8, 16, 16],
        b'%' => &[24, 25, 2, 4, 8, 19, 3],
        b'-' => &[0, 0, 0, 31, 0, 0, 0],
        b'+' => &[0, 4, 4, 31, 4, 4, 0],
        b'(' => &[2, 4, 8, 8, 8, 4, 2],
        b')' => &[8, 4, 2, 2, 2, 4, 8],
        b'?' => &[14, 17, 1, 2, 4, 0, 4],
        b'_' => &[0, 0, 0, 0, 0, 0, 31],
        _ => return None,
    })
}

const DIGITS: [[u8; 7]; 10] = [
    [14, 17, 17, 17, 17, 17, 14],
    [4, 12, 4, 4, 4, 4, 14],
    [14, 17, 1, 2, 4, 8, 31],
    [30, 1, 1, 14, 1, 1, 30],
    [2, 6, 10, 18, 31, 2, 2],
    [31, 16, 30, 1, 1, 17, 14],
    [6, 8, 16, 30, 17, 17, 14],
    [31, 1, 2, 4, 8, 8, 8],
    [14, 17, 17, 14, 17, 17, 14],
    [14, 17, 17, 15, 1, 2, 12],
];

const GLYPHS: [[u8; 7]; 26] = [
    [14, 17, 17, 31, 17, 17, 17],
    [30, 17, 17, 30, 17, 17, 30],
    [14, 17, 16, 16, 16, 17, 14],
    [30, 17, 17, 17, 17, 17, 30],
    [31, 16, 16, 30, 16, 16, 31],
    [31, 16, 16, 30, 16, 16, 16],
    [14, 17, 16, 23, 17, 17, 14],
    [17, 17, 17, 31, 17, 17, 17],
    [14, 4, 4, 4, 4, 4, 14],
    [7, 2, 2, 2, 18, 18, 12],
    [17, 18, 20, 24, 20, 18, 17],
    [16, 16, 16, 16, 16, 16, 31],
    [17, 27, 21, 21, 17, 17, 17],
    [17, 25, 21, 19, 17, 17, 17],
    [14, 17, 17, 17, 17, 17, 14],
    [30, 17, 17, 30, 16, 16, 16],
    [14, 17, 17, 17, 21, 18, 13],
    [30, 17, 17, 30, 20, 18, 17],
    [15, 16, 16, 14, 1, 1, 30],
    [31, 4, 4, 4, 4, 4, 4],
    [17, 17, 17, 17, 17, 17, 14],
    [17, 17, 17, 17, 17, 10, 4],
    [17, 17, 17, 21, 21, 27, 17],
    [17, 17, 10, 4, 10, 17, 17],
    [17, 17, 10, 4, 4, 4, 4],
    [31, 1, 2, 4, 8, 16, 31],
];

#[cfg(test)]
mod tests {
    use super::*;

    fn state(buttons: u32) -> Vec<InputEvent> {
        vec![InputEvent::Gamepad(GamepadState {
            buttons,
            ..Default::default()
        })]
    }

    #[test]
    fn held_shortcut_consumes_buttons_and_menu_actions_stay_local() {
        let mut menu = SessionMenu::default();
        let shortcut = MenuShortcut::default();
        let now = Instant::now();
        menu.update(state(0), now, shortcut);
        assert!(matches!(
            menu.forward(true, shortcut).next(),
            Some(InputEvent::Gamepad(_))
        ));

        // Start works as an ordinary game button on its own.
        menu.update(state(button::START), now, shortcut);
        assert!(matches!(
            menu.forward(true, shortcut).next(),
            Some(InputEvent::Gamepad(snapshot)) if snapshot.buttons == button::START
        ));
        menu.update(state(button::GUIDE), now, shortcut);
        assert!(matches!(
            menu.forward(true, shortcut).next(),
            Some(InputEvent::Gamepad(snapshot)) if snapshot.buttons == 0
        ));
        let chord = button::GUIDE | button::START;
        assert_eq!(menu.update(state(chord), now, shortcut), Change::None);
        assert!(menu.forward(true, shortcut).next().is_none());
        assert_eq!(
            menu.update(
                Vec::new(),
                now + shortcut.hold - Duration::from_millis(1),
                shortcut
            ),
            Change::None
        );
        let ready = now + shortcut.hold;
        assert_eq!(menu.update(Vec::new(), ready, shortcut), Change::Redraw);
        assert!(matches!(
            menu.forward(true, shortcut).next(),
            Some(InputEvent::GamepadDisconnected { id: 0 })
        ));

        assert_eq!(
            menu.update(state(chord | button::DOWN), ready, shortcut),
            Change::Redraw
        );
        assert!(menu.quit_selected);
        assert!(menu.forward(true, shortcut).next().is_none());
        assert_eq!(
            menu.update(state(chord | button::B), ready, shortcut),
            Change::Redraw
        );
        assert!(!menu.open);
        assert!(matches!(
            menu.forward(true, shortcut).next(),
            Some(InputEvent::Gamepad(snapshot)) if snapshot.buttons == 0
        ));
        assert_eq!(
            menu.update(Vec::new(), ready + shortcut.hold, shortcut),
            Change::None
        );
        menu.update(state(0), ready, shortcut);
        menu.update(state(button::B), ready, shortcut);
        assert!(matches!(
            menu.forward(true, shortcut).next(),
            Some(InputEvent::Gamepad(snapshot)) if snapshot.buttons == button::B
        ));
    }

    #[test]
    fn custom_shortcut_requires_both_buttons_for_the_entire_hold() {
        let mut menu = SessionMenu::default();
        let shortcut =
            MenuShortcut::new(Some(&["back".into(), "start".into()]), Some(150)).unwrap();
        let chord = button::BACK | button::START;
        let now = Instant::now();
        let ready = now + shortcut.hold;
        menu.update(state(0), now, shortcut);
        menu.update(state(chord), now, shortcut);
        menu.update(state(button::START), now, shortcut);
        assert_eq!(menu.update(Vec::new(), ready, shortcut), Change::None);
        menu.update(state(0), ready, shortcut);
        menu.update(state(chord), ready, shortcut);
        assert_eq!(
            menu.update(Vec::new(), ready + shortcut.hold, shortcut),
            Change::Redraw
        );
        assert_eq!(menu.press(MenuPress::Up), Change::Redraw);
        assert_eq!(menu.press(MenuPress::Accept), Change::Quit);
    }

    #[test]
    fn menu_images_have_distinct_selection_and_a_common_size() {
        let resume = image(false, false);
        let disconnect = image(true, false);
        assert_eq!(resume.len(), (SIZE.0 * SIZE.1) as usize);
        assert_eq!(disconnect.len(), resume.len());
        assert_ne!(resume, disconnect);
        assert_ne!(resume, image(false, true));
    }

    #[test]
    fn frame_rate_prompt_defaults_to_keeping_the_existing_rate() {
        let mut menu = SessionMenu::default();
        assert!(menu.sync_rate_prompt(true));
        assert_eq!(menu.press(MenuPress::Accept), Change::AnswerRate(false));
        assert!(menu.sync_rate_prompt(true));
        assert_eq!(menu.press(MenuPress::Down), Change::Redraw);
        assert_eq!(menu.press(MenuPress::Back), Change::AnswerRate(false));
        assert!(menu.sync_rate_prompt(true));
        assert_eq!(menu.press(MenuPress::Down), Change::Redraw);
        assert_eq!(menu.press(MenuPress::Accept), Change::AnswerRate(true));
        assert!(!menu.open);
    }
}
