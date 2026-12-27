#!/bin/sh
# T8 (brief 18 o): changes on real drives, on loop images of ext4, vfat, exfat and ntfs3, with
# a stand-in for the host's drive helper (scripts/fake-drive-helper.py) that really mounts the
# images. For each format: the write probe and its time, every instant action, names in other
# capitals, delete into the drive's Safe Bin, Put back after the image was unmounted and
# mounted again, Delete now, Read-only while a big delete runs (nothing lost), a second image
# with the same label in the same folder is never written to, and Empty cut off by a stop of
# the program is finished at the next mount. ext4 is changeable here only because the
# stand-in offers it (planning BT.1); the host's helper never does.
# Everything is made under a temporary folder and undone at the end. Needs sudo -n for
# losetup and mount; a machine without it prints NOT RUN, which fails the gate.
# usage: test-drive-changes.sh TIDYDRIVE_TEST_PROGRAM (built with --features testing)
set -e
tidy=$(realpath "$1")
here=$(dirname "$(realpath "$0")")
if ! sudo -n true 2>/dev/null; then echo "drive changes on loop images: NOT RUN (no sudo)"; exit 1; fi
for t in mkfs.vfat mkfs.exfat mkfs.ntfs mkfs.ext4 jq curl python3 blkid; do
  command -v $t > /dev/null || { echo "drive changes on loop images: NOT RUN (no $t)"; exit 1; }
