# TidyDrive user guide

How to use TidyDrive day to day. To set it up, see [install.md](install.md). For the exact rules behind what it
says, see [how-it-works.md](how-it-works.md).

Press **F1** (or **?**) on any page for **Keys and mouse**: every key, and who may use it.

## The words used

| Word | Meaning |
| --- | --- |
| **Archive** | The folder tree TidyDrive looks after. Your set-up may give it another name |
| **Main folder** | The folder you say is the real one, for photos, documents and so on |
| **Copy** | A file or folder with exactly the same content as another |
| **Only here** | There is no other copy. Think twice before removing it |
| **Safe Bin** | Where removed things wait, on the same disk, until you put them back or their time ends |
| **Plan** | The list of what an action will do. You see it before anything happens |

## Start here

1. Log in. The owner leaves the name empty.
2. Under **More, Overview**, press **Scan now**. The first scan takes a while. You can close the browser.
3. Open **Folders**. Say which folders are your Main folders (**Make Main folder**). Nothing moves; only the
   marks change.
4. Look at what is marked *whole copy*. Those are the easy wins.
5. Open the **Plan**, read it, and press its button. What it takes goes to the Safe Bin.

## Scans

TidyDrive keeps its own list up to date after what **it** does: copy, move, rename, delete, put back. If you
change files another way (from a Windows PC, say), press **Scan now**, or let the nightly scan find them.

On **More, Overview** you can turn the nightly scan on or off and choose its time, and **Pause** scans.
There you can also turn the nightly pause on or off and choose its times: in that window no scan or export
reads; copies, previews and clean-up checks you start still read. Until you set it there, the config file's times count. A nightly scan set inside that window (03:00 is the default) waits for its end.

## Folders

A tree on the left, the folder's contents in the middle, and why it has its mark on the right.

- **Ctrl+K** finds a folder or a file by name.
- Tick rows with **Space**; **Alt+A** ticks everything shown and **Alt+U** unticks.
- **Merge with another folder** joins two folders. You can also merge several into one. Merges wait in a queue
  and run one at a time.
- **Hide Safe Bin folders** and the width of each section are yours to set.

## Two panels

A file manager: a folder on each side. Each row has one badge and says where else the file is. **Tab** changes
side, **Enter** opens, and on a file with copies shows where a copy lives.

## Working with files

The owner can do all of these, from the buttons, the right-click menu, drag and drop, or the keys. Every one
shows its Plan first.

| Action | Key | Good to know |
| --- | --- | --- |
| Copy | F5 | A copy is read back and checked. A taken name becomes `name (2)`; nothing is replaced |
| Move | F6 | Within one disk it is a rename. To or from a drive it copies, checks, then puts the originals in their Safe Bin |
| Rename | F2 | |
| Rename many | Shift+F2 | Find and replace, numbering or capitals. You see every new name first |
| New folder, new file | F7, Shift+F4 | |
| Delete | F8 or Delete | Goes to the Safe Bin |
| Cut, copy, paste | Ctrl+X, Ctrl+C, Ctrl+V | Nothing happens to files until you paste |
| Undo | Ctrl+Z | Your last action, also from the bar below |

Long actions run as **Jobs** (**More, Jobs**): you can watch them, stop them, and see what was done and what
was left out. Copies, moves and deletes go on after a restart; an upload cut off by one is ended.

**Family members** cannot use the file actions in the table above. In their own folders they can set Main
folders, merge, bring over the files that are only in another folder, move extra copies to the Safe Bin and put
them back. With drives they can scan, Copy to Archive and eject. **Viewers** only look.

### Upload and download

- **Upload** (owner): press **Upload**, or drop files or a folder on the page. One file may be up to 64 GiB,
  and one upload up to 200,000 files. Keep the page open until it has been sent; an upload
  that receives nothing for 10 minutes ends.
- **Download**: one file from its row or the preview; several ticked things together as one zip.

## The Plan and the Safe Bin

The Plan takes only extra copies, and says for each which copy stays. Before each move TidyDrive reads the file
and the kept copy again, and leaves the file where it is if anything is not right: it changed, it is open for
writing, it changed in the last 24 hours, or the kept copy is gone.

In the **Safe Bin** you can:

- **Put back** one item or a whole batch. If the old name is taken, the file comes back as `name (restored)`.
- See the kept copy.
- (Owner) **Delete now**, or let the time run out (30, 90, 180 or 365 days, or keep until you delete it).

