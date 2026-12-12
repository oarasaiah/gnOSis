# Anki Rendering, Media & Firmware Compatibility Matrix (Gate G2)

- **Updated (UTC)**: `2026-12-12`
- **Authority**: Owner G2 Authorization + Anonymized Inventory (`ACT-000006`)
- **Rule**: Explicitly distinguish **Fully Supported**, **Partially Supported**, and **Unsupported**. Never silently omit meaningful card content.

## 1. Prioritized Card & Template Compatibility Matrix

| Priority | Feature | Observed Prevalence | Target Status (Phase 1) | Current Status (G2) | Notes / Handheld Strategy |
|---:|---|---|---|---|---|
| 1 | **Cloze deletions (`{{cloze:}}`)** | 95% desktop / 99.99% AnKing V12 | Fully Supported | Backend Ready (`rslib`) | Native renderer parses cloze spans & active occlusion. |
| 2 | **SVG Image Occlusion** | 6 templates / 555 `.svg` refs | Fully Supported | Transform Math Ready | Preserve exact mask alignment across scale/zoom/pan/rotation. |
| 3 | **Canvas-dependent Image Occlusion** | 2 `<canvas>` tags | Fully / Partially Supported | Planned (G2) | Native overlay fallback when `<canvas>` is used for IO masks. |
| 4 | **HTML Tables (`<table>`)** | 78 desktop / 433 AnKing V12 | Fully Supported | Planned (G2) | Native table layout with horizontal scroll/zoom on 1024x768. |
| 5 | **CSS Styling & Layout** | Flex, Grid, `var(--...)`, `@media` | Partially / Fully Supported | Planned (G2) | Support core typography, box model, flex, vars; log unsupported rules. |
| 6 | **Collapsible Hints & Buttons** | 33 desktop / 23 AnKing `<button>` | Fully Supported | Planned (G2) | Native focusable hint/extra-field toggles without Chromium. |
| 7 | **Conditional Templates (`{{#F}}`)** | 14 desktop / 2 AnKing | Fully Supported | Backend Ready (`rslib`) | Evaluated natively by official Anki `rslib` template engine. |
| 8 | **Type-in-Answer (`{{type:}}`)** | 2 desktop templates | Partially Supported | Planned (G2) | Handheld UX: reveal-compare mode + optional on-screen/USB keyboard. |
| 9 | **Oversized Images & Unusual Filenames** | 45% >1024x768 (up to 8640x5227), `.php`/`.ashx` | Fully Supported | Magic-Byte + Math Ready | Retain originals lossless; scaled/viewport decode + zoom/pan; magic-byte sniff. |
| 10 | **Audio Playback** | 32 `.mp3` in AnKing V12 | Fully Supported | Sniffer Ready | Lazy decode (MP3/Opus/Vorbis/WAV/AAC), interrupt on flip, replay button. |
| 11 | **MathJax / LaTeX** | 0 desktop / 1 AnKing V12 | Partially Supported / Extensible | Planned (G2/G3) | Lower immediate priority, NOT removed; evaluate native TeX subset or pre-render. |
| 12 | **Arbitrary JS / Remote `http(s)`** | 30 remote refs in AnKing | Unsupported (Blocked by Default) | Policy Enforced | Block remote fetches & arbitrary JS; render explicit non-silent placeholder. |

## 2. Anki `26.08.1` (Desktop) vs `26.11` (Pinned `rslib`) Schema Compatibility
- **Verified**: `upstream/anki/rslib/src/storage/upgrades/mod.rs` defines `SCHEMA_MAX_VERSION = 18`, matching the desktop Flatpak Anki `26.08.1` collection (`schema_version = 18`).
- **Implication**: Zero forward-incompatible SQLite schema bump between `26.08.1` and `26.11`. Primary desktop collection is never touched during development; all tests use disposable synthetic collections.

## 3. Target Firmware Userspace & ABI Characterization (`arkos4clone` / `dArkOS4Clone`)
- **Display/Graphics**: KMS/DRM (`SDL_KMSDRM=ON`), `libmali` GBM/GLES (`mali.json`; Mesa LLVM Vulkan avoided due to ~3.6s startup overhead).
- **Audio**: ALSA (`alsactl`, `SDL_ALSA=ON`).
- **Init/Services**: `systemd` (`systemd-journald`, `rk817-calibrationd.service`).
- **ABI / `glibc` Risk**: Ubuntu 24.04 cross-toolchain (`ultrax-dev:g1`) links against `glibc 2.39`, emitting symbols up to `GLIBC_2.34`–`2.39`. Compatible with Debian 12 (`glibc 2.36`, if max <= 2.36) / Debian 13, but incompatible with older Ubuntu 19.10 (`glibc 2.30`) unless compiled against a matching sysroot or static `musl`. Verified explicitly in `EXP-000008`.
