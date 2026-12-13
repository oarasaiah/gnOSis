# ADR-0005: Reusable Native Renderer Library Evaluation (`R02`, `R05`, `R21`)
| Layer | Recommended Candidate | License | ARM64 | Notes |
|---|---|---|---|---|
| HTML Parsing | `html5ever` (already in `Cargo.lock`) | MIT/Apache-2.0 | Yes | Zero new dep; full HTML5 spec compliance. |
| CSS Parsing | `cssparser` (already in `Cargo.lock`) | MPL-2.0 | Yes | Zero new dep; pair with lightweight cascade. |
| Layout | `taffy` (Flexbox + Grid + Block) | MIT | Yes | Pure Rust, tiny footprint, actively maintained. |
| Fonts / Shaping / BiDi | `cosmic-text` (`swash` + `rustybuzz` + `unicode-bidi`) | MIT/Apache-2.0 | Yes | Pure Rust, software glyph rasterization, full Unicode/BiDi. |
| SVG & Image Occlusion | `resvg` + `usvg` + `tiny-skia` | MPL-2.0 / BSD | Yes | Full SVG spec into 3 MiB RGBA framebuffer. |
| Sandboxed JS / Canvas IO | `rquickjs` (QuickJS) | MIT | Yes | ~1–2 MiB RAM, zero OS/FS/net bindings by default; ideal for AnKing toggles & Canvas 2D draw-call capture. |
| Math | Pre-render SVG/PNG or `typst` TeX subset | Apache-2.0 | Yes | Lower immediate priority (0 desktop / 1 AnKing note); extensible without Chromium. |
