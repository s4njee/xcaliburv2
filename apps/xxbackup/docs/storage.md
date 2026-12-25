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

`scripts/test-cloud.sh` runs the tests for Azure, Google Cloud, Swift, WebDAV and rclone against servers on this
computer, and `scripts/test-s3.sh` those for S3. B2 has no such server, so `b2://` was never tested with a real one.
