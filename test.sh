#!/bin/sh
# Every check, in one command. rmlint is used when it is installed (or named in RMLINT).
# A step that cannot run says NOT RUN, and the gate then FAILS at its end and never says
# "ALL CHECKS PASSED" (planning rule BE), unless the step is named on the command line:
#   sh test.sh --allow-not-run "cargo audit" [--allow-not-run rmlint]
# An allowed step is said by name at the end. (As T9's gate does with its frozen-server cases.)
set -e
ALLOW_NOT_RUN=""
while [ $# -gt 0 ]; do
  case $1 in
    --allow-not-run) [ $# -ge 2 ] || { echo "--allow-not-run needs a step name"; exit 2; }; ALLOW_NOT_RUN="$ALLOW_NOT_RUN|$2|"; shift 2;;
    *) echo "test.sh: unknown argument: $1 (usage: test.sh [--allow-not-run STEP]...)"; exit 2;;
  esac
done
cd "$(dirname "$0")"
[ -f "$HOME/.local/opt/rust-1.91/env.sh" ] && . "$HOME/.local/opt/rust-1.91/env.sh"
# Cargo's own tools (cargo-audit) live where the login shell finds them: $CARGO_HOME/bin, else
# ~/.cargo/bin.
CARGO_BIN="${CARGO_HOME:-$HOME/.cargo}/bin"
[ -d "$CARGO_BIN" ] && PATH="$CARGO_BIN:$PATH" && export PATH
say() { printf '\n== %s\n' "$1"; }
NOT_RAN=""
ALLOWED=""
# not_run STEP WHY: the step could not run; it fails the gate at its end unless allowed.
not_run() {
  echo "$1: NOT RUN ($2)"
  case $ALLOW_NOT_RUN in
    *"|$1|"*) ALLOWED="$ALLOWED${ALLOWED:+; }$1 ($2)";;
    *) NOT_RAN="$NOT_RAN${NOT_RAN:+; }$1 ($2)";;
  esac
}
say "pages: install, types, build"
(cd web && npm ci --ignore-scripts --no-audit --no-fund && npm run -s check && npm run -s test && npm run -s build)
say "no writing calls where the tree is read"; scripts/check-readonly.sh
say "the gate fails on a step that did not run"; sh scripts/test-gate-not-run.sh test.sh
# One command per line: under set -e a failure in the middle of an && chain does not stop the script.
say "layout and lint"
cargo fmt --check
cargo clippy --locked --all-targets --features testing -- -D warnings
cargo clippy --locked --bins -- -D warnings
say "release build"; cargo build --release --locked --examples --bins
say "tests"; cargo test --locked --features testing
# T8 (safety review round 1 MUST 2): the drive tests again as on a kernel without a unique mount
# id (the "each hold" path), but the one test that picks the path itself. (Round 2: the failed
# re-probe test runs in both passes; its hook fails only the probe made again after an error.)
say "drive tests without a unique mount id"; TIDYDRIVE_NO_MOUNT_ID=1 cargo test --locked --features testing --test drive_jobs --test drive_bin --test drive_change -- --skip the_mount_check_is_picked_at_run_time_and_shown
say "a release build has no test clock and no failpoints"
if grep -qa 'TIDYDRIVE_FAILPOINT\|TIDYDRIVE_FAKE_NOW_FILE\|TIDYDRIVE_FAKE_FREE\|TIDYDRIVE_FAKE_MOUNT\|TIDYDRIVE_TEST_ABORT\|TIDYDRIVE_NO_CLONE\|TIDYDRIVE_FAILSTEP\|TIDYDRIVE_BLOCK\|TIDYDRIVE_POWER_COPY\|TIDYDRIVE_SLOW\|TIDYDRIVE_UPLOAD_STALL_MS\|TIDYDRIVE_ZIP_MOST\|TIDYDRIVE_NO_MOUNT_ID\|TIDYDRIVE_FAKE_SIZE\|TIDYDRIVE_SHARE\|tidydrive_test_ntfs\|failpoint ' target/release/tidydrive; then echo "PROBLEM: test hooks in the release build"; exit 1; fi
echo "release build: ok"
say "snapshot helper"; sh scripts/test-snapshot-helper.sh deploy/tidydrive-snap
say "read-only mount"; scripts/test-ro-mount.sh target/release/examples/plant target/release/tidydrive
say "Safe Bin on real mounts"; scripts/test-safebin-mounts.sh target/release/tidydrive
say "Safe Bin: what cannot be removed"
STUCK_RC=0; scripts/test-bin-stuck.sh target/debug/tidydrive || STUCK_RC=$?
case $STUCK_RC in 0) ;; 3) not_run "Safe Bin stuck test" "no sudo";; *) exit 1;; esac
say "Download zip on real mounts"; scripts/test-zip-mounts.sh target/release/tidydrive
# The rehearsal runs as root, which may do what the service user may not (the read lease before
# each move is for the file's owner only). Exit 3 is the drill's own "could not run".
say "service user drill (an ordinary user; wrong owners must be refused)"
set +e; DRILL=$(scripts/test-service-user.sh target/release/tidydrive); DRILL_RC=$?; set -e
if [ $DRILL_RC = 3 ]; then not_run "service user drill" "$(echo "$DRILL" | tail -1 | sed 's/^[^(]*(\(.*\))$/\1/')"
else echo "$DRILL"; [ $DRILL_RC = 0 ] || exit 1; fi
# T8: changes on drives, on loop images of every format, with the test build (its failpoints).
say "drive changes on loop images"; scripts/test-drive-changes.sh target/debug/tidydrive
say "drive errors on loop images (device-mapper error target)"; scripts/test-drive-errors.sh target/debug/tidydrive
say "share helper (fake mount commands, an ordinary user)"
sh helper/tests/run.sh
say "Windows shares against a real Samba server (one throwaway container on 127.0.0.1:445)"
# The helper's real-Samba tests and the app's (tests/shares_real.rs: 5b, 7b, 8b, the stop
# test). A run that cannot happen says NOT RUN and fails here (M13).
cargo test --locked --features testing --test shares_real --no-run
APP_TESTS=$(ls -t target/debug/deps/shares_real-* | grep -v '\.d$' | head -1)
# TD_SAMBA_FROZEN=skip: the frozen-server cases are not run on this machine (planning's ruling
# on the CIFS lockup, 20 Dec); the rest of the gate runs, and the gate still FAILS at its end
# with their NOT RUN.
set +e
TD_APP_TESTS="$PWD/$APP_TESTS" bash helper/tests/real_samba.sh > target/real-samba.log 2>&1
SAMBA_RC=$?
set -e
if [ $SAMBA_RC = 3 ] && [ "${TD_SAMBA_FROZEN:-}" = skip ]; then
  # The script's own line names the frozen cases it left out; through not_run (after the
  # merge on T8's gate), so the gate FAILS at its end and names them.
  not_run "real Samba frozen-server cases" "$(sed -n 's/^.* here (frozen server; \(.*\)$/frozen server; \1/p' target/real-samba.log)"
