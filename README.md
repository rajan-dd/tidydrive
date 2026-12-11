# TidyDrive

Find the exact copies hiding in years of hand-made backups, without risking a single file.

TidyDrive is a self-hosted duplicate finder for homes and small offices. One Rust program walks a folder tree,
proves which files and which whole folders are identical, and shows the result on web pages that a person who is
not technical can read. The pages and the database engine are inside the program: no database server, no Node
at run time, nothing to sync.

**It never deletes on the spot.** Finding copies only reads. Cleaning up moves extra copies to a **Safe Bin** on the
same disk, by a rename that never replaces anything, and every move can be put back. One part of the program, the
safety engine in `src/safe/`, can change the tree; it moves only what is in a Plan it made itself, and it checks again,
on the disk and just before each move, that a copy stays. While the tree is mounted read-only, nothing moves at all.

| | |
| --- | --- |
| Status | 0.2: finder plus Safe Bin. On real data, a cross-check with rmlint found 0 differences; the Safe Bin was rehearsed on a throwaway ZFS pool |
| Runs on | Linux, glibc 2.34 or newer. Windows and macOS are planned |
| Made with | Rust (Tokio, Axum, rusqlite), Svelte 5, SQLite in the program |
| License | MIT |

## Why another duplicate finder

Finding equal files is easy. Trusting a tool enough to act on the answer is the hard part, and a few design
choices follow from that:

- **Folders, not only files.** Repeated backups make duplicate *folders*. "Backup 2019/Photos is an exact copy of
  Photos" is one decision; two thousand single files are two thousand.
- **Proof, not likelihood.** Equal size and equal partial hash only rule files *out*. Two files are called equal
  only when their full BLAKE3 hashes match.
- **When in doubt, leave it out.** A file that changes while it is read, or a folder with anything unreadable in
  it, is never reported as a copy. A missed duplicate costs some space; a wrong one costs a file.
- **A polite neighbour.** The tree often sits on disks that people are using. TidyDrive limits its own reading,
  because I/O priorities from the operating system do little on ZFS.
- **Plain words.** The pages talk about copies, folders and space. Hashes are on the Advanced page.

## What it does today

- Exact duplicate files and exact duplicate folders, with only the top folder of a copied tree shown
- A suggested copy to keep, decided by ordered rules, with the reason in one sentence and how sure it is: Sure, Probably
  or Please check. What no rule settles is left to you, and nothing of it is called extra
- Homes: you say which folders are Home and which hold Old copies. TidyDrive proposes labels after a scan and shows what
  a label would change before you set it
- Two panels, as in a file manager: each side a folder, a tree, the details or every copy of the row opposite. Each
  row has one badge and one grey word for where else it is (also opposite, elsewhere, only here, not checked yet);
  "Show where this copy lives" opens the copy on the other side. Marking rows shows what they would free in the Plan.
  Keys as in Windows Explorer (arrows, Space marks, Enter, Backspace, Tab, typing filters by name); Ctrl+K for every
  command and file name. By folder is the same engine with a tree on one side
- Places: each panel, and the Folders screen, opens the Archive, any plugged-in USB drive (read live, one folder at a
  time) or the Safe Bin. Lists sort by name, size or time, folders first. A drive row says "in the Archive" or "new"
  after a scan of the drive, and where the copy is when you may see that folder
- Preview and download: pictures, PDFs, videos, sounds and plain text show in a Preview pane (F3 in Two panels); any
  file downloads. See Security for how this route is kept safe
- A By folder view with one badge for each file, and a Plan that shows what would move to the Safe Bin
- **The Safe Bin.** The Plan's button (it says what it does: "Move 2,314 files to the Safe Bin") moves the extra
  copies into a hidden `.tidydrive-safebin` folder on the same disk. Before each move the file and its kept copy are
  read again; a change, a link, something open for writing or changed in the last 24 hours, or a kept copy that is
  gone leaves that finding where it is. Two names of one file (hard links) are one copy, never two
- Put back a whole batch or one item, also from the console and without the index (`tidydrive safebin put-back-all`).
  A taken name gets "(restored)"; nothing is ever replaced
- Time in the Safe Bin chosen at the move: 30, 90, 180 or 365 days, or until you delete it. Before anything goes for
  good, History says so a day ahead, and the kept copy is read again; if it changed or went, the item is held for you.
  A file with no other copy stays until you delete it by hand, with typed words
- History: one plain sentence for every move, put back, removal, hold and refusal, with "Show me the kept one".
  Lines are only ever added; each carries the hash of the one before, so a changed or removed line is found
