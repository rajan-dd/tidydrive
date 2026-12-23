#!/bin/bash
# The real-Samba tests to run when TD_SAMBA_FROZEN=skip: every real test in the file, less the
# frozen-server cases BY NAME (planning CD.2; code review round 3, R3-N4), so a new real test is
# never left out in silence while the gate names only the frozen ones as NOT RUN.
#   bash helper/tests/real_select.sh helper|app <test file> <frozen test name>...
# Prints one name per line. Fails when a frozen name is not in the file (a renamed frozen
# test would otherwise run here, or vanish), or when a printed name, which the runners match
# by part, would also pick a frozen case.
set -euo pipefail
kind=$1 file=$2
shift 2
case $kind in
  helper) names=$(sed -nE 's/^    def (test_[A-Za-z0-9_]+)\(.*/\1/p' "$file") ;;
  app) names=$(grep -A1 -E '^#\[ignore' "$file" | sed -nE 's/^fn ([A-Za-z0-9_]+)\(.*/\1/p') ;;
  *) echo "real_select.sh: helper or app, not $kind" >&2; exit 1 ;;
esac
[ -n "$names" ] || { echo "real_select.sh: no real tests in $file" >&2; exit 1; }
for f in "$@"; do
  grep -qxF "$f" <<< "$names" || { echo "real_select.sh: the frozen case $f is not in $file" >&2; exit 1; }
done
for n in $names; do
  keep=1
  for f in "$@"; do
    [ "$n" = "$f" ] && keep=0
  done
  [ $keep = 1 ] || continue
  for f in "$@"; do
    case $f in *"$n"*) echo "real_select.sh: $n would also pick $f" >&2; exit 1 ;; esac
  done
  echo "$n"
done
