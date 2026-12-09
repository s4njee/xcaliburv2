# Phone backlog — an iPhone in the sidebar, as close to Finder as Linux allows

Plug in an iPhone and it should appear in the sidebar the way it does in Finder:
- its name, with a phone glyph;
- its storage and battery;
- its photos, ready to import;
- the files apps share through "On My iPhone";
- a backup button.

After one setup over the cable, it should do the same over Wi-Fi. Android phones and anything
paired through KDE Connect get the same row with what they can offer. This backlog grows the
research.md Part 1 row "Phone in the sidebar". That row named only KDE Connect; the owner asked
to integrate iPhones as far as possible.

"Today" was checked against the code on 2026-12-03 (`f03e6bb` plus the working tree). No iPhone
was connected while writing this, so nothing below has been tried against a device. P0 is the
spike that does.

Each item gives:
- what Finder does, and what Windows (Apple Devices app, Phone Link) does where it differs;
- what xxplorer does now;
- when the item is done.

**Priorities** (the same as `docs/polish-backlog.md`)
- **P0:** decide before building.
- **P1:** the core: plug in, see it, browse it, import photos, move files to and from apps.
- **P2:** what makes it feel finished: Wi-Fi, backups, the phone's page, KDE Connect and
  Android.
- **P3:** after 1.0, or only if the research turns out better than expected.

## Where it stands today

- **xxplorer:**
  - No phone support. Plan §5 lists "MTP phones: later (via existing FUSE mount detection)",
    and polish B22 lists "Share ▸ KDE Connect Send to device".
  - Suppose something else mounts an iPhone through GVfs's AFC backend, giving
    `/run/user/$UID/gvfs/afc:host=<UDID>`. The sidebar then lists it under Network as
    "<UDID> (afc)" (`xx_sys::mounts::gvfs_label`), and its thumbnails are off because it's a
    FUSE mount (`xx_core::fs::on_network_mount`).
  - HEIC and HEVC thumbnails work on local disks through the external thumbnailers already
    registered (`glycin-heif`, `ffmpegthumbnailer`). The Gallery reads HEIC EXIF dates
    (`xx-gallery`).