- Restore points: one ZFS snapshot before the first clean-up of the day, kept 14 days unless you keep it, through a
  small root helper (`deploy/tidydrive-snap`) that can only touch its own snapshots. Open one read-only and copy a
  file back
- Family logins: a name, a password and their own folders. They see the Safe Bin for their folders and can put
  back; everything else says who to ask
- A trust test: 20 picks for each rule with the suggestion hidden, to see whether you and TidyDrive agree
- "Could free" figures that count a physical file once and understand hard links
- Leave-alone rules: version history (`.svn`, `.git`, `.hg`) and the folders you choose, in
  the app or in the config, are never suggested for removal
- Protect marks: one copy, all copies of a file, a folder, or a folder with everything below it. A mark stays until
  you remove it
- A Spot-check page that picks random findings, with a ready `b3sum` or `diff` command to check them by hand
- CSV and JSON export; every copy is read and hashed again first, and what changed is dropped
- Scans that resume by themselves after a restart, a power cut or `kill -9`
- Rate limits for office hours and other hours, a nightly window with no reading at all, and Pause
- An owner login, family logins, and `tidydrive doctor`, which checks the set-up in plain words

## How it works

    walk ──> same size ──> partial hash ──> full hash ──> file groups ──> folder fingerprints ──> folder groups
    (metadata)             XXH3, part of    BLAKE3, all                   names + full hashes
                           the file         of the file

Each step looks only at what survived the step before, so most files are never read in full. The step and its
place are stored in SQLite in the same transaction as the results; that is what makes a scan safe to stop anywhere.

The browser never reaches the tree. The web layer reads the index and queues work; every read of the tree goes
through one module (`src/fsread.rs`), which can open for reading, list and stat and nothing else, and through one
gate (`src/gate.rs`) that holds the rate limits and the pauses.

The rules, exactly:

- Two files are equal only when their full BLAKE3 hashes match. Files of 256 KiB or less skip the partial hash.
  A file that is different in any way after hashing (size, times, inode, or its name now points elsewhere) is
  thrown out, flagged, and tried again next scan.
- Two folders are equal only when every name and every full hash inside match. A folder with anything skipped,
  changed or unreadable in it is never called equal.
- Files modified in the last 10 minutes wait for the next scan. Empty files are never reported. Symlinks are never
  followed, other file systems are not entered, and `.zfs` is left out. Hard links count as one file.
- "Could free" counts a physical file once, and only when every name of it is suggested for removal. The real space can
  be less, on file systems with snapshots or shared blocks.
- The suggested keeper, in this order: a protected copy; the copy in a Home, if its folder is at least as complete as the
  others; one in a folder already kept; the one in the complete set, when the other folder holds only a part of it; not in
  Old copies and not in a folder named like a backup; the shorter path; the clean name (not "(1)" or "- Copy"); and last the
  older file. Home against another Home is never decided; inside
  one Home, a clean name beats "(1)" and "- Copy". A copy in the fuller folder is never called extra. A file that belongs to
  two different sets stays in both. Suggestions agree with each other: none suggests keeping a copy another calls extra.
- "The fuller folder" counts the different contents directly in two folders. The other one is fuller when it holds at least
  half of this one's contents, and more of them. A file that was not read counts as a content of its own.
- A copy on a removable drive (`removable_prefixes`) or in a Safe Bin never counts as a kept copy.
- What you decide is in the index and in small files beside it, which a new index takes back: `protect-marks.json`,
  `leave-alone.json`, `folder-labels.json` and `trust-tests.json`.
- A copy that is protected or left alone is never an extra copy, and neither is a folder that holds one; the ordinary
  files in such a folder are then looked at one by one. A protected copy is the first choice to keep. A copy that is
  left alone is kept, but is never the reason why another copy can go.
- Capital letters do not matter in a leave-alone rule, and it matches whole names only. They do matter in a mark.
- Marks are in the index and in `protect-marks.json` beside it. If the index is lost, the next start takes the marks
  back from the file. If what a mark covers changes or disappears, the mark stays and the Protected page says so.
- An export made before something was protected, or before a rule changed, can no longer be downloaded.
- A hash is used again only if size, modified time, changed time and inode are all the same.
- Names are stored as raw bytes, so names that are not valid UTF-8 (common in old backups) work.
- Known limit: a file that is only hard-linked inside two folders, with no third copy, is not hashed, so those two
  folders are not reported as equal.

