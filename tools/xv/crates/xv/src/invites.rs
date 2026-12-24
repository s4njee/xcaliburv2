//! Guests let in for a limited time (BL-312).
//!
//! An invitation is a PIN made here instead of on the viewer. The first computer that proves it
//! knows the PIN has the invitation until it ends; it may only watch, and is never saved as a
//! device. Streetlight's PINs have four digits, so an invitation takes few guesses.

use std::collections::HashMap;
use std::time::{Duration, Instant, SystemTime};

/// Viewers add this to their name, so an invitation is only spent on those who say they have one.
pub const MARK: &str = " (invited)";
const GUESSES: u8 = 3;

/// A moment that passes even when the computer sleeps, or its clock is set back.
#[derive(Debug, Clone, Copy)]
struct Deadline(Instant, SystemTime);

impl Deadline {
    fn after(time: Duration) -> Self {
        Self(Instant::now() + time, SystemTime::now() + time)
    }

    fn passed(self) -> bool {
        Instant::now() >= self.0 || SystemTime::now() >= self.1
    }
}

struct Invite {
    pin: String,
    until: Deadline,
    guesses: u8,
    /// Who used it, by fingerprint.
    guest: Option<String>,
    /// That it takes no more guesses has been said.
    said: bool,
}

#[derive(Default)]
pub struct Invites {
    open: Option<Invite>,
    /// Everyone an invitation answered: until when each may stay, by fingerprint.
    answered: HashMap<String, (String, Deadline)>,
}

impl Invites {
    /// Makes an invitation, in place of the one before.
    pub fn create(&mut self, length: Duration) -> String {
        let pin = xv_viewer::core::random_pin();
        self.open = Some(Invite {
            pin: pin.clone(),
            until: Deadline::after(length),
            guesses: 0,
            guest: None,
            said: false,
        });
        pin
    }

    /// Withdraws the invitation and ends the time of everyone it let in.
    pub fn cancel(&mut self) -> bool {
        let now = Deadline::after(Duration::ZERO);
        for (_, until) in self.answered.values_mut() {
            *until = now;
        }
        self.open.take().is_some()
    }

    /// The PIN to answer a pairing request with, if it is for an open invitation.
    pub fn answer(&mut self, name: &str, fingerprint: &str) -> Option<String> {
        name.strip_suffix(MARK)?;
        let invite = self.open.as_mut().filter(|i| !i.until.passed())?;
        match &invite.guest {
            Some(guest) if guest != fingerprint => return None,
            Some(_) => {}
            None if invite.guesses >= GUESSES => return None,
            None => invite.guesses += 1,
        }
        self.answered
            .insert(fingerprint.into(), (name.into(), invite.until));
        Some(invite.pin.clone())
    }

    /// The owner let this computer in some other way, which has no end.
    pub fn forget(&mut self, fingerprint: &str) {
        self.answered.remove(fingerprint);
    }

    /// Notes who is connected now. Says once when a guest has used the invitation, or when it
    /// closes unused.
    pub fn look(&mut self, viewer: Option<&str>) -> Option<String> {
        let invite = self.open.as_mut()?;
        if invite.guest.is_none()
            && let Some(viewer) = viewer
            && let Some((name, _)) = self.answered.get(viewer)
        {
            invite.guest = Some(viewer.into());
            return Some(format!("\"{name}\" used the invitation"));
        }
        if invite.until.passed() {
            self.open = None;
            return Some("the invitation has ended".into());
        }
        if invite.guest.is_none() && invite.guesses >= GUESSES && !invite.said {
            invite.said = true;
            return Some(format!(
                "{GUESSES} attempts were made on the invitation, so it takes no more; \
                 `xv server invite` makes a new one"
            ));
        }
        None
    }

    /// Whether this computer was let in by an invitation, and its time is up.
    pub fn over(&self, fingerprint: &str) -> bool {
        self.answered
            .get(fingerprint)
            .is_some_and(|(_, until)| until.passed())
    }

    /// Whether anyone by this name was let in by an invitation, and their time is up.
    pub fn over_by_name(&self, name: &str) -> bool {
        self.answered
            .values()
            .any(|(guest, until)| guest == name && until.passed())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: Duration = Duration::from_secs(3600);

    #[test]
    fn one_guest_has_the_invitation_until_it_ends() {
        let mut invites = Invites::default();
        assert_eq!(invites.answer("a (invited)", "aa"), None);
        let pin = invites.create(HOUR);
        assert_eq!(pin.len(), 4);
        assert_eq!(invites.answer("a", "aa"), None, "not one who was invited");
        assert_eq!(invites.answer("a (invited)", "aa"), Some(pin.clone()));
        assert!(invites.look(Some("bb")).is_none());
        assert!(invites.look(Some("aa")).unwrap().contains("used"));
        assert_eq!(invites.answer("b (invited)", "bb"), None, "it is spent");
        assert_eq!(invites.answer("a (invited)", "aa"), Some(pin), "back again");
        assert!(!invites.over("aa"));
        assert!(invites.cancel());
        assert!(invites.over("aa") && invites.over_by_name("a (invited)"));
        assert_eq!(invites.answer("a (invited)", "aa"), None);
        invites.forget("aa");
        assert!(!invites.over("aa"));
    }

    #[test]
    fn a_pin_cannot_be_guessed_for_long() {
        let mut invites = Invites::default();
        invites.create(HOUR);
        for n in 0..GUESSES {
            assert!(invites.answer("x (invited)", &n.to_string()).is_some());
        }
        assert_eq!(invites.answer("x (invited)", "9"), None);
        assert!(invites.look(None).unwrap().contains("no more"));
        assert!(invites.look(None).is_none());
        // The last of them was right after all.
        assert!(invites.look(Some("2")).unwrap().contains("used"));
    }

    #[test]
    fn time_runs_out() {
        let mut invites = Invites::default();
        invites.create(Duration::ZERO);
        assert_eq!(invites.answer("a (invited)", "aa"), None);
        assert!(invites.look(None).unwrap().contains("ended"));
        assert!(!invites.cancel());
    }
}
