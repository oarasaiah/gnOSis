# Handheld Recovery Integration & Volunteer Guide

> **Status: Approved integration and review branch only — NOT alpha-ready.**
>
> Branch `ws/ui/iss-061-handheld-recovery` (`ISS-061`, requirements `R02`, `R05`, `R06`, `R08`, `R10`, `R18`, `R19`, `G3`) holds handheld UI recovery fixes and review evidence for validation. The release criterion remains failed (`REV-000010`–`REV-000016`). Do not treat this branch as an alpha release or install it over live user data.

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

## Owner device and review branch

The owner authorized a side-by-side launcher update on one R36. The device booted slot B at `38de665` after a study backup and rollback drill. The running executable matched the ARM64 build recorded in `REV-000015`. The collection check passed and note, card and review counts stayed the same. The previous launcher remains in slot A. This procedure kept the existing Linux installation and partitions. Backups on the same card do not protect against card failure.

Injected Linux input events opened Help, Quick Controls, Quick Switcher and YouTube on that installation. The checks exposed a stale clock and connection icon, cut-off Quick Controls hints and a Play prompt with nothing to play. Physical button feel, text at reading distance and speaker output still need a person at the device.

### Follow-up installation

On 30 December 2026, after the checks recorded in `REV-000016`, the owner device switched to `76cd2ae` with a launcher restart. The boot ID stayed the same. The running executable matched the ARM64 build, the study backup verified and collection counts stayed unchanged. The idle clock and battery updated, the brightness hints fit, and A opened Search from empty Downloads. Two Back presses returned to Home.

### Checks for repeat runs

1. Leave Home untouched across a minute boundary with the display on. Check that the clock advances and the network icon follows a connection change. Stable values should cause no new redraws.
2. Press SELECT and visit all seven rows. Left and Right adjust brightness or volume. A closes either slider. On output, theme and network rows, A changes the setting. On Home and Power, A opens the indicated destination. B closes Quick Controls.
3. With an empty YouTube Downloads list, A should open the Search keyboard. B cancels without submitting. With a saved video selected, A should still play it.
4. On a test network, check that a stuck search, feed or stream lookup gives a retry message at the first poll after 60 seconds. Previously shown results should survive. This deadline excludes downloads and playback. Log any stall after playback begins separately.

## Tested Scope & Real Results

- **REV-000016** passed 200 workspace tests and 144 overlapping preview tests. The ARM64 release passed ABI checks and a disposable four-grade and backward-clock test on the R36. In 360 synthetic frames across 24 display and theme profiles, no glyph runs clipped. The two shortened hints on each of seven Quick Controls rows at 1024×768 Dark Large now fit. Other labels can still shorten. Offline tests simulated the deadline for hung helpers.
- **192 workspace tests** and **136 overlapping preview tests** passed (`REV-000015`; earlier checkpoints: 191 / 135 in `REV-000014`, 183 / 127 in `REV-000013`, 178 / 124 in `REV-000011`–`REV-000012`).
- **Source cache limits & child-only allocator in `mpv_ipc` (`REV-000015`):** HTTP(S) streams (including split sources) set `--cache-secs=25`, `--demuxer-max-bytes=6MiB`, `--demuxer-max-back-bytes=2MiB`, and `--network-timeout=12` (timeout does not bound total stall time). Linux GNU allocator defaults (`MALLOC_ARENA_MAX=2`, `MALLOC_TRIM_THRESHOLD_=262144`) apply only to the streaming `mpv` child when not overridden by inherited env vars or non-empty `GLIBC_TUNABLES`. Local files keep previous cache defaults (`16MiB` forward / `4MiB` back).
- **Deck Options recovery & truthful prompts:** Deck save failure and retry (`[B]`/`[A]` preserving dirty edits), unsaved preset switch guard, and action-specific footer prompts passed (`REV-000014`).
- **1824 draws** across six geometries, **1200 row selections**, and **48 focus checks** passed with no glyph clips (`REV-000014`; earlier checkpoints: 1104 draws / 1200 indices in `REV-000013`, 160 portrait rerun in `REV-000013`, 720 rerendered affected states including 19 PDF list in `REV-000012`).
- **ARM64 release synthetic 4-grade smoke in RAM** passed: binary SHA-256 `3a80db1dccc0e0b18fdd060dd1df8ba9e215f4836970f50a7266942bf2d62009` passed ABI validation, temporary four-grade smoke, and backward clock guard in RAM without altering the installed launcher or live user data (`REV-000015`; earlier checkpoints: `65d731b3c1f1cd5ec85dc83b68d698af738fc810f4d883a362bdf2a5b8576bd2` in `REV-000014`, `c68e8f7c0e9b67d6570257631a3676354a6b4ff2f9bd078fc471d84a553c8552` in `REV-000013`, plus `REV-000011`–`REV-000012`).
- **Two integrated Wi-Fi diagnostic runs (`REV-000015`):** Real DRM/ALSA, volume zero, mixer writes suppressed, split streams, cache and allocator settings confirmed in `mpv`. Both released the child on `Back`.
  - Run 1: playback to 95.53s with speed change and switcher; no repeated timestamp spanning 2s (two pauses of 1.1s and 1.0s), `Back` 658ms, peak PSS **`135607 KiB`**.
  - Run 2 (repeat on same build): playback to 95.60s, froze at **`51.47s` for at least `8.2s`** despite 25.07s of video cache, `Back` 638ms, peak PSS **`137609 KiB`**.
