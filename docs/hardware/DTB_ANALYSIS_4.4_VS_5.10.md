# R36 Ultra X Device Tree Analysis: Kernel 4.4 vs 5.10.252 (Provisional — Pre-Arrival)

- **Experiment ID**: `EXP-000001`
- **Tool**: `DTC 1.7.0` inside `ultrax-dev:g1`
- **Decompiled DTS Artifacts (outside Git)**:
  - 4.4 DTS: `../artifacts/raw_logs/dts/r36ultrax-4.4.dts` (4,323 lines, SHA-256 `174b5653e17c4115d626c92c35c2fc8bd72c7fda298f768be3841faa075883c0`)
  - 5.10 DTS: `../artifacts/raw_logs/dts/r36ultrax-5.10.dts` (SHA-256 `9d8e44f1ea18057d3e28ca31aca40395db3c8de7e9b4fe4c5f066f2f3437e1c1`)

> **PROVISIONAL**: Derived from upstream `arkos4clone` (`e00ef420`) DTBs. Must be verified against live `/proc/device-tree` and `evtest`/`modetest` on the delivered R36 Ultra X at Gate G4.

## Key Verified Hardware Findings from DTB

### 1. Physical Controls (`/odroidgo3-joypad`) — All 4 Rear Buttons Independently Wired
Both 4.4 and 5.10 DTBs declare 17 independent GPIO switches (active-low) + 4-channel AMUX ADC dual analog sticks (`poll-interval = 10 ms`):
- **Rear 4 buttons (ALL independent GPIOs, ideal for Again/Hard/Good/Easy candidate mapping)**:
  - `sw15`: `GPIO BTN_TL` (`linux,code = 0x136`, GPIO `0x0d`)
  - `sw16`: `GPIO BTN_TR` (`linux,code = 0x137`, GPIO `0x0b`)
  - `sw21`: `GPIO BTN_TL2` (`linux,code = 0x138`, GPIO `0x06`)
  - `sw20`: `GPIO BTN_TR2` (`linux,code = 0x139`, GPIO `0x00`)
- **Front controls**: `DPAD-UP/DOWN/LEFT/RIGHT` (`0x220`–`0x223`), `BTN-A/B/X/Y` (`0x131`/`0x130`/`0x133`/`0x134`), `BTN_F` (`0x2c4`), `BTN_SELECT` (`0x2c0`), `BTN_START` (`0x2c1`), `BTN_THUMBL/R` (`0x2c2`/`0x2c3`).

### 2. Display Panel (`/dsi@ff450000/panel@0`) — Native Landscape 1024x768
- `compatible = "simple-panel-dsi"`, 4-lane MIPI DSI, `reset-gpios` + `enable-gpios` + `/backlight`.
- **Native resolution**: `hactive = 1024 (0x400)`, `vactive = 768 (0x300)` — **native landscape**, matching `boot.ini`'s `fbcon=rotate:0` (no software rotation overhead!).
- **Display timings** (`clock-frequency = 62,000,000 Hz`):
  - `original` (native): `1274 x 800` total -> **60.83 Hz**
  - `adjust`: `1274 x 811` total (`vback-porch = 19`) -> **60.01 Hz**
  - No VRR properties declared in DTB; confirm connector modes via `modetest` at G4.

### 3. PMIC, Battery, Charger & Missing RTC (`/i2c@ff180000/pmic@20` — RK817)
- **Battery (`rk817,battery`)**: `design_capacity = 3587 mAh (0xe03)`, `power_off_thresd = 3300 mV (0xce4)`.
- **Charger (`rk817,charger`)**: `min_input_voltage = 4500 mV`, `max_input_current = 1500 mA`, `max_chrg_current = 2000 mA`, `max_chrg_voltage = 4200 mV`, `dc_det_gpio` present (supports external power detection for power profiles!).
- **RTC**: **NO `rtc` subnode declared in either 4.4 or 5.10 DTB!** Confirms `CR-07` and validates mandatory offline clock protection (`R26`).

### 4. Wi-Fi (`/wireless-wlan`) & Power Implications
- `wifi_chip_type = "rk915"`, `WIFI,host_wake_irq` present, and **`keep_wifi_power_on;`** is set in DTB.
- **5.10 improvement**: adds `/sdio-pwrseq` node. At G4 we must test whether `rk915` cleanly supports RF-kill / module unload / power-down for battery-saving mode (`R15`).

### 5. Reserved Memory
- Only `ramoops` (`0x110000`, size `0xf0000` = 960 KiB) + zero-size `drm-logo` placeholder. Minimal static RAM reservation.

## Physical Verification Caveats (Owner G1 Guidance)
DTB declarations are upstream firmware assumptions, **not** verified physical unit facts:
- Do **not** assume the declared `3,587 mAh` battery capacity reflects the actual installed cell.
- Do **not** treat the absence of an `rtc` DTB subnode as conclusive proof that no RTC exists (e.g., RK817 MFD drivers may expose an internal RTC without a separate subnode); verify `/dev/rtc*` and cold-boot persistence physically.
- Do **not** infer VRR or unsupported display modes from the two ~60 Hz timings (`60.83 Hz` / `60.01 Hz`); probe actual DRM connector modes via `modetest` at G4.
- Investigate `rk915` Wi-Fi power management (`keep_wifi_power_on`) without compromising connectivity or suspend/resume reliability.
- Verify all four rear-button mappings physically via `evtest` at G4.
- Maintain a 5-year kernel and dependency maintenance strategy (`R21`).
