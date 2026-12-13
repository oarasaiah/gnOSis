# Phase 1 — 5-Tier Requirement Classification (Gate G3 Readiness)

Maps every baseline (`R01`–`R20`) and supplemental (`R21`–`R27`) requirement into the 5 owner-defined release tiers.

## Tier 1: Required Before Development-Card Flashing (Gate G3)
- `R09` (NAS containerized dev & ARM64 VM): **Verified** (`ACT-000005`, `EXP-000013`, `EXP-000023`).
- `R10` (Private Git, ledger, provenance, reproducible builds): **Verified** (`ACT-000001`–`ACT-000007`, `verify_handoff.sh`, `validate_ledger.py`).
- `R11` (Bootable removable-media recipe, manifest, recovery runbook): **Runbook Ready** (`ARRIVAL_AND_RECOVERY_RUNBOOK.md`, `OWNER_ARRIVAL_CHECKLIST.md`); final image recipe gated on stock DTB/partition characterization.
- `R13` (Security baseline: no embedded secrets, least privilege, TLS): **Verified** (secret scans clean, `rustls`, Ed25519 OTA).
- `R17` (Owner scope/permissions & zero silent assumptions): **Passed** (`phase1-g0`).

## Tier 2: Required During Physical Bring-Up (Gate G4)
- `R01` (Unmodified hardware, stock 128 GB backup & verified rollback drill `T01`): **Blocked on delivery**.
- `R08` (Verify 4 rear buttons & front controls via `evtest`, configurable `InputMapper` `T09`): **Software ready, HW verification pending**.
- `R15` (Physical `rk915` Wi-Fi, on-demand Tailscale + NAS connectivity, configurable power profiles `T17`): **Pre-arrival Tailscale audit in G3; HW pending**.
- `R22` (OTA transactional slots & rollback verified on actual storage/bootloader `T18`): **`FsOtaInstaller` verified (`EXP-000020`, `EXP-000025`); partition layout pending HW**.

## Tier 3: Required Before Daily Study Use (Gate G5)
- `R02`, `R03`, `R04`, `R05` (Native Rust study app, full Anki `26.11` FSRS/undo/flag/suspend/bury, `cosmic-text`/HTML/CSS/SVG+Canvas IO compatibility, `libjpeg-turbo` scaled JPEG): **Core backend/UI/streaming PNG verified; full typography & Canvas IO integration in progress**.
- `R06`, `R07`, `R18`, `R19`, `R20`, `R23`, `R26`, `R27` (Bounded memory/zRAM/swap, power/thermal, 10k soak, power-loss & offline clock protection): **Pre-HW baselines verified (`EXP-000009`–`EXP-000016`); physical-device soak/tuning pending**.

## Tier 4: Required Before Phase 1 Release (Gate G6)
- `R12` (Actual-device tests, fault injection, owner signoff): **Pending G4/G5**.
- `R16` (Comprehensive AGPL-3.0-or-later & dependency/redistribution audit, SBOM): **In progress; repo remains private**.
- `R21` (5-year maintainability, migration docs, independent validator clean rebuild `T15`/`T16`): **In progress**.

## Tier 5: Explicitly Deferred Beyond Phase 1 (`F`)
- `R14`, `R24`, `R25` (Full implementations of NotebookLM sync, PDF/slide viewer, lecture streaming, other R36 models — **architectural traits & shared cache/profile boundaries are ALREADY built in Phase 1**).
- Physical enclosure modifications, custom mechanical switches, battery replacement, full card authoring/editing, general desktop add-ons.
