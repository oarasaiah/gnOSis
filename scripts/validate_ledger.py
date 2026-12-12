#!/usr/bin/env python3
import pathlib, sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
REQUIRED_EVENT_KEYS = {"id", "kind", "started_utc", "agent", "requirements", "gate", "status"}
REQUIRED_Q_KEYS = {"id", "kind", "requirements", "gate", "exact_question", "status"}
REQUIRED_ADR_KEYS = {"id", "kind", "requirements", "gate", "title", "context", "decision", "rationale", "status"}

errors = []

for sub, req_keys in [
    ("ledger/events", REQUIRED_EVENT_KEYS),
    ("ledger/experiments", REQUIRED_EVENT_KEYS),
    ("ledger/reviews", REQUIRED_EVENT_KEYS),
    ("ledger/questions", REQUIRED_Q_KEYS),
    ("ledger/decisions", REQUIRED_ADR_KEYS),
]:
    d = ROOT / sub
    if not d.exists():
        errors.append(f"Missing directory: {sub}")
        continue
    for f in sorted(d.glob("*.yaml")):
        keys = set()
        for line in f.read_text(encoding="utf-8").splitlines():
            if line and not line.startswith(" ") and not line.startswith("#") and ":" in line:
                keys.add(line.split(":", 1)[0].strip())
        missing = req_keys - keys
        if missing:
            errors.append(f"{f.relative_to(ROOT)} missing keys: {sorted(missing)}")

trace = ROOT / "docs/requirements/TRACEABILITY.tsv"
if not trace.exists():
    errors.append("Missing docs/requirements/TRACEABILITY.tsv")
else:
    found = set()
    for line in trace.read_text(encoding="utf-8").splitlines()[1:]:
        if line.strip():
            found.add(line.split("\t")[0].strip())
    expected = {f"R{i:02d}" for i in range(1, 28)}
    missing_reqs = expected - found
    if missing_reqs:
        errors.append(f"TRACEABILITY.tsv missing requirements: {sorted(missing_reqs)}")

if errors:
    for e in errors:
        print("ERROR:", e, file=sys.stderr)
    sys.exit(1)

print("validate_ledger: ALL OK (R01-R27 + ADRs)")
