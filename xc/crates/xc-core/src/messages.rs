//! Every message that an application may want to translate, with a stable ID.
//!
//! The engine writes English. [`Catalogued::catalogued`] gives the message of an error, a warning, a
//! question or a phase: its ID for a table of translations, and English text to fall back on.
//! [`catalogue`] lists them all, for a test that such a table is complete.
//!
//! A `{name}` in a text stands for a parameter. Its value is the field of that name in the JSON form
//! of the error, warning or question. A field can be missing or null when the engine does not know it.
//!
//! ```
//! use xc_core::ErrorKind;
//! use xc_core::messages::{self, Catalogued};
//!
//! let kind = ErrorKind::LimitExceeded { limit: "member size".into() };
//! let message = kind.catalogued();
//! assert_eq!(message.id, "error.limit_exceeded");
//! assert_eq!(message.parameters, ["limit"]);
//! assert!(messages::catalogue().any(|known| known == message));
//! ```

use crate::capabilities::Attribute;
use crate::diagnostics::Warning;
use crate::error::ErrorKind;
use crate::job::{Limitation, Loss};
use crate::progress::Phase;
use crate::questions::{Action, Conflict, QuestionKind};

/// A message that the engine can give.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Message {
    /// Its stable ID, such as `error.corrupt`. An ID never gets another meaning.
    pub id: &'static str,
    /// The names of its parameters, which are fields in the JSON form.
    pub parameters: &'static [&'static str],
    /// English text, with `{name}` where a parameter goes.
    pub english: &'static str,
}

/// Something with a message in the catalogue.
pub trait Catalogued {
    /// Its message.
    fn catalogued(&self) -> &'static Message;
}

/// Every message.
pub fn catalogue() -> impl Iterator<Item = &'static Message> {
    ENUMS
        .iter()
        .copied()
        .flatten()
        .chain(SUGGESTIONS)
        .chain(LIMITS)
}

/// The message for the name of a limit, as [`ErrorKind::LimitExceeded`] has it.
///
/// # Example
///
/// ```
/// use xc_core::messages;
///
/// assert_eq!(messages::limit("member count").unwrap().english, "member count");
/// assert!(messages::limit("no such limit").is_none());
/// ```
pub fn limit(name: &str) -> Option<&'static Message> {
    LIMITS.iter().find(|message| message.english == name)
}

/// What to do about an error: the message behind [`ErrorKind::suggestion`].
///
/// # Example
///
/// ```
/// use xc_core::{ErrorKind, messages};
///
/// let hint = messages::suggestion(&ErrorKind::PasswordRequired).unwrap();
/// println!("{}: {}", hint.id, hint.english);
/// ```
pub fn suggestion(kind: &ErrorKind) -> Option<&'static Message> {
    let code = match kind {
        // They say the same.
        ErrorKind::Truncated => "corrupt",
        ErrorKind::HelperMissing { helper: "rar" } => "helper_missing.rar",
        kind => kind.code(),
    };
    SUGGESTIONS
        .iter()
        .find(|message| message.id.strip_prefix("suggestion.") == Some(code))
}

/// A message for each variant. Without a `..` or a `_`, a new variant or field does not build until
/// it is here.
macro_rules! messages {
    ($($kind:ident $all:ident {
        $($variant:ident $({ $($field:ident),* })? $((Conflict { $($inner:ident),* }))?
            => $id:literal $english:literal $(with $extra:ident)?,)*
    })*) => {
        $(
            impl Catalogued for $kind {
                fn catalogued(&self) -> &'static Message {
                    match self {
                        $(Self::$variant $({ $($field: _),* })? $((Conflict { $($inner: _),* }))? => &Message {
                            id: $id,
                            parameters: &[$($(stringify!($field)),*)? $($(stringify!($inner)),*)? $(stringify!($extra))?],
                            english: $english,
                        },)*
                    }
                }
            }
            const $all: &[Message] = &[$(Message {
                id: $id,
                parameters: &[$($(stringify!($field)),*)? $($(stringify!($inner)),*)? $(stringify!($extra))?],
                english: $english,
            }),*];
        )*
        const ENUMS: &[&[Message]] = &[$($all),*];
    };
}

