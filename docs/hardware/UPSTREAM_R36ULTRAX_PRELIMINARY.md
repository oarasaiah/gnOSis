# Preliminary Upstream Firmware & Anki `rslib` Technical Dossier (Provisional)

> **PROVISIONAL**: Derived from static inspection of pinned upstream repositories prior to physical R36 Ultra X arrival and prior to full `dtc -I dtb -O dts` decompilation. Do NOT treat as measured device facts (`HARDWARE_FIRMWARE.md`).

## 1. Upstream `arkos4clone` (`e00ef420`, R36UltraX)
- **Actual path**: `boot/dArkOS/consoles/r36ultrax/` (not repo root `consoles/r36ultrax/`).
- **Boot configuration (`boot.ini`)**:
  - Format: `odroidgoa-uboot-config`
  - Loads `Image`, `uInitrd`, and `rk3326-r36ultrax-linux.dtb` from `mmc 1:1` (SD slot).
  - Kernel args: `root=/dev/mmcblk0p2 rootwait rw fsck.repair=yes net.ifnames=0 fbcon=rotate:0 console=/dev/ttyFIQ0 quiet splash plymouth.ignore-serial-consoles consoleblank=0 max_cpufreq=1296 boot_cpufreq=1248 max_gpufreq=520 max_ddrfreq=666`
- **Provisional FDT comparison (`scripts/inspect_dtb_header.py`)**:
  - **4.4 DTB** (`95,441` bytes, 126 top-level nodes) and **5.10 DTB** (`109,441` bytes, 137 top-level nodes) both declare:
    - `model = "UDT R36UltraX"`
    - `compatible = ["rockchip,rk3326-r36ultrax-linux", "rockchip,rk3326"]`
    - Display: `/dsi@ff450000/panel@0`, `/backlight`
    - PMIC & Audio: `/i2c@ff180000/pmic@20` (`battery`, `charger`, `codec` — RK817), `/rk817-sound`
    - Input: `/odroidgo3-joypad` (exact GPIO/ADC button mapping requires full `dtc` decompile + physical `evtest`)
    - Wi-Fi: `/wireless-wlan`, `/pinctrl/sdio`, `/pinctrl/vcc5-wifi` (5.10 adds `/sdio-pwrseq`)
    - Thermal & Memory: `/thermal-zones/{gpu-thermal,soc-thermal}`, `/reserved-memory`
  - **Next step (once `dtc` or container approved)**: Decompile both DTBs with `dtc -I dtb -O dts` and diff `panel@0`, `odroidgo3-joypad`, `reserved-memory`, and `pmic@20`.

## 2. Upstream `ankitects/anki` (`26.11`, commit `3bd44804`)
- **License**: `AGPL-3.0-or-later` (`publish = false`).
- **Toolchain**: `rust-toolchain.toml` pins `1.99.0` (MSRV `1.80`).
- **Build & Cross-Compilation Notes**:
  - `rslib` (`anki` crate) supports `features = ["rustls"]` (`reqwest/rustls-tls`), avoiding OpenSSL cross-linking on ARM64.
  - `rslib/build.rs` decodes protobuf descriptors via `anki_proto_gen::descriptors_path()` and `prost_reflect` (requires `protoc` at build time).
  - Workspace pins `fsrs = "6.6.2"`, `unicase = "=2.6.0"` (SQLite index compatibility), and git dependencies (`ankitects/rust-url`, `ankitects/linkcheck`).
  - Official `anki-26.11-linux-aarch64.tar.zst` exists as a potential differential oracle reference (subject to glibc/ABI verification on target rootfs).
