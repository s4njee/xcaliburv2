# The commands that xs runs

[xs](../../xs/README.md) packs and unpacks archives by running `xct` and `xc`. These commands and
options are a contract: `crates/xc-cli/tests/xs_contract.rs` runs each of them, and changing one makes
it fail. To change one, first keep both spellings for a release, and move xs over.

| Job | Command, run in the source folder |
|---|---|
| Pack a tar | `xct --force-local [--gzip\|--bzip2\|--xz\|--zstd] [--xattrs] [--acls] --create --format=posix --sparse --file OUT -- NAMES...` |
| Unpack a tar | `xct --force-local [codec] [--xattrs] [--acls] --extract --file IN [--skip-old-files] --directory DEST` |
| Pack a ZIP or 7z | `xc --progress auto\|never\|json create --format F --overwrite OUT -- NAMES...` |
| Unpack one | `xc --progress auto\|never\|json extract --overwrite\|--skip-existing --directory DEST IN` |
| Pack an exact list | `xc create OUT --format F --files-from - --null --no-recursion` |
| Encrypt on the way | the same with `--encrypt age -r KEY` |
| `xs pack` | `xc create --no-config --color never --progress never --format F --files-from - --null --no-recursion --no-xcignore [--level N] [--encrypt age --recipient KEY] --warnings-file FILE -` |
| `xs unpack` | `xc extract --no-config --color never [--overwrite\|--skip-existing\|--keep-newer] --no-input --directory DEST [--dry-run] [--quiet\|--verbose] --progress auto\|always\|never\|json IN` |

- `OUT` and `IN` are `-` when the archive is on another host.
- What follows `--` is a name, also when it starts with `-`.
- `xc create` and `xc extract` keep what `xct --format=posix --sparse --xattrs` does, so xs can use one
  program for every format. ACLs need `--acls` on extraction.
- `xc create` goes on past a file that it cannot read, ends with 0, and writes a warning to `FILE`.
- `xc extract` ends with 6, and changes nothing, when a file is in the way. After one SIGINT it takes
  away what it wrote, also while it waits for more of its input.
- With `--progress=json` there is a record at least every 250 ms, and `done` at the end has the totals
  and the exit code ([events](../../docs/events.md)).