## Build

Needs Rust 1.91 or newer, a C compiler (for SQLite) and Node 22.

    (cd web && npm ci --ignore-scripts && npm run build)
    cargo build --release --locked

The result is one file, `target/release/tidydrive`. A program built on Ubuntu 24.04 runs on Debian 12.

## Configure

Copy `deploy/config.example.toml` to `/etc/tidydrive/config.toml` and change it.

| Setting | Meaning |
| --- | --- |
| `bind` | Addresses to listen on. Default: only this machine (`127.0.0.1:8420`). `0.0.0.0` and `[::]` are refused |
| `allowed_cidrs` | Networks that may open the pages. Default: only this machine |
| `expected_utc_offset` | Refuse to run when the clock is in another zone, as the pause is in local time |
| `[root] path` | The folder tree to look in |
| `[root] require_read_only` | Refuse to scan a tree that is mounted writable. Default: true |
| `[root] hidden_prefixes` | Folders whose findings are never shown or exported. Default: `Private-configs` |
| `[root] leave_version_history` | Leave everything in `.svn`, `.git` and `.hg` alone. Default: true |
| `[[root.leave_alone]]` | One more thing to leave alone: a `name` or a `path` below the root, and a `label` for the pages |
| `[rates]` | Reading speed in and out of office hours |
| `[pause]` | A daily window in which nothing is read |

The addresses in the example come from ranges for documentation and private use. Use your own.

## Run

    tidydrive set-password --config FILE    # asks twice, shows nothing; or reads one line from a pipe
    tidydrive doctor --config FILE          # checks the set-up, in plain words
    tidydrive serve --config FILE

Open `http://ADDRESS:8420/`, log in and press "Scan now".

<details>
<summary><b>Install in a container</b></summary>

1. Mount the archive read-only (in Proxmox: `mp0: /mnt/archive,mp=/srv/archive,ro=1`). Set the time zone with
   `timedatectl set-timezone`, and the same offset as `expected_utc_offset`.
2. `useradd --system --home /var/lib/tidydrive --shell /usr/sbin/nologin tidydrive`
3. Put the program in `/usr/local/bin`, the config in `/etc/tidydrive/config.toml` (`chown tidydrive`, mode 0600,
   folder 0700), and make `/var/lib/tidydrive` (tidydrive, 0700). Keep it off the disks being scanned.
4. Firewall: change the networks in `deploy/nftables.conf`, copy it to `/etc/nftables.conf`, then
   `systemctl enable --now nftables`. It refuses everything in but the networks you name. **A public IPv6 address
   must be blocked too**; this file does it. Check from outside.
5. `runuser -u tidydrive -- tidydrive set-password`, then `... tidydrive doctor`; every line must say ok.
6. `deploy/tidydrive.service` to `/etc/systemd/system`, then `systemctl enable --now tidydrive`. In an
   unprivileged container some sandbox lines need `features: nesting=1`.
7. Run as root only if a normal user cannot read the files.

Before you trust it: `doctor` is all ok, a full scan finishes and the tree is unchanged after it, and
`scripts/rmlint-compare.py` gives 0 unexplained differences. The Spot-check page picks 50 file groups and 10 folder
groups to check by hand as well.

</details>

## Test

    ./test.sh

One command runs everything, and a change is not done until it passes:

- page types and build, formatting, Clippy with warnings as errors
- a static check that the modules that read the tree hold no call that could write
- a planted tree with near-copies, hard links, names that are not text, very deep paths and look-alike folders
- random trees compared with an independent reading, and a test that all suggestions together never lose the last copy
- planted version history and program data, and random trees with random rules and marks: nothing that must stay is
  ever suggested or exported, and marks outlive scans, restarts, exports and a lost index
- files edited, replaced, grown or removed while they are being hashed
- `kill -9` in the walk, both hash steps and the folder step, then resume; login, forged requests and the export
- a real read-only mount (needs sudo without a password), and a comparison with rmlint when it is installed
- the Safe Bin, with a tree check after every test (every file in exactly one place, same bytes, time, mode, owner and
  inode): Put back first, against items planted in the bin, then keeping a copy, moving, retention with a test clock,
  History, Restore points with a fake `zfs`, and the snapshot helper's own test
- `kill -9` at failpoints in moves, put backs and removals, and 200 rounds at random points
- a real read-only mount and a second file system below the root (sudo), and a check that a release build has no
  test clock and no failpoints. The tests need `--features testing`; `test.sh` passes it

## Security

