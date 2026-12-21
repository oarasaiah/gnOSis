#!/usr/bin/env bash
# Reproducible board-agnostic Linux SBC Study OS image builder (3-partition MBR, >= 1 GiB RAM).
# 100% rootless (uses mtools, unsquashfs, qemu-img, debugfs, mkfs.ext4 -d, parted — zero mount/losetup).
# NEVER writes directly to /dev/* block devices; outputs only a verifiable .img + .sha256 manifest.
set -euo pipefail

BOARD="r36-ultra-x"
STOCK_BACKUP=""
DEBIAN_QCOW2=""
BINARY=""
OUT_IMG=""
DRY_RUN=0
CHOWN_UID=""

while [ $# -gt 0 ]; do
  case "$1" in
    --board) BOARD="$2"; shift 2 ;;
    --stock-backup) STOCK_BACKUP="$2"; shift 2 ;;
    --debian-qcow2) DEBIAN_QCOW2="$2"; shift 2 ;;
    --binary) BINARY="$2"; shift 2 ;;
    --out) OUT_IMG="$2"; shift 2 ;;
    --chown-uid) CHOWN_UID="$2"; shift 2 ;;
    --dry-run) DRY_RUN=1; shift ;;
    -h|--help)
      echo "Usage: $0 --board <name> [--stock-backup <dir>] [--debian-qcow2 <file>] [--binary <arm64-bin>] [--out <file.img>] [--dry-run]"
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
echo "Layout:      16 MiB bootloader gap | P1 256 MiB FAT32 ULTRAX_BOOT | P2 2048 MiB ext4 ULTRAX_ROOT | P3 256 MiB ext4 ULTRAX_DATA (/data)"
echo "Services:    ultrax-power-init.service, ultrax-zram.service, data.mount, ultrax-study.service"
echo "AB Slots:    /opt/ultrax/slots/slot_a, slot_b, current -> slots/slot_a"

if [ "$DRY_RUN" -eq 1 ]; then
  for f in \
    "$BOARD_DIR/board.toml" \
    "$BOARD_DIR/extlinux.conf" \
    "$BOARD_DIR/boot.ini" \
    "$BOARD_DIR/keymap.conf" \
    "$REPO/firmware/configs/systemd/ultrax-study.service" \
    "$REPO/firmware/configs/systemd/ultrax-power-init.service" \
    "$REPO/firmware/configs/systemd/ultrax-zram.service" \
    "$REPO/firmware/configs/systemd/data.mount"; do
    test -f "$f"
  done
  echo "build_sbc_image --dry-run: PASS (all board, boot & systemd recipe inputs verified)"
  exit 0
fi

for req_var in STOCK_BACKUP DEBIAN_QCOW2 BINARY OUT_IMG; do
  if [ -z "${!req_var}" ]; then
    echo "ERROR: --${req_var,,} is required for full image build" >&2
    exit 1
  fi
done

for req in "$STOCK_BACKUP/boot16m.bin" "$STOCK_BACKUP/mmcblk0p1_EMUELEC.img.zst" "$DEBIAN_QCOW2" "$BINARY"; do
  if [ ! -f "$req" ]; then
    echo "ERROR: Missing required input artifact: $req" >&2
    exit 1
  fi
done

WORK="$(mktemp -d /tmp/ultrax_img_build.XXXXXX)"
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$WORK/boot_files" "$WORK/rootfs_stage" "$WORK/data_stage/study" "$WORK/data_stage/ota/state"

echo "[1/7] Extracting stock KERNEL, DTB, and rk915 driver/firmware (rootless)..."
zstdcat "$STOCK_BACKUP/mmcblk0p1_EMUELEC.img.zst" > "$WORK/stock_p1.img"
mcopy -i "$WORK/stock_p1.img" ::/KERNEL "$WORK/boot_files/KERNEL"
mcopy -i "$WORK/stock_p1.img" ::/rk3326-evb-lp3-v12-linux.dtb "$WORK/boot_files/rk3326-evb-lp3-v12-linux.dtb"
mcopy -i "$WORK/stock_p1.img" ::/SYSTEM "$WORK/SYSTEM"
rm -f "$WORK/stock_p1.img"

unsquashfs -no-xattrs -d "$WORK/sq_extract" "$WORK/SYSTEM" \
  usr/lib/firmware/rk915_fw.bin \
  usr/lib/firmware/rk915_patch.bin \
  usr/lib/kernel-overlays/base/lib/modules/5.10.160 >/dev/null
rm -f "$WORK/SYSTEM"

