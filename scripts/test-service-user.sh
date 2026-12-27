#!/bin/sh
# The ownership drill: the real program, run as an ordinary user with no root rights (as the
# service file runs it), cleans up a small made-up tree through its own pages' calls.
#
# Why: before each move the engine takes a read lease on the file, and Linux grants that only
# to the file's owner (or root). A drill that runs as root can never see that this is missing.
#
# The question asked of each tree is the same: can this user clean it up? Yes means every copy
# moved, the records are right, and put back gives the tree as it was. The trees:
#   owner   the service user owns everything                              it must work
#   other   another user owns it all; the service user may read and write
#           everything through a group, so only the lease is missing      it must not work
#   mixed   another user owns one of the folders of copies                it must not work
#   top     the service user owns everything but the root folder, so the
#           Safe Bin cannot be made there                                 it must not work
# Where it must not work the reason must be the right one, and the tree must be unchanged.
#
# usage: test-service-user.sh TIDYDRIVE_PROGRAM                all four; ok when each is as it must be
#        test-service-user.sh TIDYDRIVE_PROGRAM --case NAME    one tree; ok only when it can be cleaned up
# exit: 0 ok, 1 FAILED, 2 wrong arguments, 3 NOT RUN (it says why).
# Needs root, or sudo without a password: it gives the made-up files their owners and starts the
# program as the service user. It makes no accounts; the users are numbers nobody has here.
set -eu
usage() { echo "usage: test-service-user.sh TIDYDRIVE_PROGRAM [--case owner|other|mixed|top]"; exit 2; }
not_run() { echo "service user drill: NOT RUN ($1)"; exit 3; }
[ $# = 1 ] || [ $# = 3 ] || usage
only=""
if [ $# = 3 ]; then
  [ "$2" = --case ] || usage
  case $3 in owner|other|mixed|top) only=$3;; *) usage;; esac
fi
[ -x "$1" ] || { echo "service user drill: FAILED: no program at $1"; exit 1; }
if [ "$(id -u)" != 0 ]; then
  sudo -n true 2>/dev/null || not_run "no root and no sudo without a password"
  exec sudo -n sh "$0" "$@"
fi
for t in setpriv curl jq python3 sha256sum; do command -v $t > /dev/null || not_run "$t is not installed"; done

# Three numbers with no user and no group: the service user, the other owner, the shared group.
free=""
n=61200
while [ "$(echo $free | wc -w)" -lt 3 ]; do
  [ $n -lt 65000 ] || not_run "no spare user numbers"
  if ! getent passwd $n > /dev/null && ! getent group $n > /dev/null; then free="$free $n"; fi
  n=$((n + 1))
done
set -- "$1" $free
program=$(realpath "$1"); service=$2; other=$3; shared=$4
url=http://127.0.0.1:8496
umask 022
dir=$(mktemp -d)
pid=""
stop() { [ -z "$pid" ] || { kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true; pid=""; }; }
trap 'stop; rm -rf "$dir"' EXIT
trap 'exit 1' INT TERM HUP
chmod 755 "$dir"
# A copy, as the build folder may be closed to other users.
cp "$program" "$dir/tidydrive"; chmod 755 "$dir/tidydrive"

# The service user: no root rights and no way to get any, as in deploy/tidydrive.service.
become_service() {
  umask 077; cd /
  exec env -i PATH="$PATH" HOME=/ setpriv --reuid $service --regid $service --groups $shared \
    --inh-caps=-all --bounding-set=-all --no-new-privs "$@"
}
as_service() { (become_service "$@"); }
as_service true 2> "$dir/err" || not_run "cannot start a program as another user here: $(head -1 "$dir/err")"
# Is there such a thing as a lease here at all? (Not on every file system.)
echo x > "$dir/probe"; chown $service "$dir/probe"
set +e
as_service python3 -I -c '
import fcntl, sys
f = open(sys.argv[1])
try: fcntl.fcntl(f, fcntl.F_SETLEASE, fcntl.F_RDLCK)
except OSError as e: print(e.strerror); sys.exit(5)' "$dir/probe" > "$dir/err" 2>&1
rc=$?
set -e
[ $rc = 0 ] || not_run "a file's owner gets no read lease in $dir: $(tail -1 "$dir/err")"

problem() { echo "service user drill: FAILED ($name): $1"; [ ! -s "$at/log" ] || { echo "the program's own log ends:"; tail -5 "$at/log"; }; exit 1; }
ask() { curl -s -m 60 -c "$at/jar" -b "$at/jar" -H "Origin: $url" -H 'X-TidyDrive: 1' -H 'Content-Type: application/json' "$@"; }

