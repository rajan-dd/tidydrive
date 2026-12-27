# Roadmap

Everything here is **planned, not built**, unless it says otherwise. The order is deliberate: TidyDrive proves its
findings read-only first, and is allowed to move a file only after that. Each phase ends at a gate, and the next
one does not start until the gate is passed. There are no dates.

## The rules every phase keeps

1. **Never lose the last copy.** The part that moves files refuses any plan that leaves a group with no kept copy.
   The check is in that engine, not in the pages, so a bug in the pages or the rules cannot get past it.
2. **Reversible by default.** "Delete" means a move to a Safe Bin (30 days unless you choose otherwise). Removing for good is a separate, owner-only step.
3. **Prove before acting.** Each file is checked and hashed again at the moment of the move.
4. **Be a polite neighbour.** TidyDrive limits its own reads.
5. **Plain language.** Copies, folders, Safe Bin, space. Hashes and rules stay on an Advanced tab.

## Phase 0: spikes (part done)

Measure walk, hash and import speeds, confirm that the crate versions build together, and set the throttle
defaults from numbers. **Gate:** numbers recorded, defaults and import estimates adjusted.

## Phase 1: read-only finder (built, gate passed)

Walker, SQLite index, size, partial and full hash, folder fingerprints, findings, spot check, export, login,
leave-alone rules and Protect marks.
Phase 2 built: Two panels, read-only (Show where this copy lives, comparison, marks with a live Plan line, Ctrl+K).
Added since: ordered rules with Sure, Probably and Please check; Homes; leave-alone folders chosen in the app; a By folder
view; the Plan (preview only); a trust test for each rule. Trusted rules unlock nothing yet: moving files in batches comes
with phase 2 and only for what is Sure.
Still to come from the first design: a side-by-side folder compare page.
**Gate:** passed. A cross-check with rmlint on real data found 0 differences; this took the place of the manual spot
check of 50 groups that was planned first.

## Phase 2: import and Safe Bin

**Built (the safety engine):** the Safe Bin by same-disk rename that never replaces; a manifest per batch, on the
disk before each step, so Put back works without the index and a crash at any point is finished or undone at the next
start; Put back of a batch or one item, with "(restored)" on a clash; the keep-a-copy check in the engine, again on
the disk just before each move (hard links are one copy; a copy in the Safe Bin or on a removable drive does not
count); time in the Safe Bin chosen at the move (30, 90, 180, 365 days or until deleted), with the kept copy read
again before anything goes; append-only History with a hash chain; one restore point (ZFS snapshot) a day through a
root helper; family logins limited to their folders. Rehearsed on a throwaway ZFS pool: 13 drills, two seeds.
**Still to come here:** "safe to wipe" for old drives, the Inbox share, the Advanced options. (Built since:
viewer logins, drives with Copy to Archive, upload from the browser.)

**Safe Bin**
- A cleanup is an atomic rename into a hidden folder on the same file system, so times, permissions, ACLs and
  extended attributes stay. A move across file systems is refused by default; an admin setting may allow
  copy, verify, then delete.
- Each batch is recorded in the database and in a manifest file beside the files, so a restore works even if the
  database is lost. An append-only audit log keeps every action.
- Restore a whole batch or one file. If something now sits at the old place, the file comes back as
  `name (restored).ext`, and the page says so.
- Before every move: a keeper exists, can be read, is outside the Safe Bin, is not in the plan itself, and still
  has its hash. If not, the whole group is skipped and reported.
- Before every purge, the keeper is checked again. If it is gone, the file in the bin is the last copy: it stays,
  and the admin is told.
- Power cuts: a record "about to move" before each rename and "moved" after it, checked against the disk at start.

**Which copy to keep.** Built in phase 1, see the README.

**Copies that are not waste.** Each location gets a role. Primary is cleaned against itself; Messy (old dumps)
against itself and Primary on the same pool; Backup is never cleaned. By default only copies on the same pool are
proposed. A copy on another disk is shown as information.

**Old drives**
- Plug in read-only (built), check SMART health first (built), and image a failing drive before anything else reads it.
- Copy and hash in one read, re-read and verify the copy (built), take a snapshot, then clean up as usual.
- "Safe to wipe" only when every file on the drive has a verified copy and nothing failed; otherwise a list of what
  stops it. TidyDrive never wipes or formats a drive, and changes one only after **Allow changes**.
- Windows system folders are skipped by default, or kept whole.
- An Inbox share or an upload page for one-off copies from a laptop, through the same verify step.

**Pages and people**
- Admin, family member and viewer roles. Family members see only the folders they are given, and can move to the
  Safe Bin and restore, but not empty it.
