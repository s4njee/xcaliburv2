# Where a repository can be

`--repo` and `XXB_REPO` take a directory or one of these addresses. Credentials never belong in an address, which
other users can see in the list of processes. They come from the environment or from where the tools of the
service keep them. A backup by the daemon needs them in the environment of `xxbackupd`.

| Address | Credentials | Two writers at once |
|---|---|---|
| `s3://BUCKET/PREFIX` | As for the AWS tools: `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY`, a profile, the role of the machine | Refused |
| `azure://ACCOUNT/CONTAINER/PREFIX` | `AZURE_STORAGE_ACCOUNT_KEY` or `AZURE_STORAGE_SAS_TOKEN`, a service principal (`AZURE_TENANT_ID`, `AZURE_CLIENT_ID`, `AZURE_CLIENT_SECRET`), the identity of the machine | Refused |
| `gs://BUCKET/PREFIX` | `GOOGLE_APPLICATION_CREDENTIALS`, `gcloud auth application-default login`, `CLOUDSDK_AUTH_ACCESS_TOKEN`, the machine | Refused |
| `b2://BUCKET/PREFIX?id=BUCKET-ID` | `B2_APPLICATION_KEY_ID` and `B2_APPLICATION_KEY` | A look first |
| `swift://CONTAINER/PREFIX` | `OS_AUTH_URL`, `OS_USERNAME`, `OS_PASSWORD`, `OS_PROJECT_NAME` and the domains, or `OS_STORAGE_URL` with `OS_AUTH_TOKEN` | A look first |
| `webdav+https://HOST/PATH` | `XXB_WEBDAV_USER` and `XXB_WEBDAV_PASSWORD`, or `XXB_WEBDAV_TOKEN` | Refused |
| `sftp://USER@HOST/PATH` | SSH | Refused |
| `ssh://USER@HOST/PATH` | SSH, with xxbackup on the server | Refused |
| `iroh://ID/PATH` | The key of this computer, with xxbackup on the server | Refused |
| `rclone://REMOTE/PATH` | rclone's config | A look first |

- **Two writers at once:** no object of a repository may replace another. Where storage cannot refuse that, xxbackup
  looks whether the name is taken before it writes. The names that several computers use are random or made of the
  content, so this only matters if two of them run `init` in the same place at the same moment.
- **Other servers:** `s3://`, `azure://` and `gs://` take `?endpoint=https://HOST:PORT`. S3 also takes `region=` and
  `style=path` or `style=virtual`.
- **B2** also has an address for S3 tools, which `s3://` can use if `init` accepts it. With `b2://`, prune only hides
  files. Set the lifecycle of the bucket to keep the last version of a file only, so that the space comes back.
- **WebDAV and rclone** get each object as one request, so a backup holds a few parts of 128 MiB in memory. Objects
  arrive as `.pending-…` and are renamed once they are whole. Prune removes what an interrupted backup leaves.
- **Swift** can take a moment until a list has new objects. Let prune keep its default grace.
- **rclone** has to be installed. `rclone://drive/backups` is `drive:backups`, and a second slash makes the path
  absolute, as in `rclone://nas//srv/backups`. xxbackup starts it as a server that only this computer can reach, with a
  new password, and ends it after the command. `XXB_RCLONE` names another program. The remote has to be able to
  move or copy files.

## A server behind a router

A computer at home can keep the backups of others that are elsewhere, without ssh, an open port or an address that
stays the same. Each computer has a key of its own, and its ID is made of that key.

1. On the computer that is to be backed up, `xxbackup serve --id` prints its ID.
2. On the server, let this ID in, and only to one folder:

   ```
   xxbackup serve --listen --append-only --restrict-to-path /srv/backups --allow ID-OF-THE-LAPTOP
   ```

   It prints the server's own ID and runs until you end it. Let your system start it, for example with a systemd
   service of a user who owns `/srv/backups`.
3. Back up to `iroh://ID-OF-THE-SERVER/srv/backups/laptop`.

- **Rights:** all computers that one server lets in have the same rights and the same `--quota`. Start another server
  with another key, user and folder for others. Without `--allow` and `--restrict-to-path` it does not start.
- **Keys:** the key is in `~/.config/xxbackup/computer.key`, for root in `/etc/xxbackup/computer.key`, or where
  `XXB_COMPUTER_KEY` says. Only its owner can read it. Whoever has it can connect as this computer. A server without its
  key gets a new ID, so keep a copy.
