# Share backlog — NFS and SMB as first-class Connect to Server mounts

Connect to Server (Ctrl+Shift+K) should mount NFS and SMB shares as well as Finder's Go ▸
Connect to Server (⌘K) does. That means typed addresses in every common form, favourite and
recent servers, a share picker, saved passwords, a clean disconnect, and recovery when a server
drops. Copies onto a share must be as safe as local ones. SFTP stays as it is (plan M6); this
backlog adds nothing for AFP, FTP, WebDAV or VNC.

"Today" was checked against the code on 2026-12-02 (`f03e6bb` plus the working tree). Each item
says what Finder does, what xxplorer does now, and when the item is done.

**Priorities** (the same as `docs/polish-backlog.md`)
- **P1:** the core Finder flow. Without these, NFS and SMB aren't first class. Finish before
  M7's "switch the default" step.
- **P2:** what makes it feel finished. Fold into M7/M8.
- **P3:** nice to have after 1.0.

## Where it stands today

- **SMB:**
  - Connect to Server takes `smb://server/share[/folder]` and mounts it through GIO and GVfs
    (`xx_sys::network::mount_smb`). xxplorer works on the FUSE path GVfs provides,
    `/run/user/$UID/gvfs/smb-share:server=…,share=…`.
  - A missing share name is an error ("Enter the SMB share name after the server").
  - Sign-in asks for user, domain and password only when the server wants them, offers guest
    when the server allows it, and saves the password only when "Remember this password" is
    ticked (N4, 2026-12-03). Prompts it can't answer are cancelled; an attempt gives up after
    25 s.
  - + in Connect to Server writes the password-free address to KDE's `user-places.xbel`, which
    Dolphin shares (N3, 2026-12-03; it was the "Save in Network" checkbox).
  - Tested against a loopback Samba (guest and password shares,
    `spikes/m6-network/RESULTS.md`) and on KWin (`scripts/e2e/m6-network.sh`). Never tested on
    the owner's NAS, `mars` (plan R6).
- **NFS:** Connect to Server mounts `nfs://` through GVfs, read-only in xxplorer, and lists a
  server's exports (N6, 2026-12-04). NFS mounts made elsewhere (fstab, autofs) appear under
  Network.
- **Both, once mounted:**
  - The sidebar lists `nfs`, `nfs4`, `cifs`, `smb3`, `smbfs` mounts and GVfs shares under
    Network (`xx_sys::mounts`), with labels such as "nas (smb)".
  - A dropped connection gets the B7 "disconnected" bar. Reconnect works only for addresses
    xxplorer knows (GVfs SMB and its own SFTP); fstab shares can only Retry.
  - Thumbnails are always off on network and FUSE mounts (`thumbnails.rs`
    `on_network_mount`).
  - Disconnect for GVfs shares and Unmount for fstab `user` shares (N8, 2026-12-03); before,
    `removal_label` offered it only for xxplorer's SFTP mounts.
  - The job engine publishes with `renameat2(RENAME_NOREPLACE)` and has no fallback
    (`xx_ops::tree::Dir::rename`). Whether GVfs's FUSE bridge, the kernel CIFS client and the
    NFS client accept that flag is untested; a copy onto a share may fail at the last step.
- **Installed on the owner's machine** (2026-12-02): `gvfs-smb`, `gvfs-nfs` (libnfs 7.0.2),
  `smbclient`, `cifs-utils`, `nfs-utils`, `kio-extras`, `kio-fuse`, `avahi`. Not installed:
  `wsdd`, GVfs's DNS-SD backend.

## Finder parity at a glance

| Finder | xxplorer today | Item |
|---|---|---|
| ⌘K opens Connect to Server | Ctrl+Shift+K and the sidebar's "Connect to Server…" | — |
| `smb://` and `nfs://` addresses, with user, domain, port and IPv6 forms; a bare server name means SMB | `smb://server/share` only; `nfs://` refused | N1, N6 |
| Shares picker when the address names no share | Error | N2 |
| Favourite Servers list (+ / −) in the dialog | Done: Favourites are the network places in `user-places.xbel` | N3 |
| Recent Servers (clock menu in the dialog) | Done: last 10, Clear Recent | N3 |
| Connect as Guest / Registered User; "Remember this password in my keychain" | Done: Remember keeps it through GVfs in the Secret Service | N4 |
| Kerberos single sign-on for SMB | Not tried | N11 |
| Mounted share in the sidebar with an eject button; ⌘E | Done: eject button, Disconnect, Ctrl+E | N8 |
| Network browser: servers found on the LAN, "Connected as …", Connect As…, Disconnect | None (polish B23) | N13, N14 |
| Get Info shows the server address and protocol | Plain folder info | N12 |
| Reconnects after sleep or a network change; "Server connections interrupted" alert | B7 bar; Reconnect for known addresses | N9 |
| Opening `smb://` links from other apps | Not registered | N10 |
| Mounting at login (a share in Login Items); an alias remounts its server | Saved places don't remount | N15 |
| Copies onto shares behave like local copies | Unverified on SMB and NFS | N5 |

