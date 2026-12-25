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
