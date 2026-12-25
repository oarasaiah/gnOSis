# Phase 1 — G0 Supplemental & Superseding Requirements

- **Effective Date (UTC)**: `2026-12-12T20:21:00Z`
- **Authority**: Owner G0 Response (`Q-G0-001`–`Q-G0-009`, `CR-01`–`CR-10` accepted)
- **Baseline**: Preserves [`handoff/REQUIREMENTS.md`](../../handoff/REQUIREMENTS.md) verbatim; items below supplement or supersede baseline clauses where noted.

## Superseding / Expanded Baseline Requirements
- **R03 (Expanded)**: Mandatory Phase 1 Anki functionality includes deck selection/navigation, reviewing, reveal, 4 grades, official scheduling + FSRS, Anki sync, **study statistics**, **undoing reviews**, **flagging cards**, **suspending & burying cards**, basic settings, offline operation, reliable lazy-loaded media rendering/playback (evaluating PNG, JPEG, WebP, GIF, SVG; MP3, Opus, Ogg Vorbis, WAV, AAC), and collection integrity checking & recovery. Full authoring/editing and general add-ons remain deferred without architectural barriers.
- **R15 (Superseded — Promoted to Phase 1 Implementation)**: **Tailscale MUST be implemented and validated on physical hardware during Phase 1** (not paper-only): kernel/OS compatibility, tailnet auth, authenticated NAS connectivity, representative file download/streaming tests, reconnect after interruption, credential protection, on-demand lifecycle, CPU/RAM/power overhead, and suspend/resume behavior. Includes **configurable power profiles** (battery-saving, balanced, external-power, optional performance, user-defined), on-demand Wi-Fi (inactive by default on battery), and hardware investigation of PMIC power-path/bypass/charge limits.
- **R18–R20 (Ratified as Initial Benchmarks + Formalized Metrics)**:
  - `R18` (Initial Benchmark): Total active system memory `<=350 MiB` (`MemTotal - MemAvailable` under defined representative workload), App PSS `<=150 MiB` (`smaps_rollup`), Idle OS `<=150 MiB`. Traceability corrected (`CR-08`): linked to `T07`, `T08`, `T10`.
  - `R19` (Initial Benchmark): Text transition `p95 <=100 ms`, Image transition `p95 <=300 ms` (evdev event timestamp -> DRM pageflip/frame commit), Idle CPU `<2%` of 1 core, Cold boot `<=20 s` (kernel start -> interactive frame). Traceability corrected (`CR-08`): linked to `T03`, `T05`, `T10`, `T11`, `T12`.
  - **Optimization Priority Order**: (1) Data integrity & scheduling correctness -> (2) Functional compatibility, stability & reliability -> (3) Energy efficiency & battery runtime -> (4) Responsiveness & latency -> (5) RAM/CPU/GPU efficiency -> (6) Storage efficiency & endurance -> (7) Maintainability & reproducibility.

## New Supplemental Mandatory Requirements (`R21`–`R27`)
| ID | Class | Requirement |
|---|---|---|
| **R21** | M | **Minimum 5-year useful lifespan design**: maintainability, reproducible builds, dependency migration strategy, storage endurance, battery preservation, security updates, backup/restore, evolving Anki compatibility, and clear documentation for future developers. |
| **R22** | M | **OTA updates & recovery in Phase 1**: versioned, cryptographically signed manifests for app/OS/(safe) kernel-firmware updates; private NAS distribution server (no public exposure); atomic/recoverable install & rollback preserving user data; interrupted download/power-loss recovery; explicit user opt-in (stable vs experimental); offline recovery path. |
| **R23** | M | **Unexpected power-loss protection & data integrity**: treat abrupt power loss as normal failure mode; protect Anki DB, review/scheduling/sync state, settings, system/update/backup metadata; define exact durable-commit boundary; test abrupt shutdowns on disposable fixtures only. |
| **R24** | M | **Hardware abstraction & future R36 portability**: separate board-specific boot/firmware/drivers/display/input/audio/power/network profiles from application logic via capability detection & hardware profiles; optimize for R36 Ultra X first without creating barriers to other R36 devices. |
| **R25** | M | **Future multipurpose study platform infrastructure**: shared rendering, input, storage, networking, caching, audio, and lifecycle interfaces for future NotebookLM, slides, recordings, transcripts, question banks, and NAS media — with zero idle resource allocation and no heavyweight frameworks added now. |
| **R26** | M | **Offline clock protection**: investigate actual RTC; persist trustworthy last-known timestamp; detect backward/suspicious clock jumps; separate monotonic vs wall-clock time; manual + NTP correction; timezone/DST correctness; refuse silent reviews against invalid timestamps; clear offline recovery workflow. |
| **R27** | M | **Extended automated reliability validation**: `>=10,000` automated synthetic review operations, extended memory-leak/growth testing, large-collection & media-heavy tests, interrupted sync/update & rollback tests, abrupt shutdown & SD I/O failure handling, repeated network/power transitions, and post-optimization regression suite. |

## Supplemental Validation Tests (`T17`–`T20`)
| Test | Coverage / Pass Condition |
|---|---|
| **T17** | Physical-device Tailscale + authenticated NAS connectivity, file download/streaming, reconnect, credential protection, on-demand Wi-Fi/Tailscale lifecycle, and configurable power profiles. |
| **T18** | OTA update manifest signature verification, private NAS distribution, atomic install, interrupted download/power-loss recovery, rollback preserving user data, and offline recovery. |
| **T19** | Offline clock protection (simulated RTC loss, backward jump, DST/timezone, manual/NTP recovery) and abrupt power-loss durability verification on disposable collections. |
| **T20** | Extended automated reliability suite (`>=10,000` synthetic reviews, leak/growth soak, large/media-heavy fixtures, SD I/O fault injection, post-optimization regression). |

## 2026-12-24 Scope Addendum (Volunteer Alpha Plan — Q1–Q12)
- **Authority**: Owner Alpha Engineering & Interaction Plan (`2026-12-24`, Revision 2, §01, §21). Preserves historical G0 requirements above verbatim.
- **R22 / T18 (Superseded Distribution)**: Signed public GitHub Releases (`oarasaiah/gnOSis`) supersede private NAS distribution. Boot-confirmed slot activation, quarantine of failed candidates, and offline signed recovery remain mandatory.
- **R15 / T17 (Split Core vs Optional Tailscale)**: Core Wi-Fi, connectivity, and power-profile qualification remain mandatory (`T17 core`). Tailscale peer transfers across LANs are an optional, default-off module (`T17 optional`) with zero idle daemon and no update dependency.
- **Control Language (Q2–Q3)**: Default R36 Ultra X mapping uses right `A` (`0x131`) = Confirm, bottom `B` (`0x130`) = Back, top `X` (`0x133`) = Undo, left `Y` (`0x134`) = Actions, `Select` = Quick Controls, `Start` = Switcher, `Fn` = Help. A future Xbox-style preset is reserved without applying it.
- **Standalone & Modularity (Q1, Q8–Q12)**: No normal workflow may require a phone. Optional modules stay quiet and unloaded when disabled. First friends' alpha prioritizes single-screen task switching, linked card-to-source jumps, and background audio; split-view is deferred pending physical panel legibility trials.
