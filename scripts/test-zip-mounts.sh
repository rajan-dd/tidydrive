#!/bin/sh
# Download zip on a real mount, in a private mount space that goes away with the test (group 3
# panel, security SHOULD 1): a disk mounted inside a folder chosen for a zip is never walked
# into (as every other route leaves it out: "This is on another disk"); the zip's read-this
# names it. Needs sudo without a password; says so and passes when there is none.
# usage: test-zip-mounts.sh TIDYDRIVE_PROGRAM
set -e
tidy=$(realpath "$1")
if ! sudo -n true 2>/dev/null; then echo "Zip mount test: NOT RUN (no sudo)"; exit 0; fi
dir=$(mktemp -d); trap 'rm -rf "$dir"' EXIT
mkdir -p "$dir/tree/Keep/Mnt" "$dir/mnt"
mkdir -m 700 "$dir/data"
head -c 3000 /dev/urandom > "$dir/tree/Keep/own.bin"
cat > "$dir/c.toml" <<T
data_dir='$dir/data'
bind=['127.0.0.1:8497']
[root]
name='Archive'
path='$dir/mnt'
require_read_only=false
[pause]
start='23:58'
end='23:59'
[scan]
fresh_minutes=0
[safety]
snapshots='off'
owner_name='Sam'
T
chmod 600 "$dir/c.toml"
echo "a good long password" | "$tidy" set-password --config "$dir/c.toml" > /dev/null
cat > "$dir/inner.sh" <<'T'
set -e
dir=$1; tidy=$2
"$tidy" serve --config "$dir/c.toml" 2> "$dir/log" & pid=$!
trap 'kill $pid' EXIT
for i in $(seq 50); do curl -s http://127.0.0.1:8497/health > /dev/null && break; sleep 0.1; done
ask() { curl -s -c "$dir/jar" -b "$dir/jar" -H 'Origin: http://127.0.0.1:8497' -H 'X-TidyDrive: 1' -H 'Content-Type: application/json' "$@"; }
ask -d '{"password":"a good long password"}' http://127.0.0.1:8497/api/login > /dev/null
keep=$(printf 'Keep' | od -An -tx1 | tr -d ' \n')
ask -d "{\"things\":[{\"place\":\"archive\",\"rel\":\"$keep\"}]}" http://127.0.0.1:8497/api/zip > "$dir/token"
token=$(jq -r .token "$dir/token")
[ "$token" != null ] || { echo "FAILED: no token:"; cat "$dir/token"; exit 1; }
ask -o "$dir/out.zip" "http://127.0.0.1:8497/api/zip/$token"
T
cat > "$dir/outer.sh" <<T
set -e
mount --bind '$dir/tree' '$dir/mnt'
mount -t tmpfs -o size=1m,mode=0777 tmpfs '$dir/mnt/Keep/Mnt'
head -c 2000 /dev/urandom > '$dir/mnt/Keep/Mnt/other-disk.bin'
chmod 644 '$dir/mnt/Keep/Mnt/other-disk.bin'
exec setpriv --reuid $(id -u) --regid $(id -g) --clear-groups sh '$dir/inner.sh' '$dir' '$tidy'
T
sudo -n unshare -m sh "$dir/outer.sh"
python3 -I - "$dir/out.zip" <<'P'
import sys, zipfile
z = zipfile.ZipFile(sys.argv[1])
names = z.namelist()
bad = [n for n in names if n.startswith("Keep/Mnt/")]
if bad or "Keep/own.bin" not in names:
    sys.exit(f"FAILED: entries {names}")
note = [n for n in names if n.endswith("read this.txt")]
text = z.read(note[0]).decode() if note else ""
if "another disk" not in text or "Keep/Mnt" not in text:
    sys.exit(f"FAILED: the read-this does not name it: {text!r}")
P
echo "Zip mount test: ok"