# Everything about the tree but the Safe Bin: names, sizes, dates, owners, modes, inodes and
# content. A rename changes a file's change time (%C@) even when it is put back, so with
# `never` the files' change times too: they were never touched.
seal() {
  c=""; [ "${1:-}" != never ] || c=" %C@"
  (cd "$at/tree"
   find . -path ./.tidydrive-safebin -prune -o -type f -printf "%p %s %T@ %U:%G %m %i$c\n" -o -mindepth 1 -printf '%p %y %U:%G %m %i\n' | LC_ALL=C sort
   find . -path ./.tidydrive-safebin -prune -o -type f -exec sha256sum {} + | LC_ALL=C sort)
}

make_tree() {
  mkdir -p "$at/tree/Photos" "$at/tree/Backup 2019" "$at/tree/Backup 2020"
  mkdir -m 700 "$at/data"
  for i in 1 2 3 4; do
    head -c 5000 /dev/urandom > "$at/tree/Photos/picture $i.jpg"
    d="Backup 2019"; [ $i -lt 3 ] || d="Backup 2020"
    cp "$at/tree/Photos/picture $i.jpg" "$at/tree/$d/picture $i.jpg"
  done
  find "$at/tree" -type f -exec touch -d 2020-01-01 {} +
  # Every folder and file can be read and written through the group, whoever owns it: what is
  # missing in `other` and `mixed` is the ownership alone.
  chown -R $service:$shared "$at/tree"
  find "$at/tree" -type d -exec chmod 775 {} +
  find "$at/tree" -type f -exec chmod 664 {} +
  case $name in
    other) chown -R $other "$at/tree";;
    mixed) chown -R $other "$at/tree/Backup 2020";;
    top) chown 0:0 "$at/tree"; chmod 755 "$at/tree";;
  esac
  cat > "$at/c.toml" <<T
data_dir='$at/data'
bind=['127.0.0.1:8496']
[root]
name='Archive'
path='$at/tree'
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
  chmod 600 "$at/c.toml"
  chown -R $service:$service "$at/data" "$at/c.toml"
}

