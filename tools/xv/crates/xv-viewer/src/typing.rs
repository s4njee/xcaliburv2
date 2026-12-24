//! Types the local clipboard on the server, for password prompts and consoles that take no paste
//! (BL-207).
//!
//! A server that takes text gets the characters, whatever its keyboard layout. An older one gets
//! the keys of a US keyboard, so only what that has can be typed. The text is never logged or
//! shown.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use streetlight_client_core::InputEvent;
use xv_keymap::evdev::KEY_LEFTSHIFT;

const LIMIT: usize = 10_000;
/// Longer text, or more than one line, is typed only after a second press.
const ASK_ABOVE: usize = 200;
const ASK_FOR: Duration = Duration::from_secs(5);
/// Together, about 200 characters a second: slow enough for a console.
const EVERY: Duration = Duration::from_millis(50);
const AT_ONCE: usize = 10;

#[derive(Default)]
pub(crate) struct Typing {
    left: VecDeque<char>,
    next: Option<Instant>,
    asked: Option<(String, Instant)>,
}

/// What to tell the person.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Offer {
    Started,
    Say(String),
}

impl Typing {
    pub fn active(&self) -> bool {
        !self.left.is_empty()
    }

    /// Stops, and forgets what was left. Whether there was anything.
    pub fn cancel(&mut self) -> bool {
        self.asked = None;
        self.next = None;
        let active = self.active();
        self.left = VecDeque::new();
        active
    }

    /// The second press for text that needed one.
    pub fn confirm(&mut self, now: Instant) -> bool {
        match self.asked.take() {
            Some((text, since)) if now.duration_since(since) < ASK_FOR => {
                self.left = text.chars().collect();
                self.next = Some(now);
                true
            }
            _ => false,
        }
    }

    /// Takes the clipboard's text, to type now or after a second press.
    pub fn offer(&mut self, text: Option<&str>, any_text: bool, now: Instant) -> Offer {
        let text: String = text
            .unwrap_or_default()
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .chars()
            .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
            .collect();
        let count = text.chars().count();
        if count == 0 {
            return Offer::Say("the clipboard has no text to type".into());
        }
        if count > LIMIT {
            return Offer::Say(format!(
                "the clipboard is too long to type: {count} characters, and {LIMIT} is the most"
            ));
        }
        if !any_text {
            let missing = text
                .chars()
                .filter(|&c| xv_keymap::us_key(c).is_none())
                .count();
            if missing > 0 {
                return Offer::Say(format!(
                    "this server only takes keys, and {missing} of these characters are not on a \
                     US keyboard; nothing was typed"
                ));
            }
        }
        let lines = text.split('\n').count();
        if count > ASK_ABOVE || lines > 1 {
            self.asked = Some((text, now));
            return Offer::Say(format!(
                "type {count} characters in {lines} {}? press Ctrl Alt Shift T again",
                if lines == 1 { "line" } else { "lines" }
            ));
        }
        self.left = text.chars().collect();
        self.next = Some(now);
        Offer::Started
    }

    /// The events that are due.
    pub fn poll(&mut self, any_text: bool, now: Instant) -> Vec<InputEvent> {
        if !self.active() || self.next.is_some_and(|next| now < next) {
            return Vec::new();
        }
        self.next = Some(now + EVERY);
        let count = self.left.len().min(AT_ONCE);
        let due = self.left.drain(..count);
        if any_text {
            return vec![InputEvent::Text(due.collect())];
        }
        due.filter_map(xv_keymap::us_key)
            .flat_map(|(code, shift)| {
                let key = |code, down| InputEvent::Key { code, down };
                let shifted = move |down| shift.then(|| key(KEY_LEFTSHIFT, down));
                [
                    shifted(true),
                    Some(key(code, true)),
                    Some(key(code, false)),
                    shifted(false),
                ]
            })
            .flatten()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_text_goes_at_once_and_at_a_steady_rate() {
        let mut typing = Typing::default();
        let now = Instant::now();
        assert_eq!(typing.offer(Some("pässwörd-12"), true, now), Offer::Started);
        let first = typing.poll(true, now);
        assert!(matches!(&first[..], [InputEvent::Text(t)] if t == "pässwörd-1"));
        assert!(typing.poll(true, now).is_empty());
        let rest = typing.poll(true, now + EVERY);
        assert!(matches!(&rest[..], [InputEvent::Text(t)] if t == "2"));
        assert!(!typing.active());
    }

    #[test]
    fn long_text_and_several_lines_need_a_second_press_in_time() {
        let mut typing = Typing::default();
        let now = Instant::now();
        assert!(matches!(
            typing.offer(Some("rm -r x\r\n"), true, now),
            Offer::Say(_)
        ));
        assert!(!typing.active() && typing.poll(true, now).is_empty());
        assert!(!typing.confirm(now + ASK_FOR));
        assert!(!typing.confirm(now), "asked once, forgotten once");
        typing.offer(Some(&"a".repeat(ASK_ABOVE + 1)), true, now);
        assert!(typing.confirm(now) && typing.active());
        assert!(typing.cancel() && !typing.cancel());
        assert!(matches!(
            typing.offer(Some(&"a".repeat(LIMIT + 1)), true, now),
            Offer::Say(_)
        ));
        assert!(!typing.confirm(now));
        assert!(matches!(typing.offer(None, true, now), Offer::Say(_)));
    }

    #[test]
    fn a_server_without_text_gets_us_keys_or_nothing() {
        let mut typing = Typing::default();
        let now = Instant::now();
        assert!(matches!(typing.offer(Some("é"), false, now), Offer::Say(_)));
        assert_eq!(typing.offer(Some("aB"), false, now), Offer::Started);
        let key = |code, down| InputEvent::Key { code, down };
        assert_eq!(
            format!("{:?}", typing.poll(false, now)),
            format!(
                "{:?}",
                [
                    key(30, true),
                    key(30, false),
                    key(KEY_LEFTSHIFT, true),
                    key(48, true),
                    key(48, false),
                    key(KEY_LEFTSHIFT, false)
                ]
            )
        );
    }
}
