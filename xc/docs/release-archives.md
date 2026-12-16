# Reproducible release archives

Build from the same tree and xc build, with a fixed time and a versioned
member-name prefix. Tar and ZIP support `--reproducible`. It removes
machine-specific ownership and timestamps, sorts paths, and normalizes modes
while keeping executable files executable. ZIP's DOS timestamp cannot encode
dates before 1980. Use an epoch on or after 1980 if the ZIP needs the exact time.

```sh
export SOURCE_DATE_EPOCH=$(git log -1 --format=%ct)
xc create project-1.2.0.tar.zst --git --prefix project-1.2.0/ --reproducible --verify --manifest
xc manifest project-1.2.0.tar.zst | cmp - project-1.2.0.tar.zst.manifest
```

Publish the `.manifest` sidecar with the archive so recipients can compare the
archive and member digests. Set `manifest = true` under `[create]` to write
manifests for named archives by default. Use `--checksum` to also publish
`ARCHIVE.sha256` for consumers who expect a per-archive checksum file.

`--git` reads tracked files from the working tree, not the commit database. Use a
clean checkout and build generated release artifacts separately if they are not
tracked. Submodule working directories are not included by the parent repo.

## Sign and publish a release

Create a signing key once with `xc key new --sign release --protect` and
publish its public bundle with `xc key show --sign release`. Keep the
private key outside the tree being packaged. In the packaging run, use
`--sign release` to write the manifest and both signatures alongside the
archive. With `--reproducible --sign`, `SHA256SUMS` covers the archive,
manifest, `.manifest.sig`, and `.manifest.minisig` using relative filenames.
The archive and manifest reproduce from the same inputs. The signatures
can vary between runs, so publish the sums from the same run as the signatures.
[Signing and key setup](manifest.md#signing-a-manifest)

Use a separate output directory for each release. An existing `SHA256SUMS`
blocks publication unless you pass `--overwrite`, which replaces the file.
Signing applies to named, unsplit archives and cannot be combined with
ZIP encryption.

Run `sha256sum -c SHA256SUMS` or `shasum -a 256 -c SHA256SUMS` from the release
directory. To authenticate the download, verify against a public bundle you
obtained from the publisher through a trusted channel.

```sh
xc verify project-1.2.0.tar.zst --key ./release.xc-sign.pub
```

For a GitHub Actions job that has checked out the release commit, installed a
pinned xc build, and provisioned the `release` signing key, use these steps.

```yaml
- name: Build release archive
  shell: bash
  run: |
    export SOURCE_DATE_EPOCH=$(git log -1 --format=%ct)
    version="$GITHUB_REF_NAME"
    mkdir -p release-output
    xc create "release-output/project-${version}.tar.zst" --git --prefix "project-${version}/" \
      --reproducible --verify --manifest --sign release
    cd release-output
    sha256sum -c SHA256SUMS
- uses: actions/upload-artifact@v4
  with:
    name: release-archive
    path: release-output/
```