elif [ $SAMBA_RC != 0 ]; then
  tail -80 target/real-samba.log; echo "real Samba: FAILED or NOT RUN (target/real-samba.log)"; exit 1
fi
grep -E '^(Ran |OK|test result|FAILED)' target/real-samba.log
if grep -v '^NOT RUN here' target/real-samba.log | grep -qE 'NOT RUN|skipped=|\.\.\. skipped'; then echo "real Samba: NOT RUN (a test was skipped)"; exit 1; fi
say "share helper install and undo on a throwaway machine (one docker container)"
bash helper/tests/scripts_throwaway.sh > target/throwaway.log 2>&1 || { tail -40 target/throwaway.log; echo "throwaway install test: FAILED or NOT RUN"; exit 1; }
grep -E '^(FAIL|THROWAWAY)' target/throwaway.log
say "rmlint"
RMLINT=${RMLINT:-$(command -v rmlint || ls "$HOME/.local/opt/rmlint/usr/bin/rmlint" 2>/dev/null || true)}
if [ -n "$RMLINT" ]; then scripts/test-rmlint.sh target/release/examples/plant target/release/tidydrive "$RMLINT"; else not_run rmlint "not installed"; fi
say "known holes in libraries"
if command -v cargo-audit > /dev/null; then cargo audit; else not_run "cargo audit" "not installed, not in $CARGO_BIN or on PATH"; fi
(cd web && npm audit)
if [ -n "$NOT_RAN" ]; then
  say "NOT ALL CHECKS RAN"
  echo "not run: $NOT_RAN"
  exit 1
fi
[ -z "$ALLOWED" ] || echo "allowed to be NOT RUN by the command line: $ALLOWED"
say "ALL CHECKS PASSED"
