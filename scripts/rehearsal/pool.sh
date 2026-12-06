#!/bin/sh
# A throwaway mirrored ZFS pool from two sparse files, for the rehearsal only. Run as root.
#   pool.sh create | destroy
# It never touches any other pool: the name and the files are fixed here.
set -eu
pool=tdrehearse
dir=/var/tmp/tdrehearse
case "${1:-}" in
  create)
    if zpool list -H -o name "$pool" >/dev/null 2>&1; then echo "pool $pool exists already" >&2; exit 1; fi
    mkdir -p "$dir"
    truncate -s 20G "$dir/a.img" "$dir/b.img"
    zpool create -o ashift=12 -O xattr=sa -O atime=off -O compression=off -m none "$pool" mirror "$dir/a.img" "$dir/b.img"
    zfs create -o mountpoint="$dir/mnt" "$pool/archive"
    zpool list -H -o name,size,health "$pool" ;;
  destroy)
    if zpool list -H -o name "$pool" >/dev/null 2>&1; then zpool destroy "$pool"; fi
    rm -f "$dir/a.img" "$dir/b.img"
    rmdir "$dir/mnt" 2>/dev/null || true
    echo "pool $pool gone" ;;
  *) echo "usage: pool.sh create|destroy" >&2; exit 2 ;;
esac
