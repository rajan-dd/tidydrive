#!/bin/bash
# Stage 6: add Windows shares to the TidyDrive drive helper on the PVE host. Run as root.
# The drive helper must already be installed: this is an upgrade of it.
#
#   cd <folder with these helper files> && bash install.sh
#
# TD_SHARE_RANGES  optional: the home network range(s) shares may come from, comma separated:
#                  the /24 that CT 100 is on, or ranges inside it (file 12 BT.2.4: anything
#                  else needs the owner's word). Default: the single /24 that CT 100 is on.
#                  Used only the first time; kept with the helper on the host in
#                  /etc/tidydrive-shares/ranges.json (never in the app, never in the repo).
# TD_WEB_URL       optional: TidyDrive's web address, for the last check.
# TD_ACCEPT_HELPER_DIFF=1   go on although the installed helper is not the reviewed copy this
#                  extension was built on (the diff is saved in the backup: read it first).
#
# CT 100 is stopped for about 15 seconds. It refuses while the USB copy (usb-copy) runs,
# while a drive or share opened by the helper is in use, or while a drive has changes allowed.
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
stop(){ echo "STOPPED: $*"; exit 1; }
# sha256 of every file this installs or runs, as its reviewers read them (brief 18 3 o, M7;
# planning, round 1): checked before anything is sourced, run or installed. A file that
# differs by one byte is refused: it has not been reviewed. Written at the hand-in.
REVIEWED_SHAS='58717965af9dbc2660a6bce625c395b1485b476ed4932d4b3eb3c6848bc65507  tidydrive-drives.py
167ddee71865b28a4217a38825c388f675d5977ce120e7d643fbf0f2d863deb7  tidydrive-drives.service
0bc1aac2897b6f68ee29bccbac319a754494e3994caa58c616e6d118220ffcdb  conf-edit.sh
12d899c425809fdbd4ddb34f026b1fd2737bdd128c30dd9d70175150362f53e4  ranges-check.py
0f95703e3fd0ad7dcc8617c9938e8d40ad96d1dd381bdee8fc19ab3468841ab0  uninstall.sh
82acdc6b9033116156c647dc13321eae10f37210a90cda2ef3f565a3de31ab52  12-tidydrive.rules'
for f in tidydrive-drives.py tidydrive-drives.service conf-edit.sh ranges-check.py uninstall.sh 12-tidydrive.rules; do
  [ -f "$HERE/$f" ] || stop "$f missing next to install.sh"
done
(cd "$HERE" && printf '%s\n' "$REVIEWED_SHAS" | sha256sum --check --strict --quiet - >/dev/null 2>&1) \
  || stop "a helper file is not the reviewed one (its sha256 differs from the list in install.sh); nothing was changed"
. "$HERE/conf-edit.sh"
CT=100
CONF=/etc/pve/lxc/$CT.conf
BK=/root/td-shares-backup/$(date +%Y%m%d-%H%M%S)
L3='lxc.mount.entry: /mnt/tidydrive-shares srv/shares none rbind,create=dir,rslave 0 0'
ETC=/etc/tidydrive-shares
BIN=/usr/local/sbin/tidydrive-drives
UNIT=/etc/systemd/system/tidydrive-drives.service
RULE=/etc/udev/rules.d/12-tidydrive.rules
# sha256 of the reviewed drive helper this extension was built on (helper-base)
BASE_SHA=ee130b0b516dbcf47c70214d099d487c414f543d73188a87ff073dc44f7e2eac

busy_checks(){
  systemctl is-active -q usb-copy 2>/dev/null && stop "the USB copy (usb-copy) is still running; wait for it to finish"
  for root in /mnt/tidydrive-drives /mnt/tidydrive-shares; do
    findmnt -rn -o TARGET -R "$root" 2>/dev/null | while read -r t; do
      t=$(printf '%b' "$t")                                   # findmnt -r writes a space as \x20
      [ "$t" = "$root" ] && continue
      if fuser -m "$t" >/dev/null 2>&1; then fuser -vm "$t" || true; echo "IN USE: $t"; exit 3; fi
    done || stop "a drive or share opened by the helper is in use; stop the TidyDrive job first"
  done
  if findmnt -rn -o TARGET,OPTIONS -R /mnt/tidydrive-drives 2>/dev/null \
     | awk '$1 != "/mnt/tidydrive-drives" && $2 ~ /^rw/' | grep -q .; then
    stop "a drive has changes allowed; set it back to read-only in TidyDrive first"
  fi
}