## Ground rules for every item

- **No root by default.** The default path mounts as the user, without a password prompt for
  the admin. Kernel mounts that need privilege go through the polkit helper that plan M8
  introduces for admin mode, never `sudo` or `pkexec` from the UI.
- **Secrets:**
  - Never on argv, in the environment, in logs, in `Locations`, in `user-places.xbel` or in
    `config.toml`.
  - Stored only in the Secret Service (KWallet answers it on Plasma), and only when the user
    ticks "Remember". Passed to a mount helper only on stdin or a 0600 file in
    `$XDG_RUNTIME_DIR` that is removed after the mount.
  - Tests check `/proc/<pid>/cmdline` and `environ` of every child, as plan-extract's
    `the_password_never_reaches_a_command_line` does.
- **Never block the UI.** Probing, mounting, listing shares and unmounting run off the UI
  thread with a timeout and a Cancel. A dead server must not freeze any window, including the
  sidebar and thumbnails.
- **Headless first.** Address parsing, URL forms, server history, mount-option building and
  error mapping live in `xx-sys` or `xx-core` with unit tests. Only `xx-ui` touches GPUI.
- **Design first.** The dialog's new parts (server list, share picker, sign-in sheet, network
  browser header) are drawn in `design/ConnectToServer.dc.html` before they are built (N0).
- **Data safety beats speed** (plan §6.5). A backend is used for writes only after N5 passes on
  it.
- **Share state with Dolphin** where KDE keeps it: places in `user-places.xbel`, passwords in
  KWallet's Secret Service, so a server saved in one app shows in the other.
- **How to verify:**
  - SMB: the loopback Samba fixture (`spikes/m6-network/loopback.sh`) on a private bus.
  - NFS: a loopback server needs a new fixture. Kernel `nfsd` needs root, so the fixture is a
    userspace server on a high port (unfs3 or nfs-ganesha, chosen in N0), or a disposable VM.
  - Real input: `scripts/e2e/*.sh` on a private labwc; a short owner-approved run on KWin for
    the launcher, notifications and suspend.
  - Real servers: the owner's NAS, `mars`, for both protocols.

## P0 — decide before building

**N0 · Backend spike and dialog design.** — **Done 2026-12-02**
([`spikes/shares/RESULTS.md`](../../../xxplorer/spikes/shares/RESULTS.md)), except a run on `mars` over the LAN
and server-drop tests for the kernel clients.
- Finder: one client per protocol, built into the kernel. Mounts land in `/Volumes/‹share›`.
- Today: SMB through GVfs only; NFS not mountable.
- The choices:
  - **SMB through GVfs** (today): no root; libsmbclient in userspace behind a FUSE bridge.
    Slower for large copies; `fsync`, inode numbers and `RENAME_NOREPLACE` behaviour unknown.
  - **SMB through the kernel** (`mount.cifs`): fast, real POSIX semantics, SMB3 encryption,
    multiuser and Kerberos. Needs privilege (the M8 polkit helper, or `systemd-mount` with
    polkit). Takes the password from a credentials file, never argv.
  - **NFS through GVfs** (`gvfsd-nfs`, libnfs): no root. Uses the caller's uid (AUTH_SYS) and
    an unprivileged source port, so exports without `insecure` refuse it. Which NFS versions
    libnfs 7 offers through GVfs needs checking.
  - **NFS through the kernel** (`mount.nfs`): NFSv4.2, `sec=krb5*`, the normal client. Needs
    the same polkit helper.
- Done when:
  - `spikes/shares/RESULTS.md` records, for each of the four, against the loopback servers and
    `mars`:
    - throughput for one large file and for many small files;
    - `fsync`, inode stability across rename, `RENAME_NOREPLACE`, `O_EXCL`, xattrs;
    - what a pulled cable does to an open listing and to a running copy.
  - A §11 decision picks the default backend per protocol and when the other is offered.
    Expected outcome: GVfs by default for both, because it needs no root. The kernel client
    becomes an opt-in "fast mount" (N16) once the M8 helper exists.
  - `design/ConnectToServer.dc.html` draws the dialog with its server list, the share picker,
    the sign-in sheet and the Network browser header, using mkit components and tokens.
