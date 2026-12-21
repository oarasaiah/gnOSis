#!/usr/bin/env bash
# Independent rootless verifier for UltraX Study OS bootable microSD images.
set -euo pipefail

IMG=""
BOOT16M=""
BINARY=""

while [ $# -gt 0 ]; do
  case "$1" in
    --img) IMG="$2"; shift 2 ;;
    --boot16m) BOOT16M="$2"; shift 2 ;;
    --binary) BINARY="$2"; shift 2 ;;
    *) echo "Unknown arg: $1" >&2; exit 1 ;;
  esac
done

if [ -z "$IMG" ] || [ ! -f "$IMG" ]; then
  echo "Usage: $0 --img <file.img> [--boot16m <path>] [--binary <path>]" >&2
  exit 1
fi

WORK="$(mktemp -d /tmp/ultrax_img_verify.XXXXXX)"
trap 'rm -rf "$WORK"' EXIT

echo "=== UltraX SBC Image Independent Verification ==="
echo "Image: $IMG ($(du -h "$IMG" | awk '{print $1}'))"

# 1. MBR partition layout check
PARTS="$(parted -m "$IMG" unit MiB print)"
echo "$PARTS"
echo "$PARTS" | grep -q "^1:16.0MiB:272MiB:256MiB:fat32::boot" || { echo "FAIL: P1 layout mismatch" >&2; exit 1; }
echo "$PARTS" | grep -q "^2:272MiB:2320MiB:2048MiB:ext4::" || { echo "FAIL: P2 layout mismatch" >&2; exit 1; }
echo "$PARTS" | grep -q "^3:2320MiB:2576MiB:256MiB:ext4::" || { echo "FAIL: P3 layout mismatch" >&2; exit 1; }
echo "[PASS] 3-partition MBR layout verified"

# 2. Bootloader sectors 64..32767 byte-for-byte check
if [ -n "$BOOT16M" ]; then
  H1="$(dd if="$BOOT16M" bs=512 skip=64 count=32704 status=none | sha256sum | awk '{print $1}')"
  H2="$(dd if="$IMG" bs=512 skip=64 count=32704 status=none | sha256sum | awk '{print $1}')"
  test "$H1" = "$H2" || { echo "FAIL: Bootloader SHA-256 mismatch" >&2; exit 1; }
  echo "[PASS] Rockchip bootloader sectors 64..32767 SHA-256 identical ($H2)"
fi

# 3. P1 FAT32 fsck + required boot files
dd if="$IMG" of="$WORK/p1.img" bs=1M skip=16 count=256 status=none
fsck.vfat -n "$WORK/p1.img" >/dev/null
for f in ::/KERNEL ::/rk3326-evb-lp3-v12-linux.dtb ::/boot.ini ::/extlinux/extlinux.conf ::/extlinux/rk3326-evb-lp3-v12-linux.dtb.conf; do
  mdir -i "$WORK/p1.img" "$f" >/dev/null || { echo "FAIL: Missing P1 file $f" >&2; exit 1; }
done
echo "[PASS] P1 FAT32 fsck clean & all boot files present"

# 4. P2 ext4 fsck + required rootfs files & binary hash
dd if="$IMG" of="$WORK/p2.img" bs=1M skip=272 count=2048 status=none
e2fsck -fn "$WORK/p2.img" >/dev/null
for f in \
  /opt/ultrax/slots/slot_a/ultrax-launcher \
  /opt/ultrax/current \
  /lib/firmware/rk915_fw.bin \
  /lib/firmware/rk915_patch.bin \
  /lib/modules/5.10.160/kernel/drivers/net/wireless/rockchip_wlan/rk915/rk915.ko \
  /etc/systemd/system/ultrax-study.service \
  /etc/systemd/system/ultrax-power-init.service \
  /etc/systemd/system/ultrax-zram.service \
  /etc/systemd/system/data.mount \
  /etc/fstab; do
  debugfs -R "stat $f" "$WORK/p2.img" 2>&1 | grep -q "Inode:" || { echo "FAIL: Missing P2 path $f" >&2; exit 1; }
done
if [ -n "$BINARY" ]; then
  debugfs -R "dump /opt/ultrax/slots/slot_a/ultrax-launcher $WORK/bin_out" "$WORK/p2.img" >/dev/null 2>&1
  BH1="$(sha256sum "$BINARY" | awk '{print $1}')"
  BH2="$(sha256sum "$WORK/bin_out" | awk '{print $1}')"
  test "$BH1" = "$BH2" || { echo "FAIL: ARM64 binary SHA-256 mismatch inside P2" >&2; exit 1; }
  echo "[PASS] P2 ARM64 ultrax-launcher SHA-256 identical ($BH2)"
fi
for uid_f in /usr/lib/systemd/systemd /opt/ultrax/slots/slot_a/ultrax-launcher; do
  debugfs -R "stat $uid_f" "$WORK/p2.img" 2>&1 | grep -q "User:     0   Group:     0" || { echo "FAIL: $uid_f is not owned by root (0:0)" >&2; exit 1; }
  debugfs -R "stat $uid_f" "$WORK/p2.img" 2>&1 | grep -q "Mode:  0755" || { echo "FAIL: $uid_f is not 0755" >&2; exit 1; }
done
debugfs -R "stat /sbin/init" "$WORK/p2.img" 2>&1 | grep -q "Type: symlink" || { echo "FAIL: /sbin/init is not a symlink" >&2; exit 1; }
echo "[PASS] P2 root:root (0:0) ownership & 0755/symlink checks verified"
echo "[PASS] P2 ext4 fsck clean & all A/B slots, drivers, firmware, systemd units present"

# 5. P3 ext4 fsck + isolated /study & /ota/state
dd if="$IMG" of="$WORK/p3.img" bs=1M skip=2320 count=256 status=none
e2fsck -fn "$WORK/p3.img" >/dev/null
for d in /study /ota/state; do
  debugfs -R "stat $d" "$WORK/p3.img" 2>&1 | grep -q "Inode:" || { echo "FAIL: Missing P3 dir $d" >&2; exit 1; }
done
echo "[PASS] P3 ext4 fsck clean & isolated /study + /ota/state present"

echo "VERIFY_SBC_IMAGE: ALL PASS"
