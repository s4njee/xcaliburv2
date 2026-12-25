# Archives in the file manager

```sh
xc desktop install
xc desktop remove
```

`install` adds four entries for the current user, and says where. `--for` chooses the file manager.

| File manager | Where the entries are |
|---|---|
| Finder | Quick Actions in the context menu, `~/Library/Services` |
| Dolphin (KDE) | the submenu xc, `~/.local/share/kio/servicemenus` |
| GNOME Files | Scripts in the context menu, `~/.local/share/nautilus/scripts` |

- **Extract here** chooses a folder as `xc extract` does. If something of that name is there, the
  files go into a new folder, such as `photos 2`.
- **Extract to a new folder** always makes one.
- **Compress to .tar.zst** writes `NAME.tar.zst` beside the files, or `NAME 2.tar.zst`. Several files
  together get the name of their folder.
- **Compress and encrypt** writes `NAME.tar.zst.age`, for the recipients in the settings or
  `.xc-recipients`, or with a password that it asks for. A weak one is refused.

No entry replaces a file. The entries start this very `xc`, so run `install` again after moving it.
A file that is not from xc is never overwritten or removed.

Each entry runs `xc` with `--progress=json`. A job that takes more than two seconds shows how far it
is in a notification, and each one says at its end where the files are or what went wrong. On macOS
a failure is a dialog, since a notification is easily missed. Linux needs `notify-send` for this,
and `zenity` or `kdialog` for passwords. A password goes from the dialog to `xc` through a pipe. It is
in no argument, file or log.

## Opening archives with a double click

On Linux, `xc desktop install --open-archives` makes "Extract here" what opens archives, with
`xdg-mime`. It says what opened each type before, and `xc desktop remove` restores that, except for a
type that opens with something else by then. On a Mac, xxtract is the app that opens archives.
