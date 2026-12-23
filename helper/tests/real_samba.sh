#!/bin/bash
# Real-Samba test of the share helper against ONE throwaway Samba container.
#   bash helper/tests/real_samba.sh [-k <test name part> ...]   (as the build user; sudo -n, docker)
#   TD_SAMBA_FROZEN=skip|only   planning's ruling on the CIFS lockup (20 Dec): the cases with a
#       FROZEN server (docker pause: helper test_6, app real_5b and the stop test) run only in
#       the throwaway VM on the PVE host's kernel. "skip" runs every other case here and
#       says NOT RUN for those (exit 3 when all else passed); "only" runs just those.
#   TD_APP_TESTS=<the built tests/shares_real.rs program> bash helper/tests/real_samba.sh
#       also runs the app's real-Samba tests (5b, 7b, 8b, the stop test) against the same
#       server, through the share helper's own code run as root with temporary folders (only
#       its share side: the USB part is never started). TD_APP_FILTER narrows them.
#
# Needs: docker, sudo -n, mount.cifs (package cifs-utils), port 445 free on 127.0.0.1.
# It never installs a package. Every change it makes is printed with its undo, and all of
# them are undone at the end (also on failure):
#   * a temp folder for the server's made-up files, the config and the test mounts
#   * the image td-s6e-samba:test (built from debian:bookworm-slim + the samba package);
#     the base image too, if it was not there before. Docker keeps the build's cache layers;
#     the script does NOT prune the build cache (that would touch other users' cache).
#   * the container td-s6e-samba, published on 127.0.0.1:445 ONLY (never on the LAN)
#   * mounts made by the helper code under the temp folder (the test unmounts them)
#   * the cifs kernel module, if it was not loaded before
# The test mounts exactly the way the helper does: it calls the helper's own code.
#   * for the app tests: the share helper (as root) until the end of the run; its mounts are
#     under the temp folder and are closed by the clean-up
set -eu
NAME=td-s6e-samba
NAME2=td-s6e-samba2          # the second server, outside the allowed range (DFS test)
IMAGE=td-s6e-samba:test
BASE=debian:bookworm-slim
HERE=$(cd "$(dirname "$0")" && pwd)

# ---- server control, called by the test (as root): real_samba.sh ctl <mode>
if [ "${1:-}" = ctl ]; then
  D=${TD_SMB_DIR:?}
  case "$2" in
    smb3|nt1) echo "$2" > "$D/conf/mode"; docker restart -t 2 $NAME >/dev/null; sleep 3 ;;
    stop)     docker stop -t 1 $NAME >/dev/null ;;
    start)    docker unpause $NAME >/dev/null 2>&1 || true; docker start $NAME >/dev/null; sleep 3 ;;
    pause)    docker pause $NAME >/dev/null ;;
    unpause)  docker unpause $NAME >/dev/null 2>&1 || true ;;
    logs2)    docker logs $NAME2 2>&1 ;;
    *) echo "unknown ctl $2"; exit 2 ;;
  esac
  exit 0
fi

say(){ echo "-- $*"; }
undo(){ echo "   undo: $*"; }
stop(){ echo "NOT RUN: $*"; exit 1; }

command -v docker >/dev/null || stop "docker is not installed"
docker info >/dev/null 2>&1 || stop "docker is not usable by this user"
sudo -n true 2>/dev/null || stop "sudo -n is refused"
command -v mount.cifs >/dev/null || stop "mount.cifs missing (package cifs-utils); this script does not install packages"
modinfo nls_utf8 >/dev/null 2>&1 || [ -d /sys/module/nls_utf8 ] \
  || stop "this kernel has no nls_utf8 module; the helper mounts with iocharset=utf8 (on Ubuntu: package linux-modules-extra-$(uname -r)); this script does not install it"
ss -ltn 2>/dev/null | awk '{print $4}' | grep -qE '(^|:)445$' && stop "port 445 is already in use"
docker ps -a --format '{{.Names}}' | grep -qx $NAME && stop "a container named $NAME already exists"
docker ps -a --format '{{.Names}}' | grep -qx $NAME2 && stop "a container named $NAME2 already exists"

