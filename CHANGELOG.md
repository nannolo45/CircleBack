# What's new in CircleBack

Each version's list is what CircleBack shows when an update is out, and once
after it has updated. Keep the items short and in plain words, one line each.
New versions go at the top, under a "## x.y.z" heading. An item that starts
with "New " announces a feature: it also needs a Tip in src/app/news_ui.rs,
which shows people where it is and what it is for.

## 0.17.87
- Merging folders works as it did before 0.17.86 again: files with the same name, size and date are left alone without asking, and the message at the end counts them. You are asked only about files that differ

## 0.17.86
- Merging folders now asks about every file that is in both, also when the two look identical. Before, those were skipped without a word
- The question says when two files look identical (same size and date), and one answer can cover all of them. It never counts for files that differ, so nothing different is replaced or skipped by it

## 0.17.85
- Copies from a hard disk read the files in the order they lie on it, so the disk's head moves less. This helps most with many files
- Windows: between fast NVMe SSDs, several threads can copy one large file together. CircleBack tries it once a large file went at 1 GB/s or more, and keeps to whichever way is faster on your disks

## 0.17.84
- Ctrl+Z still works after a restart: CircleBack now remembers the last 100 file operations for 30 days. Before it undoes one from an earlier start, it shows what that was and asks
- Undo leaves alone what has changed since: a copy you edited stays, and nothing is put in the place of another file. CircleBack says what it left
- Undo of a copy that replaced a file keeps the copy if the old file is no longer in the Recycle Bin
- If a drive isn't connected, undo waits until it is, instead of giving up
- Fixed on Linux: renaming a file to the same name in other letter case could replace another file
- Undoing the rename of a photo brings its edits (XMP) along, also those you made since. They go back together or not at all

## 0.17.83
- New in batch rename: names from the date and time a photo was taken and its camera, such as 2026-08-26 X-T5 001.RAF. Select photos, press F2 and choose Template and numbers
- The files with a photo's edits (XMP, also darktable's second versions) are now renamed along with it, for one photo or many, so that the edits aren't lost. Batch rename shows them in its list
- A RAF and its JPG keep the same name and number. Photos of the same second get a number by themselves, and a photo without a date keeps its name
- Batch rename now does all or nothing: if one file can't be renamed, the others get their old names back

## 0.17.82
- New in the split view, Compare (F3): it marks what one of the two folders is missing and what is newer on one side, subfolders included. Good for checking whether a backup has everything
- One click copies what is missing to the other side, without replacing anything. Newer files are copied separately, and CircleBack asks before it replaces the older ones. Ctrl+Z undoes both
- While comparing, opening a folder opens the same one on the other side, and you can list only the differences
- Two folders can also be selected, right-clicked and compared from any view

## 0.17.81
- New Drive map in the sidebar (Ctrl+6): a map of what fills a drive, with a list next to it. Click a folder to look into it, or right-click a drive and choose Show what fills it…
- Folders show their size in the lists once their drive was scanned, and sorting by size works for folders too. A ~ in front means something in the folder was added or removed since the scan
- What grew shows which folders got bigger since an earlier scan
- On Windows drives the scan can read the whole drive at once as administrator, which takes a fraction of the time. If you say no, or on network drives, folders are read one by one

## 0.17.80
- New check when you move files to another drive: every copy is read back and compared before the original is deleted. If one differs or can't be read, the original stays. Moves take longer this way; you can turn it off in Settings > General > Moving files
- Folders can be merged: when a folder of the same name exists, Merge adds only what is missing, in all subfolders, and asks about files that differ. Ctrl+Z takes it back

## 0.17.79
- Fixed: in a small window, picking a folder in the column view left its contents out of sight, with no way to click into it. The folder and its contents now share the space, side by side
- When columns get narrow this way, dates and sizes make room so that names stay readable

## 0.17.78
- Fixed: files and folders changed on the same day now stay in order of their time when you sort by date and then by type. Before, they went by name
- Clicking Type after sorting by date or size keeps that order within each type, in every list

