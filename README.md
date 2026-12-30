<p align="center">
  <img src="assets/branding/gnosis_logo.png" alt="gnOSis logo" width="160" />
</p>

<h1 align="center">gnOSis</h1>
<p align="center"><strong>General Noetic Operating System for Independent Study</strong><br/>by <a href="https://github.com/oarasaiah">oarasaiah</a></p>

gnOSis is an offline-first study environment written in Rust for Linux handhelds and single-board computers. The reference device is an R36 Ultra X with a 1024×768 display and 1 GiB of RAM. Other ARM64 and x86_64 devices are portability targets. Support depends on display, input, audio and power drivers.

> **Developer preview · Shared alpha on hold.** The review branch contains work under test. Keep a separate backup of your study data before experimenting.

## Handheld checkpoint · 30 December 2026

One R36 is running [`0.2.0-review.76cd2ae`](https://github.com/oarasaiah/gnOSis/commit/76cd2ae1ec82c5ab9c0062617864009d9c78e9f8) in slot B. The launcher restarted without rebooting Linux. The running binary matched the tested ARM64 build. The collection passed its integrity check, and note, card and review counts were unchanged. The previous review build and alpha.3 are recoverable.

| Area | Verified at this checkpoint |
|---|---|
| Home | The clock and battery reading updated without a button press. |
| Quick Controls | SELECT opened the panel. Both brightness hints fit at native resolution with Large text. Render checks covered all seven rows. |
| YouTube | A on empty Downloads opened Search. B cancelled the keyboard. A second B returned to the same Home tile. No query was submitted. |
| Automated checks | 200 workspace tests and 144 overlapping desktop preview tests passed. The ARM64 build passed ABI checks and a four-grade test with backward-clock protection on a disposable collection. |

The device checks used injected Linux gamepad events and framebuffer captures. Physical button feel, reading comfort, audible playback, battery life and recovery after an interrupted update still need verification.

**Known playback issue.** YouTube picture and sound can freeze after playback starts. A spoken-video diagnostic on the previous build stalled for at least 8.2 seconds despite buffered video. The new 60-second timeout covers search, feeds and stream lookup only. Playback reliability remains a release blocker.

See the [handheld controls and verification guide](docs/handheld-recovery.md) and [review record](ledger/reviews/REV-000016.yaml) for test scope and remaining checks.

---

## Core Features

### Features under test
- **Native Rust UI & Branding**: Boots via an animated `gnOSis` splash screen directly into Home, rendering straight to `/dev/fb0` with zero WebKit/Chromium/Qt/Electron overhead (`Atkinson Hyperlegible Next` + DejaVu fallback, Warm Paper / Charcoal themes, **7 selectable accent colors** across Light & Dark modes).
- **Anki (`26.11` `rslib` + FSRS)**: Official Anki backend with FSRS scheduling, hierarchical deck tree, Cloze/CSS/table/SVG/Canvas card rendering, `.apkg` import, AnkiWeb sync client (`ultrax-sync`), dual-stick image zoom & pan, and pre-reveal grading protection.
- **PDF Lecture Slides**: Native `poppler-utils` renderer with background page prefetch, input coalescing, instant in-RAM smooth joystick zoom & pan, rear-button fractional jumps (`L1`/`L2`/`R2`/`R1` → 0% / 33% / 67% / 100%), night invert, 2.6s auto-hiding HUD, and automatic last-page resume.
- **iOS-Style Grouped Settings & Quick Controls**: Live `SELECT` Control Center (brightness with perceptual gamma curve, volume synced with hardware rocker + floating HUD, separate Speaker vs AUX output routing, theme, Wi-Fi, Home, Power), shared gamepad On-Screen Keyboard (OSK), Wi-Fi scan/join + DHCP, Storage breakdown, permanent lifetime Battery Health & cycle logger, Timezone & auto NTP sync, and Developer Diagnostics ("Stats for Nerds").
- **Files Manager**: Sandboxed `/data/study/` browser (Decks, Slides, Lectures, Videos, Notebooks, Inbox) with Copy/Cut/Paste, Rename, New Folder, Delete, cursor-stack restoration, and return-to-caller navigation.
- **Offline Reliability & Reproducible Images**: Monotonic-anchored clock protection, rootless 3-partition MBR microSD image builder (`firmware/recipes/build_sbc_image.sh`), independent verifier (`scripts/verify_sbc_image.sh`), and desktop browser preview (`--web-preview`).

### In Progress & Planned
- **Lecture Recordings & Synced Transcripts**: Audio/video playback with Canvas/Kaltura JSON→SRT interactive transcripts and background audio handoff.
- **Standalone YouTube**: The optional five-tab interface uses local `yt-dlp` and `mpv` tools for search, streaming and downloads. Signed-in feeds and sustained playback need further testing.
- **NotebookLM Offline & Quizlet**: Offline study guides, flashcards, quizzes, and Audio Overview playback.
- **Wireless Transfers**: Tailscale / Taildrop and LocalSend into `/data/study/Inbox`.
- **Clean Option B Kernel & A/B OTA**: Custom RK3326 kernel (`CONFIG_FRAMEBUFFER_CONSOLE=y`, `CONFIG_PSTORE_RAM=y`) and verified A/B slot installation.

---

## Quick Start

Development and cross-compilation run inside reproducible Docker containers (`infra/dev/`), with pinned upstream Anki `rslib` checked out alongside the repo in `../upstream/anki`.

```bash
# Run workspace unit tests (offline)
./infra/dev/run_dev.sh bash -lc "cargo test --workspace --offline"

# Cross-compile ARM64 release binary (Debian Bookworm sysroot, GLIBC <= 2.35) & verify ABI
./infra/dev/run_bookworm_arm64.sh bash -c "cd /workspace/repo && cargo build --release --offline --target aarch64-unknown-linux-gnu -p ultrax-launcher"
./infra/dev/run_dev.sh bash scripts/check_arm64_abi.sh

# Launch localhost interactive browser preview
./infra/dev/run_dev.sh bash -c "target/release/ultrax-launcher --web-preview 8765 /tmp/ultrax_web_demo --seed-demo"
```

---

## Architecture & Documentation

- [Anki Compatibility Matrix](docs/compatibility/ANKI_COMPATIBILITY_MATRIX.md)
- [Resource Budget](docs/requirements/RESOURCE_BUDGET.md)
- [Architecture Decision Records](docs/adr/)
- [Hardware Arrival & Recovery Runbook](docs/runbooks/ARRIVAL_AND_RECOVERY_RUNBOOK.md)
- [Original Phase 1 Specification (immutable)](handoff/START_HERE.md)

### Licensing
Currently licensed under **GNU AGPL-3.0-or-later** (see [`LICENSE`](LICENSE) and [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md)).


### Anki Sync & Desktop-Class Deck Options

- **Online Universal Sync (AnkiWeb)**: Sign in once under **Settings → Anki & Study** (stores only the session `hkey` with `0600` permissions, never your plaintext password), then press `X` on the **Decks** screen anytime to sync reviews, FSRS memory states, Deck Options, and media bidirectionally. Diverged collections always prompt for explicit Download vs Upload.
- **Offline Direct-to-Laptop Sync (Zero Cloud / Zero NAS)**: Run `./scripts/gnosis_laptop_sync.sh` on any Linux/macOS laptop with Desktop Anki (native or Flatpak) to start Desktop Anki's built-in sync server locally, then select **USB-C Laptop (`10.66.0.2:8080`)** or your LAN IP under **Settings → Anki & Study → Sync server**.
- **Offline `.apkg` Import & Export**: Import `.apkg` decks from `/data/study/Inbox` or export full `.apkg` backups with scheduling and media to `/data/study/Exports`.
- **Full Desktop Anki Deck Options (`Y` on any deck)**: Daily Limits (preset, per-deck, today-only), FSRS-6 (enable, desired retention, max interval, historical retention, Easy Days, on-device parameter optimizer), Display Order, Burying & Lapses, Audio (`[sound:...]` pure-Rust playback via `symphonia` → ALSA), Timers & Auto-Advance, and Presets.
