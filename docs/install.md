# Installing TidyDrive

This guide takes you from nothing to a TidyDrive that you can trust with real files. It is written for a
Linux server at home or in a small office. A Proxmox VE container is used as the example, because that is
where TidyDrive grew up, but any Debian 12+ or Ubuntu 22.04+ machine works the same way.

Plan about an hour. Most of it is waiting for the first scan.

**The safe order:** install it with the folder mounted **read-only**, scan, look around and check the
results. Only then, if you want TidyDrive to clean up, give it write access. Until that step, TidyDrive
cannot change a single file, even if it wanted to.

- [1. Decide where it runs](#1-decide-where-it-runs)
- [2. Build the program](#2-build-the-program)
- [3. Make a container (Proxmox)](#3-make-a-container-proxmox)
- [4. Install](#4-install)
- [5. Configure](#5-configure)
- [6. Firewall](#6-firewall)
- [7. Password, check, start](#7-password-check-start)
- [8. The first scan, and checking it](#8-the-first-scan-and-checking-it)
- [9. Allow clean-ups](#9-allow-clean-ups)
- [10. Restore points on ZFS](#10-restore-points-on-zfs)
- [USB drives and Windows shares](#usb-drives-and-windows-shares)
- [11. Family and viewer logins](#11-family-and-viewer-logins)
- [12. Back up, upgrade, remove](#12-back-up-upgrade-remove)

## 1. Decide where it runs

TidyDrive needs three things:

| | |
| --- | --- |
| The folder tree to check | Mounted into the machine where TidyDrive runs. One tree per TidyDrive (its "root"). |
| A small data folder | For the index (SQLite), History and your marks. Best on a different disk from the tree. |
| A port on your network | 8420 by default, reached from a browser on your network or over a VPN. |

Good places for it:

- **A small unprivileged LXC container** on Proxmox, with the tree bind-mounted in. Light and easy to undo.
- **A plain Debian or Ubuntu server** or VM that can see the tree.
- **Your NAS**, if it runs a normal Linux with glibc 2.34 or newer.

ZFS is not needed. With ZFS you also get daily restore points (step 10).

## 2. Build the program

Build on any Linux machine with:

- Rust 1.91 or newer (`curl https://sh.rustup.rs -sSf | sh`)
- a C compiler (`apt install build-essential`)
- Node 22, only for building the pages

```sh
git clone https://github.com/rajan-dd/tidydrive && cd tidydrive
(cd web && npm ci --ignore-scripts && npm run build)
cargo build --release --locked
./test.sh            # optional; some steps need sudo, Docker, rmlint and cargo-audit
```

`test.sh` ends with "NOT ALL CHECKS RAN" when a step could not run; `--allow-not-run "STEP"` allows one by name.

The result is one file: `target/release/tidydrive`. The web pages and the database engine are inside it.

Build on the oldest system you will run it on, or older. A program built on Debian 12 runs on Debian 12
and newer, and on Ubuntu 24.04. One built on Ubuntu 24.04 needs glibc 2.39.

## 3. Make a container (Proxmox)

Skip this step on a plain server.

On the Proxmox host, make an unprivileged Debian 12 container with 1 to 2 cores, 1 GB of memory and an 8 GB
disk (in the web UI, or with `pct create`). Then, on the host:

```sh
# CTID is your container's number. The tree, read-only for now; use your own path.
pct set CTID -mp0 /pool/archive,mp=/srv/photos-archive,ro=1

# Optional: a separate small disk for TidyDrive's data, so the index is backed up apart from the tree.
pct set CTID -mp1 local-zfs:16,mp=/var/lib/tidydrive

# Some lines of the systemd sandbox need this in an unprivileged container.
pct set CTID -features nesting=1

pct start CTID
```

In an unprivileged container, files owned by users of the host show up as `nobody` inside, unless you
map those user ids into the container (`lxc.idmap`). For a read-only scan, files that everyone may read
are enough. For clean-ups TidyDrive must run as the files' owner (step 9), so map that user id then.

Inside the container, set the time zone you live in:

```sh
timedatectl set-timezone Europe/London      # your own zone
```

## 4. Install

Inside the container or on the server, as root:

```sh
useradd --system --home /var/lib/tidydrive --shell /usr/sbin/nologin tidydrive
install -m 755 tidydrive /usr/local/bin/tidydrive
install -d -m 700 -o tidydrive -g tidydrive /etc/tidydrive /var/lib/tidydrive
install -m 600 -o tidydrive -g tidydrive config.example.toml /etc/tidydrive/config.toml
```

(`tidydrive` and `config.example.toml` come from your build: `target/release/tidydrive` and
`deploy/config.example.toml`.)

## 5. Configure

Open `/etc/tidydrive/config.toml`. Every line has a comment. Change at least these:

```toml
data_dir = "/var/lib/tidydrive"
bind = ["192.0.2.10:8420"]                    # this machine's own address on your network
allowed_cidrs = ["127.0.0.0/8", "::1/128", "192.0.2.0/24"]   # the networks that may open the pages
expected_utc_offset = "+05:30"                # your clock's offset from UTC; delete the line if your
                                              # zone changes with summer time

[root]
name = "Archive"                              # the name the pages use for the tree
path = "/srv/photos-archive"
require_read_only = true                      # keep this true until step 9
hidden_prefixes = ["Private"]                 # findings that touch these folders are never shown

[rates]                                       # how fast it may read, in and out of office hours
office_days = ["Mon", "Tue", "Wed", "Thu", "Fri"]

[pause]                                       # no scan reads in this window, until you set it on More, Overview
start = "00:15"
end = "07:00"

[safety]
owner_name = "Sam"                            # who family members are told to ask
snapshots = "off"                             # "required" once step 10 is done
```

The addresses above come from a range kept for documentation. Use your own.

## 6. Firewall

TidyDrive refuses browsers from networks not in `allowed_cidrs`, but a firewall is the second lock:

```sh
apt install nftables
# Edit the networks in deploy/nftables.conf first, then:
install -m 644 nftables.conf /etc/nftables.conf
systemctl enable --now nftables
```

The file refuses everything coming in except the networks you name. **If the machine has a public IPv6
address, it must be blocked too**; this file does that. Check from another machine afterwards.

## 7. Password, check, start

```sh
runuser -u tidydrive -- tidydrive set-password --config /etc/tidydrive/config.toml
runuser -u tidydrive -- tidydrive doctor --config /etc/tidydrive/config.toml
```

`doctor` checks the set-up and says what is wrong in plain words. Every line must say `ok` or `note`.

Then install the service and start it:

```sh
install -m 644 tidydrive.service /etc/systemd/system/tidydrive.service
systemctl daemon-reload
systemctl enable --now tidydrive
journalctl -u tidydrive -f        # it should say "listening"
```

The service file that ships with TidyDrive names a different folder in `ReadOnlyPaths=`. Change it to `/srv/photos-archive`, or to wherever your tree is, to match.
Do not run it as root to get round file rights: this service file gives root no extra rights.

## 8. The first scan, and checking it

Open `http://ADDRESS:8420/` in a browser, log in (leave the name empty; you are the owner) and press
**Scan now**. The first scan reads every file that might have a copy, so it takes a while: on a home
server with spinning disks, about 15 minutes for 100 GB is a fair guide. Later scans reuse what has not
changed. You can close the browser; the scan goes on, and resumes by itself after a restart.

Before you trust it with real files:

1. `tidydrive doctor` is all ok.
2. The tree is unchanged after the scan. On ZFS: `zfs diff pool/dataset@before` shows nothing.
3. If you have [rmlint](https://github.com/sahib/rmlint), compare its findings with TidyDrive's. It
   explains every difference; there should be 0 unexplained ones. rmlint reads at full speed, so run it
   outside office hours:

   ```sh
   python3 scripts/rmlint-compare.py --root /srv/photos-archive --db /var/lib/tidydrive/tidydrive.db
   ```
4. The **Spot-check** page (under More) picks random findings, with a ready `b3sum` or `diff` command
   to check each by hand.

Then explore: choose your Main folders on the Folders screen, look at the Plan, try a trust test.
None of it moves a file.

## 9. Allow clean-ups

Only when you are ready. A clean-up moves extra copies into a hidden `.tidydrive-safebin` folder at the
top of the tree, by a rename on the same disk.

1. Stop the service: `systemctl stop tidydrive`.
2. Mount the tree writable. In Proxmox: `pct set CTID -mp0 /pool/archive,mp=/srv/photos-archive` and restart the
   container (then stop the service again).
3. In the config, set `require_read_only = false`. In the service file, move the tree's path from
   `ReadOnlyPaths=` to `ReadWritePaths=`.
   **Run TidyDrive as the user who owns the files.** Before each clean-up move TidyDrive takes a read lease
   on the file, to be sure nobody has it open for writing, and Linux grants that only to the file's owner.
   Being allowed to write through a group is not enough, and with this service file `root` is not enough
   either. If the files belong to another user than `tidydrive`, set `User=` and `Group=` to that user, and
   give them the data folder and config (`chown -R USER: /etc/tidydrive /var/lib/tidydrive`). Otherwise each
   move is refused, saying it cannot tell whether another program is writing to the file. In an unprivileged
   container, map the owner's user id into the container first (step 3). That user must also be able to
   write in the root folder, where the Safe Bin is made. A tree under `/home` is hidden by `ProtectHome=yes`.
   Then `systemctl daemon-reload && systemctl start tidydrive`.

4. If the tree is also shared with Samba, hide the Safe Bin from Windows users:

   ```ini
   [YourShare]
   veto files = /.tidydrive-safebin/
   ```

5. Run `tidydrive doctor` again, **as the user the service runs as** (`runuser -u USER -- tidydrive doctor
   --config /etc/tidydrive/config.toml`). There must be no PROBLEM line. doctor sees the mount, not the
   service file's sandbox: check `ReadWritePaths=` yourself.

In the steps below, where the commands say `tidydrive` as the user, use the user you chose here.

Start small: one folder pair, the Plan's **Only what is Sure**, 30 days in the Safe Bin. Check the result,
try **Put back** once, then go on.

### When the disk is not mounted

If the tree's disk is not mounted at a start, the folder it is mounted on is often still there, and empty.
TidyDrive then changes nothing: every action and scan says "The Archive does not look mounted", and jobs that
were cut wait. It knows the tree by its root folder, or by at least half of the folders it knows at the top (one
left over in the empty folder is not enough). Once the disk is there it goes on by itself (a bind mount into a
container needs a restart of the container).

If you put a new disk in place and nothing of the old tree is on it, TidyDrive cannot tell that from a disk that
is missing. Check that the new disk is mounted, then tell it:

```sh
# Shows what the tree holds and changes nothing.
runuser -u tidydrive -- tidydrive this-is-the-archive --config /etc/tidydrive/config.toml

# Yes, this is it. TidyDrive may go on running.
runuser -u tidydrive -- tidydrive this-is-the-archive yes --config /etc/tidydrive/config.toml
```

Then press **Scan now**. An empty tree is refused: put a file in it first.

To be safe also without TidyDrive's check, let root own the empty folder below the mount (mode 755).

## 10. Restore points on ZFS

With `snapshots = "required"`, TidyDrive takes one ZFS snapshot before the first clean-up of each day
and keeps it 14 days, unless you keep it longer. No clean-up runs without one.

ZFS commands need root on the machine that has the pool, so TidyDrive asks a tiny helper,
`deploy/tidydrive-snap`, that can only take, list and remove its own snapshots of one dataset.

On the machine with the pool (the Proxmox host), as root:

```sh
install -m 755 tidydrive-snap /usr/local/sbin/tidydrive-snap
printf 'dataset=pool/archive\ntz=Europe/London\nkeep_days=14\n' > /etc/tidydrive-snap.conf
/usr/local/sbin/tidydrive-snap list      # should print nothing, and no error
```

If TidyDrive runs in a container, let it call the helper over SSH with a key that can do nothing else.
Make a small wrapper on the host:

```sh
cat > /usr/local/sbin/tidydrive-snap-ssh <<'EOF'
#!/bin/sh
# Only for TidyDrive's SSH key: pass the words on to the helper, which checks them itself.
set -f
set -- $SSH_ORIGINAL_COMMAND
exec /usr/local/sbin/tidydrive-snap "$@"
EOF
chmod 755 /usr/local/sbin/tidydrive-snap-ssh
```

In the container, make a key for the tidydrive user:

```sh
runuser -u tidydrive -- ssh-keygen -t ed25519 -N '' -f /var/lib/tidydrive/snap_key
```

Add its public key to root's `authorized_keys` on the host, locked to the wrapper:

```text
command="/usr/local/sbin/tidydrive-snap-ssh",restrict ssh-ed25519 AAAA... tidydrive-snap
```

Connect once by hand as that user to accept the host key, keeping it in the data folder (the service cannot
read home folders): `ssh -i /var/lib/tidydrive/snap_key -o UserKnownHostsFile=/var/lib/tidydrive/known_hosts
root@192.0.2.1`. Then set in the config:

```toml
[safety]
snapshots = "required"
snapshot_helper = ["ssh", "-i", "/var/lib/tidydrive/snap_key", "-o", "BatchMode=yes", "-o", "UserKnownHostsFile=/var/lib/tidydrive/known_hosts", "root@192.0.2.1"]
snapshot_dir = ".zfs/snapshot"
```

If TidyDrive runs on the same machine as the pool, the same SSH set-up works with `root@localhost`.
`sudo` works too, but only after removing `NoNewPrivileges=yes` from the service file, which weakens
its sandbox, so SSH is the better choice.

You can open a restore point read-only from the Restore points page and copy a file back.

## USB drives and Windows shares

Opening a drive or a share needs root on the machine the drive is plugged into, so a small helper on that
machine does it, and TidyDrive talks to it through a socket. Without a helper everything else works, and the
Drives page says it is not answering.

**Which drive formats open:** Windows, Linux and Mac drives, discs, locked drives (BitLocker, LUKS) and drive sets
(LVM, RAID, dynamic disks). The [list](user-guide.md#usb-drives) is in the user guide.

The helper is in `helper/`, with the USB-only version it builds on in `helper-base/`. **It is not yet a general
installer.** `helper/install.sh` adds Windows shares to an already installed USB helper, and both are written
for one layout: a Proxmox host, with the container number and service user id set at the top of the files. It
stops that container and rewrites its config. It refuses a helper file that was edited, unless you also update
the `REVIEWED_SHAS` list in it. Read all of it before you run anything as root on your host.

What TidyDrive expects:

- The helper's socket, and a folder in which opened drives appear (`[drives]` in the config; the defaults are
  `/srv/drives-ctl/drives.sock` and `/srv/drives`). Shares appear under `/srv/shares`.
- Drives open read-only. Shares are always read-only, SMB 3 or newer, and only from the address ranges
  listed in `/etc/tidydrive-shares/ranges.json` on the host.
- If you turn on **Allow changes** for drives, add the drives folder to `ReadWritePaths=` in the service file.

## 11. Family and viewer logins

```sh
# A family member: their own folders, their own Safe Bin and History. Password on standard input.
runuser -u tidydrive -- tidydrive add-family Asha "Kids/Asha" --config /etc/tidydrive/config.toml

# A viewer: looks only. With no folder named, sees everything.
runuser -u tidydrive -- tidydrive add-viewer Neha "Photos" --config /etc/tidydrive/config.toml
```

People can also be added on the People page. A family member logs in with their name; the owner leaves
the name empty.

## 12. Back up, upgrade, remove

**Back up** the data folder (`/var/lib/tidydrive`): it holds the index, History, your choices and, if you set
up Immich, its key (`immich.json`). The
choices are also kept in small files beside the index (`protect-marks.json`, `leave-alone.json`,
`folder-labels.json`, `trust-tests.json`), so a lost index can be rebuilt by a new scan without losing them.
The Safe Bin needs no backup of its own: it lives inside the tree, and each batch carries its own manifest.

**Upgrade:**

```sh
# First look at More, Jobs: let running jobs end, or stop them.
systemctl stop tidydrive
cp /usr/local/bin/tidydrive /usr/local/bin/tidydrive.old       # the old program
cp -a /var/lib/tidydrive /var/lib/tidydrive.before-upgrade      # and its index, taken while stopped
install -m 755 tidydrive /usr/local/bin/tidydrive
systemctl start tidydrive
journalctl -u tidydrive -n 30      # "listening", and no errors
runuser -u tidydrive -- tidydrive doctor --config /etc/tidydrive/config.toml
```

**Remove:** first look at the Safe Bin. Put back what you want, or keep the hidden `.tidydrive-safebin`
folder; its files can be put back without TidyDrive (`tidydrive safebin put-back-all` while it is still
installed). Then `systemctl disable --now tidydrive`, and delete the program, the config and the data
folder. On Proxmox, destroying the container is enough: the tree itself was only ever bind-mounted.
