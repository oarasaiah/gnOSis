# Anki Card Compatibility Matrix (Gate G3 — Corrective Audit)

> **Scope Note**: Classifications below distinguish **isolated component capability** from **production `StudyApp` end-to-end execution** (`EXP-000044`). No feature is marked `Fully Supported` unless verified end-to-end through the real Anki `26.11` `rslib` → `StudyApp` pipeline. Desktop Anki `26.08.1` visual/behavioral differential validation and physical RK3326 hardware validation remain ongoing.

| Feature | Classification | Production `StudyApp` Evidence | Known Limitations |
| :--- | :--- | :--- | :--- |
| Official Anki `26.11` Scheduling, Exact `card_id` Grading, Verified Undo & Restart Persistence | **Supported (Software/VM)** | `EXP-000044` (`01_open_and_fetch_due` through `08_restart_durable_persistence`) | Physical RK3326 RTC-less hardware verification pending G4. |
| Nested HTML, Inline CSS & Tables (`<table>`/`<tr>`/`<th>`/`<td>`) | **Partially Supported** | `01_app_card1_question.png`, `02_app_card1_answer.png`, `layout_pipeline_tests` | Real parsed rows/cells & inline styles; full CSS selector cascade, Flexbox/Grid, and `colspan`/`rowspan` pending. |
| Cloze & Conditional Templates | **Partially Supported** | `ultrax_render::tests::cloze_renders_question_hint_and_answer`, `g3_compat_tests` | Official Anki `render_existing_card` handles standard templates; complex nested AnKing custom JS templates pending. |
| SVG Image Occlusion (`resvg 0.44` + `roxmltree`) | **Partially Supported** | `03_app_card2_svg_hint_zoom.png`, `resvg_rasterizes_bounded_svg_occlusion` | Bounded native SVG rasterization works in `StudyApp`; full interactive multi-mask AnKing IO parity pending. |
| Canvas Image Occlusion (Sandboxed `rquickjs 0.9`) | **Partially Supported** | `04_app_card3_canvas_quickjs.png`, `layout_pipeline_tests` (2 MiB / 50 ms / 256-op cap) | Supports `fillRect`/`strokeRect`/`clearRect`/`fillText`; complex `Path2D`/WebGL/arbitrary DOM unsupported. |
| Interactive Collapsible Hints (`<details>` / `H` key) | **Partially Supported** | `03_app_card2_svg_hint_zoom.png` | Declarative `<details>` toggle works in `StudyApp`; complex AnKing JS hint animations pending. |
| Typed-Answer Comparison (`{{type:Field}}`) | **Partially Supported (Component)** | `typed_answer_diff_marks_match_wrong_and_missing` | Basic character diff unit-tested; full LCS/Unicode-normalization diff & handheld text-input UX pending. |
| Unicode, Medical Symbols & Arabic RTL (`cosmic-text 0.12`) | **Partially Supported** | Isolated pure-symbol & pure-Arabic pixel tests (`glyph_verification_tests`) | Non-zero pixels verified for isolated medical symbols & Arabic; CJK requires CJK fallback font on target. |
| Oversized Images (PNG / Baseline & Progressive JPEG) | **Supported (Software)** | `decode_file_bounded_rgba`, `EXP-000015`, `EXP-000034`, `EXP-000040` | File-backed `djpeg` + streaming PNG + EXIF/ICC-preserving `jpegtran`; WebP/GIF/EXIF orientation rotation pending full corpus test. |
| Audio (`[sound:...]`) | **Partially Supported (UI Only)** | `StudyApp` renders `[▶ Audio: filename]` widget | Physical ALSA/PipeWire audio playback pending Gate G4 hardware. |
| Remote `<script>` / Remote `<img>` / Runaway JS / MathJax | **Unsupported (Non-Silent)** | `05_app_card4_unsupported_guard.png` | Explicitly blocked/aborted with visible on-card warning banner; never silently omitted. |