- Outcome so far:
  - The design is drawn (`design/ConnectToServer.dc.html`: dialog, recent servers, sign-in,
    share picker, sidebar and server bars).
  - **GVfs SMB** passes `RENAME_NOREPLACE` and fails a request after about 20 s when the
    server stops answering. It has no chmod, symlinks, xattrs or real `fsync`, and Windows name
    rules apply. The job engine's copy fails on it today (chmod ENOTSUP) and leaves its staging
    folder behind.
  - **GVfs NFS** is NFSv3 only. Opening an existing file for writing without truncating it hangs
    the whole mount. A server that stops answering blocks callers in uninterruptible sleep with
    no timeout. `fsync` does nothing, and small files are slow (60 creates/s). The copy fails
    on its symlink step.
  - **Kernel NFS 4.2** passes everything that matters (real `fsync`, symlinks, xattrs, hard
    links, byte-exact names) except one thing: `RENAME_NOREPLACE` onto a new name gives EINVAL,
    so the engine's publish fails there. **Kernel CIFS** passes except chmod (ignored) and
    symlinks (they need `mfsymlinks`). It is 4–5× faster than GVfs SMB on small files.
  - Decision: NFS mounts through the kernel client via a mount-only polkit helper (N16, moved
    forward), and through GVfs read-only until that helper exists. SMB stays on GVfs until the
    helper exists, then moves to kernel CIFS with `mfsymlinks`, with GVfs as the fallback.

## P1 — the core flow

**N1 · Every SMB address form.** — **Done 2026-12-02.** `Server::parse_typed` takes every
form below. Until N2, an address without a share asks for one ("Enter a share after the server,
as in smb://nas/share"). Tests: unit tests in `xx-sys/src/network.rs`; against loopback Samba,
`smb_address_password_signs_in_once` (`WORKGROUP;user:password@…`) and
`smb_bare_address_means_smb` in `xx-sys/tests/network_mounts.rs` (run by
`spikes/m6-network/loopback.sh`).
- Finder: accepts `smb://server`, `smb://server/share/path`, `smb://user@server/share`,
  `smb://DOMAIN;user@server/share`, `smb://server:445/share`, IPv6 in brackets, and a bare
  `server` or IP as SMB. A password in the URL is accepted but not stored.
- Today: `smb://server/share[/folder]` only. A share name is required.
- Done when:
  - `xx_sys::network::Server::parse` takes all the forms above, plus `cifs://` as an alias and
    Windows-style `\\server\share\folder`. A user or domain in the address fills the sign-in
    sheet. A password in a typed URL is used once and dropped, never echoed or saved.
  - Percent-encoding, spaces and non-UTF-8 share names round-trip (unit tests).
  - The saved place and the history keep the address without a password.

**N2 · Share picker.** — **SMB done 2026-12-02.** `xx_sys::network::list_smb_shares` lists a
server's shares through GVfs's SMB browser, signing in like a mount, and removes its browse mount
again. Connect to Server on `smb://server` opens the picker (`shell/network.rs` `SharePicker`).
It shows a checkbox per share (one share starts ticked), "Show hidden shares" for `$` shares, and
"Or type a share name". Connect mounts each chosen share with the credentials that listed them
and opens the first; failures are named in the status line, and a share that wants its own
sign-in gets the sheet. Share comments aren't shown, because GVfs doesn't expose them. Tests:
`smb_lists_a_servers_shares` (loopback Samba) and `scripts/e2e/share-picker.sh` (private labwc).
The NFS export list moves to N6, where NFS mounting arrives.
- Finder: an address without a share signs in, then asks "Select the volumes you want to mount
  on ‹server›" from a list; several can be chosen.
- Today: the address must name the share.
- Done when:
  - An `smb://server` address lists the server's shares (GIO enumerate on `smb://server/`,
    hiding `IPC$` and admin shares ending in `$` unless asked) after sign-in.
  - An `nfs://server` address lists the exports (the `MOUNT` protocol's export list, as
    `showmount -e` shows; restricted to what the client may mount where the server says).
  - A sheet lists them with a checkbox each; Connect mounts every chosen one and opens the
    first. Listing errors (SMB1-only servers, a firewall on `mountd`) say what failed and still
    allow typing a share name.

