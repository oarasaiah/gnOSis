# Integrated System Resource Budget (Target: 1 GB RAM R36 Ultra X)

Initial benchmarks (`R18`–`R20`): Total active `<=350 MiB`, App PSS `<=150 MiB`, Idle OS `<=150 MiB` (initial targets, not stopping points).

| Subsystem | Normal Budget | Worst-Case Peak | Current Measured (G2) | Status / Notes |
|---|---:|---:|---|---|
| Base OS (idle Linux + systemd + ALSA) | `<=100 MiB` | `150 MiB` | `TBD (G4 HW)` | Measure on physical R36 Ultra X at G4. |
| Anki `26.11` Backend (`rslib` + SQLite) | `<=20 MiB` | `35 MiB` | **`10.1–13.9 MiB` PSS** (1 thread) | Measured across 10k FSRS reviews (`EXP-000009/10`). |
| Software Framebuffer (`1024x768` RGBA) | `3.0 MiB` | `6.0 MiB` | **`3.00 MiB`** (`6.74 MiB` total UI PSS) | Single backing canvas + dirty rects (`EXP-000016`). |
| Streaming Image Decode (`8640x5227` PNG) | `<=4 MiB` | `<=12 MiB` | **`+3.00 MiB` VmHWM** (`26 ms`) | Streaming `png 0.18` row-by-row (`EXP-000015`). |
| Bounded Decoded Media Cache | `<=24 MiB` | `24 MiB` | Enforced (`BoundedByteCache`) | Strict byte-budget LRU eviction (`R06`). |
| Renderer, Layout, Fonts, SVG & Sandbox JS | `<=35 MiB` | `<=55 MiB` | `ADR-0005` evaluated | Measure as `taffy`/`cosmic-text`/`resvg`/`rquickjs` integrate. |
| Audio Playback (lazy decode) | `0 MiB` idle | `<=8 MiB` | `TBD (G2/G4)` | Unloaded when no audio playing. |
| Networking + On-Demand Tailscale | `0 MiB` idle | `<=35 MiB` | `TBD (G4 HW)` | Inactive on battery; activated on demand (`R15`). |
| OTA Updater (on-demand) | `0 MiB` idle | `<=20 MiB` | Ed25519 verified (`EXP-000017`) | Runs only on user-initiated update (`R22`). |
| Kernel / DRM / Page Cache / Temp Peaks | `<=60 MiB` | `<=90 MiB` | `TBD (G4 HW)` | Measured separately from App PSS (`R06`). |

## G3 Refinement Measured Updates (2026-12-13)
- **Integrated `cosmic-text 0.12` TrueType UI (`EXP-000030`)**: `19.0 MiB` PSS (`20.4 MiB` VmHWM), `2.74 ms` render latency at `1024x768`, 5 threads.
- **Integrated `libjpeg-turbo` `1/8` IDCT (`EXP-000031`)**: `8640x5227` high-entropy JPEG (`32.6 MiB` compressed) decoded in `352 ms` with `69.9 MiB` process `VmHWM` (down from `200.2 MiB` with `zune-jpeg`).
- **Tailscale/Network Lifecycle (`crates/platform`)**: Policy-driven `NetworkLifecycleManager` (`OfflineOnly`, `OnDemand`, `AlwaysOnOnAc`) unit-tested; physical Wi-Fi/TUN energy measurements deferred to G4/G5.

## G3 Public-Repo, Bookworm-ABI & Media Hardening Updates (2026-12-13)
- **Debian 12 ARM64 VM (`glibc 2.36`, `EXP-000036`)**: Bookworm-sysroot `ultrax-launcher` (`GLIBC_2.35` max) measured **`13.6 MiB` PSS** (`11.7 MiB` idle) at `1024 MiB` VM and **`14.0 MiB` PSS** (`9.74 MiB` idle) at `768 MiB` VM, `3` threads (2-vCPU), `1` voluntary context switch per 3s idle.
- **File-Backed Hardened `djpeg` (`EXP-000034`)**: `8640x5227` baseline JPEG clamped to `1024x620` in `340 ms` with **`17.1 MiB` total aggregate parent (`12.25 MiB`) + child (`4.88 MiB`) peak RAM** (11.7× lower than `zune-jpeg`). Lossless `jpegtran` cuts oversized progressive JPEG child RAM **27.6×** (`131.25 -> 4.75 MiB`).
- **Bounded `SwashCache` Typography (`EXP-000035`)**: `+2.37 MiB` PSS delta across 1,024 multi-script/medical/RTL renders (`0.23 ms/render`).

## G3 Full Renderer (resvg + QuickJS + SwashCache Byte Cap) & 30s Idle Updates (2026-12-13)
- **Full Renderer Corpus (`EXP-000039`)**: `13.3 MiB` PSS (`14.1 MiB` VmHWM) with `html5ever`, `cssparser`, `resvg 0.44`, `rquickjs 0.9` (2 MiB / 50 ms sandbox), and `cosmic-text 0.12` (4 MiB SwashCache byte cap) active.
- **500-Review Rendered Session + 30s Idle (`EXP-000043`)**: `p50=5.43 ms`, `p95=6.11 ms`, `p99=11.11 ms`, flat `19.12 MiB` PSS plateau, `1` voluntary / `0` nonvoluntary context switch over 30s idle.
- **ARM64 Bookworm Binary (`EXP-000041`)**: `31 MiB` unstripped, max `GLIBC_2.35`, `NEEDED=[libgcc_s, libm, libc]`, zero desktop GUI deps.
