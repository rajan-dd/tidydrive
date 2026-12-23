#!/bin/bash
# Checks of conf-edit.sh on a made-up CT config (no real host values).
set -eu
. "$(dirname "$0")/../conf-edit.sh"
T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
L='lxc.mount.entry: /mnt/tidydrive-shares srv/shares none rbind,create=dir,rslave 0 0'
cat > "$T/c" <<'CONF'
arch: amd64
hostname: test-ct
lxc.mount.entry: /mnt/tidydrive-drives srv/drives none rbind,create=dir,rslave 0 0

[snap1]
arch: amd64
hostname: test-ct
CONF
conf_add_line "$T/c" "$L" > "$T/a"
[ "$(conf_main "$T/a" | grep -cxF "$L")" = 1 ] || { echo "FAIL add"; exit 1; }
[ "$(grep -cxF "$L" "$T/a")" = 1 ] || { echo "FAIL add touched a snapshot"; exit 1; }
conf_add_line "$T/a" "$L" > "$T/b"
cmp -s "$T/a" "$T/b" || { echo "FAIL add twice"; diff "$T/a" "$T/b"; exit 1; }
conf_drop_line "$T/a" "$L" > "$T/d"
grep -qxF "$L" "$T/d" && { echo "FAIL drop"; exit 1; }
cmp -s "$T/c" "$T/d" || { echo "FAIL round trip"; diff "$T/c" "$T/d"; exit 1; }
printf 'arch: amd64\n' > "$T/n"; conf_add_line "$T/n" "$L" > "$T/m"
[ "$(tail -1 "$T/m")" = "$L" ] || { echo "FAIL no snapshot"; exit 1; }
echo "conf-edit: OK"