**N3 · Favourite and recent servers.** — **Done 2026-12-03.** Connect to Server is its own form
(`shell/network.rs` `ConnectForm`, per `design/ConnectToServer.dc.html` ① and ②): the address
field with a clock button for Recent servers (newest first, Clear Recent), + to add the typed
address to Favourites, and the Favourites list with − to remove the highlighted one. Favourites
are the network places in `user-places.xbel`, so the sidebar and Dolphin follow. The old "Save in
Network" checkbox is gone; + does that job. Recent is `xx_core::servers` (the last 10 addresses
that mounted, in `$XDG_STATE_HOME/xxplorer/servers`; an address with a password is never written).
Typing filters both lists; Up and Down highlight a favourite, a double click or Enter connects to
the highlighted one, else to the typed address. Browse… and Options from the design wait for
N13 and N16/N17. Tests: `xx_core::servers` unit tests and `scripts/e2e/share-n3-n4-n8.sh`.
- Finder: the dialog's Favourite Servers list, with + and − buttons and double-click to
  connect; a clock menu of recent servers; Apple menu ▸ Recent Items ▸ Servers.
- Today: "Save in Network" adds a sidebar place. The dialog has no list and keeps no history.
- Done when:
  - The dialog shows Favourites, which are the network places in `user-places.xbel` (so
    Dolphin's and xxplorer's are the same list), and adding or removing one there updates the
    sidebar.
  - The address field remembers the last 10 servers that mounted (newest first) in
    `~/.local/state/xxplorer/servers` (no passwords), with Clear Recent.
  - Typing filters both lists; Enter connects to the highlighted one.

