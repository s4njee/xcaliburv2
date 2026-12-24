//! How hard a passphrase is to guess (PQ3.5), and passphrases worth having.

use xc_core::{Error, Result};
use zeroize::Zeroizing;
use zxcvbn::matching::patterns::MatchPattern;

/// The bits a new passphrase needs.
const ENOUGH: f64 = 80.0;

/// Guesses a second, for telling people how long a passphrase lasts: a room of graphics cards
/// against ZIP's fast key derivation. age's own is far slower to guess.
const GUESSES_A_SECOND: f64 = 1e10;

/// Words of the English BIP 39 list: 2048 of them, so 11 bits each. No two start with the same
/// four letters.
const WORDS: &str = include_str!("../assets/words.txt");
const SUGGESTED_WORDS: usize = 8;

/// The options of a command that takes a new passphrase or password.
#[derive(clap::Args, Clone, Copy, Default)]
pub(crate) struct Weak {
    /// Accept a new passphrase or password that is easy to guess.
    #[arg(long)]
    pub weak_ok: bool,
}

/// About how many bits of guessing `password` takes: the words, names, dates and keyboard runs
/// that a cracker tries first count for little, and what is left for the characters it uses.
fn bits(password: &str) -> f64 {
    let size = |used: bool, characters: u32| if used { characters } else { 0 };
    let alphabet = size(password.contains(|c: char| c.is_ascii_lowercase()), 26)
        + size(password.contains(|c: char| c.is_ascii_uppercase()), 26)
        + size(password.contains(|c: char| c.is_ascii_digit()), 10)
        + size(
            password.contains(|c: char| c.is_ascii() && !c.is_ascii_alphanumeric()),
            33,
        )
        + size(!password.is_ascii(), 100);
    let each = f64::from(alphabet.max(1)).log2();
    // The estimator looks at the first 100 characters. No longer passphrase needs more.
    zxcvbn::zxcvbn(password, &["xc", "archive", "backup"])
        .sequence()
        .iter()
        .map(|found| {
            // It counts ten guesses for a character that fits no pattern, which would call
            // sixteen random letters weak.
            if matches!(found.pattern, MatchPattern::BruteForce) {
                return each * found.token.chars().count() as f64;
            }
            // At least two guesses, for whether the pattern is there at all.
            (found.guesses.unwrap_or(1).max(2) as f64).log2()
        })
        .sum()
}

/// How long guessing takes on average, in words.
fn lasts(bits: f64) -> String {
    let seconds = (bits - 1.0).exp2() / GUESSES_A_SECOND;
    let (n, unit) = match seconds {
        s if s < 1.0 => return "less than a second".into(),
        s if s < 60.0 => (s, "second"),
        s if s < 3600.0 => (s / 60.0, "minute"),
        s if s < 86_400.0 => (s / 3600.0, "hour"),
        s if s < 31_557_600.0 => (s / 86_400.0, "day"),
        s => (s / 31_557_600.0, "year"),
    };
    let n = n.round().max(1.0);
    format!("about {n} {unit}{}", if n == 1.0 { "" } else { "s" })
}

/// Refuse a new `password` that is easy to guess, unless `weak_ok`.
pub(crate) fn check(password: &str, weak_ok: bool) -> Result<()> {
    if weak_ok {
        return Ok(());
    }
    let bits = bits(password);
    if bits >= ENOUGH {
        return Ok(());
    }
    Err(Error::invalid_request(format!(
        "that passphrase is easy to guess: at ten billion guesses a second it lasts {}; \
         xc key passphrase suggests a strong one, and --weak-ok accepts this one",
        lasts(bits)
    )))
}

/// A new passphrase of random words.
pub(crate) fn suggest() -> Result<Zeroizing<String>> {
    let words: Vec<&str> = WORDS.lines().collect();
    debug_assert_eq!(words.len(), 2048);
    loop {
        let mut random = Zeroizing::new([0u8; SUGGESTED_WORDS * 2]);
        aws_lc_rs::rand::fill(&mut *random)
            .map_err(|_| Error::invalid_request("the system gave no random numbers"))?;
        let mut phrase = Zeroizing::new(String::with_capacity(SUGGESTED_WORDS * 9));
        for pair in random.as_chunks::<2>().0 {
            if !phrase.is_empty() {
                phrase.push('-');
            }
            // 2048 divides 65536, so every word is as likely.
            phrase.push_str(words[usize::from(u16::from_le_bytes(*pair)) % 2048]);
        }
        // Very rarely the words are so common that the check above would refuse them.
        if check(&phrase, false).is_ok() {
            return Ok(phrase);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guessable_passwords_are_refused() {
        for weak in [
            "password",
            "correct horse",
            "Tr0ub4dor&3",
            "aaaaaaaaaaaaaaaaaaaaaaaa",
            "qwertyuiop1234567890",
            "2026-12-23 backup archive",
            "kT9$aQ2x",
        ] {
            let error = check(weak, false).expect_err(weak).to_string();
            assert!(error.contains("--weak-ok"), "{error}");
            assert!(!error.contains(weak), "{error}");
            check(weak, true).unwrap();
        }
    }

    #[test]
    fn random_ones_pass() {
        for strong in [
            "mV7qLw2ZtR9xKc4B",
            "8f14e45fceea167a5a36dedd4bea2543",
            "kT9$aQ2x!pL0vN&3",
        ] {
            check(strong, false).unwrap_or_else(|error| panic!("{strong}: {error}"));
        }
        let (one, two) = (suggest().unwrap(), suggest().unwrap());
        assert_ne!(one, two);
        assert_eq!(one.split('-').count(), 8);
    }

    #[test]
    fn times_read_well() {
        assert_eq!(lasts(20.0), "less than a second");
        assert_eq!(lasts(35.0), "about 2 seconds");
        assert_eq!(lasts(50.0), "about 16 hours");
    }
}
