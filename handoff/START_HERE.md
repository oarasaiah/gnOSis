# Ultra X study platform — Phase 1 engineering handoff
Revision 1.0 | 2026-12-12 | Owner: Omkar | Status: proposed specification, not implemented

## Mission and authority
Build a native, offline-first, exceptionally resource-efficient study appliance on the ordered R36 Ultra X. Deliver a recoverable, tested software release on the actual unmodified device, ready for extended real-world use. This is not a gaming firmware reskin or a conventional desktop installation. Optimize measured latency, energy and memory while preserving Anki correctness. Do not claim completion on VM evidence alone.

Read every file in this package before planning. `REQUIREMENTS.md` is the scope contract; `HARDWARE_FIRMWARE.md`, `IMPLEMENTATION.md`, `VALIDATION.md`, `OPERATIONS.md`, `SOURCES.md` and `TRACEABILITY.tsv` are normative supplements. `LEDGER_TEMPLATE.md` is the minimum evidence schema. `REVIEW.md` records the handoff audit. If documents conflict, stop and ask the owner. No implied permission to spend money, publish, modify physical hardware, overwrite disks, access private study data or use production credentials.

## Orchestrator first actions
1. Inventory the existing project and NAS access without changing host configuration. Ask the owner the questions in OPERATIONS.md; record answers and explicit scope approval. Do not assume unknown requirements. Safe, reversible research and synthetic tests may proceed in parallel if clearly labeled provisional.
2. Establish a private Git repository and evidence store on the NAS; commit this package verbatim as the baseline. Create requirement IDs, issues, worktrees and a dependency graph. Assign independent implementation and validation agents. Use NAS CPU, RAM and SSD for persistent builds, VM tests and logs; the current laptop is not a reliable always-on testbench.
3. Pin upstream firmware and Anki revisions; archive provenance and checksums. Analyze firmware offline, build generic ARM64 VM and native fast-test environment. Do not wait for delivery to start these tasks.
4. Implement minimal vertical slice: launcher -> deck -> question -> reveal -> grade -> durable review -> restart -> sync test. Benchmark before optimizing. Preserve official scheduling and sync semantics.
5. Progress through gates G0–G6 in VALIDATION.md. On arrival, preserve stock media and characterize actual hardware before selecting a flash image. Require owner approval before destructive writes or production sync. Deliver an image, build recipe, rollback kit, evidence and user instructions.

## Agent roles
Orchestrator owns scope, questions, gate decisions, integration and status. Firmware agent owns boot chain, DTB, rootfs, drivers and recovery. Infrastructure agent owns NAS isolation, VM and CI. Anki agent owns upstream adapter and differential correctness. UI agent owns rendering, controls and accessibility. Performance agent owns memory/I/O/power experiments. Security/release agent owns threat model, licensing, reproducibility and distribution. Independent validator reproduces tests, audits evidence and can veto release. Documentation is everyone's responsibility; no agent may silently change scope or acceptance thresholds.

## Definition of done
All mandatory requirements have evidence, no unresolved critical defects, owner accepts measured tradeoffs, original firmware recoverable, candidate image boots and reviews offline on actual hardware, synchronization and recovery proven on disposable data then owner-authorized data, performance and power characterized, release tagged privately with known limitations. Long-term field testing begins after this gate; it is not claimed complete. Future enclosure, buttons and battery are explicitly excluded.
