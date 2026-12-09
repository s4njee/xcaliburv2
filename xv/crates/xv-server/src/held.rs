//! Keys and buttons a viewer is holding down, so a backend can let go of all of them when a
//! session ends, the device loses control, or the server stops (XV-403).

use std::collections::BTreeSet;

use streetlight_proto::control::{InputEvent, MouseButton};

#[derive(Debug, Default)]
pub struct Held {
    keys: BTreeSet<u16>,
    buttons: Vec<MouseButton>,
}

impl Held {
    /// Notes a press or release.
    pub fn record(&mut self, event: &InputEvent) {
        match *event {
            InputEvent::Key { code, down: true } => {
                self.keys.insert(code);
            }
            InputEvent::Key { code, down: false } => {
                self.keys.remove(&code);
            }
            InputEvent::MouseButton { button, down: true } => {
                if !self.buttons.contains(&button) {
                    self.buttons.push(button);
                }
            }
            InputEvent::MouseButton {
                button,
                down: false,
            } => self.buttons.retain(|b| *b != button),
            _ => {}
        }
    }

    /// The releases for everything held, which are then forgotten.
    pub fn release_all(&mut self) -> Vec<InputEvent> {
        let keys = std::mem::take(&mut self.keys)
            .into_iter()
            .map(|code| InputEvent::Key { code, down: false });
        let buttons =
            std::mem::take(&mut self.buttons)
                .into_iter()
                .map(|button| InputEvent::MouseButton {
                    button,
                    down: false,
                });
        keys.chain(buttons).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty() && self.buttons.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn releases_only_what_is_still_down() {
        let mut held = Held::default();
        for e in [
            InputEvent::Key {
                code: 29,
                down: true,
            },
            InputEvent::Key {
                code: 30,
                down: true,
            },
            InputEvent::Key {
                code: 30,
                down: false,
            },
            InputEvent::MouseButton {
                button: MouseButton::Left,
                down: true,
            },
        ] {
            held.record(&e);
        }
        let released = held.release_all();
        assert_eq!(released.len(), 2);
        assert!(matches!(
            released[0],
            InputEvent::Key {
                code: 29,
                down: false
            }
        ));
        assert!(matches!(
            released[1],
            InputEvent::MouseButton {
                button: MouseButton::Left,
                down: false
            }
        ));
        assert!(held.is_empty() && held.release_all().is_empty());
    }
}