echo "== 1/7 checks (nothing changed yet)"
[ "$(id -u)" = 0 ] || stop "run as root"
command -v pct >/dev/null || stop "not a PVE host"
[ -f "$CONF" ] || stop "$CONF missing"
[ -x "$BIN" ] && [ -f "$UNIT" ] || stop "the drive helper is not installed; install it first (its own install.sh)"
systemctl is-active -q tidydrive-drives || stop "the drive helper is not running; look at it first (journalctl -u tidydrive-drives)"
python3 -I "$HERE/tidydrive-drives.py" --check >/dev/null || stop "helper self-check failed"
busy_checks
MAIN_END=$(grep -n '^\[' "$CONF" | head -1 | cut -d: -f1); MAIN_END=${MAIN_END:-999999}
head -n $((MAIN_END-1)) "$CONF" | grep -q '^lock:' && stop "CT $CT is locked (backup or other task running); try later"
touch /etc/pve/lxc/.td-write-test 2>/dev/null && rm -f /etc/pve/lxc/.td-write-test || stop "/etc/pve is not writable (cluster quorum?)"
modinfo cifs >/dev/null 2>&1 || stop "this kernel has no CIFS module"
modinfo nls_utf8 >/dev/null 2>&1 || [ -d /sys/module/nls_utf8 ] || stop "this kernel has no nls_utf8 module (needed for iocharset=utf8)"
HAVE=$(sha256sum "$BIN" | cut -d' ' -f1)
if [ "$HAVE" != "$BASE_SHA" ] && [ "$(sha256sum "$HERE/tidydrive-drives.py" | cut -d' ' -f1)" != "$HAVE" ]; then
  mkdir -p "$BK"; chmod 700 "$BK"
  diff -u "$BIN" "$HERE/tidydrive-drives.py" > "$BK/installed-vs-new.diff" || true
  [ "${TD_ACCEPT_HELPER_DIFF:-}" = 1 ] || stop "the installed helper is not the reviewed copy this was built on; read $BK/installed-vs-new.diff, then run again with TD_ACCEPT_HELPER_DIFF=1"
fi
RANGES_JSON=""
# The /24 that CT 100 is on: the default, and the widest range allowed (BT.2.4). Read live,
# never stored in the repo. Checked every time, also against a ranges.json already there.
if true; then
  CTIP=$(pct config $CT | sed -n 's/^net[0-9]*:.*[,:]ip=\([0-9.]*\)\/[0-9]*.*/\1/p' | head -1)
  if [ -z "$CTIP" ] && [ "$(pct status $CT | awk '{print $2}')" = running ]; then
    CTIP=$(pct exec $CT -- ip -4 -o addr show scope global | awk '{split($4, a, "/"); print a[1]; exit}')
  fi
  [ -n "$CTIP" ] || stop "could not find CT $CT's address, so the allowed range cannot be checked; nothing was changed"
  CT24=$(CTIP="$CTIP" python3 -I -c 'import ipaddress, os; print(ipaddress.ip_network(os.environ["CTIP"] + "/24", strict=False))') \
    || stop "CT $CT's address is not usable: $CTIP"
  if [ -f "$ETC/ranges.json" ]; then
    HAVE_RANGES=$(python3 -I -c 'import json, sys; print(",".join(json.load(open(sys.argv[1]))["allowed"]))' "$ETC/ranges.json") \
      || stop "$ETC/ranges.json cannot be read; nothing was changed"
    TD_SHARE_RANGES=$HAVE_RANGES CT24="$CT24" python3 -I "$HERE/ranges-check.py" >/dev/null \
      || stop "$ETC/ranges.json allows more than the /24 that CT $CT is on; nothing was changed"
    echo "-- the allowed ranges already there are inside the /24 that CT $CT is on; kept"
  else
  if [ -z "${TD_SHARE_RANGES:-}" ]; then
    TD_SHARE_RANGES=$CT24
    echo "-- default range for shares: the /24 that CT $CT is on"
  fi
  RANGES_JSON=$(TD_SHARE_RANGES="$TD_SHARE_RANGES" CT24="$CT24" python3 -I "$HERE/ranges-check.py") \
    || stop "TD_SHARE_RANGES is not usable: only the /24 that CT $CT is on, or ranges inside it, are allowed; nothing was changed"
  echo "-- shares will be allowed only from: $RANGES_JSON"
  fi
