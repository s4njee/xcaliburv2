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
  `--keep-partial` keeps what was extracted.
- **Archive bombs are stopped.** The files may be at most 1,000 times the archive's size once past
  1 GiB, and no more than the destination has free, with at most 1,000,000 members and 256 levels of
  folders. `--max-ratio`, `--max-entries`, `--max-depth` and `--max-size` change the limits.
- **Privileges are left out.** Extracted files belong to you. Set-uid, set-gid and sticky bits,
  extended attributes, ACLs and SELinux labels are not restored, and your umask applies.
  The closing summary, which a terminal or `--progress=always` shows, says how many entries lost
  special bits, attributes or ACLs. Devices and pipes are refused.
- **Downloads stay marked.** On macOS, files from a downloaded archive get its quarantine mark, so
  Gatekeeper checks them too.
- **The readers are fuzzed** on every change and every night, with the targets in `xc/fuzz`.

## What it does not do

- **Safe names do not make safe contents.** An executable in the archive can still do harm when you
  run it.
- **Not every disk can undo.** FAT and exFAT renumber their files, some network drives have no
  locks, and in some folders you may only write below. xc extracts there all the same, and keeps what it wrote before an
  error.
- **It says nothing about who made the archive.** Check the signature with `xc verify --key`.
- **It is not a sandbox.** Archives are read in the same process, some with C libraries. A fault in
  one could do what you can do. Apps can use the [worker process](worker.md) to survive a crash and to
  limit memory and time; it is not a sandbox either.

If you find a way around any of this, please
[open an issue](https://github.com/s4njee/xcaliburv2/issues) that says so without giving the details.
