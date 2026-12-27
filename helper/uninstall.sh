#!/bin/bash
# Undo Stage 6 (Windows shares) on the PVE host: back to the drive helper as it was.
# Usage: bash uninstall.sh /root/td-shares-backup/<stamp>      (the folder printed by install.sh)
# Closes every share, deletes the share passwords and settings, puts back the old helper and
# CT 100 config, and takes the /srv/shares bind out. USB drives are closed and opened again.
# CT 100 is stopped for about 15 seconds. Refuses while the USB copy runs or while a drive
# or share opened by the helper is in use.
set -eu
BK=${1:?give the backup folder printed by install.sh}
HERE=$(cd "$(dirname "$0")" && pwd)
. "$HERE/conf-edit.sh"
CT=100
CONF=/etc/pve/lxc/$CT.conf
L3='lxc.mount.entry: /mnt/tidydrive-shares srv/shares none rbind,create=dir,rslave 0 0'
ETC=/etc/tidydrive-shares
BIN=/usr/local/sbin/tidydrive-drives
UNIT=/etc/systemd/system/tidydrive-drives.service
RULE=/etc/udev/rules.d/12-tidydrive.rules
stop(){ echo "STOPPED: $*"; exit 1; }

echo "== 1/5 checks (nothing changed yet)"
[ "$(id -u)" = 0 ] || stop "run as root"
for f in "$CT.conf" tidydrive-drives tidydrive-drives.service cifs-utils-was-installed; do
  [ -f "$BK/$f" ] || stop "$BK/$f missing: not a backup made by the shares install.sh"
done
python3 -I "$BK/tidydrive-drives" --check >/dev/null 2>&1 || stop "the backed-up helper does not pass its self-check"
systemctl is-active -q usb-copy 2>/dev/null && stop "the USB copy (usb-copy) is still running; wait for it to finish"
for root in /mnt/tidydrive-drives /mnt/tidydrive-shares; do
  findmnt -rn -o TARGET -R "$root" 2>/dev/null | while read -r t; do
    t=$(printf '%b' "$t")
    [ "$t" = "$root" ] && continue
    if fuser -m "$t" >/dev/null 2>&1; then fuser -vm "$t" || true; echo "IN USE: $t"; exit 3; fi
  done || stop "a drive or share opened by the helper is in use; stop the TidyDrive job first"
done
MAIN_END=$(grep -n '^\[' "$CONF" | head -1 | cut -d: -f1); MAIN_END=${MAIN_END:-999999}
head -n $((MAIN_END-1)) "$CONF" | grep -q '^lock:' && stop "CT $CT is locked (backup or other task running); try later"
NEWCONF=$(mktemp)
conf_drop_line "$CONF" "$L3" > "$NEWCONF"
conf_main "$NEWCONF" | grep -qF '/mnt/tidydrive-shares' && stop "CT $CT still names /mnt/tidydrive-shares; edit by hand"

echo "== 2/5 CT $CT stop"
WAS=$(pct status $CT | awk '{print $2}')
on_exit(){ if [ "$WAS" = running ] && [ "$(pct status $CT | awk '{print $2}')" != running ]; then pct start $CT || echo "!! run pct start $CT"; fi; }
trap on_exit EXIT
if [ "$WAS" = running ]; then pct shutdown $CT --timeout 60 || pct stop $CT; fi
[ "$(pct status $CT | awk '{print $2}')" = stopped ] || stop "CT $CT did not stop; nothing changed"

systemctl stop tidydrive-drives || true
if ! close_shown_drives "$BK/tidydrive-drives" "$BIN"; then     # (bindfs itself stays installed: it does nothing alone)
  systemctl start tidydrive-drives || echo "!! run systemctl start tidydrive-drives"
  stop "a drive is in use (see above). Eject the drives in TidyDrive first, then try again. No file was changed."
fi

echo "== 3/5 close shares, delete share passwords and settings"
for m in /mnt/tidydrive-shares/*/; do
  [ -d "$m" ] || continue
  if mountpoint -q "$m"; then umount "$m" || umount -l "$m" || echo "!! could not close $m"; fi
  rmdir "$m" 2>/dev/null || true
done
if [ -d "$ETC/creds" ]; then
  find "$ETC/creds" -xdev -type f -exec shred -u {} + 2>/dev/null || true
fi
rm -rf --one-file-system "$ETC"

echo "== 4/5 old helper and CT config back"
install -m 0755 -o root -g root "$BK/tidydrive-drives" "$BIN"
install -m 0644 -o root -g root "$BK/tidydrive-drives.service" "$UNIT"
rule_back "$BK"
systemctl daemon-reload
cp "$NEWCONF" "/etc/pve/lxc/.$CT.conf.tmp" && mv "/etc/pve/lxc/.$CT.conf.tmp" "$CONF"
systemctl restart tidydrive-drives           # it opens the USB drives again
mountpoint -q /mnt/tidydrive-shares && { umount /mnt/tidydrive-shares || umount -l /mnt/tidydrive-shares; }
rmdir /mnt/tidydrive-shares 2>/dev/null || echo "note: /mnt/tidydrive-shares not empty, left in place"
if [ "$(cat "$BK/cifs-utils-was-installed")" = no ]; then
  apt-get remove -y cifs-utils >/dev/null 2>&1 || echo "note: cifs-utils not removed (apt-get remove cifs-utils by hand if wanted)"
fi
rm -f "$NEWCONF"

echo "== 5/5 start"
sleep 3
systemctl is-active -q tidydrive-drives || { journalctl -u tidydrive-drives -n 30 --no-pager; echo "!! drive helper not running"; }
if [ "$WAS" = running ]; then pct start $CT || echo "!! run pct start $CT"; fi
trap - EXIT
"$BIN" --check || true
echo "Undone: Windows shares removed (passwords deleted), drive helper and CT $CT config as before."
