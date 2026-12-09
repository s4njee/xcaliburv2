# M6 network spike

The loopback fixture ran OpenSSH and Samba as the desktop user with private configuration, a
separate SSH agent, and a private D-Bus session for GVfs. It used an independently generated SSH
host key and a shared scratch file.

- `smb://` mounted both a guest share and a password-protected share through GIO and GVfs.
  The private share requested credentials before it mounted. Both exposed the scratch file
  through the local FUSE path.
- `sftp://` resolved an OpenSSH config alias and signed in through the SSH agent. The connection
  returned the unknown fingerprint for confirmation, reused the approved key on reconnect, and
  refused a changed key. Through FUSE it could list, read, resolve an internal link, refuse a
  link outside the share, and unmount.

    spikes/m6-network/loopback.sh > /tmp/xxplorer-m6-network-loopback.log 2>&1

The KWin check opened Connect to Server, mounted an SMB share, and verified the saved address
in the private KDE Places file. It then displayed the SSH fingerprint, accepted the key, and
verified navigation to the SFTP mount through the private D-Bus `Locations` call.

    spikes/m6-network/loopback.sh --kwin > /tmp/xxplorer-m6-network-kwin.log 2>&1

## SFTP writes (2026-11-23)

The same loopback run now checks writes, each confirmed on the server side:

- create, overwrite at an offset, `fsync`, truncate; `O_EXCL` on an existing file fails;
- `chmod` and `utimens`;
- a rename keeps the inode number; `RENAME_NOREPLACE` onto an existing file fails with
  `EEXIST` and leaves it intact; `RENAME_EXCHANGE` fails; a plain rename replaces;
- `utimensat(AT_SYMLINK_NOFOLLOW)` and `lchown` on a link leave the target untouched;
- `mkdir`, `rmdir` refusing a non-empty folder, `unlink`;
- an `xx_ops::Job` copy of a nested tree (3 MiB file, a relative link, a file with a user
  xattr) lands byte-identical with no staging leftovers; copying it again reports conflicts
  instead of overwriting.

Two bugs were found by the run, not by the unit tests: a renamed entry's path gained a
trailing slash (`Path::join("")`), which the server read as a directory; and OpenSSH takes
`SSH_FXP_SYMLINK` arguments in reverse draft order, so the first attempt created a stray
relative link in the session's working directory (the home folder; removed). Symlink
creation now uses OpenSSH order on OpenSSH/Dropbear servers, verifies the result with
`readlink`, and is refused elsewhere.

Not covered: dropping the connection mid-copy (the job should fail and resume like an
unplugged drive), Trash on an SFTP mount, and servers other than OpenSSH. The host name
`mars` did not resolve on this machine, so NAS compatibility remains unverified.