echo "[2/7] Extracting Debian 12 ARM64 base rootfs (rootless via qemu-img + debugfs)..."
qemu-img convert -f qcow2 -O raw "$DEBIAN_QCOW2" "$WORK/debian_raw.img"
ROOT_PART_INFO="$(parted -m "$WORK/debian_raw.img" unit B print | awk -F: '$5=="ext4" {print $2, $4; exit}')"
if [ -z "$ROOT_PART_INFO" ]; then
  echo "ERROR: Could not locate ext4 root partition in $DEBIAN_QCOW2" >&2
  exit 1
fi
ROOT_OFF="$(echo "$ROOT_PART_INFO" | awk '{gsub("B","",$1); print $1}')"
ROOT_SZ="$(echo "$ROOT_PART_INFO" | awk '{gsub("B","",$2); print $2}')"
dd if="$WORK/debian_raw.img" of="$WORK/debian_p1.ext4" bs=1M iflag=skip_bytes,count_bytes skip="$ROOT_OFF" count="$ROOT_SZ" status=none
rm -f "$WORK/debian_raw.img"

debugfs -R "rdump / $WORK/rootfs_stage" "$WORK/debian_p1.ext4" >/dev/null 2>&1 || true
rm -f "$WORK/debian_p1.ext4"

echo "[3/7] Staging StudyOS A/B slots, kernel modules, firmware, fonts, and systemd units..."
mkdir -p \
  "$WORK/rootfs_stage/boot" \
  "$WORK/rootfs_stage/data" \
  "$WORK/rootfs_stage/etc/ultrax" \
  "$WORK/rootfs_stage/etc/modules-load.d" \
  "$WORK/rootfs_stage/etc/systemd/system/multi-user.target.wants" \
  "$WORK/rootfs_stage/etc/systemd/system/local-fs.target.wants" \
  "$WORK/rootfs_stage/lib/modules" \
  "$WORK/rootfs_stage/lib/firmware" \
  "$WORK/rootfs_stage/usr/share/fonts/truetype/dejavu" \
  "$WORK/rootfs_stage/opt/ultrax/slots/slot_a" \
  "$WORK/rootfs_stage/opt/ultrax/slots/slot_b"

cp -a "$WORK/sq_extract/usr/lib/kernel-overlays/base/lib/modules/5.10.160" "$WORK/rootfs_stage/lib/modules/"
cp -a "$WORK/sq_extract/usr/lib/firmware/rk915_fw.bin" "$WORK/rootfs_stage/lib/firmware/"
cp -a "$WORK/sq_extract/usr/lib/firmware/rk915_patch.bin" "$WORK/rootfs_stage/lib/firmware/"
rm -rf "$WORK/sq_extract"

if [ -f /usr/share/fonts/truetype/dejavu/DejaVuSans.ttf ]; then
  cp /usr/share/fonts/truetype/dejavu/DejaVuSans.ttf "$WORK/rootfs_stage/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"
fi

cp "$BINARY" "$WORK/rootfs_stage/opt/ultrax/slots/slot_a/ultrax-launcher"
chmod 0755 "$WORK/rootfs_stage/opt/ultrax/slots/slot_a/ultrax-launcher"
ln -sfn slots/slot_a "$WORK/rootfs_stage/opt/ultrax/current"

cp "$BOARD_DIR/board.toml" "$WORK/rootfs_stage/etc/ultrax/board.toml"
cp "$BOARD_DIR/keymap.conf" "$WORK/rootfs_stage/etc/ultrax/keymap.conf"
echo "ultrax-study" > "$WORK/rootfs_stage/etc/hostname"
echo "rk915" > "$WORK/rootfs_stage/etc/modules-load.d/rk915.conf"

cat > "$WORK/rootfs_stage/etc/fstab" << 'FSTAB_EOF'
LABEL=ULTRAX_ROOT  /      ext4  defaults,noatime,errors=remount-ro  0 1
LABEL=ULTRAX_BOOT  /boot  vfat  defaults,noatime                    0 2
LABEL=ULTRAX_DATA  /data  ext4  defaults,noatime,errors=remount-ro  0 2
tmpfs              /tmp   tmpfs defaults,nosuid,nodev,size=128M     0 0
FSTAB_EOF

for unit in ultrax-power-init.service ultrax-zram.service ultrax-study.service data.mount; do
  cp "$REPO/firmware/configs/systemd/$unit" "$WORK/rootfs_stage/etc/systemd/system/$unit"
