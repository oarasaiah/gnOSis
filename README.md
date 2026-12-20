# R36 Ultra X Study OS

A lightweight, offline-first, native Rust study appliance OS designed for resource-constrained Linux single-board computers (**>= 1 GiB RAM**, ARM64 / x86_64), using the unmodified **R36 Ultra X** handheld (RK3326, 4.5" 1024×768 IPS, 1 GiB RAM, 4 rear buttons, Wi-Fi) as its first reference device.

*Active early development — not yet ready for general end-user installation.*

---

## Features & Roadmap

### Implemented Core
- **Official Anki Backend (`26.11` `rslib`)**: Native FSRS scheduling, durable SQLite WAL reviews, exact card-ID grading, verified undo, flags, suspend/bury, deck switching, and local two-client sync.
- **Bounded-RAM Media Engine**: Streaming row-by-row PNG decode, file-backed `libjpeg-turbo` scaled-IDCT JPEG decode, WebP/GIF/SVG support, bilinear viewport resampling, decompression-bomb guards, magic-byte sniffing, and an atomic bounded derivative cache.
- **Typography & Sandboxed Card Scripting**: Anti-aliased TrueType rendering (`cosmic-text` with bounded glyph cache), native SVG rasterization (`resvg`), and memory/time-capped QuickJS Canvas 2D sandboxing (`rquickjs`).
- **Offline Reliability & Updates**: Dual-source wall-clock protection (`ClockGuard`) for RTC-less cold boots, atomic power-loss-safe file writes, and Ed25519-signed ping-pong A/B OTA updates with isolated `/data/study`.
- **Board-Agnostic Linux Platform & Telemetry**: Dynamic sysfs/DT hardware detection (`LinuxPlatform`), continuous power/thermal/CPU/memory/wakeup telemetry (`SystemTelemetrySnapshot` + RAM-buffered JSONL logger), policy-driven Tailscale/network lifecycle, and a localhost interactive browser preview.

### Actively Building
- Full HTML/CSS DOM & stylesheet cascade (`html5ever` + `cssparser` + `taffy`), AnKing-class template/hint/Image Occlusion parity, and decoded-media caching in the UI loop.
- Native Linux handheld backends: DRM/KMS + `/dev/fb0` display presenter, `evdev` input loop, ALSA audio playback, and sysfs backlight/governor/LED power controls.
- Full on-device UI screens (Deck Select, Study Stats, Settings, Sync) and reproducible bootable microSD OS images.

### Planned Study Modules
- **PDF Lecture Slides**: Bounded-memory slide viewer with fast paging and zoom.
- **Lecture Audio/Video & JSON Transcripts**: Local playback with synchronized timestamped transcripts/subtitles (with or without video).
- **Offline NotebookLM**: Sync via Wi-Fi or USB when connected; offline notebook reading and Audio Overview podcast playback.
- **Low-Memory YouTube**: Sign-in, browsing, and offline downloads via `yt-dlp` with hardware-accelerated video playback.
- **Quizlet Support** and **Simultaneous / Swappable Windows** with a shared background audio mixer (e.g., listening to a lecture or podcast while reviewing Anki cards or following PDF slides within a 1 GiB RAM budget).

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
```

---

## Architecture & Technical Details

### Workspace Crates

| Crate | Responsibility |
|---|---|
| `ultrax-launcher` | Unified `StudyApp` controller, CLI, TTY mode, `--web-preview`, optional `--gui-preview` (`desktop-preview` feature) |
| `ultrax-anki-adapter` | Official Anki `26.11` `rslib` wrapper, `StudyClock`, `ClockGuard` gating, exact-card grading, stats |
| `ultrax-render` | HTML/CSS parsing, Cloze/conditionals, `resvg` SVG rasterization, sandboxed `rquickjs` Canvas 2D |
| `ultrax-ui` | Software `Framebuffer`, `cosmic-text` TrueType rendering, layout painting, PNG export |
| `ultrax-media` | Magic-byte sniffing, streaming PNG, file-backed `djpeg` scaled-IDCT, bilinear clamp, atomic `DerivativeCache` |
| `ultrax-sync` | Official Anki sync protocol client & two-client verification harness |
| `ultrax-clock-guard` | Offline monotonic + revlog wall-clock integrity guard and recovery |
| `ultrax-storage` | Power-loss-safe `write_atomic_durable()` and marker-guarded `SafeDisposableDir` |
| `ultrax-ota` | Ed25519 manifest verification and persisted ping-pong A/B `FsOtaInstaller` |
| `ultrax-platform` | Board-agnostic `LinuxPlatform` auto-detection, power profiles, and Tailscale/network lifecycle |
| `ultrax-input` | Configurable input abstraction with debounce and pre-reveal grading protection |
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