**N4 · Sign-in sheet and saved passwords.** — **Done 2026-12-03**, except sharing with
Dolphin (below). The sheet (`SignIn`, design ③) has Guest / Registered user as a segmented
control when the server allows guests, Name, Domain (SMB only, WORKGROUP by default), Password
and "Remember this password" (ticked by default, shown only when GVfs reports a Secret Service).
Remember sets `PasswordSave::Permanently` on the GIO mount operation, so GVfs stores the password
in the Secret Service under its own attributes once the mount succeeds, and finds it on the next
mount without asking; xxplorer never stores it itself. A wrong password brings the sheet back with
the name kept and "The name or password is incorrect." (GVfs asks again in the same attempt;
`Authentication::failed`). A remembered password that stops working fails the same way, and
Remember on the next try replaces it. **Not shared with Dolphin:** KIO's smb worker keeps
passwords in KWallet's own folder, not under GVfs's Secret Service attributes, so a password
remembered in one isn't found by the other. SFTP shows the same sheet without Remember (xxplorer's
SFTP client signs in with keys and the agent). Tests on the loopback Samba
(`spikes/m6-network/loopback.sh`, which now runs a private gnome-keyring whose files stay in
the fixture folder): `smb_a_refused_password_says_so`,
`smb_remembered_password_mounts_without_asking_then_disconnects` and
`smb_the_password_never_reaches_a_command_line` (scans every process's `cmdline` and `environ`
during the mount and after it, while GVfs's helper is alive); and the GUI flow in
`scripts/e2e/share-n3-n4-n8.sh`.
- Finder: "Connect As: Guest / Registered User", Name, Password and "Remember this password in
  my keychain". A remembered server mounts without asking. A wrong password shakes the sheet
  and keeps the name.
- Today: Username, Domain, Password and a "Connect as guest" checkbox; the password is never
  saved; a wrong password closes the sheet with an error.
- Done when:
  - The sheet follows the N0 design: Guest / Registered user as a segmented choice, the domain
    field only for SMB, and "Remember this password".
  - "Remember" stores the password in the Secret Service under the attributes GVfs uses
    (`server`, `user`, `domain`, `protocol`), so GVfs, Dolphin and xxplorer find the same
    entry. The next mount uses it without a prompt.
  - A wrong password keeps the sheet open with the name filled in and says so. A remembered
    password that stops working asks again and replaces it.
  - A test reads every child's `cmdline` and `environ` during a mount and never finds the
    password.

**N5 · Copies onto shares are as safe as local ones.** — **Done 2026-12-02**, shown on all
four backends (`spikes/shares/RESULTS.md` "After N5"). Kernel NFS publishes by hard link and by
claim. A chmod that succeeds without effect (kernel CIFS) counts as "permissions not kept", and
a GVfs destination is journaled as one whose `fsync` does nothing; its job card says "the share
can't confirm it's on disk".
- Finder: copies onto SMB and NFS work like local copies; a dropped server fails the copy with
  an error, not a half-written file under the final name.
- Today (N0): the copy fails on all four backends. Kernel NFS refuses `RENAME_NOREPLACE`
  onto a new name (EINVAL), which is exactly the publish step. Kernel CIFS has no symlinks
  without `mfsymlinks`. `RENAME_NOREPLACE` works through GVfs for both protocols, but the copy
  fails before it gets there. On GVfs SMB, `fchmod` of the staged file gets ENOTSUP and the job fails.
  On GVfs NFS, `symlinkat` gets ENOENT even though the link was made. Both leave the
  `.xxpart-job-*` staging folder, because clean-up starts with `fchmod 0700`. `fsync` does
  nothing through GVfs, and mtimes have one-second granularity. SFTP passed the same contract
  in M6.
- Done when:
  - Where `RENAME_NOREPLACE` gives EINVAL (kernel NFS), files publish as `link(staged,
    final)` then `unlink(staged)`; hard links are atomic on the server and give EEXIST when
    the name is taken. Folders claim the final name with `mkdir` and `rename` the staged folder
    over that empty claim. The engine detects this per mount on first use and records it in
    the job. It never falls back to a plain rename that could overwrite.
  - A destination without modes (chmod ENOTSUP) still gets the data, and the job reports once
    that permissions weren't kept. A destination without symlinks fails just those items, with
    "Links can't be created on this share". Staging clean-up doesn't depend on chmod.
  - Case-only clashes count as conflicts on case-insensitive shares. EINVAL, ENOENT and ENOSPC
    from names Windows rules refuse become "This name can't be used on the share".
  - Timestamp comparisons (conflict details, re-checks before acting, `xx_du::verify`) allow
    one second on shares. (Checked in N5: every comparison is between two reads of the same
    filesystem, and the conflict dialog only displays the time, so nothing needed changing.)
  - Where `fsync` can't make data durable (GVfs), the journal records that the copy rests on
    the server's cache (`Plan.cached_writes`, found through `/proc/self/mountinfo`), and the
    finished job card says so.
  - For each backend N0 keeps, the `xx-ops` primitives are tested on the loopback servers:
    staging, `fsync`, publish without replace, journal replay after a kill, undo.
  - Fault-injection tests (plan §6.5) cover a server that disappears mid-copy and mid-publish:
    the destination never holds a partial file under the final name, and the job can Retry
    after Reconnect.

**N6 · Mount NFS from Connect to Server.** — **Done 2026-12-04, read-only through GVfs** (the
owner's choice while the mount helper doesn't exist; the kernel client is N16). Connect to Server
takes `nfs://server[:port]/export[/folder]` (no name or password: the server decides by address;
GVfs finds the server's ports through its portmapper, so a port in the address is accepted and not
needed). `nfs://server` opens N2's picker with the server's exports, which xxplorer asks for
itself (`xx_sys::nfs`: the portmapper's GETPORT, then MOUNT's EXPORT, over TCP with a 10 s
deadline, as `showmount -e` does), because GVfs answers every failed NFS mount with "Mount point
does not exist". Asking first is also what words the errors: "Can't find a server called “nas”",
"No NFS server answers on “nas”", "“nas” isn't responding", "“nas” doesn't offer NFS version 3",
"“nas” doesn't export /data to this computer", and, when the export exists but GVfs's mount is
refused, "“nas” refused to share /data with this computer. Its allowed hosts may leave this
computer out, or it may need a privileged port (ask its admin to add `insecure` to the export)".
Every export is listed, whatever clients the server names for it: netgroups, networks and
wildcards are the server's to apply. **Read-only:** `xx_core::shares` marks every path in a GVfs
NFS mount (`…/gvfs/nfs:…`, lexically, so the check never waits on the server); the job engine
refuses copies, moves and links into it, moves and renames out of it, new folders, files and links,
Trash, Delete permanently and permission changes there before touching anything, and New Folder,
New File and Rename say so at once instead of asking for a name. The status bar shows a lock and
"Read-only"; the picker says NFS opens read-only. Copying off the share works. Saved NFS places
(+ in Connect to Server, `user-places.xbel`) show under Network and remount on click, and
Reconnect knows GVfs NFS mounts (`gvfs_address` reads `nfs:host=…,prefix=…`). Tests:
`xx_sys::nfs` (a fake portmapper and MOUNT service: lists with groups, fragmented replies, no
MOUNT service, refused and foreign replies, nobody listening, a silent server, unknown names,
export matching, truncated lists), `nfs_addresses_name_an_export_and_a_folder`, `gvfs_addresses`,
`xx_core::shares`, `nothing_is_written_to_a_gvfs_nfs_share` (`xx-ops`), and
`scripts/e2e/share-nfs.sh` (the spike's userspace NFS server, now with a named export, in a
private user and network namespace).
- Finder: `nfs://server/export/path` mounts with no sign-in; the share appears like any other.
- Today: refused.
- Done when:
  - `nfs://server/export[/path]` and `nfs://server:port/export` mount through the N0 backend,
    with N2's export list for `nfs://server`. Per N0 that is the kernel client (NFSv4.2, falling
    back to v3) through the mount helper. GVfs's NFSv3 mount is the read-only fallback while
    the helper is missing; it can't be written through safely (N0 findings 4 and 5).
  - Errors are worded for people: "The server doesn't export /data to this computer",
    "Permission denied by the server (root_squash or the export's allowed hosts)", "The server
    needs a privileged port; ask its admin to add `insecure`, or use the fast mount" (N16).
  - A saved NFS place appears in Network and remounts on click, as SMB places do.

