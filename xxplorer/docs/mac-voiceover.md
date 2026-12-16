# VoiceOver check (MAC-A16)

Do this on a Mac with the installed app. It takes about ten minutes. VoiceOver starts and stops with
**⌘F5** (or three presses of Touch ID). VO is **⌃⌥**.

Nobody has gone through this yet. On Linux the same tree of names and roles reached the
accessibility bus ([spikes/m2-a11y](../spikes/m2-a11y/RESULTS.md)). Write down what was said
wherever it differs.

Make a folder for it first:

```bash
mkdir -p ~/VoiceOverTest/Inside && cd ~/VoiceOverTest && echo hello > first.txt && echo again > second.txt && open -a XXplorer ~/VoiceOverTest
```

| # | Do | You should hear |
|---|---|---|
| 1 | Open the folder | The window's title with the folder's name |
| 2 | Press ↓ three times | Each name as it is selected: Inside, first.txt, second.txt |
| 3 | VO+→ in a row | The cells: date, size and kind, each with its column |
| 4 | ⌘1, then arrows | Icons, with the same names |
| 5 | View ▸ Group By ▸ Kind, VO+arrows | Headings: "Folders, 1 item", "Documents, 2 items" |
| 6 | Select first.txt, Space | Quick Look as a dialog, with the file's name. Space or Escape closes it |
| 7 | ⌘I | Get Info as a dialog, then its tabs and fields with Tab |
| 8 | Return, type `renamed.txt`, Return | "New name", an editable field, then the new name in the list |
| 9 | ⌘C, open Inside, ⌘V | The copy's progress or its end as a status message |
| 10 | Select it, ⌘⌫ | What moved to the Trash, as a status message |
| 11 | ⌘Z | It is back in the list |
| 12 | ⇧⌘K, type `disk` | The command palette's field, then the matching commands |
| 13 | Tab from the list | Sidebar, toolbar and search field, each with a name, and no unnamed buttons |
| 14 | System Settings ▸ Keyboard ▸ Keyboard navigation on, then Tab | The same without VoiceOver, with a visible focus ring |

Afterwards: put `~/VoiceOverTest` in the Trash.
