# Send and inspect archives across hosts

Ordinary tar pipelines need no buffer on either host. Give the receiving terminal a
total when you know the encoded length.

```sh
xc create backup.tar.zst project --verify
bytes=$(wc -c < backup.tar.zst)
pv -s "$bytes" backup.tar.zst |
  ssh backup-host xc extract - -C restored --size-hint "$bytes" --progress=always
```

If the sender has no archive file yet, it can print the exact count with `xc create
- --format tar.zst --print-size-hint project`. This option pre-encodes to temporary
storage before sending its first byte. Omit the option when immediate streaming is
more important than percentages.

```sh
xc list https://example.net/weekly.zip
xc cat https://example.net/weekly.zip project/README.md
```

The server must honor byte ranges for ZIP and seekable tar.zst. With a strong ETag,
xc can cache the member index. The first inspection of a seekable tar.zst may have
to read frames that contain headers to build the index. Subsequent reads can go
straight to the selected member's frames. Other formats are downloaded in one
stream into temporary storage. If ranges are unavailable for ZIP or Zstandard,
download the file before use.

## Extract from a URL

```sh
xc extract https://example.net/x.tar.zst -C out --sums https://example.net/SHA256SUMS
```

Every option of `xc extract` works with an HTTPS address. The checks for
[downloads](security.md#checking-a-download) do as well, and `--sums` and `--sig` take an address too.

A tar archive is extracted as it arrives, if its name and its first bytes agree and `-C` names an empty
or a new folder. Nothing appears there before the download is complete and checked. Otherwise the
archive goes to a temporary file, which is removed at the end. That happens for ZIP, 7z and RAR, for
a folder with something in it, without `-C`, and with `--dry-run`, `--salvage` or `--keep-partial`.
A `tar.zst` can have a manifest at its end, which is checked first, so it goes through a temporary
file too unless a digest or signature is given, or `--no-verify`.

`--keep` keeps the archive in the current folder, under the name in the address, once it is complete
and passed the checks.

To get some members of a ZIP or a seekable tar.zst, name them: xc reads only their ranges if the
server allows that, and no digest or signature of the whole archive is asked for.

xc shows an address without its password and query, which can hold secrets. A download that breaks off
is not resumed.