BASE_HAD=no; docker image inspect $BASE >/dev/null 2>&1 && BASE_HAD=yes
CIFS_HAD=no; grep -q '^cifs ' /proc/modules && CIFS_HAD=yes
NLS_HAD=no; grep -q '^nls_utf8 ' /proc/modules && NLS_HAD=yes
D=$(mktemp -d /tmp/td-s6e-samba.XXXXXX)
say "made temp folder $D"; undo "sudo rm -rf $D"

APP_HELPER=""
cleanup(){
  set +e
  echo "== cleanup"
  if [ -n "$APP_HELPER" ]; then
    exec 7>&-                      # the app tests' share helper reads its stdin: EOF ends it
    for _ in $(seq 50); do kill -0 "$APP_HELPER" 2>/dev/null || break; sleep 0.2; done
    say "stopped the share helper of the app tests"
  fi
  for m in $(awk -v d="$D" 'index($5, d) == 1 {print $5}' /proc/self/mountinfo); do
    sudo -n umount -l "$(printf '%b' "$m")" && say "unmounted $m"
  done
  docker rm -f $NAME >/dev/null 2>&1 && say "removed container $NAME"
  docker rm -f $NAME2 >/dev/null 2>&1 && say "removed container $NAME2"
  docker rmi -f $IMAGE >/dev/null 2>&1 && say "removed image $IMAGE"
  [ "$BASE_HAD" = no ] && docker rmi -f $BASE >/dev/null 2>&1 && say "removed base image $BASE"
  if [ "$CIFS_HAD" = no ] && grep -q '^cifs ' /proc/modules; then
    sudo -n modprobe -r cifs && say "unloaded the cifs kernel module" || say "cifs module still in use; left loaded (undo later: sudo modprobe -r cifs)"
  fi
  if [ "$NLS_HAD" = no ] && grep -q '^nls_utf8 ' /proc/modules; then
    sudo -n modprobe -r nls_utf8 && say "unloaded the nls_utf8 kernel module" || say "nls_utf8 still in use; left loaded (undo later: sudo modprobe -r nls_utf8)"
  fi
  sudo -n rm -rf "$D" && say "removed $D"
  echo "== left over (should be empty):"
  grep -F "$D" /proc/self/mountinfo || true
  docker ps -a --filter name=td-s6e-samba --format '{{.Names}}' || true
  docker images --format '{{.Repository}}:{{.Tag}}' | grep -x "$IMAGE" || true
}
trap cleanup EXIT