fi

echo "== 2/7 backup and new CT config (not applied yet)"
mkdir -p "$BK"; chmod 700 "$BK"
cp "$CONF" "$BK/$CT.conf"; cp -p "$BIN" "$BK/tidydrive-drives"; cp -p "$UNIT" "$BK/tidydrive-drives.service"
[ -f "$RULE" ] && cp -p "$RULE" "$BK/12-tidydrive.rules"
[ -f "$ETC/ranges.json" ] && cp -p "$ETC/ranges.json" "$BK/ranges.json"
# the share passwords (creds/) are never copied into a backup
if dpkg -s cifs-utils >/dev/null 2>&1; then echo yes > "$BK/cifs-utils-was-installed"; else echo no > "$BK/cifs-utils-was-installed"; fi
if [ -d "$ETC" ]; then echo yes > "$BK/etc-existed"; else echo no > "$BK/etc-existed"; fi
NEWCONF=$(mktemp)
conf_add_line "$CONF" "$L3" > "$NEWCONF"
[ "$(conf_main "$NEWCONF" | grep -cxF "$L3")" = 1 ] || stop "config prepare failed"
echo "-- new CT $CT main section:"; conf_main "$NEWCONF"

echo "== 3/7 package cifs-utils (mount helper for the kernel's CIFS client)"
if ! dpkg -s cifs-utils >/dev/null 2>&1; then
  apt-get install -y cifs-utils >/dev/null 2>&1 || stop "could not install cifs-utils; nothing else was changed"
fi
command -v mount.cifs >/dev/null || stop "mount.cifs missing after the install"
# bindfs shows private folders on Linux drives. Without it all else works as before.
command -v bindfs >/dev/null || apt-get install -y --no-remove --no-install-recommends bindfs >/dev/null 2>&1 \
  || echo "note: could not install bindfs; private folders on Linux drives will not be readable"
# For drives with a password (LUKS, BitLocker); without them those stay locked, all else works.
command -v cryptsetup >/dev/null || apt-get install -y --no-remove --no-install-recommends cryptsetup-bin >/dev/null 2>&1 || echo "note: could not install cryptsetup-bin; drives with a password stay locked"
command -v dmsetup >/dev/null || apt-get install -y --no-remove --no-install-recommends dmsetup >/dev/null 2>&1 || echo "note: could not install dmsetup; drives with a password stay locked"