done
dir=$(mktemp -d)
pid=; hpid=
cleanup() {
  [ -n "$pid" ] && kill $pid 2>/dev/null || true
  [ -n "$hpid" ] && kill $hpid 2>/dev/null || true
  for m in $(cat "$dir/inner" 2>/dev/null); do sudo -n umount -l "$m" 2>/dev/null || true; done
  for m in "$dir"/drives/*; do sudo -n umount "$m" 2>/dev/null || sudo -n umount -l "$m" 2>/dev/null || true; done
  for d in $(cat "$dir/dms" 2>/dev/null); do sudo -n dmsetup remove --force "$d" 2>/dev/null || true; done
  for l in $(cat "$dir/loops" 2>/dev/null); do sudo -n losetup -d "$l" 2>/dev/null || true; done
  rm -rf "$dir"
}
trap cleanup EXIT
uid=$(id -u); gid=$(id -g)
port=8497
mkdir -p "$dir/archive/Photos" "$dir/drives" "$dir/m"
mkdir -m 700 "$dir/data"
head -c 3000 /dev/urandom > "$dir/archive/Photos/p.jpg"
# For the copies to a drive (brief 18 i, k): six files of 3 MiB.
mkdir -p "$dir/archive/Big"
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
  env $1 "$tidy" serve --config "$dir/c.toml" 2>> "$dir/log" & pid=$!
  for i in $(seq 100); do curl -s "http://127.0.0.1:$port/health" > /dev/null && break; sleep 0.1; done
  ask -d '{"password":"a good long password"}' "http://127.0.0.1:$port/api/login" > /dev/null
}
stop() { kill $pid 2>/dev/null || true; wait $pid 2>/dev/null || true; pid=; }
hex() { printf '%s' "$1" | od -An -tx1 | tr -d ' \n'; }
on() { printf '{"place":"drive:%s","rel":"%s"}' "$key" "$(hex "$1")"; }
arc() { printf '{"place":"archive","rel":"%s"}' "$(hex "$1")"; }
# Plan and press a copy job; echoes its id.
copy_job() {
  ask -d "{\"action\":\"copy\",\"things\":[$1],\"to\":$2}" "http://127.0.0.1:$port/api/files/plan" > "$dir/plan"
  jq -e .id "$dir/plan" > /dev/null || { cat "$dir/plan" >&2; echo none; return; }
  ask -d "$(jq -c '{id: .id, confirm: .button}' "$dir/plan")" "http://127.0.0.1:$port/api/files/run" | jq -r .job
}
job_field() { ask "http://127.0.0.1:$port/api/files/jobs/$1" | jq -r ".$2"; }
wait_state() { # job state
  for i in $(seq 300); do [ "$(job_field "$1" state)" = "$2" ] && return 0; sleep 0.1; done; return 1
}
same_big() { # folder on the drive: every file there is the Archive's own bytes
  for f in "$1"/*.bin; do [ -e "$f" ] || continue; cmp -s "$f" "$dir/archive/Big/$(basename "$f")" || return 1; done
}
no_parts() { [ -z "$(find "$mnt" -name '.tidydrive-part*' 2>/dev/null | head -1)" ]; }
# Plan, then run as the page does; the run's HTTP code, its body in $dir/out.
act() {
  ask -d "$1" "http://127.0.0.1:$port/api/files/plan" > "$dir/plan"
  jq -e .id "$dir/plan" > /dev/null || { cat "$dir/plan"; return 9; }
  code -d "$(jq -c '{id: .id, confirm: .button}' "$dir/plan")" "http://127.0.0.1:$port/api/files/run"
}
# A delete on the drive: plan, press with MOVE, wait for its job; echoes the job's state.
delete() {
  ask -d "{\"ask\":{\"kind\":\"things\",\"things\":[$1]},\"days\":30}" "http://127.0.0.1:$port/api/cleanup/plan" > "$dir/dplan"
  jq -e .id "$dir/dplan" > /dev/null || { cat "$dir/dplan" >&2; echo none; return; }
  ask -d "$(jq -c '{plan: .id, confirm: .button, typed: "MOVE"}' "$dir/dplan")" "http://127.0.0.1:$port/api/cleanup/run" > "$dir/drun"
  job=$(jq -r .job "$dir/drun")
  [ "$job" = null ] && { cat "$dir/drun" >&2; echo none; return; }
  [ "${2:-}" = nowait ] && { echo "$job"; return; }
  wait_job "$job"
}
wait_job() {
  for i in $(seq 600); do
    s=$(ask "http://127.0.0.1:$port/api/files/jobs/$1" | jq -r .state)
    case $s in done|failed|stopped) echo "$s"; return;; esac
    sleep 0.1
  done
  echo timeout
}
# A pull: the helper no longer lists the drive and its mount is cut (a lazy unmount); then
# plug_in mounts it again read-only, as the helper does, and lists it so.
pull() {
  cp "$dir/state.json" "$dir/state.keep"
  jq '.drives = []' "$dir/state.keep" > "$dir/state.json"
  sudo -n umount -l "$mnt"
}
plug_in() {
  mount_img "$(jq -r '.drives[0].parts[0].image' "$dir/state.keep")" ro "$mnt"
  jq '.drives[0].parts[0].state = "mounted-ro" | .drives[0].parts[0].can_allow_changes = true' "$dir/state.keep" > "$dir/state.json"; sleep 1.2
}
allow() {
  c=$(code -d "{\"part\":\"$key\"}" "http://127.0.0.1:$port/api/drives/allow-changes")
  [ "$c" = 200 ] || fail "allow changes: $(cat "$dir/out")"
}
# Plan and press a move job; echoes its id.
move_job() {
  ask -d "{\"action\":\"move\",\"things\":[$1],\"to\":$2}" "http://127.0.0.1:$port/api/files/plan" > "$dir/plan"
  jq -e .id "$dir/plan" > /dev/null || { cat "$dir/plan" >&2; echo none; return; }
  ask -d "$(jq -c '{id: .id, confirm: .button}' "$dir/plan")" "http://127.0.0.1:$port/api/files/run" | jq -r .job
}
# Every file below $1 (relative names) has the same bytes below $2.
same_tree() { (cd "$1" && find . -type f) | while read -r f; do cmp -s "$1/$f" "$2/$f" || { echo "$f"; return 1; }; done; }
section() { ask "http://127.0.0.1:$port/api/safebin" | jq -c ".drives[] | select(.key==\"$key\")"; }
# What the Safe Bin page sends for Empty: the list it was given (none when the bin is empty).
empty_ask() { section | jq -cs --arg place "bin:$key" '{place: $place, typed: "delete for good", shown: (.[0].shown // []), mark: (.[0].mark // "")}'; }
mount_img() { # image-loop mountpoint rw|ro
  o="$2"; [ -n "$opts" ] && o="$o,$opts"
  [ "$mtype" = ext4 ] && [ "$2" = ro ] && o="$o,noload"
  sudo -n mount -t "$mtype" -o "$o" "$1" "$3"
}
# A free loop device can still carry the read-only mark of what was on it before.
newloop() { l=$(sudo -n losetup --show -f "$1"); echo "$l" >> "$dir/loops"; sudo -n blockdev --setrw "$l"; echo "$l"; }
set_state() { # field value (JSON) for the one part
  jq ".drives[0].parts[0].$1 = $2" "$dir/state.json" > "$dir/state.tmp" && mv "$dir/state.tmp" "$dir/state.json"
}
seal() { (cd "$1" && find . -path ./.tidydrive-safebin -prune -o -path ./lost+found -prune -o -type f -printf '%p %s\n' 2>/dev/null | sort | sha256sum); }

for fs in ${TD_FORMATS:-ext4 vfat exfat ntfs3}; do
  img="$dir/$fs.img"; imgb="$dir/$fs-b.img"
  rm -f "$img" "$imgb"; truncate -s 96M "$img"; truncate -s 96M "$imgb"
  case $fs in
    ext4) mkfs.ext4 -q -F -L CAM -E root_owner=$uid:$gid "$img"; mkfs.ext4 -q -F -L CAM -E root_owner=$uid:$gid "$imgb"
          mtype=ext4; opts=; ftype=ext4; many=1500;;
    vfat) mkfs.vfat -n CAM "$img" > /dev/null; mkfs.vfat -n CAM "$imgb" > /dev/null
          mtype=vfat; opts="uid=$uid,gid=$gid,umask=0077,utf8,shortname=mixed"; ftype=vfat; many=5000;;
    exfat) mkfs.exfat -L CAM "$img" > /dev/null; mkfs.exfat -L CAM "$imgb" > /dev/null
          mtype=exfat; opts="uid=$uid,gid=$gid,umask=0077"; ftype=exfat; many=1500;;
    ntfs3) mkfs.ntfs -q -F -f -L CAM "$img" > /dev/null 2>&1; mkfs.ntfs -q -F -f -L CAM "$imgb" > /dev/null 2>&1
          mtype=ntfs3; opts="uid=$uid,gid=$gid,umask=0077,windows_names"; ftype=ntfs; many=5000;;
  esac
  la=$(newloop "$img"); lb=$(newloop "$imgb")
  uuid=$(sudo -n blkid -s UUID -o value "$la"); uuidb=$(sudo -n blkid -s UUID -o value "$lb")
  mnt="$dir/drives/CAM ($fs)"; mkdir -p "$mnt"
  # The files, written while the image is mounted for the test, then read-only as plugged in.
  mount_img "$la" rw "$mnt"
  mkdir -p "$mnt/Cam/Sub" "$mnt/Cam/Many"
  head -c 2000 /dev/urandom > "$mnt/Cam/a.jpg"; head -c 2100 /dev/urandom > "$mnt/Cam/b.jpg"
  head -c 2200 /dev/urandom > "$mnt/Cam/c.jpg"; head -c 10 /dev/urandom > "$mnt/Cam/Sub/1.txt"
  head -c 20 /dev/urandom > "$mnt/Cam/Sub/2.txt"
  i=0; while [ $i -lt $many ]; do printf 'x%s' $i > "$mnt/Cam/Many/f$i.txt"; i=$((i+1)); done
  csum=$(sha256sum < "$mnt/Cam/c.jpg")
  sudo -n umount "$mnt"; mount_img "$la" ro "$mnt"
  cat > "$dir/state.json" <<J
{"drives":[{"id":"usb-Test_$fs","model":"Test Model","vendor":"Test","size":100663296,
 "health":{"state":"good","text":"Healthy"},"can_eject":true,
 "parts":[{"id":"loopa","uuid":"$uuid","label":"CAM","fstype":"$ftype","size":100663296,"free":50000000,
 "used":1000000,"state":"mounted-ro","message":"","path":"$mnt","can_allow_changes":true,"incomplete":false,
 "image":"$la","mount_type":"$mtype","opts":"$opts"}]}]}
J
  : > "$dir/log"; rm -f "$dir/jar"
  start ""
  # The drive's key as the program gives it (its number and a mark of its serial).
  key=$(ask "http://127.0.0.1:$port/api/drives" | jq -r '.drives[0].parts[0].key')
  case "$key" in "$(echo "$uuid" | tr 'A-Z' 'a-z')"_*) ;; *) fail "the drive's key: $key";; esac
  # a: Allow changes probes the new mount at once.
  c=$(code -d "{\"part\":\"$key\"}" "http://127.0.0.1:$port/api/drives/allow-changes")
  [ "$c" = 200 ] || fail "allow changes: $(cat "$dir/out")"
  grep -q 'Changes were allowed on CAM\.' "$dir/out" || fail "allow changes said: $(cat "$dir/out")"
  [ -f "$mnt/.tidydrive-safebin/READ ME.txt" ] || fail "no READ ME"
  [ "$(ls -A "$mnt/.tidydrive-safebin")" = "READ ME.txt" ] || fail "probe names left: $(ls -A "$mnt/.tidydrive-safebin")"
  w=$(ask "http://127.0.0.1:$port/api/drives" | jq -r '.drives[0].parts[0].changes')
  [ "$w" = ok ] || fail "probe word $w"
  ms=$(grep 'drive probe' "$dir/log" | head -1 | grep -oE 'ms[":= ]+[0-9]+' | grep -oE '[0-9]+$' || true)
  echo "$fs: write probe ${ms:-?} ms"
  # The instant actions.
  [ "$(act "{\"action\":\"new_folder\",\"to\":$(on ""),\"name\":\"$(hex Trip)\"}")" = 200 ] || fail "new folder: $(cat "$dir/out")"
  [ "$(act "{\"action\":\"new_file\",\"to\":$(on Trip),\"name\":\"$(hex notes.txt)\"}")" = 200 ] || fail "new file: $(cat "$dir/out")"
  [ -f "$mnt/Trip/notes.txt" ] || fail "no new file"
  r=$(act "{\"action\":\"new_folder\",\"to\":$(on ""),\"name\":\"$(hex TRIP)\"}" || true)
  [ "$r" != 200 ] || fail "TRIP was made beside Trip"
  [ "$(act "{\"action\":\"rename\",\"things\":[$(on Cam/a.jpg)],\"name\":\"$(hex a2.jpg)\"}")" = 200 ] || fail "rename: $(cat "$dir/out")"
  [ "$(act "{\"action\":\"move\",\"things\":[$(on Cam/b.jpg)],\"to\":$(on Trip)}")" = 200 ] || fail "move: $(cat "$dir/out")"
  [ -f "$mnt/Cam/a2.jpg" ] && [ -f "$mnt/Trip/b.jpg" ] || fail "rename or move not on the drive"
  # A folder renamed, for the Undo after the next mount below.
  mkdir "$mnt/Day"; : > "$mnt/Day/x.txt"
  [ "$(act "{\"action\":\"rename\",\"things\":[$(on Day)],\"name\":\"$(hex "Day 2")\"}")" = 200 ] || fail "rename of a folder: $(cat "$dir/out")"
  # OPS2-6: only the capitals of a name change. Done, or refused in words; the file is whole and
  # under the name the answer says. Which of the two is shown, not judged, here.
  head -c 900 /dev/urandom > "$mnt/Cam/Caps.JPG"; caps=$(sha256sum < "$mnt/Cam/Caps.JPG")
  : > "$dir/out"; r=$(act "{\"action\":\"rename\",\"things\":[$(on Cam/Caps.JPG)],\"name\":\"$(hex caps.jpg)\"}" || true)
  n=$(ls "$mnt/Cam" | grep -i '^caps' || true)
  if [ "$r" = 200 ]; then [ "$n" = caps.jpg ] || fail "a change of capitals was said done, and the names are: $n"
  else [ "$n" = Caps.JPG ] || fail "a change of capitals was refused, and the names are: $n"; fi
  [ "$(sha256sum < "$mnt/Cam/$n")" = "$caps" ] || fail "a change of capitals changed the file"
  echo "$fs: capitals only: $([ "$r" = 200 ] && echo done || echo "refused: $r $(cat "$dir/out")")"
  # Delete into the drive's Safe Bin.
  s=$(delete "$(on Cam/c.jpg),$(on Cam/Sub)")
  [ "$s" = done ] || fail "delete: $s"
  [ ! -e "$mnt/Cam/c.jpg" ] && [ ! -e "$mnt/Cam/Sub" ] || fail "delete left things"
  [ "$(section | jq .items)" = 2 ] || fail "bin section: $(section)"
  # d: Put back after the image is unmounted and mounted again (another mount).
  stop; sudo -n umount "$mnt"; mount_img "$la" rw "$mnt"; start ""
  [ "$(ls "$mnt/Cam" | grep -i '^caps')" = "$n" ] && [ "$(sha256sum < "$mnt/Cam/$n")" = "$caps" ] || fail "after the next mount: $(ls "$mnt/Cam" | grep -i '^caps')"
  # OPS2-4: Undo of a rename and of a move after another mount; a renamed folder is refused.
  undo_of() { # action, hex of where it left the thing; the HTTP code
    seq=$(ask "http://127.0.0.1:$port/api/history" | jq -r "[.lines[] | select(.detail.action==\"$1\" and .kind!=\"undone\" and .detail.items[0].to==\"$2\")][0].seq")
    code -d "{\"seq\":$seq}" "http://127.0.0.1:$port/api/files/undo"
  }
  [ "$(undo_of rename "$(hex Cam/a2.jpg)")" = 200 ] && [ -f "$mnt/Cam/a.jpg" ] && [ ! -e "$mnt/Cam/a2.jpg" ] || fail "undo of a rename after a remount: $(cat "$dir/out")"
  [ "$(undo_of move "$(hex Trip/b.jpg)")" = 200 ] && [ -f "$mnt/Cam/b.jpg" ] && [ ! -e "$mnt/Trip/b.jpg" ] || fail "undo of a move after a remount: $(cat "$dir/out")"
  # A folder has only its number to be known by: sure where the numbers stay (NTFS, ext4), not on FAT and exFAT.
  c=$(undo_of rename "$(hex "Day 2")")
  case "$fs" in
    vfat|exfat) [ "$c" = 409 ] && grep -q 'cannot be sure that Day 2 is still the same folder' "$dir/out" && [ -d "$mnt/Day 2" ] ;;
    *) [ "$c" = 200 ] && [ -d "$mnt/Day" ] && [ ! -e "$mnt/Day 2" ] ;;
  esac || fail "undo of a folder rename after a remount: $c $(cat "$dir/out")"
  row=$(section | jq -c '.rows[] | select(.path=="Cam/c.jpg")')
  c=$(code -d "$(echo "$row" | jq -c "{batch: .batch, n: .n, place: \"bin:$key\"}")" "http://127.0.0.1:$port/api/safebin/put-back")
  [ "$c" = 200 ] || fail "put back after a remount: $(cat "$dir/out")"
  grep -q 'changed in the Safe Bin' "$dir/out" && fail "put back said changed: $(cat "$dir/out")"
  [ "$(sha256sum < "$mnt/Cam/c.jpg")" = "$csum" ] || fail "put back content differs"
  c=$(code -d "$(section | jq -c '{place: .place, mark: .mark, typed: "delete for good"} + (.rows[] | select(.path=="Cam/Sub") | {batch, n})')" "http://127.0.0.1:$port/api/safebin/delete-shown")
  [ "$c" = 200 ] || fail "delete now: $(cat "$dir/out")"
  [ -z "$(section)" ] || fail "bin not empty: $(section)"
  # Something mounted inside an item: it waits with its reason, the other item goes, nothing of
  # what is mounted is touched; once it is unmounted, Empty takes the item.
  mkdir -p "$mnt/Cam/Held/inner"; echo keep > "$mnt/Cam/Held/a.txt"; echo go > "$mnt/Cam/goes.txt"
  s=$(delete "$(on Cam/Held),$(on Cam/goes.txt)")
  [ "$s" = done ] || fail "delete for the mount test: $s"
  inner=$(find "$mnt/.tidydrive-safebin" -type d -name inner)
  sudo -n mount -t tmpfs -o "uid=$uid,gid=$gid,mode=0700,size=1M" none "$inner"
  echo other > "$inner/other.txt"
  c=$(code -d "$(section | jq -c '{place: .place, mark: .mark, typed: "delete for good"} + (.rows[] | select(.path=="Cam/Held") | {batch, n})')" "http://127.0.0.1:$port/api/safebin/delete-shown")
  [ "$c" = 409 ] && grep -q 'cannot be removed now: something is mounted' "$dir/out" || fail "delete now with a mount inside: $c $(cat "$dir/out")"
  c=$(code -d "$(empty_ask)" "http://127.0.0.1:$port/api/safebin/empty-shown")
  [ "$c" = 200 ] && grep -q '1 item cannot be removed now' "$dir/out" || fail "empty with a mount inside: $c $(cat "$dir/out")"
  [ "$(section | jq -r '[.rows[].path] | join(",")')" = Cam/Held ] || fail "after empty with a mount inside: $(section)"
  [ "$(cat "$inner/other.txt")" = other ] && [ -f "$(dirname "$inner")/a.txt" ] || fail "a part went of an item with a mount inside"
  sudo -n umount "$inner"
  c=$(code -d "$(empty_ask)" "http://127.0.0.1:$port/api/safebin/empty-shown")
  [ "$c" = 200 ] && [ -z "$(section)" ] || fail "empty after the unmount: $c $(cat "$dir/out")"
  # Read-only while a big delete runs: refused while it runs; nothing is lost.
  t0=$(date +%s%N)
  job=$(delete "$(on Cam/Many)" nowait)
  c=$(code -d "{\"part\":\"$key\"}" "http://127.0.0.1:$port/api/drives/read-only")
  s=$(wait_job "$job"); t1=$(date +%s%N)
  [ "$s" = done ] || fail "big delete: $s"
  if [ "$c" = 200 ]; then echo "$fs: read-only came after the delete ended"; else
    grep -q 'A delete on this drive is' "$dir/out" || fail "read-only said: $(cat "$dir/out")"; fi
  echo "$fs: delete of $many small files: $(( (t1 - t0) / 1000000 )) ms"
  inbin=$(find "$mnt/.tidydrive-safebin" -path '*/items/*' -type f -name 'f*.txt' | wc -l)
  left=$(find "$mnt/Cam/Many" -type f 2>/dev/null | wc -l)
  [ $((inbin + left)) = "$many" ] || fail "files lost: $inbin in the bin, $left left of $many"
  [ "$c" = 200 ] || { c=$(code -d "{\"part\":\"$key\"}" "http://127.0.0.1:$port/api/drives/read-only"); [ "$c" = 200 ] || fail "read-only: $(cat "$dir/out")"; }
  c=$(act "{\"action\":\"new_folder\",\"to\":$(on ""),\"name\":\"$(hex Late)\"}" || true)
  [ "$c" != 200 ] && [ ! -e "$mnt/Late" ] || fail "a change after Read-only"
  c=$(code -d "{\"part\":\"$key\"}" "http://127.0.0.1:$port/api/drives/allow-changes")
  [ "$c" = 200 ] || fail "allow changes again: $(cat "$dir/out")"
  # b: another stick with the same label in the same folder is never written to.
  ask -d "{\"action\":\"new_folder\",\"to\":$(on ""),\"name\":\"$(hex Other)\"}" "http://127.0.0.1:$port/api/files/plan" > "$dir/plan"
  sudo -n umount "$mnt"; mount_img "$lb" rw "$mnt"; set_state uuid "\"$uuidb\""; sleep 1.2
  before=$(seal "$mnt")
  c=$(code -d "$(jq -c '{id: .id, confirm: .button}' "$dir/plan")" "http://127.0.0.1:$port/api/files/run")
  [ "$c" != 200 ] || fail "a Plan ran on another stick with the same label"
  [ "$before" = "$(seal "$mnt")" ] && [ ! -e "$mnt/Other" ] || fail "the other stick changed"
  sudo -n umount "$mnt"; mount_img "$la" rw "$mnt"; set_state uuid "\"$uuid\""; sleep 1.2
  # BT.1 9: Empty cut off by a stop of the program is finished at the next mount.
  stop; start "TIDYDRIVE_FAILPOINT=purge_unlink:50"
  ask -d "$(empty_ask)" "http://127.0.0.1:$port/api/safebin/empty-shown" > "$dir/out" 2>&1 || true
  for i in $(seq 100); do kill -0 $pid 2>/dev/null || break; sleep 0.1; done
  kill -0 $pid 2>/dev/null && fail "the failpoint was not reached: $(cat "$dir/out")"
  pid=
  sudo -n umount "$mnt"; mount_img "$la" rw "$mnt"; start ""
  [ "$(act "{\"action\":\"new_folder\",\"to\":$(on ""),\"name\":\"$(hex After)\"}")" = 200 ] || fail "change after the cut: $(cat "$dir/out")"
  # Finished: the half-removed item is gone, and its batch with it once nothing is left in it.
  purging=$(cat "$mnt"/.tidydrive-safebin/*/manifest.jsonl 2>/dev/null | grep -c '"t":"purging"' || true)
  purged=$(cat "$mnt"/.tidydrive-safebin/*/manifest.jsonl 2>/dev/null | grep -c '"t":"purged"' || true)
  [ "$purging" = "$purged" ] || fail "a cut Empty was not finished: $purging begun, $purged done"
  [ -z "$(find "$mnt/.tidydrive-safebin" -name 'f*.txt' | head -1)" ] || fail "a cut Empty left files of its item"
  # What still waits goes with Empty. With nothing left the page has no list and no Empty button.
  if [ -n "$(section)" ]; then
    c=$(code -d "$(empty_ask)" "http://127.0.0.1:$port/api/safebin/empty-shown")
    [ "$c" = 200 ] || fail "empty: $(cat "$dir/out")"
  fi
  [ -z "$(section)" ] || fail "bin not empty after Empty"
  [ "$(ls -A "$mnt/.tidydrive-safebin")" = "READ ME.txt" ] || fail "Empty left: $(ls -A "$mnt/.tidydrive-safebin")"
  # i, BT.1 1: a copy from the Archive to the drive; the drive is pulled in the middle (the
  # helper no longer lists it, the mount is cut with a lazy unmount); the job waits as "The
  # drive is gone"; Eject asks; plugged in again (read-only, as the helper mounts it), Allow
  # changes is not refused, the job goes on and ends done, every file the Archive's own bytes.
  stop; start "TIDYDRIVE_SLOW=drive_locked:400"
  job=$(copy_job "$(arc Big)" "$(on "")")
  [ "$job" != none ] || fail "copy to the drive was not started"
  for i in $(seq 100); do [ "$(job_field "$job" doneFiles)" -ge 1 ] 2>/dev/null && break; sleep 0.1; done
  cp "$dir/state.json" "$dir/state.keep"
  jq '.drives = []' "$dir/state.keep" > "$dir/state.json"
  sudo -n umount -l "$mnt"
  wait_state "$job" waiting || fail "pulled mid-copy: $(ask "http://127.0.0.1:$port/api/files/jobs/$job")"
  job_field "$job" message | grep -q 'Waiting for CAM. Plug it in and allow changes, or press Stop.' || fail "waiting words: $(job_field "$job" message)"
  mount_img "$la" ro "$mnt"
  jq '.drives[0].parts[0].state = "mounted-ro" | .drives[0].parts[0].can_allow_changes = true' "$dir/state.keep" > "$dir/state.json"; sleep 1.2
  c=$(code -d "{\"disk\":\"usb-Test_$fs\"}" "http://127.0.0.1:$port/api/drives/eject")
  [ "$c" = 200 ] && jq -e '.ask | test("Eject anyway")' "$dir/out" > /dev/null || fail "eject with a job waiting: $(cat "$dir/out")"
  c=$(code -d "{\"part\":\"$key\"}" "http://127.0.0.1:$port/api/drives/allow-changes")
  [ "$c" = 200 ] || fail "allow changes with a job waiting: $(cat "$dir/out")"
  s=$(wait_job "$job"); [ "$s" = done ] || fail "the copy after the drive came back: $s $(job_field "$job" message)"
  [ "$(ls "$mnt/Big" | wc -l)" = 6 ] && same_big "$mnt/Big" || fail "copied files differ or are missing"
  no_parts || fail "part-files left: $(find "$mnt" -name '.tidydrive-part*')"
  # k: a drive that fills up stops the copy: the part-file taken away, what was copied kept and
  # listed. (The free space the program sees is made large, so the disk's own "full" is met.)
  stop; start "TIDYDRIVE_FAKE_FREE=900000000000"
  avail=$(df --output=avail -B1 "$mnt" | tail -1); fill=$((avail - 7340032))
  [ "$fill" -gt 0 ] && head -c "$fill" /dev/zero > "$mnt/filler.bin" 2>/dev/null || true
  job=$(copy_job "$(arc Big)" "$(on Cam)")
  s=$(wait_job "$job"); [ "$s" = stopped ] || fail "a full drive: $s $(job_field "$job" message)"
  job_field "$job" message | grep -q 'The drive filled up' || fail "full words: $(job_field "$job" message)"
  no_parts || fail "a part-file stayed on the full drive"
  n=$(ls "$mnt/Cam/Big" 2>/dev/null | wc -l); [ "$n" -ge 1 ] && [ "$n" -lt 6 ] || fail "a full drive kept $n files"
  same_big "$mnt/Cam/Big" || fail "a kept copy differs"
  ask "http://127.0.0.1:$port/api/history" | jq -e '.lines[] | select(.kind=="copied_to" and .detail.partly==true)' > /dev/null || fail "no History line for the copy cut by a full drive"
  rm -f "$mnt/filler.bin"
  echo "$fs: pulled mid-copy, went on after Allow changes; a full drive stopped the copy with $n of 6 kept"
  # o: Read-only switched under a running copy: refused in words naming the copy, the copy goes
  # on to its end, then Read-only works.
  stop; start "TIDYDRIVE_SLOW=drive_locked:300"
  job=$(copy_job "$(arc Big)" "$(on Cam)")
  for i in $(seq 100); do [ "$(job_field "$job" doneFiles)" -ge 1 ] 2>/dev/null && break; sleep 0.1; done
  c=$(code -d "{\"part\":\"$key\"}" "http://127.0.0.1:$port/api/drives/read-only")
  [ "$c" = 409 ] && grep -q 'A copy to this drive is running' "$dir/out" || fail "read-only under a copy: $c $(cat "$dir/out")"
  s=$(wait_job "$job"); [ "$s" = done ] || fail "the copy under read-only: $s $(job_field "$job" message)"
  same_big "$mnt/Cam/Big (2)" || same_big "$mnt/Cam/Big" || fail "copied files differ"
  c=$(code -d "{\"part\":\"$key\"}" "http://127.0.0.1:$port/api/drives/read-only")
  [ "$c" = 200 ] || fail "read-only after the copy: $(cat "$dir/out")"
  allow
  # i, j: a move from the drive into the Archive, pulled after the copy and before the
  # originals go to the drive's Safe Bin: it waits; plugged in and allowed, it goes on; the
  # Archive's copies are the drive's bytes, the originals are in the drive's bin, no part-file.
  stop; start "TIDYDRIVE_SLOW=across_bin:3000"
  cp -r "$mnt/Big" "$dir/drive-big"
  job=$(move_job "$(on Big)" "$(arc Photos)")
  [ "$job" != none ] || fail "move from the drive was not started"
  for i in $(seq 300); do [ "$(job_field "$job" step)" = bin ] && break; sleep 0.1; done
  [ "$(job_field "$job" step)" = bin ] || fail "the move did not reach its bin step: $(job_field "$job" state) $(job_field "$job" message)"
  pull
  wait_state "$job" waiting || fail "pulled mid-move: $(ask "http://127.0.0.1:$port/api/files/jobs/$job")"
  plug_in; [ -d "$mnt/Big" ] || fail "an original went before the drive came back"
  stop; start ""; allow
  s=$(wait_job "$job"); [ "$s" = done ] || fail "the move after the drive came back: $s $(job_field "$job" message)"
  [ ! -e "$mnt/Big" ] || fail "the moved folder is still on the drive"
  bad=$(same_tree "$dir/drive-big" "$dir/archive/Photos/Big") || fail "a moved file differs: $bad"
  [ "$(find "$mnt/.tidydrive-safebin" -path '*/items/*' -type f -name '*.bin' | wc -l)" = 6 ] || fail "the originals are not in the drive's bin"
  no_parts || fail "part-files left after the move"
  rm -rf "$dir/drive-big"
  # i: a delete on the drive, pulled in the middle: it waits; plugged in and allowed, it ends
  # done; every thing is in the bin, none lost.
  stop; start "TIDYDRIVE_SLOW=drive_bin_move:500"
  mkdir -p "$mnt/Del"; for i in 1 2 3 4 5 6; do head -c 1000 /dev/urandom > "$mnt/Del/$i.txt"; done
  job=$(delete "$(on Del/1.txt),$(on Del/2.txt),$(on Del/3.txt),$(on Del/4.txt),$(on Del/5.txt),$(on Del/6.txt)" nowait)
  [ "$job" != none ] || fail "the delete was not started"
  for i in $(seq 100); do [ "$(job_field "$job" doneFiles)" -ge 1 ] 2>/dev/null && break; sleep 0.1; done
  pull
  wait_state "$job" waiting || fail "pulled mid-delete: $(ask "http://127.0.0.1:$port/api/files/jobs/$job")"
  plug_in; stop; start ""; allow
  s=$(wait_job "$job"); [ "$s" = done ] || fail "the delete after the drive came back: $s $(job_field "$job" message)"
  inbin=$(find "$mnt/.tidydrive-safebin" -path '*/items/*' -type f -name '[0-9]*' -size -2k | wc -l)
  [ -z "$(ls -A "$mnt/Del")" ] && [ "$inbin" -ge 6 ] || fail "the pulled delete lost or left things: $(ls -A "$mnt/Del") / $inbin"
  # i, n; BT.1 5: an upload to the drive, pulled between two files: it ends stopped with "The
  # drive is gone"; the first file stays whole and in History; no part-file after the next mount.
  head -c 300000 /dev/urandom > "$dir/up1.bin"; head -c 300000 /dev/urandom > "$dir/up2.bin"
  up() { printf '{"name":"%s","size":300000}' "$(hex "$1")"; }
  ask -d "{\"action\":\"upload\",\"to\":$(on Cam),\"files\":[$(up up1.bin),$(up up2.bin)]}" "http://127.0.0.1:$port/api/files/plan" > "$dir/plan"
  jq -e '.id and .problem == ""' "$dir/plan" > /dev/null || fail "upload plan: $(cat "$dir/plan")"
  ask -d "$(jq -c '{id: .id, confirm: .button, shown: true}' "$dir/plan")" "http://127.0.0.1:$port/api/files/run" > /dev/null
  job=$(jq -r .id "$dir/plan")
  send() { curl -s -o "$dir/out" -w '%{http_code}' -b "$dir/jar" -H "Origin: http://127.0.0.1:$port" -H 'X-TidyDrive: 1' -H 'Content-Type: application/octet-stream' --data-binary "@$dir/$2" "http://127.0.0.1:$port/api/files/upload?job=$job&n=$1&size=300000&mtime=1700000000000"; }
  [ "$(send 0 up1.bin)" = 200 ] || fail "upload of the first file: $(cat "$dir/out")"
  pull; sleep 2.2
  [ "$(send 1 up2.bin)" != 200 ] || fail "a file was uploaded to a pulled drive"
  s=$(wait_job "$job"); [ "$s" = stopped ] || fail "the pulled upload: $s"
  job_field "$job" message | grep -q 'The drive is gone' || fail "upload words: $(job_field "$job" message)"
  plug_in; allow
  cmp -s "$mnt/Cam/up1.bin" "$dir/up1.bin" || fail "the uploaded file is not whole"
  [ ! -e "$mnt/Cam/up2.bin" ] || fail "the second file is there"
  no_parts || fail "a part-file of the upload stayed: $(find "$mnt" -name '.tidydrive-part*')"
  ask "http://127.0.0.1:$port/api/history" | jq -e ".lines[] | select(.kind==\"uploaded\" and .detail.job==$job and .detail.files==1)" > /dev/null || fail "no History line for the pulled upload"
  # n: a zip of a drive folder never steps onto another disk mounted inside it.
  mkdir -p "$mnt/Cam/Inner"; sudo -n mount -t tmpfs -o size=1m,mode=0777 tmpfs "$mnt/Cam/Inner"; echo "$mnt/Cam/Inner" >> "$dir/inner"
  head -c 2000 /dev/urandom > "$mnt/Cam/Inner/other-disk.bin"
  ask -d "{\"things\":[$(on Cam)]}" "http://127.0.0.1:$port/api/zip" > "$dir/token"
  token=$(jq -r .token "$dir/token"); [ "$token" != null ] || fail "no zip token: $(cat "$dir/token")"
  ask -o "$dir/cam.zip" "http://127.0.0.1:$port/api/zip/$token"
  python3 -I - "$dir/cam.zip" <<'P' || fail "the zip of a drive folder stepped onto another disk"
import sys, zipfile
names = zipfile.ZipFile(sys.argv[1]).namelist()
if any("other-disk" in n for n in names) or not any(n.endswith("up1.bin") for n in names):
    sys.exit(f"entries {names}")
P
  sudo -n umount "$mnt/Cam/Inner"; rmdir "$mnt/Cam/Inner"
  echo "$fs: read-only under a copy refused in words; pulled mid-move, mid-delete and mid-upload: nothing lost; a zip stays on the drive"
  stop; sudo -n umount "$mnt"
  echo "$fs: ok"
done
echo "drive changes on loop images: ok"