A file with no other copy never leaves by itself: you delete it by hand, typing the words shown.

**History** has one plain sentence for every action. **Restore points** (on ZFS) let you open the Archive as it
was before the first clean-up of a day, and copy a file back.

## USB drives

Plug a drive into the server. It appears on **Drives and shares**, opened **read-only**. This needs the drive
helper on the server ([install.md](install.md#usb-drives-and-windows-shares)).

**Which drive formats open:** every drive opens read-only first.

| | Opens |
|---|---|
| Windows and most sticks | NTFS, exFAT, FAT |
| Linux | ext2, ext3, ext4, XFS, Btrfs, F2FS, JFS, NILFS2, ReiserFS, SquashFS, EROFS |
| Mac | HFS+, HFS, APFS |
| Discs | CD, DVD and Blu-ray data discs (ISO 9660, UDF) |
| Locked drives | BitLocker and LUKS, with the password or the recovery key |
| Drive sets | Linux volume groups (LVM), Linux RAID, Windows dynamic disks. Plug in the drives of the set |

- **Allow changes** is offered only for NTFS, exFAT and FAT, and not inside a lock or a set.
- **Does not open**, and the page says so: ZFS pools (opening one could stop the server's own storage), ReFS,
  Mac drives that are locked (FileVault) or part of a Fusion Drive, bcachefs, Reiser4,
  VMware (VMFS), BSD (UFS) and other rare kinds. Locks that open only with a security key or on their own
  computer stay locked too.
- What is needed on the server for some of them (private Linux folders, locked drives, Mac APFS): `bindfs`,
  `cryptsetup-bin`, `libfsapfs-utils`.
- On a JFS drive written with an unusual character set, some letters of a name can show as "?".

- **Scan only** says what is new and what the Archive already has. It changes nothing.
- **Copy to Archive** brings only what the Archive does not have yet, into the folder you pick. Files it
  already has can show in the new folder as **second names**, so the folder looks whole without using more
  space. A second name is not a second copy: change the file under one name and it changes under the other.
- **Allow changes** (owner; not offered for every drive) lets you rename, move, delete or copy to the drive.
  What you delete there goes to a Safe Bin on the drive itself.
- **Eject** before you unplug.
- Nothing in a drive's own Safe Bin goes by itself.
- Family can open, preview and download everything on a plugged-in drive or connected share (not folders
  hidden in the config).

A copy on a drive never counts as a kept copy: drives get unplugged.

## Windows shares

A shared folder of another computer at home can be added on **Drives and shares**. It is always read-only:
TidyDrive looks and copies from it, and never changes it. Only the owner adds, connects or removes a share;
family can look into it and copy from it. The password is kept in a
locked file on the server.

## Immich

If you use [Immich](https://immich.app/), put the photos you want gone in an Immich album named **To delete**.
On **More, Immich**, enter Immich's address (owner only; Immich version 4) and a key that can only read (`album.read` and `asset.read`).
TidyDrive finds those photos in the Archive, and you delete the ticked ones to the Safe Bin as usual. It never
changes anything in Immich.

## People

On **More, People** the owner adds:

- **Family**: their own folders, their own Safe Bin view and History, and any folder you share with everyone.
- **Viewers**: look only, at the folders you choose and the shared ones. With no folder chosen, a viewer sees everything.

Give a new person their **Password link**; it works once.

## Other pages under More

**Findings** (every set of copies), **Main folders**, **By folder**, **Trust test** (do you and TidyDrive agree
on which copy stays?), **Protected** and **Leave alone** (never suggested for removal), **Spot-check** (check
findings by hand) and **Advanced** (scans, skipped files, full hashes).

A Protect mark is removed where it shows: press **Remove protect…** on a protected copy in a finding, on the
folder shown in **Folders**, or in **Details** of Two panels. It asks first and shows what the mark covers. The
**Protected** page has all marks, as a tree, a list or icons.

## When something looks wrong

- Run `tidydrive doctor` on the server. Every line starts with `ok`, `note` or `PROBLEM`.
- **A clean-up moved nothing, and each file says it cannot tell whether another program is writing to it.**
  TidyDrive is running as a user who does not own the files. See [install.md, step 9](install.md#9-allow-clean-ups).
- **A file is missing from the lists.** Files changed in the last 10 minutes wait for the next scan: wait, then
  press **Scan now**.
