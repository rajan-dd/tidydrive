#!/bin/sh
# Scans a planted tree through a real read-only bind mount, in a private mount space that goes
# away with the test. Needs sudo without a password; says so and passes when there is none.
# usage: test-ro-mount.sh PLANT_PROGRAM TIDYDRIVE_PROGRAM
set -e
plant=$(realpath "$1"); tidy=$(realpath "$2")
if ! sudo -n true 2>/dev/null; then echo "read-only mount test: NOT RUN (no sudo)"; exit 0; fi
dir=$(mktemp -d); trap 'rm -rf "$dir"' EXIT
"$plant" "$dir/tree"; mkdir "$dir/mnt"; mkdir -m 700 "$dir/data"
cat > "$dir/c.toml" <<T
data_dir='$dir/data'
bind=['127.0.0.1:8499']
[root]
name='Archive'
path='$dir/mnt'
[rates]
office_mb_per_s=2000
other_mb_per_s=2000
[pause]
start='23:58'
end='23:59'
[scan]
fresh_minutes=0
T
chmod 600 "$dir/c.toml"
echo "a good long password" | "$tidy" set-password --config "$dir/c.toml" > /dev/null
cat > "$dir/inner.sh" <<'T'
set -e
dir=$1; tidy=$2
doctor() { "$tidy" doctor --config "$dir/c.toml"; }
doctor | grep "PROBLEM.*\(missing\|can be written\)" > /dev/null && { echo "FAILED: doctor does not see a read-only mount"; exit 1; }
doctor | grep "is on a read-only mount" > /dev/null
for try in "touch $dir/mnt/new" "rm $dir/mnt/e1.txt" "mv $dir/mnt/e1.txt $dir/mnt/e3.txt" "chmod 600 $dir/mnt/e1.txt"; do
  if $try 2>/dev/null; then echo "FAILED: '$try' worked on the read-only mount"; exit 1; fi
done
"$tidy" serve --config "$dir/c.toml" 2> "$dir/log" & pid=$!
trap 'kill $pid' EXIT
for i in $(seq 50); do curl -s http://127.0.0.1:8499/health > /dev/null && break; sleep 0.1; done
ask() { curl -s -c "$dir/jar" -b "$dir/jar" -H 'Origin: http://127.0.0.1:8499' -H 'X-TidyDrive: 1' -H 'Content-Type: application/json' "$@"; }
ask -d '{"password":"a good long password"}' http://127.0.0.1:8499/api/login > /dev/null
ask -d '{}' http://127.0.0.1:8499/api/scan/start > /dev/null
for i in $(seq 100); do ask http://127.0.0.1:8499/api/progress > "$dir/p"; grep -q '"state":"\(done\|failed\)"' "$dir/p" && break; sleep 0.2; done
grep -q '"state":"done"' "$dir/p" || { cat "$dir/p"; exit 1; }
ask http://127.0.0.1:8499/api/home | grep -q '"folders":2'
T
seal() { (cd "$dir/tree" && find . -printf '%p %y %s %T@ %C@ %i %m %n\n' 2>/dev/null | sort | sha256sum); }
before=$(seal)
sudo -n unshare -m sh -c "mount --bind '$dir/tree' '$dir/mnt' && mount -o remount,ro,bind '$dir/mnt' && exec setpriv --reuid $(id -u) --regid $(id -g) --clear-groups sh '$dir/inner.sh' '$dir' '$tidy'"
[ "$before" = "$(seal)" ] || { echo "FAILED: the tree changed"; exit 1; }
echo "read-only mount test: ok"
