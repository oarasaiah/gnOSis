#!/usr/bin/env bash
# Strictly read-only stock Linux hardware inventory for R36 Ultra X (Gate G4).
# Installs nothing, writes nothing to stock storage; redacts MACs, private IPs, and serials.
set -euo pipefail
OUT="${1:-/tmp/r36ultrax_stock_inventory.txt}"
{
  echo "=== TIMESTAMP_UTC ==="; date -u +"%Y-%m-%dT%H:%M:%SZ"
  echo "=== UNAME ==="; uname -a || true
  echo "=== OS_RELEASE ==="; cat /etc/os-release 2>/dev/null || true
  echo "=== LDD ==="; ldd --version 2>/dev/null | head -n 1 || true
  echo "=== CPU_AND_GOVERNORS ==="
  lscpu 2>/dev/null || cat /proc/cpuinfo | head -n 30
  cat /sys/devices/system/cpu/cpu0/cpufreq/scaling_available_governors 2>/dev/null || true
  echo "=== MEM ==="; free -m 2>/dev/null || true; head -n 10 /proc/meminfo 2>/dev/null || true
  echo "=== CMDLINE ==="; cat /proc/cmdline 2>/dev/null || true
  echo "=== STORAGE ==="; lsblk -o NAME,SIZE,TYPE,FSTYPE,MOUNTPOINTS,TRAN 2>/dev/null || true
  echo "=== DEVICE_TREE ==="; tr '\0' '\n' </proc/device-tree/model 2>/dev/null || true
  tr '\0' '\n' </proc/device-tree/compatible 2>/dev/null || true
  echo "=== INPUT_DEVICES ==="; cat /proc/bus/input/devices 2>/dev/null || true
  echo "=== DRM_MODES_BACKLIGHT_RTC ==="
  ls -la /sys/class/drm /sys/class/backlight /dev/rtc* /dev/net/tun 2>/dev/null || true
  head -n 20 /sys/class/drm/*/modes 2>/dev/null || true
  echo "=== POWER_SUPPLY ==="
  for f in /sys/class/power_supply/*/{status,capacity,voltage_now,current_now,online}; do
    [ -r "$f" ] && echo "$f=$(cat "$f" 2>/dev/null || true)"
  done
  echo "=== AUDIO ==="; aplay -l 2>/dev/null || true
  echo "=== LSMOD ==="; lsmod 2>/dev/null || true
} | sed -E   -e 's/([0-9a-fA-F]{2}:){5}[0-9a-fA-F]{2}/[REDACTED_MAC]/g'   -e 's/\b(10|192\.168|100\.(6[4-9]|[7-9][0-9]|1[01][0-9]|12[0-7]))\.[0-9.]+\b/[REDACTED_IP]/g'   -e 's/(Serial[[:space:]]*:[[:space:]]*)[0-9a-fA-F]+/\1[REDACTED_SERIAL]/Ig' > "$OUT"
echo "INVENTORY_WRITTEN=$OUT"
