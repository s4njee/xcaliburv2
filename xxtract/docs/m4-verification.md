# M4 desktop and polish verification

Engine snapshot `2f71a40`. Hosted CI remains deferred.

## File-manager actions and installation (XD-1 and XD-3)

- `--extract-here`, `--extract-to`, and `--compress` open a standalone
  form or progress window without opening the archive browser. Successful
  jobs close the utility window after saving job records. Failures stay
  visible. An Extract To batch asks for its destination and preferences
  once, and opens one progress view per archive in selection order.
- GPUI tested a three-archive batch. An actual conflict in the first
  archive stopped the other two from starting. Replacing the conflict
  produced all three files at the chosen destination. A separate test
  used engine question fixtures to move an opted-in password between
  jobs, clear a rejected password, and confirm records contain no secrets.
  The pinned engine still lacks real encrypted extraction (ENC-1).
- A native KWin Dolphin test used the installed context menu for all
  three actions. Extract Here wrote the expected member in its wrapper.
  Extract To ran three archives in one utility window and wrote three
  independent records. Choosing Replace if newer preserved the fixture's
  newer first file and extracted the other two byte for byte. Compress
  wrote a ZIP whose contents independently matched its source, and xc
  ran Test before the window closed. The standalone Add and Extract forms
  were compared in KWin against their 880 × 720 and 880 × 660 artboards.
- The installer writes the executable, application entry, metainfo, icon,
  and executable [KIO service menus](https://develop.kde.org/docs/apps/dolphin/service-menus/).
  It asks the built binary for the MIME types it can handle. The
  native run included spaces in the executable prefix, launched actions
  from Dolphin, and opened a `.7z` using `xdg-open` with a default seeded
  only in the isolated test config. The user's default was not changed.
  `desktop-file-validate` passed for the application entry. AppStream
  reports a missing homepage because the checkout has no public URL.
- The installer advertises gzip, bzip2, xz, and Zstandard streams when
  built with those codecs, separately from compressed TAR types. A valid
  compressed TAR remains an archive even under a bare codec suffix. The
  stream tab uses xc's Decompress job and publishes one file, with no
  member list and no option to remove its source. Headless tests checked
  actual decompression, raw filename bytes in output paths and history,
  an empty file, and protection against overwriting a source alias.
- GPUI tested a mixed stream/TAR batch using one destination. A later
  stream paused for explicit replacement consent without reopening the
  destination choice. In the browser, submitting without consent left a
  non-UTF-8 output untouched, and changing only the replacement choice
  allowed the job to finish and save a raw-path history record.
- Native KWin opened all four stream types through `xdg-open` into four
  tabs in the same installed process. Dolphin's xxtract **Extract Here**
  action produced the exact 31-byte gzip payload. The Zstandard browser
  dialog used the Extract artboard's 880 × 660 frame with a stream-specific
  output section. Submitting it without replacement kept the existing
  file, and opting in produced the exact payload. Both jobs left their
  compressed sources intact and wrote successful Decompress records.
  Defaults were seeded only in the isolated test configuration.

## Single browser instance (XD-2)

- The browser owns `dev.xxtract.Xxtract` on the session bus. Later CLI
  launches relay raw local path bytes rather than starting another browser.
  Installed desktop launches also support the standard
  [freedesktop application interface](https://specifications.freedesktop.org/desktop-entry/latest/dbus.html).
  Standalone Dolphin actions do not join the browse instance.
- An isolated D-Bus test exercised the ownership race path, forwarded
  non-UTF-8 paths and standard file URLs, and checked token forwarding.
  Native KWin opened three `.7z` files separately from Dolphin. There
  was one window with three tabs, the D-Bus owner and process stayed the
  same, and the second and third opens raised the existing window with
  forwarded Wayland activation tokens.
- After closing the browser, a standard D-Bus `Open` started xxtract
  from the installed service file and opened the requested archive.
