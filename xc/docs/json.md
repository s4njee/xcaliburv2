# JSON for scripts

What xc writes for people can change. What it writes for programs has a version and a schema:

| Command | Option | Schema |
|---|---|---|
| `create`, `extract`, `test`, `convert`, `recompress`, `append`, `add`, `rm`, `mv` | `--json`, `--jsonl` | [report](report.schema.json) |
| `list` | `--json`, `--jsonl` | [list](list.schema.json) |
| `info` | `--json` | [info](info.schema.json) |
| `diff` | `--json` | [diff](diff.schema.json) |
| `find` | `--json` | [find](find.schema.json) |
| `catalog` | `--json` | [catalog](catalog.schema.json) |
| `verify` | `--json` | [verify](verify.schema.json), [verify --tree](verify-tree.schema.json) |
| `key` | `--json` | [key](key.schema.json) |
| `config` | `--json` | [config](config.schema.json) |
| `doctor` | `--json` | [doctor](doctor.schema.json) |
| every command | `--error-format=json` | [error](error.schema.json) |

Each document has a `schema_version`. A field that is added, removed or changed raises it.
[Progress events](events.md) are something else: `--progress=json` writes them on stderr while a
command runs. A [manifest](manifest.md) has a format of its own.

## What a command did

`--json` writes one document on stdout when the command ends, also when it fails:

```bash
xc create backup.tar.zst project --json | jq .entries
```

- `success` and `exit_code` are as the [exit status](errors.md#exit-status) says. `error` is null, or has
  the error's `code`, `message`, `causes` and `hint`. The error is on stderr too.
- `output` is where an extraction went, or the archive that `convert` or `recompress` wrote.
- `changes` is there after an extraction. A script that reports whether anything changed can look at
  `written` and `removed`, which counts what `--sync` took away: a second
  `xc extract --skip-identical` writes nothing. After `append`, `add`, `rm` and `mv` it says how many members were
  written, removed and renamed.
- `damaged` is there after a test, and names each damaged member.
- With `--dry-run`, `plan` has what would be done with each entry, and nothing is written.
- `undone` in an error says that what the command had written is gone again.

`--jsonl` writes a line for each entry and warning as it comes, with a `type`, and at the end a
`summary`, which is the same document without the warnings and the plan. When there is no `summary`, xc
was stopped. `create` has lines only for files, whose contents it stores.

A `path` is text. When a name is not UTF-8, `raw_path` has its bytes.

## Names in an archive

```bash
xc list backup.tar -0 | xargs -0 -n1 echo
xc list backup.tar --format '{path}\t{size}\t{modified}'
xc list a.tar b.zip --jsonl | jq -r 'select(.size > 1000000) | .name'
```

`xc list --json` writes an array with a document for each archive. When one cannot be read, the array ends
before it, and nothing is written when it is the first.

`-0` ends each name with a NUL byte and writes it as the archive has it. Without it, each entry of
`--format` is one line, and control characters in names are escaped. `xc list --help` has the fields.

## Errors

```bash
xc test backup.tar.zst --error-format=json 2>errors
```

The error that ends a command is one line of JSON on stderr, mistakes on the command line included.
Warnings and notes stay text, so look for the last line, or add `--quiet`. With `--progress=json`, the
error is an event instead.