# Runs one tree. Sets `works` (yes or no) and, for no, `$at/why`. Everything else that goes
# wrong ends the drill: it is not an answer to the question.
run_case() {
  name=$1; at="$dir/$name"; works=no
  mkdir "$at"; make_tree
  for p in "$at/tree/Photos" "$at/tree/Backup 2019/picture 1.jpg" "$at/tree/Backup 2020" "$at/tree/Backup 2020/picture 3.jpg"; do
    as_service test -w "$p" || problem "the drill's own tree is wrong: the service user cannot write to $p"
  done
  seal > "$at/before"; seal never > "$at/before.never"

  echo "a good long password" | as_service "$dir/tidydrive" set-password --config "$at/c.toml" > "$at/log" 2>&1 || problem "set-password"
  # doctor, run as the service user, must say the same before anything is tried (backlog 7).
  as_service "$dir/tidydrive" doctor --config "$at/c.toml" > "$at/doctor" 2>&1 || true
  case $name in
    owner) ! grep -q '^\[PROBLEM\]' "$at/doctor" && grep -q "can write in the root folder" "$at/doctor";;
    other) grep -q '^\[PROBLEM\] everything directly in the root folder belongs to another user' "$at/doctor";;
    top) grep -q '^\[PROBLEM\] user .* can write in the root folder' "$at/doctor";;
    mixed) grep -q 'another user owns: 1\.' "$at/doctor";;
  esac || problem "doctor does not say what is wrong: $(cat "$at/doctor")"

  become_service "$dir/tidydrive" serve --config "$at/c.toml" > "$at/log" 2>&1 & pid=$!
  up=no
  for i in $(seq 100); do curl -s -m 2 $url/health > /dev/null && { up=yes; break; }; sleep 0.1; done
  # (A program that is up at the port but is not ours: ours has ended.)
  [ $up = yes ] && sleep 0.2 && kill -0 $pid 2>/dev/null || problem "the program did not start"
  # The whole point: it really runs as that user, with no rights of root.
  awk -v u=$service '$1=="Uid:" && $2==u && $3==u && $4==u {n++} ($1=="CapEff:" || $1=="CapPrm:" || $1=="CapBnd:") && $2 ~ /^0+$/ {n++} END {exit n!=4}' /proc/$pid/status \
    || problem "the program does not run as an ordinary user: $(grep -E '^(Uid|CapEff|CapPrm|CapBnd)' /proc/$pid/status | tr '\n\t' '  ')"

  ask -d '{"password":"a good long password"}' $url/api/login > /dev/null
  ask -d '{}' $url/api/scan/start > /dev/null
  for i in $(seq 150); do ask $url/api/progress > "$at/p"; grep -q '"state":"\(done\|failed\)"' "$at/p" && break; sleep 0.2; done
  grep -q '"state":"done"' "$at/p" || problem "the scan: $(cat "$at/p")"
  # The four copies in the Backup folders, as [finding, item] pairs.
  members=$(for id in $(ask "$url/api/findings?kind=file&min=0" | jq -r '.rows[].id'); do
    ask "$url/api/finding/$id" | jq -c --argjson g "$id" '.list[] | select(.path | startswith("Backup ")) | [$g, .item]'
  done | jq -sc .)
  [ "$(echo "$members" | jq length)" = 4 ] || problem "the scan should find 4 copies: $members"
  ask -d "{\"ask\":{\"kind\":\"members\",\"members\":$members},\"days\":30}" $url/api/cleanup/plan > "$at/plan"
  jq -e '.id and .button' "$at/plan" > /dev/null 2>&1 || problem "no Plan: $(cat "$at/plan")"
  code=$(ask -d "$(jq -c '{plan: .id, confirm: .button}' "$at/plan")" -o "$at/run" -w '%{http_code}' $url/api/cleanup/run)
  moved=$(jq -r '.moved_items // 0' "$at/run" 2>/dev/null || echo 0)
  { echo "HTTP $code, moved $moved of 4"; cat "$at/run"; echo; cat "$at/log"; } > "$at/why"
  batch=$(jq -r '.batch // empty' "$at/run" 2>/dev/null || true)
  gone=0
  for f in "$at/tree/Backup 2019/picture 1.jpg" "$at/tree/Backup 2019/picture 2.jpg" "$at/tree/Backup 2020/picture 3.jpg" "$at/tree/Backup 2020/picture 4.jpg"; do
    [ -e "$f" ] || gone=$((gone + 1))
  done
  [ "$gone" = "$moved" ] || problem "it says $moved moved, but $gone left their places"
  if [ "$moved" = 0 ]; then
    seal never | cmp -s - "$at/before.never" || problem "nothing moved, but the tree changed"
    [ -z "$(find "$at/tree/.tidydrive-safebin" -path '*/items/*' 2>/dev/null)" ] || problem "nothing moved, but the Safe Bin holds something"
  else
    as_service "$dir/tidydrive" safebin check --config "$at/c.toml" > "$at/check" 2>&1 || problem "safebin check: $(cat "$at/check")"
    ask -d "{\"batch\":\"$batch\"}" $url/api/safebin/put-back > "$at/back"
    [ "$(jq -r '.files // 0' "$at/back" 2>/dev/null)" = "$moved" ] || problem "put back: $(cat "$at/back")"
    seal | cmp -s - "$at/before" || problem "after put back the tree is not as it was"
  fi
  as_service "$dir/tidydrive" safebin check --config "$at/c.toml" > "$at/check" 2>&1 || problem "safebin check: $(cat "$at/check")"
  stop
  [ "$moved" != 4 ] || works=yes
}

# What was refused, in the program's own words.
reasons() { jq -r '(.skipped // [])[], (.error // .problem // .message // empty)' "$at/run" 2>/dev/null | head -5 | sed 's/^/    /'; }

if [ -n "$only" ]; then
  run_case "$only"
  if [ $works = yes ]; then echo "service user drill, $only: ok (4 copies moved and came back)"; exit 0; fi
  echo "service user drill: FAILED ($only): this user cannot clean up this tree ($(head -1 "$at/why")); the tree is as it was"
  reasons
  exit 1
fi

run_case owner
[ $works = yes ] || { cat "$at/why"; problem "the service user owns the files, but they do not all move"; }
echo "owner: all 4 copies moved, and came back; the tree is as it was"
lease="cannot tell whether another program is writing to it"
refused() { # how many moved, how many times the reason, the reason
  [ $works = no ] || problem "it was cleaned up, but the owner is wrong: this drill cannot see an ownership problem"
  [ "$moved" = "$1" ] || { cat "$at/why"; problem "$moved moved, not $1"; }
  [ "$(grep -o "$3" "$at/why" | wc -l)" -ge "$2" ] || { cat "$at/why"; problem "not refused for the reason expected ($3)"; }
}
run_case other; refused 0 4 "$lease"
echo "other: nothing moved, the tree is unchanged; each file: $lease"
run_case mixed; refused 2 2 "$lease"
echo "mixed: only the 2 copies the service user owns moved, and came back; the others: $lease"
run_case top; refused 0 1 "cannot make the Safe Bin"
echo "top: nothing moved, the tree is unchanged: cannot make the Safe Bin"
echo "service user drill: ok"
