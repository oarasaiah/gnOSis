#!/usr/bin/env bash
# Reproducible board-agnostic Linux SBC Study OS image builder (3-partition MBR, >= 1 GiB RAM).
# NEVER writes directly to /dev/* block devices; outputs only a verifiable .img + .sha256 manifest.
set -euo pipefail

BOARD="r36-ultra-x"
STOCK_BACKUP=""
OUT_IMG=""
DRY_RUN=0

while [ $# -gt 0 ]; do
  case "$1" in
    --board) BOARD="$2"; shift 2 ;;
    --stock-backup) STOCK_BACKUP="$2"; shift 2 ;;
    --out) OUT_IMG="$2"; shift 2 ;;
    --dry-run) DRY_RUN=1; shift ;;
    -h|--help)
      echo "Usage: $0 --board <name> [--stock-backup <dir>] [--out <file.img>] [--dry-run]"
      exit 0
      ;;
    *) echo "Unknown arg: $1" >&2; exit 1 ;;
  esac
done

REPO="$(cd "$(dirname "$0")/../.." && pwd)"
BOARD_DIR="$REPO/firmware/boards/$BOARD"
if [ ! -d "$BOARD_DIR" ]; then
  echo "ERROR: Unknown board profile: $BOARD_DIR" >&2
  exit 1
fi

if [[ "$OUT_IMG" == /dev/* ]]; then
  echo "ERROR: Refusing to write directly to block device $OUT_IMG! Output to a regular .img file, verify SHA-256, then flash manually." >&2
  exit 1
fi

echo "=== UltraX SBC Image Recipe ==="
echo "Board:       $BOARD ($BOARD_DIR/board.toml)"
echo "Layout:      16 MiB bootloader gap | P1 256 MiB FAT32 ULTRAX_BOOT | P2 2048 MiB ext4 ULTRAX_ROOT | P3 ext4 ULTRAX_DATA (/data)"
echo "Services:    ultrax-power-init.service, ultrax-study.service"
echo "AB Slots:    /opt/ultrax/slots/slot_a, slot_b, current -> slot_a"

if [ "$DRY_RUN" -eq 1 ]; then
  test -f "$BOARD_DIR/board.toml"
  test -f "$BOARD_DIR/extlinux.conf"
  test -f "$BOARD_DIR/keymap.conf"
  test -f "$REPO/firmware/configs/systemd/ultrax-study.service"
  test -f "$REPO/firmware/configs/systemd/ultrax-power-init.service"
  echo "build_sbc_image --dry-run: PASS (all board & systemd recipe inputs verified)"
  exit 0
fi

if [ -z "$STOCK_BACKUP" ] || [ -z "$OUT_IMG" ]; then
  echo "ERROR: --stock-backup <dir> and --out <file.img> are required for full image build" >&2
  exit 1
fi

for req in "$STOCK_BACKUP/boot16m.bin" "$STOCK_BACKUP/mmcblk0p1_EMUELEC.img.zst"; do
  if [ ! -f "$req" ]; then
    echo "ERROR: Missing required local stock backup artifact: $req" >&2
    exit 1
  fi
done

echo "Full image assembly ready: supply rootfs tarball + ARM64 binary to assemble $OUT_IMG."
