# TidyDrive

TidyDrive finds exact copies of files and folders in one folder tree, such as an archive that grew
from years of hand-made backups, and shows them on web pages. It is made for homes and small offices.
It is one program for Linux, with its web pages built in and its index in one SQLite file.

**It only reads.** It has no button, call or script that changes, moves or deletes anything in the
tree. You decide what to delete, and you do it with your own tools.

Status: version 1, a read-only finder. There is no clean-up step in it.

## Build

Needs Rust 1.91 or newer, a C compiler (for SQLite) and Node 22.

    (cd web && npm ci --ignore-scripts && npm run build)
    cargo build --release --locked

The pages are built into the one program, `target/release/tidydrive`. It needs glibc 2.34 or
newer, so a program built on Ubuntu 24.04 runs on Debian 12.

## Test

    ./test.sh

runs everything: page types and build, the check that the reading code has no writing call, lint,
unit tests, the planted tree, changes during a hash, kill -9 and resume, login and forged requests,
the export, a real read-only mount (needs sudo, private to the test), and rmlint when installed.

## Configure

Copy `deploy/config.example.toml` to `/etc/tidydrive/config.toml` and change it:

- `bind`: the addresses to listen on. Without it, only this machine (`127.0.0.1:8420`).
- `allowed_cidrs`: the networks that may open the pages. Without it, only this machine.
- `[root] path`: the folder tree to look in. With `require_read_only` (the default in the example),
  the program refuses a tree that is mounted writable.
- `hidden_prefixes`: folders whose findings are never shown or exported. Without it, `Private-configs`.
- `[rates]` and `[pause]`: how fast to read in and out of office hours, and when not to read at all.

The addresses in the example are from the ranges for documentation and private use. Use your own.

## Run

    tidydrive set-password --config FILE    # asks twice, shows nothing; or reads one line from a pipe
    tidydrive doctor --config FILE          # checks the set-up, in plain words
    tidydrive serve --config FILE

The config is `/etc/tidydrive/config.toml` unless named; see `deploy/config.example.toml`.
Open `http://ADDRESS:8420/`, log in, press "Scan now". A scan that is cut short (restart, power,
kill -9) goes on by itself at the next start.

## Install in a container

1. Mount the archive read-only (in Proxmox: `mp0: /mnt/archive,mp=/srv/archive,ro=1`). Set the container's
   time zone with `timedatectl set-timezone`, and the same offset as `expected_utc_offset`. The pause window is in the machine's time.
2. `useradd --system --home /var/lib/tidydrive --shell /usr/sbin/nologin tidydrive`
3. Put the program in `/usr/local/bin`, the config in `/etc/tidydrive/config.toml`
   (`chown tidydrive`, mode 0600, folder 0700), and make `/var/lib/tidydrive` (tidydrive, 0700).
4. Firewall: change the networks in `deploy/nftables.conf`, then copy it to `/etc/nftables.conf`, `systemctl enable --now nftables`.
   It refuses everything in but the networks you name. **The public IPv6 address must be
   blocked too**; this file does it. Check from outside.
5. `runuser -u tidydrive -- tidydrive set-password`, then `... tidydrive doctor`; every line must say ok.
6. `deploy/tidydrive.service` to `/etc/systemd/system`, `systemctl enable --now tidydrive`.
   In an unprivileged container some sandbox lines need `features: nesting=1`.
7. Run as root only if the first check below shows the normal user cannot read through the ACLs.

## How it decides

- Two files are equal only when their full BLAKE3 hashes match. The quick partial hash only rules
  files out. A file that is different in any way after hashing (size, times, inode, or its name now
  points elsewhere) is thrown out, flagged, and tried again next scan.
- Two folders are equal only when every name and every full hash inside match. A folder with
  anything skipped, changed or unreadable in it is never called equal.
- Files modified in the last 10 minutes wait for the next scan. Empty files are never reported.
  Symlinks are never followed. Hard links count as one file.
- "Could free" counts a physical file once, and only when every name of it is among the copies.
- The suggested keeper: not a name that looks like a copy or backup, then the shortest path, then
  the oldest, then the first by name. Suggestions agree with each other: no finding suggests
  keeping a copy that another one calls extra.
- A hash is used again only if size, modified time, changed time and inode are all the same.
- Known limit: a file that is only hard-linked inside two folders, with no third copy, is not
  hashed, so those two folders are not reported as equal.

## Safety

- Login is over plain http on your own network, so the cookie has no Secure flag. Do not put the
  program on the internet.
- The index holds file names. It is mode 0600 in a 0700 folder; logs hold no paths of the tree.
- Findings that touch the hidden folders are not shown or exported; only their number is shown.
- The export reads and hashes every copy again and drops what changed. **Re-verify before you delete.**
- Test only: `TIDYDRIVE_TEST_ABORT_AFTER_BATCHES=N` ends the program after N commits.

## First run checklist

- [ ] The normal user can read the whole tree (`runuser -u tidydrive -- ...`)
- [ ] `tidydrive doctor` is all ok; the mount is read-only
- [ ] The first full scan finishes, and the tree is unchanged after it
- [ ] `scripts/rmlint-compare.py` gives 0 unexplained differences
- [ ] On the Spot-check page, 50 of 50 random file groups and 10 of 10 folder groups are right

## License

MIT, see `LICENSE`.
