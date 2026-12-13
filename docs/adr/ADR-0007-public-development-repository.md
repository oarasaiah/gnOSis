# ADR-0007: Public Development Repository Visibility

- **Status**: Accepted (2026-12-13)
- **Deciders**: Project Owner
- **Supersedes (visibility clause only)**: `ADR-0002` / `Q-G0-002` initial private-until-release visibility (historical records preserved verbatim)

## Decision
The repository `https://github.com/oarasaiah/r36-ultra-x-study-os` is now publicly visible as an **active, experimental development repository** under **GNU AGPL-3.0-or-later**.

## Guardrails
1. **Development != Release**: Public visibility does NOT indicate Phase 1 completion or physical-hardware validation. `README.md` must prominently state that the software is experimental and not ready for general end-user installation.
2. **History Integrity**: Historical ledger entries and commits are preserved verbatim; no force-pushing or history rewriting.
3. **Strict Secret & Data Boundary**: All credentials, deploy keys, OTA private signing keys, Tailscale auth keys, personal Anki collections, and stock SD backups remain strictly outside the repository.
