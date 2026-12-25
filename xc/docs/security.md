# Extracting safely

An archive says where its files go, and a hostile one says "over your SSH keys". This page tells
what `xc extract` does with such an archive, and what it does not protect you from. `xct` follows GNU
tar instead: see its [compatibility notes](xct-compatibility.md).

## What is refused

xc stops at the first unsafe entry with exit status 6, and then names every one with its reason:

```text
xc: warning: refused ../x: its path leads out of the destination
xc: warning: refused l: it links to something outside the destination
xc: warning: refused 2 unsafe entries
xc: archive member ../x: refusing unsafe archive path ../x
```

It prints the first 50; `--warnings-file FILE` takes them all, and `--progress=json` reports each as a
warning of kind `refused`. For an archive read from a pipe, only the first is known.

| Reason | What it means |
|---|---|
| its path starts at the root of the file system | A name such as `/etc/passwd`. xc does not strip the `/` and go on, as some tools do. |
| its path leads out of the destination | A name with `..` in it, even if it would come back inside. |
| it links to something outside the destination | A symlink or hard link to an absolute path, or with more `..` than there are folders above it. |
| … blocks the parent directory | The destination already has a symlink where the archive needs a folder, and it leads outside. |
| extraction would replace the input archive | An entry has the path of the archive being read. |

What was extracted before the first unsafe entry is undone. To see what would happen without writing anything, use
`xc extract --dry-run`. To extract the rest, leave the unsafe entries out with `--exclude`, or name
the members you want.

Device nodes, sockets and named pipes are not extracted. xc stops there with status 4.


## Checking a download

These options of `xc extract` refuse an archive that is not the one you were promised:

| Option | The archive must |
|---|---|
| `--expect sha256:HEX` | have this digest; also `sha512:` and `blake3:` |
| `--sums FILE` | match its line in a file by `sha256sum`, `sha512sum`, `b3sum`, or one of them with `--tag` |
| `--sig FILE --by KEY` | have a good signature by this key |

They can be combined, and all must hold. A digest that comes from the same page as the archive shows
that the download is complete, not who made it; a signature shows that as well, if you got the key
from somewhere else.

The digest covers the whole file. It is worked out while the archive is extracted out of sight, so
there is no second pass, and nothing appears in the destination before it matches. Where files
can't be held back, because the destination is not empty or with `--keep-partial`, `--salvage` or
`--dry-run`, the archive is checked first. A pipe is copied to a temporary file for that. If extraction
fails, xc still finishes the check, so that a saved error page is reported as another file and not
as a damaged archive.

`--sums` looks for the archive's file name. A line for the same name in some folder counts if only
one folder has it, and a file with a single digest needs no name. An unnamed digest of 64 digits may
be SHA-256 or BLAKE3.

`--sig` takes a `.minisig` of the archive by minisign (its default kind; the older one made with
`minisign -l` is refused), or the `.manifest.sig` that `xc sign` makes, whose manifest must be next to
it. `KEY` is a signer that `xc key trust` pinned, one of your keys, a public key file, or the
`RW…` text of a minisign key. Without `--by`, any pinned signer will do.

A wrong digest ends with status 5, a missing or bad signature with 10, and an unknown signer with 8.

## How it is enforced

- **Names are checked, and then not trusted.** xc opens the destination once and reaches every file
  through that open folder, with [cap-std](https://github.com/bytecodealliance/cap-std). A path that
  leaves it fails when it is opened, also when a symlink appears after the check.
- **Nothing is overwritten by default.** An existing file stops the extraction or asks, unless you
  give a policy such as `--overwrite` or `--skip-existing`.
- **All or nothing.** Files are written in a private folder, `.xc-extract-…`, and moved into place
  when they are complete. An empty destination gets everything at once, at the end. After an error or
  Ctrl-C the destination is as it was before, replaced files included. After a crash, the next
  `xc extract` to the same destination puts that right: it undoes the extraction, or finishes it if
  only the last step was missing.
  `--keep-partial` keeps what was extracted. Of a damaged archive, that can include altered files: a
  checksum often comes only after the data that it covers.
- **Archive bombs are stopped.** The files may be at most 1,000 times the archive's size once past
  1 GiB, and no more than the destination has free, with at most 1,000,000 members and 256 levels of
  folders. `--max-ratio`, `--max-entries`, `--max-depth` and `--max-size` change the limits.
- **Privileges are left out.** Extracted files belong to you. Set-uid, set-gid and sticky bits, ACLs
  and SELinux labels are not restored, and your umask applies. Of the extended attributes only those
  that people and programs give files (`user.*`, and on macOS the Finder's) are restored, never the
  system's, such as Linux capabilities. `--no-xattrs` leaves them all out. `--acls` restores ACLs: use
  it for your own archives, because an ACL can let other people read or change a file.
  The closing summary, which a terminal or `--progress=always` shows, says how many entries lost
  special bits, attributes or ACLs. Devices and pipes are refused.
- **Downloads stay marked.** On macOS, files from a downloaded archive get its quarantine mark, so
  Gatekeeper checks them too.
- **Extraction runs in a sandbox.** Before `xc extract` reads the archive, it gives up everything it
  doesn't need. A fault in a decoder then can't read your keys, change files elsewhere, open a
  connection or start a program. See [the sandbox](#the-sandbox).
- **The readers are fuzzed** on every change and every night, with the targets in `xc/fuzz`.

## The sandbox

While it extracts, xc can only

- read the archive, and a manifest, signature or `.sha256` next to it;
- change the destination, and the folder for temporary files (`TMPDIR`). A single compressed file
  without `-C` is unpacked next to itself, so that folder is in reach too;
- read the system's own files, such as `/usr` and `/etc`.

There are three exceptions. For a URL it keeps the network. A dry run can see the names of files
everywhere, not what is in them. For `lzop`, `lrzip` and `grzip` archives, and for a compressed
file from standard input, libarchive may start an installed program, which gets the same limits.

Linux needs Landlock (kernel 5.19 or later) and seccomp; macOS uses the system's sandbox. Elsewhere,
and inside another sandbox on macOS, xc extracts without one, and says so with `-v`. `--no-sandbox`
turns it off, for example if a decoder is installed in an unusual place.

xc makes a missing destination before it starts. If it is killed, that folder can stay, empty.

## What it does not do

- **Safe names do not make safe contents.** An executable in the archive can still do harm when you
  run it.
- **Not every disk can undo.** FAT and exFAT renumber their files, some network drives have no
  locks, and in some folders you may only write below. xc extracts there all the same, and keeps what it wrote before an
  error.
- **It says nothing about who made the archive.** Check the signature with `xc verify --key`.
- **Only extraction is in a sandbox.** `xc list`, `xc test`, `xc cat` and the other commands read
  archives with your rights, some with C libraries. So do apps that call the library themselves; the
  [worker process](worker.md) gives them the same sandbox for extractions.

If you find a way around any of this, please
[open an issue](https://github.com/s4njee/xcaliburv2/issues) that says so without giving the details.
