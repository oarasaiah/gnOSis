#!/usr/bin/env bash
# Reproducible board-agnostic Linux SBC Study OS image builder (3-partition MBR, >= 1 GiB RAM).
# 100% rootless and metadata-preserving: operates directly on the Debian ext4 partition image via
# resize2fs + tune2fs + debugfs -w (NEVER runs debugfs rdump or blanket chown -R 0:0).
# NEVER writes directly to /dev/* block devices; outputs only a verifiable .img + .sha256 manifest.
set -euo pipefail

BOARD="r36-ultra-x"
STOCK_BACKUP=""
DEBIAN_QCOW2=""
BINARY=""
DEB_CACHE="/workspace/artifacts/cache/bookworm_debs"
OUT_IMG=""
DRY_RUN=0
CHOWN_UID=""
DEV_SSH_PUBKEY=""
DISK_ID_HEX="55583336"

while [ $# -gt 0 ]; do
  case "$1" in
    --board) BOARD="$2"; shift 2 ;;
    --stock-backup) STOCK_BACKUP="$2"; shift 2 ;;
    --debian-qcow2) DEBIAN_QCOW2="$2"; shift 2 ;;
    --binary) BINARY="$2"; shift 2 ;;
    --deb-cache) DEB_CACHE="$2"; shift 2 ;;
    --out) OUT_IMG="$2"; shift 2 ;;
    --chown-uid) CHOWN_UID="$2"; shift 2 ;;
    --dev-ssh-pubkey) DEV_SSH_PUBKEY="$2"; shift 2 ;;
    --dry-run) DRY_RUN=1; shift ;;
    -h|--help)
      echo "Usage: $0 --board <name> [--stock-backup <dir>] [--debian-qcow2 <file>] [--binary <arm64-bin>] [--deb-cache <dir>] [--out <file.img>] [--dry-run]"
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
echo "Boot Chain:  Option A external INITRD (/ultrax-initrd.gz, rdinit=/ultrax-init, PARTUUID=${DISK_ID_HEX}-02)"
echo "Services:    ultrax-power-init.service, ultrax-zram.service, ultrax-usb-gadget.service, data.mount, ultrax-study.service"
echo "AB Slots:    /opt/ultrax/slots/slot_a, slot_b, current -> slots/slot_a"

if [ "$DRY_RUN" -eq 1 ]; then
  for f in \
    "$BOARD_DIR/board.toml" \
    "$BOARD_DIR/extlinux.conf" \
    "$BOARD_DIR/boot.ini" \
    "$BOARD_DIR/keymap.conf" \
    "$REPO/firmware/initramfs/ultrax-init" \
    "$REPO/firmware/initramfs/build_initrd.py" \
    "$REPO/firmware/recipes/inject_ext4_rootless.py" \
    "$REPO/firmware/configs/ultrax-usb-gadget.sh" \
    "$REPO/firmware/configs/logind-ultrax-power.conf" \
    "$REPO/firmware/configs/systemd/ultrax-usb-ssh.service" \
    "$REPO/firmware/configs/systemd/ultrax-study.service" \
    "$REPO/firmware/configs/systemd/ultrax-power-init.service" \
    "$REPO/firmware/configs/systemd/ultrax-zram.service" \
    "$REPO/firmware/configs/systemd/ultrax-usb-gadget.service" \
    "$REPO/firmware/configs/systemd/data.mount"; do
    test -f "$f"
  done
  echo "build_sbc_image --dry-run: PASS (all board, initrd, USB gadget, and systemd recipe inputs verified)"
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

if [ ! -f "$DEB_CACHE/SHA256SUMS.txt" ]; then
  echo "ERROR: Missing cached Bookworm ARM64 .deb packages in $DEB_CACHE (run scripts/fetch_bookworm_arm64_debs.sh first)" >&2
  exit 1
fi

WORK="$(mktemp -d /tmp/ultrax_img_build.XXXXXX)"
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$WORK/boot_files" "$WORK/overlay" "$WORK/data_stage/study" "$WORK/data_stage/ota/state" "$WORK/bb_pkg"

echo "[1/8] Extracting stock KERNEL, DTB, and rk915 driver/firmware (rootless)..."
zstdcat "$STOCK_BACKUP/mmcblk0p1_EMUELEC.img.zst" > "$WORK/stock_p1.img"
mcopy -i "$WORK/stock_p1.img" ::/KERNEL "$WORK/boot_files/KERNEL"
mcopy -i "$WORK/stock_p1.img" ::/rk3326-evb-lp3-v12-linux.dtb "$WORK/boot_files/rk3326-evb-lp3-v12-stock.dtb"
mcopy -i "$WORK/stock_p1.img" ::/SYSTEM "$WORK/SYSTEM"
rm -f "$WORK/stock_p1.img"

