# Import from iPhone or iPad (MAC-S16) — spike, 2026-12-14

**Question:** can "Take Photo" and "Scan Documents" put a file in the folder xxplorer shows?

**Answer:** AppKit has a public way that should fit. It isn't built, because whether it works can
only be seen on the Mac's own screen with a phone nearby.

## What AppKit offers

- A menu item whose identifier is `NSMenuItemImportFromDeviceIdentifier` (macOS 10.14 and later,
  bound in `objc2-app-kit` 0.3.2). AppKit fills it with the devices nearby and what each can do.
- It asks the app `validRequestorForSendType:returnType:` with no send type and a picture or PDF as
  the return type. The answer gets the result through `readSelectionFromPasteboard:`.
- There is no call that starts a photo or scan without this menu.

## What was tried

A small Swift program over ssh: an accessory app with an app delegate that accepts every return
type, and a menu with that one item.

- `NSMenu.update()`, at once and after four seconds of run loop, left the item empty.
- AppKit never asked the delegate. So the menu has to be really opened, which needs the screen.

Not tried: an open menu, a device, or what arrives on the pasteboard.

## How to build it

1. **Menu.** GPUI draws its own context menus, and AppKit can't fill those. "Import from iPhone or
   iPad…" in the empty-space menu would open a native `NSMenu` at the pointer with the one item.
   Open it from a foreground task, not inside an update: the menu runs its own event loop.
2. **Delegate.** `xx-sys/src/services.rs` already adds both send methods to the app delegate. Accept
   picture and PDF return types there only while this menu is open. Otherwise every service that
   returns a picture would be offered as well.
3. **Saving.** `clipboard_macos::read_contents` and `paste_contents` already make a file with Undo
   from a picture on a pasteboard. They need to take a pasteboard, and to prefer PDF for scans.
   Remember the folder when the menu opens, as a scan takes minutes.

**First step for whoever builds it:** run step 1 alone on the Mac with the phone unlocked, and see
whether the item fills in.