- **Direct `mpv` trials (silent track):** Silent 10s H.264 `854x480` 30fps fixture with faster conversion lowered last sampled frame drops from 149 to 0 at normal speed and from 183 to 44 at 1.25x (short trials with slightly different sample times; `REV-000014`).
- **RAM diagnostics with real DRM (`1024x768`) and ALSA (`mpv 0.35.1`):**
  - Merged child stdout/stderr into one bounded private reader; denied-display test reported video output unavailable, suggested audio-only, and reaped the child (`REV-000014`).
  - Instrumented launcher (mixer writes suppressed) opened a repeated fixture through Media and YouTube Downloads: both passed 22s, changed to 1.25x, released video during task switching, and restored DRM (`Back` 645 ms and 633 ms; combined sampled PSS peak `143230 KiB`; `REV-000014`).
  - Separate Wi-Fi Search spoken lesson diagnostic (before stdout capture fix, `mpv` volume zero) reached 95.47s but stalled three times: at `5.797s` for at least `38.1s` after speed change, at `28.645s` for `10.3s` after returning from switcher, and at `91s` for `14.5s` without a menu (first two had empty video cache and absent audio timestamps; last had 65s cached). Peak PSS reached **`164440 KiB`** (over the 150 MiB budget; `REV-000014`).
- **Earlier null-output diagnostics (`REV-000010`, `REV-000011`):** Separate earlier spoken lesson diagnostic with null media outputs reached **65.87s** (including speed change and task switching) with no physical audio/video check.
- **Optional external CJK fallback font:** Reads a trusted regular non-symlink file at `/data/fonts/DroidSansFallbackFull.ttf` or `ULTRAX_CJK_FONT_PATH` (`<= 8 MiB`). No CJK font is bundled; restart is required after adding the file. In a separate `320x240` temporary diagnostic before the narrow-only adjustment, first use with the font added **`+3746 KiB`** PSS and stayed resident after leaving Reader (`REV-000013`).

---

## Review History Summary