unsquashfs -no-xattrs -d "$WORK/sq_extract" "$WORK/SYSTEM" \
  usr/lib/firmware/rk915_fw.bin \
  usr/lib/firmware/rk915_patch.bin \
  usr/lib/kernel-overlays/base/lib/modules/5.10.160 >/dev/null
rm -f "$WORK/SYSTEM"

echo "[2/8] Patching StudyOS DTB copy (usb@ff300000 dr_mode = peripheral for wired USB-C telemetry)..."
dtc -q -I dtb -O dts -o "$WORK/board.dts" "$WORK/boot_files/rk3326-evb-lp3-v12-stock.dtb"
python3 - "$WORK/board.dts" "$WORK/board_patched.dts" << "PYEOF"
import re, sys
src = open(sys.argv[1]).read()
m = re.search(r'(usb@ff300000\s*\{[^}]*?)dr_mode\s*=\s*"host";', src, flags=re.S)
assert m, "Could not locate usb@ff300000 dr_mode = host in DTB"
patched = src[:m.start()] + m.group(1) + 'dr_mode = "peripheral";' + src[m.end():]
assert patched != src
open(sys.argv[2], "w").write(patched)
PYEOF
dtc -q -I dts -O dtb -o "$WORK/boot_files/rk3326-evb-lp3-v12-linux.dtb" "$WORK/board_patched.dts"

