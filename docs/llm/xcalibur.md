# xcalibur: many of the tools in one program

One optional file that holds the command-line tools, to put them on a machine quickly. The tools behave as they do when
they are installed one by one, so read their own pages.

- **Like:** busybox.
- **Changes:** what the tool inside changes. `--install-links` makes links in a folder.
- **Can wait for input:** as the tool inside.
- **Don't use it when** the tool is installed by itself.

## Use it

```console
$ xcalibur xc list missing.zip # exits 3
...
$ xcalibur --version
xcalibur ... (xc, xct, xd, xdis, xdu, xon, xq, xrecv, xs, xs-rs, xsend, xsum, xt, xtop)
$ xcalibur nothing # exits 2
xcalibur: nothing is not one of the tools ...
```

Each tool in the list can also run under its own name, through a link:

```console
$ mkdir links
$ xcalibur --install-links links | head -2
xc: linked
xct: linked
```

## What you need to know

- **If `command -v xc` finds nothing, try `command -v xcalibur`.** Then `xcalibur xc` works in its place.
- `xs-rs` is `xs` under its older name.
- Not inside: `xdis2`, `xxbackup`, `xsh`, `xv`, `xnet` and the desktop apps.
- `xcalibur xq --help-llm` prints the page of a tool inside.
- `--install-links DIR` leaves alone what already has one of the names, says so, and exits 1. `--force` replaces it, so ask
  first. It never replaces a folder.
- To update, replace the one file. The links keep working.
- Exit codes are those of the tool inside. `xcalibur` itself uses 1 for a link that it skipped, 2 for a wrong command and 126
  when it couldn't start the tool.

More: [portable.md](../portable.md).
