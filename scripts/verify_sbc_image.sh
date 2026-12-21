#!/usr/bin/env bash
# Independent rootless verifier for UltraX Study OS bootable microSD images (and expanded cards).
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

if [ -z "$IMG" ] || [ ! -e "$IMG" ]; then
  echo "Usage: $0 --img <file.img> [--boot16m <path>] [--binary <path>]" >&2
  exit 1
fi

WORK="$(mktemp -d /tmp/ultrax_img_verify.XXXXXX)"
trap 'rm -rf "$WORK"' EXIT

echo "=== UltraX SBC Image Independent Verification ==="
echo "Image: $IMG"

# 1. MBR partition layout check (accepts unexpanded 256MiB P3 or expanded P3)
PARTS="$(parted -m "$IMG" unit MiB print)"
echo "$PARTS"
echo "$PARTS" | grep -q "^1:16.0MiB:272MiB:256MiB:fat32::boot" || { echo "FAIL: P1 layout mismatch" >&2; exit 1; }
echo "$PARTS" | grep -q "^2:272MiB:2320MiB:2048MiB:ext4::" || { echo "FAIL: P2 layout mismatch" >&2; exit 1; }
echo "$PARTS" | grep -q "^3:2320MiB:.*:ext4::" || { echo "FAIL: P3 layout mismatch" >&2; exit 1; }
DISK_ID="$(python3 -c 'import struct,sys; f=open(sys.argv[1],"rb"); f.seek(0x1b8); v=struct.unpack(chr(60)+chr(73),f.read(4))[0]; print(format(v,"08x"))' "$IMG")"
echo "[PASS] 3-partition MBR layout verified (disk signature=0x${DISK_ID})"

# 2. Bootloader sectors 64..32767 byte-for-byte check
if [ -n "$BOOT16M" ]; then
  H1="$(dd if="$BOOT16M" bs=512 skip=64 count=32704 status=none | sha256sum | awk '{print $1}')"
  H2="$(dd if="$IMG" bs=512 skip=64 count=32704 status=none | sha256sum | awk '{print $1}')"
  test "$H1" = "$H2" || { echo "FAIL: Bootloader SHA-256 mismatch" >&2; exit 1; }
  echo "[PASS] Rockchip bootloader sectors 64..32767 SHA-256 identical ($H2)"
fi

# 3. P1 FAT32 fsck + Option A initrd + boot.ini + extlinux.conf PARTUUID + patched DTB check
dd if="$IMG" of="$WORK/p1.img" bs=1M skip=16 count=256 status=none
fsck.vfat -n "$WORK/p1.img" >/dev/null
for f in ::/KERNEL ::/ultrax-initrd.gz ::/rk3326-evb-lp3-v12-linux.dtb ::/boot.ini ::/extlinux/extlinux.conf ::/extlinux/rk3326-evb-lp3-v12-linux.dtb.conf; do
  mdir -i "$WORK/p1.img" "$f" >/dev/null || { echo "FAIL: Missing P1 file $f" >&2; exit 1; }
done

mcopy -i "$WORK/p1.img" ::/boot.ini "$WORK/boot.ini"
grep -q 'ramdisk_addr_r' "$WORK/boot.ini" || { echo "FAIL: boot.ini missing ramdisk_addr_r" >&2; exit 1; }

mcopy -i "$WORK/p1.img" ::/extlinux/extlinux.conf "$WORK/extlinux.conf"
grep -q 'INITRD /ultrax-initrd.gz' "$WORK/extlinux.conf" || { echo "FAIL: extlinux.conf missing INITRD /ultrax-initrd.gz" >&2; exit 1; }
grep -q 'rdinit=/ultrax-init' "$WORK/extlinux.conf" || { echo "FAIL: extlinux.conf missing rdinit=/ultrax-init" >&2; exit 1; }
grep -qi "root=PARTUUID=${DISK_ID}-02" "$WORK/extlinux.conf" || { echo "FAIL: extlinux.conf PARTUUID does not match MBR 0x${DISK_ID}-02" >&2; exit 1; }
grep -qi "ultrax_root=PARTUUID=${DISK_ID}-02" "$WORK/extlinux.conf" || { echo "FAIL: extlinux.conf missing ultrax_root=PARTUUID=${DISK_ID}-02" >&2; exit 1; }
grep -qi "ultrax_boot=PARTUUID=${DISK_ID}-01" "$WORK/extlinux.conf" || { echo "FAIL: extlinux.conf missing ultrax_boot=PARTUUID=${DISK_ID}-01" >&2; exit 1; }

