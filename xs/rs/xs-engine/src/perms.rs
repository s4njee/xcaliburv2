//! `--chmod` rules and `-E`: `src/permissions.cpp` and `execution_mode` in `src/fs.cpp`.
//!
//! `--chmod` never goes on the wire. The client applies it where it stands: to source modes
//! when it sends (a push, or a local copy), to incoming modes when it receives (a pull), as
//! rsync treats the result as the mode the sender supplied.

use crate::protocol::{T_DIR, T_LNK, T_NONE};

/// One clause of `--chmod`: `[DF][ugoa]*[+-=][rwxXst]*`, or `[DF]NNNN`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PermissionRule {
    /// `D` or `F`, or 0 for both.
    only: u8,
    classes: u32,
    special_classes: u32,
    operation: u8,
    bits: u32,
    special: u32,
    /// `u`, `g` or `o` after the operator: how far right that class's bits are, plus one.
    copied: u8,
    numeric: bool,
    conditional_x: bool,
}

/// Parse a comma-separated `--chmod` value onto `rules`; false (and nothing added) when
/// any clause is malformed.
pub fn parse(text: &str, rules: &mut Vec<PermissionRule>) -> bool {
    let mut parsed = Vec::new();
    for clause in text.split(',') {
        let bytes = clause.as_bytes();
        if bytes.is_empty() {
            return false;
        }
        let mut rule = PermissionRule::default();
        let mut i = 0;
        while i < bytes.len() {
            let c = bytes[i];
            if matches!(c, b'+' | b'-' | b'=' | b'0'..=b'7') {
                break;
            }
            match c {
                b'D' | b'F' => {
                    if rule.only != 0 && rule.only != c {
                        return false;
                    }
                    rule.only = c;
                }
                b'u' => {
                    rule.classes |= 0o100;
                    rule.special_classes |= 0o4000;
                }
                b'g' => {
                    rule.classes |= 0o010;
                    rule.special_classes |= 0o2000;
                }
                b'o' => rule.classes |= 0o001,
                // rsync: `a+s` sets both setuid and setgid (the C++ engine sets only setuid).
                b'a' => {
                    rule.classes |= 0o111;
                    rule.special_classes |= 0o6000;
                }
                _ => return false,
            }
            i += 1;
        }
        if i == bytes.len() {
            return false;
        }
        rule.operation = bytes[i];
        if rule.operation.is_ascii_digit() {
            if rule.classes != 0 {
                return false;
            }
            rule.numeric = true;
            for &c in &bytes[i..] {
                if !(b'0'..=b'7').contains(&c) {
                    return false;
                }
                rule.bits = rule.bits * 8 + u32::from(c - b'0');
                if rule.bits > 0o7777 {
                    return false;
                }
            }
        } else {
            for &c in &bytes[i + 1..] {
                match c {
                    b'r' => rule.bits |= 4,
                    b'w' => rule.bits |= 2,
                    b'X' => {
                        rule.conditional_x = true;
                        rule.bits |= 1;
                    }
                    b'x' => rule.bits |= 1,
                    b's' => rule.special |= if rule.special_classes != 0 { rule.special_classes } else { 0o4000 },
                    b't' => rule.special |= 0o1000,
                    // Another class's bits, which stand alone.
                    b'u' | b'g' | b'o' if bytes.len() == i + 2 => {
                        rule.copied = if c == b'u' {
                            7
                        } else if c == b'g' {
                            4
                        } else {
                            1
                        }
                    }
                    _ => return false,
                }
            }
        }
        parsed.push(rule);
    }
    rules.extend(parsed);
    true
}

