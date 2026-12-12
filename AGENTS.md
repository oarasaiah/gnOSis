# Agent Roles, Workstreams, and Governance

Derived normatively from [`handoff/START_HERE.md`](handoff/START_HERE.md) and [`handoff/OPERATIONS.md`](handoff/OPERATIONS.md).

## Roles
1. **Orchestrator** (`orchestrator`): Owns scope, G0–G6 gate decisions, owner questions, issue DAG, integration, and checkpoints.
2. **Firmware Agent** (`firmware`): Owns boot chain, DTB/FDT analysis, kernel/rootfs evaluation, drivers, and recovery drills (`R01`, `R07`, `R11`).
3. **Infrastructure Agent** (`infra`): Owns NAS isolation, resource limits, cross-build toolchain, ARM64 QEMU VM, and CI (`R09`, `R10`).
4. **Anki Agent** (`anki`): Owns upstream `rslib` pinning, adapter/bridge evaluation, differential scheduling/sync oracle (`R03`, `R04`, `R05`).
5. **UI Agent** (`ui`): Owns native Rust launcher, card renderer, controls/input remapping, and accessibility (`R02`, `R05`, `R08`).
6. **Performance Agent** (`perf`): Owns memory budgets, cache bounds, zRAM/swap experiments, latency, and power characterization (`R06`, `R07`, `R18`, `R19`, `R20`).
7. **Security / Release Agent** (`secrel`): Owns threat model, secret scanning, AGPL/dependency licensing, SBOM, and release packaging (`R13`, `R15`, `R16`).
8. **Independent Validator** (`validator`): Zero-context reproduction of builds/tests, evidence audit, and release veto authority (`R10`, `R12`, `T15`, `T16`).

## Branch, Worktree, and Commit Rules
- Branch naming: `ws/<role>/<issue-id>-<short-slug>` (e.g., `ws/firmware/iss-004-dtb-audit`).
- Never force-push shared history; preserve failed experiments as ledger entries (`status: failed`) and branches/tags where useful.
- Reference requirement IDs (`R01`–`R20`) and gate (`G0`–`G6`) in commit messages.
- Append a ledger entry in `ledger/` for every meaningful action, experiment, decision, review, or incident.

## Hard Stop Conditions
Stop immediately and escalate to the owner on:
- Data loss or collection corruption
- Unsafe hardware behavior (abnormal heat, charge anomaly, boot loop, black screen)
- Unapproved destructive writes or NAS host changes
- Scope conflicts or unresolved critical defects
