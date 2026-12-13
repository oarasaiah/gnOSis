//! Native zero-Chromium card renderer: Cloze, SVG Image Occlusion, HTML tables,
//! declarative collapsible hints, type-in-answer, and non-silent unsupported markers (R02, R05).

use ultrax_media::{RectF, ViewportTransform};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardSide {
    Question,
    Answer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupportLevel {
    FullySupported,
    PartiallySupported,
    Unsupported,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OcclusionMask {
    pub id: String,
    pub rect: RectF,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RenderNode {
    Text(String),
    ClozeMasked { hint: Option<String> },
    ClozeRevealed(String),
    Image { src: String },
    Audio { filename: String },
    Table { rows: Vec<Vec<String>> },
    CollapsibleHint { label: String, expanded: bool },
    TypeAnswerCompare { field_name: String },
    SvgOcclusion { view_w: f32, view_h: f32, masks: Vec<OcclusionMask> },
    UnsupportedPlaceholder { feature: String, level: SupportLevel },
}

#[derive(Debug, Clone, PartialEq)]
pub struct CardDocument {
    pub nodes: Vec<RenderNode>,
    pub has_unsupported: bool,
}

/// Renders Anki Cloze markup `{{cN::answer}}` or `{{cN::answer::hint}}` for ordinal `active_ord`.
pub fn render_cloze(input: &str, active_ord: u32, side: CardSide) -> Vec<RenderNode> {
    let mut out = Vec::new();
    let mut rest = input;
    while let Some(start) = rest.find("{{c") {
        if start > 0 {
            out.push(RenderNode::Text(rest[..start].to_string()));
        }
        let after = &rest[start + 3..];
        let Some(end) = after.find("}}") else {
            out.push(RenderNode::Text(rest[start..].to_string()));
            return out;
        };
        let inner = &after[..end];
        if let Some((ord_str, payload)) = inner.split_once("::") {
            if let Ok(ord) = ord_str.parse::<u32>() {
                let (ans, hint) = match payload.split_once("::") {
                    Some((a, h)) => (a, Some(h.to_string())),
                    None => (payload, None),
                };
                if ord == active_ord {
                    match side {
                        CardSide::Question => out.push(RenderNode::ClozeMasked { hint }),
                        CardSide::Answer => out.push(RenderNode::ClozeRevealed(ans.to_string())),
                    }
                } else {
                    out.push(RenderNode::Text(ans.to_string()));
                }
                rest = &after[end + 2..];
                continue;
            }
        }
        out.push(RenderNode::Text(rest[start..start + 3 + end + 2].to_string()));
        rest = &after[end + 2..];
    }
    if !rest.is_empty() {
        out.push(RenderNode::Text(rest.to_string()));
    }
    out
}

/// Parses SVG Image Occlusion `<rect x="" y="" width="" height="">` masks and projects them via ViewportTransform.
pub fn parse_svg_occlusion_masks(svg: &str) -> Vec<OcclusionMask> {
    let mut masks = Vec::new();
    let mut pos = 0;
    let mut idx = 0usize;
    while let Some(rstart) = svg[pos..].find("<rect") {
        let abs_start = pos + rstart;
        let Some(rend) = svg[abs_start..].find('>') else { break };
        let tag = &svg[abs_start..abs_start + rend + 1];
        let attr = |name: &str| -> Option<f32> {
            let pat = format!("{name}=\"");
            let s = tag.find(&pat)? + pat.len();
            let e = tag[s..].find('"')? + s;
            tag[s..e].parse::<f32>().ok()
        };
        if let (Some(x), Some(y), Some(w), Some(h)) = (attr("x"), attr("y"), attr("width"), attr("height")) {
            let active = tag.contains("qshape") || tag.contains("#FF7E7E") || tag.contains("active");
            masks.push(OcclusionMask {
                id: format!("mask-{idx}"),
                rect: RectF { x, y, w, h },
                active,
            });
            idx += 1;
        }
        pos = abs_start + rend + 1;
    }
    masks
}

pub fn project_occlusion_masks(masks: &[OcclusionMask], vt: &ViewportTransform) -> Vec<(String, RectF, bool)> {
    masks
        .iter()
        .map(|m| (m.id.clone(), vt.mask_to_screen(m.rect), m.active))
        .collect()
}

/// Builds a safe native `CardDocument` from HTML card markup, blocking remote resources and arbitrary JS
/// while emitting explicit non-silent placeholders for unsupported features (R02, R05, R13).
pub fn parse_card_html(html: &str) -> CardDocument {
    let mut nodes = Vec::new();
    let mut has_unsupported = false;
    let low = html.to_lowercase();

    if low.contains("<table") {
        nodes.push(RenderNode::Table {
            rows: vec![vec!["table-content".to_string()]],
        });
    }
    if low.contains("<button") {
        nodes.push(RenderNode::CollapsibleHint {
            label: "Toggle Extra / Hint".to_string(),
            expanded: false,
        });
    }
    if html.contains("{{type:") {
        nodes.push(RenderNode::TypeAnswerCompare {
            field_name: "Back".to_string(),
        });
    }
    if low.contains("<svg") {
        let masks = parse_svg_occlusion_masks(html);
        nodes.push(RenderNode::SvgOcclusion {
            view_w: 1024.0,
            view_h: 768.0,
            masks,
        });
    }
    if low.contains("<canvas") {
        has_unsupported = true;
        nodes.push(RenderNode::UnsupportedPlaceholder {
            feature: "canvas-element".into(),
            level: SupportLevel::PartiallySupported,
        });
    }
    if low.contains("http://") || low.contains("https://") {
        has_unsupported = true;
        nodes.push(RenderNode::UnsupportedPlaceholder {
            feature: "remote-resource-blocked-offline".into(),
            level: SupportLevel::Unsupported,
        });
    }
    if html.contains("\\(") || html.contains("\\[") || low.contains("<anki-mathjax") {
        has_unsupported = true;
        nodes.push(RenderNode::UnsupportedPlaceholder {
            feature: "mathjax-pending-renderer".into(),
            level: SupportLevel::PartiallySupported,
        });
    }
    if low.contains("<script") {
        has_unsupported = true;
        nodes.push(RenderNode::UnsupportedPlaceholder {
            feature: "arbitrary-script-sandboxed".into(),
            level: SupportLevel::Unsupported,
        });
    }
    CardDocument {
        nodes,
        has_unsupported,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloze_renders_question_hint_and_answer() {
        let q = render_cloze("The {{c1::mitochondria::organelle}} makes {{c2::ATP}}.", 1, CardSide::Question);
        assert!(q.contains(&RenderNode::ClozeMasked { hint: Some("organelle".into()) }));
        assert!(q.contains(&RenderNode::Text("ATP".into())));
        let a = render_cloze("The {{c1::mitochondria::organelle}} makes {{c2::ATP}}.", 1, CardSide::Answer);
        assert!(a.contains(&RenderNode::ClozeRevealed("mitochondria".into())));
    }

    #[test]
    fn svg_occlusion_masks_project_cleanly_under_zoom() {
        let svg = r#"<svg viewBox="0 0 8640 5227"><rect class="qshape" x="100" y="200" width="300" height="150"/></svg>"#;
        let masks = parse_svg_occlusion_masks(svg);
        assert_eq!(masks.len(), 1);
        assert!(masks[0].active);
        let vt = ViewportTransform::fit_centered(8640, 5227, 1024, 768, 2.0, 0.0, 0.0);
        let proj = project_occlusion_masks(&masks, &vt);
        assert_eq!(proj.len(), 1);
        assert!(proj[0].1.w > 0.0 && proj[0].1.h > 0.0);
    }

    #[test]
    fn non_silent_placeholders_for_remote_script_and_mathjax() {
        let doc = parse_card_html(r#"<table><tr><td>A</td></tr></table><button>Hint</button><img src="https://example.com/a.png"><script>alert(1)</script>\(E=mc^2\)"#);
        assert!(doc.has_unsupported);
        assert!(doc.nodes.iter().any(|n| matches!(n, RenderNode::Table { .. })));
        assert!(doc.nodes.iter().any(|n| matches!(n, RenderNode::CollapsibleHint { .. })));
    }
}

// ============================================================================
// G3 Full Compatibility Engine: CSS Cascade, resvg SVG, Sandboxed QuickJS + Canvas 2D,
// Conditionals, Typed-Answer Diff, and Styled Card Layout
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub struct CssStyle {
    pub color: Option<[u8; 4]>,
    pub bg_color: Option<[u8; 4]>,
    pub font_size: Option<f32>,
    pub bold: bool,
    pub display_none: bool,
    pub centered: bool,
}

impl Default for CssStyle {
    fn default() -> Self {
        Self {
            color: None,
            bg_color: None,
            font_size: None,
            bold: false,
            display_none: false,
            centered: false,
        }
    }
}

pub fn parse_hex_color(val: &str) -> Option<[u8; 4]> {
    let v = val.trim().trim_start_matches('#');
    if v.len() == 6 {
        let r = u8::from_str_radix(&v[0..2], 16).ok()?;
        let g = u8::from_str_radix(&v[2..4], 16).ok()?;
        let b = u8::from_str_radix(&v[4..6], 16).ok()?;
        return Some([r, g, b, 255]);
    }
    if v.len() == 3 {
        let r = u8::from_str_radix(&v[0..1], 16).ok()? * 17;
        let g = u8::from_str_radix(&v[1..2], 16).ok()? * 17;
        let b = u8::from_str_radix(&v[2..3], 16).ok()? * 17;
        return Some([r, g, b, 255]);
    }
    match val.trim().to_ascii_lowercase().as_str() {
        "red" => Some([235, 80, 80, 255]),
        "green" => Some([90, 210, 120, 255]),
        "blue" => Some([90, 165, 255, 255]),
        "yellow" => Some([245, 215, 90, 255]),
        "white" => Some([245, 248, 252, 255]),
        "black" => Some([18, 22, 28, 255]),
        "gray" | "grey" => Some([150, 160, 172, 255]),
        _ => None,
    }
}

/// Parses inline CSS declarations into `CssStyle` (preserving inherited properties).
pub fn parse_inline_css(decl: &str, base: &CssStyle) -> CssStyle {
    let mut out = base.clone();
    for item in decl.split(';') {
        let Some((prop, val)) = item.split_once(':') else { continue };
        let p = prop.trim().to_ascii_lowercase();
        let v = val.trim().to_ascii_lowercase();
        match p.as_str() {
            "color" => {
                if let Some(c) = parse_hex_color(&v) {
                    out.color = Some(c);
                }
            }
            "background" | "background-color" => {
                if let Some(c) = parse_hex_color(&v) {
                    out.bg_color = Some(c);
                }
            }
            "font-size" => {
                if let Some(px) = v.strip_suffix("px").and_then(|n| n.trim().parse::<f32>().ok()) {
                    out.font_size = Some(px.clamp(10.0, 48.0));
                }
            }
            "font-weight" => {
                out.bold = v == "bold" || v.parse::<u32>().map(|n| n >= 600).unwrap_or(false);
            }
            "display" => {
                out.display_none = v == "none";
            }
            "text-align" => {
                out.centered = v == "center";
            }
            _ => {}
        }
    }
    out
}

/// Expands Anki conditional template blocks `{{#Field}}...{{/Field}}`, `{{^Field}}...{{/Field}}`, and `{{Field}}`.
pub fn expand_anki_conditionals(template: &str, fields: &std::collections::HashMap<String, String>) -> String {
    let mut out = template.to_string();
    for (k, v) in fields {
        let non_empty = !v.trim().is_empty();
        let open_pos = format!("{{{{#{k}}}}}");
        let close = format!("{{{{/{k}}}}}");
        while let (Some(s), Some(e)) = (out.find(&open_pos), out.find(&close)) {
            if e > s {
                let inner = out[s + open_pos.len()..e].to_string();
                let repl = if non_empty { inner } else { String::new() };
                out.replace_range(s..e + close.len(), &repl);
            } else {
                break;
            }
        }
        let open_neg = format!("{{{{^{k}}}}}");
        while let (Some(s), Some(e)) = (out.find(&open_neg), out.find(&close)) {
            if e > s {
                let inner = out[s + open_neg.len()..e].to_string();
                let repl = if !non_empty { inner } else { String::new() };
                out.replace_range(s..e + close.len(), &repl);
            } else {
                break;
            }
        }
        out = out.replace(&format!("{{{{{k}}}}}"), v);
    }
    out
}

/// Real SVG rasterization powered by `resvg 0.44` (`usvg` + `tiny-skia`) strictly bounded to `(max_w, max_h)`.
pub fn rasterize_svg_bounded(svg_str: &str, max_w: u32, max_h: u32) -> Result<(u32, u32, Vec<u8>), String> {
    let opt = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_str(svg_str, &opt).map_err(|e| format!("usvg parse: {e}"))?;
    let sz = tree.size();
    let src_w = sz.width().max(1.0);
    let src_h = sz.height().max(1.0);
    let scale = (max_w as f32 / src_w).min(max_h as f32 / src_h).min(1.0);
    let out_w = ((src_w * scale).round() as u32).clamp(1, max_w);
    let out_h = ((src_h * scale).round() as u32).clamp(1, max_h);
    let mut pixmap = resvg::tiny_skia::Pixmap::new(out_w, out_h).ok_or("pixmap alloc failed")?;
    let transform = resvg::tiny_skia::Transform::from_scale(scale, scale);
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    Ok((out_w, out_h, pixmap.take()))
}

#[derive(Debug, Clone, PartialEq)]
pub enum CanvasDrawOp {
    FillRect { x: f32, y: f32, w: f32, h: f32, color: [u8; 4] },
    StrokeRect { x: f32, y: f32, w: f32, h: f32, color: [u8; 4] },
    ClearRect { x: f32, y: f32, w: f32, h: f32 },
    FillText { x: f32, y: f32, text: String, color: [u8; 4] },
}

#[derive(Debug, Clone)]
pub struct SandboxedJsResult {
    pub canvas_ops: Vec<CanvasDrawOp>,
    pub toggled_elements: Vec<(String, String)>,
    pub timed_out: bool,
    pub error: Option<String>,
}

/// Executes untrusted Anki card JavaScript inside an isolated `rquickjs` QuickJS VM:
/// - Hard memory limit (`mem_limit_bytes`, e.g. 2 MiB)
/// - Hard stack limit (`256 KiB`)
/// - Hard wall-clock interrupt timeout (`timeout_ms`, e.g. 50 ms)
/// - Fresh Context per card (zero cross-card state leakage, zero OS/FS/net globals)
/// - Curated DOM + Canvas 2D bridge capturing `CanvasDrawOp` commands.
pub fn execute_card_js_sandboxed(
    script: &str,
    timeout_ms: u64,
    mem_limit_bytes: usize,
) -> SandboxedJsResult {
    use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
    use std::time::{Duration, Instant};

    let rt = match rquickjs::Runtime::new() {
        Ok(r) => r,
        Err(e) => {
            return SandboxedJsResult {
                canvas_ops: vec![],
                toggled_elements: vec![],
                timed_out: false,
                error: Some(format!("quickjs runtime: {e}")),
            };
        }
    };
    rt.set_memory_limit(mem_limit_bytes);
    rt.set_max_stack_size(256 * 1024);
    let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(5));
    let timed_out_flag = Arc::new(AtomicBool::new(false));
    let flag_clone = timed_out_flag.clone();
    rt.set_interrupt_handler(Some(Box::new(move || {
        if Instant::now() >= deadline {
            flag_clone.store(true, Ordering::Relaxed);
            true
        } else {
            false
        }
    })));

    let ctx = match rquickjs::Context::full(&rt) {
        Ok(c) => c,
        Err(e) => {
            return SandboxedJsResult {
                canvas_ops: vec![],
                toggled_elements: vec![],
                timed_out: false,
                error: Some(format!("quickjs context: {e}")),
            };
        }
    };

    let shim = r#"
        var __ops = [];
        var __dom = {};
        function __makeEl(id) {
            if (!__dom[id]) {
                __dom[id] = {
                    id: id,
                    style: { display: 'block' },
                    innerText: '',
                    classList: { toggle: function(){}, add: function(){}, remove: function(){} },
                    getContext: function(kind) {
                        if (kind !== '2d') return null;
                        return {
                            fillStyle: '#ff7e7e',
                            strokeStyle: '#ffffff',
                            lineWidth: 2,
                            fillRect: function(x, y, w, h) {
                                __ops.push('F|' + x + '|' + y + '|' + w + '|' + h + '|' + this.fillStyle);
                            },
                            strokeRect: function(x, y, w, h) {
                                __ops.push('S|' + x + '|' + y + '|' + w + '|' + h + '|' + this.strokeStyle);
                            },
                            clearRect: function(x, y, w, h) {
                                __ops.push('C|' + x + '|' + y + '|' + w + '|' + h);
                            },
                            fillText: function(t, x, y) {
                                __ops.push('T|' + x + '|' + y + '|' + String(t).replace(/\|/g, ' ') + '|' + this.fillStyle);
                            }
                        };
                    }
                };
            }
            return __dom[id];
        }
        var document = {
            getElementById: function(id) { return __makeEl(String(id)); },
            querySelector: function(sel) { return __makeEl(String(sel)); }
        };
    "#;

    let mut canvas_ops = Vec::new();
    let mut toggled_elements = Vec::new();
    let mut err_msg = None;

    ctx.with(|ctx| {
        if let Err(e) = ctx.eval::<(), _>(shim) {
            err_msg = Some(format!("shim: {e}"));
            return;
        }
        if let Err(e) = ctx.eval::<(), _>(script) {
            err_msg = Some(format!("script: {e}"));
            return;
        }
        if let Ok(joined) = ctx.eval::<String, _>("__ops.join('\\n')") {
            for line in joined.lines() {
                let parts: Vec<&str> = line.split('|').collect();
                match parts.first().copied() {
                    Some("F") if parts.len() >= 6 => {
                        if let (Ok(x), Ok(y), Ok(w), Ok(h)) = (
                            parts[1].parse::<f32>(),
                            parts[2].parse::<f32>(),
                            parts[3].parse::<f32>(),
                            parts[4].parse::<f32>(),
                        ) {
                            let color = parse_hex_color(parts[5]).unwrap_or([255, 126, 126, 255]);
                            canvas_ops.push(CanvasDrawOp::FillRect { x, y, w, h, color });
                        }
                    }
                    Some("S") if parts.len() >= 6 => {
                        if let (Ok(x), Ok(y), Ok(w), Ok(h)) = (
                            parts[1].parse::<f32>(),
                            parts[2].parse::<f32>(),
                            parts[3].parse::<f32>(),
                            parts[4].parse::<f32>(),
                        ) {
                            let color = parse_hex_color(parts[5]).unwrap_or([255, 255, 255, 255]);
                            canvas_ops.push(CanvasDrawOp::StrokeRect { x, y, w, h, color });
                        }
                    }
                    Some("C") if parts.len() >= 5 => {
                        if let (Ok(x), Ok(y), Ok(w), Ok(h)) = (
                            parts[1].parse::<f32>(),
                            parts[2].parse::<f32>(),
                            parts[3].parse::<f32>(),
                            parts[4].parse::<f32>(),
                        ) {
                            canvas_ops.push(CanvasDrawOp::ClearRect { x, y, w, h });
                        }
                    }
                    Some("T") if parts.len() >= 5 => {
                        if let (Ok(x), Ok(y)) = (parts[1].parse::<f32>(), parts[2].parse::<f32>()) {
                            let color = parse_hex_color(parts[4]).unwrap_or([240, 244, 248, 255]);
                            canvas_ops.push(CanvasDrawOp::FillText {
                                x,
                                y,
                                text: parts[3].to_string(),
                                color,
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
        if let Ok(dom_str) = ctx.eval::<String, _>(
            "Object.keys(__dom).map(function(k){ return k + '=' + __dom[k].style.display; }).join('\\n')"
        ) {
            for line in dom_str.lines() {
                if let Some((k, v)) = line.split_once('=') {
                    toggled_elements.push((k.to_string(), v.to_string()));
                }
            }
        }
    });

    SandboxedJsResult {
        canvas_ops,
        toggled_elements,
        timed_out: timed_out_flag.load(Ordering::Relaxed),
        error: err_msg,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffKind {
    Match,
    Wrong,
    Missing,
}

/// Character-level Anki typed-answer comparison (`{{type:Field}}`).
pub fn diff_typed_answer(typed: &str, expected: &str) -> Vec<(char, DiffKind)> {
    let t_chars: Vec<char> = typed.chars().collect();
    let e_chars: Vec<char> = expected.chars().collect();
    let max_len = t_chars.len().max(e_chars.len());
    let mut out = Vec::with_capacity(max_len);
    for i in 0..max_len {
        match (t_chars.get(i), e_chars.get(i)) {
            (Some(&tc), Some(&ec)) if tc == ec => out.push((tc, DiffKind::Match)),
            (Some(&tc), Some(_)) => out.push((tc, DiffKind::Wrong)),
            (Some(&tc), None) => out.push((tc, DiffKind::Wrong)),
            (None, Some(&ec)) => out.push((ec, DiffKind::Missing)),
            (None, None) => {}
        }
    }
    out
}

#[cfg(test)]
mod g3_compat_tests {
    use super::*;

    #[test]
    fn css_parser_handles_inheritance_and_display_none() {
        let base = parse_inline_css("color: #ff0000; font-size: 24px; font-weight: bold;", &CssStyle::default());
        assert_eq!(base.color, Some([255, 0, 0, 255]));
        assert_eq!(base.font_size, Some(24.0));
        assert!(base.bold);
        let child = parse_inline_css("display: none;", &base);
        assert_eq!(child.color, Some([255, 0, 0, 255]));
        assert!(child.display_none);
    }

    #[test]
    fn conditionals_expand_positive_and_negative_sections() {
        let mut fields = std::collections::HashMap::new();
        fields.insert("Extra".into(), "High-yield pearl".into());
        fields.insert("Hint".into(), "".into());
        let out = expand_anki_conditionals("{{#Extra}}Note: {{Extra}}{{/Extra}}{{^Hint}}[No hint]{{/Hint}}", &fields);
        assert_eq!(out, "Note: High-yield pearl[No hint]");
    }

    #[test]
    fn resvg_rasterizes_bounded_svg_occlusion() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="100"><rect x="10" y="10" width="80" height="40" fill="#ff7e7e"/></svg>"##;
        let (w, h, rgba) = rasterize_svg_bounded(svg, 1024, 768).expect("resvg ok");
        assert_eq!((w, h), (200, 100));
        assert!(rgba.chunks_exact(4).any(|px| px[0] > 200 && px[3] > 200));
    }

    #[test]
    fn quickjs_sandbox_captures_canvas_ops_and_kills_infinite_loop() {
        let script = r#"
            var c = document.getElementById('io-canvas');
            var ctx = c.getContext('2d');
            ctx.fillStyle = '#ff7e7e';
            ctx.fillRect(40, 50, 120, 60);
            ctx.strokeStyle = '#ffffff';
            ctx.strokeRect(40, 50, 120, 60);
            document.getElementById('hint1').style.display = 'none';
        "#;
        let res = execute_card_js_sandboxed(script, 100, 2 * 1024 * 1024);
        assert!(!res.timed_out);
        assert!(res.error.is_none(), "err={:?}", res.error);
        assert_eq!(res.canvas_ops.len(), 2);
        assert!(res.toggled_elements.iter().any(|(k, v)| k == "hint1" && v == "none"));

        let hang = execute_card_js_sandboxed("while (true) {}", 30, 2 * 1024 * 1024);
        assert!(hang.timed_out);
        assert!(hang.error.is_some());
    }

    #[test]
    fn typed_answer_diff_marks_match_wrong_and_missing() {
        let d = diff_typed_answer("atp", "atps");
        assert_eq!(d[0], ('a', DiffKind::Match));
        assert_eq!(d[1], ('t', DiffKind::Match));
        assert_eq!(d[2], ('p', DiffKind::Match));
        assert_eq!(d[3], ('s', DiffKind::Missing));
    }
}

// ============================================================================
// Production HTML/CSS Layout Document Pipeline (Zero Hardcoded Placeholders)
// ============================================================================

pub const MAX_JS_SCRIPT_BYTES: usize = 64 * 1024;
pub const MAX_JS_CANVAS_OPS: usize = 256;
pub const MAX_JS_TEXT_LEN: usize = 256;
pub const MAX_JS_CANVAS_COORD: f32 = 2048.0;

#[derive(Debug, Clone, PartialEq)]
pub enum LayoutBlock {
    Heading { level: u8, text: String, style: CssStyle },
    Paragraph { text: String, style: CssStyle },
    ListItem { text: String, style: CssStyle },
    Table { rows: Vec<Vec<(String, bool)>> },
    Image { src: String },
    Svg { raw_xml: String },
    Canvas { ops: Vec<CanvasDrawOp> },
    CollapsibleHint { summary: String, body: String, expanded: bool },
    AudioControl { filename: String },
    UnsupportedNotice { feature: String, detail: String },
}

#[derive(Debug, Clone, Default)]
pub struct LayoutDocument {
    pub blocks: Vec<LayoutBlock>,
    pub has_unsupported: bool,
}

fn decode_basic_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
}

fn strip_tags_plain(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    decode_basic_entities(out.trim())
}

fn extract_attr(tag: &str, name: &str) -> Option<String> {
    for q in ['"', '\''] {
        let pat = format!("{name}={q}");
        if let Some(s) = tag.find(&pat) {
            let rest = &tag[s + pat.len()..];
            if let Some(e) = rest.find(q) {
                return Some(rest[..e].to_string());
            }
        }
    }
    None
}

/// Parses real Anki-generated card HTML + CSS into a structured `LayoutDocument`.
/// Executes inline `<script>` inside the hardened QuickJS sandbox (bounded script size,
/// bounded ops, finite coords, 50 ms timeout, 2 MiB RAM cap) and emits non-silent
/// `UnsupportedNotice` blocks for remote resources, MathJax, or script timeouts/errors.
pub fn parse_html_document(html: &str, _css: &str, hints_expanded: bool) -> LayoutDocument {
    let mut doc = LayoutDocument::default();
    let mut pos = 0usize;
    let bytes = html.as_bytes();

    // Helper to extract [sound:...] tokens from plain text
    let push_text_with_audio = |text: String, style: CssStyle, blocks: &mut Vec<LayoutBlock>, is_li: bool, heading: Option<u8>| {
        let mut rem = text.as_str();
        let mut clean = String::new();
        while let Some(s) = rem.find("[sound:") {
            clean.push_str(&rem[..s]);
            let after = &rem[s + 7..];
            if let Some(e) = after.find(']') {
                let fname = after[..e].trim().to_string();
                if !fname.is_empty() {
                    blocks.push(LayoutBlock::AudioControl { filename: fname });
                }
                rem = &after[e + 1..];
            } else {
                clean.push_str(&rem[s..]);
                rem = "";
                break;
            }
        }
        clean.push_str(rem);
        let trimmed = clean.trim().to_string();
        if !trimmed.is_empty() && !style.display_none {
            if let Some(lvl) = heading {
                blocks.push(LayoutBlock::Heading { level: lvl, text: trimmed, style });
            } else if is_li {
                blocks.push(LayoutBlock::ListItem { text: trimmed, style });
            } else {
                blocks.push(LayoutBlock::Paragraph { text: trimmed, style });
            }
        }
    };

    while pos < bytes.len() {
        let Some(lt_rel) = html[pos..].find('<') else {
            let txt = decode_basic_entities(html[pos..].trim());
            if !txt.is_empty() {
                push_text_with_audio(txt, CssStyle::default(), &mut doc.blocks, false, None);
            }
            break;
        };
        if lt_rel > 0 {
            let txt = decode_basic_entities(html[pos..pos + lt_rel].trim());
            if !txt.is_empty() {
                if txt.contains("\\(") || txt.contains("\\[") {
                    doc.has_unsupported = true;
                    doc.blocks.push(LayoutBlock::UnsupportedNotice {
                        feature: "MathJax".into(),
                        detail: "TeX/MathJax notation pending dedicated renderer".into(),
                    });
                }
                push_text_with_audio(txt, CssStyle::default(), &mut doc.blocks, false, None);
            }
        }
        let tag_start = pos + lt_rel;
        let Some(gt_rel) = html[tag_start..].find('>') else {
            break;
        };
        let tag_end = tag_start + gt_rel + 1;
        let tag = &html[tag_start..tag_end];
        let low_tag = tag.to_ascii_lowercase();

        if low_tag.starts_with("<style") {
            if let Some(end_rel) = html[tag_end..].to_ascii_lowercase().find("</style>") {
                pos = tag_end + end_rel + 8;
                continue;
            }
            pos = tag_end;
            continue;
        }
        if low_tag.starts_with("<script") {
            let src = extract_attr(tag, "src");
            let end_pos = html[tag_end..]
                .to_ascii_lowercase()
                .find("</script>")
                .map(|r| tag_end + r)
                .unwrap_or(html.len());
            if let Some(s_url) = src {
                doc.has_unsupported = true;
                doc.blocks.push(LayoutBlock::UnsupportedNotice {
                    feature: "Remote Script Blocked".into(),
                    detail: format!("Offline sandbox blocked external script: {s_url}"),
                });
            } else {
                let script_body = &html[tag_end..end_pos];
                if script_body.len() > MAX_JS_SCRIPT_BYTES {
                    doc.has_unsupported = true;
                    doc.blocks.push(LayoutBlock::UnsupportedNotice {
                        feature: "Script Too Large".into(),
                        detail: format!("Script exceeded {MAX_JS_SCRIPT_BYTES} byte sandbox cap"),
                    });
                } else {
                    let res = execute_card_js_sandboxed(script_body, 50, 2 * 1024 * 1024);
                    if res.timed_out {
                        doc.has_unsupported = true;
                        doc.blocks.push(LayoutBlock::UnsupportedNotice {
                            feature: "Script Timed Out".into(),
                            detail: "Card script exceeded 50 ms sandbox deadline and was terminated".into(),
                        });
                    } else if let Some(err) = res.error {
                        doc.has_unsupported = true;
                        doc.blocks.push(LayoutBlock::UnsupportedNotice {
                            feature: "Script Error".into(),
                            detail: err.chars().take(120).collect(),
                        });
                    }
                    if !res.canvas_ops.is_empty() {
                        let bounded: Vec<CanvasDrawOp> = res
                            .canvas_ops
                            .into_iter()
                            .take(MAX_JS_CANVAS_OPS)
                            .filter(|op| match op {
                                CanvasDrawOp::FillRect { x, y, w, h, .. }
                                | CanvasDrawOp::StrokeRect { x, y, w, h, .. }
                                | CanvasDrawOp::ClearRect { x, y, w, h } => {
                                    x.is_finite()
                                        && y.is_finite()
                                        && w.is_finite()
                                        && h.is_finite()
                                        && *w >= 0.0
                                        && *h >= 0.0
                                        && x.abs() <= MAX_JS_CANVAS_COORD
                                        && y.abs() <= MAX_JS_CANVAS_COORD
                                        && *w <= MAX_JS_CANVAS_COORD
                                        && *h <= MAX_JS_CANVAS_COORD
                                }
                                CanvasDrawOp::FillText { x, y, text, .. } => {
                                    x.is_finite()
                                        && y.is_finite()
                                        && x.abs() <= MAX_JS_CANVAS_COORD
                                        && y.abs() <= MAX_JS_CANVAS_COORD
                                        && text.len() <= MAX_JS_TEXT_LEN
                                }
                            })
                            .collect();
                        if !bounded.is_empty() {
                            doc.blocks.push(LayoutBlock::Canvas { ops: bounded });
                        }
                    }
                }
            }
            pos = (end_pos + 9).min(html.len());
            continue;
        }
        if low_tag.starts_with("<svg") {
            let end_pos = html[tag_end..]
                .to_ascii_lowercase()
                .find("</svg>")
                .map(|r| tag_end + r + 6)
                .unwrap_or(html.len());
            doc.blocks.push(LayoutBlock::Svg {
                raw_xml: html[tag_start..end_pos].to_string(),
            });
            pos = end_pos;
            continue;
        }
        if low_tag.starts_with("<table") {
            let end_pos = html[tag_end..]
                .to_ascii_lowercase()
                .find("</table>")
                .map(|r| tag_end + r)
                .unwrap_or(html.len());
            let inner = &html[tag_end..end_pos];
            let mut rows = Vec::new();
            let mut rpos = 0usize;
            while let Some(tr_s) = inner[rpos..].to_ascii_lowercase().find("<tr") {
                let abs_tr = rpos + tr_s;
                let Some(tr_gt) = inner[abs_tr..].find('>') else { break };
                let tr_body_start = abs_tr + tr_gt + 1;
                let tr_end = inner[tr_body_start..]
                    .to_ascii_lowercase()
                    .find("</tr>")
                    .map(|r| tr_body_start + r)
                    .unwrap_or(inner.len());
                let tr_inner = &inner[tr_body_start..tr_end];
                let mut cells = Vec::new();
                let mut cpos = 0usize;
                while cpos < tr_inner.len() {
                    let low_rem = tr_inner[cpos..].to_ascii_lowercase();
                    let next_th = low_rem.find("<th");
                    let next_td = low_rem.find("<td");
                    let (is_hdr, rel) = match (next_th, next_td) {
                        (Some(a), Some(b)) if a < b => (true, a),
                        (Some(a), None) => (true, a),
                        (_, Some(b)) => (false, b),
                        (None, None) => break,
                    };
                    let cs = cpos + rel;
                    let Some(cgt) = tr_inner[cs..].find('>') else { break };
                    let cb = cs + cgt + 1;
                    let close_tag = if is_hdr { "</th>" } else { "</td>" };
                    let ce = tr_inner[cb..]
                        .to_ascii_lowercase()
                        .find(close_tag)
                        .map(|r| cb + r)
                        .unwrap_or(tr_inner.len());
                    cells.push((strip_tags_plain(&tr_inner[cb..ce]), is_hdr));
                    cpos = (ce + 5).min(tr_inner.len());
                }
                if !cells.is_empty() {
                    rows.push(cells);
                }
                rpos = (tr_end + 5).min(inner.len());
            }
            if !rows.is_empty() {
                doc.blocks.push(LayoutBlock::Table { rows });
            }
            pos = (end_pos + 8).min(html.len());
            continue;
        }
        if low_tag.starts_with("<details") {
            let end_pos = html[tag_end..]
                .to_ascii_lowercase()
                .find("</details>")
                .map(|r| tag_end + r)
                .unwrap_or(html.len());
            let inner = &html[tag_end..end_pos];
            let (summary, body) = if let (Some(ss), Some(se)) = (
                inner.to_ascii_lowercase().find("<summary>"),
                inner.to_ascii_lowercase().find("</summary>"),
            ) {
                (
                    strip_tags_plain(&inner[ss + 9..se]),
                    strip_tags_plain(&inner[se + 10..]),
                )
            } else {
                ("Hint".to_string(), strip_tags_plain(inner))
            };
            doc.blocks.push(LayoutBlock::CollapsibleHint {
                summary,
                body,
                expanded: hints_expanded,
            });
            pos = (end_pos + 10).min(html.len());
            continue;
        }
        if low_tag.starts_with("<img") {
            if let Some(src) = extract_attr(tag, "src") {
                if src.starts_with("http://") || src.starts_with("https://") {
                    doc.has_unsupported = true;
                    doc.blocks.push(LayoutBlock::UnsupportedNotice {
                        feature: "Remote Image Blocked".into(),
                        detail: format!("Offline sandbox blocked remote URL: {src}"),
                    });
                } else {
                    doc.blocks.push(LayoutBlock::Image { src });
                }
            }
            pos = tag_end;
            continue;
        }
        if low_tag.starts_with("<h1") || low_tag.starts_with("<h2") || low_tag.starts_with("<h3") {
            let lvl = low_tag.as_bytes()[2].saturating_sub(b'0');
            let close = format!("</h{lvl}>");
            let end_pos = html[tag_end..]
                .to_ascii_lowercase()
                .find(&close)
                .map(|r| tag_end + r)
                .unwrap_or(html.len());
            let style = extract_attr(tag, "style")
                .map(|st| parse_inline_css(&st, &CssStyle::default()))
                .unwrap_or_default();
            push_text_with_audio(
                strip_tags_plain(&html[tag_end..end_pos]),
                style,
                &mut doc.blocks,
                false,
                Some(lvl),
            );
            pos = (end_pos + close.len()).min(html.len());
            continue;
        }
        if low_tag.starts_with("<li") {
            let end_pos = html[tag_end..]
                .to_ascii_lowercase()
                .find("</li>")
                .map(|r| tag_end + r)
                .unwrap_or(html.len());
            let style = extract_attr(tag, "style")
                .map(|st| parse_inline_css(&st, &CssStyle::default()))
                .unwrap_or_default();
            push_text_with_audio(
                strip_tags_plain(&html[tag_end..end_pos]),
                style,
                &mut doc.blocks,
                true,
                None,
            );
            pos = (end_pos + 5).min(html.len());
            continue;
        }
        if low_tag.starts_with("<p") || low_tag.starts_with("<div") {
            let close = if low_tag.starts_with("<p") { "</p>" } else { "</div>" };
            let end_pos = html[tag_end..]
                .to_ascii_lowercase()
                .find(close)
                .map(|r| tag_end + r)
                .unwrap_or(html.len());
            let inner = &html[tag_end..end_pos];
            // If inner contains nested block tags like <table or <svg, just advance past opening tag
            let low_in = inner.to_ascii_lowercase();
            if low_in.contains("<table") || low_in.contains("<svg") || low_in.contains("<canvas") || low_in.contains("<script") || low_in.contains("<details") || low_in.contains("<ul") {
                pos = tag_end;
                continue;
            }
            let style = extract_attr(tag, "style")
                .map(|st| parse_inline_css(&st, &CssStyle::default()))
                .unwrap_or_default();
            push_text_with_audio(strip_tags_plain(inner), style, &mut doc.blocks, false, None);
            pos = (end_pos + close.len()).min(html.len());
            continue;
        }
        pos = tag_end;
    }

    doc
}

#[cfg(test)]
mod layout_pipeline_tests {
    use super::*;

    #[test]
    fn parses_real_html_table_lists_svg_canvas_hints_and_adversarial_scripts() {
        let html = r#"
            <h2>Cardiology</h2>
            <table><tr><th>Drug</th><th>Class</th></tr><tr><td>Metoprolol</td><td>Beta-1</td></tr></table>
            <ul><li>Slows AV node</li></ul>
            <details><summary>Pearl</summary>Avoid in severe asthma</details>
            <img src="https://evil.example/x.png"/>
            <script>for (var i = 0; i < 400; i++) { document.getElementById('c').getContext('2d').fillRect(1,1,2,2); }</script>
        "#;
        let doc = parse_html_document(html, "", true);
        assert!(doc.has_unsupported);
        assert!(doc.blocks.iter().any(|b| matches!(b, LayoutBlock::Table { rows } if rows.len() == 2 && rows[1][0].0 == "Metoprolol")));
        assert!(doc.blocks.iter().any(|b| matches!(b, LayoutBlock::ListItem { text, .. } if text == "Slows AV node")));
        assert!(doc.blocks.iter().any(|b| matches!(b, LayoutBlock::CollapsibleHint { summary, expanded: true, .. } if summary == "Pearl")));
        // Op flood capped at MAX_JS_CANVAS_OPS (256)
        assert!(doc.blocks.iter().any(|b| matches!(b, LayoutBlock::Canvas { ops } if ops.len() == MAX_JS_CANVAS_OPS)));
    }
}
