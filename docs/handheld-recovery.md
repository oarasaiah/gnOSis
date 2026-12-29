# Handheld Recovery Integration & Volunteer Guide

> **Status: Approved integration and review branch only — NOT alpha-ready.**
>
> Branch `ws/ui/iss-061-handheld-recovery` (`ISS-061`, requirements `R02`, `R05`, `R06`, `R08`, `R10`, `G3`) holds handheld UI recovery fixes and review evidence for validation. The release criterion remains failed (`REV-000010`–`REV-000012`). Do not treat this branch as an alpha release or install it over live user data.

## Handheld Controls (Default R36 Preset: `r36_right_a_confirm`)

| Control | Physical Input | Primary Action |
|---|---|---|
| **D-pad** | Up / Down / Left / Right | Move focus, scroll content, or navigate keyboard grid |
| **A** (right) | `0x131` | Confirm, select, reveal answer, or press active key |
| **B** (bottom) | `0x130` | Back or cancel active overlay/dialog |
| **X** (top) | `0x133` | Undo (or Backspace inside the on-screen keyboard) |
| **Y** (left) | `0x134` | Context actions (see below) |
| **L1 / L2 / R2 / R1** | `0x136` / `0x138` / `0x139` / `0x137` | Grade **Again / Hard / Good / Easy** (guarded until answer is revealed) |
| **SELECT** | `0x13a` | Toggle Quick Controls |
| **START** | `0x13b` | Toggle Quick Switcher |
| **FN** | `0x13c` | Toggle Help |
| **R3** | `0x13e` | Reset zoom (`L3` is intentionally unbound) |
| **Volume / Power** | `115` / `114` / `113` / `116` | Volume Up / Down / Mute / Power button |

### Context Actions (`Y`)

- **Anki Review:** Open/close Card Actions.
- **Deck Select:** Open Deck Actions.
- **Media / YouTube:** Open Player Actions when playback is active (or YouTube Actions when idle; transcript-only Media displays a reading hint).
- **Slides (document open):** Cycle zoom level.
- **Notebooks:** Submit selected quiz answer.
- **Files:** Open File Actions.
- **On-Screen Keyboard (OSK):** Toggle Shift (`X` is Backspace; `A` presses key/submits).

*USB keyboard fallback* (when attached): Arrow keys navigate, `Enter` confirms, `Space` reveals, `Esc` goes back, `1`–`4` grade, `U` undoes, `Tab` opens Quick Switcher, `F1` opens Help, `F2` opens Quick Controls, `H` hints, `Z` zoom, `F` flag, `S` suspend, `B` bury.

---

## Tested Scope & Real Results

- **178 workspace tests** passed (`REV-000011`, `REV-000012`).
- **124 overlapping preview tests** (desktop) passed (`REV-000011`, `REV-000012`).
- **720 rerendered affected states** across 10 geometries, 3 type sizes, and 4 palettes passed with no trapped arithmetic errors, no clipped glyph runs, and verified target strings — including first and last selection in a **19 PDF list** (`REV-000012`).
- **ARM64 release synthetic 4-grade smoke in RAM** passed: ABI check passed, four fixture grades were recorded in RAM, and a backward clock transition was blocked without altering the installed launcher or live user data (`REV-000011`, `REV-000012`).
- **Separate earlier diagnostic with null outputs** reached **65.87s** on the spoken test (including speed change and task switching) with no physical audio/video check (`REV-000010`, `REV-000011`).

---

## Review History Summary

- **`REV-000010` (`failed`, G3):** Verified player rate selection and bounds, spoken lesson diagnostic to 65.87 s (null outputs), and cancel-first confirmations. Flagged identical compact Inbox filenames and blank card area at `320x240` Large after scrolling down 14 times.
- **`REV-000011` (`failed`, G3):** Fixed raw SVG test delimiter, replaced truncated-label test with distinctness check, ran 178 workspace + 124 overlapping desktop tests, ARM64 RAM smoke, and broader render matrix. Flagged 40 partial clipping frames across Home, Battery, Slides, and Clock Recovery; held release.
- **`REV-000012` (`failed`, G3):** Initial 720-case run caught 24 arithmetic errors on `240x320` populated Slides. Fixed viewport subtraction, list focus, Home subtitle, Battery metrics, and clock recovery display. Rerun passed 720 draws including first/last of a 19-item PDF list, 178 workspace + 124 overlapping desktop tests, and ARM64 RAM smoke. Failed release criterion retained; review branch only.

---

## Known Limits

- **Not fully verified:** This is an integration/review branch only, not a complete verification pass or alpha sign-off.
- **Exact 4s issue remains open:** The spoken test diagnostic reached 65.87s with null outputs; the exact 4s issue has not been resolved or ruled out on real playback hardware.
- **No physical A/V proof yet:** Diagnostics used null media outputs; real speaker audio, video output, and long-session stability on hardware remain unproven.
- **Truncated option labels:** Some option labels remain truncated in tight layouts (`REV-000012`).
- **Power, idle, and full material coverage:** Real-device power draw, suspend/resume, and broad collection/document coverage remain open.
- **Uninstalled:** R36 installed build was left untouched during RAM-only checks.

---

## Manual Next Checks (Volunteers / Reviewers)

1. **Physical media playback:** Test spoken video/audio with real speakers and screen output, checking speed changes, switcher background/return, and whether any 4s stall/drop occurs.
2. **Longer card & deck flows:** Verify reveal-before-grade guards, `320x240` / `240x320` readability, and scrolling on real study cards and dense decks.
3. **Inbox & Files clarity:** Confirm distinct filenames in compact views and verify rename/new-folder OSK flows.
4. **Slides & Reader:** Open multi-page PDFs (including 19+ item lists) and verify focus, zoom (`Y` / `R3`), and portrait/landscape bounds.
5. **Clock recovery & power:** Check backward clock guard behavior, battery readout accuracy, and thermal/power behavior on physical hardware without modifying live user collections.
6. **Option labels:** Note any truncated option labels that obscure meaning and report them against `ISS-061`.
