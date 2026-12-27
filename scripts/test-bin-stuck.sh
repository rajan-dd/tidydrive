#!/bin/sh
# Things in the Safe Bin that cannot be removed for good, made for real by root in a private
# mount space: a folder of another user, a locked file (chattr +i), a mount inside the item, and a
# folder without the owner's write bit (which goes). The purge holds the first three and goes on,
# the program starts, and each goes at a later try once what was in the way is gone.
# Needs sudo without a password; without it, it says NOT RUN and ends with 3 (test.sh then fails
# at its end). Needs a test build (it
# moves the clock). On the program before this one it says FAILED.
# usage: test-bin-stuck.sh TIDYDRIVE_TEST_PROGRAM
set -e
tidy=$(realpath "$1")
if ! sudo -n true 2>/dev/null; then echo "Safe Bin stuck test: NOT RUN (no sudo)"; exit 3; fi
dir=$(mktemp -d)
trap 'sudo -n chattr -R -i "$dir/tree" 2>/dev/null || true; sudo -n rm -rf --one-file-system "$dir"' EXIT
mkdir -p "$dir/tree/Home" "$dir/tree/Extra"
mkdir -m 700 "$dir/data"
for c in user locked mount bits plain; do
  mkdir -p "$dir/tree/Home/$c/sub"
  for f in a.bin sub/b.bin sub/c.bin; do head -c 5000 /dev/urandom > "$dir/tree/Home/$c/$f"; done
  cp -r "$dir/tree/Home/$c" "$dir/tree/Extra/$c"
done
# Home and Extra are no copies of each other: the finding would be that pair alone.
echo home > "$dir/tree/Home/only.txt"; echo more > "$dir/tree/Extra/other.txt"
find "$dir/tree" -type f -exec touch -d '2020-01-01' {} +
cat > "$dir/c.toml" <<T
data_dir='$dir/data'
bind=['127.0.0.1:8497']
[root]
name='Archive'
path='$dir/tree'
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
# Two days on: what changed in the last 24 hours is not moved.
now=$(($(date +%s) + 2 * 86400)); echo "$now" > "$dir/now"
cat > "$dir/start.sh" <<'T'
# Starts the program, says whether it answers, does $3 with it up, and stops it.
dir=$1; tidy=$2
TIDYDRIVE_FAKE_NOW_FILE="$dir/now" "$tidy" serve --config "$dir/c.toml" 2>> "$dir/log" & pid=$!
up=no
for i in $(seq 100); do curl -s http://127.0.0.1:8497/health > /dev/null && { up=yes; break; }; kill -0 $pid 2>/dev/null || break; sleep 0.1; done
if [ $up = yes ] && [ -n "$3" ]; then sh "$3" "$dir"; fi
kill $pid 2>/dev/null; wait $pid 2>/dev/null
[ $up = yes ]
T
cat > "$dir/scan.sh" <<'T'
dir=$1
ask() { curl -s -c "$dir/jar" -b "$dir/jar" -H 'Origin: http://127.0.0.1:8497' -H 'X-TidyDrive: 1' -H 'Content-Type: application/json' "$@"; }
ask -d '{"password":"a good long password"}' http://127.0.0.1:8497/api/login > /dev/null
ask -d '{}' http://127.0.0.1:8497/api/scan/start > /dev/null
for i in $(seq 100); do ask http://127.0.0.1:8497/api/progress > "$dir/p"; grep -q '"state":"\(done\|failed\)"' "$dir/p" && break; sleep 0.2; done
for id in $(ask 'http://127.0.0.1:8497/api/findings?kind=folder&min=0' | jq -r '.rows[].id'); do
  ask "http://127.0.0.1:8497/api/finding/$id" | jq -r --arg g "$id" '.list[] | select(.path | test("^Extra/[a-z]+$")) | "\($g):\(.item)"'