- **Installed on the owner's machine** (checked 2026-12-03):
  - `libimobiledevice` 1.4.0, with 22 tools: `afcclient`, `idevicebackup2`,
    `idevicediagnostics`, `idevicename`, `idevicenotificationproxy`, `idevicepair`,
    `idevicescreenshot`, `idevicesyslog` and more.
  - `usbmuxd` 1.1.1 (socket-activated by udev; inactive with nothing plugged in).
  - `libplist` 2.7.0, `libimobiledevice-glue` 1.3.2.
  - `gvfs-afc` 1.62.0 and `kio-extras` 26.08.3 (Dolphin's `afc:/` worker).
  - `kdeconnect` 26.08.3, with no devices paired.
  - `libheif` 1.23.7 (`heif-convert`) and `ffmpeg`.
- **Not installed:** `ifuse`, `pymobiledevice3`, `netmuxd`, `rclone`, `icloudpd`, `gphoto2`.
- **Pairing:** `/var/lib/lockdown` holds one pairing record, so a device has trusted this
  computer before.

## What a Linux computer can reach on an iPhone (research, 2026-12)

| Channel | What it gives | Needs | State |
|---|---|---|---|
| **USB: usbmuxd → lockdownd** | Device info: name, model, iOS version, serial, storage (`com.apple.disk_usage`), battery (`com.apple.mobile.battery`); rename the phone; device events (`notification_proxy`) | The phone unlocked once and "Trust This Computer" tapped; pairing records kept by usbmuxd | Mature: libimobiledevice 1.4.0 (Oct 2025) |
| **AFC (Apple File Conduit)** | The media area: `DCIM/` (photos and videos as stored: HEIC, JPEG, MOV, AAE sidecars), `Downloads/`, `Books/`, `Recordings/`; read and write | Pairing | Mature; Dolphin (`afc:/`) and Nautilus (`gvfs-afc`) both use it |
| **house_arrest** | The `Documents/` of each app that shares files (`UIFileSharingEnabled`): what Finder's "Files" tab and iOS's "On My iPhone" show | Pairing; the app must opt in | Works; one open ifuse report of failures on newer iOS, so verify (P0) |
| **mobilebackup2** | Full local backups and restores, encrypted or not (`idevicebackup2`) | Pairing; restore needs Find My off | Mature |
| **Wi-Fi (`_apple-mobdev2._tcp`)** | Everything above, over the network, once "Show this iPhone when on Wi-Fi" is on | Set once over USB (lockdown `EnableWifiConnections`); a network-capable muxer | Unclear on Linux: `netmuxd` (root, Rust) and usbmuxd2 forks exist; upstream usbmuxd's state needs the spike |
| **iOS 17+ CoreDevice tunnel (RemoteXPC/RSD)** | Developer services only: screenshots, process list, logs, Instruments | Developer Mode; a tunnel (pymobiledevice3 builds one without root on iOS 17.4+) | Not needed for files, photos or backups |
| **Bluetooth: ANCS, MAP, PBAP, HFP** | Notifications (ANCS), reading and sending messages (MAP), contacts and call history (PBAP), calls (HFP), as Windows Phone Link does with an iPhone | A BLE bond; iPhone toggles "Show System Notifications" and message access; BlueZ 5.86+, one ANCS fix still patched downstream | Community projects only (ancs4linux forks, bluepost, Lime, iphonebridge, Tether); group chats lose their participants over MAP |
| **KDE Connect (iOS app)** | Send files and URLs to the computer, shared clipboard, media control | The app open on the phone: iOS gives it no background connection | No notifications, no SMS, no browsing the phone's files (Android's SFTP share has no iOS equivalent) |
| **AirDrop** | — | AWDL on specific Wi-Fi chips, and Apple's protocol | Not usable from Linux. Google's Quick Share ↔ AirDrop bridge (Pixel 10 from Nov 2025, more Android phones in 2026) doesn't reach Linux; rquickshare has deferred AirDrop |
| **iCloud Drive / Photos** | Cloud files and the photo library | rclone `iclouddrive` (v1.69+, tier 4; iCloud Photos read-only), icloudpd for Photos | Apple ID with 2FA; a 30-day trust token; Advanced Data Protection must be off for icloudpd, and is disputed for rclone |
| **EU DMA features (iOS 26.3+, EU only)** | Notification Forwarding to one third-party device; proximity pairing; the Wi-Fi Aware framework (worldwide, iOS 26) | An accessory or app built on Apple's frameworks | Watch: none of it is reachable by a Linux desktop yet |

**Libraries a Rust app can use:**
- **libimobiledevice:**
  - C, LGPL-2.1, already on the machine, and what Dolphin and Nautilus use underneath.
  - Can be linked dynamically, called through FFI, or driven through its tools.
- **`idevice`** (jkcoxson):
  - A pure-Rust crate that is actively maintained (0.1.6x on docs.rs).
  - Covers usbmuxd, lockdown and house_arrest, plus the iOS 17 CDTunnel/RSD path.
  - Its AFC coverage needs checking.
- **GVfs or KIO mounts:** using the existing FUSE paths, as SMB does today, avoids talking to
  the phone at all but inherits their speed and errors.

P0 picks one.

## Finder parity at a glance

| Finder (macOS) | Windows | xxplorer today | Item |
|---|---|---|---|
| A plugged-in iPhone appears in the sidebar under Locations, with an eject button | Apple Devices lists it; Explorer shows "Apple iPhone" with `DCIM` only | Nothing; a GVfs AFC mount shows as "<UDID> (afc)" | PH1 |
| "Trust" flow: "Unlock iPhone to continue", then "Trust" on the phone | Same | — | PH2 |
| The phone's page: name (editable), model, storage bar by category, iOS version, serial on click | Apple Devices: the same | — | PH9 |
| Photos: Image Capture / Photos import, "Import All New Items", delete after import | Photos app import, "Import new items" | — | PH4, PH13 |
| Files tab: apps that share documents; drag files in and out | Apple Devices: Files | — | PH5 |
| Back up all data to this Mac, encrypted; Manage Backups; Restore | Apple Devices: the same | — | PH8, PH14 |
| "Show this iPhone when on Wi-Fi" | Apple Devices: Wi-Fi sync after a cable setup | — | PH7 |
| AirDrop to and from the iPhone | Phone Link file sharing (Insider builds) | — | PH11 (LAN link), "Doesn't cover" |
| Sync music, films, books | Apple Devices | — | Doesn't cover |
| Notifications, messages, calls (Continuity) | Phone Link with iPhone (Bluetooth) | — | Doesn't cover (PH15 points elsewhere) |
| — (Android isn't Finder's) | Phone Link shows an Android phone in the navigation pane | MTP "later" | PH10, PH12 |