- Login is over plain http on your own network, so the cookie has no Secure flag. **Do not put TidyDrive on the
  internet.** Use a VPN to reach it from outside.
- Passwords are Argon2 hashes; wrong ones wait longer and then lock. Requests from other sites are refused.
- The index holds file names. It is mode 0600 in a 0700 folder, and logs hold no paths of the tree.
- `protect-marks.json` holds the names of what you protected. It is mode 0600 in the same folder; back it up too.
- Findings that touch the hidden folders are not shown or exported; only their number is shown.
- One route sends the bytes of a file, for preview and download (`/api/view`, `src/view.rs`). The browser names a
  file by an index number or by the hex of its path in a place; the server opens it one name at a time from the
  place's own top, never through a link, never by path into the Safe Bin's or the program's own folders, and only
  where that person may look. Safe Bin items are reached only by their batch and number, by the people who may see
  them. Hidden folders (`hidden_prefixes`) are the owner's everywhere: in the Archive, in the Safe Bin and beside a
  drive's files. A file shows in the page only when its name and its first bytes agree on a fixed list of types;
  anything else is sent only as an attachment. Every answer forbids scripts, sandboxes the file and may only be framed
  by TidyDrive itself. At most four files stream at once (one kept for the owner), two per login; Eject cuts a
  drive's streams first.
- Family may look into drives, preview and download; changes on drives are the owner's. Viewers see the drives'
  names only. A preview or download whose reader takes nothing for a minute stops.
- An export is a moment in time. **Re-verify before you delete.**
- `TIDYDRIVE_TEST_ABORT_AFTER_BATCHES=N` ends the program after N commits. Only for tests.
- The test clock (`TIDYDRIVE_FAKE_NOW_FILE`) and the failpoints (`TIDYDRIVE_FAILPOINT`) exist only in a build made with
  `--features testing`. Never run such a build on real data; `doctor` says when it is one.
- The snapshot helper runs as root and takes only fixed words and names it checks itself; the dataset comes from its
  own config.

## Future plans

In short; [ROADMAP.md](ROADMAP.md) has all of it, with the gate each phase must pass.

| Phase | Delivers | State |
| --- | --- | --- |
| 0. Spikes | Measured speeds, throttle defaults, crates that build together | Part done |
| 1. Read-only finder | Walk, index, hashes, folder fingerprints, findings, login, export | Built; gate passed (rmlint cross-check, 0 differences) |
| 2. Import and Safe Bin | The Safe Bin, put back, retention, History, restore points, family role | Safe Bin built and rehearsed; old-drive import planned |
| 3. Always-on | File watcher, schedules, adaptive throttle, auto-purge | Planned |
| 4. Other platforms | Windows service, macOS, network shares, setup wizard | Planned |
| 5. Polish | Email summaries, previews, "mostly contained" folders | Planned |
| 6. Maybe: apps | A Windows "check before sending" app, only if existing backup tools leave a gap | Undecided |

TidyDrive will not become a backup program. Good ones exist; it will sit beside them.

## Where things are

| | |
| --- | --- |
| `src/fsread.rs`, `src/gate.rs` | The only way to the tree, and its rate limits and pauses |
| `src/scan/` | The scan, step by step |
| `src/shield.rs`, `src/marks.rs` | What must stay: leave-alone rules and Protect marks |
| `src/keeper.rs`, `src/scan/plan.rs`, `src/scan/sets.rs` | The rules for which copy stays, and how the findings agree |
| `src/homes.rs`, `src/leave.rs`, `src/marks.rs`, `src/trust.rs` | What the owner decides, and the files it is kept in |
| `src/findings.rs`, `src/explore.rs`, `src/preview.rs`, `src/export.rs` | What the pages show, the Plan, the export |
| `src/safe/` | The safety engine: the Plan, moves, put back, removal, History, restore points. `safe/disk.rs` is the only file that changes the tree |
| `src/places/`, `src/view.rs` | Places (Archive, drives, Safe Bin), naming a thing in one, preview and download; both only read |
| `src/web.rs`, `src/web_safe.rs`, `src/web_files.rs`, `src/auth.rs` | HTTP, the Safe Bin's JSON, places and the view route, logins |
| `web/` | The Svelte pages |
| `deploy/`, `scripts/` | Example config, service, firewall; checks |

## Contributing

Issues with a small tree that shows the problem are the most useful thing you can send. Please leave out real file
names. A change that touches reading, grouping or suggestions needs a test that fails without it.

## License

[MIT](LICENSE)
