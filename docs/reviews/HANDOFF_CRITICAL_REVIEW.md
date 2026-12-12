# Critical Review of Phase 1 Handoff Specification (Rev 1.0)

- **Review ID**: `REV-000001`
- **Date (UTC)**: `2026-12-12`
- **Artifact Reviewed**: `R36_Ultra_X_Phase1_Handoff.zip` (SHA-256 `88e9eda91abf50467c6f8ae13d6a590d320c1d65fe9e961f72cee415c98620da`), 10/10 files verified against `handoff/SHA256SUMS`.

## Executive Summary
The handoff package is well-structured and avoids common embedded engineering traps (equating generic QEMU with RK3326, assuming VRR, treating SD swap as a media cache, assuming MIT wrappers neutralize AGPL, or guessing `/dev/sdX`). However, cross-checking the specification against live upstream repositories (`lcdyk0517/arkos4clone`, `ankitects/anki`) and the actual NAS environment surfaced **10 concrete gaps, inaccuracies, or architectural ambiguities** (`CR-01`–`CR-10`) that must be addressed rather than silently assumed.

## Detailed Findings

### CR-01 [Inaccuracy / Medium] Upstream `arkos4clone` path and release variants
- **Handoff claim**: `HARDWARE_FIRMWARE.md` and `SOURCES.md` cite `consoles/r36ultrax/` and instruct cloning S01 to a read-only mirror.
- **Verified reality**: `consoles/r36ultrax/` does not exist at repo root or under `boot/ArkOS/consoles/` (which only contains `logo/`). It lives at `boot/dArkOS/consoles/r36ultrax/`. Furthermore, the `arkos4clone` git repo is **3.31 GB** in full history (requiring `--depth 1 --filter=blob:none --sparse`), and releases ship two distinct variants (`ArkOS4Clone` vs `dArkOS4Clone`, ~2.7–3.2 GB split `.img.xz.7z` archives; `Changelog.md` notes `dArkOS4Clone` has fewer features and no OTA).

### CR-02 [Technical Gap / High] Kernel 5.10.252 DTB already exists for R36UltraX
- **Handoff claim**: Treats 4.4 as the default baseline and frames newer kernels as conditional.
- **Verified reality**: `boot/dArkOS/consoles/r36ultrax/` already ships BOTH a 4.4 DTB (`rk3326-r36ultrax-linux.dtb`) and a 5.10 DTB (`5.10/rk3326-r36ultrax-linux.dtb`), and release `20261126` includes a 5.10 speaker-overdrive protection safeguard. Linux 4.4 lacks full cgroup v2, PSI (`/proc/pressure/*`), and modern DRM/Panfrost. **Recommendation**: Evaluate 5.10 alongside 4.4 immediately in G1/G4 rather than treating 5.10 as a late fallback.

### CR-03 [Contradiction / High] NAS NVMe SSD capacity vs multiple 128 GB images
- **Handoff claim**: `OPERATIONS.md` requires keeping builds, VM disks, fixtures, and results on SSD AND having free space for multiple 128 GB images.
- **Verified reality**: NAS NVMe SSD (`/`) has **246 GiB free**, while RAID6 HDD (`/mnt/nas`) has **3.1 TiB free**. Multiple uncompressed 128 GB raw images will exhaust the SSD. **Recommendation**: Two-tier storage — NVMe SSD (`~/Development_Projects/r36-ultra-x/`) for Git, builds, thin qcow2 VM disks, cargo cache, and active fixtures; RAID6 HDD (`/mnt/nas/r36-ultra-x-archive/`) for compressed/archival 128 GB SD backups and release images (pending owner approval `Q-G0-001`).

### CR-04 [Host Policy Conflict / High] NAS missing toolchain & account isolation
- **Handoff claim**: Calls for a dedicated unprivileged NAS account + quotas and forbids host package/config changes without owner approval.
- **Verified reality**: NAS lacks `rustc`/`cargo`, `aarch64-linux-gnu-gcc`, `qemu-system-aarch64`, `qemu-aarch64-static`, `dtc`, `7z`, `sqlite3`, and `f3`, and `omkar` is not in the `kvm` group (though `omkar` is in `docker` and `sudo`, and `/home` is already SMB-shared). **Action**: Blocked on `Q-G0-001` (approve host `apt` + `rustup` vs unprivileged Docker build container, and `omkar` with resource limits vs dedicated Linux user).

### CR-05 [Technical Complexity / Medium] Anki `26.11` `rslib` build & linkage graph
- **Verified reality**: `ankitects/anki` `26.11` pins `rust-toolchain.toml` = `1.99.0`, uses `AGPL-3.0-or-later`, pulls git dependencies (`ankitects/rust-url`, `ankitects/linkcheck`), pins `unicase = "=2.6.0"` (SQLite index sensitivity), and relies on `anki_proto_gen`/`protoc` and `ftl` i18n. It is not published as crates.io libraries. Offline vendoring and cross-compilation require a dedicated G1 spike (`ISS-005`).

### CR-06 [Architectural Fork / High] MathJax / LaTeX rendering under no-browser constraint (`R02` vs `R05`)
- **Gap**: `R05`/`T05` require math support, while `R02` forbids a browser engine baseline. Anki's MathJax is JavaScript-based and cannot execute without a JS/browser engine. **Action**: Owner must clarify actual math usage (`Q-G0-003`) so we can choose between pre-rendered SVG/PNG, limited native TeX subset, or an explicit waiver.

### CR-07 [Missing Requirement / High] Offline RTC / clock-drift protection
- **Gap**: RK3326 handhelds commonly lack a battery-backed hardware RTC. If the clock resets on cold boot/discharge while offline, Anki FSRS scheduling (`R04`), review timestamps, and TLS certificates (`R13`, `T06`) break or corrupt history. **Recommendation**: Add an explicit offline clock-persistence and monotonicity guard (e.g., `fake-hwclock` + sanity check rejecting reviews if system clock < last recorded review timestamp until user/NTP sets time).

### CR-08 [Spec & Traceability Gap / Medium] Unformalized `R18`/`R19` metrics & missing test links
- **Gap**: `R18` ("total non-reclaimable/active estimate") and `R19` (start/end points for transition latency and cold boot) lack exact measurement formulas. Also, `handoff/TRACEABILITY.tsv` maps `R18` only to `T07` (omitting `T08` swap comparison and `T10` idle OS measurement) and `R19` omits `T11` (20 cold boots). Proposed formulas and links await owner ratification (`Q-G0-006`).

### CR-09 [Underspecified UX/HW / Medium] Media codecs, display rotation, and rear-button topology
- **Gap**: `IMPLEMENTATION.md` does not specify required audio/image codecs (MP3/Opus/WAV/M4A, PNG/JPEG/WebP/SVG/GIF) or audio interrupt behavior on card flip. Release `20261126` flagged rotated-screen bugs on several RK3326 devices (though `r36ultrax/boot.ini` sets `fbcon=rotate:0`). Rear-button fallback UX is unspecified if hardware shares GPIO/ADC codes.

### CR-10 [Legal & Schema / Low-Medium] AGPL-3.0-or-later boundary & ledger directory alignment
- **Gap**: Linking Anki `rslib` (`AGPL-3.0-or-later`) directly into our Rust frontend subjects the combined work to AGPL-3.0-or-later if ever distributed (`Q-G0-002`). Separately, `LEDGER_TEMPLATE.md` defines 7 record types while `OPERATIONS.md` listed only 4 ledger subdirs; resolved cleanly by adding `questions/`, `reviews/`, `incidents/`, `checkpoints/`, and `benchmarks/`.