**N7 · Friendly names for mounted shares.** — **Done 2026-12-04.** Inside a share, the header's
breadcrumb and the status bar's path start at the share by its name ("media on nas", with a globe
in the header), and the tab and window title at its root are that name ("media on nas — xxplorer";
deeper folders are titled by their own name, as elsewhere). The name comes from the GVfs mount
(`xx_sys::mounts::gvfs_share_root`, so `smb-share:server=nas,share=media` and
`smb-share:server=mars,share=media` stay "media on nas" and "media on mars"), from xxplorer's SFTP
mounts (the host), and for NFS from the address typed: GVfs mounts the export, which may be a
folder above the one asked for (`nfs://nas/mnt/raid6/temp` mounts `/mnt/raid6`), so the folder
that opened is "temp on nas". The folder's real path is unchanged everywhere else: Copy path,
Copy location, the location field and `Locations`. Properties still shows the real path. Tests:
`gvfs_share_roots_are_named_for_people` and the GPUI test `shares_are_named_for_people`.
- Finder: a share mounts at `/Volumes/‹share›` and shows as its share name everywhere.
- Today: the sidebar label is "nas (smb)", but the path bar, window title and Properties show
  `/run/user/1000/gvfs/smb-share:server=nas,share=media/…`.
- Done when: the path bar starts at "media on nas", the window title is "‹folder› — xxplorer"
  as elsewhere, and Copy path still copies the real local path. Two shares with the same name
  on different servers stay distinguishable.

**N8 · Disconnect.** — **Done 2026-12-03.** Every GVfs share has the eject button and
Disconnect in its menu (`xx_sys::network::unmount_gvfs`), and fstab NFS or CIFS mounts with
`user` or `users` show Unmount (`xx_sys::mounts::user_unmountable`, then `umount` as the user);
other fstab and autofs mounts offer nothing. Ctrl+E (Finder's ⌘E; free in the Dolphin preset,
unbound in the Explorer preset, where it is search) ejects, unmounts or disconnects whatever holds
the current folder, finding a just-mounted GVfs share from its path when the volume list hasn't
caught up yet. Before anything is removed, every tab in every window inside it moves to the
nearest local folder above it (Home for shares under the runtime folder), and running jobs that
read from or write to it are asked about: "Cancel the job" (it stops and can be retried from its
card) or "Keep connected". GVfs itself unmounts under open files, so Disconnect refuses while
another program holds a file or its working folder there, and names it, as for drives. Tests:
`fstab_user_mounts_can_be_unmounted`, `a_gvfs_share_is_found_from_its_path`,
`shares_offer_disconnect_or_unmount`, the loopback disconnect-while-busy check, and Ctrl+E in
`scripts/e2e/share-n3-n4-n8.sh`.
- Finder: an eject button beside every mounted server in the sidebar, ⌘E, and Disconnect in
  the server's header bar. A busy share says which app is using it.
