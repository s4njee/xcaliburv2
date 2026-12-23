# Spike: does Dolphin keep xxplorer's metadata in user-places.xbel? (share backlog N17)

**Question.** N17 stores per-server options (read only, SMB version and encryption, NFS
version, soft or hard mounts) in a `<metadata owner="https://xxplorer.dev">` block inside the
server's bookmark in `user-places.xbel`. Dolphin rewrites that file whenever its places panel
changes. Does it keep a block it doesn't know?

**How.** `main.cpp` drives KIO's `KFilePlacesModel`, the model behind Dolphin's places panel
(and every KDE file dialog), on a private `XDG_DATA_HOME` whose file has the block on
`smb://nas/media`: add a place, edit ours (title and icon), hide and show it, move it to the
top, and remove another place. KF6 6.x on Arch (CachyOS), 2026-12-21.

    cmake -S spikes/places-metadata -B BUILD && make -C BUILD
    XDG_DATA_HOME=DIR QT_QPA_PLATFORM=offscreen BUILD/places-metadata

**Result: kept.** After every change the bookmark still had its block, word for word, after
the KDE and freedesktop ones. KBookmarkManager reads the file into a DOM and writes the DOM
back, so it keeps any element it doesn't know. The same run also shows what KDE adds on its
own: the timeline places (Modified Today, Yesterday), group states and `withBaloo` in the root
metadata, and `IsHidden` once a place has been hidden and shown. xxplorer's reader already
ignores those.

**Decision.** Per-server options go in the bookmark's own `https://xxplorer.dev` metadata
block (plan §11, 2026-12-21). An option for an address that isn't a favourite isn't kept.