done | paste -sd, - > "$dir/pairs"
T
sh "$dir/start.sh" "$dir" "$tidy" "$dir/scan.sh"
pairs=$(cat "$dir/pairs")
[ "$(echo "$pairs" | tr , '\n' | grep -c :)" = 5 ] || { echo "FAILED: the five folders are not found as copies: $pairs"; exit 1; }
run() { TIDYDRIVE_FAKE_NOW_FILE="$dir/now" "$tidy" "$@" --config "$dir/c.toml"; }
button=$(run clean-up members "$pairs" | sed -n 's/.*--confirm "\(.*\)"/\1/p')
run clean-up members "$pairs" --confirm "$button" > "$dir/moved" 2>&1 || { echo "FAILED: the move"; cat "$dir/moved"; exit 1; }
items=$(echo "$dir/tree/.tidydrive-safebin/"*/items)
at() { echo "$items/$(run safebin list | awk -v p="Extra/$1" '$4==p {print $1}')"; }
user=$(at user); locked=$(at locked); mount=$(at mount); bits=$(at bits); plain=$(at plain)
for i in "$user" "$locked" "$mount" "$bits" "$plain"; do [ -d "$i/sub" ] || { echo "FAILED: an item is not in the Safe Bin: $i"; exit 1; }; done
chmod 555 "$bits/sub"
sudo -n chown 0:0 "$user/sub"
sudo -n chattr +i "$locked/sub/b.bin" 2>/dev/null || echo "note: this disk has no chattr +i; the locked case is not made"
is_locked() { lsattr "$locked/sub/b.bin" 2>/dev/null | cut -d' ' -f1 | grep -q i; }
want=2; is_locked && want=3
cat > "$dir/round.sh" <<'T'
dir=$1; tidy=$2; now=$3
export TIDYDRIVE_FAKE_NOW_FILE="$dir/now"
# A round each day, as at a server that is on: after a clock that jumps by more than 2 days
# nothing goes for 7 days (safe/purge.rs, clock_wait).
round() { echo $((now + $1 * 86400)) > "$dir/now"; "$tidy" safebin purge-due --config "$dir/c.toml"; }
for d in $(seq 1 29); do round $d; done > "$dir/before" 2>&1
round 30 > "$dir/round" 2>&1
sh "$dir/start.sh" "$dir" "$tidy" "" && echo up > "$dir/up"
"$tidy" safebin list --config "$dir/c.toml" > "$dir/list"
T
me="setpriv --reuid $(id -u) --regid $(id -g) --clear-groups"
# The mount is there for the round and for the start after it.
sudo -n unshare -m sh -c "mount --bind '$mount/sub' '$mount/sub' && exec $me sh '$dir/round.sh' '$dir' '$tidy' '$now'"
bad=0
no() { echo "FAILED: $1"; bad=1; }
[ -e "$dir/up" ] || no "the program did not start after the round: $(tail -3 "$dir/log")"
[ "$(grep -c "removed 0 .* held 0" "$dir/before")" = 29 ] && tail -1 "$dir/before" | grep -q "announced 5 " || no "the rounds before their day: $(cat "$dir/before")"
grep -q "removed $((5 - want)) .* held $want" "$dir/round" || no "the round: $(cat "$dir/round")"
[ ! -e "$bits" ] || no "the folder without the write bit stayed"
[ ! -e "$plain" ] || no "the whole item stayed"
for i in "$user" "$mount"; do [ -e "$i/a.bin" ] && [ -e "$i/sub/b.bin" ] && [ -e "$i/sub/c.bin" ] || no "an item that waits is not whole: $i"; done
[ "$(grep -c "HELD: it cannot be removed now" "$dir/list")" = "$want" ] || no "the list: $(cat "$dir/list")"
[ $bad = 0 ] || exit 1
# What was in the way is gone: they go a day later.
sudo -n chown "$(id -u):$(id -g)" "$user/sub"
sudo -n chattr -i "$locked/sub/b.bin" 2>/dev/null || true
echo $((now + 31 * 86400)) > "$dir/now"
run safebin purge-due > "$dir/last"
grep -q "removed $want .* held 0" "$dir/last" || { echo "FAILED: a day later: $(cat "$dir/last")"; run safebin list; exit 1; }
run safebin check > "$dir/check" || { echo "FAILED: check"; cat "$dir/check"; exit 1; }
echo "Safe Bin stuck test: ok"