## 0.17.77
- Fixed: clicks on a file or folder in a list no longer get lost. A click that landed just between two names only marked the folder that was already open, which happened a lot in the column of the folder above
- A click also counts when the mouse button is held a little longer or the mouse moves slightly

## 0.17.76
- Fixed on Windows: a / typed into the search box to start a path stays a /. Before, it turned into the path of the open folder, with a \ at the end
- Paths typed with / open just like those with \, network paths such as //nas/photos too, and the suggestions work for both
- On Windows, a path like /Photos is looked for in the open folder first, then at the top of its drive

## 0.17.75
- Clean up asks less often which edits (XMP) to keep: if one of two darktable files holds everything that is in the other, the fuller one is used. Tags that darktable sets by itself no longer count as edits
- Copies that other programs keep of XMP files (.orig.xmp) are no longer listed as edits without their photo

## 0.17.74
- New list in Clean up, Edits without their photo (XMP): it finds XMP files that were left behind when their photo was removed or moved, and puts them next to the photo. The photo is found by its name, time and camera, in any folder. Ctrl+Z moves them back
- Clean up now looks after the XMP files when it removes copies of a photo: edits that only the removed copy has are kept with the photo that stays
- Where both photos have different edits, the copy is left alone and marked, and you choose which one to keep. Before this, Clean up didn't look at XMP files at all and left them behind
- Made to fit darktable: further versions of a photo come along, XMP files without any edits are not taken for other edits, and darktable notices the files at its next start (turn on "look for updated XMP files on startup" in its preferences)

## 0.17.73
- Searches show how far they are: a progress bar, how many folders are read and how many there are, the current folder, the speed and the time so far
- The time left shows wherever the number of folders is known. In the first search of a network drive it isn't: there you see the folders found so far
- Searching a network drive (NAS) again answers at once from the names read the last time. Every folder is then read again, so new files show up and deleted ones don't
- A search that was stopped or typed anew on a network drive goes on where the last one was, instead of starting over
- Reading network drives asks for more folders at the same time, and hidden folders are no longer read when hidden files aren't shown

## 0.17.72
- New view of your NAS's own recycle bin: the CircleBack bin window also shows what your network drive keeps in its own recycle bin, hidden folders too, with sizes: choose The network drive's own at the top. You can put things back or delete them for good there, which frees the space. Nothing in it is ever deleted by itself
- Some network drives have a recycle bin that looks empty from Windows but still holds deleted files. CircleBack now says so in the CircleBack bin window and after deleting for good, and that the space is free once you empty it on the drive's own web page
- Files only go into a network drive's own recycle bin if CircleBack can see them there afterwards, so that Ctrl+Z can always bring them back

## 0.17.71
- Going to a search result with Enter or a double-click no longer closes the search: the file's folder opens in a new tab, and the search stays in the tab beside it, on the same result
- Search everywhere is kept in a tab in the same way, and its window stays open when Ctrl+Enter opens a file

## 0.17.70
- Emptying the CircleBack bin on a network drive says where to look if the space isn't free: many network drives have a recycle bin that can only be seen on their own web page
- If a file disappears while its folder is being deleted for good, the rest of the folder is still deleted
- A part of the CircleBack bin that can't be read no longer looks as if it were empty

## 0.17.69
- The CircleBack bin works like any other list: Ctrl+click, Shift+click, Shift+arrows and Ctrl+A select, a click on a column title sorts (Shift+click adds a level), columns can be resized, and Filter and Sort offer the same choices as elsewhere. Start typing to find a file
- Search results, Recent, Starred, Search everywhere, Clean up and the bin now share the same Sort menu and the same way to select. Search results sort by up to three levels, and you can select several files in Search everywhere
- Typing in Recent or Starred filters that list instead of starting a search
- In Clean up, a click on a file only goes to it: tick with the box, Ctrl+click, Shift+click or Space
- Typing over search results no longer enters the first letter twice

## 0.17.68
- If your network storage (NAS) has a recycle bin of its own that is turned on, deleted files now go straight there instead of into the CircleBack bin first. Ctrl+Z still brings them back
- The CircleBack bin window shows which network drives have such a bin and opens it, because space there is only free once that bin is emptied
- Deletions show how many GB are gone and of how many, where that is known
- Deleting a large folder for good no longer stands still at one percentage: it shows the files gone, the current file and the time left, and says when the drive doesn't answer. Pause and Cancel work in the middle of a folder too
- Deleting files inside the recycle bin of a network drive asks and deletes them for good, instead of moving them to another bin

