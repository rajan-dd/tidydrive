<div align="center">

# TidyDrive

**Clean up years of hand-made backups, without risking a single file.**

A self-hosted duplicate finder and careful file manager for home and small-office file servers.
It finds the exact copies, whole folders included, and explains them in plain words.
Nothing is ever deleted on the spot.

[![License: MIT](https://img.shields.io/badge/license-MIT-2f7d6d.svg)](LICENSE)
![Rust](https://img.shields.io/badge/made%20with-Rust%20%2B%20Svelte-2f7d6d.svg)
![Self-hosted](https://img.shields.io/badge/self--hosted-Linux-2f7d6d.svg)
![Status](https://img.shields.io/badge/status-0.2%20in%20daily%20use-2f7d6d.svg)

<img src="docs/screenshots/folders.png" alt="The Folders screen: a tree of the archive where each folder has one mark (Main folder, whole copy, partly a copy, only here) and its size" width="900">

</div>

---

## The story behind it

Most families and small offices back up the same way: plug in a drive, copy everything to a new folder,
call it `Backup 2019`. A year later, `Backup 2020`. Then an old laptop dies and becomes `Old PC dump`.
Phones are copied off "just in case", twice. After ten years the server holds the same photos four times,
nobody knows which folder is the real one, and nobody dares to delete anything, because one wrong click
could lose the only copy of a wedding album.

The usual duplicate finders answer the wrong question. They list ten thousand single files that look the
same and ask you to tick boxes. What a person actually wants to know is simpler:

> *"Is `Backup 2019/Photos` just an old copy of `Photos`? Can it go? What would I lose?"*

TidyDrive was built to answer exactly that, on a home server, for people who are not technical, with
safety taken more seriously than speed. It started on a family home server with years of hand-made backups,
and grew through many rounds of design reviews into what it is now.

## What you gain

- **Space back.** Repeated backups are often mostly copies. TidyDrive shows exactly how much
  each folder could free, counted honestly (a hard-linked file counts once).
- **Order back.** Pick a *Main folder* for your photos, documents and work. Every other folder is then
  marked as a *whole copy*, *partly a copy* or *only here*, so you can see at a glance what is real.
- **Peace of mind.** Nothing is deleted on the spot. Clean-ups go to a Safe Bin on the same disk, every
  move can be put back, and a file with no other copy is never suggested for removal.
- **Something the whole family can use.** Plain words, one mark per folder, a phone layout, and separate
  logins so each person sees and tidies only their own folders.
- **No new chores.** One program, no database server, no cloud, nothing to sync. It reads politely
  in the background and stays out of the way of backups.

## Safety first: the promises

These are not settings. They are how the program is built, and the tests check them on every change.

1. **Finding copies only reads.** One module reads the disk, and a check in the test suite proves it
   holds no call that could write. With the folder mounted read-only, nothing can move at all.
2. **Proof, not likelihood.** Two files are called equal only when their full BLAKE3 hashes match.
   Two folders are equal only when every name and every file inside match.
3. **When in doubt, leave it out.** A file that changes while it is read, or a folder with anything
   unreadable in it, is never called a copy. A missed duplicate costs some space; a wrong one costs a file.
4. **Never the last copy.** The safety engine refuses any move that would leave a file with no kept copy,
   and it checks again on the disk, just before each move. A copy on a USB drive or in the Safe Bin
   does not count as kept.
5. **Everything can be put back.** A clean-up is a rename into a hidden Safe Bin on the same disk.
   Times, owners and permissions stay. Put back a whole batch or one file, even without the database.
6. **Nothing goes for good without a choice.** You choose how long the Safe Bin keeps things (30, 90, 180,
   365 days or until you delete them). The kept copy is read again before anything is removed.
7. **A record of everything.** History has one plain sentence per action. Lines are only ever added,
   and each carries the hash of the one before, so a changed line is found.
8. **Restore points.** On ZFS, one snapshot is taken before the first clean-up of each day.

## Screenshots

All screenshots use a made-up archive.

| | |
| --- | --- |
| <img src="docs/screenshots/main-folder-decide.png" alt="Making Photos the Main folder: a dialog lists what would change, and says nothing moves"> | <img src="docs/screenshots/two-panels.png" alt="Two panels: a Main folder on the left with KEEP badges, a backup copy on the right with an EXTRA badge"> |
| **Decide a Main folder.** It shows what would change first. Nothing moves, and Undo is one click. | **Two panels.** A file-manager view with one badge per row and where else each file lives. |
| <img src="docs/screenshots/plan.png" alt="The Plan: 6.58 GB would move to the Safe Bin, each line with its reason and the kept copy"> | <img src="docs/screenshots/move-to-safe-bin.png" alt="The move dialog: 171 files can go to the Safe Bin, kept for 30 days, each with its kept copy"> |
| **The Plan.** Every line says why, and which copy stays. Only what is Sure, unless you choose more. | **One named button.** It says exactly what it will do, and for how long the Safe Bin keeps it. |
| <img src="docs/screenshots/safe-bin.png" alt="The Safe Bin: each item with its kept copy, the date it goes for good, Put back and Show me the kept one"> | <img src="docs/screenshots/preview.png" alt="Preview of a picture in the right panel, with Open in a new tab and Download"> |
| **The Safe Bin.** Put back, see the kept copy, or delete now. Nothing goes before its date. | **Preview.** Pictures, PDFs, videos, sound and text, right beside the list. |

<p align="center"><img src="docs/screenshots/history.png" alt="History: one plain sentence for every action" width="700"><br><b>History.</b> One plain sentence for every action, with Put back where it still applies.</p>

## Features

### Finding copies

- Exact duplicate **files and whole folders**. Only the top folder of a copied tree is shown, so
  "this whole backup is a copy" is one line, not two thousand.
- Fast where it can be: same size, then a partial XXH3 hash, then a full BLAKE3 hash, so most files are
  never read in full.
- Handles what real old backups contain: names that are not valid text, very deep paths, hard links,
  empty files, symlinks (never followed), program data and version history (left alone).
- Scans resume by themselves after a restart, a power cut or `kill -9`.
- A polite neighbour: speed limits for office hours and other hours, a nightly window with no reading
  at all, and a Pause button. (Operating system I/O priorities do little on ZFS, so TidyDrive limits itself.)

### Deciding what stays

- **Folders screen:** tree, contents and the reason side by side. One mark per folder: Main folder,
  could be the Main folder, whole copy, partly a copy, only here, not decided.
- **Main folders:** say which folder is the real one. The marks everywhere else follow at once.
- **A suggested copy to keep**, decided by ordered rules (Main folder first, then the more complete folder,
  not in a folder named like a backup, the clean name over `(1)` or `- Copy`, and so on). Each suggestion
  says why in one sentence, and how sure it is: *Sure*, *Probably* or *Please check*.
- **Protect** a file or folder, and **Leave alone** folders such as program data. Neither is ever
  suggested for removal. These choices are also kept in small files beside the database, so they
  survive a lost index.
- **Trust test:** 20 picks per rule with the suggestion hidden, to see whether you and TidyDrive agree.
- **Spot-check page** with ready `b3sum` and `diff` commands, and CSV or JSON export (every copy is
  read again before it is exported).

### Tidying up

- **The Plan**, then one button that names what it does ("Move 171 files to the Safe Bin").
- **Merge two folders** (Shift+F5 in Two panels), and **copy the only-here files into the Main folder**,
  so an old backup becomes a whole copy that can go in one step. A copy never replaces a file that is
  already there.
- **Safe Bin** with Put back for a batch or one file, also from the console (`tidydrive safebin put-back-all`).
- **History** and **restore points** (ZFS snapshots through a small root helper that can only touch its own snapshots).

### Looking around

- **Two panels**, as in a file manager, with keys as in Windows Explorer (arrows, Space, Enter, Backspace,
  Tab, typing filters by name) and Ctrl+K for every command and file name.
- **Places:** each panel opens the archive, a plugged-in USB drive, a Windows share or the Safe Bin.
- **Preview and download:** pictures, PDFs, videos, sound and plain text, shown safely (no scripts,
  sandboxed, checked against the file's first bytes). Several ticked things download as one zip.
- Works on a phone, with a bottom bar.

### Working with files

- Copy, move, rename, rename many, new folder and file, delete (to the Safe Bin), with drag and drop,
  cut and paste, and Undo. Each shows its Plan first, and nothing is ever replaced.
- **Upload** files and folders from your browser.
- Long actions run as **Jobs** you can watch and stop; copies, moves and deletes go on after a restart.

### Drives, shares and other places

- **USB drives:** scan to see what is new, copy only that into the Archive, show what the Archive already
  has as second names (no extra space), and, when you allow it, change the drive, with its own Safe Bin.
- **Windows shares** of other computers: look and copy from them, never change them.
- **Immich:** delete what you put in its "To delete" album, through the Safe Bin.
- Drives and shares need a small helper on the server
  ([install guide](docs/install.md#usb-drives-and-windows-shares)).

**Which drive formats open:** Windows, Linux and Mac drives, discs, locked drives (BitLocker, LUKS) and drive sets
(LVM, RAID, dynamic disks). The [list](docs/user-guide.md#usb-drives) is in the user guide.

### People

- **Owner:** everything.
- **Family:** a name, a password and their own folders. They see, plan and put back only there,
  with their own view of the Safe Bin and History.
- **Viewer:** looks only, at the folders you choose (all folders if you choose none).

## How it compares

There are good free tools for finding duplicates, and TidyDrive learned from them. They are built for a
different job: one person at a desktop, or a command line.

| | TidyDrive | Czkawka / Krokiet | rmlint | dupeGuru | fdupes / jdupes |
| --- | --- | --- | --- | --- | --- |
| Runs on a server, used from a browser | Yes | Desktop app | Command line | Desktop app | Command line |
| Whole duplicate folders | Yes, with marks | No | Yes (`--merge-directories`) | No | No |
| Explains which copy to keep, and why | Yes, in one sentence | No | Rules you write | No | No |
| Several people, each with their own folders | Yes | No | No | No | No |
| Undo for every clean-up | Safe Bin + History | System trash | Script you review | Trash | No |

If you are comfortable with a command line and work alone, rmlint is excellent. TidyDrive is for when
other people need to trust the result too.

## Requirements

| | |
| --- | --- |
| Operating system | Linux with glibc 2.34 or newer: Debian 12+, Ubuntu 22.04+, or an LXC container on Proxmox VE. Tested on x86-64 |
| CPU and memory | Small. One or two cores are enough; the service file caps memory at 1 GB |
| Disk for the index | A small SQLite file, far smaller than the data. Keep it off the disk being scanned if you can |
| File system being scanned | Any local Linux file system. ZFS is optional; with ZFS you also get daily restore points |
| Browser | Any current Chrome, Edge, Firefox or Safari, also on a phone |
| To build | Rust 1.91 or newer, a C compiler, and Node 22 (only at build time) |

Windows and macOS servers are planned, not built. The tree TidyDrive looks after must be on a local disk.

## Install

The short version is below. The full guide, including a Proxmox container, firewall, family logins,
restore points and upgrades, is in **[docs/install.md](docs/install.md)**. How to use it is in the
**[user guide](docs/user-guide.md)**.

### Try it on your laptop in five minutes

```sh
git clone https://github.com/rajan-dd/tidydrive && cd tidydrive
(cd web && npm ci --ignore-scripts && npm run build)
cargo build --release --locked

mkdir -p ~/td-try/data && chmod 700 ~/td-try/data
cargo run --release --example seed -- ~/td-try/archive 1   # a made-up family archive, about 2 GB, full of copies
cp deploy/config.example.toml ~/td-try/config.toml && chmod 600 ~/td-try/config.toml
```

Edit `~/td-try/config.toml` (use your real home folder in place of `HOME`):

| Line | Change it to |
| --- | --- |
| `data_dir` | `"HOME/td-try/data"` |
| `bind` | `["127.0.0.1:8420"]` |
| `allowed_cidrs` | `["127.0.0.0/8", "::1/128"]` |
| `expected_utc_offset` | your clock's offset, for example `"+01:00"`, or delete the line |
| `[root] path` | `"HOME/td-try/archive"` |
| `[root] require_read_only` | `false` (for this try-out only) |
| `[pause]` | a window you are not using, if you try it at night |
| `[safety] snapshots` | `"off"` |

Then:

```sh
./target/release/tidydrive set-password --config ~/td-try/config.toml
./target/release/tidydrive doctor --config ~/td-try/config.toml
./target/release/tidydrive serve --config ~/td-try/config.toml
```

Every `doctor` line should start with `ok` or `note`. Open
<http://127.0.0.1:8420/>, log in and press **Scan now**.

### On a server

1. Build once (above). The result is one file, `target/release/tidydrive`. A program built on Debian 12
   runs on Debian 12 and newer.
2. Copy it to `/usr/local/bin`, and the config to `/etc/tidydrive/config.toml` (mode 0600).
3. Mount the folder you want to check **read-only** at first. TidyDrive refuses to scan a writable mount
   until you say otherwise, so you can try it with no risk at all.
4. Add a service user, set the password, run `tidydrive doctor` until every line says ok or note.
5. Install `deploy/tidydrive.service` and the firewall in `deploy/nftables.conf`.

Step by step: [docs/install.md](docs/install.md).

## Configure

Everything is in one file. The example, [`deploy/config.example.toml`](deploy/config.example.toml),
explains every line. The ones you will change:

| Setting | Meaning |
| --- | --- |
| `bind` | Addresses to listen on. Default: only this machine. `0.0.0.0` and `[::]` are refused |
| `allowed_cidrs` | Networks that may open the pages |
| `[root] path` | The folder tree to look in |
| `[root] require_read_only` | Refuse to scan a writable mount. Default: true |
| `[root] hidden_prefixes` | Folders whose findings are never shown or exported |
| `[[root.leave_alone]]` | Folders never suggested for removal, such as program data |
| `[rates]`, `[pause]` | Reading speed in and out of office hours, and a nightly window with no reading (until you set it on More, Overview) |
| `[safety]` | Restore points on or off, the snapshot helper, the default time in the Safe Bin |
| `[drives]` | Where the drive helper is, and the folder Copy to Archive offers first |

## Commands

```text
tidydrive serve          --config FILE    run the web app
tidydrive doctor         --config FILE    check the set-up, in plain words
tidydrive set-password   --config FILE    set the owner's password
tidydrive add-family NAME FOLDER...       a family login for their own folders (password on standard input)
tidydrive add-viewer NAME [FOLDER...]     a login that only looks
tidydrive safebin list | check | put-back BATCH [ITEM] | put-back-all
tidydrive clean-up sure | probably ...    the Plan from the console, with the same checks
```

## How it works

```text
walk ──> same size ──> partial hash ──> full hash ──> file groups ──> folder fingerprints ──> folder groups
         (metadata)    XXH3, part       BLAKE3, all                   names + full hashes
```

Each step looks only at what survived the step before. The step and its place are stored in SQLite in
the same transaction as the results, which is what makes a scan safe to stop anywhere. The browser never
opens the disk itself: it names things by index numbers and places, and only one file
(`src/safe/disk.rs`) may change a tree.

All the rules, exactly as the code applies them: **[docs/how-it-works.md](docs/how-it-works.md)**.

## Security

TidyDrive is meant for your own network. **Do not put it on the internet**; use a VPN to reach it from
outside. Passwords are Argon2 hashes, wrong ones lock, requests from other sites are refused, and the
service runs under a tight systemd sandbox. Details and how to report a problem:
**[SECURITY.md](SECURITY.md)**.

## Tests

```sh
./test.sh
```

One command runs everything, and no change is done until it passes. It needs sudo and Docker for some
steps, and says which step did not run: type checks, Clippy with warnings
as errors, a check that the reading code cannot write, planted trees full of traps, random trees checked
against an independent reading, files changed while they are hashed, `kill -9` at every step and then
resume, 200 rounds of crashes at random points in moves and put backs, and a tree check after every
Safe Bin test (every file in exactly one place, same bytes, time, mode, owner and inode), and a drill
that runs the program as an ordinary user, so a wrong file owner is caught.
On real data, a cross-check with rmlint found 0 differences.

## Roadmap

| Phase | Delivers | State |
| --- | --- | --- |
| 1. Read-only finder | Walk, index, hashes, folder fingerprints, findings, login, export | Done; rmlint cross-check 0 differences |
| 2. Safe Bin | Safe Bin, put back, retention, History, restore points, family and viewer logins | Done |
| 2+. Folders and file manager | Folders screen, Main folders, Merge, file actions, upload, USB drives, Windows shares | Built |
| 3. Always-on | A nightly scan is built. File watcher and adaptive throttle | Partly planned |
| 4. Other platforms | Windows service, macOS, setup wizard | Planned |

TidyDrive will not become a backup program. Good ones exist; it sits beside them.
All of it, with the gate each phase must pass: [ROADMAP.md](ROADMAP.md).

## Contributing

Issues are very welcome, most of all with a small made-up tree that shows the problem. Please leave out
real file names. A change that touches reading, grouping or suggestions needs a test that fails without it.

If TidyDrive helped you, a star on GitHub helps other people find it.

## License

[MIT](LICENSE). Use it, change it, share it.
