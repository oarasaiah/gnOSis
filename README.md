# R36 Ultra X Study OS

A dedicated, distraction-free, offline-first study OS built in Rust for affordable Linux handhelds and single-board computers (**1 GiB+ RAM**, ARM64 / x86_64). Built first for the **R36 Ultra X** handheld (4.5" 1024×768 IPS, 1 GiB RAM, 4 rear buttons, Wi-Fi) and designed to generalize across Linux SBCs.

*Active early development — not yet ready for general end-user installation.*

---

## Features & Status

### Verified Now (Native Software, QEMU ARM64 & Physical R36 Ultra X)
- **Live RK3326 Hardware Boot & USB-C Dev Workflow**: Boots in ~13s directly to the Home screen on `/dev/fb0` (`1024×768 @ 32 bpp`), using **`~17 MiB` app PSS** and **`~900+ MiB` free RAM** (`0 KiB` swap), with real `rk817` PMIC power telemetry (`~1.5 W` at 408 MHz), `rockchip-rk817` ALSA audio, `rk915` Wi-Fi, safe Power/Restart confirmation modal, and wired USB-C Gadget (`ACM` + `RNDIS` + opt-in key-only dev SSH on `10.66.0.1:22` for live hot-deploys).
- **Anki Flashcard Engine**: Powered by official Anki `26.11` `rslib` (FSRS), with on-device `.apkg` import (`--import-apkg` & Inbox import), offline reviews, deck tree navigation, undo, flags, suspend/bury, study stats, and CLI-tested local sync interoperability.
- **PDF Lecture Slides**: Native slide library & full-bleed `1024×768` reader (`poppler-utils` `pdftoppm`/`pdfinfo`, `~352 ms` render on 408 MHz RK3326), 16 MiB bounded LRU page cache, crisp vector zoom & pan, night-mode invert, and persistent last-viewed page (`slides_state.json`).
- **Phase 2 Design System, Grouped Settings & Files**: Light (*Warm Paper*) & Dark (*Low-Glare Charcoal*) themes, Atkinson Hyperlegible Next typography, **68 embedded SVG icons**, atomic persistent `settings.json`, iOS-style grouped Settings (Display, Wi-Fi scan/join + shared On-Screen Gamepad Keyboard, ALSA Audio, Storage breakdown, Battery Health history & sparkline, System with *"Stats for Nerds"* developer toggle), and user-oriented `/data/study/` Files manager (Copy/Cut/Paste/Rename/New Folder/Delete).
- **Offline Reliability & Reproducible Images**: Monotonic-anchored offline clock protection & recovery, 100% rootless metadata-preserving 3-partition MBR image builder (`firmware/recipes/build_sbc_image.sh`), independent verifier (`scripts/verify_sbc_image.sh`), and desktop browser preview (`--web-preview`).

### In Progress (Next Study Modules & Hardware Polish)
- **Lecture Recordings & Synced Transcripts**: Audio/video playback with Canvas/Kaltura JSON→SRT interactive transcripts and background audio handoff.
- **Standalone YouTube**: Low-memory native client (`rustypipe` + `yt-dlp` + `mpv`) with sign-in, offline downloads, and background audio.
- **Tailscale / Taildrop & LocalSend**: Wireless deck/slide/lecture transfer into `/data/study/Inbox`.
- **Clean Option B Kernel & Executable A/B OTA**: Custom RK3326 kernel (`CONFIG_FRAMEBUFFER_CONSOLE=y`, `CONFIG_PSTORE_RAM=y`) and verified A/B slot installation.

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
./infra/dev/run_dev.sh bash -c "target/release/ultrax-launcher --web-preview 8765 /tmp/ultrax_web_demo --seed-demo"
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