## 0.17.67
- Show in its folder now scrolls to the file, in the middle of the list, instead of stopping above it
- Clicking a file in a long list no longer scrolls it out of sight. The arrow keys, Page Up and Page Down and dragging a box around files also match the rows you see

## 0.17.66
- New Eject for USB drives, memory cards and discs: right-click the drive, or use the button on its card on the Drives page. CircleBack waits for running copies, closes what it has open there itself and tells you when it is safe to unplug
- If another program still uses the drive, CircleBack says so and leaves the drive connected

## 0.17.65
- A removal started in Clean up now shows at the bottom of the window wherever you are, from the comparison of the files to the end, with how far it is, the time left and Stop. A Clean up scan shows there too while you do something else

## 0.17.64
- Duplicates in Clean up are one line per file, however many copies there are. Below the list you see all of them side by side, with picture, folder and date: click the one to keep, or press its number, and the others are ticked. Keep all here decides for every file that is also in that folder
- Raw photos show their picture as a thumbnail (Fujifilm, Nikon, Sony, Canon CR2 and DNG), also where Windows has none

## 0.17.63
- Clean up remembers what it read of each file: the next scan reads only new and changed files, and a stopped scan goes on where it was. Copies are still compared in full before they are removed
- Clean up shows its last lists again after you close or update CircleBack, with your ticks and the time of the scan

## 0.17.62
- New bin for network drives and USB sticks. They have no Recycle Bin, so deleting there was for good. Delete now moves files to CircleBack's own bin on that drive, and Ctrl+Z brings them back. This works for Clean up, folder rules and Replace too
- Click CircleBack bin in the sidebar (it is there when you have such a drive) to put files back or delete them for good. They take up space on the drive until then
- You can have the bin delete files by itself after 1 to 90 days, in its window or in Settings > General. This is off until you turn it on

## 0.17.61
- Clean up lists can be grouped by folder: tick, open or keep a whole folder at once, and see where the files are that stay
- Clean up lists can be sorted by up to three things in a row, in the Sort menu or with Shift+click on a column title
- JPGs of raw photos are now found in any folder, not only next to the raw file. Before a JPG is removed, its picture is compared with the raw photo, and edited or cropped ones are left alone. Works with Fujifilm, Sony, Nikon, Canon CR2 and DNG files
- Clean up says which groups came up empty

## 0.17.60
- After an update, What's new shows each new feature as a card: what it is for, a small picture of where it is, the menu or button that opens it, and its key
- Show me on a card points at the real button in the window, one step at a time. You can click it right there
- Features you haven't used yet have a New mark in the sidebar, on buttons and in the right-click menu. It goes away once you use them, or after two weeks
- You can open What's new again at any time from the ⋯ menu, or in Settings under Help and guide

## 0.17.59
- Clean up: two network drives that lead to the same folder no longer make one file look like two copies. Before a copy is removed, CircleBack also makes sure that it isn't the file that stays
- Clean up has a Copy log button: what was found, how it was matched and which copy stays, as text to paste somewhere

## 0.17.58
- Clean up finds duplicates much faster, above all on network drives: it compares parts of the files instead of reading all of each one
- Before copies are removed, they are compared in full with the file that stays, and anything that differs is left alone. You see how long that takes and can stop it

## 0.17.57
- Windows: folders you had opened a subfolder of often couldn't be deleted, moved or renamed ("access is denied"), because CircleBack itself was watching the subfolder. It now lets go first
- When Windows refuses a change, CircleBack no longer always blames Controlled folder access. If a file in the folder is open in another program, it names the program
- The lists in Clean up have a Filter button (file type, size, date, drive) and a Sort button. The Sort button at the top, Ctrl+Shift+1 to 4 and Ctrl+F work there too, and you can click Folder to sort by folder

