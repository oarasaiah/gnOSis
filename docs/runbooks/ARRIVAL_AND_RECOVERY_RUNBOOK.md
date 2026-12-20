# R36 Ultra X Physical Arrival Characterization & Stock Recovery Runbook (Gate G4)

> **STRICT SAFETY RULES**:
> - **NEVER** open, solder, or physically modify the R36 Ultra X during Phase 1 (`R01`).
> - **NEVER** format, write to, or run destructive capacity tests (`f3write`) on the stock 128 GB card or your existing 64 GB card without explicit owner authorization.
> - **NEVER** guess `/dev/sdX`; always identify removable media by unplug/replug + `lsblk -o NAME,SIZE,MODEL,SERIAL,TRAN`.

## 1. Arrival & Return-Window Log
- Record exact delivery date (UTC/local) and compute the **90-day return deadline** (`Q-G0-007`).
- Photograph external labels, box, ports, and stock boot screen (redact serials/MACs before any public sharing).
- Verify basic hardware health on stock OS before any imaging: display (dead pixels/flicker), speaker, Wi-Fi, charging LED/USB-C behavior, and all physical buttons (front + 4 rear).

## 2. Read-Only Stock 128 GB SD Card Backup (to RAID6 Archive)
Destination: `/mnt/nas/r36-ultra-x-archive/stock_backups/r36ultrax_stock_128gb_<YYYYMMDD>.img`
1. Disable desktop automount; insert stock 128 GB card into laptop reader; verify exact device path (e.g. `/dev/mmcblk0`).
2. Confirm all partitions are unmounted (`lsblk`).
3. Image read-only using `ddrescue` with mapfile:
   ```bash
   sudo ddrescue -d -r3 /dev/mmcblk0 r36ultrax_stock_128gb.img r36ultrax_stock_128gb.map
   ```
4. Compute SHA-256 of both the raw image and an independent reread of the source card; compress archive copy (`zstd -T0`) to `/mnt/nas/r36-ultra-x-archive/stock_backups/` and store SHA-256 manifest in Git.
5. Set the original 128 GB stock card aside untouched as the guaranteed rollback medium.

## 3. Read-Only Stock Linux Inventory (If Stock Shell/SSH Accessible)
Capture (never install packages on stock):
- `uname -a`, `cat /etc/os-release`, `ldd --version`, `lscpu`, `free -m`, `/proc/meminfo`, `/proc/cmdline`
- `lsblk -o NAME,SIZE,TYPE,FSTYPE,MOUNTPOINTS,MODEL,TRAN`, `findmnt`, `lsmod`, `dmesg` (redacted)
- `/proc/device-tree/model`, `/proc/device-tree/compatible`, live FDT hash
- `/sys/class/drm`, `/sys/class/backlight`, `/sys/class/power_supply/*`, `/sys/class/thermal/*`, `/dev/rtc*`, `/proc/bus/input/devices`, `aplay -l`, `ip link`

## 4. Candidate Bring-Up & Verified Rollback Drill (`T01`)
1. Flash candidate image ONLY to an explicitly authorized spare microSD card after verifying image SHA-256 and reading back image-length bytes post-flash.
2. Boot candidate; test `evtest` (verify all 4 rear buttons independently), `modetest` (panel modes/VRR), Wi-Fi + Tailscale + NAS connectivity, PMIC external power/charging behavior, and suspend/resume.
3. Power down cleanly, reinsert untouched stock 128 GB card, confirm normal stock boot, and record `T01` rollback drill in `ledger/events/`.

> [!WARNING]
> **A verified backup checksum does not independently establish that the backup is bootable.** Always keep the original bundled 128 GB stock microSD card untouched as the primary rollback medium, and capture both partition tables (`sfdisk -d`) and raw bootloader regions (`dd` first 16 MiB).

## Recorded Arrival Log (2026-12-20)
- **Conservative 90-Day Return Deadline**: **2027-03-05**.
- **Stage 1 Verified Stock Backup**: Complete on NAS RAID6 (`/mnt/nas/r36-ultra-x-archive/stock_backups/r36ultrax_20261220/`).
- **Hardware Characterization**: Recorded in `docs/hardware/PHYSICAL_R36ULTRAX_CHARACTERIZATION.md`.
