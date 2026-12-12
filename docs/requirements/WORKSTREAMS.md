# Agent Workstreams, Dependency Graph, and Validation Gates

## Validation Gates (`G0`–`G6`)
| Gate | Name | Status | Exit Criteria |
|---|---|---|---|
| **G0** | Scope & Permissions | `PASSED (2026-12-12)` | Owner answers `Q-G0-001`–`Q-G0-009` recorded, `CR-01`–`CR-10` accepted, `R21`–`R27` added, `ADR-0001`–`ADR-0003` logged, tagged `phase1-g0`. |
| **G1** | Pre-Arrival Research & Testbench | `IN_PROGRESS` | Docker dev container (`ultrax-dev:g1`, 4c/8g) built, 4.4 vs 5.10 DTBs decompiled/diffed, Anki `26.11` `rslib` build spike done, ARM64 QEMU VM reproducible (`T02`), synthetic fixtures + read-only inventory ready. |
| **G2** | Vertical Slice (Host + ARM64 VM) | `PENDING (G1)` | Launcher -> deck -> review -> 4 grades + stats/undo/flag/suspend -> offline clock guard (`R26`) -> durable commit (`R23`) -> sandbox sync (`T03`–`T06`, `T19`), hardware abstraction (`R24`). |
| **G3** | Pre-Flash Readiness | `BLOCKED (G2, HW)` | Candidate image + OTA update manifest (`R22`), SHA-256/partition manifest, secret/AGPL audit (`T13`), recovery runbook, physical unit identified, owner authorizes removable-media write. |
| **G4** | Device Bring-Up | `BLOCKED (G3, HW)` | Read-only stock inventory & verified 128 GB stock backup on RAID6 (`T01`), candidate boots on spare SD, inputs/display/audio/Wi-Fi/Tailscale/NAS/power profiles/OTA verified (`T09`, `T10`, `T17`, `T18`), rollback proven. |
| **G5** | Optimization & Fault Testing | `BLOCKED (G4)` | Actual-device correctness, aggressive memory/zRAM/swap (`T07`, `T08`), latency/power (`T12`), 10k synthetic soak + power-loss/SD fault injection (`T11`, `T19`, `T20`), zero critical defects. |
| **G6** | Release Candidate & Signoff | `BLOCKED (G5)` | Independent validator clean rebuild & retest (`T15`, `T16`), 5-year maintainability docs (`R21`), owner signoff, private annotated tag, rollback kit & field-test plan. |
