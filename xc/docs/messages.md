# Messages for translation

Every error, warning, question and phase has a stable message ID. An application that is not in
English looks the ID up in its own table, and can fall back on the English text here. The IDs and
parameters are in `xc_core::messages`:

```rust
use xc_core::messages::Catalogued;

let message = report.kind.catalogued();
let text = translations.get(message.id).unwrap_or(message.english);
```

- A `{name}` stands for a parameter. Its value is the field of that name in the JSON form of the
  error, warning or question. It can be missing or null when the engine doesn't know it.
- `ErrorReport::message` and the message of a confirmation have more detail, always in English. Show
  them as the technical details below the translated text.
- `suggestion.` messages say what to do about the error with that code. `messages::suggestion` finds
  one for an error.
- `LimitExceeded` names its limit in English. `messages::limit` finds the message for the name.
- An ID never gets another meaning. New ones can come in any minor release, and
  `messages::catalogue()` lists them all, for a test that a table is complete.

A new kind of error, warning, question or phase doesn't build until it is in the catalogue. Tests
compare this table with it: `XC_BLESS=1 cargo test -p xc-core --lib messages` writes the table.

| ID | Parameters | English |
|---|---|---|
| `error.not_an_archive` |  | This is not an archive, or not one that can be read. |
| `error.unsupported_format` |  | This format can't be used here. |
| `error.unsupported_method` | `method` | The archive uses {method}, which is not supported. |
| `error.password_required` |  | The archive needs a password. |
| `error.wrong_password` |  | The password is wrong. |
| `error.unknown_signer` | `fingerprint` | The signature is by an unknown key: {fingerprint}. |
| `error.signer_out_of_scope` | `fingerprint` | The key {fingerprint} is not trusted for this archive. |
| `error.corrupt` | `entry`, `offset` | The archive is damaged. |
| `error.truncated` |  | The archive ends too early. |
| `error.limit_exceeded` | `limit` | The archive goes past a limit: {limit}. |
| `error.unsafe_path` | `entry` | {entry} would be written outside the destination. |
| `error.conflict` |  | The destination already exists. |
| `error.source_changed` |  | A file changed while it was read. |
| `error.invalid_request` |  | These options can't be used here. |
| `error.io` | `path`, `op`, `os_error` | A file could not be read or written. |
| `error.no_space` |  | The disk is full. |
| `error.permission_denied` |  | The system refused access. |
| `error.helper_missing` | `helper` | {helper} is not installed. |
| `error.helper_failed` | `helper` | {helper} failed. |
| `error.worker_crashed` | `exit_code`, `signal` | Reading the archive stopped unexpectedly. |
| `error.timed_out` |  | Reading the archive took too long without progress. |
| `error.cancelled` |  | Cancelled. |
| `error.other` |  | An unexpected error occurred. |
| `warning.archive_contains_itself` | `path` | {path} is the archive being written, so it was left out. |
| `warning.other_filesystem` | `path` | {path} is on another file system, so what is in it was left out. |
| `warning.selinux_read` | `path`, `call`, `reason` | The SELinux context of {path} could not be read: {reason}. |
| `warning.attribute_not_stored` | `path`, `name`, `reason` | {name} of {path} could not be stored: {reason}. |
| `warning.selinux_write` | `path`, `call`, `reason` | The SELinux context of {path} could not be restored: {reason}. |
| `question.conflict` | `path`, `existing`, `incoming`, `keep_both_name` | {path} already exists. Replace it? |
| `question.password` | `archive`, `member`, `attempt`, `headers_encrypted` | {archive} needs a password. |
| `question.confirmation` | `action`, `path`, `message` | {message} |
| `action.replace_archive` | `path` | Replace the existing archive {path}? |
| `action.keep_special_permissions` | `path` | Keep the setuid or setgid bit of {path}? Whoever runs it then does so with your rights. |
| `action.follow_symlink` | `path` | Follow the symbolic link {path} out of the selection? |
| `action.exceed_limit` | `path` | Extracting {path} goes past a limit. Continue without that limit? |
| `phase.scanning` |  | Scanning |
| `phase.compressing` |  | Compressing |
| `phase.finishing_compression` |  | Finishing compression |
| `phase.finalizing_archive` |  | Finalizing archive |
| `phase.staging_for_rar` |  | Staging inputs for rar |
| `phase.compressing_with_rar` |  | Compressing with rar |
| `phase.verifying_rar` |  | Verifying RAR archive |
| `phase.verifying` |  | Checking the new archive |
| `phase.reading` |  | Reading |
| `phase.extracting` |  | Extracting |
| `phase.finishing_extraction` |  | Finishing extraction |
| `phase.decompressing` |  | Decompressing |
| `limitation.not_stored` | `attribute`, `format` | {format} does not store this: {attribute}. |
| `limitation.not_restored` | `attribute`, `entries` | Left out for safety, in {entries} entries: {attribute}. |
| `limitation.not_copied` | `loss`, `entries` | Not in the new archive, for {entries} members: {loss}. |
| `limitation.not_checked` |  | Damage inside some files can have gone unseen. |
| `attribute.mode` |  | mode |
| `attribute.modified_time` |  | modified time |
| `attribute.owner` |  | owner |
| `attribute.symlinks` |  | symlinks |
| `attribute.hardlinks` |  | hardlinks |
| `attribute.special_permissions` |  | special permissions |
| `attribute.extended_attributes` |  | extended attributes |
| `loss.owner` |  | numeric Unix ownership was not stored in the output |
| `loss.owner_names` |  | user and group names were not copied |
| `loss.symlinks` |  | symbolic link targets were stored as text files |
| `loss.hardlinks` |  | hard-linked members were written as independent files |
| `loss.extended_attributes` |  | extended attributes and ACLs were not copied |
| `loss.exact_times` |  | times were shortened to whole seconds |
| `loss.comments` |  | archive and member comments were not copied |
| `loss.special_files` |  | special filesystem entries were skipped |
| `suggestion.password_required` |  | Enter the archive's password. |
| `suggestion.wrong_password` |  | Check the password or key and try again. |
| `suggestion.unknown_signer` |  | Confirm the public key through a trusted channel before using xc key trust. |
| `suggestion.signer_out_of_scope` |  | Check the archive's name and the trust rule for this signer. |
| `suggestion.corrupt` |  | The archive is damaged. Get a fresh copy, or extract what can be read. |
| `suggestion.conflict` |  | Choose another destination, or allow replacing it. |
| `suggestion.source_changed` |  | Wait until the files stop changing, then try again. |
| `suggestion.no_space` |  | Free some space on the destination, then try again. |
| `suggestion.permission_denied` |  | Check the permissions of the files involved. |
| `suggestion.worker_crashed` |  | The archive may be damaged or hostile. Your files are safe; try another copy. |
| `suggestion.timed_out` |  | The archive may be damaged. Try again, or try another copy. |
| `suggestion.helper_missing.rar` |  | Install RARLAB rar and put it on PATH to create RAR archives. |
| `limit.input_size` |  | input size |
| `limit.passphrase_work_factor` |  | passphrase work factor |
| `limit.gnu_dumpdir_size` |  | GNU dumpdir size |
| `limit.compression_memory` |  | compression memory |
| `limit.extraction_entries` |  | extraction entries |
| `limit.extraction_bytes` |  | extraction bytes |
| `limit.tar_metadata` |  | tar metadata |
| `limit.index_names` |  | index names |
| `limit.index_entries` |  | index entries |
| `limit.expansion_ratio` |  | expansion ratio |
| `limit.member_count` |  | member count |
| `limit.path_depth` |  | path depth |
| `limit.extracted_size` |  | extracted size |
| `limit.member_size` |  | member size |
| `limit.free_space` |  | free space |
| `limit.decoder_memory` |  | decoder memory |
| `limit.appledouble_metadata_bytes` |  | AppleDouble metadata bytes |
| `limit.temporary_space` |  | temporary space |
| `limit.nesting_depth` |  | nesting depth |
| `limit.7z_header_bytes` |  | 7z header bytes |
| `limit.7z_password_rounds_exponent` |  | 7z password rounds exponent |
