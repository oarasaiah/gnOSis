#!/bin/sh
# Configures Linux USB ConfigFS composite gadget (ACM serial /dev/ttyGS0 + RNDIS Ethernet 10.66.0.1/24)
# for wired USB-C telemetry and debugging on RK3326. Exits 0 cleanly if no UDC hardware exists (e.g. QEMU).
set -eu

UDC="$(ls /sys/class/udc 2>/dev/null | head -n1 || true)"
if [ -z "$UDC" ]; then
  echo "ultrax-usb-gadget: no UDC found, skipping"
  exit 0
fi

mountpoint -q /sys/kernel/config 2>/dev/null || mount -t configfs none /sys/kernel/config 2>/dev/null || true
G=/sys/kernel/config/usb_gadget/ultrax
[ -d "$G" ] && exit 0

mkdir -p "$G"
echo 0x1d6b > "$G/idVendor"
echo 0x0104 > "$G/idProduct"
echo 0x0100 > "$G/bcdDevice"
echo 0x0200 > "$G/bcdUSB"

mkdir -p "$G/strings/0x409"
echo "ultrax-r36" > "$G/strings/0x409/serialnumber"
echo "StudyOS" > "$G/strings/0x409/manufacturer"
echo "R36 Ultra X Study OS Telemetry" > "$G/strings/0x409/product"

mkdir -p "$G/configs/c.1/strings/0x409"
echo "ACM+RNDIS" > "$G/configs/c.1/strings/0x409/configuration"
echo 250 > "$G/configs/c.1/MaxPower"

mkdir -p "$G/functions/acm.usb0"
ln -s "$G/functions/acm.usb0" "$G/configs/c.1/"

if mkdir -p "$G/functions/rndis.usb0" 2>/dev/null; then
  ln -s "$G/functions/rndis.usb0" "$G/configs/c.1/"
fi

echo "$UDC" > "$G/UDC"

sleep 1
if ip link show usb0 >/dev/null 2>&1; then
  ip addr add 10.66.0.1/24 dev usb0 2>/dev/null || true
  ip link set usb0 up 2>/dev/null || true
fi
