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
