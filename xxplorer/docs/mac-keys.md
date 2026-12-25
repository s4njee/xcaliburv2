# Finder's shortcuts in xxplorer

What each of Finder's shortcuts does in xxplorer on a Mac with the Finder preset, which is the
default there (MAC-A4). The preset is in `crates/xx-core/src/keymap.rs` and
`crates/xx-ui/src/keymap.rs`; a test there reads this table and fails if the two disagree. Every
key can be changed in Settings ▸ Keyboard.

**Same** does what Finder does. **Different** does something else, or does it differently.
**None** has no key, with the reason.

| Key | Finder | xxplorer | Action |
| --- | --- | --- | --- |
| ⌘A | Select all | Same | SelectAll |
| ⌥⌘A | Deselect all | Same | ClearSelection |
| ⇧⌘A | Applications | Same | GoApplications |
| ⌃⌘A | Make alias | Same | MakeAlias |
| ⌘C | Copy | Same | CopyFiles |
| ⌥⌘C | Copy as pathname | Same | CopyPath |
| ⇧⌘C | Computer | Same: My Computer | GoComputer |
| ⌘D | Duplicate | Same | DuplicateFiles |
| ⇧⌘D | Desktop | Same | GoDesktop |
| ⌘E | Eject | Same | DisconnectCurrent |
| ⌘F | Find | Different: filters this folder; Enter searches below it | FocusSearch |
| ⇧⌘F | Recents | Same | GoRecents |
| ⌃⌘F | Full screen | Same | ToggleFullScreen |
| ⇧⌘G | Go to Folder | Same: types in the path bar | EditLocation |
| ⌘H | Hide | Same | HideApplication |
| ⌥⌘H | Hide others | Same | HideOtherApplications |
| ⇧⌘H | Home | Same | GoHome |
| ⌘I | Get Info | Same | ShowProperties |
| ⌥⌘I | Inspector | Same: the pane at the right | TogglePreview |
| ⌃⌘I | Summary info | None: Get Info on several items is the summary | |
| ⇧⌘I | iCloud Drive | Same | GoCloudDrive |
| ⌘J | View options | Same | ShowViewOptions |
| ⌘K | Connect to Server | Same | ConnectToServer |
| ⇧⌘K | Network | Different: the command palette; shares are in the sidebar | OpenPalette |
| ⌘L | (nothing) | Different: types in the path bar | EditLocation |
| ⌥⌘L | Downloads | Same | GoDownloads |
| ⌘M | Minimise | Same | MinimizeWindow |
| ⌘N | New window | Same | NewWindow |
| ⇧⌘N | New folder | Same | NewFolder |
| ⌃⌘N | New folder with selection | Same | NewFolderWithSelection |
| ⌥⌘N | New smart folder | None: save a search from its ⋯ menu | |
| ⌘O | Open | Same | OpenSelected |
| ⇧⌘O | Documents | Same | GoDocuments |
| ⇧⌘P | Show preview | Same | TogglePreview |
| ⌥⌘P | Show path bar | None: the path bar is always there | |
| ⌘Q | (Finder has no Quit) | Different: quits xxplorer | Quit |
| ⌘R | Show original | Same | ShowOriginal |
| ⇧⌘R | AirDrop | None: AirDrop is in the share sheet | |
| ⌥⌘S | Show sidebar | Same | ToggleSidebar |
| ⌘T | New tab | Same | NewTab |
| ⇧⌘T | Show tab bar | Different: reopens the last closed tab, as browsers do; the tab bar is set in Settings ▸ General | ReopenClosedTab |
| ⌥⌘T | Show toolbar | Different: Places or Folders in the sidebar | ToggleFolders |
| ⇧⌘U | Utilities | Same | GoUtilities |
| ⌘V | Paste | Same | PasteFiles |
| ⌥⌘V | Move item here | Same | MoveClipboardFiles |
| ⌘W | Close tab or window | Same | CloseTab |
| ⇧⌘W | Close window | Same | CloseWindow |
| ⌥⌘W | Close all windows | Same | CloseAllWindows |
| ⌘X | Cut (text only) | Different: cuts files too; they move on Paste | CutFiles |
| ⌘Y | Quick Look | Same | ToggleQuickLook |
| ⌥⌘Y | Slideshow | Same: the selected items, or the folder's pictures | Slideshow |
| ⌘Z | Undo | Same | UndoFileOperation |
| ⇧⌘Z | Redo | Same | RedoFileOperation |
| ⌘1 | As icons | Same | ShowIcons |
| ⌘2 | As list | Same | ShowList |
| ⌘3 | As columns | Same | ShowColumns |
| ⌘4 | As gallery | Same | ShowGalleryView |
| ⌘, | Settings | Same | OpenSettings |
| ⇧⌘. | Show hidden files | Same | ToggleHidden |
| ⌘/ | Show status bar | None: the status bar is always there | |
| ⌘[ | Back | Same | GoBack |
| ⌘] | Forward | Same | GoForward |
| ⇧⌘[ | Previous tab | Same | PreviousTab |
| ⇧⌘] | Next tab | Same | NextTab |
| ⌃Tab | Next tab | Same | NextTab |
| ⌃⇧Tab | Previous tab | Same | PreviousTab |
| ⌘` | Next window | Same: the system's own | |
| ⌘↑ | Enclosing folder | Same | GoUp |
| ⌃⌘↑ | Enclosing folder in a new window | Same | OpenParentInWindow |
| ⌘↓ | Open | Same | OpenSelected |
| ⌘⌫ | Move to Trash | Same | TrashFiles |
| ⌥⌘⌫ | Delete immediately | Same | DeleteFiles |
| ⇧⌘⌫ | Empty Trash | Same | EmptyTrash |
| ⌥⇧⌘⌫ | Empty Trash without asking | None: xxplorer asks unless Settings ▸ Confirmations says not to | |
| Return | Rename | Same | RenameFiles |
| Space | Quick Look | Same | ToggleQuickLook |
| Tab | Next item | Different: the next control, so every one can be reached | FocusNext |
| ⌥⌘D | Show or hide the Dock | Same: the system's own | |

## Keys Finder doesn't have

| Key | xxplorer | Action |
| --- | --- | --- |
| ⌥⌘F | Search everything below this folder | SearchBelow |
| ⌥⌘U | Analyze disk usage | AnalyzeDiskUsage |
| ⌥⇧⌘A | Invert the selection | InvertSelection |
| ⇧⌘E | Convert | ConvertSelection |
| ⌥⌘R | Reload | Reload |
| F3 | Split view | ToggleSplit |
| F5 | Copy to the other pane of a split view | CopyToOtherPane |
| F6 | Move to the other pane of a split view | MoveToOtherPane |
| ⇧F4 | Open a terminal here | OpenTerminalHere |

## The system's own shortcuts

xxplorer uses none of these, and a test checks: ⌘Space, ⌥⌘Space, ⌃⌘Space, ⌘Tab, ⌥⌘Esc, ⌃⌘Q,
⇧⌘Q, ⇧⌘3, ⇧⌘4, ⇧⌘5, ⌃↑, ⌃↓, ⌃←, ⌃→, ⌥⌘D, ⌘`.
