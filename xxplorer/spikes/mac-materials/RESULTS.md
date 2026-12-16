# See-through sidebar and Liquid Glass (MAC-A13)

2026-12-14. Read from the sources of `gpui-pre-macos` 0.3.5; nothing was run on a Mac's screen.

**What GPUI has.** `WindowBackgroundAppearance::Blurred` puts one `NSVisualEffectView` behind the
whole window, with the colourless `Selection` material always in its active state, and takes the
system's own tint off it.

**What is missing**
- No material for a part of the window, such as AppKit's sidebar material.
- No following of the window becoming inactive, or of Reduce Transparency.
- Nothing for macOS 26's `NSGlassEffectView`. Both would have to be native views placed under
  GPUI's Metal layer by us, and moved with every change of the sidebar's width.

**What it would cost.** The window's surface has to stop being opaque, so macOS blends all of it on
every frame, file list included. The sidebar's look would also depend on the wallpaper, which the
Blackbird and Dark themes were tuned without.

**Decision: not now.** The plain sidebar stays. To go further, someone at the Mac should compare
scrolling a folder of 50,000 files with `Opaque` and with `Blurred`. If that is equal, the next step
is a material for a region in GPUI itself, not a view of ours under its layer.
