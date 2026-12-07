# CircleBack

A fast, lightweight file manager for Windows with a **Miller columns** layout
(like macOS Finder's column view), plus a classic details view.

Built in Rust with [egui](https://github.com/emilk/egui): a single small `.exe`,
no runtime to install, instant startup.

## Why it feels fast

- **The UI never waits on the disk.** Folders are listed on background threads and
  cached; the window keeps responding while a slow or network folder loads.
- **Only visible rows are drawn**, so folders with 100k files scroll smoothly.
- **Live updates:** open folders refresh by themselves when files change
  (via `ReadDirectoryChangesW`, through the `notify` crate).
- **Copy / move / delete run in the background** with progress in the status bar.
- Repaints only when something happens, so it idles at ~0% CPU.

## Keyboard

| Key | Action |
| --- | --- |
| ↑ ↓ / PgUp PgDn / Home End | Move selection |
| → or Enter | Open folder (next column) or open file |
| ← or Backspace | Back to the parent column |
| Type letters | Filter the current folder (Esc clears) |
| Ctrl+1 / Ctrl+2 | Columns view / Details view |
| Ctrl+L or F4 | Edit the path |
| Alt+← / Alt+→ / Alt+↑ | Back / Forward / Up |
| Ctrl+click / Shift+click / Shift+arrows / Ctrl+A | Select several items |
| Ctrl+C / Ctrl+X / Ctrl+V | Copy / Cut / Paste (works with Windows Explorer) |
| F2 | Rename |
| Delete / Shift+Delete | Recycle Bin / Delete permanently |
| Ctrl+Shift+N | New folder |
| Ctrl+H | Show hidden files |
| F5 | Refresh |
| Ctrl+T / Ctrl+W | New tab / Close tab |
| Ctrl+Tab / Ctrl+Shift+Tab | Next / previous tab |

**Fields:** Miller columns can show Date modified, Date created, Type and Size next to
names (the Fields menu); the Details layout has its own set. Click a field label to sort.

**Views:** save the layout, fields, sort order, hidden-files setting and open tabs as a
named view in the sidebar. Right-click a view to make it open at startup. Without a
startup view, CircleBack reopens the tabs you had last time.

The preview pane on the right shows images and the start of text files.

Right-click an item or the empty area of a column for a context menu. On Windows,
"Show more options" (or Shift+right-click) opens the full Explorer menu (Open with,
Send to, 7-Zip, ...).

**Drag and drop:** drag files onto a folder or a column to move them (copy when the
target is on another drive; hold Ctrl to copy, Shift to move). On Windows you can also
drag files out to Explorer, the desktop or other apps, and drop files in from them.
Files and folders show their real Windows icons.
You can also start it on a folder: `circleback.exe D:\Projects`.

## Download

Grab `circleback.exe` from the [Releases](../../releases) page. To publish a new
release, run the **release** workflow from the Actions tab (or push a `v*` tag).

## Building

```sh
cargo build --release          # on Windows: target/release/circleback.exe
```

Cross-compiling from Linux:

```sh
rustup target add x86_64-pc-windows-gnu
sudo apt install mingw-w64
cargo build --release --target x86_64-pc-windows-gnu
```

Every push to `main` is built on Windows by GitHub Actions, and the `.exe` is
attached to the run as an artifact.

## Layout

- `src/fs.rs`: directory listing, natural sort, copy/move helpers (with tests)
- `src/loader.rs`: background loader, cache, file-system watching
- `src/ops.rs`: background file operations
- `src/app.rs`: the UI (columns view, details view, tabs, views, keyboard, dialogs)
- `src/shell.rs`, `src/icons.rs`: Windows icons, Explorer menu, drag out
- `src/clipboard.rs`: Explorer-compatible file clipboard
- `src/preview.rs`: image and text preview

## Roadmap

- Folder size calculation
- Batch rename
- Themes and font size settings
