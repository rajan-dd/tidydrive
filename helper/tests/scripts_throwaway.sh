#!/bin/bash
# install.sh and uninstall.sh run for real on a throwaway machine: ONE docker container made
# from debian:bookworm-slim, with python3 and made-up stand-ins for what only a PVE host has
# (pct, the CT config, systemctl, apt-get and dpkg for cifs-utils, findmnt, fuser, modinfo,
# mountpoint, lsblk). Brief 18 section 3 o: the uninstall script with its backup, tested on a
# throwaway machine. Nothing here touches this machine's own system, a drive or the host.
#   bash helper/tests/scripts_throwaway.sh      (as the build user; docker)
# Every change is printed with its undo and undone at the end (the container and its image;
# the base image too if it was not there before).
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
HELPER=$(cd "$HERE/.." && pwd)
NAME=td-s6e-host
IMAGE=td-s6e-host:test
BASE=debian:bookworm-slim
say(){ echo "-- $*"; }
undo(){ echo "   undo: $*"; }
stop(){ echo "NOT RUN: $*"; exit 1; }
command -v docker >/dev/null || stop "docker is not installed"
docker info >/dev/null 2>&1 || stop "docker is not usable by this user"
docker ps -a --format '{{.Names}}' | grep -qx $NAME && stop "a container named $NAME already exists"
BASE_HAD=no; docker image inspect $BASE >/dev/null 2>&1 && BASE_HAD=yes
D=$(mktemp -d)
cleanup(){
  set +e
  echo "== cleanup"
  docker rm -f $NAME >/dev/null 2>&1 && say "removed container $NAME"
  docker rmi -f $IMAGE >/dev/null 2>&1 && say "removed image $IMAGE"
  [ "$BASE_HAD" = no ] && docker rmi -f $BASE >/dev/null 2>&1 && say "removed base image $BASE"
  rm -rf "$D"
  echo "== left over (should be empty):"
  docker ps -a --filter name=$NAME --format '{{.Names}}'
  docker images --format '{{.Repository}}:{{.Tag}}' | grep -x "$IMAGE" || true
}
trap cleanup EXIT

mkdir -p "$D/build/fake" "$D/build/new"
cp "$HELPER"/install.sh "$HELPER"/uninstall.sh "$HELPER"/conf-edit.sh "$HELPER"/ranges-check.py \
   "$HELPER"/tidydrive-drives.py "$HELPER"/tidydrive-drives.service "$HELPER"/12-tidydrive.rules "$D/build/new/"
# The stand-ins. Their state is in /fake/state; every call is written to /fake/calls.
cat > "$D/build/fake/common.sh" <<'EOF'
S=/fake/state; mkdir -p $S; echo "$(basename "$0") $*" >> /fake/calls
EOF
mk(){ printf '#!/bin/bash\n. /fake/bin/common.sh\n%s\n' "$2" > "$D/build/fake/$1"; chmod +x "$D/build/fake/$1"; }
mk pct 'case "$1" in
  config) echo "arch: amd64"; echo "net0: name=eth0,bridge=vmbr0,ip=192.0.2.5/24,gw=192.0.2.1,type=veth";;
  status) echo "status: $(cat $S/ct 2>/dev/null || echo running)";;
  shutdown|stop) echo stopped > $S/ct;;
  start) echo running > $S/ct;;
  exec) exit 0;;
esac'
mk systemctl 'case "$1 $2" in
  "is-active -q") [ "$3" = tidydrive-drives ] && exit 0; exit 1;;
  *) exit 0;;
esac'
mk dpkg '[ "$1 $2" = "-s cifs-utils" ] && [ -f $S/cifs-utils ] && exit 0; exit 1'
mk apt-get 'case "$1" in
  install) touch $S/cifs-utils; printf "#!/bin/sh\nexit 0\n" > /usr/sbin/mount.cifs; chmod +x /usr/sbin/mount.cifs;;
  remove) rm -f $S/cifs-utils /usr/sbin/mount.cifs;;
