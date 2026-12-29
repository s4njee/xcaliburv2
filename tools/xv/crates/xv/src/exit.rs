//! xv's exit codes (XV-205). Scripts may rely on these numbers; never renumber one.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Code {
    /// Bad arguments, a bad config file, or any failure without a more specific code.
    Usage = 1,
    /// The host could not be reached.
    Unreachable = 2,
    /// Pairing was refused, timed out, or the PIN was wrong.
    PairingRefused = 3,
    /// A saved host presented a different identity.
    IdentityChanged = 4,
    /// The server or the OS denied something this session needed.
    PermissionDenied = 5,
    /// The two ends share no usable codec.
    NoCodec = 6,
    /// The connection was lost and reconnecting gave up.
    ConnectionLost = 7,
    /// The server could not capture or encode.
    ServerCapture = 10,
    /// The host already has a viewer.
    Busy = 11,
}

impl Code {
    pub fn number(self) -> u8 {
        self as u8
    }
}

/// An error that carries the exit code it should end the process with.
#[derive(Debug)]
pub struct Failure {
    pub code: Code,
    pub message: String,
    pub identity: Option<Identity>,
}

#[derive(Debug)]
pub struct Identity {
    pub expected: Option<String>,
    pub presented: String,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Failure {}

pub fn fail(code: Code, message: impl Into<String>) -> anyhow::Error {
    Failure {
        code,
        message: message.into(),
        identity: None,
    }
    .into()
}

pub fn identity_changed(
    message: String,
    expected: Option<String>,
    presented: String,
) -> anyhow::Error {
    Failure {
        code: Code::IdentityChanged,
        message,
        identity: Some(Identity {
            expected,
            presented,
        }),
    }
    .into()
}

/// A command that a later story implements.
pub fn not_yet(what: &str, story: &str) -> anyhow::Error {
    fail(
        Code::Usage,
        format!("{what} is not implemented yet ({story} in plan.md)"),
    )
}

/// The exit code for an error: the first `Failure` in its chain, otherwise `Usage`.
pub fn code_of(err: &anyhow::Error) -> u8 {
    err.chain()
        .find_map(|e| e.downcast_ref::<Failure>())
        .map_or(Code::Usage, |f| f.code)
        .number()
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Context;

    #[test]
    fn codes_are_stable() {
        let expected = [
            (Code::Usage, 1),
            (Code::Unreachable, 2),
            (Code::PairingRefused, 3),
            (Code::IdentityChanged, 4),
            (Code::PermissionDenied, 5),
            (Code::NoCodec, 6),
            (Code::ConnectionLost, 7),
            (Code::ServerCapture, 10),
            (Code::Busy, 11),
        ];
        for (code, n) in expected {
            assert_eq!(code.number(), n, "{code:?}");
        }
    }

    #[test]
    fn code_survives_context() {
        let err = Err::<(), _>(fail(Code::IdentityChanged, "fingerprint changed"))
            .context("connecting to desk")
            .unwrap_err();
        assert_eq!(code_of(&err), 4);
        assert_eq!(
            format!("{err:#}"),
            "connecting to desk: fingerprint changed"
        );
    }

    #[test]
    fn plain_errors_are_usage() {
        assert_eq!(code_of(&anyhow::anyhow!("boom")), 1);
    }
}
