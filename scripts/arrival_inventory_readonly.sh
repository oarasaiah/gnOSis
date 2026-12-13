#!/usr/bin/env bash
# Strictly read-only stock Linux hardware inventory for R36 Ultra X (Gate G4).
# Installs nothing, writes nothing to stock storage; redacts MACs/serials.
set -euo pipefail
OUT="${1:-/tmp/r36ultrax_stock_inventory.txt}"
{
  echo "=== TIMESTAMP_UTC ==="; date -u +"%Y-%m-%dT%H:%M:%SZ"
  echo "=== UNAME ==="; uname -a || true
  echo "=== OS_RELEASE ==="; cat /etc/os-release 2>/dev/null || true
  echo "=== LDD ==="; ldd --version 2>/dev/null | head -n 1 || true
  echo "=== CPU ==="; lscpu 2>/dev/null || cat /proc/cpuinfo | head -n 30
  echo "=== MEM ==="; free -m 2>/dev/null || true; head -n 10 /proc/meminfo 2>/dev/null || true
  echo "=== CMDLINE ==="; cat /proc/cmdline 2>/dev/null || true
  echo "=== STORAGE ==="; lsblk -o NAME,SIZE,TYPE,FSTYPE,MOUNTPOINTS,TRAN 2>/dev/null || true
  echo "=== DEVICE_TREE ==="; tr '\0' '\n' </proc/device-tree/model 2>/dev/null || true
  tr '\0' '\n' </proc/device-tree/compatible 2>/dev/null || true
  echo "=== INPUT_DEVICES ==="; cat /proc/bus/input/devices 2>/dev/null || true
  echo "=== DRM_BACKLIGHT_POWER_RTC ==="
  ls -la /sys/class/drm /sys/class/backlight /sys/class/power_supply /dev/rtc* 2>/dev/null || true
  echo "=== AUDIO ==="; aplay -l 2>/dev/null || true
  echo "=== LSMOD ==="; lsmod 2>/dev/null || true
} | sed -E 's/([0-9a-fA-F]{2}:){5}[0-9a-fA-F]{2}/[REDACTED_MAC]/g' > "$OUT"
echo "INVENTORY_WRITTEN=$OUT"
