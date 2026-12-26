#!/usr/bin/env bash
# Start a built StreamFLOW (Mac, Linux) and prove it draws, as smoke-test.ps1 does on Windows.
#   bash rust/smoke-test.sh <program> [seconds]
set -euo pipefail
prog="$1"; limit="${2:-90}"; shot="$(mktemp -d)/frame.png"
"$prog" "--screenshot=$shot" & pid=$!
for _ in $(seq "$limit"); do kill -0 $pid 2>/dev/null || break; sleep 1; done
if kill -0 $pid 2>/dev/null; then kill -9 $pid; echo "SMOKE TEST FAILED: no frame within $limit s"; exit 1; fi
wait $pid || { echo "SMOKE TEST FAILED: it stopped with code $?"; exit 1; }
bytes=$(wc -c < "$shot" 2>/dev/null || echo 0)
[ "$bytes" -ge 2000 ] || { echo "SMOKE TEST FAILED: nothing was drawn ($bytes bytes)"; exit 1; }
echo "SMOKE TEST PASSED: it started, drew frames and saved a $bytes-byte screenshot."
[ -z "${KEEP_SHOT:-}" ] || cp "$shot" "$KEEP_SHOT"
