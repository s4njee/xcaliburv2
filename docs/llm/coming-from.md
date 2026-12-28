# Coming from a tool you know

What the command becomes, and where the resemblance ends. The mistakes come from the second part.

## rsync: xs

The options are the same: `rsync -avz --delete a/ HOST:b/` is `xs -avz --delete a/ HOST:b/`. It looks like rsync, **but**:

- Missing parent folders at the destination are made. rsync needs `--mkpath`.
- `--checksum=TYPE:HEX` belongs to downloads. `--checksum` alone is rsync's `-c`.
- There is no `--daemon`, `--write-batch`, `--read-batch` or `--copy-as`, and `rsync://` goes to the real rsync.
- It has commands that rsync lacks: `xs mirror`, `xs diff`, `xs mv`, `xs backup`, `xs undo`. A folder with
  such a name needs `./` before it.

## tar, zip and 7z: xc

| You know | Write |
|---|---|
| `tar -czf a.tgz DIR` | `xc create a.tgz DIR` |
| `tar -tf a.tgz`, `unzip -l a.zip` | `xc list a.tgz` |
| `tar -xf a.tgz -C out`, `unzip a.zip -d out`, `7z x a.7z -oout` | `xc extract a.tgz -C out` |
| `tar -xOf a.tgz FILE`, `unzip -p a.zip FILE` | `xc cat a.tgz FILE` |
| `tar -df a.tgz` | `xc diff a.tgz .` |
| `zip -r a.zip DIR` | `xc create a.zip DIR` |
| `zip a.zip FILE` into an existing one | `xc add a.zip FILE` |
| `zip -d a.zip FILE` | `xc rm a.zip FILE` |
| `unzip -t a.zip` | `xc test a.zip` |

It does the same work, **but**:

- **There are no bundles such as `-xf`.** The subcommand comes first, then the archive.
- `create` refuses an existing archive, and `extract` an existing file. tar replaces both without a word.
- `extract` makes the folder after `-C`. tar wants it to exist.
- Without `-C`, an archive with several top entries gets a folder of its own. tar scatters them in the current one.
- An absolute path is stored under its last part. tar keeps the whole path without the first slash.

[`xct`](xct.md) takes GNU tar's own command line, and replaces files as tar does.

## fd: xd

`fd -e wav -x flac {}` is `xd -e wav -x flac {}`. It looks like fd, **but**:

- **The commands also run on other machines**, if the settings name any. Each sees one file, not the folder around it.
- `xd --help` is fd's help, and `xd --xd-help` its own.
- It needs `fd` to find files.

## GNU parallel and xargs: xq --each, xdis

| You know | Write |
|---|---|
| `parallel gzip ::: *.log` | `xq --each '*.log' gzip {}` |
| `parallel --resume --joblog L ...` | `xdis run command --job FILE` |
| `xargs -P 8` | Stay with it |

`xq --each` returns when the jobs are queued, not when they are done.

## pueue: xq

| You know | Write |
|---|---|
| `pueue add -- make -j8` | `xq make -j8` |
| `pueue status` | `xq list` |
| `pueue log 3`, `pueue follow 3` | `xq log 3`, `xq log -f 3` |
| `pueue wait 3` | `xq wait 3` |
| `pueue add --after 3 -- CMD` | `xq --after 3 CMD` |
| `pueue parallel 4` | `xq -j 4` |

**But** pueue passes your line to a shell, and `xq` doesn't: use `xq -s 'a && b'`. And `xq wait` on one job exits with
that job's own code.

## at, cron, watch, entr, timeout: xt and xq

| You know | Write |
|---|---|
| `echo CMD \| at 02:00` | `xt --detach 02:00 -- CMD`, or `xq --at 02:00 CMD` |
| `watch -n 5 CMD` | `xt every 5s --count 10 -- CMD` |
| `ls src/* \| entr CMD` | `xt on src/ --count 1 -- CMD` |
| `timeout 10m CMD` | `xt -k 10m -- CMD` |
| `0 2 * * * CMD` | `xq --cron '0 2 * * *' CMD` |

**But** without `--detach`, `xt TIME` stays in the foreground. `entr` also runs once at the start, and `xt on` waits for the
first change. The command goes after `--`.

## pssh: xon

`pssh -h hosts.txt -i uptime` is `xon all -- uptime`. The machines come from [hosts.toml](hosts.md). **But** the exit code is
the highest of all machines, there is no time limit, and the command goes after `--`.

## b3sum, sha256sum, hashdeep: xsum

| You know | Write |
|---|---|
| `b3sum FILE > LIST` | `xsum FILE > LIST` |
| `b3sum -c LIST` | `xsum -c LIST --listed-only` |
| `hashdeep -r DIR` | `xsum -r DIR` |

**But** `xsum -c` also reports files that the list doesn't have, unless you add `--listed-only`. The default is BLAKE3 and not
SHA-256.

## Others

| You know | Write | But |
|---|---|---|
| `ncdu` | `xdu` | Both need a terminal. `-o FILE` works without one |
| `nethogs`, `iperf3 -c HOST`, `mtr HOST` | `xnet`, `xnet test HOST`, `xnet path HOST` | No server to start on the other side. `path` is for Linux |
| `btop`, `top -b -n 1` | `xtop`, `xtop --json` | |
| `ssh HOST CMD` | `xsh HOST CMD` | The machines must be paired first. Stay with `ssh` otherwise |
| `wormhole send` | `xsend` | The other machine is paired, or a person types a PIN |
