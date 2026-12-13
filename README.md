# R36 Ultra X Study OS (Phase 1 — Experimental Development)

> **WARNING — EXPERIMENTAL PRE-ARRIVAL SOFTWARE**: This repository is publicly visible for transparent engineering and review, **NOT** a validated end-user release. Physical R36 Ultra X hardware bring-up (Gate G4/G5) has **not** yet been completed. Do not flash this software onto a handheld device expecting production stability.

A native, offline-first, resource-efficient Rust Anki study appliance targeting the unmodified **R36 Ultra X** handheld (Rockchip RK3326 ARM64, 1024×768 IPS display, 1 GiB RAM, 4 rear buttons, Wi-Fi), designed for a 5+ year useful lifespan and future R36 portability.

## Current Development Status
- **Active Gate**: **G3 (Pre-Arrival Software Readiness & Optimization)**
- **Completed Gates**: G0 (`phase1-g0` tag), G1 (Toolchain, DTB audit, Anki structural inventory), G2 (Official Anki `26.11` `rslib` integration, 10k FSRS soak, ARM64 QEMU Debian 12 VM execution at 1024 MiB & 768 MiB).
- **Hardware Verification Status**: All runtime benchmarks to date are from x86_64 Linux and Debian 12 ARM64 QEMU TCG system VMs. Physical RK3326 display, 4 rear buttons, RK817 PMIC battery/charging, `rk915` Wi-Fi, Tailscale energy overhead, and thermal behavior remain **unverified until Gate G4/G5**.

## Implemented Functionality (G3)
- **Official Anki `26.11` Rust Backend (`rslib`)**: Native FSRS scheduling, durable SQLite WAL commits, undo, flags, suspend/bury, and deep semantic two-client local synchronization parity (`T06` against local official `anki-sync-server`; live AnkiWeb validation pending).
- **TrueType UI & Rendering (`cosmic-text 0.12`, `1024×768`)**: Anti-aliased DejaVu Sans rendering (`~19 MiB` integrated PSS, `~2.7 ms` render), Cloze formatting, SVG Image Occlusion mask projection, scrolling, and zoom/pan. See synthetic screenshots in [`docs/screenshots/g3_cosmic_text/`](docs/screenshots/g3_cosmic_text/).
- **Bounded Media Decoding**: Streaming PNG downsampling (`+3.0 MiB` peak VmHWM on `8640×5227`), `libjpeg-turbo` scaled-IDCT (`1/8`–`1/2`) with viewport clamping and separate derivative cache, magic-byte sniffing, and decompression-bomb rejection.
- **Hardened ClockGuard & Transactional OTA**: Dual-source monotonic/revlog clock protection (`ADR-0004`), Ed25519-signed atomic `slot_a`/`slot_b` application updates with isolated `/data/study` and automatic rollback.
- **Configurable Input & Network Lifecycle**: Hardware-agnostic input abstraction (preventing accidental grading before reveal) and policy-driven Tailscale/network lifecycle (`OfflineOnly`, `OnDemand`, `AlwaysOnOnAc`).

## Known Limitations
- Full HTML/CSS layout engine, Canvas-based Image Occlusion JS execution (`rquickjs`), full SVG (`resvg`), and audio playback are still in progress.
- ARM64 binary currently requires `glibc >= 2.35` (`GLOBAL hypotf@GLIBC_2.35`); stock firmware `glibc` version must be verified at Gate G4.
- Live AnkiWeb sync and physical Tailscale/Wi-Fi power profiling are not yet validated.

## Build & Test Instructions
Development and cross-compilation run inside a reproducible Docker container (`infra/dev/Dockerfile`) with pinned upstream Anki `26.11` `rslib` (fetched outside this repository into `../upstream/anki`).

```bash
# Run workspace unit tests inside the dev container
./infra/dev/run_dev.sh bash -c "cd /workspace/repo && cargo test --workspace"

# Build native and ARM64 release binaries
./infra/dev/run_dev.sh bash -c "cd /workspace/repo && cargo build --release -p ultrax-launcher"
./infra/dev/run_dev.sh bash -c "cd /workspace/repo && cargo build --release --target aarch64-unknown-linux-gnu -p ultrax-launcher"

# Verify immutable handoff baseline and engineering ledger integrity
./scripts/verify_handoff.sh
python3 scripts/validate_ledger.py
```

## Documentation & Governance
- Baseline Specification (immutable): [`handoff/START_HERE.md`](handoff/START_HERE.md)
- Supplemental Requirements: [`docs/requirements/REQUIREMENTS_SUPPLEMENT_G0.md`](docs/requirements/REQUIREMENTS_SUPPLEMENT_G0.md)
- Resource Budget: [`docs/requirements/RESOURCE_BUDGET.md`](docs/requirements/RESOURCE_BUDGET.md)
- Anki Compatibility Matrix: [`docs/compatibility/ANKI_COMPATIBILITY_MATRIX.md`](docs/compatibility/ANKI_COMPATIBILITY_MATRIX.md)
- Compatibility Corpus Screenshots: [`docs/screenshots/g3_compat_corpus/`](docs/screenshots/g3_compat_corpus/)
- Public Security Audit: [`docs/governance/PUBLIC_REPO_SECURITY_AUDIT.md`](docs/governance/PUBLIC_REPO_SECURITY_AUDIT.md)
- Architecture Decision Records: [`docs/adr/`](docs/adr/)

## Licensing
Licensed under the **GNU Affero General Public License v3.0 or later (AGPL-3.0-or-later)**. See [`LICENSE`](LICENSE) and [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).

## Interactive Browser Preview (IRL ~4.0" Physical Size + HWiNFO Telemetry)
Run the real unified `StudyApp` locally on `127.0.0.1` and open it in any desktop browser to test cards at approximate R36 Ultra X physical screen size (`3.20" × 2.40"`) with a live HWiNFO/Task-Manager-style native process telemetry HUD and CSV/JSON logger:

```bash
# On NAS (or locally) inside the dev container, then forward port 8765 via: ssh -L 8765:127.0.0.1:8765 nas
./infra/dev/run_dev.sh bash -c "cd /workspace/repo && /workspace/artifacts/cache/ws_target/release/ultrax-launcher --web-preview 8765 /tmp/ultrax_web_demo --seed-demo"
# Open http://127.0.0.1:8765/ in your browser
```
