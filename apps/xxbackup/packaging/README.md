# Packages

| | What | How |
|---|---|---|
| `xxbackup` | The command line and the service: static programs, systemd units, polkit policy, manuals, completions | `.deb`, `.rpm`, `.tar.gz`, Arch |
| `xxbackup-desktop` | The app and the tray icon | `.deb`, `.rpm`, Arch |
| `xxbackup-server` | An ssh server that only takes new backups | [server/](server/) |

Nothing here is published yet: there is no release with xxbackup, no package in the AUR and no image in a registry.

## Debian, Fedora and others

`scripts/package-linux.sh OUTPUT` builds the packages for the computer that it runs on. It needs `dpkg-deb`,
`rpmbuild`, `musl-gcc`, the Rust target `x86_64-unknown-linux-musl` or `aarch64-unknown-linux-musl`, and the two tools in
[tools.txt](tools.txt), from `cargo install --locked cargo-auditable@VERSION cargo-cyclonedx@VERSION`. The
[workflow](../../../.github/workflows/xxbackup-packages.yml) does it on Ubuntu 24.04, and keeps the files for two weeks.

- `xxbackup` runs on any distribution, and without one. The `.tar.gz` can be unpacked in `/`.
- `xxbackup-desktop` needs glibc 2.39 when it was built on Ubuntu 24.04, as Debian 13 and Fedora 40 have. It also needs a
  driver for Vulkan. `mesa-vulkan-drivers` can also draw without a graphics card.
- Packages turn no service on: `systemctl --user enable --now xxbackupd`, or without `--user` for the whole computer. An
  update restarts the service of the computer, whose backup goes on from its checkpoint. That of a user
  restarts with the next login.
- Removing a package leaves settings, repositories and the list of what ran.

`scripts/test-packages.sh OUTPUT` installs them on fresh systems in containers, makes a backup and restores it.

### Which libraries are in it

Each program has a list of its libraries and their versions in itself, also when it was installed from a package. So
`cargo audit bin /usr/bin/xxbackup` can say years later whether a known hole concerns it. The same as a file for other
tools is beside the packages, as `PROGRAM-VERSION-linux-ARCH.cdx.json` (a CycloneDX SBOM). `scripts/check-lists.py OUTPUT`
compares the two. Who has reviewed the libraries is in [supply-chain/](../supply-chain/README.md).

### Build them again and compare

The same commit gives the same bytes, wherever its folder is and whenever it is built. So anybody can check that a package
was made from this source:

```sh
git checkout COMMIT
apps/xxbackup/scripts/package-linux.sh /tmp/mine
sha256sum /tmp/mine/*
```

The tools must be the same: the Rust of `rust-toolchain.toml`, those of `tools.txt`, and the C compiler, musl, `rpmbuild` and `dpkg-deb` of the
same distribution, which is Ubuntu 24.04 for the packages of the workflow. The workflow builds twice, on two machines, and
fails if a byte differs. `scripts/test-reproducible.sh` does so on one computer. Packages for Arch are not compared.

## Arch

`xxbackup-git` builds the newest main, `xxbackup` a release. Both make two packages.

**Try one** on Arch: `cd arch/xxbackup-git && makepkg -si`.

**Publish** (needs the owner's AUR account): for `xxbackup`, set `pkgver` once a release has it, and run `updpkgsums`. The
checksum is zeros until then, so that nothing unchecked can be built. Then `makepkg --printsrcinfo > .SRCINFO`,
and push both files to `ssh://aur@aur.archlinux.org/NAME.git`.

## The server

The image needs a static `xxbackup`, such as that of the `.tar.gz`:

```sh
mkdir image
cp /usr/bin/xxbackup packaging/server/start.sh image/
docker build -t xxbackup-server -f packaging/server/Dockerfile image
docker run -d --name backups -p 2222:22 -v backups:/backups -v backup-keys:/etc/xxbackup-server xxbackup-server
```

It prints its host key when it starts (`docker logs backups`). Let each computer in with a line that says what it may do:

```sh
xxbackup --repo ssh://backup@server:2222//backups/laptop role print backup --ssh-key ~/.ssh/id_ed25519.pub |
    docker exec -i backups tee -a /etc/xxbackup-server/authorized_keys
```

`role print backup` lets it add and read, and delete nothing. Run `prune` with a key that has the role
`maintenance`, from a computer that you trust.
