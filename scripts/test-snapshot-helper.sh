#!/bin/sh
# Test for the host snapshot helper against a FAKE zfs that only records calls; needs no pool, no root.
# The helper reads its dataset from TIDYDRIVE_SNAP_CONF (test override) and finds zfs on PATH.
set -eu
helper=$(realpath "$1")
dir=$(mktemp -d); trap 'rm -rf "$dir"' EXIT
mkdir "$dir/bin"
log="$dir/zfs.log"; state="$dir/snaps"; : > "$state"; : > "$log"
cat > "$dir/bin/zfs" <<'Z'
#!/bin/sh
printf '%s\n' "$*" >> "$ZLOG"
case "$1" in
  snapshot) echo "$2 $(date +%s) no" >> "$ZSTATE" ;;
  list)     awk '{print $1"\t"$2}' "$ZSTATE" ;;
  destroy)  grep -q "^$2 .* yes$" "$ZSTATE" && { echo "held" >&2; exit 1; }
            grep -v "^$2 " "$ZSTATE" > "$ZSTATE.n" || true; mv "$ZSTATE.n" "$ZSTATE" ;;
  hold)     sed -i "s|^$3 \(.*\) no$|$3 \1 yes|" "$ZSTATE" ;;
  release)  sed -i "s|^$3 \(.*\) yes$|$3 \1 no|" "$ZSTATE" ;;
  *) exit 2 ;;
esac
Z
chmod +x "$dir/bin/zfs"
echo "dataset=testpool/archive" > "$dir/conf"
export PATH="$dir/bin:$PATH" ZLOG="$log" ZSTATE="$state" TIDYDRIVE_SNAP_CONF="$dir/conf"
pass=0; fail=0
ok()   { pass=$((pass+1)); }
bad()  { fail=$((fail+1)); echo "FAIL: $1"; }
refused() {
  n0=$(wc -l < "$log"); if "$helper" "$@" >/dev/null 2>&1; then bad "accepted: $*"; return; fi
  [ "$(wc -l < "$log")" = "$n0" ] && ok || bad "called zfs for: $*"; }
refused destroy testpool/archive@x
refused take testpool/other
refused list --all
for n in 'x' 'tidydrive-2026' 'tidydrive-20261206-101010;rm -rf /' 'tidydrive-20261206-101010 x' \
         '../tidydrive-20261206-101010' 'pbs-20261206-101010' 'testpool/archive@tidydrive-20261206-101010'; do
  refused remove "$n"; refused keep "$n"
done
a=$("$helper" take); b=$("$helper" take)
[ "$a" = "$b" ] && [ "$(grep -c '^snapshot' "$log")" = 1 ] && ok || bad "take twice made two"
echo "$a" | grep -Eq '^tidydrive-[0-9]{8}-[0-9]{6}$' && ok || bad "bad name $a"
echo "testpool/archive@autosnap_2026-01-01 1000 no" >> "$state"
echo "testpool/archive@tidydrive-20260101-000000 1000 no" >> "$state"
"$helper" expire
grep -q autosnap "$state" && ok || bad "expire removed a foreign snapshot"
grep -q 'tidydrive-20260101' "$state" && bad "old one kept" || ok
grep -q "$a" "$state" && ok || bad "today's removed"
echo "testpool/archive@tidydrive-20260102-000000 1000 no" >> "$state"
"$helper" keep tidydrive-20260102-000000
"$helper" expire; "$helper" remove tidydrive-20260102-000000 2>/dev/null || true
grep -q 'tidydrive-20260102' "$state" && ok || bad "kept snapshot removed"
printf '#!/bin/sh\nexit 1\n' > "$dir/bin/zfs"
: > "$state"
"$helper" take >/dev/null 2>&1 && bad "take succeeded with failing zfs" || ok
echo "snapshot helper: $pass passed, $fail failed"; [ "$fail" = 0 ]