## 0.17.56
- Deleting a file or folder no longer selects the next one, so pressing Delete again can't remove something you didn't pick. The arrow keys go on from the same spot. This also works in search results

## 0.17.55
- New disk health check: click Health on a drive's card on the Drives page, or right-click a drive and choose Check disk health. CircleBack asks the disk itself and tells you in plain words whether it is good, needs watching or is about to fail, and what to do
- It also shows the disk's temperature, damaged spots, how much of its rated life is used and how long it has been running, where the disk reports them
- Some external disks answer only to an administrator on Windows; CircleBack then offers to check that way

## 0.17.53
- Several jobs run at the same time now: while files are being copied, moved or deleted, you can select, delete, rename or copy others. Before, each job waited for the one before it
- A job that needs the same files as one that is still running waits for it by itself, so nothing gets deleted halfway through a copy
- Clean up: you can go on ticking and send off the next files while the first ones move to the Recycle Bin. One copy of each duplicate still always stays
- When a job ends, it no longer moves your selection if you went on to something else, and its result shows at the bottom even while other jobs run
- The question whether to delete for good no longer takes Enter for a yes when it comes up by itself, and "This file already exists" ignores keys you were still typing

## 0.17.51
- Deleting on a drive without a Recycle Bin, such as a network drive, asks right away whether to delete for good. Before, it went through all files first and then started again from zero

## 0.17.50
- "Show in its folder" on the Clean up page opens the folder in a new tab, with the file selected. So does "Show" on a file you received with Nearby
- Clean up stays open in its own tab while you look at other tabs, with your list and ticks as you left them

## 0.17.49
- Clean up now shows how far a scan is and about how much time is left, for each of its three steps
- Clean up skips the recycle bins and snapshots that network storage keeps on its drives, such as #recycle, so files you already deleted there no longer show up as duplicates
- Clean up reads network drives faster: it asks for several folders and files at once instead of one after the other
- When some items can't go to the Recycle Bin, CircleBack says how many moved, how many stayed and why. Ctrl+Z now brings back all of those that moved
- Important fix for Windows: deleting on a network drive, or with the Recycle Bin turned off, removed files for good while CircleBack said they went to the Recycle Bin. Now they stay, and CircleBack asks first. Files on other drives that were deleted together with them are safe too
- Windows: CircleBack comes back to the front after the administrator prompt, and says why when Windows still refuses

## 0.17.48
- Making a ZIP is much faster: it now uses your processor's cores side by side, about 3 times as fast on a PC with 4 cores. The ZIP is as small as before and opens everywhere
- Photos, videos, installers and other files that are packed already go into a ZIP without trying to shrink them, which is faster still
- A file that can't be read, for example because another program has locked it, no longer stops the whole ZIP. CircleBack makes the ZIP without it and tells you which one is missing

## 0.17.47
- New Clean up page: pick one or more drives and CircleBack looks for duplicates, large files, old downloads, installers, unfinished downloads, old screenshots, JPGs next to raw photos and empty folders. Open it from the sidebar, with Ctrl+5, or by right-clicking a drive
- You tick what goes, it moves to the Recycle Bin, and Ctrl+Z brings it back. Duplicates are compared by their contents, and one copy always stays
- The Recycle Bin and old temporary files can be cleared at once, after a second click. System folders, programs, app data and hidden folders are never looked at for the rest

## 0.17.46
- You can now move the window by dragging its tabs, the top bar, the path box, the row of file actions or the line at the bottom. Before, only the empty bit after the tabs worked, and with several tabs open that was tiny

## 0.17.45
- Search results have column titles: drag the line between two to make columns wider or narrower, double-click it for the automatic width, click a title to sort
- Select several search results with Ctrl+click, Shift+click, Shift+arrows or Ctrl+A, then copy, cut, rename, delete, star, zip or send them together
- Ctrl+C and Ctrl+X now work on search results, and Ctrl+Shift+1 to 4 sort them
- Results that you rename, move or delete are updated in the list
- Renaming several items with long names no longer makes the window wider than the screen

## 0.17.44
- Windows: on a laptop, the window no longer opens partly off the screen with minimize, maximize and close out of sight. It also moves back into view after you unplug a monitor
- With many tabs open, the tabs get narrower instead of running under the window buttons