messages! {
    ErrorKind ERRORS {
        NotAnArchive => "error.not_an_archive" "This is not an archive, or not one that can be read.",
        UnsupportedFormat => "error.unsupported_format" "This format can't be used here.",
        UnsupportedMethod { method } => "error.unsupported_method" "The archive uses {method}, which is not supported.",
        PasswordRequired => "error.password_required" "The archive needs a password.",
        WrongPassword => "error.wrong_password" "The password is wrong.",
        UnknownSigner { fingerprint } => "error.unknown_signer" "The signature is by an unknown key: {fingerprint}.",
        SignerOutOfScope { fingerprint } => "error.signer_out_of_scope" "The key {fingerprint} is not trusted for this archive.",
        Corrupt { entry, offset } => "error.corrupt" "The archive is damaged.",
        Truncated => "error.truncated" "The archive ends too early.",
        LimitExceeded { limit } => "error.limit_exceeded" "The archive goes past a limit: {limit}.",
        UnsafePath { entry } => "error.unsafe_path" "{entry} would be written outside the destination.",
        Conflict => "error.conflict" "The destination already exists.",
        SourceChanged => "error.source_changed" "A file changed while it was read.",
        InvalidRequest => "error.invalid_request" "These options can't be used here.",
        Io { path, op, os_error } => "error.io" "A file could not be read or written.",
        NoSpace => "error.no_space" "The disk is full.",
        PermissionDenied => "error.permission_denied" "The system refused access.",
        HelperMissing { helper } => "error.helper_missing" "{helper} is not installed.",
        HelperFailed { helper } => "error.helper_failed" "{helper} failed.",
        WorkerCrashed { exit_code, signal } => "error.worker_crashed" "Reading the archive stopped unexpectedly.",
        TimedOut => "error.timed_out" "Reading the archive took too long without progress.",
        Cancelled => "error.cancelled" "Cancelled.",
        Other => "error.other" "An unexpected error occurred.",
    }
    Warning WARNINGS {
        ArchiveContainsItself { path } => "warning.archive_contains_itself" "{path} is the archive being written, so it was left out.",
        OtherFilesystem { path } => "warning.other_filesystem" "{path} is on another file system, so what is in it was left out.",
        SelinuxRead { path, call, reason } => "warning.selinux_read" "The SELinux context of {path} could not be read: {reason}.",
        AttributeNotStored { path, name, reason } => "warning.attribute_not_stored" "{name} of {path} could not be stored: {reason}.",
        SelinuxWrite { path, call, reason } => "warning.selinux_write" "The SELinux context of {path} could not be restored: {reason}.",
    }
    QuestionKind QUESTIONS {
        Conflict(Conflict { path, existing, incoming, keep_both_name }) => "question.conflict" "{path} already exists. Replace it?",
        Password { archive, member, attempt, headers_encrypted } => "question.password" "{archive} needs a password.",
        Confirmation { action, path, message } => "question.confirmation" "{message}",
    }
    Action ACTIONS {
        ReplaceArchive => "action.replace_archive" "Replace the existing archive {path}?" with path,
        KeepSpecialPermissions => "action.keep_special_permissions" "Keep the setuid or setgid bit of {path}? Whoever runs it then does so with your rights." with path,
        FollowSymlink => "action.follow_symlink" "Follow the symbolic link {path} out of the selection?" with path,
        ExceedLimit => "action.exceed_limit" "Extracting {path} goes past a limit. Continue without that limit?" with path,
    }
    Phase PHASES {
        Scanning => "phase.scanning" "Scanning",
        Compressing => "phase.compressing" "Compressing",
        FinishingCompression => "phase.finishing_compression" "Finishing compression",
        FinalizingArchive => "phase.finalizing_archive" "Finalizing archive",
        StagingForRar => "phase.staging_for_rar" "Staging inputs for rar",
        CompressingWithRar => "phase.compressing_with_rar" "Compressing with rar",
        VerifyingRar => "phase.verifying_rar" "Verifying RAR archive",
        Verifying => "phase.verifying" "Checking the new archive",
        Reading => "phase.reading" "Reading",
        Extracting => "phase.extracting" "Extracting",
        FinishingExtraction => "phase.finishing_extraction" "Finishing extraction",
        Decompressing => "phase.decompressing" "Decompressing",
    }
    Limitation LIMITATIONS {
        NotStored { attribute, format } => "limitation.not_stored" "{format} does not store this: {attribute}.",
        NotRestored { attribute, entries } => "limitation.not_restored" "Left out for safety, in {entries} entries: {attribute}.",
        NotCopied { loss, entries } => "limitation.not_copied" "Not in the new archive, for {entries} members: {loss}.",
        NotChecked => "limitation.not_checked" "Damage inside some files can have gone unseen.",
    }
    Attribute ATTRIBUTES {
        Mode => "attribute.mode" "mode",
        ModifiedTime => "attribute.modified_time" "modified time",
        Owner => "attribute.owner" "owner",
        Symlinks => "attribute.symlinks" "symlinks",
        Hardlinks => "attribute.hardlinks" "hardlinks",
        SpecialPermissions => "attribute.special_permissions" "special permissions",
        ExtendedAttributes => "attribute.extended_attributes" "extended attributes",
    }
    Loss LOSSES {
        Owner => "loss.owner" "numeric Unix ownership was not stored in the output",
        OwnerNames => "loss.owner_names" "user and group names were not copied",
        Symlinks => "loss.symlinks" "symbolic link targets were stored as text files",
        Hardlinks => "loss.hardlinks" "hard-linked members were written as independent files",
        ExtendedAttributes => "loss.extended_attributes" "extended attributes and ACLs were not copied",
        ExactTimes => "loss.exact_times" "times were shortened to whole seconds",
        Comments => "loss.comments" "archive and member comments were not copied",
        SpecialFiles => "loss.special_files" "special filesystem entries were skipped",
    }
}