- **What others see:** the two computers find each other through the servers of [iroh](https://www.iroh.computer), which
  learn their IDs and network addresses. If no direct way through the routers is found, the data goes through a relay of
  theirs. It is encrypted between the two computers, and the repository is encrypted as well.
- **Speed:** a direct way is as fast as the line. The relays are shared by many and let through little: about 50 KB/s
  in a test, or 4 GB a day. That is enough to look at snapshots, not to back up. `xxbackup` warns after 15 seconds, and
  the server prints for each computer whether it is reached directly or through a relay. If it stays with the relay,
  open a UDP port for the server as below.
- **Without these servers:** `serve --listen --direct --port 4777` uses none of them. The address is then
  `iroh://ID@HOST:4777/srv/backups/laptop`, and UDP port 4777 of the server has to be reachable.

`scripts/test-iroh.sh` tries this between two networks that cannot see each other.

## Long lines

A long line loses some packets, and SSH then never gets fast. For large copies to a server far away, xxbackup can send
the data over UDP at a rate that it finds out itself, while SSH or iroh stays in charge.

1. On the server, open some UDP ports in the firewall, one for each computer that sends at the same time.
2. Allow them for `serve`. With SSH this is the line of the computer in `authorized_keys`, which `xxbackup role print`
   makes: `command="xxbackup serve --append-only --restrict-to-path /srv/backups --udp-ports 47100-47109"`.
   With iroh add `--udp-ports 47100-47109` to `serve --listen`.
3. Use `ssh+udp://USER@HOST/PATH` or `iroh+udp://ID@HOST:PORT/PATH` as the address. It is the same repository.

- **What it gains:** on an imitated line of 1 Gbit/s with 100 ms there and back that lost 0.5 % of the packets, 200 MB
  took 8 s. Over SSH they took 10 minutes, or 18 s with the BBR congestion control of Linux
  (`scripts/test-udp.sh`). On a short line without losses there is little to gain.
- **If it does not work:** xxbackup says so and sends all data over the connection.
- **What goes this way:** objects of 1 MiB and more that are stored, encrypted with a key for this one stream. Restores
  and everything small use the connection.
- **When not to use it:** it takes what the line has, and yields to others less than SSH does. `--limit-upload` holds
  it back. If more than 2 % of the packets are lost, it can be slower than SSH.

## Tapes

On Linux a snapshot can go to a tape, for example to keep one a year in another building:

```sh
xxbackup export latest --to-tape /dev/nst0
```

The tape gets a tar with a new repository in it that has this one snapshot, whole. It is encrypted with a password of its
own, which xxbackup asks for (or `--dest-password-file`). Afterwards the tape is read back and compared.

- **What is on the tape stays:** each copy goes behind the last one. `--overwrite-tape` starts at the beginning instead,
  and then everything on the tape is lost.
- **Which tape has what:** `xxbackup tapes` lists what this computer has written, with the label and the number of the
  file on the tape. Write the label on the cartridge too, or choose one with `--label`. The list is a file on this
  computer. The label is also in the tar and can be read without a password.
- **One tape:** a copy has to fit on what is left of the tape. If it does not, xxbackup says that the last file is of no
  use. The others are not touched.
- **Temporary space:** parts go to the drive one by one. A file larger than a part needs space for itself in `TMPDIR`.

To restore, go to the file on the tape, here number 2 of `xxbackup tapes`, and unpack it with GNU tar. The folder is a
repository, for xxbackup or for the stock tools that its `RECOVERY.md` names:

```sh
mt -f /dev/nst0 rewind
mt -f /dev/nst0 fsf 2
tar -b 512 -xf /dev/nst0
xxbackup --repo ./xxbackup-* restore latest --target ./restored
```

`scripts/test-tape.sh` does this with an imitated drive behind the tape driver of Linux. No real drive was ever used.

## Storage classes and cold storage

`?class=NAME` puts the content of parts, which is nearly all of a repository, in another storage class. Indexes,
snapshots and keys stay in the usual one, so `backup`, `snapshots`, `ls`, `find` and `diff` work as before. It holds
for new parts. Give the same address each time, for example `s3://bucket/laptop?class=DEEP_ARCHIVE`.

| Storage | Classes that can be read at once | Classes that need `restore --thaw` |
|---|---|---|
| S3 | `STANDARD_IA`, `ONEZONE_IA`, `INTELLIGENT_TIERING`, `GLACIER_IR` | `GLACIER`, `DEEP_ARCHIVE` |
| Azure | `Cool`, `Cold` | `Archive` |
| Google Cloud | `NEARLINE`, `COLDLINE`, `ARCHIVE` | |

| `--thaw` | `GLACIER` | `DEEP_ARCHIVE` | Azure `Archive` |
|---|---|---|---|
| `bulk` | 12 hours | 48 hours | 15 hours |
| `standard` | 5 hours | 12 hours | 15 hours |
| `expedited` | 5 minutes | | an hour |

- **Restore:** if it needs parts in cold storage, `restore` stops before it writes anything and says how many and how
  long they take. With `--thaw bulk` it asks for these parts only, waits and goes on. You can end it meanwhile and run
  it again later: it does not ask twice. S3 keeps the copies for `--thaw-days` days. On Azure the parts move to `Hot`
  and stay there.
- **Costs:** the service charges for requests, for what comes back and often for a minimum time, such as 180 days for
  `DEEP_ARCHIVE`, also for parts that prune deletes earlier. Look at its prices first. `--requests` says at the end how
  many requests a command made.
- **Prune** deletes parts in cold storage that nothing uses, but does not pack them again.
- **`check --read-data`, `dump`, `mount` and copies to another repository** need the content and fail if it is in cold
  storage. Restore what you need, or bring the parts back with the tools of the service.
- **Lifecycle rules** of the bucket that move parts later work too. Let them match only names below `parts/` that have
  `.tar` in them, or move nothing but `parts/`, since a command cannot wait for an index.
- **Rights:** `--thaw` needs `s3:RestoreObject`. Of the policies that xxbackup prints, only that for maintenance has it.

`--limit-upload` and `--limit-download` set a rate for the whole command.

`scripts/test-cloud.sh` runs the tests for Azure, Google Cloud, Swift, WebDAV and rclone against servers on this
computer, and `scripts/test-s3.sh` those for S3. The part about cold storage ran against Azurite and against a small
imitation of S3 in a test, never against AWS. B2 has no such server, so `b2://` was never tested with a real one.