WAS=$(pct status $CT | awk '{print $2}')
DONE=0
rollback(){
  [ "$DONE" = 1 ] && return
  echo "!! switch-over did not finish: putting the old helper and CT config back"
  for m in /mnt/tidydrive-shares/*/; do [ -d "$m" ] && mountpoint -q "$m" && { umount "$m" || umount -l "$m"; }; done 2>/dev/null || true
  systemctl stop tidydrive-drives || true; close_shown_drives "$BK/tidydrive-drives" "$HERE/tidydrive-drives.py" \
    || echo "!! a drive is in use and stays as it is: if it cannot be ejected later, unplug it and restart the server"
  install -m 0755 -o root -g root "$BK/tidydrive-drives" "$BIN"
  install -m 0644 -o root -g root "$BK/tidydrive-drives.service" "$UNIT"
  rule_back "$BK"
  systemctl daemon-reload; systemctl restart tidydrive-drives || echo "!! helper did not restart: systemctl status tidydrive-drives"
  cp "$BK/$CT.conf" "/etc/pve/lxc/.$CT.conf.tmp" && mv "/etc/pve/lxc/.$CT.conf.tmp" "$CONF" || echo "!! restore CT config by hand from $BK/$CT.conf"
}
on_exit(){ rollback; if [ "$WAS" = running ] && [ "$(pct status $CT | awk '{print $2}')" != running ]; then pct start $CT || echo "!! CT $CT did not start: run pct start $CT"; fi; }
trap on_exit EXIT

echo "== 4/7 settings folder and helper files"
install -d -m 0700 -o root -g root "$ETC" "$ETC/creds"
if [ -n "$RANGES_JSON" ]; then
  printf '%s\n' "$RANGES_JSON" > "$ETC/.ranges.json.tmp"
  chown root:root "$ETC/.ranges.json.tmp"; chmod 0644 "$ETC/.ranges.json.tmp"
  mv -f "$ETC/.ranges.json.tmp" "$ETC/ranges.json"
fi
install -d -m 0755 -o root -g root /mnt/tidydrive-shares
install -m 0755 -o root -g root "$HERE/tidydrive-drives.py" "$BIN"
install -m 0644 -o root -g root "$HERE/tidydrive-drives.service" "$UNIT"
# the server's own rules for new devices leave the helper's maps over USB drives alone
install -d -m 0755 "$(dirname "$RULE")"
install -m 0644 -o root -g root "$HERE/12-tidydrive.rules" "$RULE"; rules_again
systemctl daemon-reload

echo "== 5/7 CT $CT stop, switch over, start (about 15 s)"
busy_checks                                                     # again, just before the stop
if [ "$WAS" = running ]; then pct shutdown $CT --timeout 60 || pct stop $CT; fi
[ "$(pct status $CT | awk '{print $2}')" = stopped ] || stop "CT $CT did not stop"
cp "$NEWCONF" "/etc/pve/lxc/.$CT.conf.tmp" && mv "/etc/pve/lxc/.$CT.conf.tmp" "$CONF"
# USB drives stay open, and the helper adopts them again on start. (A Linux drive that is open now
# shows its private folders after it is ejected and plugged in again.)
systemctl restart tidydrive-drives
sleep 6
systemctl is-active -q tidydrive-drives || { journalctl -u tidydrive-drives -n 30 --no-pager; stop "helper did not start"; }
mountpoint -q /mnt/tidydrive-shares || stop "/mnt/tidydrive-shares was not set up as a shared folder"
DONE=1
if [ "$WAS" = running ]; then pct start $CT || echo "!! run pct start $CT"; sleep 8; fi
trap - EXIT

echo "== 6/7 checks"
"$BIN" --check
"$BIN" --ask list | head -40 || true
ls -la "$ETC" "$ETC/creds"
if [ "$(pct status $CT | awk '{print $2}')" = running ]; then
  echo "-- inside CT $CT:"
  pct exec $CT -- sh -c 'findmnt -R /srv/drives -o TARGET,FSTYPE,OPTIONS; findmnt -R /srv/shares -o TARGET,FSTYPE,OPTIONS; ls -la /srv/shares /srv/drives-ctl' || true
  pct exec $CT -- sh -c 'test -e /etc/tidydrive-shares && echo "!! share settings are visible in the CT" || echo SETTINGS-NOT-VISIBLE-OK' || true
  pct exec $CT -- setpriv --reuid 2001 --regid 3001 --clear-groups sh -c 'test -w /srv/drives-ctl/drives.sock && echo SOCKET-OK' || true
  if [ -n "${TD_WEB_URL:-}" ]; then curl -s -o /dev/null -w "TidyDrive web: HTTP %{http_code}\n" "$TD_WEB_URL" || true; fi
fi
rm -f "$NEWCONF"
echo "== 7/7 INSTALLED. Undo: bash $HERE/uninstall.sh $BK"
echo "Notes: Windows shares are mounted by this host's kernel (CIFS), read-only, SMB 3 or newer only."
echo "  Allowed home network ranges: $ETC/ranges.json (edit on the host only; the app can't change it)."
echo "  Share passwords: $ETC/creds/ (root only, 0600). They are not in any backup."
