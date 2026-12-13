# Gate G2 Exit & Gate G3 Readiness Report — Phase 1

- **Date (UTC)**: `2026-12-13`
- **Repository**: Private `oarasaiah/r36-ultra-x-study-os` (`main`)
- **Status**: **Gate G2 Substantially Verified (Pre-Hardware)** | **Gate G3 Ready for Image Recipe & Physical Hardware Arrival**

## 1. Completed & Verified Pre-Arrival Engineering
- **Official Anki `26.11` `rslib` Native & ARM64 Integration (`R02`, `R03`, `R04`, `EXP-000005`, `EXP-000009`, `EXP-000010`)**:
  - `18 MiB` unstripped AArch64 ELF release binary linking only `libgcc_s.so.1`, `libm.so.6`, `libc.so.6`, `ld-linux-aarch64.so.1` (max `GLIBC_2.34` <= Debian 12 `glibc 2.36`).
  - Isolated 10,000-review FSRS soak (`interval60` policy): `36.2 s` total, `p50 = 3.47 ms`, `p95 = 5.96 ms`, flat `13.9 MiB` PSS plateau, `~56 KiB` kernel writes/review.
- **Full Two-Client Bidirectional Sync Against Official Local `anki-sync-server` (`T06`, `EXP-000022`)**:
  - Client A full upload (10 cards, 3 reviews) -> Client B full download (`7` remaining new) -> Client B 2 reviews + incremental sync -> Client A incremental sync -> verified `5` remaining new in `1.875 s` (zero personal credentials).
- **Streaming Row-by-Row PNG Decoding (`R06`, `EXP-000015`)**:
  - `8640 × 5227` PNG (AnKing V12 max) decoded & viewport-downsampled in `26 ms` with **`+3.00 MiB` peak `VmHWM`** (60× lower than naive `180.6 MiB`). Decompression bombs (`50000×50000`) & corrupt files rejected in `0 ms`.
- **Integrated 10-Step ARM64 Study App & Screenshots (`EXP-000018`, `EXP-000023`)**:
  - Executed cleanly inside BOTH **`1024 MiB`** and **`768 MiB`** Debian 12 `glibc 2.36` ARM64 UEFI QEMU TCG system VMs (`DEMO_EXIT=0`), exporting 4 verified `1024×768` PNG screenshots (`01_deck_select.png`..`04_card_answer.png`).
- **Hardened `ClockGuard` (`R26`, `ADR-0004`) & Filesystem-Backed Ed25519 `FsOtaInstaller` (`R22`, `ADR-0006`, `EXP-000020`, `EXP-000025`)**:
  - Dual-source revlog anchor with erroneous future-revlog anomaly filtering, atomic `slots/slot_a` <-> `slot_b` symlink + parent-dir `fsync`, concurrent `ota.lock`, and verified rollback preserving `/data/study`.

## 2. Partially Satisfied / Remaining Pre-Hardware Work
- **Typography & Full HTML/CSS/Canvas Renderer (`R05`, `ADR-0005`)**: Current `1024×768` UI uses a crisp bitmap glyph prototype; `cosmic-text` (Unicode/BiDi/font fallback), `resvg` (full SVG), and sandboxed `rquickjs` (Canvas IO / AnKing JS) remain to be integrated.
- **Scaled JPEG Decoding (`EXP-000019`)**: `zune-jpeg 0.5.15` lacks 1/2–1/8 IDCT scaling; `libjpeg-turbo` scaled-IDCT FFI binding is recommended for oversized medical JPEGs.
- **Live AnkiWeb `T06` & Desktop `26.08.1` Interop**: Local official `anki-sync-server` (`26.11`) is verified; live AnkiWeb disposable sync & desktop `26.08.1` two-way sync remain distinct validation gates.

## 3. Blocked on Physical R36 Ultra X Arrival (Gate G4 Prerequisites)
- Read-only stock characterization, verified `ddrescue` backup of bundled 128 GB stock SD to `/mnt/nas/r36-ultra-x-archive/stock_backups/`, and stock rollback drill (`T01`, `ARRIVAL_AND_RECOVERY_RUNBOOK.md`).
- Physical verification of 4 rear buttons (`evtest`), DRM/KMS connector modes (`modetest`), RK817 PMIC external power/charging/RTC, `rk915` Wi-Fi + on-demand Tailscale + NAS streaming (`T09`, `T10`, `T17`), zRAM vs SD swap (`T08`), and battery/thermal characterization (`T12`).
