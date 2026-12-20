#!/usr/bin/env bash
set -euo pipefail

if [ "${1:-}" = "--self-test" ]; then
  echo "=== check_arm64_abi --self-test (verifying x86_64 rejection) ==="
  if "$0" /bin/ls >/dev/null 2>&1; then
    echo "FAIL: check_arm64_abi accepted non-AArch64 /bin/ls!" >&2
    exit 1
  fi
  echo "check_arm64_abi --self-test: PASS (correctly rejected /bin/ls)"
  exit 0
fi

BIN="${1:-/workspace/artifacts/cache/ws_target_bookworm/aarch64-unknown-linux-gnu/release/ultrax-launcher}"
if [ ! -f "$BIN" ]; then
  echo "ERROR: ARM64 binary not found at $BIN" >&2
  exit 1
fi

echo "=== ARM64 ABI & RUNTIME DEPENDENCY AUDIT ==="
echo "Binary: $BIN ($(du -h "$BIN" | awk '{print $1}'))"

echo "--- ELF MACHINE & INTERP ---"
MACHINE=$(readelf -h "$BIN" | awk -F: '/Machine:/ {gsub(/^[ \t]+/, "", $2); print $2}')
INTERP=$(readelf -l "$BIN" | awk -F': ' '/Requesting program interpreter:/ {gsub(/\]/, "", $2); print $2}')
echo "Machine: $MACHINE"
echo "Interp:  $INTERP"
if ! echo "$MACHINE" | grep -qi "AArch64"; then
  echo "FAIL: ELF Machine is not AArch64 ($MACHINE)" >&2
  exit 1
fi
if [ "$INTERP" != "/lib/ld-linux-aarch64.so.1" ]; then
  echo "FAIL: Unexpected ELF interpreter ($INTERP, expected /lib/ld-linux-aarch64.so.1)" >&2
  exit 1
fi

echo "--- ELF NEEDED ---"
readelf -d "$BIN" | grep NEEDED || true

echo "--- GLIBC SYMBOL FLOOR ---"
MAX_GLIBC=$(readelf --version-info "$BIN" | grep -oE 'GLIBC_[0-9.]+' | sort -Vu | tail -n 1 || true)
echo "Max required GLIBC symbol: ${MAX_GLIBC:-NONE} (Verified runtime: Debian 12 GLIBC 2.36; Stock handheld: pending G4)"
if [ -n "$MAX_GLIBC" ]; then
  HIGHEST=$(printf '%s\n%s\n' "$MAX_GLIBC" "GLIBC_2.35" | sort -V | tail -n 1)
  if [ "$HIGHEST" != "GLIBC_2.35" ]; then
    echo "FAIL: ARM64 binary exceeds GLIBC_2.35 ceiling ($MAX_GLIBC)" >&2
    exit 1
  fi
fi

echo "--- DESKTOP GUI ISOLATION CHECK ---"
if readelf -d "$BIN" | grep -qiE 'libX11|libwayland|libxcb'; then
  echo "FAIL: Desktop GUI library leaked into ARM64 handheld binary!" >&2
  exit 1
fi
echo "Desktop GUI deps in ARM64 binary: NONE (PASS)"

echo "--- OPTIONAL / EXTERNAL RUNTIME DEPS ---"
echo "  - Optional dlopen: libturbojpeg.so.0 (graceful fallback if absent)"
echo "  - External decoders: djpeg, jpegtran (libjpeg-turbo-progs)"
echo "  - Font: DejaVuSans.ttf (ULTRAX_FONT_PATH or system paths)"
echo "check_arm64_abi: PASS"
