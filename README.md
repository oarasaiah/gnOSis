# R36 Ultra X Study OS — Phase 1

Native, offline-first, resource-efficient Anki study appliance for the unmodified R36 Ultra X handheld (designed for a 5+ year useful lifespan and future R36 portability).
Baseline specification: [`handoff/START_HERE.md`](handoff/START_HERE.md) (Rev 1.0, verbatim).
G0 Supplemental Specification: [`docs/requirements/REQUIREMENTS_SUPPLEMENT_G0.md`](docs/requirements/REQUIREMENTS_SUPPLEMENT_G0.md).

## Current Status
- **Gate G0**: `PASSED` (tagged `phase1-g0`)
- **Active Gate**: `G1` (Dockerized NAS toolchain, 4.4 vs 5.10 DTB audit, Anki `26.11` `rslib` build spike, ARM64 QEMU VM, synthetic fixtures)
- **Private Remote**: `oarasaiah/r36-ultra-x-study-os` (strictly private until explicit public-release authorization)

## Two-Tier NAS Storage Layout
- **NVMe SSD** (`/home/omkar/Development_Projects/r36-ultra-x`, symlinked at `~/r36-ultra-x`): `repo/`, `incoming/`, `upstream/`, `artifacts/` (`0700`, Cargo caches, thin VMs, active logs)
- **RAID6 Archive** (`/mnt/nas/r36-ultra-x-archive`, symlinked at `~/r36-ultra-x/archive`): `stock_backups/`, `release_images/`, `benchmarks/`, `long_term/`

## Verification
```bash
./scripts/verify_handoff.sh
python3 scripts/validate_ledger.py
```
