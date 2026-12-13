# Anki Card Compatibility Matrix (Gate G3)

This matrix classifies Anki card rendering and interaction support against our synthetic 12-card compatibility corpus (`--render-corpus`) and automated unit tests, using official Anki `26.11` `rslib` and Desktop Anki `26.08.1` as behavioral references. **Unsupported content is never silently omitted.**

| Feature | Classification | Automated Evidence | Notes / Known Limitations |
| :--- | :--- | :--- | :--- |
| Basic & Multi-Cloze (`{{cN::ans::hint}}`) | **Fully Supported** | `ultrax_render::tests::cloze_renders_question_hint_and_answer`, `01_cloze_css_table.png` | Active ordinal masked on question, revealed on answer; inactive ordinals shown. |
| Conditional Templates (`{{#F}}`, `{{^F}}`) | **Fully Supported** | `ultrax_render::g3_compat_tests::conditionals_expand_positive_and_negative_sections` | Positive and negative field conditionals expanded before layout. |
| Inline CSS & Inheritance (`cssparser 0.38`) | **Partially Supported** | `ultrax_render::g3_compat_tests::css_parser_handles_inheritance_and_display_none` | Supports `color`, `background-color`, `font-size`, `font-weight`, `display: none`, `text-align`. Full CSS Grid/Flexbox/complex selectors pending. |
| HTML Tables & Lists | **Partially Supported** | `01_cloze_css_table.png` | Structured row/cell table rendering with header shading; nested complex colspan/rowspan tables pending. |
| SVG Image Occlusion (`resvg 0.44` + `roxmltree`) | **Fully Supported** | `ultrax_render::g3_compat_tests::resvg_rasterizes_bounded_svg_occlusion`, `02_svg_canvas_quickjs.png` | Bounded RGBA rasterization + `ViewportTransform` mask alignment under zoom & pan. |
| Canvas Image Occlusion (Sandboxed `rquickjs 0.9`) | **Partially Supported** | `ultrax_render::g3_compat_tests::quickjs_sandbox_captures_canvas_ops_and_kills_infinite_loop` | Supports `getContext('2d')` `fillRect`/`strokeRect`/`clearRect`/`fillText` under 2 MiB RAM + 50 ms timeout cap. Complex `Path2D`/Bezier/WebGL unsupported. |
| Interactive Collapsible Hints | **Partially Supported** | `ultrax_render::tests::cloze_renders_question_hint_and_answer`, JS `style.display` toggle | Declarative & JS `style.display` toggles supported; complex AnKing JS animations pending. |
| Typed-Answer Comparison (`{{type:Field}}`) | **Fully Supported** | `ultrax_render::g3_compat_tests::typed_answer_diff_marks_match_wrong_and_missing`, `03_typed_diff_unicode_guard.png` | Character-level green/red/gray diff; handheld on-screen text entry UX deferred to G4. |
| Unicode, Medical Symbols & Arabic RTL (`cosmic-text 0.12`) | **Partially Supported** | `ultrax_ui::glyph_verification_tests::verifies_actual_rendered_glyph_pixels_for_latin_medical_and_rtl` | Verified non-zero rendered pixels for Latin, Greek/medical (`α β μ ± ≥ ≤ ° → Δ H₂O Ca²⁺`), Arabic RTL. CJK requires CJK fallback font installed on target. |
| Oversized Images (PNG / Baseline & Progressive JPEG) | **Fully Supported** | `EXP-000015`, `EXP-000034`, `EXP-000040` | Streaming PNG (`+3 MiB`), file-backed `djpeg` (`17.1 MiB` aggregate), `jpegtran -copy all` preserving EXIF/ICC. |
| Audio (`[sound:...]`) | **Partially Supported** | `03_typed_diff_unicode_guard.png` | Focusable playback widget rendered; physical ALSA/PipeWire audio output pending Gate G4 hardware. |
| Remote `<script src="http...">` / `<video>` / MathJax | **Unsupported (Non-Silent)** | `ultrax_render::tests::non_silent_placeholders_for_remote_script_and_mathjax`, `03_typed_diff_unicode_guard.png` | Explicitly blocked/flagged with visible on-card warning banner; never silently dropped. |
