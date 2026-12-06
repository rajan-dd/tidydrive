#!/bin/sh
# The Safe Bin on real mounts, in a private mount space that goes away with the test:
#  SB-12: a root mounted read-only: the engine refuses to start any move and says why.
#  SB-02: a copy on another file system (a tmpfs below the root): it stays, the rest moves.
# Needs sudo without a password; says so and passes when there is none.
# usage: test-safebin-mounts.sh TIDYDRIVE_PROGRAM
set -e
tidy=$(realpath "$1")
if ! sudo -n true 2>/dev/null; then echo "Safe Bin mount test: NOT RUN (no sudo)"; exit 0; fi
dir=$(mktemp -d); trap 'rm -rf "$dir"' EXIT
mkdir -p "$dir/tree/Home" "$dir/tree/Extra" "$dir/tree/Other" "$dir/mnt"
mkdir -m 700 "$dir/data"
for i in 1 2 3; do
  head -c 5000 /dev/urandom > "$dir/tree/Home/f$i.bin"
  cp "$dir/tree/Home/f$i.bin" "$dir/tree/Extra/f$i.bin"
done
head -c 4000 /dev/urandom > "$dir/tree/Home/g.bin"
touch -d '2020-01-01' "$dir/tree/Home/"* "$dir/tree/Extra/"*
cat > "$dir/c.toml" <<T
data_dir='$dir/data'
bind=['127.0.0.1:8498']
[root]
name='Archive'
path='$dir/mnt'
require_read_only=false
[rates]
office_mb_per_s=2000
other_mb_per_s=2000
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
dir=$1; tidy=$2; mode=$3
"$tidy" serve --config "$dir/c.toml" 2> "$dir/log" & pid=$!
trap 'kill $pid' EXIT
for i in $(seq 50); do curl -s http://127.0.0.1:8498/health > /dev/null && break; sleep 0.1; done
ask() { curl -s -c "$dir/jar" -b "$dir/jar" -H 'Origin: http://127.0.0.1:8498' -H 'X-TidyDrive: 1' -H 'Content-Type: application/json' "$@"; }
ask -d '{"password":"a good long password"}' http://127.0.0.1:8498/api/login > /dev/null
ask -d '{}' http://127.0.0.1:8498/api/scan/start > /dev/null
for i in $(seq 100); do ask http://127.0.0.1:8498/api/progress > "$dir/p"; grep -q '"state":"\(done\|failed\)"' "$dir/p" && break; sleep 0.2; done
grep -q '"state":"done"' "$dir/p" || { cat "$dir/p" "$dir/log"; exit 1; }
# Every copy under Extra/ (whatever the rules say), as finding:item pairs.
for id in $(ask 'http://127.0.0.1:8498/api/findings?kind=file&min=0' | jq -r '.rows[].id'); do
  ask "http://127.0.0.1:8498/api/finding/$id" | jq -r --arg g "$id" '.list[] | select(.path | startswith("Extra/")) | "\($g):\(.item)"'
done | paste -sd, - > "$dir/pairs"
[ -s "$dir/pairs" ] || { echo "FAILED: no findings"; exit 1; }
T
cat > "$dir/clean.sh" <<'T'
set -e
dir=$1; tidy=$2; mode=$3
pairs=$(cat "$dir/pairs")
out=$("$tidy" clean-up members "$pairs" --config "$dir/c.toml" | sed -n 's/.*--confirm "\(.*\)"/\1/p')
"$tidy" clean-up members "$pairs" --confirm "$out" --config "$dir/c.toml" > "$dir/run.$mode" 2>&1 || true
T
seal() { (cd "$dir/tree" && find . -path ./.tidydrive-safebin -prune -o -type f -printf '%p %s %T@ %i\n' | sort | sha256sum); }

# SB-12: read-only.
before=$(seal)
user="setpriv --reuid $(id -u) --regid $(id -g) --clear-groups"
sudo -n unshare -m sh -c "mount --bind '$dir/tree' '$dir/mnt' && mount -o remount,ro,bind '$dir/mnt' && $user sh '$dir/inner.sh' '$dir' '$tidy' && exec $user sh '$dir/clean.sh' '$dir' '$tidy' ro"
grep -q "REFUSED: Archive is mounted read-only, so nothing can be moved" "$dir/run.ro" || { echo "FAILED (SB-12):"; cat "$dir/run.ro"; exit 1; }
[ "$before" = "$(seal)" ] || { echo "FAILED (SB-12): the tree changed"; exit 1; }

# SB-02: Extra/away/g.bin is a copy of Home/g.bin at the scan. Then a tmpfs is mounted over
# Extra/away with the same file in it: the Plan names it, but it is on another file system now.
rm -rf "$dir/data"; mkdir -m 700 "$dir/data"
echo "a good long password" | "$tidy" set-password --config "$dir/c.toml" > /dev/null
mkdir "$dir/tree/Extra/away"
cp -p "$dir/tree/Home/g.bin" "$dir/tree/Extra/away/g.bin"
before=$(seal)
cat > "$dir/outer.sh" <<T
set -e
mount --bind '$dir/tree' '$dir/mnt'
$user sh '$dir/inner.sh' '$dir' '$tidy'
mount -t tmpfs -o size=1m,mode=0777 tmpfs '$dir/mnt/Extra/away'
cp -p '$dir/tree/Home/g.bin' '$dir/mnt/Extra/away/g.bin'
chown $(id -u):$(id -g) '$dir/mnt/Extra/away/g.bin'
exec $user sh '$dir/clean.sh' '$dir' '$tidy' xdev
T
sudo -n unshare -m sh "$dir/outer.sh"
grep -q "moved 3 files" "$dir/run.xdev" || { echo "FAILED (SB-02): the copies on the root's file system should move:"; cat "$dir/run.xdev"; exit 1; }
grep -q "away/g.bin stays: it is on another file system" "$dir/run.xdev" || { echo "FAILED (SB-02):"; cat "$dir/run.xdev"; exit 1; }
# Everything back, from the console.
sudo -n unshare -m sh -c "mount --bind '$dir/tree' '$dir/mnt' && exec $user '$tidy' safebin put-back-all --config '$dir/c.toml'" > "$dir/back"
grep -q "Put back 3 files" "$dir/back" || { echo "FAILED: put back"; cat "$dir/back"; exit 1; }
[ "$before" = "$(seal)" ] || { echo "FAILED: the tree is not as it was"; exit 1; }
echo "Safe Bin mount test: ok"
