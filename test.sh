#!/bin/sh
# Every check, in one command. rmlint is used when it is installed (or named in RMLINT).
set -e
cd "$(dirname "$0")"
[ -f "$HOME/.local/opt/rust-1.91/env.sh" ] && . "$HOME/.local/opt/rust-1.91/env.sh"
say() { printf '\n== %s\n' "$1"; }
say "pages: install, types, build"
(cd web && npm ci --ignore-scripts --no-audit --no-fund && npm run -s check && npm run -s test && npm run -s build)
say "no writing calls where the tree is read"; scripts/check-readonly.sh
# One command per line: under set -e a failure in the middle of an && chain does not stop the script.
say "layout and lint"
cargo fmt --check
cargo clippy --locked --all-targets --features testing -- -D warnings
cargo clippy --locked --bins -- -D warnings
say "release build"; cargo build --release --locked --examples --bins
say "tests"; cargo test --locked --features testing
say "a release build has no test clock and no failpoints"
if grep -qa 'TIDYDRIVE_FAILPOINT\|TIDYDRIVE_FAKE_NOW_FILE\|TIDYDRIVE_FAKE_FREE\|TIDYDRIVE_FAKE_MOUNT\|TIDYDRIVE_TEST_ABORT\|TIDYDRIVE_NO_CLONE\|TIDYDRIVE_FAILSTEP\|TIDYDRIVE_SLOW\|TIDYDRIVE_UPLOAD_STALL_MS\|TIDYDRIVE_ZIP_MOST\|failpoint ' target/release/tidydrive; then echo "PROBLEM: test hooks in the release build"; exit 1; fi
echo "release build: ok"
say "snapshot helper"; sh scripts/test-snapshot-helper.sh deploy/tidydrive-snap
say "read-only mount"; scripts/test-ro-mount.sh target/release/examples/plant target/release/tidydrive
say "Safe Bin on real mounts"; scripts/test-safebin-mounts.sh target/release/tidydrive
say "Download zip on real mounts"; scripts/test-zip-mounts.sh target/release/tidydrive
say "rmlint"
RMLINT=${RMLINT:-$(command -v rmlint || ls "$HOME/.local/opt/rmlint/usr/bin/rmlint" 2>/dev/null || true)}
if [ -n "$RMLINT" ]; then scripts/test-rmlint.sh target/release/examples/plant target/release/tidydrive "$RMLINT"; else echo "rmlint: NOT RUN (not installed)"; fi
say "known holes in libraries"
if command -v cargo-audit > /dev/null; then cargo audit; else echo "cargo audit: NOT RUN (not installed)"; fi
(cd web && npm audit)
say "ALL CHECKS PASSED"
