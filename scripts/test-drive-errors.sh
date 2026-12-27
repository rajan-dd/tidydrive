#!/bin/sh
# T8 (brief 18 o; planning part-2 ruling 2, part-3 question B): a drive that gives read or write
# errors (EIO) while it is still listed. A device-mapper table over a loop image of each format
# (ext4, vfat, exfat, ntfs3) is switched to the "error" target in the middle of a job:
#  - mid-write: a copy from the Archive to the drive;
#  - mid-read: a move from the drive into the Archive (its files read cold, from a fresh mount);
#  - a delete on the drive, in its Safe Bin step (T8 panel round 1, code MUST 2);
#  - a move from the drive, in its Safe Bin step (the same);
#  - a move from the drive, cut in its Safe Bin step after its first original went (safety
#    review round 2 MUST R2-1): History names that original in the drive's Safe Bin, with its
#    batch, and after the drive is plugged in again its Undo puts it back before the copies go.
# Each job ends stopped (never waiting) with "The drive gave read or write errors. Finished
# files are kept; check the drive."; the files it finished stay, whole, and are what its History
# line counts; no part-file is at a final name. Then the table is put back, the drive is plugged
# in again and changes are allowed: the part-file the cut copy left goes (BT.1 3), and the
# originals of the cut move are all still on the drive.
# Everything is made under a temporary folder and undone at the end (umount, dmsetup remove,
# losetup -d). Needs sudo -n for losetup, mount and dmsetup; without it: NOT RUN (fails the gate).
# usage: test-drive-errors.sh TIDYDRIVE_TEST_PROGRAM (built with --features testing)
set -e
tidy=$(realpath "$1")
here=$(dirname "$(realpath "$0")")
if ! sudo -n true 2>/dev/null || ! sudo -n dmsetup version > /dev/null 2>&1; then echo "drive errors on loop images: NOT RUN (no sudo dmsetup)"; exit 1; fi
for t in mkfs.vfat mkfs.exfat mkfs.ntfs mkfs.ext4 jq curl python3 blkid; do
  command -v $t > /dev/null || { echo "drive errors on loop images: NOT RUN (no $t)"; exit 1; }
