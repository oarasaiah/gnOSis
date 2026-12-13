#!/usr/bin/env bash
set -euo pipefail
BIN="${1:-/workspace/artifacts/cache/ws_target_bookworm/aarch64-unknown-linux-gnu/release/ultrax-launcher}"
if [ ! -f "$BIN" ]; then
  echo "ERROR: ARM64 binary not found at $BIN" >&2
  exit 1
fi
echo "=== ARM64 ABI & RUNTIME DEPENDENCY AUDIT ==="
echo "Binary: $BIN ($(du -h "$BIN" | awk '{print $1}'))"
echo "--- ELF NEEDED ---"
readelf -d "$BIN" | grep NEEDED || true
echo "--- GLIBC SYMBOL FLOOR ---"
MAX_GLIBC=$(readelf --version-info "$BIN" | grep -oE 'GLIBC_[0-9.]+' | sort -Vu | tail -n 1)
echo "Max required GLIBC symbol: $MAX_GLIBC (Verified runtime: Debian 12 GLIBC 2.36; Stock handheld: pending G4)"
if printf '%s
' "GLIBC_2.35" "$MAX_GLIBC" | sort -VC; then
  if [ "$MAX_GLIBC" != "GLIBC_2.35" ] && [ "$(printf '%s
%s
' "$MAX_GLIBC" "GLIBC_2.35" | sort -V | tail -n 1)" != "GLIBC_2.35" ]; then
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