echo "[3/8] Verifying Bookworm ARM64 .deb cache against SHA256SUMS.txt (strict 1:1) & building Option A initrd..."
diff -u <(ls "$DEB_CACHE"/*.deb | xargs -n1 basename | sort) <(awk '{print $2}' "$DEB_CACHE/SHA256SUMS.txt" | sort) >/dev/null || { echo "ERROR: $DEB_CACHE/*.deb does not match SHA256SUMS.txt 1:1" >&2; exit 1; }
(cd "$DEB_CACHE" && awk '{print $1"  "$2}' SHA256SUMS.txt | sha256sum -c - >/dev/null)
BB_NAME="$(awk '$2 ~ /^busybox-static_.*_arm64\.deb$/ {print $2; exit}' "$DEB_CACHE/SHA256SUMS.txt")"
test -n "$BB_NAME"
BB_DEB="$DEB_CACHE/$BB_NAME"
dpkg-deb -x "$BB_DEB" "$WORK/bb_pkg"
BB_BIN="$WORK/bb_pkg/bin/busybox"
test -x "$BB_BIN"
file "$BB_BIN" | grep -q "ARM aarch64.*statically linked" || { echo "ERROR: $BB_BIN is not static ARM64" >&2; exit 1; }
python3 "$REPO/firmware/initramfs/build_initrd.py" "$BB_BIN" "$REPO/firmware/initramfs/ultrax-init" "$WORK/boot_files/ultrax-initrd.gz"

echo "[4/8] Extracting Debian 12 ARM64 base ext4 partition DIRECTLY (100% metadata-preserving)..."
qemu-img convert -f qcow2 -O raw "$DEBIAN_QCOW2" "$WORK/debian_raw.img"
ROOT_PART_INFO="$(parted -m "$WORK/debian_raw.img" unit B print | awk -F: '$5=="ext4" {print $2, $4; exit}')"
test -n "$ROOT_PART_INFO"
ROOT_OFF="$(echo "$ROOT_PART_INFO" | awk '{gsub("B","",$1); print $1}')"
ROOT_SZ="$(echo "$ROOT_PART_INFO" | awk '{gsub("B","",$2); print $2}')"
dd if="$WORK/debian_raw.img" of="$WORK/p2.img" bs=4M iflag=skip_bytes,count_bytes skip="$ROOT_OFF" count="$ROOT_SZ" status=none
rm -f "$WORK/debian_raw.img"
e2fsck -fy "$WORK/p2.img" >/dev/null 2>&1 || true
resize2fs -M "$WORK/p2.img" >/dev/null 2>&1
truncate -s 2048M "$WORK/p2.img"
resize2fs "$WORK/p2.img" >/dev/null 2>&1
tune2fs -L ULTRAX_ROOT "$WORK/p2.img" >/dev/null 2>&1

echo "[5/8] Staging verified Bookworm ARM64 runtime .debs + StudyOS overlay..."
while read -r _sha base _pkg; do
  [ -z "$base" ] && continue
  [[ "$base" == busybox-static_* ]] && continue
  dpkg-deb -x "$DEB_CACHE/$base" "$WORK/overlay"
done < "$DEB_CACHE/SHA256SUMS.txt"

mkdir -p \
  "$WORK/overlay/opt/ultrax/slots/slot_a" \
  "$WORK/overlay/opt/ultrax/slots/slot_b" \
  "$WORK/overlay/etc/ultrax" \
  "$WORK/overlay/etc/systemd/system/multi-user.target.wants" \
  "$WORK/overlay/etc/systemd/system/local-fs.target.wants" \
  "$WORK/overlay/etc/systemd/logind.conf.d" \
  "$WORK/overlay/etc/dropbear" \
  "$WORK/overlay/etc/modules-load.d" \
  "$WORK/overlay/usr/local/sbin" \
  "$WORK/overlay/usr/lib/firmware" \
  "$WORK/overlay/usr/lib/modules/5.10.160" \
  "$WORK/overlay/boot" \
  "$WORK/overlay/data"

cp "$BINARY" "$WORK/overlay/opt/ultrax/slots/slot_a/ultrax-launcher"
chmod 0755 "$WORK/overlay/opt/ultrax/slots/slot_a/ultrax-launcher"
ln -sfn slots/slot_a "$WORK/overlay/opt/ultrax/current"

cp "$BOARD_DIR/keymap.conf" "$WORK/overlay/etc/ultrax/keymap.conf"
cp "$REPO/firmware/configs/ultrax-usb-gadget.sh" "$WORK/overlay/usr/local/sbin/ultrax-usb-gadget.sh"
chmod 0755 "$WORK/overlay/usr/local/sbin/ultrax-usb-gadget.sh"

cp "$WORK/sq_extract/usr/lib/firmware/rk915_fw.bin" "$WORK/overlay/usr/lib/firmware/"
cp "$WORK/sq_extract/usr/lib/firmware/rk915_patch.bin" "$WORK/overlay/usr/lib/firmware/"
cp -a "$WORK/sq_extract/usr/lib/kernel-overlays/base/lib/modules/5.10.160/." "$WORK/overlay/usr/lib/modules/5.10.160/"
echo "rk915" > "$WORK/overlay/etc/modules-load.d/rk915.conf"

cp "$REPO/firmware/configs/logind-ultrax-power.conf" "$WORK/overlay/etc/systemd/logind.conf.d/ultrax-power.conf"
chmod 0644 "$WORK/overlay/etc/systemd/logind.conf.d/ultrax-power.conf"
if [ -n "$DEV_SSH_PUBKEY" ] && [ -r "$DEV_SSH_PUBKEY" ]; then
  mkdir -p "$WORK/overlay/root/.ssh"
  chmod 0700 "$WORK/overlay/root/.ssh"
  cp "$DEV_SSH_PUBKEY" "$WORK/overlay/root/.ssh/authorized_keys"
  chmod 0600 "$WORK/overlay/root/.ssh/authorized_keys"
fi
for svc in ultrax-study.service ultrax-power-init.service ultrax-zram.service ultrax-usb-gadget.service ultrax-usb-ssh.service; do
  cp "$REPO/firmware/configs/systemd/$svc" "$WORK/overlay/etc/systemd/system/$svc"
  ln -sfn "/etc/systemd/system/$svc" "$WORK/overlay/etc/systemd/system/multi-user.target.wants/$svc"
done
cp "$REPO/firmware/configs/systemd/data.mount" "$WORK/overlay/etc/systemd/system/data.mount"
ln -sfn /etc/systemd/system/data.mount "$WORK/overlay/etc/systemd/system/local-fs.target.wants/data.mount"

cat > "$WORK/overlay/etc/fstab" << FSTAB
LABEL=ULTRAX_ROOT          /      ext4  defaults,noatime,errors=remount-ro                 0 1
PARTUUID=${DISK_ID_HEX}-01 /boot  vfat  defaults,noatime,nofail,x-systemd.device-timeout=60s 0 2
LABEL=ULTRAX_DATA          /data  ext4  defaults,noatime,errors=remount-ro                 0 2
tmpfs                      /tmp   tmpfs defaults,nosuid,nodev,size=128M                    0 0
FSTAB

echo "[6/8] Injecting overlay into P2 ext4 rootless (preserving all 26,000+ Debian inodes)..."
python3 "$REPO/firmware/recipes/inject_ext4_rootless.py" "$WORK/p2.img" "$WORK/overlay"
if [ -n "$DEV_SSH_PUBKEY" ] && [ -r "$DEV_SSH_PUBKEY" ]; then
  debugfs -w "$WORK/p2.img" >/dev/null 2>&1 << "DBGSSH"
set_inode_field /root/.ssh uid 0
set_inode_field /root/.ssh gid 0
set_inode_field /root/.ssh mode 040700
set_inode_field /root/.ssh/authorized_keys uid 0
set_inode_field /root/.ssh/authorized_keys gid 0
set_inode_field /root/.ssh/authorized_keys mode 0100600
DBGSSH
fi
e2fsck -fn "$WORK/p2.img" >/dev/null

echo "[7/8] Building P1 FAT32 (ULTRAX_BOOT) & P3 ext4 (ULTRAX_DATA)..."
truncate -s 256M "$WORK/p1.img"
mkfs.vfat -F 32 -n ULTRAX_BOOT "$WORK/p1.img" >/dev/null
mmd -i "$WORK/p1.img" ::/extlinux
mcopy -i "$WORK/p1.img" "$WORK/boot_files/KERNEL" ::/KERNEL
mcopy -i "$WORK/p1.img" "$WORK/boot_files/ultrax-initrd.gz" ::/ultrax-initrd.gz
mcopy -i "$WORK/p1.img" "$WORK/boot_files/rk3326-evb-lp3-v12-linux.dtb" ::/rk3326-evb-lp3-v12-linux.dtb
mcopy -i "$WORK/p1.img" "$WORK/boot_files/rk3326-evb-lp3-v12-stock.dtb" ::/rk3326-evb-lp3-v12-stock.dtb
mcopy -i "$WORK/p1.img" "$BOARD_DIR/boot.ini" ::/boot.ini

sed -e "s/__ROOT_PARTUUID__/${DISK_ID_HEX}-02/g" \
    -e "s/__BOOT_PARTUUID__/${DISK_ID_HEX}-01/g" \
    "$BOARD_DIR/extlinux.conf" > "$WORK/extlinux.conf"
mcopy -i "$WORK/p1.img" "$WORK/extlinux.conf" ::/extlinux/extlinux.conf
mcopy -i "$WORK/p1.img" "$WORK/extlinux.conf" ::/extlinux/rk3326-evb-lp3-v12-linux.dtb.conf
fsck.vfat -n "$WORK/p1.img" >/dev/null

truncate -s 256M "$WORK/p3.img"
mke2fs -t ext4 -L ULTRAX_DATA -E root_owner=0:0 -d "$WORK/data_stage" -q "$WORK/p3.img"
debugfs -w "$WORK/p3.img" >/dev/null 2>&1 << "DBGP3"
set_inode_field /study uid 0
set_inode_field /study gid 0
set_inode_field /ota uid 0
set_inode_field /ota gid 0
set_inode_field /ota/state uid 0
set_inode_field /ota/state gid 0
DBGP3
e2fsck -fn "$WORK/p3.img" >/dev/null

echo "[8/8] Assembling 3-partition MBR image with deterministic disk ID 0x${DISK_ID_HEX}..."
mkdir -p "$(dirname "$OUT_IMG")"
truncate -s 2577M "$OUT_IMG"
parted -s "$OUT_IMG" mklabel msdos
parted -s "$OUT_IMG" mkpart primary fat32 16MiB 272MiB
parted -s "$OUT_IMG" set 1 boot on
parted -s "$OUT_IMG" mkpart primary ext4 272MiB 2320MiB
parted -s "$OUT_IMG" mkpart primary ext4 2320MiB 2576MiB

python3 - "$OUT_IMG" "$DISK_ID_HEX" << "PYEOF"
import struct, sys
p, hx = sys.argv[1], sys.argv[2]
val = int(hx, 16)
with open(p, "r+b") as f:
    f.seek(0x1B8)
    f.write(struct.pack("<I", val))
PYEOF

dd if="$STOCK_BACKUP/boot16m.bin" of="$OUT_IMG" bs=512 skip=64 seek=64 count=32704 conv=notrunc status=none
dd if="$WORK/p1.img" of="$OUT_IMG" bs=1M seek=16 conv=notrunc status=none
dd if="$WORK/p2.img" of="$OUT_IMG" bs=1M seek=272 conv=notrunc status=none
dd if="$WORK/p3.img" of="$OUT_IMG" bs=1M seek=2320 conv=notrunc status=none

if [ -n "$CHOWN_UID" ]; then
  chown "$CHOWN_UID" "$OUT_IMG"
fi

SHA="$(sha256sum "$OUT_IMG" | awk '{print $1}')"
echo "$SHA  $(basename "$OUT_IMG")" > "${OUT_IMG}.sha256"
echo "BUILD_SBC_IMAGE: PASS ($OUT_IMG, SHA-256=$SHA, PARTUUID=${DISK_ID_HEX}-02)"
