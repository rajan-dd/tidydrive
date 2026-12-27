# Security

TidyDrive holds the names of your files and can copy, move and remove them, so it is built to stay on your
own network and to trust nothing that comes from the browser.

## Reporting a problem

Please report a security problem privately, through GitHub's **Report a vulnerability** button on the
[Security tab](https://github.com/rajan-dd/tidydrive/security) of this repository, not in a public issue.
Include a small made-up tree or the steps that show it. You will get an answer, and credit if you want it.

## Running it safely

- Keep it on your own network. **Do not put TidyDrive on the internet**; reach it from outside through a VPN.
- Listen on one address of this machine (`bind`), and name the networks that may open the pages
  (`allowed_cidrs`). `0.0.0.0` and `[::]` are refused.
- Use the firewall in `deploy/nftables.conf`. It also blocks a public IPv6 address, which is easy to forget.
- Run it as its own user, with the systemd sandbox in `deploy/tidydrive.service`. Running as root does not get round
  file rights: the service file gives it no extra ones.
- Mount the folder read-only until you want to clean up. Back up the data folder (index, marks, History).

## How TidyDrive is kept safe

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
- Uploads are the owner's. Each goes into a new part-file, is read back, and is named without replacing
  anything. Nothing sent to the server is unpacked there.
- Changes on a drive need **Allow changes**, switched on by the owner for that drive.
- A Windows share's password is kept by the helper in a root-only file on the host, not by TidyDrive. Shares
  are mounted read-only.
- The Immich key is kept in `immich.json` (mode 0600) in the data folder. A key that can do more than read
  is refused. It travels over plain http on your network.
- Family may look into drives, preview and download; changes on drives are the owner's. Viewers see the drives'
  names only. A preview or download whose reader takes nothing for a minute stops.
- An export is a moment in time. **Re-verify before you delete.**
- `TIDYDRIVE_TEST_ABORT_AFTER_BATCHES=N` ends the program after N commits. Only for tests.
- The test clock (`TIDYDRIVE_FAKE_NOW_FILE`) and the failpoints (`TIDYDRIVE_FAILPOINT`) exist only in a build made with
  `--features testing`. Never run such a build on real data; `doctor` says when it is one.
- The snapshot helper runs as root and takes only fixed words and names it checks itself; the dataset comes from its
  own config.

