# Spike D7: remote folders on a Mac without a kernel extension

Run 2026-12-15 on the MacBook Pro (macOS 26.6.2, Apple silicon, Xcode 27.2), over ssh from
freya. Question (backlog-mac D7, MAC-N5): how can xxplorer's SFTP folders, and since
2026-12-15 its `xs://` folders, work on a Mac, where there is no FUSE? Two candidates: an FSKit
module, and a small NFS server inside xxplorer that the Mac mounts over loopback.

**Verdict: the loopback NFS server.** It mounts as a normal user in 35 ms, with no dialog and
no extension to enable, and a dead server fails calls in seconds instead of hanging. FSKit can
do network file systems on macOS 26, but here it needs a provisioning profile this machine
doesn't have, a switch the user flips in System Settings, and a sandbox that keeps the module
away from `~/.ssh` and the ssh agent. Revisit FSKit once MAC-P4 (Developer ID) lands.

## A. Loopback NFS

The server is `spikes/shares/nfs-server` (a userspace NFSv3 server on `nessie-nfsserve` 0.4.4,
mirroring one folder), built on the Mac from vendored crates. The mount:

    mount_nfs -o vers=3,tcp,port=P,mountport=P,nolocks,locallocks,nobrowse,soft,intr,timeo=10,retrans=2 127.0.0.1:/ DIR

| Check | Result |
|---|---|
| Mount as a normal user (uid 501) onto a folder of one's own | **works**, 35 ms; `mount` says "mounted by sanjee"; no administrator, no dialog |
| `nobrowse` | the mount isn't listed in Finder's sidebar or on the desktop |
| `stat`, lookups, `df` | work (14 ms a `stat`; `df` shows the server's 1 TiB) |
| Reading, listing, writing from the ssh session | **refused, EPERM, before any request reaches the server.** The same happens on a read-only SMB guest mount of freya's share, so it is macOS's privacy protection for network volumes, which the ssh session doesn't have, and not the server. xxplorer.app gets the system's one-time "access files on a network volume" prompt instead, as it already does for SMB |
| Server paused (SIGSTOP) | `stat` fails with ETIMEDOUT after 10.2 s; works again in 14 ms once resumed |
| Server killed | `stat` fails with ETIMEDOUT after 6.8 s |
| Server restarted on the same port | the mount stays failed for a while (643 ms later still ETIMEDOUT): remount instead |
| `umount` with the server dead | works in 1.1 s; no `-f` needed |

For comparison, GVfs's NFS client on Linux blocked `ls` for 657 s with the server paused
(`spikes/shares/RESULTS.md`).

Not measured, because the ssh session can't read network volumes: throughput, small-file rates,
and how the Mac's NFS client treats the bridge's errors. Those need xxplorer.app, or an ssh
session with "Allow full disk access for remote users" turned on.

Notes for the build:
- `resvport` needs root, so the server must accept connections from unprivileged ports (it
  does; freya's kernel `nfsd` refuses them, which is why mounting freya's export failed here).
- A soft, read-only mount gets `deadtimeout=60`: macOS force-unmounts it 60 s after it stops
  answering. Stuck mounts can also raise the system's "Server connections interrupted" dialog;
  the server must live as long as its mounts, and xxplorer must unmount on quit and clean up
  stale mounts at launch.
- File ids must stay stable across renames, and writes need COMMIT (plain nfsserve 0.10 and
  0.11 lack it; `nessie-nfsserve` has it).
- The NFS side can be tested without the kernel: `nfs3_client` speaks NFSv3 to the server over
  TCP, so the bridge's tests run on Linux and over ssh without the privacy prompt.

## B. FSKit

| Check | Result |
|---|---|
| FSKit for network file systems | **yes** on macOS 26: `FSGenericURLResource` takes any URL, and `Info.plist`'s `FSSupportedSchemes` names the schemes (Apple's header uses `ssh` as its example) |
| Apple's own module | `com.apple.fskit.ftp.appex` ships with macOS 26: sandboxed, with `com.apple.developer.fskit.fsmodule`, `network.client` and `network.server` |
| Signing | the Mac has an "Apple Development" identity, but its provisioning profiles are free-team iOS profiles that expire after 7 days, and none carries the FSKit entitlement. A Mac profile with it needs Xcode's account UI |
| Enabling | the user turns each module on in System Settings → General → Login Items & Extensions → File System Extensions |
| ssh configuration | the module runs in its own sandboxed process: `~/.ssh/config`, `known_hosts`, keys and the agent socket are outside it unless the user grants them |
| Language | FSKit is an Objective-C/Swift API in an app extension; no `objc2-fs-kit` crate is cached |

Not tried: building a module. With a free team the profile would lapse weekly, so the answer
would not change until a Developer ID exists.