esac'
mk findmnt 'exit 1'
mk fuser 'exit 1'
mk modinfo 'echo /lib/modules/fake/$2.ko'
mk mountpoint 'exit 0'
mk journalctl 'exit 0'
mk umount 'exit 0'
mk lsblk 'echo "{\"blockdevices\": []}"'
cat > "$D/build/Dockerfile" <<'EOF'
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends python3 && rm -rf /var/lib/apt/lists/*
COPY fake /fake/bin
COPY new /root/new
RUN mkdir -p /etc/pve/lxc /usr/local/sbin /etc/systemd/system \
 && printf 'arch: amd64\nhostname: test-ct\nlxc.mount.entry: /mnt/tidydrive-drives srv/drives none rbind,create=dir,rslave 0 0\n\n[snap1]\narch: amd64\n' > /etc/pve/lxc/100.conf \
 && printf '#!/usr/bin/python3\nimport sys\nprint("made-up installed drive helper")\n' > /usr/local/sbin/tidydrive-drives \
 && chmod 0755 /usr/local/sbin/tidydrive-drives \
 && printf '[Unit]\nDescription=made-up drive helper\n' > /etc/systemd/system/tidydrive-drives.service
ENV PATH=/fake/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
CMD ["sleep", "infinity"]
EOF
say "building image $IMAGE from $BASE (python3 inside the image only)"
undo "docker rmi $IMAGE$( [ "$BASE_HAD" = no ] && echo "; docker rmi $BASE")"
docker build -q -t $IMAGE "$D/build" >/dev/null
say "starting container $NAME (no network ports, no folders of this machine)"
undo "docker rm -f $NAME"
docker run -d --name $NAME --network none $IMAGE >/dev/null
x(){ docker exec $NAME bash -c "$1"; }
fails=0
check(){ if x "$2" >/dev/null 2>&1; then echo "ok   $1"; else echo "FAIL $1"; fails=$((fails+1)); fi; }

echo "== a helper that is not the reviewed one is refused, nothing changed"
x 'cp -a /root/new /root/bad && echo "# one more line" >> /root/bad/tidydrive-drives.py; sha256sum /etc/pve/lxc/100.conf /usr/local/sbin/tidydrive-drives > /root/before'
check "refused" '! TD_ACCEPT_HELPER_DIFF=1 bash /root/bad/install.sh > /root/bad.out 2>&1 && grep -q "not the reviewed one" /root/bad.out'
check "nothing changed" 'sha256sum -c /root/before && [ ! -e /etc/tidydrive-shares ] && [ ! -e /root/td-shares-backup ]'

echo "== a changed conf-edit.sh or unit is refused before anything is sourced or installed"
x 'cp -a /root/new /root/badc && echo "touch /root/SOURCED" >> /root/badc/conf-edit.sh'
check "conf-edit.sh refused" '! TD_ACCEPT_HELPER_DIFF=1 bash /root/badc/install.sh > /root/badc.out 2>&1 && grep -q "not the reviewed one" /root/badc.out && [ ! -e /root/SOURCED ]'
x 'cp -a /root/new /root/badu && echo "ExecStartPost=/bin/true" >> /root/badu/tidydrive-drives.service'
check "unit refused" '! TD_ACCEPT_HELPER_DIFF=1 bash /root/badu/install.sh > /root/badu.out 2>&1 && grep -q "not the reviewed one" /root/badu.out'
check "nothing changed" 'sha256sum -c /root/before && [ ! -e /etc/tidydrive-shares ]'

echo "== a ranges.json already there that allows more than the CT's /24 is refused, nothing changed"
x 'mkdir -m 700 /etc/tidydrive-shares && echo "{\"allowed\": [\"198.51.100.0/24\"]}" > /etc/tidydrive-shares/ranges.json'
check "refused" '! TD_ACCEPT_HELPER_DIFF=1 bash /root/new/install.sh > /root/old.out 2>&1 && grep -q "allows more than the /24" /root/old.out'
check "nothing changed" 'sha256sum -c /root/before && grep -q 198.51.100.0 /etc/tidydrive-shares/ranges.json && [ ! -e /usr/sbin/mount.cifs ]'
x 'rm -rf /etc/tidydrive-shares'

echo "== a range wider than the CT's /24 is refused, nothing changed"
check "refused" '! TD_ACCEPT_HELPER_DIFF=1 TD_SHARE_RANGES=192.0.0.0/16 bash /root/new/install.sh > /root/wide.out 2>&1 && grep -q "TD_SHARE_RANGES is not usable" /root/wide.out'
check "nothing changed" 'sha256sum -c /root/before && [ ! -e /etc/tidydrive-shares ] && [ ! -e /usr/sbin/mount.cifs ]'

echo "== install"
x 'TD_ACCEPT_HELPER_DIFF=1 bash /root/new/install.sh > /root/install.out 2>&1; echo "exit $?" >> /root/install.out'
x 'tail -5 /root/install.out'
check "installed" 'grep -q "^== 7/7 INSTALLED" /root/install.out && grep -q "^exit 0" /root/install.out'
check "the reviewed helper is the one installed" 'cmp /root/new/tidydrive-drives.py /usr/local/sbin/tidydrive-drives'
check "the rule for our own maps" 'cmp /root/new/12-tidydrive.rules /etc/udev/rules.d/12-tidydrive.rules'
check "the second bind into CT 100" 'grep -qxF "lxc.mount.entry: /mnt/tidydrive-shares srv/shares none rbind,create=dir,rslave 0 0" /etc/pve/lxc/100.conf'
check "the snapshot section left alone" '[ "$(grep -c tidydrive-shares /etc/pve/lxc/100.conf)" = 1 ]'
check "cifs-utils installed by name" 'grep -q "apt-get install -y cifs-utils" /fake/calls'
check "the CT restart announced and done" 'grep -q "CT 100 stop, switch over, start" /root/install.out && grep -q "pct shutdown 100" /fake/calls && grep -q "pct start 100" /fake/calls'
check "the range is the CT's /24 only" 'python3 -c "import json; assert json.load(open(\"/etc/tidydrive-shares/ranges.json\")) == {\"allowed\": [\"192.0.2.0/24\"]}"'
check "settings root-only" '[ "$(stat -c %a /etc/tidydrive-shares)" = 700 ] && [ "$(stat -c %a /etc/tidydrive-shares/creds)" = 700 ] && [ "$(stat -c %U%a /etc/tidydrive-shares/ranges.json)" = root644 ]'
BK=$(x 'ls -td /root/td-shares-backup/* | head -1')
check "a backup with the old helper, unit and CT config" "[ -f $BK/100.conf ] && [ -f $BK/tidydrive-drives ] && [ -f $BK/tidydrive-drives.service ] && grep -q made-up $BK/tidydrive-drives && [ \$(cat $BK/cifs-utils-was-installed) = no ]"
check "no password in the backup" "! ls $BK | grep -q creds"

echo "== uninstall from the backup"
x "touch /etc/tidydrive-shares/creds/x.cred; bash /root/new/uninstall.sh $BK > /root/uninstall.out 2>&1; echo \"exit \$?\" >> /root/uninstall.out"
x 'tail -4 /root/uninstall.out'
check "undone" 'grep -q "^Undone" /root/uninstall.out && grep -q "^exit 0" /root/uninstall.out'
check "the old helper back" 'grep -q "made-up installed drive helper" /usr/local/sbin/tidydrive-drives'
check "the rule for our own maps gone" '[ ! -e /etc/udev/rules.d/12-tidydrive.rules ]'
check "the CT config as before" 'sha256sum -c /root/before 2>/dev/null | grep -q "100.conf: OK"'
check "share settings and passwords gone" '[ ! -e /etc/tidydrive-shares ]'
check "cifs-utils removed again (it was not there before)" 'grep -q "apt-get remove -y cifs-utils" /fake/calls && [ ! -e /usr/sbin/mount.cifs ]'

if [ $fails = 0 ]; then echo "THROWAWAY INSTALL TEST: OK"; else echo "THROWAWAY INSTALL TEST: $fails FAILED"; exit 1; fi
