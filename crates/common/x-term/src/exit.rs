//! The suite's exit codes (plan.md §5.3).
//!
//! Tools with a compatible front (xs as rsync, xct as tar) keep their classic tool's codes in
//! that mode and document the mapping.

/// Success.
pub const OK: i32 = 0;
/// The job completed with some items failed; the error events say which.
pub const PARTIAL: i32 = 1;
/// The command line was wrong.
pub const USAGE: i32 = 2;
/// Refused for safety: it would overwrite, write outside the destination, or touch a system disk.
pub const REFUSED: i32 = 3;
/// Interrupted by a signal; temporary files were removed.
pub const INTERRUPTED: i32 = 20;

// sysexits.h, where they apply.
/// The input data was incorrect.
pub const DATA_ERR: i32 = 65;
/// An input file did not exist or was not readable.
pub const NO_INPUT: i32 = 66;
/// A service is unavailable (a host, a daemon).
pub const UNAVAILABLE: i32 = 69;
/// An internal error.
pub const SOFTWARE: i32 = 70;
/// An output file could not be created.
pub const CANT_CREATE: i32 = 73;
/// An input or output error.
pub const IO_ERR: i32 = 74;
/// A temporary failure: trying again may work.
pub const TEMP_FAIL: i32 = 75;
/// A remote system returned something impossible.
pub const PROTOCOL: i32 = 76;
/// Permission denied.
pub const NO_PERM: i32 = 77;
/// Something was wrong in a configuration file.
pub const CONFIG: i32 = 78;

/// What a code means, for `--help` and logs.
pub fn meaning(code: i32) -> &'static str {
    match code {
        OK => "success",
        PARTIAL => "completed with some items failed",
        USAGE => "usage error",
        REFUSED => "refused for safety",
        INTERRUPTED => "interrupted",
        64 => "usage error",
        DATA_ERR => "bad input data",
        NO_INPUT => "input not found",
        67 => "unknown user",
        68 => "unknown host",
        UNAVAILABLE => "service unavailable",
        SOFTWARE => "internal error",
        71 => "system error",
        72 => "system file missing",
        CANT_CREATE => "cannot create output",
        IO_ERR => "input/output error",
        TEMP_FAIL => "temporary failure",
        PROTOCOL => "protocol error",
        NO_PERM => "permission denied",
        CONFIG => "configuration error",
        _ => "failed",
    }
}

/// The code for an I/O error of `kind`.
pub fn for_io(kind: std::io::ErrorKind) -> i32 {
    use std::io::ErrorKind::*;
    match kind {
        NotFound => NO_INPUT,
        PermissionDenied | ReadOnlyFilesystem => NO_PERM,
        AlreadyExists => REFUSED,
        Interrupted => INTERRUPTED,
        InvalidData | UnexpectedEof => DATA_ERR,
        ConnectionRefused | ConnectionReset | ConnectionAborted | NotConnected
        | HostUnreachable | NetworkUnreachable => UNAVAILABLE,
        TimedOut | WouldBlock | ResourceBusy => TEMP_FAIL,
        _ => IO_ERR,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_have_meanings() {
        assert_eq!(meaning(REFUSED), "refused for safety");
        assert_eq!(meaning(IO_ERR), "input/output error");
        assert_eq!(for_io(std::io::ErrorKind::NotFound), NO_INPUT);
        assert_eq!(for_io(std::io::ErrorKind::AlreadyExists), REFUSED);
        assert_eq!(for_io(std::io::ErrorKind::Other), IO_ERR);
    }
}
