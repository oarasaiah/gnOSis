# Anki 26.08.1 (Desktop) vs 26.11 (Pinned `rslib`) Interoperability Audit (`EXP-000014`)

- **Date (UTC)**: `2026-12-13`
- **Desktop Reference**: Flatpak `net.ankiweb.Anki` `26.08.1` (`schema_version = 18`)
- **Pinned Appliance Backend**: `ankitects/anki` tag `26.11` (`3bd44804`, `SCHEMA_MAX_VERSION = 18`, `fsrs = "6.6.2"`)

## Verified Findings
1. **Database Schema**: Both `26.08.1` and `26.11` operate on `SCHEMA_MAX_VERSION = 18` (`rslib/src/storage/upgrades/mod.rs:9`). No forward-incompatible schema migration is triggered on open.
2. **Scheduling & FSRS**: `26.11` uses `fsrs 6.6.2` (`rslib/src/scheduler/fsrs/`) with standard Anki v3 scheduler and revlog `id` (millisecond epoch) semantics; verified via official `Collection::update_deck_configs(..., fsrs: true)` and `Collection::answer_card(...)` in `EXP-000009`/`EXP-000010`.
3. **Collection Integrity & Safety**: Primary desktop collection is **never** touched during development. Before any production sync at Gate G5/G6, full two-way sync interoperability must be verified on a disposable AnkiWeb test account (`T06`) between desktop `26.08.1` and our `26.11` appliance build.
