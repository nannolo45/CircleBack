# CircleBack user guide

CircleBack is a fast file manager built around **Miller columns**: every folder you
open appears as a new column to the right, so you always see where you are and
where you came from. Everything can be done from the keyboard, and the mouse works
the way you expect.

You can open this guide from **⋯ → User guide**, or from **Settings (F1) → Help and
guide**. A copy (`GUIDE.md`) also comes in the download zip.

Contents

1. [The window](#1-the-window)
2. [Moving around](#2-moving-around), including the sidebar from the keyboard
   - [The command palette (Ctrl+K)](#2b-the-command-palette-ctrlk)
3. [Columns, Details and Thumbnails layouts](#3-columns-details-and-thumbnails-layouts)
4. [Sorting, including sorting within a sort](#4-sorting)
5. [Filtering and searching](#5-filtering-and-searching)
6. [Full-screen preview (Space)](#6-full-screen-preview-space)
7. [Split view](#7-split-view)
8. [Tabs and saved views](#8-tabs-and-saved-views)
9. [Right-click menus, folder colors and special folders](#9-right-click-menus-folder-colors-and-special-folders)
10. [Copying, moving and drag and drop](#10-copying-moving-and-drag-and-drop)
    - [Undo (Ctrl+Z)](#undo-ctrlz)
    - [The operations panel](#the-operations-panel)
    - [Protected folders and files in use (Windows)](#protected-folders-and-files-in-use-windows)
    - [Selecting without the mouse](#selecting-without-the-mouse)
    - [Renaming many files at once](#renaming-many-files-at-once)
    - [Folder rules: sorting Downloads](#folder-rules-sorting-downloads)
    - [Sending files to nearby devices](#sending-files-to-nearby-devices)
    - [Recent, Starred, git, info and terminal](#10b-recent-starred-git-info-and-terminal)
11. [Settings and keyboard shortcuts](#11-settings-and-keyboard-shortcuts)
12. [All default shortcuts](#12-all-default-shortcuts)

---

## 1. The window

![The main window](img/01-columns.png)

- **Title bar:** your tabs, a **+** for a new tab, and the window buttons.
- **Top bar:** Back, Forward and Up; the **path box**, which is also the search box
  and the command line (see below); the Sort button; the layouts (Columns, Details,
  Thumbnails); split view; the preview pane; and the **⋯** menu. Choose what it shows
  in **Settings → Top bar**.
- **Action bar** (above the files): New folder, and Cut, Copy, Paste, Rename, Delete
  and Star for what is selected, with words next to the icons.
- **Settings:** the cog at the bottom of the sidebar (or F1).

### The path box: path, search and commands

![Typing / in the path box lists folders](img/27-omnibox.png)

The path box shows where you are, and then the folder or file you have selected, in
the accent color; click a part to jump there. Click the empty part
and the whole path appears, selected, ready to edit or copy. Delete it and the box
shows the search hint. It also does three other jobs, depending on what you type
into it:

- **Words:** type over the path (or press **Ctrl+F**, or just start typing in the
  files). The folder is filtered as you type; **Enter** searches all
  subfolders.
- **A path:** start with **/** (or `C:`, `\\server`, `~`, `smb://`). The path box
  turns into a path editor with folder suggestions; **Tab** completes, **Enter** goes
  there. On Windows **/** and **\\** both work, and a path with one of them in
  front and no drive starts from the folder you are in, then from the top of its
  drive. **Ctrl+L** opens it directly.
- **A command:** start with **>** to get the command palette (the same as
  **Ctrl+K**): every action, sort, filter, place and setting.

Prefer a separate search box? Tick **Separate search box** in **Settings → Top bar**.
- **Sidebar:** Home, your Favorites (Desktop, Documents, Downloads, Pictures, Music,
  Videos and any folder you pin), saved views and drives with their free space.
  Under the drives come your cloud and sync folders (MEGA, OneDrive, Dropbox,
  Google Drive and others that Windows or Explorer knows about). **Drives**, near the
  top, opens a page with all of them (see [Drives](#drives)).
- **Columns:** each open folder. Folders show how many items they hold; the open
  path stays highlighted in the accent color.
- **Preview pane** (right): a picture, the first page of a PDF, the start of a text
  file, or a summary of the selection, with dates and location underneath. Turn it
  on and off with the toolbar button or **Alt+P**.
- **Status bar:** item counts, selection size, the active filter, progress of file
  operations and free space.

## 2. Moving around

| Do this | Keys |
|---|---|
| Move the selection | Up / Down, Page Up / Page Down, Home / End |
| Open a folder or file | Right opens a folder, Enter opens either (double-click with the mouse) |
| Close the folder and go back a level | Left or Backspace |
| Go to the sidebar | Left in the first column, or Alt+Left (Alt+1) |
| Go to the top bar / bottom bar | Alt+Up / Alt+Down (see below) |
| Back / Forward | Ctrl+Left / Ctrl+Right, or the mouse's side buttons |
| Up one level | Ctrl+Up |
| Type a path | Ctrl+L (the whole path is selected, so just type) |
| Select several | Ctrl+click (Ctrl+click a selected item to take it out), Shift+click, Shift+arrows, Ctrl+A, or drag a rectangle from blank space (hold Ctrl to add) |
| Select nothing | Click blank space in a folder (Ctrl or Shift+click keeps the selection). In columns, the folder open next to it stays open; folders deeper than that close |

Folders open as soon as you select them, so you can browse a tree just with Up,
Down, Left and Right. Left closes the folder you are in and puts you back on it in
the parent column.

**The sidebar from the keyboard.** Press **Left** in the first column (or **Alt+Left**
anywhere) and a ring appears on the sidebar entry for the current folder. Then:

| Key | In the sidebar |
|---|---|
| Up / Down, Page Up / Page Down, Home / End | Move between Home, Favorites, saved views and drives |
| A letter | Jump to the next entry starting with it |
| Enter, Right or Space | Open it (a folder, or apply a saved view) |
| Delete | Remove a pinned favorite |
| Esc, Tab or Alt+Right | Back to the files |
| Alt+Up / Alt+Down | To the top bar / the bottom bar (Settings); the opposite key comes back here |

![The sidebar with the keyboard ring on Pictures](img/11-sidebar.png)

**The edges of the window (Alt+arrows).** Think of the window as rows, top to
bottom: the tabs, the top bar, the action bar, then the sidebar and the files side by
side, then the bottom bar. Hold **Alt** and press an arrow to move one step that way;
the opposite arrow always takes you back where you were:

| Keys | Goes to |
|---|---|
| Alt+Up | from the files or the sidebar: the top bar (where you were last, else the path). Again: the row above, up to the tabs |
| Alt+Down | on the top bar: the row below, then back to the files or sidebar you came from. From the files or the sidebar: the bottom bar (under the sidebar it starts on Settings) |
| Alt+Left | the sidebar |
| Alt+Right | the files |

On a bar every item shows a **letter**: press it to go straight there (a tab, a
button, the path or search box). **Left / Right** (or Tab) move between items,
**Up / Down** between rows, **Enter** or **Space** presses the one with the ring, and
**Esc** returns to where you came from. On the path or the search box, Enter starts
typing there; while typing, Alt+Up goes to the tabs and Alt+Down back to the files.
All four keys can be changed in Settings.

![The top bar with the keyboard ring on Cut](img/17-edges.png)

**Typing a path.** Ctrl+L (or Alt+Up and Enter on the path) turns the path into a text
box with suggestions underneath: the folders inside what you typed, then recent and
favorite folders. **Up / Down** choose one, **Tab** completes it (ready for the next
level), **Enter** goes there. `~` stands for your home folder, and a plain word such
as `invoices` finds recent folders by name.

![Address bar suggestions](img/16-address-bar.png)

## 2b. The command palette (Ctrl+K)

![The command palette showing sort commands](img/10-palette.png)

**Ctrl+K** (or Shift+F10) opens a search box with every command CircleBack has, each
with its shortcut. Type a few letters, move with **Up / Down**, press **Enter**. It is
the keyboard way to reach anything that otherwise lives in a menu:

- **Selection:** open, open with, full-screen preview, rename, delete, copy path,
  compress, extract, properties, folder colors, add to Favorites, open in Terminal.
- **Sort:** sort this folder by name, date, type or size, add *then by* levels,
  clear them, or use the sort for all folders.
- **Filter:** only folders, files, pictures, documents, videos, music or archives;
  changed today, this week or this month; larger than 100 MB; clear the filter.
- **Go to:** every favorite, drive and saved view; back, forward, parent, type a path.
- **View:** layouts, preview pane, split view, hidden files, fields, theme, accent color.
- **Tabs and app:** new, close and switch tabs; settings; this guide.

Try `sort date`, `only pict`, `color red`, `theme light` or `downl`.

## 3. Columns, Details and Thumbnails layouts

![Details layout, sorted by date and then by type](img/02-details.png)

- **Columns** (Ctrl+1) is the Miller-column layout.
- **Details** (Ctrl+2) is one folder as a table, like Windows Explorer.
- **Thumbnails** (Ctrl+3) is one folder as a grid of big pictures (see below).

Each layout can show extra fields next to names: Date modified, Date created, Type
and Size. Pick them in **⋯ → Fields**. Columns and Details remember their own set.

**Column widths.** Drag the line between two columns to make a column wider or
narrower; the row of columns grows and scrolls sideways when it no longer fits.
Hold **Shift** while dragging to resize every column at once. From the keyboard,
**Ctrl+Shift+Right** and **Ctrl+Shift+Left** widen and narrow the column you are in.
To fit a column snugly around its names and data, press **Ctrl+Shift+W**
(**Ctrl+Shift+A** fits all columns) or double-click its divider (**Shift+double-click**
for all columns). **Reset column widths** in the command palette goes back to the
automatic width. Inside a column, the name gets only as wide as the longest name on screen;
date, size and the arrow follow it, and any extra width stays empty at the end.
Columns you haven't resized wrap around their names and data on their own (up to a limit); a
name that still doesn't fit ends with "…", and in a very narrow column the date
and size step aside for the name. In Details,
drag the left edge of a column title (Date modified, Type, Size); the Name column
takes the rest. CircleBack remembers all of these after a restart: a column you
resized keeps its width whenever that folder is open again. The window's size,
position and maximized state are remembered too.

### Thumbnails

![Thumbnails layout](img/22-thumbnails.png)

Images and PDFs show a picture of themselves without pressing Space:

- In **Columns** and **Details**, a picture replaces the icon of every image and
  PDF. Make the rows taller to make the pictures bigger: **Ctrl+mouse wheel** or
  **Ctrl+Plus / Ctrl+Minus** over the files, or **Row height** in **Settings (F1) →
  General → Thumbnails**. Turn the pictures off there too.

![Columns with taller rows](img/26-big-rows.png)

- The **Thumbnails** layout (Ctrl+3, or the grid button in the toolbar) shows big
  ones. On Windows, videos, Office files and RAW photos get thumbnails too, when
  Windows can make them.
- **Change the size** with **Ctrl+mouse wheel**, **Ctrl+Plus / Ctrl+Minus**, or the
  **Size** slider above the grid (also in Settings). The same keys change the row
  height in Columns and Details.
- Arrows move through the grid: Left/Right one item, Up/Down one row. Enter opens,
  Backspace goes to the parent folder. Everything else (selecting, copying, the
  right-click menu, drag and drop) works as in the other layouts.

Pictures are made in the background, a few at a time, starting with what is on
screen, and kept for as long as you scroll around, so big folders stay quick.

### Drives

**Drives** in the sidebar (or **Ctrl+4**) shows every drive as a card, like "This PC"
in Windows: its name, what kind it is (local disk, removable, network) and its file
system, a bar for how full it is, and the space left. The bar turns red when more than
90% is used. The numbers stay current while the page is open, and USB sticks and memory
cards appear and disappear by themselves.

![The Drives page](img/32-drives.png)

**Health** on a card asks the disk how it is doing (also: right-click a drive > **Check
disk health…**, here or in the sidebar, or type "health" after Ctrl+K). The answer is
*Good*, *Keep an eye on it* or *Failing*, with the reasons and what to do, and what the
disk knows about itself: its temperature, damaged spots, how much of its rated life is
used, how long it has been running. CircleBack only reads this; nothing on the disk is
changed.

![Disk health](img/34-disk-health.png)

- On Windows, some disks, mostly external ones, answer only to an administrator. The
  window then offers **Check as administrator**.
- USB sticks and memory cards usually don't tell their health, and network drives can't
  be asked.
- On Linux this needs the udisks2 service, which GNOME brings along.
- "Good" means the disk reports no problems. A disk can still fail without warning, so
  a backup is always a good idea.

**Eject** makes a USB drive, memory card or disc safe to unplug: the button with the
triangle on its card, right-click the drive > **Eject** (here or in the sidebar), or type
"eject" after Ctrl+K. Wait until the bar at the bottom says that it is safe to unplug.

- Copies and other jobs on that drive finish first. Tabs that show it go back to Drives.
- If a program still has something open there, CircleBack says so and nothing happens to
  the drive. Close the program and eject again.
- Drives on the same stick or in the same case leave together; the message names them all.
- Built-in disks and network drives have no Eject.
- On Linux this needs the udisks2 service, which GNOME brings along.

Double-click a card or press **Enter** to open the drive; the arrows move between
cards, and typing filters them. Drop files on a card to put them on that drive. The
layout buttons (Ctrl+1, 2, 3) show the drives as a plain list instead; **Ctrl+4**
brings the cards back.

### Drive map

**Drive map** in the sidebar (or **Ctrl+6**) shows what fills a drive. Choose the drive,
press **Scan**, and every folder and large file gets a box as big as the space it takes.
To start from a drive or a folder, right-click it and choose **Show what fills it…**

![The Drive map](img/36-drive-map.png)

- Click a folder to look into it. **Backspace** or the path above the map lead back out.
- The list next to the map shows the same, the biggest first, and can be filtered and sorted.
- Right-click a box or a line to open the folder, or to show the item in its folder.
  **Delete** moves what is selected in the list to the Recycle Bin; Ctrl+Z brings it back.
- **Not seen** is space that is taken, but not by anything the scan could see: folders that
  are closed to you, or what the system keeps for itself.

**Folder sizes.** Once a drive was scanned, its folders show their size in all folder lists,
and sorting by size puts the biggest folder first. The sizes are those of the last scan: a
**~** in front means that something in the folder was added or removed since.

**What grew** compares the last scan with an earlier one and lists the folders that got
bigger. Pick another date to look further back: CircleBack keeps up to 12 scans of each drive.

On Windows, **Fast scan as administrator** reads the list that Windows itself keeps of all files
on an NTFS drive. That takes a fraction of the time and sees every folder. Windows asks for your
permission first, and CircleBack only reads. Without it, and on network drives, memory
cards and Linux, the folders are read one by one. Nothing is scanned by itself.

### Clean up

**Clean up** in the sidebar (or **Ctrl+5**) finds what takes up space for nothing. Tick
the drives to look through and press **Scan**. To look at one drive only, right-click it
and choose **Clean up this drive…**

![The Clean up page](img/33-cleanup.png)

A scan has three steps: looking through the folders, comparing files of the same size,
and taking a closer look at large files. Each shows how far it is and about how much time
it still needs. **Stop** ends the scan and shows what was found so far.

CircleBack remembers what it read of each file. The next scan goes through the folders
again, but reads only files that are new or changed, so it is much shorter; one that was
stopped goes on where it was. The last lists, with your ticks, are also there again after
you close or update CircleBack. The line next to **Scan again** says when they are from.
Before a copy is removed, both files are still read in full.

**Safe to clean now** is what can go at once: the Recycle Bin, temporary files that
programs left behind (Windows, untouched for a day or more) and saved thumbnails
(Linux). Untick what should stay. The button asks for a second click, because this can't
be undone.

**Worth a look** is for you to decide. Open a card, tick what goes, and press **Move to
Recycle Bin**; **Ctrl+Z** brings it back. You don't have to wait for it: what is on its
way turns pale, and you can go on ticking and send off the next ones meanwhile.

| Card | What is in it |
|---|---|
| Duplicates | Files of 256 KB or more with the same contents, whatever they are called. The scan compares the size and parts of each file. When you remove copies, they are first compared with the one that stays from start to end, and what differs is left alone. That can take a while on a network drive: the panel at the bottom of the window shows how long, wherever you are in CircleBack, and **Stop** ends it with nothing removed. One copy always stays. Only copies in Downloads, on the desktop or right next to the original are ticked for you: a copy elsewhere may be your backup |
| Large files | 100 MB or more. Files of programs, games and projects are marked as such |
| Old downloads | In Downloads for more than 90 days |
| Installers | Setup files and packages |
| Unfinished downloads | Parts of downloads and temporary files older than a week (ticked for you) |
| JPGs of raw photos | JPGs of the same shot as a raw photo, in any folder: the same file name, time and camera, and not saved by another program since. Before one is removed, its picture is compared with the one inside the raw file; edited or cropped ones are left alone. Works with Fujifilm, Sony, Nikon, Canon CR2 and DNG files |
| Edits without their photo (XMP) | XMP files, in which Lightroom, darktable and others keep the edits of a photo, whose photo is in another folder. See below |
| Old screenshots | Older than 30 days |
| Empty folders | With nothing in them, at any depth |

**Filter** narrows a list by file type, size, date or drive, and **Sort** changes its
order, by up to three things in a row (a click on a column title does too, and **Shift+click** adds a level). The search box takes the same words as
everywhere: `rome type:image size:>10MB`. Ticked files that a filter hides are still
moved; the line at the bottom says how many there are.

**Edits without their photo (XMP)** is the one list that deletes nothing. It finds the photo
by its name, time and camera, in any folder of the drives you scanned, and **Move to their
photos** puts the XMP file next to it; **Ctrl+Z** moves it back. If the photo already has other
edits, the line says so and is not ticked, not even with **Select all**. Tick it yourself to use
these edits: the others then go to the Recycle Bin. If no photo is found, the file stays where it is.

darktable writes an XMP file for every photo, also for those you never edited. Clean up can tell:
a file without edits, stars, labels, tags or texts doesn't count as other edits, and neither do the
tags darktable sets by itself. If one of two files holds all that is in the other, the fuller one is
used and the other goes to the Recycle Bin. Further versions of a photo (`DSCF1_01.RAF.xmp`) and
darktable's masks (`.dtdata`) come along. Close darktable before you move XMP files. Afterwards
turn on **look for updated XMP files on startup** (preferences > storage) in darktable and start
it again: in the list that opens choose **select all**, then **keep the XMP edit**. To see further
versions, import the folder again.

When you remove duplicates or JPGs, Clean up looks for such files too (`.xmp`, `.dop`, `.pp3`, `.dtdata`).
Edits that only the removed copy has are copied next to the photo that stays. If both have
edits and they differ, the copy is left alone and marked **Edits (XMP) differ**: click the one
to keep, then remove the other, which goes to the Recycle Bin together with its edits.

**Group by folder** shows one line per folder, with its size and where the files are that
stay. Click the box to tick everything in it, or the line to open it (**Left / Right** on
the keyboard). For duplicates, right-click a folder and choose **Keep the ones in this
folder instead** to swap which copies stay.

**Duplicates** has one line per file, however many copies there are; the size is what they
take together. Below the list, all files of the line are side by side. Click the one to keep
or press its number: it stays, the others are ticked, and with the number you go on to the
next line. **Remove** on a file ticks just that one. **Keep all here** decides for every
file in the list that is also in that folder; the number says how many. Nothing is removed
until you press **Delete** or the button.

**Copy log** puts a text on the clipboard that says what was found, how duplicates were
matched and which copy stays, for a second opinion before you remove anything. It holds
the names of your files, so mind where you paste it.

In a list, the box or **Ctrl+click** ticks a file, **Shift+click** ticks all from the last
click up to it, and a plain click only goes to it, so ticks are not lost by accident.
**Up / Down** move, **Space** ticks, **Shift+arrows** tick several, **Ctrl+A**
ticks all, **Ctrl+Shift+I** swaps ticked and unticked. Type to filter the list. **Enter** shows the file full screen, **Delete** moves the ticked ones, and
**Esc** goes back. Right-click a file and choose **Show in its folder** to see it there
in a new tab; Clean up stays open in its own tab, with your ticks.

System folders, programs, app data, hidden folders and files that are only in the cloud
are left out, and so are the recycle bins and snapshots that network storage keeps on its
drives (such as `#recycle`). Network and removable drives are not ticked at first: finding duplicates
means reading parts of many files, which takes longer there.

## 4. Sorting

![The sort menu (Ctrl+Shift+S)](img/23-sort-menu.png)

The **Sort** button in the top bar always shows the current order and its
direction (**Sort: Name ↑**; **+1** or **+2** means there are further levels).
Click it, or press **Ctrl+Shift+S** from anywhere, to open the sort menu.

**Order** at the top is the chain of levels, built like a sentence: *Date created,
newest first, then Type, A to Z*. Each level is a pill:

- **Click a pill** to flip its direction (the arrow shows which way it goes).
- **×** on a pill removes that level.
- **Drag a pill** left or right to change which level comes first.
- **+ then by** adds another level (up to three).

**Sort by** below lists the fields. The current one is ticked and shows its
direction. Every line has a letter:

| Key in the sort menu | Does |
|---|---|
| N / D / C / T / S | Sort by Name / Date modified / Date created / Type / Size (again: reverse) |
| Shift+N / D / C / T / S | Add that field as the next level ("then by") |
| Left / Right | Pick a pill in the chain |
| Space or Enter | Flip the picked pill |
| Shift+Left / Shift+Right | Move the picked pill earlier or later |
| Delete or Backspace | Remove the picked pill |
| F | Folders first on or off (this folder) |
| A | Use this order for all folders |
| G | Switch the setting below |
| Up/Down, Esc | Move through the list, close |

The toolbar button is also reachable from the keyboard: **Alt+Up** goes to the top
bar, then press the letter shown on the Sort button.

**This folder only, or all folders?** By default sorting belongs to a folder: when
you sort a folder, only that folder changes, and CircleBack remembers it the next
time you open it. Folders you never sorted use the default order. If you'd rather
have one order everywhere, choose **Settings (F1) → General → Sorting → All
folders** (or press G in the sort menu). Then any change of sort applies to every
folder.

![Settings, General page](img/24-settings-general.png)

- **Change the sort:** the Sort button or Ctrl+Shift+S as above; right-click empty
  space in a column (or open **⋯**) and use **Sort by**; or in Details click a
  column title. Clicking the same title again
  flips the direction. Names and types start A to Z, dates newest first, sizes
  largest first.
- **Sort within a sort:** the chain in the sort menu, as above; or in **Sort by →
  Then by**; or **Shift+click** another column title in Details. Example: *Date modified, then
  Type* groups files by the day they changed and orders each day by type. When a
  date is followed by another level it is compared by day, so the next level has
  something to work with. Column titles show small numbers (1, 2, 3) for the levels.
  Click a level again to flip it; right-click it in the menu (or use **Clear further
  levels**) to drop it.
- **Use for all folders:** in **Sort by**, makes this folder's order the default and
  forgets the per-folder choices.

**Keys:** Ctrl+Shift+S opens the sort menu. Ctrl+Shift+1 sorts by name, Ctrl+Shift+2
by date, Ctrl+Shift+3 by type, Ctrl+Shift+4 by size; pressing it again reverses the
order. The palette (Ctrl+K,
type `sort` or `then by`) does everything else.

**Folders first:** by default folders come before files, each group in the chosen
order. Turn **Folders first** off in **Sort by** (or F in the sort menu, or the
palette) to sort folders in with the files; like the rest of the sort it belongs to
the folder, and **Settings → General → Sorting → Folders first** sets the default.

## 5. Filtering and searching

![Filtering a folder with ext:rs](img/04-filter.png)

**Filter the folder you're in:** just start typing. Only matching items stay, and
the filter shows at the top of the column and in the status bar. Backspace removes
letters; Esc clears it. Ctrl+F puts the cursor in the search box, which does the
same.

**Search subfolders:** press **Enter** in the search box (or in a column where
nothing matches what you typed). The results open in a **new tab** (the tab shows the
search words), so the folder you were in stays as it was. Results stream in as
they are found, and the best ones are kept at the top:

1. names that are exactly what you typed (with or without the extension),
2. names that start with it,
3. names with a word that starts with it,
4. names that merely contain it,

and within each, **folders before files** and shallow before deep. So typing
`tomma` puts a folder called *tomma* first, even when it was found after hundreds of
*tommaso…* files.

![Search results in their own tab, grouped by type](img/15-search-tab.png)

Above the results, **Filter** narrows them by type, size or date, **Sort** orders them by
Best match, Name, Folder, Type, Date or Size, by up to three levels (the Sort button in the
top bar and Ctrl+Shift+S open the same menu; the Ctrl+Shift+1…4 sort keys work too,
Ctrl+Shift+0 for best match) and **Group** splits them into sections by type (Folders, Images,
Documents…) or by date (Today, Yesterday, Earlier this week…); **Ctrl+G** cycles
the groups. Up/Down move through the results and the preview follows, **Enter**
shows the item in its folder in a new tab, **Ctrl+Enter** opens it. The search stays
open in its own tab, on the same result, until **Esc** closes it.

Drag the line between two column titles to make a column wider or narrower
(**Ctrl+Shift+Right / Left** does it for the names); double-click the line for the
automatic width. CircleBack remembers the widths. A click on a title sorts by it, **Shift+click** adds a level.

Select several results with **Ctrl+click**, **Shift+click**, **Shift+Up / Down** or
**Ctrl+A**, then copy, cut, rename, delete, star, zip or send them together. A click on
blank space selects nothing. When a
folder and things inside it are both selected, the folder brings them along: they are
not copied or deleted a second time.

**Recent** and **Starred** work the same way; typing there filters the list.

Typing more refines the search. Turn off
"Open searches in a new tab" in the **⋯** menu to search in place instead.

**Search everywhere:** press **Ctrl+Shift+F**. A large search bar opens over the
window and shows the best results while you type, searching your own folders first
and then every drive. The chips under it add quick filters (Folders, Files, Documents,
Images, Music, Videos, This week, Over 100 MB); click one again to remove it.
**Up / Down** choose, **Enter** shows the item in its folder in a new tab,
with the search kept in the tab beside it, **Ctrl+Enter** opens it (after a file, the
search bar stays), **Shift+Enter** opens all the results in a tab (with sorting
and groups), **Esc** closes. Sorting and selecting several work as in the results tab, and
Shift+Enter keeps your selection. **Ctrl+A** selects all results once you have moved into the
list; before that, it selects the text you typed.

![Searching everywhere](img/09-global.png)

**Why it is fast:** CircleBack keeps a list of the names of all files and folders on
your built-in drives. It is made in the background the first time, saved on your
computer only, and checked for changes each time you search. Memory cards and USB sticks
are not in the list; they are read while you wait. **Settings (F1) → Search**
shows how far the list is, a checkmark when it is ready, and what CircleBack is doing
with it.

**On a network drive** (NAS) the first search reads every folder, which can take minutes.
CircleBack keeps the names it read, on your computer only, so later searches there show
what they know at once. Then every folder is read again, because a network drive doesn't
tell what changed: new files are added while you look. Only your searches read the
drive, nothing runs in the background.

**How long it takes:** while a search runs, a bar under its title shows how many folders
are read, and the title how much time is left. Until there are results you also see the
current folder, the speed and the time so far. The time left needs to know how many
folders there are. In the first search of a place nobody knows that yet, so the bar is
gray and counts the folders found so far.

**Smart filters** work in both the filter and searches, and can be combined with
words:

| Filter | Meaning |
|---|---|
| `report 2026` | names containing both words |
| `ext:pdf` or `ext:jpg,png` | by extension |
| `type:image` | also `video`, `audio`, `doc`, `code`, `archive`, `program`, `folder`, `file` |
| `size:>10MB` | also `<`, `>=`, `<=`, `=`; units B, KB, MB, GB |
| `date:today` | also `yesterday`, `week`, `month`, `year`, `2026`, `2026-11`, `2026-11-30` |

## 6. Full-screen preview (Space)

![A PDF in the full-screen preview](img/06-quicklook.png)

Select a file and press **Space**. Pictures, PDFs (all pages, the first 40 at most)
and text files open over the window.

- **Up / Down** (or Left / Right) show the next or previous item.
- **Ctrl + mouse wheel** or the **+ / −** buttons zoom.
- **Enter** opens the file in its usual app.
- **Space**, **Esc** or a click outside closes the preview.

The preview pane on the right shows the first page of a PDF too.

## 7. Split view

![Two panes side by side](img/03-split.png)

**Ctrl+Shift+E** (or the toolbar button) shows two folders side by side. **Tab**
switches between the panes, and the F-key bar at the bottom works on the active one:

| Key | Action |
|---|---|
| F2 | Rename |
| F3 | Compare the two folders (again: stop) |
| F5 | Copy the selection to the other pane |
| F6 | Move the selection to the other pane |
| F7 | New folder |
| F8 | Delete |

Right-click a folder and choose **Open in other pane** to send it across.

### Compare two folders

![Two folders compared](img/37-compare.png)

Open one folder in each pane and press **F3**, or click **Compare** below the panes. Or
select two folders anywhere, right-click and choose **Compare these two folders**.
CircleBack looks through both, subfolders included, and marks what is different:

| Mark | Meaning |
|---|---|
| green + | Only on this side |
| blue ↑ | Both have it, and the one here is newer |
| gray ↓ | Both have it, and the one here is older |
| orange ≠ | Different, but the dates are the same |
| red ! | A file on one side and a folder on the other, or it can't be read |
| gray … | Not compared: a link, only in the cloud, or not read yet |
| orange dot | A folder with differences inside. Point at it to see how many |

- **Copy missing to the right** (or left) copies everything the other side lacks to the
  same place there. Nothing is replaced.
- **Copy newer** asks before it replaces the older files (Shift+R: replace them all).
  The replaced ones go to the Recycle Bin where the drive has one.
- **Ctrl+Z** undoes either. To copy only some of it, select files or folders and right-click.
- **Show only differences** leaves out everything that is the same.
- Opening a folder opens the same one in the other pane.

Files with the same size and date count as the same. With the same size but another date,
both are read and compared, which can take a while for large files on a network drive:
**Stop** ends that and keeps what was found. Hidden files are compared only while they are
shown. Changes in the two open folders are noticed by themselves; after changes deeper
inside, press **Ctrl+R**.

## 8. Tabs and saved views

- **Ctrl+T** opens a new tab, **Ctrl+W** closes it, **Ctrl+Tab** / **Ctrl+Shift+Tab**
  switch. Right-click a folder → **Open in new tab**.
- **Saved views** (sidebar or **⋯ → Save current view**) remember the layout, the
  fields, the sort order, hidden files and your open tabs. Click a view to go back to
  it. Right-click a view to rename it, delete it, or **open it at startup**. Without a
  startup view, CircleBack reopens the tabs you had last time.
- What you open **from another app** (a download in Firefox, a folder on the desktop)
  gets its own new tab in the CircleBack window you already have, or in the one you used
  last. If CircleBack is closed, it starts with your tabs and adds the new one.

## 9. Right-click menus, folder colors and special folders

![The right-click menu with folder colors](img/07-menu.png)

Right-click an item for: Open, Open with, Open in new tab, Open in other pane, Add to
Favorites, Open in system Explorer, Open in Terminal, **Folder color**, Compress to
ZIP file, Extract here and Extract to "name" (for archives, see below), Cut, Copy,
Paste, Copy path, Rename, Delete, New folder and Properties. **Show more options** (or Shift+right-click) opens the full
Windows menu with everything your other apps add (7-Zip, Send to, ...).

Right-click empty space in a column (there is always some below the last item and at
the sides of each row) for: Paste, New folder or text document, Sort by, Refresh, Open
in Terminal, Copy path and Properties.

**Making a zip:** select files and folders and use **Compress to ZIP file**
(**Alt+Z**, also in the right-click menu and the Ctrl+K palette). One item gives
"name.zip", several give "Archive.zip" (press F2 to rename it), next to the
originals. Folders go in with everything they hold, and dates, permissions and (on
Linux) links are kept. Nothing is overwritten: a name that is taken gets "- Copy".
Progress, pause and cancel are in the operations panel (a cancelled zip leaves
nothing behind), and **Ctrl+Z** removes the zip again. A file that can't be read, for
example because another program has locked it, is left out, and CircleBack says which.

**Extracting archives:** CircleBack opens .zip, .7z, .rar (RAR 1.5 to 7, .cbr comics
too), .tar, .tar.gz/.tgz, .tar.xz,
.tar.bz2 and .tar.zst archives, and single compressed files (.gz, .xz, .bz2, .zst),
on Windows and Linux alike. Select one or more and use **Extract to "name"**
(**Ctrl+E**) to put each into a new folder named after it (an archive that already
holds one folder of that name isn't nested twice), or **Extract here** (**Alt+E**) to
put the contents next to the archive. **Extract to…** (**Ctrl+Shift+X**) opens the
Extract window: it lists what the archive holds and its unpacked size, and lets you
type any destination folder (~ is your home; a missing folder is created), click
the box or **Browse…** to pick one from a folder list (click a folder to open it,
Up one level to go back; in the box, Up/Down choose a folder and Tab or Enter
opens it, typing filters the list), or pick
one with a click (next to the archive, this folder, the other pane, Favorites,
Home), choose whether to put it in a new folder named after the archive, and
whether to go there when done. Enter extracts, Esc cancels. All three are in the
right-click menu and the Ctrl+K palette. Nothing is overwritten: a name that is taken gets "- Copy". Progress,
pause and cancel are in the operations panel, and **Ctrl+Z** takes the extracted
files away again. On Linux, while CircleBack is the default file manager, it is also
the default app for archives, as GNOME Files is: opening a zip from Firefox's
downloads, or double-clicking one, opens the Extract window. On Windows,
double-clicking an archive in CircleBack always opens the Extract window.
**Split archives** open as one. CircleBack knows these ways of naming the parts:

| Parts | Made by |
|---|---|
| name.part1.rar, name.part2.rar, … | WinRAR, RAR 3 and later |
| name.rar, name.r00, name.r01, … | older WinRAR |
| name.z01, name.z02, …, name.zip | WinZip, 7-Zip, zip -s |
| name.7z.001, name.zip.001, name.rar.001, … (also from .000) | 7-Zip, HJSplit, Total Commander |
| name.zip.01 or name.7z.0001 (2 or 4 digits), name.zip.part1 | other splitters |
| name.tar.gz.aa, name.tar.gz.ab, … | split on Linux |

Numbered parts of a file with no archive name (backup.001, …) open too when the
first part is a zip, 7z or rar. Keep all parts in the same folder and open any of
them; CircleBack names a part that is missing. A .rar cut into numbered or lettered
pieces is joined into a temporary file first, so its contents show up once
extracted. Password-protected archives can't be opened yet.

**Properties** (also **Alt+Enter** or **Ctrl+I**) opens the Explorer Properties
window on Windows. On Linux CircleBack shows its own: type, size (a folder's total is
counted while you watch), free space, dates, owner, and the permissions, which the
owner can change there, including **Executable as program**.

**Folder colors:** right-click one or more folders → **Folder color**, then pick one
of eight colors, or **No color** to go back.

**Special folders:** Desktop, Documents, Downloads, Pictures, Music and Videos have
their own icons, wherever Windows keeps them (OneDrive included).

**Programs (Linux):** double-click or Enter on an executable file (a program, an
AppImage or a script marked executable) runs it. CircleBack asks first; tick
**Don't ask again**, or untick **Settings → General → Ask before running a program**,
to skip the question. Scripts can also be opened as a document from that prompt.

## 10. Copying, moving and drag and drop

- **Ctrl+C / Ctrl+X / Ctrl+V** use the Windows clipboard, so you can copy in
  CircleBack and paste in Explorer, and the other way round.
- **Drag** files onto a folder or a column to move them (copy when the target is on
  another drive). Hold **Ctrl** to copy, **Shift** to move. You can also drag files
  out to Explorer, Files, the desktop or other apps such as Firefox, and drop files in
  from them (on Linux, dragging out needs Wayland).
- **Spring-loaded tabs and folders:** while dragging, rest on a tab for half a
  second to switch to it, and rest on a folder to open it. Keep going through as
  many folders as you like and let go where the files should land. This also works
  for files dragged in from other apps. After something opens, move the mouse a
  little before the next folder opens, so nothing opens by itself when the view
  shifts.
- **Delete** sends to the Recycle Bin (the Trash on Linux). On network drives
  and USB sticks, which have none, it moves to the [CircleBack bin](#the-circleback-bin) on that drive. Where
  neither works, CircleBack asks whether to delete permanently instead; **Shift+Delete** deletes permanently after
  asking. Afterwards nothing is selected, so pressing Delete again removes nothing more;
  the arrow keys go on from the same spot.
- Copies and moves run in the background in the operations panel (below).

### How copying works

CircleBack lets the system copy each file and copies several at once where the
disks allow it: up to 16 on a fast (NVMe) SSD, up to 8 on other SSDs, two on network
drives, and one after the other on hard disks, USB sticks and memory cards, which get
slower otherwise. On Fedora's usual disk format (Btrfs), copies within the same drive are
nearly instant, because both copies share their space until one of them changes.

- **From a hard disk,** files are read in the order they lie on it, so its head moves less.
- **Large files (Windows):** between fast NVMe SSDs, several threads can share one file of 64 MB or
  more. CircleBack tries this after a large file went at 1 GB/s or more, and keeps to whichever
  way was faster on those disks until you close it.
- Copies keep their dates, attributes and permissions. The mark that Windows puts on
  downloaded files stays too, so Windows still warns about a copied program.
- **Links:** on Linux a link is copied as a link. On Windows, what it points to is
  copied, as in File Explorer.
- If some files in a folder can't be copied, the rest still are, and the message says
  what is missing. When you move to another drive, an original is deleted only after
  everything in it has arrived.
- **Checked moves:** before a move to another drive deletes the originals, CircleBack reads
  every copy back from that drive and compares it with the original. If one differs or can't be
  read, the original stays and the message says so. This makes moves slower, up to about twice
  as long; turn it off in **Settings (F1) → General → Moving files**. Moves within a drive only
  change where a file is listed, so they need no check.
- If the disk is full, the job stops and unfinished items are removed.

### The CircleBack bin

Windows has no Recycle Bin on network drives and USB sticks: what you delete there is gone.
CircleBack makes a bin of its own on such a drive the first time you delete something, and
moves deleted files into it. That is quick, because they stay on the same drive, and it
also covers Clean up, folder rules and files you replace.

**CircleBack bin** in the sidebar shows what is in there, from all drives; it is
there when you have such a drive (or type "bin" after Ctrl+K). Select files as in any
folder (**Ctrl+click**, **Shift+click**, **Shift+Up / Down**, **Ctrl+A**, or the boxes), then
**Put back** or **Delete for good**. **Filter**, **Sort** and the column titles work as in
search results, and you can just start typing to find a file.

![The CircleBack bin](img/35-bin.png)

- Files in the bin still take up space on the drive until they are deleted from it.
- **If your network storage (NAS) has a recycle bin of its own** that is turned on, such as
  `#recycle` (Synology) or `@Recycle` (QNAP), deleted files go straight there and not into the
  CircleBack bin. Ctrl+Z still brings them back. The NAS empties that bin by its own settings;
  until then the files take up space. Choose **The network drive's own** at the top of the window
  to see what is in it, hidden folders too, to put it back or to delete it for good. It can hold
  things that others deleted, so CircleBack never deletes from it by itself.
  To find out whether it is on, CircleBack deletes a small test file on the drive.
- What you delete from the CircleBack bin, a NAS may catch once more: it is then in
  the NAS's own bin and takes up space until you delete it there too.
- A NAS can also hide its bin or what is in it, so that its folder looks empty in Windows,
  or keep old files in snapshots. CircleBack then uses its own bin, so that
  Ctrl+Z works. After you empty that, space stays used until you empty the bin on the NAS's own
  web page.
- **Delete for good by itself** removes files that have been in the bin for 1 to 90 days.
  It is off at first. CircleBack does this while it is running, for the first time 10
  minutes after you change the setting. It is also in **Settings (F1) → General**, where
  you can turn the bin off.
- The bin is a hidden folder named `.CircleBack-Bin` at the top of the drive. Others who can
  open that drive can see what is in it, and on a shared drive your setting also deletes
  what others put there with CircleBack.
- If you may not create a folder at the top of the drive, CircleBack asks whether to delete
  for good, as it does on built-in disks whose Recycle Bin is turned off.

### Undo (Ctrl+Z)

**Ctrl+Z** reverses the last file operation: a copy (the copies go to the Recycle
Bin), a move (the items go back), a rename or batch rename, a new folder or file,
compress and extract, and a delete to the Recycle Bin (the items come back). Press it
again to go further back. CircleBack remembers the last 100 operations for 30 days,
also after a restart. Before it undoes one from an earlier start, it shows what that was
and asks. A permanent delete (Shift+Delete) can't be undone, which is why it asks first.
The command palette shows what Ctrl+Z will undo ("Undo move of 3 items").

Files may have changed in the meantime, so an undo never replaces or deletes anything newer:

- A copy, or a new file or folder, that was changed since then stays.
- If something else has the old name now, the item stays where it is.
- If a copy replaced a file that is no longer in the Recycle Bin, the copy stays.
- A photo and its edits (XMP) get their old names back together or not at all.
- If a drive isn't connected, nothing happens, and you can undo again once it is.

CircleBack tells you what it left alone.

### The operations panel

![The operations panel asking about a file that already exists](img/13-operations.png)

While a copy or move runs, a panel above the status bar shows each job with a
progress bar, speed and time left. **Pause** and **Resume** hold a job between
files and blocks; **Cancel** stops it and removes half-copied items.

Jobs run side by side, so you can select, delete, rename or copy other things while a
long copy goes on. A job that touches the same files as an earlier one, such as deleting
a folder that is still being copied, shows **Waiting** and starts by itself afterwards. Of
big jobs (copies, moves, zips and unpacking) up to three run at once; the others wait
their turn. On a hard disk, two big copies at once are slower than one after the other:
**Pause** one of them.

When a name already exists, the job stops and asks in a box over the whole window,
showing both items with their sizes and dates (the newer one is marked, and items
with the same size and date are pointed out as looking identical):

| Key | Choice |
|---|---|
| M | **Merge** (folders only: adds what the existing folder doesn't have, see below) |
| R | **Replace** (once the new item is all there, the existing one goes to the Recycle Bin, so Ctrl+Z brings it back; on drives without one it goes to the CircleBack bin; if that isn't possible, it is deleted) |
| K | **Keep both** (the new one becomes "name - Copy") |
| S | **Skip** |
| A | Tick **Do the same for every other…**: all clashes in this job, or, if the two files look identical, all others that do |
| Shift+M / Shift+R / Shift+K / Shift+S | The choice, with that box ticked |
| Esc | Cancel the job |

**Later** hides the question and lets you keep working; the job waits, and
**Answer…** in the operations panel brings the question back. Copying into the same folder
always keeps both.

**Merging folders:** Merge puts what the new folder holds into the existing one, in all its
subfolders too. Files that are only in the existing folder stay. For every file that is in both you
get the same question as above, also when the two look identical (same size and date). One answer can
cover all identical files; it never counts for files that differ. Skipped files stay where they were
in a move, and the message at the end counts the identical ones. An answer for all files doesn't
count for whole folders. Ctrl+Z takes the merge back.
Replace swaps the whole folder instead.

While jobs run, the taskbar button (Windows) shows their progress; it turns yellow
while a job is paused or waiting for an answer, and flashes when a question comes up
while you're in another app. On Linux, docks that show app progress (Dash to Dock,
Dash to Panel, KDE Plasma) show it on the CircleBack icon and mark it urgent.

### Protected folders and files in use (Windows)

Some folders, such as Program Files and C:\Windows, need administrator permission
to change. When Windows refuses a copy, move, replace, rename or delete there,
CircleBack asks for permission with the usual Windows prompt (the screen dims and
asks "Do you want to allow this app to make changes?"), just like File Explorer.
Click **Yes** and the job goes on; one prompt covers the whole job. Click **No** and
the refused items are reported, and nothing else changes. CircleBack itself keeps
running without administrator rights.

If a file is open in another program, administrator rights don't help: CircleBack
names the program ("it is open in Notepad"), so you can close it there and try again.

To update CircleBack, copy the new CircleBack.exe over the old one, even while that
old one is running: choose **Replace** and the running copy is set aside as
CircleBack.exe.old (deleted later on its own). Restart CircleBack to use the new
version.

### Selecting without the mouse

![Selection mode: marked items are filled, the cursor is an outline](img/14-selection.png)

- **Ctrl+Space** marks or unmarks the item under the cursor; **Insert** marks it
  and moves down (like Total Commander).
- **Ctrl+M** turns on **selection mode**: the arrows move an outlined cursor without
  changing the selection, **Space** marks or unmarks, and a click marks instead of
  replacing the selection. The status bar shows SELECTION MODE; **Esc** or Ctrl+M
  leaves it.
- **Ctrl+S** selects by pattern: `*.jpg`, several at once (`*.jpg *.png`), `?` for
  one character, or plain text to match part of the name. Tick "Add to the current
  selection" to combine patterns.
- **Ctrl+Shift+I** inverts the selection.

### Renaming many files at once

![Batch rename with a template](img/12-batch-rename.png)

Select several items and press **F2**. **Ctrl+Tab** switches between the two modes:

- **Find and replace:** replace text in every name (tick Match case if needed).
- **Template and numbers:** build names from words in braces. Click one to add it:
  - `{taken}` and `{time}`: when the photo was taken, as 2026-08-26 and 14-30-05
  - `{camera}`: the camera's model, such as X-T5
  - `#`: a number; `###` pads to three digits. Start at sets the first one
  - `{name}` (the old name), `{ext}` and `{date}` (date modified)

  "Rome ##" gives Rome 01.jpg, Rome 02.jpg… and "{taken} {camera} ###" gives
  2026-08-26 X-T5 001.RAF. "Keep the extension" leaves the extensions alone.

The list shows every old and new name before anything happens, with problems in red
(a name used twice or already there, an empty name, a character Windows doesn't
allow). Enter renames; names can be swapped safely, and Ctrl+Z puts them all back. If
one file can't be renamed, none is.

**Photos.** The date and the camera come from the photo itself: Fujifilm RAF, most
other raw files, JPG, TIFF and HEIC. If it can't be read there, it is taken from the
XMP file. Photos without them keep their names.

- A raw photo and its JPG keep the same name and the same number, if you select both.
- Without a `#`, photos that would get the same name become "…-02", "…-03".
- Files with a photo's edits (`.xmp`, `.dop`, `.pp3`, and darktable's further versions
  such as `DSCF1_01.RAF.xmp`) are renamed along with it, selected or not, as
  programs find them by the photo's name. They are in the list with a +. Renaming a
  single photo takes them along too.
- darktable's library still has the old names. Import the folder there again: the
  edits come back from the XMP files. Then remove the old entries, which show a skull.

### Folder rules: sorting Downloads

Rules move files out of your Downloads folder by name, type, extension, size or age,
into folders you choose or to the Recycle Bin. Set them up in **Settings (F1) → Folder
rules**. **Add the usual rules** makes one per type: Images, Videos, Music, Documents,
Archives and Programs, each into its own folder inside Downloads.

![Settings: folder rules](img/28-folder-rules.png)

- **The first rule in the list that fits a file decides.** A new rule goes on top; Up
  and Down change the order.
- A rule can have several conditions, and need all of them or any of them.
- The folder can be a plain name (inside Downloads) or a full path. `{year}`,
  `{month}`, `{day}`, `{kind}` and `{ext}` are filled in from the file, so
  `Images/{year}` gives `Images/2026`. The date is the file's modified date.
- **Folder to sort** can be another folder than Downloads.

**Ctrl+Shift+D** (or right-click the empty part of the folder, or Ctrl+K) shows what the
rules would do. Untick a file to leave it, then press Enter to sort. **Ctrl+Z** puts
everything back.

![Preview before sorting](img/29-sort-preview.png)

**Sort new files by themselves** is off until you tick it. While CircleBack is open, a
new file is then sorted a few seconds after its download is complete. Files that were
already there are not touched, not even when you edit or rename them, and files that
arrive while CircleBack is closed wait until you sort. The status bar says what was
sorted and has its own **Undo**; Ctrl+Z stays with what you did yourself. Rules with
"older than" only run when you sort, because files out of a ZIP arrive with old dates.

Rules never replace a file (a taken name gets a number, like "photo (2).jpg"), never
delete permanently, and leave folders, hidden files, unfinished downloads and files in
use alone.

### Sending files to nearby devices

Send files straight to another computer or a phone on the same network, with no cloud
and no cable. The other computer needs CircleBack; a phone needs the free
[LocalSend](https://localsend.org) app (Android and iPhone).

1. On the receiving computer, click **Nearby** at the bottom of the sidebar. On a phone,
   open LocalSend.
2. On this one, select files or folders and press **Alt+S** (also **Send** above the
   files, the right-click menu, or Ctrl+K). With nothing selected, the folder you are in
   is sent; the window names what will go.
3. Pick the device: ↑ ↓ and Enter, or its **Send** button.
4. The other side is asked, and nothing is copied before it says yes.

![The Nearby window](img/30-nearby.png)

![The question on the receiving computer](img/31-nearby-question.png)

To send from a phone to the computer, click **Nearby** on the computer, then choose the
files in LocalSend on the phone and tap the computer's name.

- **Pair** two computers to skip the question from then on: press **Pair…**, check that
  both screens show the same six digits, and confirm on both. For a phone, tick **Always
  accept files from this device** when it sends something. **Stop trusting** in the
  Nearby window takes it back.
- Files land in **Downloads**, or in the folder you choose in the Nearby window. **Save
  here** in the question puts them in the folder you're looking at. Nothing is replaced:
  a taken name gets a number, like "photo (2).jpg".
- While files arrive or go out, the speed and the time left show in the Nearby window, or
  under the file list when that window is closed.
- If the connection drops between two computers, **Send again** goes on where it stopped.
- Other devices can see this computer only while the Nearby window is open. Tick
  **Receive whenever CircleBack is open** to be reachable all the time.
- Transfers are encrypted between the two devices, and go straight from one to the other.

**A device doesn't show up?** Both must be on the same network (guest Wi-Fi often keeps
devices apart). Press **Search again**, or **Add by address…** and type the other
device's IP address. The first time, Windows may ask whether CircleBack may use the
network: allow it on private networks. On Linux with a firewall, open port 53317 for TCP
and UDP.

## 10b. Recent, Starred, git, info and terminal

**Recent** (in the sidebar under Home) lists the files you opened from CircleBack and
the folders you spent time in, newest first and grouped by day. **Starred** lists
everything you starred: press **Ctrl+D** (or right-click → Star) on any file or
folder; starred items carry a small gold star on their icon. Both open like search
results, so sorting and groups work there too.

![Starred items](img/20-starred.png)

**Git status.** Inside a git repository, icons get a dot: orange for changed files
(and folders with changes inside), green for added, a green ring for new files git
doesn't track yet, red for conflicts and deletions. Hover over the dot for the
details. It needs git to be installed; turn it off in the **⋯** menu.

![Git dots on changed files](img/21-git.png)

**Info panel (F11).** The preview pane always lists what it knows about the item;
F11 makes it an info panel with a small preview and all the details: picture size,
date taken, camera, lens, exposure, focal length and GPS position for photos; title,
artist, album, year, track, length and quality for music (MP3, FLAC, OGG, M4A, WAV
and more). F11 again brings back the big preview.

![The info panel for a photo](img/19-info.png)

**Terminal (F4).** A terminal opens under the files (PowerShell on Windows, your
shell elsewhere) in the folder you are in, and follows you as you move around
(untick "Follow folder" to stop that). Click in it or press F4 to type; everything
you type goes to the shell. **F4** hides it again when it has the keyboard; Alt+arrows
or a click elsewhere go back to the files. Scroll with the mouse wheel to see
earlier output. Ctrl+L is now the key for typing a path.

![The terminal following the folder](img/18-terminal.png)

**Network shares.** Type `\\server\share` (or `smb://server/share`) in the path bar to
open a shared folder like any other; `\\server` alone lists its shared folders.
Windows' own sign-in is used, so a share that asks for a password works once Windows
knows it (open it once in Explorer or with `net use`).

## 11. Settings and keyboard shortcuts

![Settings: keyboard shortcuts](img/08-settings.png)

Open Settings with **F1**, **Ctrl+,**, the **Settings** button (cog) at the bottom of the sidebar, or **⋯ → Settings and shortcuts**. Esc or the **×** closes it.

- **General:** on Windows, CircleBack as the default file manager (see below); whether sorting applies to one folder or all folders, thumbnails
  (small pictures in the lists, size in the Thumbnails layout), hidden files, git
  status, searches in a new tab, and whether the terminal follows the folder.
- **Design:** pick the look of the whole app. **Classic** is the original dark
  slate and teal; **Swiss** is white with black rules, one red accent and a big bold
  folder title; **Fluent** feels native on Windows 11 (mica sidebar, white rounded
  sheet, blue accent bars); **Bento** turns every panel into a rounded tile with a
  lime focus color; **Glass** frosts the window over your blurred wallpaper, with
  pill-shaped buttons, see-through menus and a near-solid sheet that keeps file names
  easy to read (its **Clearness** setting says how much of the wallpaper shows; other
  windows behind CircleBack don't show through). Each design keeps its own settings: theme (match Windows, dark
  or light), accent color (the design's own, a preset or any color), how the
  selected row looks (tint, bar, solid accent, solid ink), corner radius, space
  between panels (above 0 every panel is a tile), bold lines, the big folder title,
  the design's font, and the layout: sidebar left or right, preview pane at the
  right or below the files, top bar at the top or the bottom. **Reset to defaults**
  puts one design back as it ships. The **⋯ → Design** menu and the command palette
  (type "design") switch designs too.
- **Search:** the state of the list of file names that makes searches fast.
- **Folder rules:** rules that sort your Downloads folder, see
  [Folder rules](#folder-rules-sorting-downloads).
- **Top bar:** choose what the top bar shows and in what order. Tick or untick
  each item (Back/Forward/Parent, path, file buttons, layouts, Sort, Split, Preview,
  and extras such as Info panel, Terminal, Star, Hidden files and Settings). Drag a
  row by its handle, or use **Up/Down** (Alt+Up/Down moves the picked row).
  **Reset the top bar** goes back to the default. Right-clicking an empty part of
  the top bar opens this page.

  ![Settings, Top bar page](img/25-top-bar.png)
- **Keyboard shortcuts:** every command and its keys. Click **+** and press the new
  key combination to add one (Esc cancels). Click a key to remove it. **Reset**
  restores one command; **Reset all** restores everything. If a key already belongs
  to another command, it moves to the new one and the status bar says so. Plain
  letters need Ctrl or Alt, so typing to filter keeps working.
- The list at the bottom shows the few keys that can't be changed (arrows, Enter,
  Esc, Backspace, Tab, typing, and Ctrl+C/X/V).
- **Help and guide:** a link to this guide and some quick tips.

Ctrl+Tab moves between the pages.

**Install and update (Windows):** run **CircleBack Setup**
(`CircleBack-Setup-<version>.exe`). Pick **Just for me** (no administrator rights) or
**For everyone** (Program Files). Setup adds CircleBack to the Start menu, to
**Settings → Apps** (uninstall it there) and to **Open with** for .zip, .7z and .tar
archives (choose **Always** there to open archives with CircleBack's Extract window by
double-click). To pin to the taskbar, open Start, find CircleBack, right-click it and
choose **Pin to taskbar**.

**Updates:** CircleBack looks for a new version on its GitHub Releases page once a day
when it starts. When one is out, a window asks whether to update and lists what's new
(after updating, **What's new** shows once, see below). The status bar also shows
**Update to x.y.z**: click it and
CircleBack downloads the new CircleBack Setup, checks it, closes, updates and starts
again. Right-click the button for **What's new** or **Later**. With **Download updates
in the background** on (Settings → General → Updates), the new version downloads
quietly and installs when you close CircleBack. **Check now** is on the same page and
in the command palette (**Check for updates**). On Fedora the update is the new RPM,
installed with dnf after you approve it with your password; CircleBack then offers to
restart. You can still update by running a newer Setup by hand.

**What's new** shows each new feature as a card: what it is for, a small picture of
where it is, the button or menu that opens it, and its key. **Show me** points at the
real button in the window, step by step; click the button itself, or **Next** (Enter).
Esc goes back to the cards. Features you haven't used yet have a **New** mark in the
sidebar, on buttons and in the right-click menu, until you use them or two weeks have
passed. Open the cards again from the **⋯** menu, Settings → **Help and guide** or the
command palette.

Without Setup, CircleBack also runs straight from the downloaded exe, but Windows only
offers **Pin to taskbar** for apps in the Start menu. In **Settings → General**, click
**Install for this user**: CircleBack copies itself to
`%LOCALAPPDATA%\Programs\CircleBack` (no administrator rights), adds a Start menu
shortcut and restarts from there. Then open Start, find CircleBack, right-click it and
choose **Pin to taskbar**. You can delete the downloaded folder afterwards. If
something goes wrong at startup, CircleBack writes `%LOCALAPPDATA%\CircleBack\circleback.log`.

**Default file manager (Windows):** at the top of the **General** page of Settings, tick
**Open folders in CircleBack instead of File Explorer**. Folders you open from the
desktop, shortcuts and other programs, and **Win+E**, then open in CircleBack. Only
your own account is changed (no administrator rights needed). Untick it to go back to
File Explorer; if you move CircleBack.exe to another folder, tick it again. Special
places such as Control Panel and the Recycle Bin still open in Explorer.
To look at a folder with Explorer anyway, right-click it and pick **Open in File
Explorer** (or press **Ctrl+K** and type "explorer"). If CircleBack won't start, or
CircleBack.exe was moved or deleted, run `CircleBack.exe --restore-explorer` (from
the Run box, Win+R) to give folders back to Explorer.

**Memory cards and USB sticks:** a card that isn't ready yet (still mounting, or
waiting on Windows' "scan and fix" question) is tried again by itself for a while,
and the drive list updates when a card goes in or comes out. If a folder can't be
read, CircleBack says why in plain words, with **Try again** and **Open in File
Explorer** buttons. Windows' "There's a problem with this drive" message is Windows
itself: cameras often leave the card marked as not cleanly removed. Scanning is safe
and makes the message go away; "Continue without scanning" is fine too.

Look and feel lives in the **⋯** menu: theme (dark, light or match the system), accent
color, hidden files, fields, and whether the tabs sit in the title bar (turn it off
to get the standard title bar; on Windows that keeps Snap Layouts).
**Settings → General → Window** has the same switch and puts the close, minimize
and maximize buttons on the left or the right.

## 12. All default shortcuts

| Action | Default keys |
|---|---|
| Command palette | Ctrl+K, Shift+F10 |
| Search / filter this folder | Ctrl+F |
| Search everywhere | Ctrl+Shift+F |
| Full-screen preview | Space |
| Type a path | Ctrl+L |
| Terminal panel | F4 |
| Info panel | F11 |
| Star / unstar | Ctrl+D |
| Back / Forward / Parent | Ctrl+Left / Ctrl+Right / Ctrl+Up |
| Sidebar / up a row / down a row / files | Alt+Left / Alt+Up / Alt+Down / Alt+Right |
| Refresh | Ctrl+R, F5 |
| New tab / Close tab | Ctrl+T / Ctrl+W |
| Next / Previous tab | Ctrl+Tab / Ctrl+Shift+Tab |
| Split view on/off | Ctrl+Shift+E |
| Compare two folders | F3 |
| Copy / Move to other pane | F5 / F6 (split view) |
| Columns / Details / Thumbnails layout | Ctrl+1 / Ctrl+2 / Ctrl+3 |
| Drives: all drives and their free space | Ctrl+4 |
| Clean up: duplicates, large files and more | Ctrl+5 |
| Drive map: what fills a drive, and which folders grew | Ctrl+6 |
| Wider / narrower column | Ctrl+Shift+Right / Ctrl+Shift+Left |
| Fit column / all columns to content | Ctrl+Shift+W / Ctrl+Shift+A |
| Bigger / smaller pictures (thumbnails, row height) | Ctrl+Plus / Ctrl+Minus, Ctrl+mouse wheel |
| Preview pane on/off | Alt+P |
| Show hidden files | Ctrl+H |
| Select all | Ctrl+A |
| Rename | F2 |
| Delete / Delete permanently | Delete or F8 / Shift+Delete |
| New folder | Ctrl+Shift+N, F7 |
| Copy path | Ctrl+Shift+C |
| Properties | Alt+Enter, Ctrl+I |
| Extract to a folder / extract here / Extract window | Ctrl+E / Alt+E / Ctrl+Shift+X |
| Sort Downloads by your folder rules (preview first) | Ctrl+Shift+D |
| Send the selection to a nearby computer or phone | Alt+S |
| Compress to ZIP file | Alt+Z |
| Undo last file operation | Ctrl+Z |
| Mark item / mark and move down | Ctrl+Space / Insert |
| Selection mode | Ctrl+M |
| Select by pattern / invert selection | Ctrl+S / Ctrl+Shift+I |
| Batch rename | F2 with several items selected |
| Sort menu | Ctrl+Shift+S |
| Sort by name / date / type / size | Ctrl+Shift+1 / 2 / 3 / 4 |
| Settings | F1, Ctrl+, |

All of these can be changed in Settings.