done
ln -sfn /etc/systemd/system/ultrax-power-init.service "$WORK/rootfs_stage/etc/systemd/system/multi-user.target.wants/ultrax-power-init.service"
ln -sfn /etc/systemd/system/ultrax-zram.service "$WORK/rootfs_stage/etc/systemd/system/multi-user.target.wants/ultrax-zram.service"
ln -sfn /etc/systemd/system/ultrax-study.service "$WORK/rootfs_stage/etc/systemd/system/multi-user.target.wants/ultrax-study.service"
ln -sfn /etc/systemd/system/data.mount "$WORK/rootfs_stage/etc/systemd/system/local-fs.target.wants/data.mount"

if [ "$(id -u)" -eq 0 ]; then
  chown -R 0:0 "$WORK/rootfs_stage" "$WORK/data_stage"
fi

echo "[4/7] Building P1 FAT32 boot partition (256 MiB, ULTRAX_BOOT)..."
truncate -s 256M "$WORK/p1_boot.img"
mkfs.vfat -F 32 -n ULTRAX_BOOT "$WORK/p1_boot.img" >/dev/null
mmd -i "$WORK/p1_boot.img" ::/extlinux
mcopy -i "$WORK/p1_boot.img" "$WORK/boot_files/KERNEL" ::/KERNEL
mcopy -i "$WORK/p1_boot.img" "$WORK/boot_files/rk3326-evb-lp3-v12-linux.dtb" ::/rk3326-evb-lp3-v12-linux.dtb
mcopy -i "$WORK/p1_boot.img" "$BOARD_DIR/boot.ini" ::/boot.ini
mcopy -i "$WORK/p1_boot.img" "$BOARD_DIR/extlinux.conf" ::/extlinux/extlinux.conf
mcopy -i "$WORK/p1_boot.img" "$BOARD_DIR/extlinux.conf" ::/extlinux/rk3326-evb-lp3-v12-linux.dtb.conf
fsck.vfat -n "$WORK/p1_boot.img" >/dev/null

echo "[5/7] Building P2 ext4 root partition (2048 MiB, ULTRAX_ROOT)..."
mkfs.ext4 -q -F -L ULTRAX_ROOT -E root_owner=0:0 -d "$WORK/rootfs_stage" "$WORK/p2_root.img" 2048M
e2fsck -fn "$WORK/p2_root.img" >/dev/null

echo "[6/7] Building P3 ext4 isolated data partition (256 MiB, ULTRAX_DATA)..."
mkfs.ext4 -q -F -L ULTRAX_DATA -E root_owner=0:0 -d "$WORK/data_stage" "$WORK/p3_data.img" 256M
e2fsck -fn "$WORK/p3_data.img" >/dev/null

echo "[7/7] Assembling final 2576 MiB MBR microSD image & verifying bootloader preservation..."
mkdir -p "$(dirname "$OUT_IMG")"
rm -f "$OUT_IMG" "$OUT_IMG.sha256"
truncate -s 2577M "$OUT_IMG"
dd if="$STOCK_BACKUP/boot16m.bin" of="$OUT_IMG" bs=1M conv=notrunc status=none
parted -s "$OUT_IMG" \
  mklabel msdos \
  mkpart primary fat32 16MiB 272MiB \
  set 1 boot on \
  mkpart primary ext4 272MiB 2320MiB \
  mkpart primary ext4 2320MiB 2576MiB

# Verify Rockchip SPL/TPL/U-Boot (sectors 64..32767) untouched by MBR table write
BOOT_SRC_HASH="$(dd if="$STOCK_BACKUP/boot16m.bin" bs=512 skip=64 count=32704 status=none | sha256sum | awk '{print $1}')"
BOOT_IMG_HASH="$(dd if="$OUT_IMG" bs=512 skip=64 count=32704 status=none | sha256sum | awk '{print $1}')"
if [ "$BOOT_SRC_HASH" != "$BOOT_IMG_HASH" ]; then
  echo "ERROR: Bootloader sectors 64..32767 corrupted during MBR write!" >&2
  exit 1
fi

dd if="$WORK/p1_boot.img" of="$OUT_IMG" bs=1M seek=16 conv=notrunc status=none
dd if="$WORK/p2_root.img" of="$OUT_IMG" bs=1M seek=272 conv=notrunc status=none
dd if="$WORK/p3_data.img" of="$OUT_IMG" bs=1M seek=2320 conv=notrunc status=none

(cd "$(dirname "$OUT_IMG")" && sha256sum "$(basename "$OUT_IMG")" > "$(basename "$OUT_IMG").sha256")
if [ -n "$CHOWN_UID" ] && [ "$(id -u)" -eq 0 ]; then
  chown "$CHOWN_UID" "$OUT_IMG" "$OUT_IMG.sha256"
fi
echo "BUILD_SBC_IMAGE_OK: $OUT_IMG ($(du -h "$OUT_IMG" | awk '{print $1}'))"
cat "$OUT_IMG.sha256"