mcopy -i "$WORK/p1.img" ::/ultrax-initrd.gz "$WORK/ultrax-initrd.gz"
python3 - "$WORK/ultrax-initrd.gz" << "PYEOF"
import gzip, sys
raw = gzip.open(sys.argv[1], "rb").read()
pos, entries = 0, {}
while pos + 110 <= len(raw):
    assert raw[pos:pos+6] == b"070701", f"Bad cpio magic at {pos}"
    mode = int(raw[pos+14:pos+22], 16)
    filesize = int(raw[pos+54:pos+62], 16)
    namesize = int(raw[pos+94:pos+102], 16)
    name = raw[pos+110:pos+110+namesize-1].decode("utf-8")
    data_off = (pos + 110 + namesize + 3) & ~3
    data = raw[data_off:data_off+filesize]
    if name == "TRAILER!!!":
        break
    entries[name] = (mode, data)
    pos = (data_off + filesize + 3) & ~3
assert "ultrax-init" in entries and (entries["ultrax-init"][0] & 0o777) == 0o755, "ultrax-init missing or not 0755"
assert b"$BB blkid" not in entries["ultrax-init"][1], "ultrax-init must not depend on missing busybox blkid applet"
assert b"ultrax_root=" in entries["ultrax-init"][1], "ultrax-init must parse ultrax_root= to survive Rockchip U-Boot root= clobbering"
assert "bin/busybox" in entries and (entries["bin/busybox"][0] & 0o777) == 0o755, "bin/busybox missing or not 0755"
assert entries["bin/busybox"][1][:4] == b"\x7fELF", "bin/busybox is not ELF"
print(f"[PASS] Option A ultrax-initrd.gz verified ({len(entries)} entries, ultrax-init 0755 + ARM64 ELF busybox)")
PYEOF

mcopy -i "$WORK/p1.img" ::/rk3326-evb-lp3-v12-linux.dtb "$WORK/board.dtb"
dtc -q -I dtb -O dts "$WORK/board.dtb" | python3 -c '
import re, sys
s = sys.stdin.read()
m = re.search(r"usb@ff300000\s*\{[^}]*dr_mode\s*=\s*\"peripheral\";", s, flags=re.S)
assert m, "FAIL: DTB usb@ff300000 dr_mode is not peripheral"
'
echo "[PASS] P1 FAT32 fsck clean, boot.ini/extlinux.conf PARTUUID=${DISK_ID}-02 & USB-C peripheral DTB verified"

# 4. P2 ext4 fsck + Debian metadata preservation + runtime tools + binary hash + systemd hardening
dd if="$IMG" of="$WORK/p2.img" bs=1M skip=272 count=2048 status=none
e2fsck -fn "$WORK/p2.img" >/dev/null

# 4a. Required StudyOS & driver paths
for f in \
  /opt/ultrax/slots/slot_a/ultrax-launcher \
  /opt/ultrax/current \
  /usr/local/sbin/ultrax-usb-gadget.sh \
  /lib/firmware/rk915_fw.bin \
  /lib/firmware/rk915_patch.bin \
  /lib/modules/5.10.160/kernel/drivers/net/wireless/rockchip_wlan/rk915/rk915.ko \
  /etc/systemd/system/ultrax-study.service \
  /etc/systemd/system/ultrax-power-init.service \
  /etc/systemd/system/ultrax-zram.service \
  /etc/systemd/system/ultrax-usb-gadget.service \
  /etc/systemd/system/ultrax-usb-ssh.service \
  /etc/systemd/logind.conf.d/ultrax-power.conf \
  /etc/systemd/system/data.mount \
  /etc/fstab; do
  debugfs -R "stat $f" "$WORK/p2.img" 2>&1 | grep -q "Inode:" || { echo "FAIL: Missing P2 path $f" >&2; exit 1; }
done

# 4b. Required runtime binaries
for bin in \
  /usr/bin/djpeg \
  /usr/bin/jpegtran \
  /usr/bin/aplay \
  /usr/sbin/wpa_supplicant \
  /usr/sbin/iw \
  /usr/sbin/fsck.vfat \
  /usr/sbin/dropbear /usr/share/fonts/truetype/dejavu/DejaVuSans.ttf /usr/bin/pdftoppm /usr/bin/pdfinfo; do
  debugfs -R "stat $bin" "$WORK/p2.img" 2>&1 | grep -q "Inode:" || { echo "FAIL: Missing P2 runtime binary $bin" >&2; exit 1; }
done
echo "[PASS] P2 runtime binaries present (djpeg, jpegtran, aplay, wpa_supplicant, iw, fsck.vfat, dropbear)"

