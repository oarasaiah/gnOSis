# Agent Workstreams, Dependency Graph, and Validation Gates

## Validation Gates (`G0`–`G6`)
| Gate | Name | Status | Exit Criteria |
|---|---|---|---|
| **G0** | Scope & Permissions | `IN_PROGRESS` | Owner answers `Q-G0-001`–`Q-G0-009` recorded, scope & provisional targets (`R18`–`R20`) ratified, NAS tooling/storage policy approved, critical review (`CR-01`–`CR-10`) resolved. |
| **G1** | Pre-Arrival Research & Testbench | `PREP_PROVISIONAL` | Upstream `arkos4clone` & `anki` pinned with hashes, DTB/firmware analyzed offline, NAS cross-build & ARM64 QEMU VM reproducible (`T02`), synthetic fixtures ready. |
| **G2** | Vertical Slice (Host + ARM64 VM) | `BLOCKED (G0, G1)` | Launcher -> deck -> question -> reveal -> grade -> durable commit -> restart -> sandbox sync (`T03`, `T04`, `T05`, `T06`), benchmark baseline recorded. |
| **G3** | Pre-Flash Readiness | `BLOCKED (G2, HW)` | Candidate image built with SHA-256/partition manifest, secret/license scan clean (`T13`), recovery runbook ready, physical unit identified, owner authorizes removable-media write. |
| **G4** | Device Bring-Up | `BLOCKED (G3, HW)` | Read-only stock inventory & verified stock SD backup (`T01`), candidate boots on spare SD, input/display/audio/Wi-Fi/charge/suspend verified (`T09`, `T10`), rollback proven. |
| **G5** | Optimization & Fault Testing | `BLOCKED (G4)` | Actual-device correctness, memory/swap (`T07`, `T08`), latency/power (`T12`), soak/fault injection (`T11`), zero unresolved critical defects. |
| **G6** | Release Candidate & Signoff | `BLOCKED (G5)` | Independent validator clean rebuild & retest (`T15`, `T16`), owner signoff, private annotated tag, rollback kit and field-test plan delivered. |

## Dependency DAG
```text
[G0: Owner Answers & Scope Approval]
   ├──> [ISS-003: NAS Toolchain & ARM64 VM (infra)] ──> [G1 Complete]
   ├──> [ISS-004: Upstream Firmware & DTB Audit (firmware)] (provisional prep running now)
   ├──> [ISS-005: Anki rslib Pin & Build Spike (anki)] (provisional prep running now)
   └──> [ISS-006: Owner Template Inventory & Renderer Design (ui)]
            │
            ▼
      [G2: Vertical Slice + Differential Oracle + Sync Sandbox]
            │
            ├── (Physical R36 Ultra X Arrival + Spare SD) ──> [G3: Pre-Flash]
            │                                                     │
            ▼                                                     ▼
      [G4: Device Bring-Up & Rollback] ──> [G5: Tuning & Soak] ──> [G6: Validator & Release]
```
