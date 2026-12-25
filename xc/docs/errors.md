# Errors

Every public engine function returns `xc_core::Result`, whose error is an
`xc_core::Error`. A frontend picks its dialog from the error's kind and shows
the English message, or translates it by its [message ID](messages.md). This page is the contract
for consumers.

## What an error carries

| Accessor | What it gives |
|---|---|
| `kind()` | An `ErrorKind`: what went wrong, in terms a caller can act on. |
| `code()` | The kind's stable identifier, such as `"corrupt"`, for translation and logs. |
| `suggestion()` | What the user can do about it, in English, when there is something. |
| `archive()`, `member()` | The archive and member the error concerns, when known. |
| `Display`, `message()` | `{error}` is the outermost message. `{error:#}` and `message()` are the whole chain, joined by `": "`. |
| `layers()` | The message and its causes with redundant context removed, for display. |
| `is::<E>()`, `downcast_ref::<E>()`, `causes()` | Causes in the chain, including the payload of an `io::Error` and a frontend's own errors that came back through the engine. |

On a terminal, `xc` shows `error: CODE`, followed by the message and its causes,
and an optional `hint:`. With stderr redirected, it writes one `xc: MESSAGE`
line and, when available, a second `xc: hint: …` line. CLI hints can name the
flags or commands that apply to the current operation.

## Kinds

| Kind | Code | Means | A GUI might |
|---|---|---|---|
| `NotAnArchive` | `not_an_archive` | The input is not an archive or compressed stream xc recognizes, such as an empty or plain text file. | Say the file is not an archive. |
| `UnsupportedFormat` | `unsupported_format` | The format is recognized, but this build or operation cannot handle it: a compiled-out codec, a name tar cannot store, a socket as input. | Name what is missing. |
| `UnsupportedMethod { method }` | `unsupported_method` | A member uses a method xc does not support, such as encryption. | Name the method. |
| `PasswordRequired` | `password_required` | Reserved for encrypted archives (API-6). | Ask for the password. |
| `WrongPassword` | `wrong_password` | Reserved for encrypted archives (API-6). | Ask again. |
| `UnknownSigner { fingerprint }` | `unknown_signer` | The signature has no matching trusted key. | Show the fingerprint and offer to check the public key. |
| `SignerOutOfScope { fingerprint }` | `signer_out_of_scope` | A registered signing key's rule does not cover the archive name. | Show the fingerprint and the rule failure. |
| `Corrupt { entry, offset }` | `corrupt` | The archive's structure or data is damaged: a bad checksum, an undecodable stream, an inconsistent header. | Offer to extract what can be read. |
| `Truncated` | `truncated` | The archive or stream ends early. | As for `Corrupt`. |
| `LimitExceeded { limit }` | `limit_exceeded` | A safety limit was reached; `limit` names it. | Name the limit. |
| `UnsafePath { entry }` | `unsafe_path` | A member's path or link would leave the destination. | Warn about the archive. |
| `Conflict` | `conflict` | The destination already exists and the request does not replace it, or it changed underneath the job. | Offer to replace or rename. |
| `SourceChanged` | `source_changed` | An input changed while it was being read. | Offer to retry. |
| `InvalidRequest` | `invalid_request` | The request's options are invalid or contradict each other. | Fix the form; this is the frontend's bug or the user's input. |
| `Io { path, op, os_error }` | `io` | Reading or writing a file failed for another reason. | Show the message. |
| `NoSpace` | `no_space` | The destination is full. | Say so. |
| `PermissionDenied` | `permission_denied` | The operating system refused access. | Say so. |
| `HelperMissing { helper }` | `helper_missing` | An external program or component the operation needs, such as RARLAB `rar` or a UTF-8 locale, is missing. | Explain how to install it. |
| `HelperFailed { helper }` | `helper_failed` | An external program ran and failed. | Show the message. |
| `WorkerCrashed { exit_code, signal }` | `worker_crashed` | The [worker process](worker.md) stopped without a result: a crash, a kill, or a resource limit. | Say the archive may be damaged or hostile; the app itself is unaffected. |
| `TimedOut` | `timed_out` | The worker sent nothing for longer than the caller allowed, and was stopped. | Offer to try again. |
| `Cancelled` | `cancelled` | The job was cancelled. Not a failure. | Show nothing. |
| `Other` | `other` | Not classified yet. Seeing it is a bug: please report it. | Show the message. |

`ErrorKind` is `#[non_exhaustive]`: match it with a fallback arm.

## Exit status

Every `xc` command uses these. They come from the error's kind, so a script can tell
"not found" from "damaged" without reading the message. `xct` keeps GNU tar's own statuses.

