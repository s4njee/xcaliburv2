# M6 archive spike

ZIP, TAR, TAR.GZ, TAR.BZ2, TAR.XZ, and TAR.ZST round-tripped through the Rust codecs. A solid
7z fixture opened and extracted successfully. TAR preserved a non-UTF-8 filename. ZIP creation
returned an error for the same name before publishing any output.

Extraction uses a private staging directory on the destination filesystem. The archive journal
records the stage identity and the completed output before publication. Resume restarts an
incomplete codec pass and reuses fully staged output. A completed publication is reconciled by
its inode and metadata. Undo checks the extracted tree before moving it to Trash.

The `xx-ops` tests covered cancellation, simulated ENOSPC, truncated input, an output name
claimed by another process before publication, a torn archive journal, and a modified child after
extraction. Tests also checked internal symlinks, hardlinks, and rejection of paths that leave the
output folder.

The KWin check used a private D-Bus session and scratch files. Enter opened the archive browser.
Extract published a folder with the expected content. The item context menu produced a ZIP
that `bsdtar` read back byte for byte.

    XXPLORER_KWIN_BUS="$DBUS_SESSION_BUS_ADDRESS" \
      dbus-run-session --config-file=scripts/e2e/session.conf -- \
      scripts/e2e/m6-archives.sh > /tmp/xxplorer-m6-archive-e2e.log 2>&1
