# Arch packages

`xxplorer-git` builds the newest main, `xxplorer` a release. Both install the file manager, its
thumbnail helper, Disk Usage, Disk Imager and the root helper that mounts shares (N16), with
`scripts/install-system.sh`. Neither is in the AUR yet.

**Try one** on Arch: `cd xxplorer-git && makepkg -si`. It takes a while and about 10 GB of disk.
`.github/workflows/xxplorer-arch.yml` does the same in an Arch container when these files change.

**The default file manager** stays what it was. To make xxplorer yours:
`xdg-mime default dev.xxplorer.Xxplorer.desktop inode/directory`.

**Publish** (needs the owner's AUR account):

1. For `xxplorer`, once the release is out: set `pkgver`, `pkgrel=1`, then run `updpkgsums`. The
   checksum in this repository is zeros until then, so that nothing unchecked can be built.
2. `makepkg --printsrcinfo > .SRCINFO`.
3. Copy `PKGBUILD` and `.SRCINFO` to `ssh://aur@aur.archlinux.org/NAME.git`, commit and push.
   `xxplorer-git` needs this again only when its `PKGBUILD` changes.
