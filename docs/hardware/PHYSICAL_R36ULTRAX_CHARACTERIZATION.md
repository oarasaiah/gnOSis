# Physical R36 Ultra X Hardware Characterization (Read-Only Verified)

- **Date (UTC)**: `2026-12-20`
- **Conservative 90-Day Return Deadline**: `2027-03-05`
- **Method**: Physical inspection + strictly read-only backup of bundled stock microSD card (`mmcblk0`, actual capacity `87.9 GiB` / `94,371,840,000` bytes) to NAS RAID6 (`/mnt/nas/r36-ultra-x-archive/stock_backups/r36ultrax_20261220/`), followed by offline extraction and `dtc` decompilation of the stock DTB, kernel, and SquashFS rootfs inside `ultrax-dev:g1`. Zero modifications to stock media or internal flash; all serials, MACs, and private IPs redacted.

## 1. Verified Physical & External Layout
- **Display**: **4.5-inch** IPS panel, **1024 × 768** native landscape (`sitronix,st7703` / `simple-panel-dsi`, 4-lane MIPI DSI, 62 MHz clock ≈ 60.8 Hz, `pwm-backlight`).
- **Ports & Storage**: 1× microSD slot (`mmcblk1`), 2× USB-C on bottom (`DC` power-only + `OTG` host), 3.5mm AUX jack (with `hp-det-gpio`), rear speaker.
- **Controls**: 4 independent rear buttons (`L1`, `L2`, `R1`, `R2`), front D-pad, `X/Y/A/B`, `Select/Start/Fn`, dual analog sticks with **RGB LED rings**, left volume rocker (`adc-keys`), right Power + Reset buttons, Blue (power) and Red (charging) indicator LEDs.

## 2. Verified Stock Firmware & ABI Ground Truth
- **Stock OS**: `EmuELEC 4.7` (`OdroidGoAdvance.aarch64`), booted via U-Boot `extlinux/extlinux.conf`.
- **Stock Kernel**: **`Linux 5.10.160`** ARM64 (`aarch64-libreelec-linux-gnu-gcc 11.3.0`).
- **Stock Userspace `glibc`**: **`GLIBC_2.36`** (`/usr/lib/ld-linux-aarch64.so.1`) — **100% compatible** with our Debian 12 Bookworm ARM64 cross-build (`Max GLIBC: GLIBC_2.35`).
- **Stock DTB**: `rk3326-evb-lp3-v12-linux.dtb` (SHA-256 `032b902510f46aa124716e6d5641ac4d120bfe706e88fb313e208dacd05d97a9`):
  - **Controls & LEDs**: `micro,gamepad` with 18 independent GPIO buttons + `red-gpio`/`green-gpio`/`blue-gpio` (joystick RGB rings) + `motor-gpio`.
  - **Wi-Fi**: `rk915` (`rk915_fw.bin`, `rk915_patch.bin`) with `WIFI,poweren_gpio` and **no `keep_wifi_power_on`** (enables true battery power-gating).
  - **PMIC / Battery / RTC**: `rk817` with hardware voltage/current sensing (`virtual_power = 0`, `dc_det_gpio`), **no `rtc` subnode** (confirming `ClockGuard` is mandatory), and `rk817-sound` I2S audio.
  - **Storage**: `dwmmc@ff390000` (`emmc`, `non-removable`, `mmcblk0` — never touched) + `dwmmc@ff370000` (`sd`, `mmcblk1` — removable microSD).
  - **Bootloader Layout**: Partition 1 starts at sector `32768` (`16 MiB`); sectors `0..32767` hold Rockchip SPL/TPL + U-Boot.

## 3. Verified Stage 1 Stock Backup Checksums (NAS RAID6)
- `boot16m.bin` (`16 MiB`): `5dddc61c9aed02b848d2f5ee32513dadc169954c4e1c93bcc613c8efc393e67c`
- `mmcblk0p1_EMUELEC.img` (decompressed): `d4aeea7cce743f89cc5ae3fab3ae0ac507cb7ef877dccc5b4e11a14e13971875`
- `mmcblk0p2_STORAGE.img` (decompressed): `2aab22867cba48d9b3ee9f3e66a70b959ed8f44ef5466e4c1fb0791a967fa7dd`