- Today: Disconnect only for xxplorer's SFTP mounts; nothing for SMB or NFS.
- Done when:
  - Every SMB and NFS share xxplorer or GVfs mounted has an eject button and a Disconnect menu
    item, and a shortcut (Finder's ⌘E; the key is chosen against the Dolphin keymap preset)
    disconnects the share holding the current folder.
  - Tabs inside it move to the nearest local folder first, and any open job on it is asked
    about (Cancel the job / Keep connected).
  - "Busy" errors name the processes holding files open, as Dolphin's unmount does.
  - fstab and autofs NFS mounts show Unmount only where the user may unmount them (`user` or
    `users` in fstab).

**N9 · Dropped and recovered connections.** — **Done 2026-12-04**, except the automatic remount
after resume, which is built and unit-tested but not yet seen on a real suspend. A folder on a
share (a GVfs share, xxplorer's SFTP mounts, or a network filesystem in the mount table) is listed
on a thread of its own, never the shared pool, and its free space is asked with a 5 s deadline
(`xx_core::worker::within`: the thread is abandoned, never joined). Watching the folder no longer
waits either: `xx_watch::DirWatcher` adds inotify watches on a thread of its own (adding one looks
the folder up, which blocks on a paused server), newest request first. If the listing is still
waiting after 15 s, the folder's bar says "“nas” isn't responding. xxplorer keeps trying." with
Disconnect (Dismiss keeps trying), and one desktop notification per server says "nas isn't
responding" with Disconnect and Keep trying (`xx_sys::notifications::notify_and_wait`); the
server can be announced again once a listing on it has finished. Disconnect moves tabs out first
and unmounts as N8 does. After logind's `PrepareForSleep(false)` or NetworkManager's
`StateChanged` to connected (`xx_sys::wake`, on the system bus), every pane on a share waits 3 s,
lists the folder with a 5 s deadline, mounts it again without asking if it doesn't answer (GVfs
finds a remembered password, or the share takes guests; one that wants a sign-in gets B7's bar
and Reconnect), then reloads in place. `.fuse_hidden…` and `.nfs…` names followed by hex digits
are never listed (`xx_core::hidden::share_placeholder`). Not covered: thumbnails are already off
on network mounts, and Properties' own reads still run on the shared pool. Tests:
`xx_core::worker`, `set_dirs_never_waits`, `share_placeholders_never_show`,
`answers_are_read_from_their_signals`, `resume_and_reconnection_wake_shares`, and the paused-server
step of `scripts/e2e/share-nfs.sh` (SIGSTOP the server, open an uncached folder: the bar after
15 s, and Alt+Home still goes home).
- Finder: reconnects on its own after sleep or a network change. When a server stays
  unreachable it shows "Server connections interrupted" with Disconnect, and the Finder stays
  usable.
- Today: B7's bar with Reconnect for GVfs SMB and SFTP; fstab shares can only Retry. No
  automatic reconnect.
- Done when:
  - After resume (logind `PrepareForSleep`) or a NetworkManager connectivity change, shares
    that were mounted are checked in the background and remounted without asking if they have
    remembered or guest credentials. Open tabs reload in place.
  - A share that stays unreachable for 15 s shows one notification per server: "nas isn't
    responding" with Disconnect and Keep trying. No window waits on it.
  - Every filesystem call on a network mount from the UI side (listing, `statx` for the
    sidebar's free space, thumbnails, Properties) runs on a worker with a deadline, so a hung
    NFS hard mount can't stall a window. N0 showed a GVfs NFS call to a paused server sitting
    in uninterruptible sleep for 11 minutes, deaf to SIGTERM. A worker past its deadline is
    abandoned, never joined. Tested by pausing the loopback server (`fixture.sh drop-nfs`).
  - Listings hide `.fuse_hidden*` (FUSE) and `.nfs*` (kernel NFS) entries, which appear while a
    deleted file is still open.

**N10 · Open `smb://` and `nfs://` links from anywhere.** — **Done 2026-12-04.**
`dev.xxplorer.Xxplorer.desktop` lists `x-scheme-handler/smb` and `x-scheme-handler/nfs`.
`xxplorer smb://…` (also `cifs://`, `nfs://`, `sftp://`) runs Connect to Server with the address in
the most recent window, or a new one at Home; a second launch hands it to the running instance
through the new `Connect` call on `dev.xxplorer.Xxplorer1`, and server addresses given to `Open`
or FileManager1's `ShowFolders` connect too. `scripts/install-local.sh --default` makes xxplorer
the default for those two schemes alongside `inode/directory`, and `--uninstall` removes exactly
those lines. Listing the schemes in the `.desktop` file makes xxplorer a candidate without
`--default`; Plasma keeps an existing choice. Tests: `server_addresses_become_connects`, the
handoff steps of `scripts/e2e/share-nfs.sh`, and `scripts/e2e/scheme-handlers.sh` (the installer
run on a copy with HOME and the XDG folders in a temporary folder; it checks the owner's
`mimeapps.list` is unchanged).
- Finder: `open smb://nas/share` and links in other apps mount the share and open a window.
- Today: xxplorer isn't registered for those schemes.
- Done when:
  - `dev.xxplorer.Xxplorer.desktop` lists `x-scheme-handler/smb` and `x-scheme-handler/nfs`.
    `xxplorer smb://…` (and the single-instance handoff) runs Connect with that address.
  - `scripts/install-local.sh --default` sets those handlers only with `--default`, and
    `--uninstall` removes them.
  - The owner's real `mimeapps.list` is never touched in tests (AGENTS.md).

## P2 — finished

**N11 · Kerberos single sign-on.**
- Finder: SMB uses an existing Kerberos ticket without asking.
- Today: not tried.
- Done when: with a valid ticket (`klist`), SMB mounts without a prompt through GVfs or
  `sec=krb5` on the kernel path; NFS with `sec=krb5*` mounts on the kernel path. Sign-in falls
  back to the password sheet when the ticket is missing or expired. Tested against a loopback
  KDC.

**N12 · Properties for a share.**
- Finder: Get Info on a mounted server shows its address ("Server: smb://nas/media"),
  capacity and free space.
- Today: Properties treats it as a folder.
- Done when: Properties on a share root (and its sidebar entry) shows the address, protocol and
  version where known (SMB 3.1.1, NFS 4.2), the user it's connected as, the backend (GVfs or
  kernel), capacity and free space. A Copy address button copies the password-free URL.

**N13 · Network browser.**
- Finder: the sidebar's Network lists SMB servers found on the LAN. Opening one shows its
  shares, "Connected as: Guest" and Connect As….
- Today: none (polish B23).
- Done when:
  - Network ▸ Browse lists servers from mDNS/DNS-SD (`_smb._tcp`, `_nfs._tcp` through Avahi)
    and WS-Discovery (Windows hosts). It updates live and never blocks on a slow host.
  - Opening a server shows its shares (N2's listing) as folders. Opening one mounts it.
  - B23 in `docs/polish-backlog.md` points here.

**N14 · Connect As… and the server header.**
- Finder: a server's window has a header "Connected as: ‹user›" with Connect As… (sign in as
  someone else) and Disconnect.
- Today: none.
- Done when: browsing a server or a mounted share's root shows that header (an mkit
  `InlineAlert`-style bar per the N0 design). Connect As… unmounts and opens N4's sheet with
  the other user; Disconnect is N8.

