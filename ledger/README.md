# High-Resolution Engineering Ledger

Append-only logical history conforming to [`handoff/LEDGER_TEMPLATE.md`](../handoff/LEDGER_TEMPLATE.md).
Corrections are appended as new entries referencing `prior_entries`; never rewrite history to hide failures.

## Subdirectories & ID Prefixes
- `events/` — `ACT-NNNNNN.yaml` (engineering actions, setup, acquisitions)
- `experiments/` — `EXP-NNNNNN.yaml` (benchmarks, swap/power/render experiments)
- `decisions/` — `ADR-NNNN.yaml` (Architecture Decision Records)
- `questions/` — `Q-G<N>-NNN.yaml` (owner questions and verbatim/approved answers)
- `reviews/` — `REV-NNNNNN.yaml` (audits, handoff review, independent validator signoffs)
- `incidents/` — `INC-NNNNNN.yaml` (defects, hardware anomalies, recovery events)
- `checkpoints/` — `CHK-YYYY-MM-DD.yaml` (daily/milestone status checkpoints)
- `benchmarks/` — machine-readable `.csv`/`.jsonl` raw benchmark rows (append-only)
- `issues/` — `ISSUES.tsv` (workstream issue tracker)
