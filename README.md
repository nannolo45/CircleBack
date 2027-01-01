# CircleBack

A fast, lightweight file manager for Windows with a **Miller columns** layout
(like macOS Finder's column view), plus a classic details view.

Built in Rust with [egui](https://github.com/emilk/egui): a single small `.exe`,
no runtime to install, instant startup.

**New here? Read the [illustrated user guide](docs/GUIDE.md)** (also in the app: F1 →
Help and guide).

## Why it feels fast

- **The UI never waits on the disk.** Folders are listed on background threads and
  cached; the window keeps responding while a slow or network folder loads.
- **Only visible rows are drawn**, so folders with 100k files scroll smoothly.
- **Live updates:** open folders refresh by themselves when files change
  (via `ReadDirectoryChangesW`, through the `notify` crate).
- **Copy / move / delete run in the background** with progress in the status bar.
- Repaints only when something happens, so it idles at ~0% CPU.
- **Thumbnails are made in the background**, newest request first, so the pictures
  on screen arrive first while you scroll; finished ones are kept as textures.

## Keyboard

These are the defaults; all except the arrows, Enter, Esc, Backspace, Tab and
Ctrl+C/X/V can be changed in Settings (F1).

| Key | Action |
| --- | --- |
| ↑ ↓ / PgUp PgDn / Home End | Move selection |
| → or Enter | Open folder (next column) or open file |
| ← or Backspace | Close the folder, back to the parent column |
| ← in the first column, or Alt+← | Sidebar: ↑ ↓ pick a place or view, Enter opens, Esc returns |
| Alt+↑ / Alt+↓ / Alt+→ | Top bar (tabs, buttons, path, search) / bottom bar / back to the files |
| Ctrl+K or Shift+F10 | Command palette: every action, sort, filter, place and setting |
| Ctrl+Shift+S | Sort menu: the order as a chain of pills (click flips, drag reorders, × removes); one letter per field, Shift+letter adds a level |
| Ctrl+Shift+1 / 2 / 3 / 4 | Sort by name / date / type / size (again: reverse) |
| Type letters | Filter the current folder (Esc clears) |
| Ctrl+F | The path box becomes the search box: filters as you type, **Enter searches all subfolders**; type **/** for a path, **>** for a command |
| Ctrl+1 / Ctrl+2 / Ctrl+3 | Columns / Details / Thumbnails view |
| Ctrl+4 | Drives: all drives and their free space |
| Ctrl+5 | Clean up: duplicates, large files and more |
| Ctrl+wheel, Ctrl+Plus / Minus | Bigger pictures: thumbnail size, or row height in Columns/Details |
| Space | Full-screen preview (images, PDFs, text); ↑ ↓ flip through files |
| Ctrl+Shift+F | Search everywhere: big search bar with live results and filter chips |
| Alt+P | Show / hide the preview pane |
| F1 or Ctrl+, | Settings: change any shortcut, open the guide |
| Ctrl+Shift+E | Split view (two panes) |
| Tab | Switch pane (split view) |
| F3 | Compare the folders of the split view |
| F5 / F6 | Copy / move the selection to the other pane (split view) |
| F7 / F8 | New folder / Delete |
| Ctrl+L | Edit the path (suggestions; Tab completes; `\\server\share` or `smb://` for network shares) |
| F4 | Terminal panel that follows the folder |
| F11 | Info panel: photo (EXIF) and music details |
| Ctrl+D | Star / unstar (see Starred in the sidebar, next to Recent) |
| Ctrl+← / Ctrl+→ / Ctrl+↑ | Back / Forward / Up (also the mouse side buttons) |
| Ctrl+click / Shift+click / Shift+arrows / Ctrl+A | Select several items |
| Ctrl+C / Ctrl+X / Ctrl+V | Copy / Cut / Paste (works with Windows Explorer) |
| F2 | Rename (several selected: batch rename with find/replace, numbering, templates) |
| Ctrl+Z | Undo the last copy, move, rename or delete |
| Ctrl+Shift+D | Sort Downloads by your folder rules, with a preview |
| Alt+S | Send the selection to a nearby computer (CircleBack) or phone (LocalSend app) |
| Ctrl+Space / Insert | Mark item / mark and move down |
| Ctrl+M | Selection mode: Space marks, arrows move, Esc ends |
| Ctrl+S / Ctrl+Shift+I | Select by pattern (`*.jpg *.png`) / invert selection |
| Delete / Shift+Delete | Recycle Bin / Delete permanently |
| Ctrl+Shift+N | New folder |
| Ctrl+Shift+C | Copy path |
| Ctrl+H | Show hidden files |
| Ctrl+R (F5 outside split view) | Refresh |
| Ctrl+T / Ctrl+W | New tab / Close tab |
| Ctrl+Tab / Ctrl+Shift+Tab | Next / previous tab |

**Search:** the search box (Ctrl+F) filters the focused column instantly. Besides
words it understands `ext:rs,toml`, `type:image|video|audio|doc|code|archive|program|folder`,
`size:>10MB` (also `<`, `>=`, `<=`) and `date:today|yesterday|week|month|year|2026-11`.
Press Enter to search every subfolder: results stream in while the search runs,
↑ ↓ move through them (the preview follows), Enter shows the item in its folder
in a new tab, Ctrl+Enter opens it, Esc closes the search. Typing more refines the search. If you type in a
column and nothing matches, Enter searches the subfolders too.

**Look:** tabs sit in the title bar, one toolbar row holds navigation, the path,
file actions, view switches and search. The folders along the open path stay lit in
the accent color; folders show how many items they hold. The sidebar has Home,
Favorites (right-click a folder: Add to Favorites), saved views and drives with
free space. Dark, light or "match Windows" theme and four accent colors are in the
⋯ menu, which also turns the title-bar tabs off if you prefer the standard Windows
title bar (it keeps Snap Layouts).

**Fields:** Miller columns can show Date modified, Date created, Type and Size next to
names (⋯ → Fields); the Details layout has its own set. Click a field label in the
Details view to sort. Sorting applies to the folder you are in and is remembered for
it; "Sort by → Use for all folders" makes it the default everywhere. Sorts chain:
"Sort by → Then by" (or Shift+click a column title) adds a second and third level,
such as date, then type, then name.

**Views:** save the layout, fields, sort order, hidden-files setting and open tabs as a
named view in the sidebar. Right-click a view to make it open at startup. Without a
startup view, CircleBack reopens the tabs you had last time.

The preview pane on the right shows images and the start of text files, with the
item's details underneath.

Right-click an item or the empty area of a column (there is always some below the
last item and at the sides of each row) for a context menu: Open with, Open in
Terminal, Folder color, Compress to ZIP, Extract here, Properties, New folder or text
document, Sort by. On Windows, "Show more options" (or Shift+right-click) opens the
full Explorer menu (Send to, 7-Zip, ...).

Desktop, Documents, Downloads, Pictures, Music and Videos get their own icons (found
where Windows really keeps them, OneDrive included), and any folder can be given one
of eight colors.

**Operations:** copies and moves show progress in a panel with pause and cancel.
When a name exists it asks once, over the whole window: Replace, Keep both or Skip,
with "Apply to all" (keys R, K, S; Shift for all). Progress and a waiting question show
on the taskbar button.

**Folder rules:** sort Downloads by name, type, size or age (Settings → Folder rules):
first matching rule wins, preview before a run, one undo per run, nothing replaced.
Sorting new files by themselves is optional and off by default.

**Drag and drop:** drag files onto a folder or a column to move them (copy when the
target is on another drive; hold Ctrl to copy, Shift to move). On Windows you can also
drag files out to Explorer, the desktop or other apps, and drop files in from them.
Files and folders show their real Windows icons.
You can also start it on a folder: `circleback.exe D:\Projects`.
To use it instead of File Explorer, tick **Settings (F1) → Help and guide → Open folders
in CircleBack instead of File Explorer** (per user, no admin rights; untick to undo).

## Download

Grab **`CircleBack-Setup-<version>.exe`** from the [Releases](../../releases) page and
run it. Setup installs CircleBack just for you (`%LOCALAPPDATA%\Programs\CircleBack`, no
administrator rights) or for everyone (Program Files), adds it to the Start menu and to
**Settings → Apps** (to uninstall), and adds it under **Open with** for .zip, .7z, .rar and
.tar archives. To update, run a newer Setup: it finds the installed copy, closes
CircleBack if it's open, replaces it and starts it again; settings are kept. Silent
update: `CircleBack-Setup-<version>.exe /S`.

The plain `circleback.exe` (also in a zip) still runs without installing.

To publish a new release, run the **release** workflow from the Actions tab (or push
a `v*` tag).

### Linux (Fedora / GNOME)

Releases also carry a Linux build:

- `circleback-<version>-1.x86_64.rpm`: `sudo dnf install ./circleback-*.rpm`
- `circleback-<version>-linux-x86_64.tar.gz`: unpack and run `./install.sh`
  (installs to `~/.local`, no root; `./install.sh --remove` uninstalls)

On Linux CircleBack uses your icon theme (Adwaita), your XDG folders (even
localized ones), mounted USB drives, "Open With" for installed apps (Flatpaks
included), Show in Files, Set as Wallpaper, and GNOME Files' clipboard format,
so files copied in Files paste here and the other way round. Clipboard sharing
needs `wl-clipboard` (the RPM pulls it in) or `xclip` on X11.

## Building

```sh
cargo build --release          # on Windows: target/release/circleback.exe
```

Linux packages (needs `rpmbuild`, from the `rpm` package):

```sh
packaging/linux/package.sh 0.6.0     # dist/*.tar.gz and dist/*.rpm
```

Cross-compiling for Windows from Linux:

```sh
rustup target add x86_64-pc-windows-gnu
sudo apt install mingw-w64
cargo build --release --target x86_64-pc-windows-gnu
```

The Windows installer (needs NSIS 3: `sudo apt install nsis`, or NSIS on Windows):

```sh
packaging/windows/build-installer.sh   # dist/CircleBack-Setup-<version>.exe
```

Every push to `main` is built on Windows and Linux by GitHub Actions, and the `.exe` is
attached to the run as an artifact.

## Layout

- `src/fs.rs`: directory listing, natural sort, copy/move helpers (with tests)
- `src/loader.rs`: background loader, cache, file-system watching
- `src/ops.rs`: background file operations
- `src/app.rs`: the UI (columns view, details view, tabs, views, keyboard, dialogs)
- `src/shell.rs`, `src/icons.rs`: Windows icons, Explorer menu, drag out
- `src/clipboard.rs`: Explorer-compatible file clipboard
- `src/preview.rs`: image and text preview
- `src/thumbs.rs`: thumbnails for the lists and the Thumbnails layout (background decoding, cache)
- `src/linux.rs`, `src/app/linux_ui.rs`: Linux icon theme, MIME types, apps
  for Open With, mounts, GNOME file clipboard, Linux menu entries

## Roadmap

- Folder size calculation
- Themes and font size settings
