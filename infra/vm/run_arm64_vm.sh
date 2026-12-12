#!/usr/bin/env bash
set -euo pipefail
MEM_MB="${1:-1024}"
REPO="/home/omkar/Development_Projects/r36-ultra-x/repo"
exec "$REPO/infra/dev/run_dev.sh" qemu-system-aarch64 \
  -machine virt -cpu cortex-a53 -accel tcg -smp 4 -m "$MEM_MB" \
  -net none -nographic -no-reboot \
  -kernel /workspace/artifacts/vm/vmlinuz-virt \
  -initrd /workspace/artifacts/vm/initramfs-virt \
  -append "console=ttyAMA0 quiet rdinit=/bin/sh"