## Ground rules for every item

- **Data safety:**
  - Nothing on the phone is deleted or overwritten without the same confirmation a permanent
    delete gets, because an iPhone has no trash for files reached over AFC.
  - Copies off the phone go through the job engine, verified, with progress and cancel.
  - Photo import never touches the phone unless "delete after import" is chosen, which is P3.
- **Pairing is the phone's decision:**
  - xxplorer never pairs silently. It explains what to do on the phone ("Unlock your iPhone
    and tap Trust") and waits.
  - Pairing records stay where usbmuxd keeps them (`/var/lib/lockdown`); xxplorer never reads,
    copies or exports them.
  - "Forget this iPhone" removes the pairing only through the muxer.
- **Privileges:**
  - Nothing runs as root at runtime. usbmuxd is the distribution's socket-activated system
    service.
  - A missing piece (usbmuxd, a muxer for Wi-Fi) is named with the package to install, as
    Format does for `mkfs.ntfs`.
  - Backup and restore passwords go straight to the library and are never logged. Saving one
    is optional, through the Secret Service (P2).
- **Headless:**
  - Protocol use and parsing (plists, device info, the import ledger, backup manifests) live in
    a headless crate (`xx-phone`, or `xx_sys::phone` while small), tested with recorded
    responses.
  - The UI stays in `xx-ui`. E2E checks run against a fake device where possible.
  - A real-device run needs the owner's iPhone and approval, because it changes the phone's
    trusted computers.
- **Not a disk:**
  - The phone row never offers Format, Drive tools, Rename (label) or Trash.
  - "Eject" means "stop showing it and close its connections"; a USB iPhone needs no unmount
    to unplug safely.
- **Big folders:**
  - `DCIM` can hold 50,000 files in hundreds of `NNNAPPLE` folders.
  - Listing runs off the UI thread, streams like any large folder, and keeps the plan §8
    budgets.
- **Live Photos and edits:**
  - A Live Photo is `IMG_1234.HEIC` plus `IMG_1234.MOV`; an edit adds an `.AAE` sidecar or
    `IMG_E1234.HEIC`.
  - Import and selection keep these groups together.

## P0 — decide before building

**PH0 · Device spike (`spikes/phone/`, owner's iPhone).** — owner-approved, before any UI.
- Measure on the owner's iPhone, with the iOS version recorded:
  - the trust flow and its error states (locked, "Don't Trust", untrusted after an iOS reset);
  - lockdown keys for name, model, iOS, storage by category and battery;
  - the AFC media root and `DCIM` layout: file types, Live Photo pairs, AAE files, and
    whether "Transfer to Mac or PC: Automatic / Keep Originals" changes anything over AFC (it
    is documented for PTP);
  - which apps share documents over house_arrest, and whether house_arrest works on this iOS;
  - listing and copy speed for 1,000 photos;
  - what a cancelled copy leaves behind;
  - what happens when the phone locks mid-copy.
- Compare the three stacks on the same tasks: libimobiledevice through FFI, the `idevice`
  crate, and GVfs `afc:` FUSE paths. Also try whether a muxer on this machine can see the
  phone over Wi-Fi (upstream usbmuxd, `netmuxd`).
- Done when: `spikes/phone/RESULTS.md` records each measurement and picks a stack for files
  and one for device services (they may differ). It also notes what needs root or extra
  packages. A plan §11 row records the decision.

**PH0b · Where phones sit in the sidebar.**
- Finder lists the iPhone under Locations with the drives. Windows 11 shows a linked phone at
  the top of the navigation pane.
- Proposal: in Devices, after the drives.
  - **Row:** a phone glyph, the phone's name, and a storage bar ("64 GB free of 128 GB")
    like a drive, with the battery level on hover.
  - **Group:** a new Dolphin-style group, "Phones", so it can be hidden like the others.
  - **Paired but unreachable:** KDE Connect devices not in reach stay hidden unless "Show All
    Entries" is on.
- Done when: the design is agreed. If it adds chrome, it gets a mock in `design/`; otherwise
  this proposal is recorded in plan §11.

## P1 — the core

**PH1 · Detect iPhones over USB.** P1.
- Finder: plug in, and the iPhone appears in the sidebar within a second or two. Unplugging
  removes it.
- Today: nothing.
- Proposal:
  - Watch the muxer (usbmuxd's `Listen`, or the chosen library's event stream) on the volume
    watcher's thread or its own.
  - Add a phone row with the name, model glyph (iPhone or iPad), storage bar and battery.
  - Read nothing beyond what pairing allows.
- Done when:
  - plugging in an unlocked, trusted iPhone shows its row within 2 s;
  - unplugging removes it, and a window inside the phone gets the B7 "disconnected" bar;
  - a headless test drives the watcher from recorded muxer events.

**PH2 · Trust and lock states.** P1.
- Finder: "Unlock “iPhone” to continue", then "Trust this computer on your iPhone".
  "Don't Trust" leaves it greyed out with a "Try again" button.
- Proposal: the row and the phone page show the state and what to do:
  - **Locked:** "Unlock your iPhone to see its files."
  - **Waiting for Trust:** "Tap Trust on your iPhone and enter its passcode."
  - **Refused:** "This computer isn't trusted. Unplug and plug in again to be asked again."
  - **Trusted.**

  A lost pairing (the phone was reset) is re-paired the same way.
- Done when: each state is covered by a headless test of the state machine with recorded
  lockdown errors (`PasswordProtected`, `PairingDialogResponsePending`, `UserDeniedPairing`,
  `InvalidHostID`), and all four are seen on the owner's phone.

**PH3 · Browse the phone's media.** P1.
- Finder: has no raw view; Image Capture shows photos. Windows Explorer shows
  `Internal Storage/DCIM/100APPLE…`. Dolphin's `afc:/` shows the AFC media root.
- Today: nothing; an AFC mount made elsewhere is a Network row with thumbnails off.
- Proposal:
  - Opening the phone shows two virtual folders, **Photos** (the `DCIM` tree) and **Files**
    (PH5).
  - Photos folders are read-only in P1: no rename, no new folder, no delete.
  - Thumbnails come on for the phone, through the thumbnailer helper with a per-phone cap.
    The phone is local USB, so the network-mount rule shouldn't apply.
  - HEIC, HEVC and Live Photo MOVs preview with the existing preview pane.
- Done when:
  - a `DCIM` of 5,000 items lists within the §8 budget;
  - HEIC thumbnails appear;
  - Space previews a Live Photo's still;
  - copying a photo out goes through the job engine and is verified.

**PH4 · Import Photos.** P1 (research.md Part 2, idea 19).
- Finder: Photos or Image Capture, "Import All New Items" into a library or a folder.
  Windows Photos: "Import" → new items since last time.
- Proposal:
  - An "Import Photos…" button on the phone row's menu and on its Photos folder.
  - It copies only new items, tracked in a ledger keyed by device, path, size and capture date,
    with a hash on a name clash.
  - Items are sorted into `~/Pictures/YYYY/MM/` by the EXIF date, falling back to the
    file's date. The destination and pattern can be changed, and the choice is remembered per
    phone.
  - Live Photo pairs and edit sidecars stay together.
  - Originals are always kept. An optional "Also save a JPEG copy of HEIC photos" option
    uses `heif-convert`.
  - Duplicates already in the destination are skipped by hash.
  - It runs as a job card with cancel and resume.
- Done when:
  - a second import of an unchanged phone copies nothing;
  - adding 3 new photos on the phone imports exactly those;
  - every copy is verified;
  - the ledger survives a crash mid-import;
  - headless tests cover the ledger, dating and grouping with fixture trees.

**PH5 · App documents ("Files", Finder's Files tab).** P1.
- Finder: the Files tab lists apps that share documents (Pages, VLC, Documents…). Drag files
  onto an app to copy them in; drag out to copy out. iOS shows them in Files › On My
  iPhone › App.
- Proposal:
  - The phone's Files folder lists those apps (installation_proxy, filtered on
    `UIFileSharingEnabled`), each with its icon and name.
  - Each opens its `Documents/` through house_arrest: browse, copy in, copy out, new
    folder, rename and delete. Delete asks first, since there's no trash.
- Done when:
  - a file copied into an app's folder appears in Files › On My iPhone on the phone;
  - a file made on the phone appears after a refresh;
  - a delete asks first.

**PH6 · Send to ▸ iPhone.** P1 (extends research.md "Send to", built 2026-12-03: drives, other pane, Desktop link, KDE Connect, Bluetooth).
- Finder: drag onto the iPhone in the sidebar opens the Files tab, or AirDrop.
- Proposal:
  - Send to ▸ "<iPhone name> ▸ <app>" copies into that app's documents (PH5), offering the
    apps that take files: Files-capable ones first, then the last used.
  - Dropping files on the phone's row asks which app.
- Done when: a selection sent to the phone lands in the chosen app's Documents through a
  verified job.

## P2 — finished

**PH7 · Wi-Fi.** P2.
- Finder: "Show this iPhone when on Wi-Fi" on the phone's page. After that, the phone appears
  whenever both are on the same network. Apple Devices on Windows: the same after a cable
  setup.
- Proposal:
  - The same checkbox on the phone page, set over USB through lockdown
    (`com.apple.mobile.wireless_lockdown` `EnableWifiConnections`).
  - The phone is found again over Bonjour (`_apple-mobdev2._tcp`) by whichever muxer P0
    chose.
  - A Wi-Fi phone gets the same row, with a Wi-Fi glyph, and the same features at Wi-Fi
    speed.
- Done when:
  - the box survives a replug;
  - the phone shows within 10 s of joining the network;
  - an import over Wi-Fi works;
  - a phone that leaves the network gets the "disconnected" bar.

  If no muxer works without root, the item ends as "USB only" and records why in plan §11.

**PH8 · Back up the iPhone.** P2.
- Finder: "Back up all of the data on your iPhone to this Mac". "Encrypt local backup" is on
  by default in practice, since it's the only way health data and passwords are kept.
  Shows "Last backup to this Mac: today 09:12"; Manage Backups lists them; Restore Backup….
- Proposal:
  - "Back up now" on the phone page, through mobilebackup2, run as a job card with progress.
  - Encryption is on by default; the password is set on the phone the first time, and is
    asked for and never logged.
  - The destination folder defaults to `~/.local/share/xxplorer/iphone-backups/<UDID>` and can
    be changed. A ZFS dataset on `tank` is the obvious home here, since snapshots keep old
    backups.
  - The page shows the last backup's date and size, and "Manage backups" lists them with
    delete.
  - Restore is P3 (PH14).
- Done when: a full encrypted backup of the owner's phone completes, is listed with its date
  and size, and an interrupted backup resumes or is cleanly discarded.

**PH9 · The phone's page.** P2.
- Finder: a page with the name (click to rename), model and colour, capacity, iOS version, a
  storage bar by category (Photos, Apps, Media, System, …), the serial number on click, backup
  and Wi-Fi options.
- Proposal:
  - Selecting the phone row (rather than opening it) shows a page like My Computer's.
  - **Header:** the name, editable through lockdown `DeviceName`, as Finder allows.
  - **Facts:** model, iOS version, serial (revealed on click), and battery (level, and cycle
    count and health if the diagnostics relay gives them).
  - **Storage:** a bar with the categories `com.apple.disk_usage` provides.
  - **Actions:** Back up now (PH8), the Wi-Fi checkbox (PH7), Import Photos (PH4) and Forget
    this iPhone.
- Done when: every value is read off the UI thread, a rename shows on the phone, and the page
  works with the phone locked (showing what lockdown allows).

**PH10 · KDE Connect devices (Android and iPhone).** P2 (research.md row; polish B22).
- Windows 11: a linked Android phone in the navigation pane, with its files.
- Proposal:
  - Read paired devices from kdeconnectd over D-Bus (`org.kde.kdeconnect`).
  - Reachable ones show in the Phones group (PH0b) with battery.
  - **Android:** browse through its SFTP plugin (`mountAndWait`), which mounts like any FUSE
    share.
  - **Any device:** "Send to ▸ <device>" uses the share plugin; "Ring" finds it.
  - **iPhone:** KDE Connect offers only sending, and only while the app is open. The row says
    so, and points at PH1 for files.
- Done when: a paired Android phone browses and receives files, and a paired iPhone with the
  app open receives a sent file.

**PH11 · Wireless send and receive without an app (LAN link with QR).** P2 (research.md Part
2, idea 18, extended).
- Finder: AirDrop. Linux can't do AirDrop (see below).
- Proposal: "Share on local network" shows a QR code and a URL served by a short-lived,
  LAN-only HTTP server with an expiry and an optional PIN.
  - **To the phone:** the iPhone's camera opens it in Safari, which downloads the shared
    files.
  - **From the phone:** the same server offers an upload page, a "Receive from phone" mode,
    which saves into a chosen folder.

  No app is needed on the phone, and it works for any phone.
- Done when:
  - a file goes each way between the owner's iPhone and this machine;
  - the server stops at expiry or on cancel;
  - it binds only to the LAN address;
  - uploads land through the job engine's safe publish.

**PH12 · Android over MTP.** P2 (plan §5 "MTP phones").
- Windows: Explorer browses MTP phones as "Internal shared storage". Dolphin: `mtp:/` (KIO).
- Proposal:
  - Detect MTP devices through the existing FUSE mount path (kio-fuse or `gvfs-mtp`) and show
    them in the Phones group.
  - PH3 browsing and PH4 import work on them, with `DCIM` handled the same way.
- Done when: an Android phone in file-transfer mode browses and imports like an iPhone.

## P3 — later

**PH13 · Delete from the iPhone after import.**
- Finder and Windows offer it, both through PTP or Photos so the phone's library stays
  consistent.
- Deleting from `DCIM` over AFC can leave the Photos app with broken thumbnails until it
  rebuilds.
- Done when: P0 or a later spike shows a safe way (PTP through gphoto2, or AFC plus a library
  rescan). Otherwise the item is closed as "not safely possible" in plan §11.

**PH14 · Restore a backup, and browse one.**
- **Restore:** through mobilebackup2. It needs Find My turned off, and the phone is erased
  and reset. Confirm with the same typed-name pattern Format uses.
- **Browse:** show a backup as a read-only folder tree (Camera Roll, Voice Memos, app
  documents) from its `Manifest.db`. An encrypted backup needs its password and the keybag
  decrypted.
- Done when: a restore to the same phone succeeds, and an encrypted backup browses read-only.

**PH15 · Notifications, messages and calls (Bluetooth).**
- Windows Phone Link does this for iPhone over Bluetooth (ANCS, MAP, PBAP, HFP).
- It isn't a file manager's job. The working Linux projects are young (ancs4linux forks, Lime,
  bluepost, Tether), and BlueZ ANCS still needs a downstream patch.
- Done when: the phone page links to a recommended app if one matures. xxplorer itself shows
  only the phone's battery and its "connected" state.

**PH16 · iCloud Drive in the sidebar.**
- rclone's `iclouddrive` backend (v1.69+, tier 4) can mount iCloud Drive. It is counted as a
  network mount already (`fuse.rclone`).
- The setup needs Apple ID sign-in with 2FA, a trust token that expires every 30 days, and
  "Access iCloud Data on the Web" on. Advanced Data Protection support is disputed.
- iCloud Photos is read-only through rclone. icloudpd needs ADP off.
- Done when: Connect to Server offers "iCloud Drive…" with the sign-in flow and the caveats
  spelled out, marked experimental.

## What this doesn't cover

- **AirDrop:** it needs Apple's AWDL on particular Wi-Fi chips. Google's Quick Share ↔
  AirDrop bridge (Pixel 10 from November 2025, more Android phones in 2026) runs on those
  phones, not on Linux, and rquickshare has deferred it. PH11's QR link is the substitute.
- **Media sync:** music, films and books. Apple's sync protocol for those (ATC) has no open
  implementation for modern iOS.
- **Phone management:** app install and removal, iOS updates, restore from Apple's servers,
  and developer services (screenshots, logs, Developer Mode). Use `idevicescreenshot` or
  pymobiledevice3 directly.
- **Continuity:** Handoff, Universal Clipboard, iPhone Mirroring, Sidecar. These are
  Apple-only.
- **EU-only DMA features** (iOS 26.3+): Notification Forwarding and proximity pairing are
  built for accessories. Revisit if a desktop-reachable API appears.

## Sources (checked 2026-12-03)

- [libimobiledevice 1.4.0 release](https://libimobiledevice.org/news/2025/10/10/libimobiledevice-1.4.0-release/)
  and [GitHub release notes](https://github.com/libimobiledevice/libimobiledevice/releases/tag/1.4.0)
- [pymobiledevice3: iOS 17+ tunnels](https://doronz88.github.io/pymobiledevice3/guides/ios17-tunnels/)
- [`idevice` crate README](https://docs.rs/crate/idevice/0.1.61/source/README.md) and
  [house_arrest service](https://docs.rs/crate/idevice/latest/source/src/services/house_arrest.rs)
- [afcclient man page](https://www.mankier.com/1/afcclient); [ifuse house_arrest issue](https://github.com/libimobiledevice/ifuse/issues/118)
- [netmuxd](https://relatedrepos.com/gh/jkcoxson/netmuxd); [usbmuxd2 (USB and Wi-Fi)](https://github.com/bitxeno/usbmuxd2); [Arch wiki: iOS](https://wiki.archlinux.org/title/IOS)
- [KDE Connect on the App Store](https://apps.apple.com/us/app/kde-connect/id1580245991); [KDE Connect (Wikipedia)](https://en.wikipedia.org/wiki/KDE_Connect)
- [Google: Quick Share works with AirDrop](https://blog.google/products-and-platforms/platforms/android/quick-share-airdrop/);
  [MacRumors: expanding to more Android phones](https://www.macrumors.com/2026/02/11/airdrop-quick-share-interoperability-more-phones/);
  [rquickshare AirDrop issue](https://github.com/Martichou/rquickshare/issues/434)
- [ancs4linux fork for BlueZ 5.87](https://github.com/FinnE145/ancs4linux); [bluepost (MAP/PBAP)](https://github.com/s0up4200/bluepost);
  [Lime](https://github.com/ThatSwimmerGuy/Lime); [iphonebridge](https://github.com/santisbon/iphonebridge);
  [Tether](https://www.solosoft.dev/post/tether-imessage-linux-iphone)
- [rclone iCloud Drive backend](https://rclone.org/iclouddrive/); [icloudpd](https://github.com/AndreyNikiforov/icloud_photos_downloader)
- [9to5Mac: iOS 26.3 EU features](https://9to5mac.com/2025/12/23/eu-takes-credit-for-ios-26-3-features-says-it-encourages-innovation/);
  [9to5Mac: rules for third-party notification access](https://9to5mac.com/2026/03/30/apple-introduces-privacy-rules-for-third-party-access-to-notifications-and-live-activities/);
  [EU DMA interoperability factsheet](https://digital-markets-act.ec.europa.eu/factsheet-how-dma-making-smartphones-better-interoperability-and-data-portability-case-studies-2026-05-11_en)
- [Apple Devices app for Windows: backups](https://support.apple.com/en-au/guide/devices-windows/mchla3c8ed03/windows);
  [Apple Devices: syncing](https://support.apple.com/en-bn/guide/devices-windows/mchl923c1147/windows)
- [iPhone photos on Linux: HEIC and "Keep Originals"](https://yaky.dev/notes/iphone-photos-on-linux)