**N15 · Mount at login and remount on demand.**
- Finder: a share in Login Items mounts at login; opening an alias to a file on a server
  remounts it.
- Today: saved places don't remount by themselves; opening one that isn't mounted runs
  Connect.
- Done when:
  - A favourite server can be marked "Connect at login". An autostart entry runs
    `xxplorer --connect-saved` in the background (no window), using remembered credentials,
    with one notification for any that fail.
  - Opening a recent file, bookmark or `Locations` path under an unmounted share's friendly
    path (N7) remounts it first.

**N16 · Fast mount through the kernel.**
- Finder: always uses its kernel clients.
- Today: none.
- Done when (the mount helper is the first piece of M8's polkit work, moved forward by N0):
  - Connect to Server's Options offers "Use the kernel client (faster, needs admin)" per
    server. The helper accepts only `cifs`/`smb3`/`nfs`/`nfs4` mounts under
    `/run/media/$USER/net/…`, with options from a fixed allow-list (`vers`, `sec`, `seal`,
    `ro`, `uid`, `gid`, `file_mode`, `dir_mode`, `soft`, `timeo`, `retrans`, `mfsymlinks`;
    `nosuid` and `nodev` always set), and the password from a credentials file. N0 moved this
    forward: it is how NFS gets written to, so it is P1 for NFS (N6) and P2 for SMB.
  - Unmount goes through the same helper. N5's tests pass on both kernel clients before writes
    are allowed.

## P3 — later

**N17 · Advanced options.**
- Finder: none in the UI; `/etc/nsmb.conf` and `/etc/nfs.conf` hold signing, encryption and
  protocol versions.
- Done when: an Options disclosure in the dialog sets, per saved server: read-only, SMB minimum
  version and require encryption, NFS version, and soft or hard mounts with a timeout (kernel
  path). They are stored in xxplorer's own metadata block in `user-places.xbel`, after checking
  that Dolphin keeps blocks it doesn't know when it rewrites the file.

**N18 · Thumbnails and previews on shares.**
- Finder: shows thumbnails on network volumes.
- Today: always off on network and FUSE mounts.
- Done when: settings S26's `[previews] remote` and `remote_limit_mb` exist and apply to SMB and
  NFS shares, with reads cancelled when the share drops (N9). The out-of-date "Today" line in
  S26 ("Remote mounts are treated like local ones") is corrected.

**N19 · Disk Usage on shares.**
- Finder: n/a (Finder's storage view is local only).
- Done when: Analyze on a share warns before scanning a network filesystem, scans with a
  lower thread count, and its cache key includes the server address so a remounted share
  finds its saved scan.

## What this doesn't cover

- AFP, FTP, WebDAV and VNC addresses (Finder's other Connect to Server schemes).
- Sharing local folders over SMB or NFS (Dolphin's Share tab, KDE's Samba sharing).
- Mounting as another local user, or system-wide shares in `/etc/fstab` editing.
