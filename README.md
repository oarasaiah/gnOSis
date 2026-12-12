# R36 Ultra X Study Platform — Phase 1

Native, offline-first, resource-efficient Anki study appliance for the unmodified R36 Ultra X handheld.
Baseline specification: [`handoff/START_HERE.md`](handoff/START_HERE.md) (Rev 1.0, 2026-12-12).

## Current Status
- **Active Gate**: `G0` (Scope, permissions, NAS policy & critical review — awaiting owner answers)
- **Parallel Safe Prep**: `G1-prep` (provisional read-only upstream pinning and static inspection)
- **Blocked Gates**: `G2`–`G6` (blocked on G0 answers, NAS toolchain approval, and physical hardware arrival)

## NAS Workspace Layout (`/home/omkar/Development_Projects/r36-ultra-x`, symlinked at `~/r36-ultra-x`)
- `repo/` — Private Git repository (specs, code, ledger, traceability, manifests, scripts)
- `incoming/` — Original handoff archive (`R36_Ultra_X_Phase1_Handoff.zip`, SHA-256 verified)
- `upstream/` — Read-only upstream mirrors (`arkos4clone`, `anki`) outside Git
- `artifacts/` — Access-controlled (`0700`) artifact store (`raw_logs/`, `images/`, `vm/`, `backups/`, `benchmarks/`)

## Key Documents
- [`handoff/START_HERE.md`](handoff/START_HERE.md) — Verbatim baseline handoff specification
- [`AGENTS.md`](AGENTS.md) — 8-role agent workstream charter and validation rules
- [`docs/reviews/HANDOFF_CRITICAL_REVIEW.md`](docs/reviews/HANDOFF_CRITICAL_REVIEW.md) — Critical audit of handoff Rev 1.0 (`CR-01`–`CR-10`)
- [`docs/requirements/TRACEABILITY.tsv`](docs/requirements/TRACEABILITY.tsv) — Requirements `R01`–`R20` traceability matrix
- [`docs/requirements/WORKSTREAMS.md`](docs/requirements/WORKSTREAMS.md) — Agent workstreams, dependency DAG, and Gates `G0`–`G6`
- [`ledger/issues/ISSUES.tsv`](ledger/issues/ISSUES.tsv) — Issue backlog (`ISS-001`–`ISS-020`)
- [`ledger/questions/`](ledger/questions/) — Open G0 owner questions (`Q-G0-001`–`Q-G0-009`)

## Safety & Verification Invariants
1. No silent scope changes or unratified threshold reductions (`R17`).
2. No NAS host package/config/firewall/user changes without explicit owner approval (`OPERATIONS.md`).
3. No destructive disk/SD writes, internal flash writes, or production AnkiWeb sync without explicit owner authorization (`R01`, `R11`, `R13`).
4. Run `./scripts/verify_handoff.sh` and `python3 scripts/validate_ledger.py` before every commit.