- Compare, swap which copy stays, a plain confirm ("Move 2,314 files to the Safe Bin..."), and Undo for the batch.
- No "clean everything" button for family accounts. Colours always come with a word and an icon.
- Honest space figures: "up to", and space returns only when the bin is emptied and snapshots expire.

**Never touched:** system folders; packages that must stay whole (photo libraries, catalogues, `.git`, VM disks,
databases); links; files changed in the last 24 hours or in use; anything without permission.

**Advanced, off by default:** replace copies with hard links, and a byte-by-byte comparison before a move.

**Gate:** the fault tests below pass, and one real cleanup is restored in full as a drill.

## Built since phase 2: the file manager

Not one of the first phases; it grew on top of them.

- Folders screen with one mark per folder, Main folders, Merge (two or several folders, queued).
- Copy, move, rename, rename many, new folder and file, delete to the Safe Bin, Undo, and Jobs that resume.
- Upload from the browser, preview, download as zip.
- USB drives: scan, Copy to Archive, second names, Allow changes with a Safe Bin on the drive.
- Windows shares of other computers, read-only.
- The index follows TidyDrive's own actions, with one whole scan each night.

**Still to come:** family members doing more file actions in their own folders; better phone and tablet
layouts and themes; the list of drive formats that open.

## Phase 3: always-on

The nightly scan is built. The rest is planned:


- A file watcher as a *hint*, and a regular walk as the *truth*: watchers miss events. Events go to a debounce queue
  that re-checks one folder; they never start a hash directly.
- Walk-only scans every 6 hours for network mounts, as a setting.
- Adaptive throttle: when read times rise above the quiet-time baseline, halve the rate and recover slowly. One
  reader per spinning pool, more on SSD. A weekly schedule by the hour, with Gentle, Normal, Fast and Paused.
- Live progress by Server-Sent Events, auto-purge with a summary to the admin first, and several locations at once.
- Virtual scrolling, so lists of hundreds of thousands of files stay smooth.

**Gate:** one week running 24/7 with no complaints about the speed of the share.

## Phase 4: other platforms

- Linux: a static musl build.
- Windows: a real service, UNC paths, background priority, hard links by volume and file index.
- macOS: launchd, Full Disk Access explained in the setup, a signed and notarised build.
- Cloud placeholders (OneDrive, iCloud) are skipped, as hashing them would download them.
- A network share as the tree itself, walk-only: any file might be hard-linked, times may be coarse, and the page says so.
  (Copying *from* a Windows share is built.)
- A first-run setup wizard.

**Gate:** tested on one family Windows PC and one Mac.

## Phase 5: polish

- Email summaries.
- "Same files, renamed" and "92% of this folder already exists elsewhere" folder findings.

## Beside backup tools, not instead of them

A home-made backup engine would be the riskiest part of the project, so TidyDrive reuses proven ones:
[UrBackup](https://www.urbackup.org/) for PCs and [Immich](https://immich.app/) for phone photos. Their stores get
the Backup role: TidyDrive reports across them and never removes anything inside. How each lays out its files is to
be checked first. An off-site or second-machine copy of the imported library is also planned: one copy on one
server does not survive fire or theft.

## Immich's "To delete" album (built, track T15)

The owner marks photos in Immich by putting them in an album named "To delete". TidyDrive reads that album with a
read-only Immich key (album.read and asset.read only; a key with more is refused), finds each item in the Archive,
and offers the ready ones to the usual Delete, with its Plan, Safe Bin and Undo. TidyDrive never changes anything in
Immich. Later: HTTPS to Immich (this version speaks plain http on the home network, and the page says so); a choice
of album; the motion video of a live photo.

## Phase 6: maybe

A small Windows program that hashes first, asks the server what it already has, and sends only the rest. Only after
phases 1 to 3 and six months with the tools above, and only if a real gap is left. Phones stay with Immich unless
documents on phones turn out to matter.

## Testing that must come with it

- Property tests: for random groups and settings, every plan keeps at least one copy.
- Fault injection: kill the program at random points in a cleanup or restore; no file lost, each in place or in the
  Safe Bin with a record.
- Hostile names: invalid UTF-8, very long paths, names that differ only by case, Windows reserved names.
- Files that change, move or vanish while they are hashed or moved.
- Every new version runs on a test copy before it touches a real tree.

## Open questions

- Safe Bin: 30 days, or longer for imported drives?
- The smallest file worth reporting (today every non-empty file; 4 KiB is proposed)?
- When to set up the second copy of the library?
