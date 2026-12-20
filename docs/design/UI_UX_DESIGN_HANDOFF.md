# StudyOS — UI/UX Design & Engineering Handoff Brief

> **Purpose:** This document is a self-contained design and technical handoff for designing the complete visual language, interaction model, Light/Dark theme system, motion spec, iconography, and screen layouts of **StudyOS** (working codename — the owner will choose a permanent name later, so keep wordmarks and boot splash graphics modular).
>
> **How to use this brief:** Read the hardware ergonomics and native Rust rendering constraints carefully before proposing visuals. Every design decision you make will be implemented directly in our native Rust software framebuffer engine (no WebKit/Chromium/Qt/Electron) on a 1 GiB RAM handheld.

---

## 1. Product Vision, Philosophy & Explicit Anti-Goals

### What StudyOS Is
A dedicated, distraction-free, offline-first study appliance OS built from the ground up in **native Rust** for affordable Linux handhelds and single-board computers (**1 GiB+ RAM**, ARM64 / x86_64). Its first reference device is the **R36 Ultra X** handheld, and it is designed to generalize cleanly across other Linux SBCs.

The primary Phase 1 module is **Anki Flashcards** (backed by Anki's official `26.11` Rust `rslib` engine), with future modules sharing the exact same OS visual language, typography, themes, and navigation patterns:
- PDF Lecture Slides
- Lecture Audio/Video with synchronized JSON transcripts & subtitles
- Offline NotebookLM (reading + Audio Overview playback, synced over Wi-Fi/USB)
- YouTube (sign-in, watch, offline downloads)
- Quizlet
- Simultaneous / swappable study windows with a shared background audio mixer

### What It MUST Feel Like
- **Paper-calm & easy on tired eyes:** Built for 3–6 hour daily medical/science study sessions without visual fatigue.
- **Tactile & hardware-native:** Designed specifically for physical buttons and a 4.5" pocket screen — not a shrunken desktop web app or a phone app with fake touch buttons.
- **Content-first:** During active Anki review, the flashcard itself should own **~88–92% of the screen**. UI chrome should whisper and get out of the way.
- **Cohesive OS-wide continuity:** Moving from Anki to Settings, Deck Select, Stats, Quick Switcher, or future PDF/Lecture/NotebookLM modules should feel like one thoughtfully crafted instrument.

### Explicit Anti-Goals (What Must Be Eliminated)
The current dev prototype (`crates/ui` + `crates/launcher`) was pure engineering scaffolding. Explicitly avoid all of its flaws:
1. **NO "AI-generated dark-mode dev dashboard" aesthetic** — no generic neon-cyan-on-slate cards, no gratuitous bordered boxes, no techy HUD clutter.
2. **NO redundant status chatter** — never show messages like *"Answer revealed — ready to grade"*, raw SQLite card IDs, or *"ULTRA X CORPUS"* headers.
3. **NO permanent keyboard/button cheat-sheet spam** at the bottom of the screen (`[Space] Reveal [U] Undo [H] Hint...`). Use progressive disclosure (subtle button-cap cues only when contextually helpful, and a hold-`Fn` quick-help overlay).
4. **NO developer telemetry leaking into student screens** — `VmHWM`, `p95_us`, `SwashCache KiB`, and thread counts belong exclusively in a tucked-away `Settings → Power & Diagnostics` screen, never in Study Stats or active review.

---

## 2. Physical Hardware & Ergonomics Ground Truth

### Display (R36 Ultra X Reference Target)
- **Panel:** 4.5" IPS LCD, **1024 × 768** native landscape (4:3), **~284 PPI** (~3.60" × 2.70" physical active area), 60.8 Hz refresh, PWM backlight (5–100%).
- **CRITICAL 284 PPI Ergonomic Math:**
  - At 284 PPI (similar to a Retina iPad mini / modern smartphone), **1 CSS px ≈ 2.6 physical pixels**.
  - A 14–16 px font at 1024×768 is **only ~1.25–1.4 mm tall** — far too small for comfortable multi-hour reading!
  - **Realistic pixel targets at 1024×768 (100% scale):**
    - Card body / primary reading text: **24–30 px** (~2.1–2.7 mm cap height)
    - Section headings / deck titles: **32–42 px**
    - Secondary metadata / counters / rating intervals: **18–22 px**
    - Micro labels / button-cap glyphs: **≥ 16 px** (never below 15 px)
  - Support a **global user text scale** (`85%`, `100%`, `115%`, `130%`) and board-agnostic responsive layout rules so StudyOS also scales cleanly to other SBC displays (e.g., `640×480`, `1280×720`, `1920×1080`).

### 100% Physical-Button Input (NO Touchscreen, NO Mouse Cursor)
Every screen must be effortless to navigate with physical controls alone:
- **4 Independent Rear Shoulder Buttons (`L2`, `L1`, `R1`, `R2`):**
  - The user's index and middle fingers rest naturally on these four triggers.
  - Default Anki rating mapping: **`L2` = Again**, **`L1` = Hard**, **`R1` = Good**, **`R2` = Easy**.
  - **Ergonomic UI hint:** The answer-state rating dock should subtly mirror this left-to-right physical layout (`L2` `L1` | `R1` `R2`) and show **real FSRS next-review intervals** (`<1m`, `6m`, `10m`, `4d`).
  - **Accidental-grade protection:** Rear rating buttons are strictly locked until the answer is revealed (never accidentally grade a question!).
- **Front Left:** D-Pad (scroll card, navigate lists, pan zoomed image) + Left Analog Stick (smooth scroll/pan).
- **Front Right:** `A` / `B` / `X` / `Y` (e.g., `A` = Reveal / Confirm, `B` = Back / Cancel, `X` = Undo / Secondary, `Y` = Card Action Sheet / Context Menu) + Right Analog Stick (zoom / scroll).
- **Front Center:** `SELECT`, `START` (OS Quick Switcher / Main Menu), `Fn` (OS-level chords: brightness, quick sleep, hold-for-help overlay, emergency exit).
- **Edges & Misc:** Left volume rocker, right Power (tap = sleep, hold = power menu) & Reset; 3.5 mm headphone jack + rear speaker; joystick RGB LED rings (turned **OFF** in StudyOS to save battery and eliminate glare).
- **Interaction Rules:**
  - **Unambiguous focus states** on every selectable item (never rely on hover states!).
  - **Shallow navigation depth:** 1–2 button presses from wake/boot directly into studying.
  - **Progressive disclosure:** Keep screens clean; put secondary card actions (Flag, Suspend, Bury, Hints, Replay Audio) in a fast `Y` Action Sheet.

---

## 3. Typography Direction (Open for Discussion)

- **Owner's Current Candidate Idea:** **Atkinson Hyperlegible Next** (v2.001, Braille Institute of America).
  - Engineered specifically for maximum character disambiguation (`I / l / 1`, `O / 0`, `B / 8`) and reduced eye fatigue during long reading sessions.
  - Available locally in unmodified static TTF weights: `ExtraLight`, `Light`, `Regular`, `Medium`, `SemiBold`, `Bold`, `ExtraBold` (all with true Italics) + Variable TTF.
  - License note: Free for commercial and non-commercial use **without derivatives or alteration** (must bundle unmodified TTF files if chosen).
- **Not Locked In:** The owner explicitly wants to discuss typography with you. Feel free to evaluate Atkinson Hyperlegible Next critically, propose alternatives, or recommend a pairing (e.g., primary humanist sans + clean tabular/monospace for numbers/intervals/code + `DejaVuSans` or Noto fallback for Greek/math/medical symbols).
- Please define:
  - Font family & weight roles (UI chrome vs. card body vs. headings vs. counters/intervals).
  - Exact optical size scale at 1024×768, line-height (`1.35–1.50` recommended for dense medical flashcards), paragraph spacing, and tabular numeral usage.

---

## 4. How the Native Rust Engine Works (Capabilities, Constraints & Animations)

### Core Architecture
- **No Browser Engine:** Pure native Rust (`ultrax-ui`, `ultrax-render`, `ultrax-launcher`) writing directly to a **1024 × 768 RGBA8888 software framebuffer (`3.0 MiB`)**, flushed via dirty-row updates to Linux `/dev/fb0` (and future DRM/KMS).
- **Official Anki Backend (`26.11` `rslib`):** Linked natively in-process. Provides real FSRS scheduling, real next-interval labels, hierarchical decks (`Parent::Child`), 7 Anki flag colors, suspend/bury, undo, collection stats, and official Anki sync.
- **Hardware & Memory Budget:**
  - CPU: Rockchip RK3326 (4× ARM Cortex-A35 @ 1.3–1.5 GHz, software CPU rendering).
  - RAM: 1 GiB total (~800+ MiB available at idle). Current app runs at **~14–19 MiB PSS**; target for the full polished UI + themes + cached icons is **< 30 MiB PSS** so maximum headroom remains for large medical images, PDF slides, lectures, and future simultaneous windows.

### Drawing Primitives (Available Now or Trivial to Add in `crates/ui`)
- **Already implemented:** Solid fills, Porter-Duff alpha blending (`fill_rect_alpha`), clipped RGBA sprite blitting (`blit_rgba_clipped`), dirty-rectangle tracking (`DirtyRect`), `cosmic-text` TrueType/OpenType shaping & clipped scrolling, `resvg` native SVG rasterization, bounded-RAM PNG/JPEG/WebP/GIF decoding, and aligned SVG/Canvas Image Occlusion (`rquickjs` sandboxed Canvas 2D).
- **Trivial to add to match your spec:**
  - Anti-aliased rounded rectangles (SDF) and pill shapes
  - Crisp 1–2 px borders, hairlines, circles, progress bars/rings
  - Subtle elevation shadows (pre-baked 9-slice or cheap 1-pass box blur)
  - Subtle linear gradients (e.g., top/bottom scroll fade masks)
  - **SVG Icon Sprites:** Any clean monochrome/duotone SVG icon set (20–32 px) can be rasterized once at startup via `resvg` into tiny RGBA sprites in `BoundedByteCache` (< 200 KiB total) and dynamically tinted for Light/Dark themes.

### How Animations Work Safely on a Battery-Powered Software Framebuffer
1. **Event-Driven Idle = 0% CPU:** When nothing is animating, the main loop sleeps in Linux `poll(2)` on `/dev/input/event*` with **0 wakeups/sec**.
2. **Short, Purposeful Transition Bursts (120–220 ms at 30–60 fps):**
   - An input event triggers a bounded eased transition (e.g., focus highlight glide, answer reveal slide/fade, card advance crossfade, smooth scroll deceleration, action-sheet slide-up, toast fade-out, zoom spring).
   - Each tick repaints **only the affected `DirtyRect`**, flushes dirty rows to `/dev/fb0`, and immediately returns to 0%-CPU blocking `poll(2)` the millisecond the animation settles.
3. **Battery & CPU Rules:**
   - **NO** continuous idle animations, pulsing glows, or background particle effects.
   - **NO** real-time full-screen Gaussian blur (`backdrop-filter: blur`) on every frame — use clean translucent scrims (e.g., `rgba(0, 0, 0, 0.45)`) for overlays instead.
   - Include a global user **Motion** setting: `Standard` / `Reduced` / `Off (Max Battery)`.

---

## 5. Dual Theme System (Light Mode & Dark Mode) + Anki Card CSS

Both **Light Mode** and **Dark Mode** are first-class citizens from day one:
- **Light Mode ("Warm Paper"):** Soft warm off-white canvas (avoiding harsh pure `#FFFFFF` glare) with crisp dark ink and subtle warm surface elevation.
- **Dark Mode ("Low-Glare Charcoal"):** Warm deep charcoal canvas (avoiding pure `#000000` OLED-style halation and avoiding garish neon accents) with soft off-white ink and calm, muted semantic colors.

### Semantic Token Contract Needed
Please design a single machine-readable token schema (`tokens.json`) shared across all modules:
- **Surfaces:** `bg.canvas`, `bg.surface`, `bg.elevated`, `bg.scrim`, `bg.card`
- **Borders & Focus:** `border.subtle`, `border.strong`, `focus.ring`, `focus.fill`
- **Text:** `text.primary`, `text.secondary`, `text.muted`, `text.on_accent`
- **Anki Semantic:** `anki.new`, `anki.learn`, `anki.review`, `cloze.bg`, `cloze.text`
- **Rating Dock:** `grade.again`, `grade.hard`, `grade.good`, `grade.easy` (plus subtle tinted backgrounds & pressed states)
- **Anki Flags:** Flags 1–7 (Red, Orange, Green, Blue, Pink, Turquoise, Purple) tuned for both Light & Dark legibility
- **System Status:** `status.ok`, `status.warn`, `status.error`
- **Layout & Motion:** Spacing scale (`4 / 8 / 12 / 16 / 24 / 32 px`), corner radii (`sm / md / lg / pill`), motion durations & cubic-bezier easing curves

### Anki Card CSS Adaptation Edge Case
Real-world decks (like AnKing V12) ship their own `<style>` CSS, inline text colors, and white-background medical diagrams/histology images. Please specify:
- How card canvas backgrounds and default typography inherit the active Light/Dark theme.
- How to handle dark-mode contrast safely **without** blindly inverting anatomical photos or misaligning SVG/Canvas Image Occlusion masks (e.g., subtle rounded light-plate container for transparent/white-bg diagrams when needed, or respecting explicit `.nightMode` CSS rules).

---

## 6. Complete Screen Inventory & OS-Wide Continuity

### Global OS Layer
1. **Minimal Status Strip (Optional / Auto-Hide during Review):** Quiet corner/top indicators for clock, battery %, Wi-Fi/sync dot.
2. **OS Quick Switcher (`START`):** Fast, calm switcher between Anki and future study modules, plus a compact **Background Audio Mini-Player** (title, play/pause, ±15s, volume) when listening to a lecture/podcast while doing flashcards.
3. **Hold-`Fn` Quick Controls Overlay:** Brightness slider, volume, Light/Dark quick toggle, Wi-Fi/Airplane toggle, and a clean visual control reference (replacing permanent footer legend spam).
4. **RTC-less Clock Setup Prompt:** Friendly 3-second modal shown only if the device cold-boots offline without a valid clock so `ClockGuard` can protect Anki scheduling.

### Anki Module (Phase 1 Priority)
1. **Deck Browser:** Hierarchical `Parent::Child` collapsible list, familiar Anki 3-column due counts (`New` / `Learn` / `Review`), subtle daily progress bar, quick sync status/trigger, clear D-pad focus highlight.
2. **Card Reviewer — Question State (The Hero Screen):**
   - Card owns ~90% of the screen.
   - Whisper-quiet top sliver: short deck name + compact due counter (`12 · 4 · 38`) + optional flag dot. Nothing else.
   - Clean bottom cue (e.g., subtle `A` Reveal pill or completely clean canvas).
3. **Card Reviewer — Answer State:**
   - Clean horizontal divider between Question and Answer (with smooth scroll-to-answer when long).
   - 4-pill rear-ergonomic rating dock (`L2 Again` · `L1 Hard` · `R1 Good` · `R2 Easy`) displaying real FSRS next intervals (`<1m`, `6m`, `10m`, `4d`).
4. **Image Occlusion & Zoom/Pan State:**
   - Crisp aligned occlusion masks; subtle corner zoom pill (`1.5×`) and minimal edge scroll/pan indicator when zoomed.
5. **Card Action Sheet (`Y`):**
   - Compact slide-up or side overlay for Undo, 7 Anki Flags, Suspend Card/Note, Bury, Toggle Hints, Replay Audio — keeping the reviewer spotless.
6. **Deck Complete / Congrats State:**
   - Calm summary (cards reviewed, time studied, retention) + instant action to pick another deck or sync.
7. **Student Study Stats:**
   - Clean student-centric metrics (today's reviews, time studied, retention %, FSRS upcoming forecast, streak heatmap).
8. **Settings & Tucked-Away Diagnostics:**
   - Appearance (Light/Dark, Font & Scale, Motion), Display & Power Profile, Wi-Fi & Tailscale, Anki Sync, Controls/Keymap, Software Updates (A/B OTA), and a separate **Power & Diagnostics** sub-screen for live `mW` power draw, battery voltage, CPU freq, RAM, and telemetry logging.

### Future Modules (Design Continuity Targets)
Ensure the layout grid, navigation chrome, overlays, and color tokens extend naturally to:
- **PDF Lecture Slides** (full-bleed slide canvas, subtle page scrubber, zoom/pan)
- **Lecture Audio/Video + Synced JSON Transcripts** (highlighted active transcript line, scrub bar, audio-only mode)
- **Offline NotebookLM** (notebook list, source/note reader, Audio Overview player)
- **YouTube** (clean browse/offline library + distraction-free player)
- **Quizlet** (set list + study modes)
- **Simultaneous / Swappable Windows** (split or fast-swap layout with persistent background audio indicator)

---

## 7. Deliverables Requested Back From the UI/UX Agent

To hand the finished design straight back to engineering for native Rust implementation in `crates/ui`, please produce:
1. **Design Philosophy & Typography Spec:** Visual principles, font recommendation (evaluating Atkinson Hyperlegible Next vs. alternatives), and exact 1024×768 type scale & line-height table.
2. **Machine-Readable Theme Tokens (`tokens.json`):** Complete Light Mode and Dark Mode palettes with WCAG AA/AAA contrast ratios, radii, spacing, elevation, and motion timings/easings.
3. **Pixel-Accurate 1024×768 Screen Layouts:** Specs (and ideally standalone interactive HTML/CSS mockups scaled to 4.5" IRL size so the owner can visually review and iterate before we port to Rust) for all Phase 1 Anki & Global OS screens above.
4. **Motion & Micro-Interaction Spec:** Exact duration (ms), easing curve, dirty-rect region, and reduced-motion fallback for each transition.
5. **Iconography & Handheld Button-Cap Spec:** Complete SVG icon list, stroke weight, button-cap badge style (`A/B/X/Y/L1/L2/R1/R2/D-pad/START/SELECT/Fn`), Anki flag palette, and modular boot-splash/empty-state placeholders.