- **`REV-000010` (`failed`, G3):** Verified player rate selection and bounds, spoken lesson diagnostic to 65.87 s (null outputs), and cancel-first confirmations. Flagged identical compact Inbox filenames and blank card area at `320x240` Large after scrolling down 14 times.
- **`REV-000011` (`failed`, G3):** Fixed raw SVG test delimiter, replaced truncated-label test with distinctness check, ran 178 workspace + 124 overlapping desktop tests, ARM64 RAM smoke, and broader render matrix. Flagged 40 partial clipping frames across Home, Battery, Slides, and Clock Recovery; held release.
- **`REV-000012` (`failed`, G3):** Initial 720-case run caught 24 arithmetic errors on `240x320` populated Slides. Fixed viewport subtraction, list focus, Home subtitle, Battery metrics, and clock recovery display. Rerun passed 720 draws including first/last of a 19-item PDF list, 178 workspace + 124 overlapping desktop tests, and ARM64 RAM smoke. Failed release criterion retained; review branch only.
- **`REV-000013` (`failed`, G3):** Readable Deck Options, menus, saved Wi-Fi networks, and optional external CJK fallback (using locked `libc` flags). Passed 183 workspace tests (with CJK fixture), 127 overlapping desktop tests, 1104 draws including all 1200 targeted option indices, and 160 portrait rerun (200 indices, 8 focus checks). ARM64 release `c68e8f7c0e9b67d6570257631a3676354a6b4ff2f9bd078fc471d84a553c8552` passed ABI and RAM 4-grade smoke + backward clock guard. Separate `320x240` diagnostic before narrow-only adjustment showed `+3746 KiB` PSS after first font use, remaining resident after leaving Reader. Release HOLD retained pending physical playback, rollback, power, and account tests.
- **`REV-000014` (`failed`, G3):** Deck save failure/retry, dirty preset switch guard, truthful action-specific footer prompts, and merged bounded child stdout/stderr reader in `mpv_ipc`. Passed 191 workspace tests, 135 overlapping desktop preview tests, 1824 draws (1200 row selections, 48 focus checks, no glyph clips), and ARM64 release `65d731b3c1f1cd5ec85dc83b68d698af738fc810f4d883a362bdf2a5b8576bd2` ABI + RAM 4-grade and backward-clock smoke. Direct silent-fixture `mpv` trials and RAM real DRM/ALSA fixture runs passed, but a separate Wi-Fi Search spoken lesson diagnostic (volume zero, before stdout capture fix) stalled three times and peaked at `164440 KiB` PSS (>150 MiB). Audible/optical perception unverified; original 4s case unresolved. Hold release.
- **`REV-000015` (`failed`, G3):** Bounded HTTP(S) source cache limits (`25s`, `6MiB`/`2MiB`, `12s` timeout) and child-only Linux GNU allocator defaults (`MALLOC_ARENA_MAX=2`, `MALLOC_TRIM_THRESHOLD_=262144`) in `mpv_ipc`; local files unchanged. Passed 192 workspace tests, 136 overlapping preview tests, and ARM64 release `3a80db1dccc0e0b18fdd060dd1df8ba9e215f4836970f50a7266942bf2d62009` ABI + RAM 4-grade and backward-clock smoke. Two integrated Wi-Fi diagnostic runs (volume zero, mixer writes suppressed) peaked at `135607 KiB` and `137609 KiB` PSS, down from `164440 KiB`, but the repeat run froze at `51.47s` for at least `8.2s` despite 25.07s of video cache. No claim stall is cured; release HOLD retained.

---

## Known Limits

- **Not fully verified:** This is an integration/review branch only, not a complete verification pass or alpha sign-off.
- **Original 4s issue remains open:** Earlier null-output diagnostics (`REV-000010`/`REV-000011`) reached 65.87s; newer `REV-000014` runs tested silent fixtures and real DRM/ALSA streams with volume zero, but the separate spoken Wi-Fi stream stalled three times (`5.797s` for >=`38.1s`, `28.645s` for `10.3s`, `91s` for `14.5s`). The exact owner 4s case remains unresolved.
- **Real user perception unverified:** `REV-000014` ran with real DRM (`1024x768`) and ALSA drivers, either with mixer writes suppressed or `mpv` volume set to zero (and earlier `REV-000010`/`REV-000011` diagnostics used null outputs). Audible speaker output and visible screen quality remain unverified by a human viewer.
- **Memory improved, stall NOT cured:** `REV-000015` lowered Wi-Fi diagnostic peak PSS from `164440 KiB` (`REV-000014`) to `135607 KiB` and `137609 KiB`, but the repeat run still froze at `51.47s` for at least `8.2s` despite 25.07s of video cache. Do not claim the playback stall is cured; the original 4s case remains open.
- **Shortened labels:** Some long labels still shorten in tight layouts (`REV-000013`, `REV-000014`).
- **External CJK font & memory residency:** No CJK font is bundled; `/data/fonts/DroidSansFallbackFull.ttf` or `ULTRAX_CJK_FONT_PATH` (`<= 8 MiB`) requires a restart after adding. The `+3746 KiB` font increment stayed resident after leaving Reader in the `320x240` diagnostic; long-term memory policy and other scripts need review (`REV-000013`).
- **Power, idle, and full material coverage:** Real-device power draw, suspend/resume, and broad collection/document coverage remain open.
- **Deployment scope.** One R36 has received a manual launcher update through `76cd2ae`. Signed updates and unattended recovery still need testing.

---

## Manual Next Checks (Volunteers / Reviewers)

1. **Physical media playback:** Test spoken video/audio with real speakers and screen output, checking speed changes, switcher background/return, and whether any 4s stall/drop occurs.
2. **Longer card & deck flows:** Verify reveal-before-grade guards, `320x240` / `240x320` readability, and scrolling on real study cards and dense decks.
3. **Inbox & Files clarity:** Confirm distinct filenames in compact views and verify rename/new-folder OSK flows.
4. **Slides & Reader:** Open multi-page PDFs (including 19+ item lists) and verify focus, zoom (`Y` / `R3`), and portrait/landscape bounds.
5. **Clock recovery & power:** Check backward clock guard behavior, battery readout accuracy, and thermal/power behavior on physical hardware without modifying live user collections.
6. **Option labels:** Note any truncated option labels that obscure meaning and report them against `ISS-061`.
