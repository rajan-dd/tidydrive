#!/bin/sh
# Scans a planted tree and compares the findings with rmlint's.
# usage: test-rmlint.sh PLANT_PROGRAM TIDYDRIVE_PROGRAM RMLINT_PROGRAM
set -e
plant=$(realpath "$1"); tidy=$(realpath "$2"); here=$(dirname "$(realpath "$0")")
dir=$(mktemp -d); pid=""; trap '[ -n "$pid" ] && kill $pid; rm -rf "$dir"' EXIT
"$plant" "$dir/tree"; mkdir -m 700 "$dir/data"
cat > "$dir/c.toml" <<T
data_dir='$dir/data'
bind=['127.0.0.1:8498']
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
T
echo "a good long password" | "$tidy" set-password --config "$dir/c.toml" > /dev/null
"$tidy" serve --config "$dir/c.toml" 2> "$dir/log" & pid=$!
for i in $(seq 50); do curl -s http://127.0.0.1:8498/health > /dev/null && break; sleep 0.1; done
ask() { curl -s -c "$dir/jar" -b "$dir/jar" -H 'Origin: http://127.0.0.1:8498' -H 'X-TidyDrive: 1' -H 'Content-Type: application/json' "$@"; }
ask -d '{"password":"a good long password"}' http://127.0.0.1:8498/api/login > /dev/null
ask -d '{}' http://127.0.0.1:8498/api/scan/start > /dev/null
for i in $(seq 100); do ask http://127.0.0.1:8498/api/progress | grep -q '"state":"done"' && break; sleep 0.2; done
timeout 120 python3 -I "$here/rmlint-compare.py" --root "$dir/tree" --db "$dir/data/tidydrive.db" --rmlint "$3"
