# StudyOS — Phase 2 Master UI/UX Agent Handoff Pack

**Target Audience**: UI/UX Design Agent & Project Owner (`oarasaiah`)
**Project**: R36 Ultra X Study OS (working codename *StudyOS* — permanent brand name TBD; keep wordmark modular)
**Status**: Live on real physical R36 Ultra X hardware (Boot #3 verified, wired USB-C SSH active, ~17 MiB app PSS, ~902 MiB free RAM, ~1.5 W draw)

---

## 1. Where We Are Right Now (Real Hardware Baseline)

StudyOS is no longer a mockup or emulator-only prototype — it is **booting natively on the physical R36 Ultra X handheld** in ~13 seconds directly onto `/dev/fb0`, with working gamepad controls, real RK817 PMIC power telemetry, `rk915` Wi-Fi hardware, `rockchip-rk817` ALSA audio, and live USB-C hot-deploy.

### Physical Hardware & Rendering Constraints (Non-Negotiable)
- **Display**: 4.5" IPS, **`1024 × 768`** landscape (4:3, ~284 PPI), `32 bpp` software framebuffer (`/dev/fb0`).
- **Input**: **ZERO touchscreen.** 100% physical controls:
  - D-pad (Up / Down / Left / Right)
  - Face buttons: `A` (Confirm / Reveal), `B` (Back / Cancel), `X` (Undo / Secondary), `Y` (Actions / Context Menu)
  - Rear 4 buttons: `L2`, `L1`, `R1`, `R2` (Anki grades after reveal; page/seek/tab controls in other apps)
  - System buttons: `START` (Quick Switcher), `SELECT` (Quick Controls), `FN`, `Volume +/-`, `Power` (software-intercepted → Power/Restart confirmation modal). *(Note: Physical `Reset` button is hardwired silicon reset and cannot be intercepted by software.)*
- **Compute & Power Budget**:
  - 4× ARM Cortex-A35 locked at `408 MHz` (`powersave` governor) during normal study, 1 GiB RAM (~902 MiB free).
  - Pure CPU software framebuffer (`crates/ui`) with dirty-rect updates, SDF rounded rectangles, `cosmic-text` TrueType rendering (`Atkinson Hyperlegible Next` + `DejaVuSans.ttf` fallback), and `resvg` embedded SVG icons.
  - **NO WebKit, NO Chromium, NO GPU shaders, NO per-frame Gaussian blur, NO heavy 60 FPS animations.** Keep overlays single-pass translucent scrims (`bg.scrim`) and crisp static/minimal-motion transitions.

### Real-Hardware Lessons from Physical Boot #2 & #3
1. **Readability & Color**: Warm Paper (`#F8F6EF`) and Low-Glare Charcoal (`#212420`) look super sharp and comfortable on the 4.5" 284 PPI IPS panel.
2. **Focus Outline**: `3 px` felt slightly too thick on the 4.5" panel — trimmed to **`2.0 px` (`FOCUS_STROKE_PX = 2.0`)**, which feels much cleaner.
3. **Strict Row Clipping**: Long right-hand value labels in Settings / Quick Controls previously wrapped onto 2 lines and bled into adjacent rows. All list rows now enforce strict per-row vertical clipping and generous value widths — **every new screen must design for `Small (100%)`, `Default (115%)`, and `Large (130%)` text scales without 2-line collision.**
4. **Boot Default & Persistence**: The OS now boots directly onto the **Home screen** and persists user settings (`theme`, `text_scale`, `motion`, `brightness`, `volume`, `wifi`) atomically across reboots in `/data/study/settings.json`.

---

## 2. Current Design System Baseline

- **Tokens**: `assets/design/tokens.json` (Light *Warm Paper* & Dark *Low-Glare Charcoal* semantic tokens: `bg.canvas`, `bg.surface`, `bg.elevated`, `bg.scrim`, `border.subtle`, `focus.ring`, `focus.fill`, `accent.solid`, `text.primary/secondary/muted`, Anki grade/cloze/flag colors, status ok/warn/error).
- **Typography**: `Atkinson Hyperlegible Next` (primary) + `DejaVuSans.ttf` (Unicode/math fallback). Roles: `Heading` (40px), `Prompt` (30px), `Body` (28px), `Row` (26px), `Label` (22px), `Meta` (20px), `Cap` (18px), scaled by `Small (1.0x)` / `Default (1.15x)` / `Large (1.30x)`.
- **Existing 42 Embedded SVG Icons** (`crates/ui/src/icons.rs`):
  `audio`, `back`, `battery`, `book`, `bury`, `card`, `check`, `clock`, `close`, `decks`, `display`, `down`, `download`, `empty`, `file`, `flag`, `forward`, `help`, `hint`, `image`, `mark`, `menu`, `moon`, `motion`, `pad`, `pause`, `plane`, `play`, `power`, `rewind`, `right`, `settings`, `stats`, `sun`, `switch`, `sync`, `type`, `undo`, `volume`, `wifi`, `zoom`.

---

## 3. Surfaces Needing UI/UX Design & Iteration

Please keep **one unified visual language, button grammar, header/breadcrumb pattern, and focus style** across every single surface below.

### Surface 1: Branded Boot Splash / Loading Screen
- **Context**: Drawn directly to `/dev/fb0` (`1024 × 768`) by `ultrax-init` during the ~10-second kernel → systemd startup window, transitioning cleanly into the Home screen.
- **Requirements**:
  - Calm, paper-inspired static `1024 × 768` composition (no jarring bright white flash in dark rooms; consider Warm Paper or soft neutral dark).
  - Clean emblem + modular brand wordmark (placeholder `StudyOS` — easy to swap once permanent name is chosen).
  - Subtle, tasteful attribution line below: **`by oarasaiah`**.
  - Optional minimal status line / thin indeterminate progress bar near bottom.

### Surface 2: iOS-Style Grouped Settings + Wi-Fi Manager + On-Screen Keyboard (OSK)
- **Context**: Current Settings is a single flat list. We need a consistent **iOS-style grouped drill-down hierarchy** that scales cleanly as features grow:
  - **Top-Level Settings**: Grouped cards/sections:
    1. **Appearance & Display** → Theme (Warm Paper / Charcoal), Text Size (Small / Default / Large), Brightness slider, Motion (Standard / Reduced / Off).
    2. **Wi-Fi & Network** → Wi-Fi On/Off toggle, **Available Networks list** (SSID, signal strength bars, lock icon, Connected checkmark), Saved Networks (Forget / Auto-join), **Tailscale** status/toggle, USB-C Gadget status.
    3. **Audio** → Master Volume slider (ALSA `rockchip-rk817`), Output indicator (Speaker / Headphones), Background Audio behavior.
    4. **Anki & Study** → Sync endpoint/status, FSRS defaults, Deck import from `/data/study/Inbox`.
    5. **Power & Diagnostics** → Live RK817 battery/wattage, RAM/PSS, CPU governor, thermals, storage breakdown.
    6. **System & Updates** → Device info, A/B OTA Slot status, Clock recovery, **Power & Restart**.
- **On-Screen Gamepad Keyboard (OSK)** *(Shared system component!)*:
  - Needed for **Wi-Fi passphrases**, **Files rename / new folder**, **YouTube / Slides search**, and **Type-in-Answer Anki cards**.
  - Must be fast and ergonomic with D-pad + `A` (type), `B` (backspace/close), `X` (space), `Y` (shift/symbols), `L1/R1` (cursor left/right), `START` (submit), with clear password show/hide toggle.

### Surface 3: Safe Power / Restart / Sleep Confirmation Modal
- **Context**: Already functionally implemented for Boot #3 (`Cancel` focused by default, `Restart device`, `Power off`, triggered by Power button / Quick Controls / Settings).
- **Design Polish Needed**:
  - Refine visual hierarchy (destructive tint on Power Off, calm neutral on Cancel, optional **Sleep / Screen Off** row once suspend is tuned) so accidental taps can never trigger shutdown.

### Surface 4: PDF Lecture Slides Viewer (`Slides` App — Immediate Priority!)
- **Context**: Medical/academic lecture decks (4:3 and 16:9 PDFs) stored in `/data/study/Slides/`.
- **Screens & States**:
  1. **Slides Library**: Clean folder & PDF list (file name, page count, last-viewed progress bar/badge, sort by Recent / Name).
  2. **Slide Reader**: Full-bleed `1024 × 768` slide canvas (maximum study area!) with an **auto-hiding minimal HUD** (top: title + `14 / 62` + bookmark icon; bottom: thin progress scrubber).
  3. **Controls**: `Left/Right` or `L1/R1` = prev/next slide; `A` = toggle HUD; `Y` = Slide Actions sheet (**Fit Page / Fit Width**, **Zoom & Pan**, **Jump to Slide / Thumbnail Grid**, **Outline / TOC**, **Night-Mode Smart Invert** for blinding white slides, **Bookmark Slide**).
  4. **Background Audio Mini-Pill**: Subtle non-intrusive pill if a lecture recording or podcast is playing in the background.

### Surface 5: Lecture Recordings & Synced Transcripts (`Lectures` App)
- **Context**: University lecture recordings (`.mp4`/`.m4a`/`.opus`) paired with built-in `.srt` or Canvas/Kaltura `.json` transcripts, stored in `/data/study/Lectures/<Course>/<Lecture>/`.
- **Modes**:
  1. **Course & Lecture Browser**: Course folders → Lecture rows (duration, watched/listened progress, transcript badge).
  2. **Video + Subtitles Player**: Clean 16:9 video centered with crisp bottom subtitle band (`Atkinson Hyperlegible Next`), auto-hiding transport HUD (`A` Play/Pause, `L1/R1` ±10s, `Y` Speed `1.0x/1.25x/1.5x/2.0x` + Audio-Only toggle).
  3. **Audio-Only + Interactive Synced Transcript Mode** *(Killer battery-saving mode!)*: Current spoken cue highlighted in warm pine focus fill; D-pad scrolls transcript and `A` jumps playback directly to that timestamp; can minimize to **Background Audio** while switching to Anki or PDF Slides!

### Surface 6: Standalone YouTube Client (`YouTube` App — Low-Memory Native)
- **Context**: Native Rust client (`rustypipe` + `yt-dlp` + `mpv`) running in ~30–60 MiB RAM (no Chromium).
- **Screens**:
  - Clean top tab bar (`L1/R1` to switch): **Home** | **Subscriptions** | **Search** | **Downloads (Offline)** | **Account (Sign-In)**.
  - Distraction-minimal video list cards (thumbnail, title, channel, duration, offline-saved badge).
  - Player HUD: Quality selector (`360p / 480p / 720p / Audio-Only`), **Download for Offline (`yt-dlp`)** button with progress indicator, Background Audio handoff.

### Surface 7: User-Oriented Files App + Taildrop / LocalSend (`Files` App)
- **Context**: Strictly rooted at **`/data/study/`** — **zero Linux OS clutter** (`/etc`, `/usr`, `/proc` hidden).
- **Friendly Top-Level Folders**:
  - `Decks` (Anki `.apkg` & collections)
  - `Slides` (PDF lecture decks)
  - `Lectures` (Audio/Video + `.srt`/`.json` transcripts)
  - `Videos` (Offline YouTube downloads)
  - `Notebooks` (Offline NotebookLM exports)
  - `Inbox` (Incoming Taildrop / LocalSend / USB-C transfers)
- **Operations (`Y` Action Sheet)**: Open in native app, Copy, Cut, Paste (with visible clipboard banner!), Rename (via OSK), Move to…, Copy to…, Delete (with confirmation modal), New Folder, Storage usage bar, and incoming **Taildrop / LocalSend** transfer toast.

### Surface 8: Multitasking Window Switcher & Persistent Background Audio Bar
- **Context**: Pressing `START` opens the **Quick Switcher**. As we add Slides, Lectures, and YouTube, `START` should show:
  - Active/open study apps so you can jump seamlessly between **Anki ↔ Slides ↔ Lectures ↔ YouTube** without losing your place.
  - A compact **Now Playing** mini-control bar (track/lecture title, Play/Pause, ±10s) when background audio is active.

### Surface 9: Future Modules (Early Design Consistency Check)
- **Quizlet**: Clean set browser + flashcard/learn/test mode reusing StudyOS's calm card typography and button grammar.
- **NotebookLM (Offline-First)**: Notebook list → Sources / Study Guides / Flashcards / Quizzes / **Audio Overview** player (reusing the same background audio bar).

### Surface 10: Naming & Brand Identity Slot
- The permanent OS name is still being chosen by the owner. Keep all brand headers, splash art, and `tokens.json` brand strings cleanly parameterized so renaming the OS later is a single-token update.

---

## 4. Requested Deliverables from the UI/UX Agent

1. **Updated `tokens.json`** (only adding new semantic tokens where genuinely needed, preserving Warm Paper & Low-Glare Charcoal harmony).
2. **List of New SVG Icons Needed** (simple 24×24 monochrome stroke SVGs matching the existing 42-icon set: e.g., `folder`, `copy`, `cut`, `paste`, `trash`, `rename`, `wifi_lock`, `signal_1/2/3`, `speed`, `subtitles`, `captions`, `bookmark`, `invert`, `tailscale`, `restart`).
3. **`1024 × 768` Screen Specs / Interactive HTML Reference Mockups** (matching the `StudyOS-Design.zip` quality!) for Surfaces 1–8 in both **Light (Warm Paper)** and **Dark (Charcoal)** modes, verified at `Default (115%)` and `Large (130%)` text scales.
4. **Gamepad Navigation Map** for every new screen (confirming every control is reachable with zero touch input and zero 2-line text overlap).
