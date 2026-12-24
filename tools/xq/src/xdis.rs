//! xdis runs as jobs (plan.md QH-1): a run has all of xdis's workers, can be stopped and gone on
//! with, and wants time to stop.

use std::time::Duration;

/// The group such jobs are in when they name none. It has one slot, as every new group.
pub const GROUP: &str = "xdis";

/// How long a run may take to finish what its workers have in hand: xdis's own `--drain-timeout`,
/// and some more.
pub const DRAIN: Duration = Duration::from_secs(150);

/// Whether a command is a run of xdis, xdis2 or xd.
pub fn is_run(argv: &[Vec<u8>], shell: bool) -> bool {
    if shell {
        return false;
    }
    let word = |i: usize| {
        let word = argv.get(i).map_or(&[][..], |w| w);
        std::str::from_utf8(word).unwrap_or_default()
    };
    match word(0).rsplit('/').next().unwrap_or_default() {
        "xdis" => matches!(word(1), "run" | "av1" | "ladder"),
        "xdis2" => (word(1), word(2)) == ("job", "run"),
        "xd" => argv.len() > 1,
        _ => false,
    }
}

/// Whether this exit code says that a run was interrupted: the suite's, or 130, as older versions
/// had it.
pub fn interrupted(code: Option<i32>) -> bool {
    matches!(code, Some(x_term::exit::INTERRUPTED | 130))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_are_told_from_other_commands() {
        let is = |line: &str| {
            let argv: Vec<Vec<u8>> = line.split(' ').map(|w| w.into()).collect();
            is_run(&argv, false)
        };
        assert!(is("xdis run comics-avif lib --in-place") && is("/opt/bin/xdis av1 a.mkv"));
        assert!(is("xd -e png -x oxipng") && is("xdis2 job run a.toml"));
        assert!(!is("xdis status") && !is("xdis2 job list") && !is("xd") && !is("make xdis run"));
        assert!(!is_run(&[b"xdis run a".to_vec()], true));
    }
}