/// `mode` with `rules` applied, as the sender would have supplied it; file-type bits stay.
/// Symlinks are left alone. `umask` limits clauses that name no class, as chmod(1) does.
pub fn incoming_mode(rules: &[PermissionRule], mode: u32, kind: u8, umask: u32) -> u32 {
    if rules.is_empty() || kind == T_LNK || kind == T_NONE {
        return mode;
    }
    let executable = mode & 0o111 != 0;
    let mut perms = mode & 0o7777;
    for rule in rules {
        if (rule.only == b'D' && kind != T_DIR) || (rule.only == b'F' && kind == T_DIR) {
            continue;
        }
        if rule.numeric {
            perms = rule.bits;
            continue;
        }
        let classes = if rule.classes != 0 { rule.classes } else { 0o111 };
        let from = if rule.copied != 0 { perms >> (rule.copied - 1) & 7 } else { rule.bits };
        let mut bits = classes * from;
        if rule.classes == 0 {
            bits &= !umask;
        }
        let mut added = bits;
        if rule.conditional_x && !executable && kind != T_DIR {
            added &= !0o111;
        }
        match rule.operation {
            b'+' => perms |= added | rule.special,
            b'-' => perms &= !(bits | rule.special),
            _ => {
                perms &= !((classes * 7) | if rule.special != 0 { rule.special_classes } else { 0 });
                perms |= added | rule.special;
            }
        }
    }
    (mode & !0o7777) | (perms & 0o7777)
}

/// `incoming_mode` with this process's umask: what both sides call.
pub fn apply(rules: &[PermissionRule], mode: u32, kind: u8) -> u32 {
    if rules.is_empty() {
        return mode;
    }
    incoming_mode(rules, mode, kind, crate::ffi::current_umask())
}

/// A receiving side's `--chmod` on decoded attributes: the mode, and an access ACL's
/// owning-group entry that stood for the old group bits.
pub fn apply_attrs(rules: &[PermissionRule], attrs: &mut crate::protocol::Attrs, kind: u8) {
    if rules.is_empty() {
        return;
    }
    let before = attrs.mode;
    attrs.mode = apply(rules, before, kind);
    crate::acls::incoming_mode(&mut attrs.acls, before, attrs.mode);
}

/// `-E` without `-p`: an existing file keeps its mode, but follows the source's
/// executability: x off everywhere, or x on wherever r is.
pub fn execution_mode(source: u32, destination: u32) -> u32 {
    if source & 0o111 == 0 {
        destination & !0o111
    } else if destination & 0o111 == 0 {
        destination | ((destination & 0o444) >> 2)
    } else {
        destination
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::T_REG;

    fn apply(text: &str, mode: u32, kind: u8) -> u32 {
        let mut rules = Vec::new();
        assert!(parse(text, &mut rules), "{text}");
        incoming_mode(&rules, mode, kind, 0o022)
    }

    #[test]
    fn rules_read_as_chmod_reads_them() {
        assert_eq!(apply("D2775,F664", 0o600, T_REG), 0o664);
        assert_eq!(apply("D2775,F664", 0o700, T_DIR), 0o2775);
        assert_eq!(apply("ugo=rwX", 0o600, T_REG), 0o666);
        assert_eq!(apply("ugo=rwX", 0o700, T_REG), 0o777);
        // X looks at the mode the rules started from, as rsync's does.
        assert_eq!(apply("a-x,a+X", 0o755, T_REG), 0o755);
        assert_eq!(apply("a-x,a+X", 0o644, T_REG), 0o644);
        assert_eq!(apply("a+s,o+t", 0o755, T_REG), 0o7755);
        assert_eq!(apply("Fu-s,Fg-s,Dg+s", 0o6750, T_REG), 0o750);
        assert_eq!(apply("+r,-w,=rX", 0o700, T_REG), 0o555);
        assert_eq!(apply("+s", 0o755, T_REG), 0o4755);
        assert_eq!(apply("o+s", 0o755, T_REG), 0o4755);
        assert_eq!(apply("a+s", 0o755, T_REG), 0o6755);
        assert_eq!(apply("F0", 0o644, T_REG), 0);
        assert_eq!(apply("uD+r,gF=rx", 0o600, T_REG), 0o650);
        // The type bits stay, and links are never changed.
        assert_eq!(apply("F600", 0o100644, T_REG), 0o100600);
        assert_eq!(apply("a+w", 0o777, T_LNK), 0o777);
        let mut rules = Vec::new();
        for bad in ["", "u", "z+r", "DF+r", "u644", "+q", "F77777", "a+r,"] {
            assert!(!parse(bad, &mut rules), "{bad:?}");
        }
        assert!(rules.is_empty());
    }

    #[test]
    fn executability_follows_the_source() {
        assert_eq!(execution_mode(0o644, 0o755), 0o644);
        assert_eq!(execution_mode(0o755, 0o640), 0o750);
        assert_eq!(execution_mode(0o700, 0o604), 0o705);
        assert_eq!(execution_mode(0o700, 0o711), 0o711);
    }
}
