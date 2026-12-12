# High-resolution engineering ledger
Append-only logical history in Git; corrections are new entries referencing prior ID. One entry per meaningful action/experiment/decision, not just daily summary. UTC ISO-8601 timestamps; local timezone optional. Redact secrets before commit; raw private logs in NAS artifact store with access control. Never fabricate a result.

```yaml
id: EXP-000001
kind: experiment # action, decision, question, incident, review, release
started_utc: null
ended_utc: null
agent: null
issue: null
requirements: [R06]
gate: G2
hypothesis: null
prior_entries: []
source_refs: []
commit_before: null
commit_after: null
branch: null
environment:
  host_alias: null
  architecture: null
  vm_config_hash: null
  kernel: null
  firmware_hash: null
  toolchain: null
  fixture_hash: null
  resource_limits: null
commands: []
expected: null
actual: null
metrics: []
artifacts: [] # path, sha256, size, access classification
status: planned # running, passed, failed, blocked, superseded
failure_analysis: null
alternatives: []
decision_and_rationale: null
owner_approval_ref: null
rollback: null
next_actions: []
reviewer: null
review_status: pending
```

ADR template: ID, context, constraints, alternatives (including do nothing), evidence IDs, decision, rationale, consequences, rollback, owner approval if required, supersedes. Question log: ID, exact question, reason, blocked requirements, answer verbatim or approved summary, date, decision. Incident log: symptoms, impact, containment, evidence, root cause, fix, regression test, recovery, owner notification. Release manifest: tag, commits, upstream pins, image hashes, build recipe, test IDs, known defects, supported fingerprint, reviewer, approval. Daily checkpoint: completed IDs, failed/blocked IDs, next actions, owner questions, artifact links. Keep machine-readable CSV/JSONL benchmark rows with units, sample count, run IDs and environment; no overwriting prior data.
