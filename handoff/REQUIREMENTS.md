# Scope and requirements
M = mandatory; P = proposed target pending owner approval; F = future, not Phase 1. All M items must be traced to tests or inspection. Ask rather than silently resolving ambiguities.

| ID | Class | Requirement |
|---|---|---|
| R01 | M | Unmodified R36 Ultra X, preserve stock boot/media and return eligibility; no teardown, soldering, battery changes or internal flash writes. |
| R02 | M | Native Rust launcher and Anki review frontend; no conventional browser, Chromium or full desktop in production baseline. Reuse official Rust backend when feasible; any exception requires approval. |
| R03 | M | Offline deck selection, due counts, question/answer, four grades, durable review history, restart/resume, local media and explicit sync status. |
| R04 | M | Scheduling, FSRS, collection schema and AnkiWeb sync compatible with pinned upstream; never invent scheduling or modify DB directly behind backend. |
| R05 | M | Actual owner card-template compatibility inventory; no silent omission of HTML/CSS, math, cloze, image occlusion, audio or unsupported JS. Owner approves limitations before release. |
| R06 | M | Bounded caches, allocation limits, on-demand decoding, measured RAM and swap behavior, graceful resource pressure handling. |
| R07 | M | Event-driven UI, idle CPU minimization, safe backlight/suspend controls and evidence-based power optimization. |
| R08 | M | Remappable physical inputs; candidate rear four grades and front reveal/Fn; verify independent events and ergonomics; retain navigation/recovery controls. |
| R09 | M | NAS-based isolated development, native tests and constrained ARM64 VM; no dependency on laptop uptime. |
| R10 | M | Pin sources, reproducible build scripts, firmware provenance, private Git history, detailed ledger and independently reviewed evidence. |
| R11 | M | Safe bootable removable-media image, integrity manifest, rollback and recovery drill. |
| R12 | M | Actual-device tests, fault injection on disposable data, performance tuning, owner signoff before field use. |
| R13 | M | Security: no embedded secrets, least privilege, authenticated networking, private data excluded from repo and public artifacts. |
| R14 | M | Architecture permits future notebook, slides, transcripts, audio, question banks and NAS streaming without requiring their full implementation now. |
| R15 | M | Document network/Wi-Fi/Tailscale feasibility and offline behavior; actual NAS streaming and NotebookLM integration deferred unless owner explicitly changes scope. |
| R16 | M | Licensing and distribution review; private until explicit public-release authorization. |
| R17 | M | Ask owner for unresolved requirements, permissions and tradeoffs; no invented facts or unapproved scope changes. |
| R18 | P | Normal review working set <=350 MiB total non-reclaimable/active estimate; application PSS <=150 MiB; idle OS <=150 MiB. Define metrics precisely before ratification. |
| R19 | P | Text transition p95 <=100 ms, image p95 <=300 ms, idle CPU <2% of one core, cold boot <=20 s; targets not guarantees. |
| R20 | P | 1000 scripted reviews, 100 suspend/resume cycles, 20 cold boots, 8-hour idle and 4-hour mixed review soak, no unexplained crash or corruption. |

## Scope boundaries
Phase 1 includes pre-arrival research, simulation, build, stock characterization, removable-media deployment, physical testing and tuning, release candidate and field-test plan. Basic settings, sync, media and accessibility are required for review; full desktop editing, add-ons, arbitrary JS and every exotic template are not assumed mandatory: owner decides after inventory. No new AI generation, NotebookLM sync, PDF/slide viewer or lecture streaming implementation unless approved. Provide interfaces and a future design note only. No hardware teardown content required. Do not claim perfect consumer NotebookLM sync: API access and export fidelity are unresolved. Offline AI generation comparable to cloud models is not a Phase 1 goal.