const fn plain(id: &'static str, english: &'static str) -> Message {
    Message {
        id,
        parameters: &[],
        english,
    }
}

const SUGGESTIONS: &[Message] = &[
    plain(
        "suggestion.password_required",
        "Enter the archive's password.",
    ),
    plain(
        "suggestion.wrong_password",
        "Check the password or key and try again.",
    ),
    plain(
        "suggestion.unknown_signer",
        "Confirm the public key through a trusted channel before using xc key trust.",
    ),
    plain(
        "suggestion.signer_out_of_scope",
        "Check the archive's name and the trust rule for this signer.",
    ),
    plain(
        "suggestion.corrupt",
        "The archive is damaged. Get a fresh copy, or extract what can be read.",
    ),
    plain(
        "suggestion.conflict",
        "Choose another destination, or allow replacing it.",
    ),
    plain(
        "suggestion.source_changed",
        "Wait until the files stop changing, then try again.",
    ),
    plain(
        "suggestion.no_space",
        "Free some space on the destination, then try again.",
    ),
    plain(
        "suggestion.permission_denied",
        "Check the permissions of the files involved.",
    ),
    plain(
        "suggestion.worker_crashed",
        "The archive may be damaged or hostile. Your files are safe; try another copy.",
    ),
    plain(
        "suggestion.timed_out",
        "The archive may be damaged. Try again, or try another copy.",
    ),
    plain(
        "suggestion.helper_missing.rar",
        "Install RARLAB rar and put it on PATH to create RAR archives.",
    ),
];

/// The names of limits, which `LimitExceeded` carries as they are.
const LIMITS: &[Message] = &[
    plain("limit.input_size", "input size"),
    plain("limit.passphrase_work_factor", "passphrase work factor"),
    plain("limit.gnu_dumpdir_size", "GNU dumpdir size"),
    plain("limit.compression_memory", "compression memory"),
    plain("limit.extraction_entries", "extraction entries"),
    plain("limit.extraction_bytes", "extraction bytes"),
    plain("limit.tar_metadata", "tar metadata"),
    plain("limit.index_names", "index names"),
    plain("limit.index_entries", "index entries"),
    plain("limit.expansion_ratio", "expansion ratio"),
    plain("limit.member_count", "member count"),
    plain("limit.path_depth", "path depth"),
    plain("limit.extracted_size", "extracted size"),
    plain("limit.member_size", "member size"),
    plain("limit.free_space", "free space"),
    plain("limit.decoder_memory", "decoder memory"),
    plain(
        "limit.appledouble_metadata_bytes",
        "AppleDouble metadata bytes",
    ),
    plain("limit.temporary_space", "temporary space"),
    plain("limit.nesting_depth", "nesting depth"),
    plain("limit.7z_header_bytes", "7z header bytes"),
    plain(
        "limit.7z_password_rounds_exponent",
        "7z password rounds exponent",
    ),
];

