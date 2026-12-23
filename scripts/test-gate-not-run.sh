#!/bin/sh
# T8 round 2 (planning rule BE): the gate's end, run on its own with cargo-audit hidden.
# A step that says NOT RUN must make the gate end non-zero and never say "ALL CHECKS PASSED",
# unless the step is named with --allow-not-run on the command line, which the gate then says.
# The gate's own lines are used: its head (up to its first step) and its last step ("known
# holes in libraries") to its end, so this tests test.sh as it is.
# usage: test-gate-not-run.sh path/to/test.sh
set -e
gate=$(realpath "$1")
repo=$(dirname "$gate")
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
first=$(grep -n '^say "' "$gate" | head -1 | cut -d: -f1)
last=$(grep -n '^say "known holes in libraries"' "$gate" | cut -d: -f1)
[ -n "$first" ] && [ -n "$last" ] || { echo "gate not-run test: cannot find the gate's steps in $gate"; exit 1; }
{ head -n $((first - 1)) "$gate" | sed "s#^cd \"\$(dirname \"\$0\")\"#cd \"$repo\"#"; tail -n +"$last" "$gate"; } > "$dir/end.sh"
# cargo-audit hidden: a HOME of its own (no ~/.cargo/bin there), no CARGO_HOME, and every PATH
# folder that holds cargo-audit left out.
mkdir "$dir/home"
hidden=""
old_ifs=$IFS; IFS=:
for d in $PATH; do [ -x "$d/cargo-audit" ] || hidden="$hidden${hidden:+:}$d"; done
IFS=$old_ifs
fails=0
check() { # name, then the words that must hold
  echo "$1: $2"
  [ "$3" = ok ] || { echo "FAILED: $1"; fails=$((fails + 1)); }
}
run_hidden() { env -u CARGO_HOME HOME="$dir/home" PATH="$hidden" sh "$dir/end.sh" "$@" > "$dir/out" 2>&1; }
# 1. Hidden, nothing allowed: NOT RUN said, the gate fails, never "ALL CHECKS PASSED".
set +e; run_hidden; rc=$?; set -e
r=ok; grep -q "cargo audit: NOT RUN" "$dir/out" || r=no; [ $rc != 0 ] || r=no; grep -q "ALL CHECKS PASSED" "$dir/out" && r=no
check "cargo-audit hidden, nothing allowed" "exit $rc; $(grep -E 'NOT RUN|ALL CHECKS|NOT ALL|not run:' "$dir/out" | tr '\n' ' ')" $r
# 2. Hidden, the step allowed on the command line: it passes and says which step was allowed.
set +e; run_hidden --allow-not-run "cargo audit"; rc=$?; set -e
r=ok; [ $rc = 0 ] || r=no; grep -q "ALL CHECKS PASSED" "$dir/out" || r=no; grep -q "allowed to be NOT RUN by the command line: cargo audit" "$dir/out" || r=no
check "cargo-audit hidden, --allow-not-run \"cargo audit\"" "exit $rc; $(grep -E 'NOT RUN|ALL CHECKS|allowed' "$dir/out" | tr '\n' ' ')" $r
# 3. As the gate runs (cargo-audit found where the shell finds it): it runs, nothing NOT RUN.
set +e; sh "$dir/end.sh" > "$dir/out" 2>&1; rc=$?; set -e
r=ok; [ $rc = 0 ] || r=no; grep -q "NOT RUN" "$dir/out" && r=no; grep -q "Scanning Cargo.lock" "$dir/out" || r=no
check "cargo-audit where the shell finds it" "exit $rc; $(grep -E 'Scanning|NOT RUN|ALL CHECKS' "$dir/out" | tr '\n' ' ')" $r
# 4. Every NOT RUN branch of the gate goes through not_run (rmlint's too): no step prints its
# own NOT RUN and goes on.
own=$(grep -n 'NOT RUN' "$gate" | grep -v '^[0-9]*: *#' | grep -v 'echo "\$1: NOT RUN' | grep -v 'allowed to be NOT RUN' | grep -vE 'NOT RUN.*(exit|fails)' || true)
r=ok; [ -z "$own" ] || r=no
check "every NOT RUN branch goes through not_run" "${own:-none of its own}" $r
[ $fails = 0 ] || { echo "gate not-run test: $fails FAILED"; exit 1; }
echo "gate not-run test: ok"