## 0.17.43
- CircleBack now speaks German, Italian and Russian as well as English. It follows the language of your system; Settings > General > Language picks another one
- New folders, copies, dates and sizes are named and written the way your language does it

## 0.17.42
- New Drives page, like "This PC" in Windows: every drive as a card with its kind, how full it is and the space left. Open it from the sidebar or with Ctrl+4
- Drives that are nearly full are shown in red, and a slow network drive no longer holds up the numbers of the others
- Linux: USB sticks and cards that come and go show up by themselves

## 0.17.41
- The percentage of a copy, and of the search list in Settings, stands beside its bar instead of on it, so you can read it in every design and color
- The empty part of progress bars is visible in every design
- Light designs: the chosen tab in Settings and other chosen options are readable (their text was white on a pale color)

## 0.17.40
- Windows: when you accept files from a phone or computer, the sender hears it at once instead of up to a minute later
- While files arrive or go out, the time left is easy to see, and it follows the current speed
- A device that asks to send you files is no longer hidden behind the "What's new" window

## 0.17.39
- The logo is a folder again, with a thinner "circle back" arrow in a darker shade of the folder's color instead of black
- With the Glass design, the logo is now slightly see-through

## 0.17.38
- The item count and what you have selected now sit under the files, apart from Nearby and Settings, which stay at the bottom of the sidebar
- In a narrow window, messages at the bottom are shortened instead of covering the item count
- The selection mode hint no longer covers the buttons above the files

## 0.17.37
- Settings has a Search page: it shows how far the list of file names is, a checkmark when it is ready, and what CircleBack is doing with it

## 0.17.36
- Opening a download, folder or archive from another app now uses the CircleBack window that is already open, in a new tab, and brings it to the front
- If CircleBack is closed, it opens with your saved tabs and adds a new one for what you opened

## 0.17.35
- New logo: a folder that is also a speech bubble saying "let's circle back", in your accent color
- The Glass design gets its own glassy version of the logo
- Windows and Fedora now show the same logo

## 0.17.34
- Searching is much faster: CircleBack keeps a list of file and folder names, so it no longer reads the whole disk for each search
- The list is made in the background the first time you start this version; searches already work while it is being made

## 0.17.33
- The path at the top now includes the folder or file you have selected; click the empty part of the box to copy its full path

## 0.17.32
- Fedora: "Restart CircleBack" after an update now restarts into the new version (it did nothing before)

## 0.17.31
- Right-clicking an open folder and choosing Send, Delete, Rename or Copy now works on that folder, not on an item inside it
- Double-clicking a folder no longer selects the first item inside it
- With search results showing, Delete, Rename, Copy and Send work on the result you picked
- The Nearby window no longer slows the computer down while it looks for devices

## 0.17.30
- Glass design: windows and dialogs, such as Send to a nearby device, are solid and easy to read
- Text in small buttons no longer touches the edges, and long names are shortened to fit
- In a narrow window, the bar above the files shows only icons instead of cutting off words
- Sort menu: the selected line's name is readable again

## 0.17.29
- When a new version is out, CircleBack asks if you want to update and lists what's new
- After an update, a short "What's new" shows once

## 0.17.28
- Send files to nearby computers and phones on your network (works with the LocalSend app)

## 0.17.27
- New Glass design: frosted panels over your wallpaper

## 0.17.26
- Much faster copying of big files and folders
- Copies keep the "downloaded from the internet" mark and links

## 0.17.25
- Folder rules: sort your Downloads folder by file type, with a preview first and undo
- Rules can run by themselves when new files arrive

## 0.17.24
- Clicking empty space in a parent column keeps the last column open

## 0.17.23
- CircleBack updates itself from GitHub: one click, or quietly when you close it

## 0.17.22
- Extracts RAR archives, including multi-part ones
- More kinds of split archives (.001, .partN, .aa) open as one

## 0.17.21
- Split archives (.7z.001, .z01 + .zip) extract in one go

## 0.17.20
- CircleBack Setup: a proper Windows installer, just for you or for everyone
- Archives get CircleBack under "Open with"