/// The catalogue as the Markdown table in `docs/messages.md`.
#[doc(hidden)]
pub fn markdown_table() -> String {
    let mut table = String::from("| ID | Parameters | English |\n|---|---|---|\n");
    for message in catalogue() {
        let parameters: Vec<_> = message
            .parameters
            .iter()
            .map(|name| format!("`{name}`"))
            .collect();
        table += &format!(
            "| `{}` | {} | {} |\n",
            message.id,
            parameters.join(", "),
            message.english
        );
    }
    table
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::path::Path;

    #[test]
    fn ids_are_unique_and_texts_use_only_their_parameters() {
        let mut seen = HashSet::new();
        for message in catalogue() {
            assert!(seen.insert(message.id), "{} is there twice", message.id);
            assert!(!message.english.is_empty() && !message.english.contains('|'));
            for part in message.english.split('{').skip(1) {
                let name = part.split('}').next().unwrap();
                assert!(message.parameters.contains(&name), "{}: {name}", message.id);
            }
        }
        for message in ERRORS {
            assert!(message.id.starts_with("error."));
        }
        // What is found by its code.
        assert_eq!(
            ErrorKind::Truncated.suggestion(),
            SUGGESTIONS.get(4).map(|it| it.english)
        );
        let suggested = SUGGESTIONS.iter().map(|message| message.id);
        for id in suggested.filter_map(|id| id.strip_prefix("suggestion.")) {
            let code = id.split('.').next().unwrap();
            assert!(seen.contains(format!("error.{code}").as_str()), "{id}");
        }
    }

    /// The IDs and parameters are the names that the JSON form uses.
    #[test]
    fn ids_and_parameters_match_the_json_form() {
        fn check(value: &(impl Catalogued + serde::Serialize), tag: &str) {
            let message = value.catalogued();
            let json = serde_json::to_value(value).unwrap();
            let name = json.as_str().or_else(|| json[tag].as_str()).unwrap();
            assert_eq!(message.id.split_once('.').unwrap().1, name);
            // An action's are in its question.
            for parameter in message.parameters.iter().filter(|_| !json.is_string()) {
                assert!(json.get(parameter).is_some(), "{}: {parameter}", message.id);
            }
        }
        check(&ErrorKind::NotAnArchive, "code");
        check(
            &ErrorKind::Io {
                path: None,
                op: None,
                os_error: None,
            },
            "code",
        );
        check(
            &ErrorKind::Corrupt {
                entry: None,
                offset: None,
            },
            "code",
        );
        check(&Warning::OtherFilesystem { path: "a".into() }, "warning");
        check(&Phase::FinishingExtraction, "");
        check(&Action::KeepSpecialPermissions, "");
        check(&Attribute::ModifiedTime, "");
        check(&Loss::OwnerNames, "");
        check(
            &Limitation::NotCopied {
                loss: Loss::Owner,
                entries: 1,
            },
            "limitation",
        );
        check(
            &QuestionKind::Confirmation {
                action: Action::ExceedLimit,
                path: "a".into(),
                message: "b".into(),
            },
            "question",
        );
    }

    /// Limits are named by text, so the compiler can't tell that one is missing here.
    #[test]
    fn every_limit_in_the_source_is_in_the_catalogue() {
        fn scan(folder: &Path, found: &mut usize) {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    scan(&path, found);
                    continue;
                }
                // Not what the tests here make up.
                let source = std::fs::read_to_string(&path).unwrap();
                let source = source.split("#[cfg(test)]").next().unwrap();
                for part in source.split("limit: \"").skip(1) {
                    let name = part.split('"').next().unwrap();
                    assert!(limit(name).is_some(), "{}: {name}", path.display());
                    *found += 1;
                }
            }
        }
        let mut found = 0;
        scan(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut found,
        );
        assert!(found > 5);
        assert_eq!(
            limit(crate::job::limit_name::DEPTH).unwrap().id,
            "limit.path_depth"
        );
    }

    #[test]
    fn the_documented_catalogue_is_current() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/messages.md");
        let docs = std::fs::read_to_string(&path)
            .unwrap()
            .replace("\r\n", "\n");
        let start = docs.find("| ID |").unwrap();
        let current = format!("{}{}", &docs[..start], markdown_table());
        if std::env::var_os("XC_BLESS").is_some() {
            std::fs::write(&path, current).unwrap();
        } else {
            assert_eq!(
                docs, current,
                "docs/messages.md is stale; rerun with XC_BLESS=1"
            );
        }
    }
}
