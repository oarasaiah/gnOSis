<p align="center">
  <img src="assets/branding/gnosis_logo.png" alt="gnOSis logo" width="160" />
</p>

<h1 align="center">gnOSis</h1>
<p align="center"><strong>General Noetic Operating System for Independent Study</strong><br/>by <a href="https://github.com/oarasaiah">oarasaiah</a></p>

A standalone, distraction-free, offline-first study operating system written in native Rust for any Linux single-board computer or handheld with **>= 1 GiB RAM** (ARM64 / x86_64). Designed around the **R36 Ultra X** (`1024×768` 4:3 IPS, RK3326, 1 GiB RAM) as the reference handheld.

> **Status**: Active early development (not yet a general end-user release). Core native study apps, PDF slides, audio routing, Wi-Fi, and power telemetry are running live on physical R36 Ultra X hardware.

---

## Core Features

### Implemented & Running on Hardware
- **Native Rust UI & Branding**: Boots via an animated `gnOSis` splash screen directly into Home, rendering straight to `/dev/fb0` with zero WebKit/Chromium/Qt/Electron overhead (`Atkinson Hyperlegible Next` + DejaVu fallback, Warm Paper / Charcoal themes, **7 selectable accent colors** across Light & Dark modes).
- **Anki (`26.11` `rslib` + FSRS)**: Official Anki backend with FSRS scheduling, hierarchical deck tree, Cloze/CSS/table/SVG/Canvas card rendering, `.apkg` import, AnkiWeb sync client (`ultrax-sync`), dual-stick image zoom & pan, and pre-reveal grading protection.
- **PDF Lecture Slides**: Native `poppler-utils` renderer with background page prefetch, input coalescing, instant in-RAM smooth joystick zoom & pan, rear-button fractional jumps (`L1`/`L2`/`R2`/`R1` → 0% / 33% / 67% / 100%), night invert, 2.6s auto-hiding HUD, and automatic last-page resume.
- **iOS-Style Grouped Settings & Quick Controls**: Live `SELECT` Control Center (brightness with perceptual gamma curve, volume synced with hardware rocker + floating HUD, separate Speaker vs AUX output routing, theme, Wi-Fi, Home, Power), shared gamepad On-Screen Keyboard (OSK), Wi-Fi scan/join + DHCP, Storage breakdown, permanent lifetime Battery Health & cycle logger, Timezone & auto NTP sync, and Developer Diagnostics ("Stats for Nerds").
- **Files Manager**: Sandboxed `/data/study/` browser (Decks, Slides, Lectures, Videos, Notebooks, Inbox) with Copy/Cut/Paste, Rename, New Folder, Delete, cursor-stack restoration, and return-to-caller navigation.
- **Offline Reliability & Reproducible Images**: Monotonic-anchored clock protection, rootless 3-partition MBR microSD image builder (`firmware/recipes/build_sbc_image.sh`), independent verifier (`scripts/verify_sbc_image.sh`), and desktop browser preview (`--web-preview`).

### In Progress & Planned
- **Lecture Recordings & Synced Transcripts**: Audio/video playback with Canvas/Kaltura JSON→SRT interactive transcripts and background audio handoff.
- **Standalone YouTube**: Native 5-tab UI ready; integrating low-memory `rustypipe` + `yt-dlp` + `mpv` backend for sign-in, streaming, and offline downloads.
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
