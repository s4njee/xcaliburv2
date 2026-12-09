# Reproducible release archives

Build from the same tree and xc build, with a fixed time and a versioned
member-name prefix. Tar and ZIP support `--reproducible`. It removes
machine-specific ownership and timestamps, sorts paths, and normalizes modes
while keeping executable files executable. ZIP's DOS timestamp cannot encode
dates before 1980. Use an epoch on or after 1980 if the ZIP needs the exact time.

```sh
export SOURCE_DATE_EPOCH=$(git log -1 --format=%ct)
xc create project-1.2.0.tar.zst --git --prefix project-1.2.0/ --reproducible --verify --checksum
xc verify project-1.2.0.tar.zst
```

`--git` reads tracked files from the working tree, not the commit database. Use a
clean checkout and build generated release artifacts separately if they are not
tracked. Submodule working directories are not included by the parent repo.

For a GitHub Actions job that already checked out the release commit and installed
a pinned xc build, the packaging and artifact steps can be:

```yaml
- name: Build release archive
  shell: bash
  run: |
    export SOURCE_DATE_EPOCH=$(git log -1 --format=%ct)
    version="$GITHUB_REF_NAME"
    xc create "project-${version}.tar.zst" --git --prefix "project-${version}/" \
      --reproducible --verify --checksum
- uses: actions/upload-artifact@v4
  with:
    name: release-archive
    path: |
      project-*.tar.zst
      project-*.tar.zst.sha256
```
