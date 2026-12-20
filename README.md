# R36 Ultra X Study OS

A dedicated, distraction-free, offline-first study OS built in Rust for affordable Linux handhelds and single-board computers (**1 GiB+ RAM**, ARM64 / x86_64). Built first for the **R36 Ultra X** handheld (4.5" 1024×768 IPS, 1 GiB RAM, 4 rear buttons, Wi-Fi) and designed to generalize across Linux SBCs.

*Active early development — not yet ready for general end-user installation.*

---

## Features & Status

### Available Now (Core Study OS)
- **Anki Flashcards**: Powered by Anki's official scheduling engine (FSRS), with full offline reviews, deck switching, undo, flags, suspend/bury, study stats, and Anki sync support.
- **Native StudyOS UI & Rich Card Display**: Light (*Warm Paper*) and Dark (*Low-Glare Charcoal*) themes, Atkinson Hyperlegible Next typography (with DejaVu symbol fallback), 42 embedded SVG icons, Home / Deck Browser / Card Reviewer with real FSRS intervals / Action Sheet / Quick Switcher / Quick Controls / Study Stats / Settings, plus HTML/CSS styling, Cloze, SVG & Canvas Image Occlusion, hints, zoom/pan, and bounded-memory image decoding.
- **Handheld Display & Controls**: Direct Linux framebuffer display, gamepad and keyboard input with custom keymaps, and audio playback.
- **Power & System Telemetry**: Live battery, temperature, CPU, and memory monitoring, along with power profiles, brightness control, and hardware Wi-Fi/LED toggles.
- **Offline Reliability & Updates**: Clock protection for devices without a real-time clock, crash-safe database writes, signed A/B updates, and optional Tailscale networking.
- **Reproducible Bootable microSD Images**: Rootless, board-agnostic 3-partition MBR image builder (`firmware/recipes/build_sbc_image.sh`) and independent verifier (`scripts/verify_sbc_image.sh`) with A/B OTA slots, zram, and isolated `/data/study`.
- **Browser Preview**: Test the study interface and live resource monitor directly in a desktop web browser.

### In Progress
- **On-Device Sync & Hardware Bring-Up**: Full UI flows for Anki synchronization, media sync, and clock recovery, plus live testing on the physical R36 Ultra X.
- **Expanded Card Compatibility**: Broader CSS layout and complex deck template parity tested against desktop Anki.

### Planned Study Modules
- **PDF Lecture Slides**: Fast slide viewer with paging and zoom.
- **Lecture Recordings & Transcripts**: Audio and video playback with synced JSON transcripts and subtitles.
- **NotebookLM Offline**: Sync notebooks over Wi-Fi or USB for offline reading and Audio Overview playback.
- **YouTube**: Sign in, watch videos, and download videos for offline viewing.
- **Quizlet**: Study Quizlet sets alongside Anki decks.
- **Multitasking & Background Audio**: Switch between open study windows and keep lectures, podcasts, or videos playing in the background while reviewing flashcards or slides.

---

## Quick Start

Development and cross-compilation run inside reproducible Docker containers (`infra/dev/`), with pinned upstream Anki `rslib` checked out alongside the repo in `../upstream/anki`.

```bash
# Run workspace unit tests (offline)
./infra/dev/run_dev.sh cargo test --workspace --offline

# Build native release binary
./infra/dev/run_dev.sh cargo build --release --offline -p ultrax-launcher

# Cross-compile ARM64 release binary (Debian Bookworm sysroot, GLIBC <= 2.35) & verify ABI
./infra/dev/run_bookworm_arm64.sh cargo build --release --offline --target aarch64-unknown-linux-gnu -p ultrax-launcher
./infra/dev/run_dev.sh bash scripts/check_arm64_abi.sh

# Launch localhost interactive browser preview (IRL 4.5" physical-size scaler + live telemetry HUD)
./infra/dev/run_dev.sh bash -c "/workspace/artifacts/cache/ws_target/release/ultrax-launcher --web-preview 8765 /tmp/ultrax_web_demo --seed-demo"
# Open http://127.0.0.1:8765/

# Dry-run board-agnostic microSD image recipe (full build uses local stock backup + Debian ARM64 base)
./infra/dev/run_dev.sh bash firmware/recipes/build_sbc_image.sh --board r36-ultra-x --dry-run
```

---

## Architecture & Technical Details

### Workspace Crates

| Crate | Responsibility |
|---|---|
| `ultrax-launcher` | Unified `StudyApp` multi-activity shell, CLI, `--handheld`, `--interactive`, `--web-preview`, optional `--gui-preview` |
| `ultrax-anki-adapter` | Official Anki `26.11` `rslib` wrapper, `StudyClock`, `ClockGuard` gating, exact-card grading, stats |
| `ultrax-render` | `html5ever` DOM, `cssparser` styling, Cloze/conditionals, `resvg` SVG rasterization, sandboxed `rquickjs` Canvas 2D |
| `ultrax-ui` | Software `Framebuffer`, Linux `/dev/fb0` presenter, `cosmic-text` TrueType rendering, layout painting, PNG export |
| `ultrax-media` | Bounded-RAM PNG/JPEG/WebP/GIF/SVG decoding, atomic `DerivativeCache`, shared foreground/background `AudioEngine` |
| `ultrax-sync` | Official Anki sync protocol client & two-client verification harness |
| `ultrax-clock-guard` | Offline monotonic + revlog wall-clock integrity guard and recovery |
| `ultrax-storage` | Power-loss-safe `write_atomic_durable()` and marker-guarded `SafeDisposableDir` |
| `ultrax-ota` | Ed25519 manifest verification and persisted ping-pong A/B `FsOtaInstaller` |
| `ultrax-platform` | Board-agnostic `LinuxPlatform` detection, `SysfsPowerControl` (backlight/governor/LEDs/rfkill), Tailscale lifecycle |
| `ultrax-input` | Event-driven Linux `evdev` multiplexer, configurable keymaps, debounce, and pre-reveal grading protection |
| `ultrax-telemetry` | `/proc` & `/sys` memory, CPU, thermal, PMIC power, wakeup sampling & RAM-buffered JSONL logger |
| `ultrax-shared-study` | Shared bounded-memory byte-budget cache (`BoundedByteCache`) for cross-module reuse |

### Deep Documentation
- [Anki Compatibility Matrix](docs/compatibility/ANKI_COMPATIBILITY_MATRIX.md)
- [Resource Budget](docs/requirements/RESOURCE_BUDGET.md)
- [Architecture Decision Records](docs/adr/)
- [Hardware Arrival & Recovery Runbook](docs/runbooks/ARRIVAL_AND_RECOVERY_RUNBOOK.md)
- [Original Phase 1 Specification (immutable)](handoff/START_HERE.md)

### Licensing
Currently licensed under **GNU AGPL-3.0-or-later** (see [`LICENSE`](LICENSE) and [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md)).