mkdir -p "$D/build" "$D/conf"
echo smb3 > "$D/conf/mode"
cat > "$D/build/Dockerfile" <<'EOF'
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends samba && rm -rf /var/lib/apt/lists/*
COPY start.sh /start.sh
CMD ["bash", "/start.sh"]
EOF
cat > "$D/build/start.sh" <<'EOF'
#!/bin/bash
# Made-up server: user sam, share "Backup 2019" with made-up files (handover file 13 names),
# plus symlinks, folder loops and a 150-level deep tree for the walk-rule tests.
set -e
MODE=$(cat /conf/mode)
ROLE=$(cat /conf/role 2>/dev/null || echo first)
if [ "$MODE" = nt1 ]; then MINP=NT1; MAXP=NT1; else MINP=SMB3; MAXP=SMB3_11; fi
id sam >/dev/null 2>&1 || useradd -M -s /usr/sbin/nologin sam
mkdir -p "/srv/share/Photos"
printf 'x%.0s' $(seq 1000) > /srv/share/a.jpg
echo "made-up notes" > /srv/share/notes.txt
printf 'y%.0s' $(seq 500) > /srv/share/Photos/0.jpg
ln -sfn a.jpg /srv/share/link-in
ln -sfn /etc/hostname /srv/share/link-out
# a folder symlink inside the share, and folder loops (symlinks to an ancestor / to itself),
# which smbd follows on the server and presents to the client as plain folders
ln -sfn Photos /srv/share/Photos-link
mkdir -p /srv/share/Keep /srv/share/Old
ln -sfn .. /srv/share/Keep/up
ln -sfn ../Old /srv/share/Old/again
# for the app tests (5b, 7b, 8b): one 100 MB file, 2,000 small files, names that differ only
# by capital letters. Their folders sort after "Keep", so a walk round the Keep/up loop meets
# the depth limit before it meets them.
mkdir -p /srv/share/Video /srv/share/Many /srv/share/Case
head -c 100000000 /dev/urandom > /srv/share/Video/big.bin
for i in $(seq 2000); do head -c 4096 /dev/urandom > "/srv/share/Many/$i.jpg"; done
printf 'made-up upper\n' > /srv/share/Case/Notes.txt
printf 'made-up lower\n' > /srv/share/Case/notes.txt
# a very deep tree: Spare/d/d/.../d (150 levels) with one file at the bottom
DEEP=/srv/share/Spare; for i in $(seq 150); do DEEP="$DEEP/d"; done
mkdir -p "$DEEP"; echo "bottom" > "$DEEP/notes.txt"
# non-ASCII names (UTF-8, NFC): a file and a folder
E=$(printf '\303\251')                                     # e-acute, UTF-8 bytes, NFC
mkdir -p "/srv/share/Trip 2019" "/srv/share/Photos $E"
echo "made-up plan" > "/srv/share/Trip 2019/Caf$E plan.pdf"
echo "made-up photo" > "/srv/share/Photos $E/a.jpg"
chown -R sam /srv/share
cat > /etc/samba/smb.conf <<CONF
[global]
  server role = standalone server
  server min protocol = $MINP
  server max protocol = $MAXP
  smb ports = 445
  disable netbios = yes
  load printers = no
  unix extensions = no
  wide links = no
  log level = 1
[Backup 2019]
  path = /srv/share
  read only = no
  valid users = sam
CONF
# DFS (security round 1, MUST 1): a DFS root with a link to the second server, outside the
# allowed range, and a share that is itself a referral there. With nodfs neither is followed.
mkdir -p /srv/dfs /srv/proxy
ln -sfn 'msdfs:127.0.1.1\Out' /srv/dfs/Far
cat >> /etc/samba/smb.conf <<CONF
[Dfs]
  path = /srv/dfs
  msdfs root = yes
  read only = yes
  valid users = sam
[Proxy]
  path = /srv/proxy
  msdfs root = yes
  msdfs proxy = \\127.0.1.1\\Out
  valid users = sam
CONF
sed -i 's/^\[global\]$/[global]\n  host msdfs = yes/' /etc/samba/smb.conf
if [ "$ROLE" = second ]; then
  # The second server: one share, and every login written to its log.
  mkdir -p /srv/out; echo "made-up outside" > /srv/out/out.txt; chown -R sam /srv/out
  cat > /etc/samba/smb.conf <<CONF
[global]
  server role = standalone server
  server min protocol = SMB3
  smb ports = 445
  disable netbios = yes
  load printers = no
  log level = 1 auth_audit:3
[Out]
  path = /srv/out
  valid users = sam
CONF
fi
printf 'Test,pw=only;1\nTest,pw=only;1\n' | smbpasswd -s -a sam >/dev/null
exec smbd --foreground --no-process-group --debug-stdout
EOF

say "building image $IMAGE from $BASE (pulls $BASE if missing)"
undo "docker rmi $IMAGE$( [ "$BASE_HAD" = no ] && echo "; docker rmi $BASE")"
docker build -q -t $IMAGE "$D/build" >/dev/null

say "starting container $NAME on 127.0.0.1:445 only"
undo "docker rm -f $NAME"
docker run -d --name $NAME -p 127.0.0.1:445:445 -v "$D/conf:/conf:ro" $IMAGE >/dev/null
mkdir -p "$D/conf2"; echo smb3 > "$D/conf2/mode"; echo second > "$D/conf2/role"
say "starting the second container $NAME2 on 127.0.1.1:445 only (outside the allowed range)"
undo "docker rm -f $NAME2"
docker run -d --name $NAME2 -p 127.0.1.1:445:445 -v "$D/conf2:/conf:ro" $IMAGE >/dev/null
for _ in $(seq 60); do (exec 3<>/dev/tcp/127.0.0.1/445) 2>/dev/null && break; sleep 1; done
sleep 4
docker port $NAME | grep -v '^445/tcp -> 127.0.0.1:445$' | grep . && stop "the container is published on more than 127.0.0.1:445"
docker port $NAME2 | grep -v '^445/tcp -> 127.0.1.1:445$' | grep . && stop "the second container is published on more than 127.0.1.1:445"

say "running the real-Samba tests as root (mounts under $D)"
undo "sudo umount -l <each mount under $D>$( [ "$CIFS_HAD" = no ] && echo "; sudo modprobe -r cifs")$( [ "$NLS_HAD" = no ] && echo "; sudo modprobe -r nls_utf8")"
cd "$HERE/.."
set +e
# The frozen-server cases (planning's ruling on the CIFS lockup, 20 Dec).
FROZEN_HELPER="test_6_server_frozen_during_mount"
FROZEN_APP="real_5b_a_stopped_server_holds_nothing real_stop_tidydrive_while_a_share_copy_waits_on_a_stopped_server"
case "${TD_SAMBA_FROZEN:-}" in
  # Every real test but the frozen ones, by name (planning CD.2): a new one always runs here.
  skip) SEL=$(bash "$HERE/real_select.sh" helper "$HERE/test_real_samba.py" $FROZEN_HELPER) \
          || { echo "NOT RUN: the helper's real tests could not be chosen"; exit 1; }
        for t in $SEL; do set -- "$@" -k "$t"; done
        SEL=$(bash "$HERE/real_select.sh" app "$HERE/../../tests/shares_real.rs" $FROZEN_APP) \
          || { echo "NOT RUN: the app's real tests could not be chosen"; exit 1; }
        TD_APP_FILTER=${TD_APP_FILTER:-$(echo $SEL)} ;;
  only) set -- "$@" -k "$FROZEN_HELPER"
        TD_APP_FILTER=${TD_APP_FILTER:-"$FROZEN_APP"} ;;
  "") ;;
  *) echo "NOT RUN: TD_SAMBA_FROZEN must be skip or only"; exit 1 ;;
esac
sudo -n env TD_REAL_SMB=1 TD_SMB_DIR="$D" TD_SMB_CTL="$HERE/real_samba.sh" TMPDIR="$D" \
  PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin \
  python3 -I -W ignore::ResourceWarning -m unittest discover -s tests -p test_real_samba.py -v "$@"
RC=$?
if [ -n "${TD_APP_TESTS:-}" ]; then
  echo "== the app against the same server (tests/shares_real.rs)"
  [ -x "$TD_APP_TESTS" ] || { echo "NOT RUN: $TD_APP_TESTS is not a program"; exit 1; }
  A="$D/app"
  mkdir -p "$A"
  say "starting the share helper for the app tests (root; temp folders under $A; share side only)"
  undo "it ends when this script ends (its stdin closes); its mounts are closed by the clean-up"
  exec 7> >(sudo -n env PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin \
    python3 -I "$HERE/samba_app_helper.py" "$A" "$(id -u)" "$(id -g)" > "$D/app-helper.out" 2>&1)
  APP_HELPER=$!
  for _ in $(seq 100); do [ -S "$A/ctl/drives.sock" ] && break; sleep 0.2; done
  [ -S "$A/ctl/drives.sock" ] || { cat "$D/app-helper.out"; echo "NOT RUN: the share helper did not start"; exit 1; }
  TD_SMB_SOCKET="$A/ctl/drives.sock" TD_SMB_SHARES="$A/shares" TD_SMB_CTL="$HERE/real_samba.sh" TD_SMB_DIR="$D" \
    "$TD_APP_TESTS" --ignored --test-threads=1 --nocapture ${TD_APP_FILTER:-}
  RC2=$?
  echo "== share helper log of the app tests"
  sudo -n cat "$A/helper.log" 2>/dev/null | sed -n '1,200p'
  [ $RC2 = 0 ] || RC=$RC2
fi
set -e
if [ "${TD_SAMBA_FROZEN:-}" = skip ]; then
  echo "NOT RUN here (frozen server; planning: only in the throwaway VM on the PVE host's kernel): $FROZEN_HELPER $FROZEN_APP"
  [ $RC = 0 ] && RC=3
fi
exit $RC
