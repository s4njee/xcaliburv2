# xsum: hash files, check them later, and compare two trees

Use it to prove that two trees hold the same bytes, or that files are still what they were. To copy the
differences, use [xs](xs.md).

- **Like:** `b3sum` and `hashdeep`. The default hash is BLAKE3, and `b3sum -c` can check its lists.
- **Changes:** nothing, except for the files that `keygen` and `sign` write.
- **Needs:** nothing. To compare with another machine, `xsum` there too.
- **Can wait for input:** only with `-c -`, which reads the list from stdin.
- **Don't use it when** you check one file against a published SHA-256. Use `sha256sum`, or `shasum -a 256` on macOS.

## Most common commands

Compare two folders by content:

```console
$ cp -R project copy
$ xsum diff project copy
$ echo changed > copy/README.md; rm copy/src/lib.rs; echo new > copy/new.txt
$ xsum diff project copy # exits 1
CHANGED "README.md"
ONLY RIGHT "new.txt"
ONLY LEFT "src/lib.rs"
```

Record a folder, and check it later. Write the list outside the folder:

```console
$ xsum -r project > project.b3
$ xsum -c project.b3 --root project
OK "README.md"
OK "src/lib.rs"
OK "src/main.rs"
$ xsum -c project.b3 --root copy -q # exits 1
MISSING "src/lib.rs"
CHANGED "README.md"
EXTRA "new.txt"
```

```sh
xsum FILE...                          # hash single files
xsum diff photos/ alpha:/backup/photos/   # with another machine, which hashes its own files
xsum diff --quick a/ b/               # trust equal size and time; not a proof
xsum -c list.b3 --root dir --listed-only  # don't report files that the list lacks
xsum --algo sha256 -r dir > dir.sha256    # another hash
```

## What you need to know

- **Exit 1 means "different". 65 and above mean that `xsum` couldn't find out**, and stderr says why. Versions before
  2026-12-26 exit with 1 for both: there, a line that starts with `xsum:` is an error.
- **`--root` is needed almost always.** Names in a list are relative to the folder that was hashed. Without
  `--root`, `xsum -c` looks in the current folder, and reports everything as missing.
- **Options go after the subcommand:** `xsum diff -v a b`. In `xsum -v diff a b`, `diff` is taken for a file
  name.
- **Only the contents of regular files count.** Symlinks, empty folders, permissions and times are not
  compared, so exit 0 doesn't mean that they match. `xs diff` looks at those.
- `xsum DIR` is an error. Use `xsum -r DIR`.
- The hashes are `blake3`, `xxh3`, `sha256`, `sha512`, `sha3-512` and `shake256-512`. There is no MD5 or SHA-1.
  `xxh3` finds accidents, not an attacker.
- Lists of the other hashes begin with a line that names the hash. `sha256sum -c` can't use that line.
- Names are printed in quotes, with special characters escaped. In a list they are not quoted.
- Large trees take as long as reading every byte. `--quick` doesn't read files whose size and time match.

## Signed lists

A list proves nothing if someone could change it along with the files. A signature shows who made it:

```console
$ xsum keygen --out my.key
Public key "my.key.pub"
$ xsum sign project.b3 --key my.key --out project.sig
$ xsum -c project.b3 --root project --public-key my.key.pub --signature project.sig -q
```

- Take the public key from the person or from a source they trust. **A key that came with the files proves
  nothing.**
- Never print or copy `my.key`. `keygen` makes the private key for its owner only.
- `xsum verify-signature LIST --key KEY.pub --signature SIG` checks the signature alone, and not the files.

## Reading the result

| Code | Meaning |
|---|---|
| 0 | The same, or every file is OK |
| 1 | Something differs, or a signature doesn't match |
| 2 | Wrong command |
| 3 | An output file exists already |
| 20 | Interrupted |
| 65 | A damaged list, key or signature |
| 66 | A file or folder doesn't exist |
| 69, 74, 75, 77 | Other machine not reached, read error, try again, no permission |

`diff` prints `CHANGED`, `ONLY LEFT` and `ONLY RIGHT`, and nothing if the trees match. `-c` prints `OK`,
`CHANGED`, `MISSING` and `EXTRA`; `-q` leaves out `OK`.

```console
$ xsum diff --json project copy # exits 1
{"differences":[{"change":"changed","path":"README.md"},...],"same":false}
$ xsum diff project nowhere # exits 66
xsum: open directory "nowhere": No such file or directory (os error 2)
```

## When it fails

| Message | Do this |
|---|---|
| Everything is `MISSING` | Add `--root` with the folder that was hashed |
| `not a regular file "diff"` | Put the options after `diff` |
| `not a regular file "DIR"` | Use `-r DIR` |
| `EXTRA` for the list itself | It was written inside the folder. Write it elsewhere, or use `--listed-only` |

More: `man xsum`.
