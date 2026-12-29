# Themes

The desktop apps share one GUI kit, [`crates/gui/blackbird`](../crates/gui/blackbird/src/lib.rs)
(BLACKBIRD in [plan.md](../plan.md)). It paints one set of colour and size tokens seven ways, so a
widget written once looks right in every theme and every app.

| Theme | What it is | Font | Accent |
| --- | --- | --- | --- |
| **Blackbird** | The design system: an operator-tool dark, dense rows, square-ish corners | IBM Plex | Per app: amber (xxplorer), red (xxtract), indigo (xxbackup), teal (xxv) |
| **Blackbird light** | Blackbird's surfaces in cool greys, with darker text and accents | IBM Plex | Per app, a darker shade |
| **Dark** | mkit's shadcn dark | Geist | Near-white, or the desktop's |
| **Light** | Metal Light: Finder's grey metal round white content | Geist | Blue, or the desktop's |
| **macOS dark**, **macOS light** | Finder on macOS Tahoe: a floating sidebar card, toolbar buttons in capsules, striped rounded rows, selections filled blue with white text (xxplorer has the shape; other apps get the colours) | The system's on a Mac, Inter elsewhere | The system's selection blue, or one picked; on a Mac the system's accent |
| **High contrast** | mkit's: black, white and pure hues, thicker borders | Geist | Yellow |

**System** follows the desktop: Dark when it is dark, Light when it is light.

Every theme, with every accent, keeps body text, muted text, chips and status colours at WCAG AA
(4.5:1) or better on the surfaces they sit on; the kit's tests check each pair.

## Picking a theme

| App | Where | Values |
| --- | --- | --- |
| xxplorer | Settings → Appearance, or `theme` in `~/.config/xxplorer/config.toml`; `XXPLORER_THEME` overrides both | `system` (default), `blackbird`, `blackbird-light`, `dark`, `light`, `macos-dark`, `macos-light`, `high-contrast` |
| xxv | Settings → Appearance, or `xxv appearance` | The same, with `system` as the default. The dark background defaults to Red. |
| xxtract | `XCAL_XXTRACT_THEME` (or `XXTRACT_THEME`) | the same; the default is `dark`, with xxplorer's red background tint and a red accent |

Names from before BLACKBIRD still work: `shadcn-dark` and `dark-chrome` read as `dark`,
`shadcn-light` and `metal-light` as `light`. In xxplorer, the desktop's accent colour (Plasma's)
replaces the theme's in Dark and Light, but never Blackbird's amber or high contrast's colours;
the macOS themes keep their blue until a colour is picked in Settings.

## Blackbird

![xxplorer in Blackbird: a dark sidebar with Home selected in an amber tint, and a dense listing](screens/themes/xxplorer-blackbird.png)

![xxtract in Blackbird: photos.zip open in a dark, dense member table with a red-accented tab](screens/themes/xxtract-blackbird.png)

![xxtract's component gallery in Blackbird: buttons, chips, status dots, progress bars and stat cards](screens/themes/xxtract-gallery-blackbird.png)

## Blackbird light

![xxplorer in Blackbird light: a pale grey sidebar with Home selected in a light amber tint](screens/themes/xxplorer-blackbird-light.png)

![xxtract in Blackbird light: photos.zip open on light grey surfaces with a deep red accent](screens/themes/xxtract-blackbird-light.png)

![xxtract's component gallery in Blackbird light](screens/themes/xxtract-gallery-blackbird-light.png)

## Dark

![xxplorer in Dark: shadcn's near-black surfaces and a grey selection](screens/themes/xxplorer-dark.png)

![xxtract in Dark: photos.zip open in shadcn dark, with white primary buttons](screens/themes/xxtract-dark.png)

![xxtract's component gallery in Dark](screens/themes/xxtract-gallery-dark.png)

## Light

![xxplorer in Light (Metal Light): grey gradient header, cool grey sidebar, white listing](screens/themes/xxplorer-light.png)

![xxtract in Light (Metal Light): photos.zip open on white with a blue accent](screens/themes/xxtract-light.png)

![xxtract's component gallery in Light](screens/themes/xxtract-gallery-light.png)

## High contrast

![xxplorer in high contrast: black surfaces, white text and borders](screens/themes/xxplorer-high-contrast.png)

![xxtract in high contrast: photos.zip open in black and white with yellow highlights](screens/themes/xxtract-high-contrast.png)

![xxtract's component gallery in high contrast](screens/themes/xxtract-gallery-high-contrast.png)

## Updating the screenshots

```bash
xxplorer/scripts/e2e/blackbird-themes.sh docs/screens/themes
```

It needs `labwc`, `grim`, ImageMagick, and debug builds of `xxplorer`, `xxtract` and
`spike-set-scale` (`cargo build -p xxplorer -p xxtract -p xx-spikes --bin spike-set-scale`). It
runs both apps on a private headless desktop and checks xxplorer's listing is each theme's
background. xxplorer is captured on a short screen so its sidebar's Devices section, which lists
the machine's real drives, stays out of frame.