done
dir=$(mktemp -d)
pid=; hpid=
cleanup() {
  [ -n "$pid" ] && kill $pid 2>/dev/null || true
  [ -n "$hpid" ] && kill $hpid 2>/dev/null || true
  for m in "$dir"/drives/*; do sudo -n umount "$m" 2>/dev/null || sudo -n umount -l "$m" 2>/dev/null || true; done
  for d in $(cat "$dir/dms" 2>/dev/null); do sudo -n dmsetup resume "$d" 2>/dev/null || true; sudo -n dmsetup remove --force "$d" 2>/dev/null || true; done
  for l in $(cat "$dir/loops" 2>/dev/null); do sudo -n losetup -d "$l" 2>/dev/null || true; done
  rm -rf "$dir"
}
trap cleanup EXIT
trap "exit 1" INT TERM HUP
uid=$(id -u); gid=$(id -g)
port=8496
words="The drive gave read or write errors. Finished files are kept; check the drive."
mkdir -p "$dir/archive/Big" "$dir/drives"
mkdir -m 700 "$dir/data"
for i in 1 2 3 4 5 6; do head -c 3145728 /dev/urandom > "$dir/archive/Big/$i.bin"; done
cat > "$dir/c.toml" <<T
data_dir='$dir/data'
bind=['127.0.0.1:$port']
[root]
name='Archive'
path='$dir/archive'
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
[drives]
socket='$dir/drives.sock'
root='$dir/drives'
T
chmod 600 "$dir/c.toml"
echo "a good long password" | "$tidy" set-password --config "$dir/c.toml" > /dev/null
python3 -I "$here/fake-drive-helper.py" "$dir/drives.sock" "$dir/state.json" 2> "$dir/helper.log" & hpid=$!

fail() { echo "FAILED ($fs): $*"; tail -5 "$dir/helper.log" || true; cat "$dir/state.json" || true; echo; grep "$dir" /proc/self/mountinfo || true; [ -f "$dir/log" ] && tail -20 "$dir/log"; exit 1; }
ask() { curl -s -c "$dir/jar" -b "$dir/jar" -H "Origin: http://127.0.0.1:$port" -H 'X-TidyDrive: 1' -H 'Content-Type: application/json' "$@"; }
code() { curl -s -o "$dir/out" -w '%{http_code}' -c "$dir/jar" -b "$dir/jar" -H "Origin: http://127.0.0.1:$port" -H 'X-TidyDrive: 1' -H 'Content-Type: application/json' "$@"; }
start() {
  # The pauses before the first original and after each one are long: on a busy disk the cut itself can take seconds.
  # The pauses at each file copied and at each file put in the drive's Safe Bin are there for the same reason:
  # without them all six small files can be done before the table is switched.
  env TIDYDRIVE_SLOW=drive_locked:400,files_source_read:2000,drive_bin_move:2000,across_bin:10000,across_bin_item:10000 "$tidy" serve --config "$dir/c.toml" 2>> "$dir/log" & pid=$!
  for i in $(seq 100); do curl -s "http://127.0.0.1:$port/health" > /dev/null && break; sleep 0.1; done
  ask -d '{"password":"a good long password"}' "http://127.0.0.1:$port/api/login" > /dev/null
}
stop() { kill $pid 2>/dev/null || true; wait $pid 2>/dev/null || true; pid=; }
hex() { printf '%s' "$1" | od -An -tx1 | tr -d ' \n'; }
on() { printf '{"place":"drive:%s","rel":"%s"}' "$key" "$(hex "$1")"; }
arc() { printf '{"place":"archive","rel":"%s"}' "$(hex "$1")"; }
job_of() { # action things to: Plan and press; echoes the job's id
  ask -d "{\"action\":\"$1\",\"things\":[$2],\"to\":$3}" "http://127.0.0.1:$port/api/files/plan" > "$dir/plan"
  jq -e .id "$dir/plan" > /dev/null || { cat "$dir/plan" >&2; echo none; return; }
  ask -d "$(jq -c '{id: .id, confirm: .button}' "$dir/plan")" "http://127.0.0.1:$port/api/files/run" | jq -r .job
}
job() { ask "http://127.0.0.1:$port/api/files/jobs/$1"; }
wait_end() {
  for i in $(seq 600); do
    s=$(job "$1" | jq -r .state)
    case $s in done|failed|stopped) echo "$s"; return;; esac
    sleep 0.1
  done
  echo timeout
}
wait_done_files() { # job n
  for i in $(seq 300); do [ "$(job "$1" | jq -r '.doneFiles // 0')" -ge "$2" ] && return 0; sleep 0.05; done; return 1
}
mount_dev() { # device mountpoint rw|ro
  o="$3"; [ -n "$opts" ] && o="$o,$opts"
  [ "$mtype" = ext4 ] && [ "$3" = ro ] && o="$o,noload"
  sudo -n mount -t "$mtype" -o "$o" "$1" "$2"
}
to_error() { sudo -n dmsetup suspend "$dm"; sudo -n dmsetup load "$dm" --table "0 $sectors error"; sudo -n dmsetup resume "$dm"; }
to_linear() { sudo -n dmsetup suspend "$dm"; sudo -n dmsetup load "$dm" --table "0 $sectors linear $la 0"; sudo -n dmsetup resume "$dm"; }
# The program stopped, the image unmounted, its table put back, then plugged in again
# read-only (as the helper mounts it) and listed so; the program started again.
plug_in_again() {
  stop
  sudo -n umount "$mnt" 2>/dev/null || sudo -n umount -l "$mnt"
  to_linear
  mount_dev "$dev" "$mnt" ro
  jq '.drives[0].parts[0].state = "mounted-ro" | .drives[0].parts[0].can_allow_changes = true' "$dir/state.json" > "$dir/state.tmp" && mv "$dir/state.tmp" "$dir/state.json"
  start
}
allow() {
  c=$(code -d "{\"part\":\"$key\"}" "http://127.0.0.1:$port/api/drives/allow-changes")
  [ "$c" = 200 ] || fail "allow changes: $(cat "$dir/out")"
}
parts_below() { find "$1" -name '.tidydrive-part*' 2>/dev/null; }
# Every file of a sums list is still on the drive, whole: at its place or in the drive's Safe Bin.
kept() {
  find "$mnt" -type f -exec sha256sum {} + 2>/dev/null | cut -c1-64 | sort -u > "$dir/on.sums"
  while read -r sum _; do grep -qx "$sum" "$dir/on.sums" || return 1; done < "$1"
}
history_files() { # job: the files its History line counts
  ask "http://127.0.0.1:$port/api/history" | jq -r "[.lines[] | select(.detail.job==$1)][0].detail.files // 0"
}

for fs in ${TD_FORMATS:-ext4 vfat exfat ntfs3}; do
  img="$dir/$fs.img"; rm -f "$img"; truncate -s 96M "$img"; sectors=$((96 * 2048))
  case $fs in
    ext4) mkfs.ext4 -q -F -L CAM -E root_owner=$uid:$gid "$img"; mtype=ext4; opts=; ftype=ext4;;
    vfat) mkfs.vfat -n CAM "$img" > /dev/null; mtype=vfat; opts="uid=$uid,gid=$gid,umask=0077,utf8,shortname=mixed"; ftype=vfat;;
    exfat) mkfs.exfat -L CAM "$img" > /dev/null; mtype=exfat; opts="uid=$uid,gid=$gid,umask=0077"; ftype=exfat;;
    ntfs3) mkfs.ntfs -q -F -f -L CAM "$img" > /dev/null 2>&1; mtype=ntfs3; opts="uid=$uid,gid=$gid,umask=0077,windows_names"; ftype=ntfs;;
  esac
  la=$(sudo -n losetup --show -f "$img"); echo "$la" >> "$dir/loops"
  sudo -n blockdev --setrw "$la"      # a free loop device can still carry a read-only mark
  dm="td-dmerr-$$-$fs"
  sudo -n dmsetup create "$dm" --table "0 $sectors linear $la 0"; echo "$dm" >> "$dir/dms"
  dev="/dev/mapper/$dm"
  for i in $(seq 50); do [ -e "$dev" ] && break; sleep 0.1; done
  uuid=$(sudo -n blkid -s UUID -o value "$dev")
  mnt="$dir/drives/CAM ($fs)"; mkdir -p "$mnt"
  # Six files of 3 MiB on the drive, for the move that reads them.
  mount_dev "$dev" "$mnt" rw
  mkdir -p "$mnt/Cam/R" "$mnt/W" "$mnt/Cam/D" "$mnt/Cam/S" "$mnt/Cam/T"
  for i in 1 2 3 4 5 6; do head -c 3145728 /dev/urandom > "$mnt/Cam/R/r$i.bin"; done
  for i in 1 2 3 4 5 6; do head -c 1048576 /dev/urandom > "$mnt/Cam/D/d$i.bin"; done
  for i in 1 2 3 4; do head -c 1048576 /dev/urandom > "$mnt/Cam/S/s$i.bin"; done
  for i in 1 2 3; do head -c 1048576 /dev/urandom > "$mnt/Cam/T/t$i.bin"; done
  (cd "$mnt/Cam/R" && sha256sum r*.bin) > "$dir/r.sums"
  (cd "$mnt/Cam/D" && sha256sum d*.bin) > "$dir/d.sums"
  (cd "$mnt/Cam/S" && sha256sum s*.bin) > "$dir/s.sums"
  (cd "$mnt/Cam/T" && sha256sum t*.bin) > "$dir/t.sums"
  sudo -n umount "$mnt"; mount_dev "$dev" "$mnt" ro
  cat > "$dir/state.json" <<J
{"drives":[{"id":"usb-Test_$fs","model":"Test Model","vendor":"Test","size":100663296,
 "health":{"state":"good","text":"Healthy"},"can_eject":true,
 "parts":[{"id":"dma","uuid":"$uuid","label":"CAM","fstype":"$ftype","size":100663296,"free":50000000,
 "used":1000000,"state":"mounted-ro","message":"","path":"$mnt","can_allow_changes":true,"incomplete":false,
 "image":"$dev","mount_type":"$mtype","opts":"$opts"}]}]}
J
  # The move of each format goes to its own Archive folder (the formats before it left copies).
  mkdir -p "$dir/archive/From $fs" "$dir/archive/Bin $fs" "$dir/archive/Cut $fs"
  : > "$dir/log"; rm -f "$dir/jar"
  start
  # The drive's key as the program gives it (its number and a mark of its serial).
  key=$(ask "http://127.0.0.1:$port/api/drives" | jq -r '.drives[0].parts[0].key')
  case "$key" in "$(echo "$uuid" | tr 'A-Z' 'a-z')"_*) ;; *) fail "the drive's key: $key";; esac
  allow
  # Mid-write: a copy from the Archive to the drive; after two files the table turns to errors.
  job=$(job_of copy "$(arc Big)" "$(on W)")
  [ "$job" != none ] || fail "the copy was not pressed"
  wait_done_files "$job" 2 || fail "the copy did not start: $(job "$job")"
  to_error
  s=$(wait_end "$job")
  j=$(job "$job")
  [ "$s" = stopped ] || fail "mid-write: the copy ended $s, not stopped: $j"
  echo "$j" | jq -r .message | grep -qF "$words" || fail "mid-write: the words: $j"
  done_files=$(echo "$j" | jq -r .doneFiles)
  hist=$(history_files "$job")
  plug_in_again
  # What the History line counts is on the drive at final names, whole; no part-file is at a
  # final name. A file named as the drive failed may be there or not: it is not counted, and
  # said as one that may not be saved (ruling CY 2).
  unsaved=$(echo "$j" | jq -r '.unsaved // 0')
  n=0
  for f in "$mnt/W/Big/"*.bin; do
    [ -e "$f" ] || continue
    cmp -s "$f" "$dir/archive/Big/$(basename "$f")" || fail "mid-write: $(basename "$f") on the drive is not the Archive's"
    n=$((n + 1))
  done
  [ "$hist" = "$done_files" ] && [ "$n" -ge "$hist" ] && [ "$n" -le $((hist + unsaved)) ] || fail "mid-write: $n files on the drive, History counts $hist, the job $done_files, and $unsaved may not be saved"
  [ "$unsaved" = 0 ] || echo "$j" | jq -r .message | grep -qF "may not be saved on" || fail "mid-write: the unsaved file is not named: $j"
  [ "$(job "$job" | jq -r .state)" = stopped ] || fail "mid-write: after the restart the job is $(job "$job" | jq -r .state)"
  left_before=$(parts_below "$mnt" | wc -l)
  allow
  # BT.1 3: the part-file the cut copy left goes at the next writable mount (its probe).
  for i in $(seq 50); do [ -z "$(parts_below "$mnt")" ] && break; sleep 0.1; done
  [ -z "$(parts_below "$mnt")" ] || fail "mid-write: a part-file stayed after the next writable mount: $(parts_below "$mnt")"
  echo "$fs: mid-write: stopped in words after $n of 6 files (History $hist, may not be saved $unsaved); $left_before part-file(s) left, gone at the next mount"
  # Mid-read: a move from the drive into the Archive; its files are read cold (fresh mount).
  job=$(job_of move "$(on Cam/R)" "$(arc "From $fs")")
  [ "$job" != none ] || fail "the move was not pressed"
  wait_done_files "$job" 2 || fail "the move did not start: $(job "$job")"
  to_error
  s=$(wait_end "$job")
  j=$(job "$job")
  [ "$s" = stopped ] || fail "mid-read: the move ended $s, not stopped: $j"
  echo "$j" | jq -r .message | grep -qF "$words" || fail "mid-read: the words: $j"
  plug_in_again
  (cd "$mnt/Cam/R" && sha256sum -c --quiet "$dir/r.sums") || fail "mid-read: an original on the drive is lost or changed"
  [ -z "$(parts_below "$dir/archive")" ] || fail "mid-read: a part-file in the Archive: $(parts_below "$dir/archive")"
  m=0
  for f in "$dir/archive/From $fs/R/"*.bin; do
    [ -e "$f" ] || continue
    cmp -s "$f" "$mnt/Cam/R/$(basename "$f")" || fail "mid-read: the Archive's $(basename "$f") is not the drive's"
    m=$((m + 1))
  done
  echo "$fs: mid-read: stopped in words; all 6 originals still on the drive, $m whole copies in the Archive"
  # A delete on the drive, its Safe Bin step cut by read and write errors: stopped in the words
  # (never "the drive is gone", never failed); every file still on the drive, at its place or in
  # the drive's Safe Bin, whole.
  allow
  things=""; for i in 1 2 3 4 5 6; do things="$things${things:+,}$(on "Cam/D/d$i.bin")"; done
  ask -d "{\"ask\":{\"kind\":\"things\",\"things\":[$things]},\"days\":30}" "http://127.0.0.1:$port/api/cleanup/plan" > "$dir/plan"
  job=$(ask -d "$(jq -c '{plan: .id, confirm: .button, typed: "MOVE"}' "$dir/plan")" "http://127.0.0.1:$port/api/cleanup/run" | jq -r .job)
  [ -n "$job" ] && [ "$job" != null ] || fail "the delete was not pressed: $(cat "$dir/plan")"
  wait_done_files "$job" 1 || fail "the delete did not start: $(job "$job")"
  to_error
  s=$(wait_end "$job")
  j=$(job "$job")
  [ "$s" = stopped ] || fail "delete: the delete ended $s, not stopped: $j"
  echo "$j" | jq -r .message | grep -qF "$words" || fail "delete: the words: $j"
  plug_in_again
  kept "$dir/d.sums" || fail "delete: a file of the delete is lost or changed on the drive"
  echo "$fs: delete: stopped in words after $(echo "$j" | jq -r .doneFiles) of 6; every file kept on the drive"
  # A move from the drive into the Archive, cut in its Safe Bin step (the pause before it).
  allow
  job=$(job_of move "$(on Cam/S)" "$(arc "Bin $fs")")
  [ "$job" != none ] || fail "the move to the bin step was not pressed"
  for i in $(seq 300); do [ "$(job "$job" | jq -r .step)" = bin ] && break; sleep 0.05; done
  [ "$(job "$job" | jq -r .step)" = bin ] || fail "move bin: never reached its Safe Bin step: $(job "$job")"
  to_error
  s=$(wait_end "$job")
  j=$(job "$job")
  [ "$s" = stopped ] || fail "move bin: the move ended $s, not stopped: $j"
  echo "$j" | jq -r .message | grep -qF "$words" || fail "move bin: the words: $j"
  plug_in_again
  kept "$dir/s.sums" || fail "move bin: an original is lost or changed on the drive"
  for f in "$dir/archive/Bin $fs/S/"*.bin; do
    [ -e "$f" ] || continue
    grep -q "$(sha256sum < "$f" | cut -c1-64)" "$dir/s.sums" || fail "move bin: the Archive's $(basename "$f") is not whole"
  done
  echo "$fs: move bin step: stopped in words; every original kept on the drive"
  # A move of three files from the drive, cut in its Safe Bin step after the first original
  # went into the drive's Safe Bin (the pause after each one).
  allow
  things=""; for i in 1 2 3; do things="$things${things:+,}$(on "Cam/T/t$i.bin")"; done
  # The batch this move makes is a new one (the delete above left its own in the bin).
  ls "$mnt/.tidydrive-safebin/" > "$dir/batches.before" 2>/dev/null || : > "$dir/batches.before"
  first_in() {
    for b in $(ls "$mnt/.tidydrive-safebin/" 2>/dev/null); do
      grep -qx "$b" "$dir/batches.before" && continue
      [ -e "$mnt/.tidydrive-safebin/$b/items/0" ] && return 0
    done
    return 1
  }
  job=$(job_of move "$things" "$(arc "Cut $fs")")
  [ "$job" != none ] || fail "the move cut after one original was not pressed"
  for i in $(seq 600); do first_in && break; sleep 0.05; done
  first_in || fail "move cut: no original went to the drive's Safe Bin: $(job "$job")"
  to_error
  s=$(wait_end "$job")
  j=$(job "$job")
  [ "$s" = stopped ] || fail "move cut: the move ended $s, not stopped: $j"
  echo "$j" | jq -r .message | grep -qF "$words" || fail "move cut: the words: $j"
  ask "http://127.0.0.1:$port/api/history" | jq -c "[.lines[] | select(.detail.job==$job)][0]" > "$dir/line"
  jq -r .text "$dir/line" | grep -qF "The originals of 1 thing are in the drive's own Safe Bin" || fail "move cut: History does not name the original in the drive's Safe Bin: $(cat "$dir/line")"
  jq -r .text "$dir/line" | grep -qF "The originals stayed where they were" && fail "move cut: History says the originals stayed: $(cat "$dir/line")"
  [ "$(jq -r '.detail.batch // ""' "$dir/line")" != "" ] || fail "move cut: History keeps no batch: $(cat "$dir/line")"
  [ "$(jq -r '.detail.binned | length' "$dir/line")" = 1 ] || fail "move cut: History's binned list: $(cat "$dir/line")"
  seq=$(jq -r .seq "$dir/line")
  plug_in_again
  allow
  kept "$dir/t.sums" || fail "move cut: an original is lost or changed on the drive"
  before=$(ask "http://127.0.0.1:$port/api/history" | jq '[.lines[].seq] | max')
  c=$(code -d "{\"seq\":$seq}" "http://127.0.0.1:$port/api/files/undo")
  [ "$c" = 200 ] || fail "move cut: Undo answered $c: $(cat "$dir/out")"
  grep -qF "The originals are back" "$dir/out" || fail "move cut: Undo's words: $(cat "$dir/out")"
  (cd "$mnt/Cam/T" && sha256sum -c --quiet "$dir/t.sums") || fail "move cut: after Undo an original is not back at its place, whole"
  for i in 1 2 3; do [ ! -e "$dir/archive/Cut $fs/t$i.bin" ] || fail "move cut: after Undo the copy t$i.bin is still in the Archive folder"; done
  ask "http://127.0.0.1:$port/api/history" | jq -c "[.lines[] | select(.seq > $before)] | sort_by(.seq)" > "$dir/after"
  first_put=$(jq -r '[.[] | select(.kind=="put_back")][0].seq // empty' "$dir/after")
  first_other=$(jq -r '[.[] | select(.kind!="put_back")][0].seq // empty' "$dir/after")
  [ -n "$first_put" ] && [ -n "$first_other" ] && [ "$first_put" -lt "$first_other" ] || fail "move cut: the original did not go back before the copies went: $(cat "$dir/after")"
  echo "$fs: move cut after one original: stopped in words; History names 1 original in the drive's Safe Bin; Undo put it back before the copies went"
  stop
  sudo -n umount "$mnt"
  sudo -n dmsetup remove "$dm"; sed -i "/^$dm\$/d" "$dir/dms"
  sudo -n losetup -d "$la"; sed -i "\#^$la\$#d" "$dir/loops"
done
echo "drive errors on loop images: ok"