| Status | Meaning |
| ---: | --- |
| 0 | Success |
| 1 | General failure, such as a read or permission error |
| 2 | Usage error, or an invalid configuration |
| 3 | A file or archive member was not found |
| 4 | Not an archive, or an unsupported format or method |
| 5 | Damaged or truncated data, or failed verification |
| 6 | Conflict with an existing file, or a refused entry or limit |
| 7 | Stopped by a warning under `--strict` |
| 8 | The signer is unknown |
| 9 | The signer is outside its configured archive-name scope |
| 10 | The signature given with `--sig` is missing or not good |
| 130 | Interrupted |

`xc grep` and `xc find` also return 1, without a message, when nothing matched, and `xc diff` when the
two are not the same.

With `--progress=json`, the `unknown_signer` and `signer_out_of_scope`
error events also carry a `fingerprint` field.

## How the kind is chosen

The engine builds errors with context as it unwinds, and the most specific
cause decides the kind:

1. A cancellation anywhere in the chain makes the error `Cancelled`.
2. Otherwise the outermost kind the engine assigned explicitly wins. For
   example, a damaged tar header is `Corrupt`, and stays so after
   "archive member a/b" is added above it.
3. Otherwise the first operating-system error below decides: a full disk is
   `NoSpace`, refused access is `PermissionDenied`, an existing file is
   `Conflict`, an early end is `Truncated`, bad data is `Corrupt`, and any
   other is `Io`.

Decoders separate their errors from the input's. An error reading the
compressed bytes comes back unchanged, so a disk error under a `.tar.gz` is
still `Io`. An error the gzip, bzip2, xz or Zstandard decoder raises about
the data is `Corrupt`, or `Truncated` when the stream ends early. For ZIP,
7z and RAR, libarchive's failed reads of the file are I/O errors and its
other errors are about the archive's contents.

Input that does not start like a tar archive and carries no `ustar` magic is
`NotAnArchive`. A recognized compression stream that decodes to something other
than tar is also `NotAnArchive` for archive readers. Decoder failures and
damage to a recognizable tar still report `Corrupt` or `Truncated`.

## Pinned by tests

- `crates/xc-cli/src/lib.rs` (`error_kinds`) runs each failure the `xc`
  commands can report and checks its kind and message.
- `crates/xc-cli/tests/diagnostics.rs` snapshots stderr for the usability
  backlog's evidence table and checks that suggested recovery commands work.
- `crates/xc-core/tests/malformed_input.rs` truncates and corrupts tar, gzip,
  bzip2, xz, Zstandard, ZIP and 7z archives at several points, and raw
  streams of each codec. Every case is `Corrupt` or `Truncated`, or reads
  successfully where the damage hit unchecked payload bytes; never `Io`,
  `Other` or a panic. Empty, text and random input are `NotAnArchive`.

## Reports

An `ErrorReport` is an error as plain data, for a job's result or a message
from another process: `kind`, `message` (the whole chain), `suggestion`,
`archive` and `member`. `ErrorReport::from(&error)` makes one and
`to_error()` turns it back into an `Error` with the same kind, message and
paths; the underlying error values (`is`, `downcast_ref`) are not kept.

In JSON the kind is tagged by its code, with its parameters beside it:

```json
{"kind": {"code": "corrupt", "entry": "a.txt", "offset": null},
 "message": "header checksum mismatch", "suggestion": "The archive is damaged. …",
 "archive": "a.tar", "member": "a.txt"}
```

## For frontends that use `anyhow`

`xc_core::Error` implements `std::error::Error`, so `?` turns it into an
`anyhow::Error`. To downcast a frontend's own error type after it passed
through the engine, use `xc_core::error::causes`, or `Error::into_anyhow`
and `xc_core::error::unwrapped`, which return the original `anyhow` chain.
`xc_core::error::Context` adds context to an engine result without losing its
kind.

## Damaged archives

`xc test` names what is damaged, and `xc extract --salvage` recovers the rest. How much that is
depends on the format:

| Format | What a damaged part costs | Is damage inside a file seen? |
|---|---|---|
| `.tar.zst` over 16 MiB | The files in that frame: 16 MiB of the tar, or up to 64 MiB at higher levels. | Yes |
| ZIP | The file it is in. If the directory at the end is gone, permissions and links too. | Yes |
| 7z, RAR | The files in that block. When solid, everything after it. | Yes |
| age | Everything after it. | Yes |
| Plain tar | The file, if it hits a header. | No |
| `.tar.gz`, `.tar.xz`, `.tar.bz2`, `.tar.bz3`, `.tar.lz4`, small or other `.tar.zst` | Everything after it. | Only that there is some |

Where damage can go unseen, xc says that the contents need a check. A [manifest](manifest.md) beside
the archive removes that doubt for every format: a file that does not match it is not written, and
files that are gone are named.

An existing file is not replaced without `--overwrite`; the rest is recovered, and the exit status is
6 if nothing was damaged.

A tar has no checksum for long names, and a ZIP none for any name, so a name can come back changed.
xc compares the two copies of each name in a ZIP and reports a difference.