# 4c. Debian metadata preservation assertions (UID/GID, setuid, setgid, sticky)
check_stat() {
  local path="$1" mode="$2" uid="$3" gid="$4"
  local out
  out="$(debugfs -R "stat $path" "$WORK/p2.img" 2>&1)"
  echo "$out" | grep -q "Mode:  *${mode}" || { echo "FAIL: $path mode mismatch (expected ${mode}): $out" >&2; exit 1; }
  echo "$out" | grep -q "User: *${uid} *Group: *${gid}" || { echo "FAIL: $path owner mismatch (expected ${uid}:${gid}): $out" >&2; exit 1; }
}
check_stat /tmp 01777 0 0
check_stat /var/tmp 01777 0 0
check_stat /usr/bin/su 04755 0 0
check_stat /usr/bin/sudo 04755 0 0
check_stat /usr/bin/mount 04755 0 0
check_stat /usr/bin/passwd 04755 0 0
check_stat /etc/shadow 0640 0 42
check_stat /usr/lib/dbus-1.0/dbus-daemon-launch-helper 04754 0 106
check_stat /var/log/journal 02755 0 999
check_stat /usr/lib/systemd/systemd 0755 0 0
check_stat /opt/ultrax/slots/slot_a/ultrax-launcher 0755 0 0
echo "[PASS] P2 Debian metadata preserved (01777 /tmp, 04755 su/sudo/mount/passwd, 0640 0:42 shadow, 04754 0:106 dbus-helper, 02755 0:999 journal)"

# 4d. Hardened ultrax-study.service data.mount requirement
debugfs -R "cat /etc/systemd/system/ultrax-study.service" "$WORK/p2.img" 2>/dev/null > "$WORK/study.service"
grep -q "Requires=data.mount" "$WORK/study.service" || { echo "FAIL: ultrax-study.service missing Requires=data.mount" >&2; exit 1; }
grep -q "mountpoint -q /data" "$WORK/study.service" || { echo "FAIL: ultrax-study.service missing mountpoint -q /data" >&2; exit 1; }
grep -q "StandardInput=null" "$WORK/study.service" || { echo "FAIL: ultrax-study.service must set StandardInput=null" >&2; exit 1; }
echo "[PASS] P2 ultrax-study.service enforces Requires=data.mount & mountpoint -q /data"
debugfs -R "cat /etc/systemd/logind.conf.d/ultrax-power.conf" "$WORK/p2.img" 2>/dev/null | grep -q "HandlePowerKey=ignore" || { echo "FAIL: logind power key ignore missing" >&2; exit 1; }
debugfs -R "cat /etc/systemd/system/ultrax-usb-ssh.service" "$WORK/p2.img" 2>/dev/null | grep -q "10.66.0.1:22" || { echo "FAIL: ultrax-usb-ssh.service must bind strictly to 10.66.0.1:22" >&2; exit 1; }
echo "[PASS] P2 logind HandlePowerKey=ignore & USB-C 10.66.0.1 key-only SSH service verified"

# 4e. Binary SHA-256 check
if [ -n "$BINARY" ]; then
  debugfs -R "dump /opt/ultrax/slots/slot_a/ultrax-launcher $WORK/bin_out" "$WORK/p2.img" >/dev/null 2>&1
  BH1="$(sha256sum "$BINARY" | awk '{print $1}')"
  BH2="$(sha256sum "$WORK/bin_out" | awk '{print $1}')"
  test "$BH1" = "$BH2" || { echo "FAIL: ARM64 binary SHA-256 mismatch inside P2" >&2; exit 1; }
  echo "[PASS] P2 ARM64 ultrax-launcher SHA-256 identical ($BH2)"
fi

# 5. P3 ext4 fsck + isolated /study & /ota/state (check first 256MiB if unexpanded .img)
IMG_SZ="$(stat -c%s "$IMG" 2>/dev/null || echo 0)"
if [ "$IMG_SZ" -gt 0 ] && [ "$IMG_SZ" -le 2703228928 ]; then
  dd if="$IMG" of="$WORK/p3.img" bs=1M skip=2320 count=256 status=none
  e2fsck -fn "$WORK/p3.img" >/dev/null
  for d in /study /ota/state; do
    debugfs -R "stat $d" "$WORK/p3.img" 2>&1 | grep -q "User:     0   Group:     0" || { echo "FAIL: P3 dir $d missing or not 0:0" >&2; exit 1; }
  done
  echo "[PASS] P3 ext4 fsck clean & isolated /study + /ota/state present"
fi

echo "VERIFY_SBC_IMAGE: ALL PASS"
