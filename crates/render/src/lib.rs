//! Native zero-Chromium card renderer powered by `html5ever 0.40`, `cssparser 0.38`,
//! `roxmltree 0.21`, `resvg 0.44`, and sandboxed `rquickjs 0.9` (R02, R05).

use std::cell::RefCell;
use std::collections::HashMap;

use cssparser::{Parser as CssParser, Token as CssToken};
use html5ever::tendril::StrTendril;
use html5ever::tokenizer::{
    BufferQueue, Tag, TagKind, Token as HtmlToken, TokenSink, TokenSinkResult, Tokenizer,
    TokenizerOpts,
};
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

/// Renders raw Anki Cloze markup `{{cN::answer}}` or `{{cN::answer::hint}}` for ordinal `active_ord`.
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

/// Parses SVG Image Occlusion `<rect>` masks using real `roxmltree 0.21` XML parsing.
pub fn parse_svg_occlusion_masks(svg: &str) -> Vec<OcclusionMask> {
    let Ok(doc) = roxmltree::Document::parse(svg) else {
        return Vec::new();
    };
    let mut masks = Vec::new();
    let mut idx = 0usize;
    for node in doc.descendants() {
        if !node.is_element() || node.tag_name().name() != "rect" {
            continue;
        }
        let f_attr = |k: &str| node.attribute(k).and_then(|v| v.trim().parse::<f32>().ok());
        if let (Some(x), Some(y), Some(w), Some(h)) =
            (f_attr("x"), f_attr("y"), f_attr("width"), f_attr("height"))
        {
            let cls = node.attribute("class").unwrap_or("");
            let fill = node.attribute("fill").unwrap_or("");
            let style = node.attribute("style").unwrap_or("");
            let active = cls.contains("qshape")
                || cls.contains("active")
                || fill.eq_ignore_ascii_case("#ff7e7e")
                || style.to_ascii_lowercase().contains("#ff7e7e");
            let id = node
                .attribute("id")
                .map(|s| s.to_string())
                .unwrap_or_else(|| format!("mask-{idx}"));
            masks.push(OcclusionMask {
                id,
                rect: RectF { x, y, w, h },
                active,
            });
            idx += 1;
        }
    }
    masks
}

pub fn project_occlusion_masks(
    masks: &[OcclusionMask],
    vt: &ViewportTransform,
) -> Vec<(String, RectF, bool)> {
    masks
        .iter()
        .map(|m| (m.id.clone(), vt.mask_to_screen(m.rect), m.active))
        .collect()
}

/// Legacy summary helper preserved for compatibility tests.
pub fn parse_card_html(html: &str) -> CardDocument {
    let doc = parse_html_document(html, "", false);
    let mut nodes = Vec::new();
    for b in &doc.blocks {
        match b {
            LayoutBlock::Heading { text, .. } | LayoutBlock::Paragraph { text, .. } => {
                nodes.push(RenderNode::Text(text.clone()));
            }
            LayoutBlock::Table { rows } => {
                nodes.push(RenderNode::Table {
                    rows: rows
                        .iter()
                        .map(|r| r.iter().map(|(c, _)| c.clone()).collect())
                        .collect(),
                });
            }
            LayoutBlock::AudioControl { filename } => {
                nodes.push(RenderNode::Audio {
                    filename: filename.clone(),
                });
            }
            LayoutBlock::Image { src } => {
                nodes.push(RenderNode::Image { src: src.clone() });
            }
            LayoutBlock::CollapsibleHint {
                summary, expanded, ..
            } => {
                nodes.push(RenderNode::CollapsibleHint {
                    label: summary.clone(),
                    expanded: *expanded,
                });
            }
            LayoutBlock::UnsupportedNotice { feature, .. } => {
                nodes.push(RenderNode::UnsupportedPlaceholder {
                    feature: feature.clone(),
                    level: SupportLevel::Unsupported,
                });
            }
            _ => {}
        }
    }
    CardDocument {
        nodes,
        has_unsupported: doc.has_unsupported,
    }
}

// ============================================================================
// Real CSS Parser & Cascade Engine (`cssparser 0.38`)
// ============================================================================

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CssStyle {
    pub color: Option<[u8; 4]>,
    pub background_color: Option<[u8; 4]>,
    pub font_size: Option<f32>,
    pub bold: bool,
    pub italic: bool,
    pub text_align: Option<String>,
    pub display_none: bool,
    pub position_absolute: bool,
}

#[derive(Debug, Clone)]
pub struct CssRule {
    pub selector: String,
    pub decls: Vec<(String, String)>,
}

#[derive(Debug, Clone, Default)]
pub struct CssStylesheet {
    pub vars: HashMap<String, String>,
    pub rules: Vec<CssRule>,
}

pub fn parse_hex_color(s: &str) -> Option<[u8; 4]> {
    let s = s.trim().trim_start_matches('#');
    if s.len() == 6 {
        let r = u8::from_str_radix(&s[0..2], 16).ok()?;
        let g = u8::from_str_radix(&s[2..4], 16).ok()?;
        let b = u8::from_str_radix(&s[4..6], 16).ok()?;
        Some([r, g, b, 255])
    } else if s.len() == 3 {
        let r = u8::from_str_radix(&s[0..1], 16).ok()? * 17;
        let g = u8::from_str_radix(&s[1..2], 16).ok()? * 17;
        let b = u8::from_str_radix(&s[2..3], 16).ok()? * 17;
        Some([r, g, b, 255])
    } else {
        None
    }
}

fn parse_css_color(val: &str) -> Option<[u8; 4]> {
    let v = val.trim().to_ascii_lowercase();
    if v.starts_with('#') {
        return parse_hex_color(&v);
    }
    match v.as_str() {
        "red" => Some([235, 85, 85, 255]),
        "blue" => Some([110, 195, 255, 255]),
        "green" => Some([120, 235, 155, 255]),
        "yellow" => Some([245, 215, 95, 255]),
        "white" => Some([245, 248, 252, 255]),
        "black" => Some([20, 24, 30, 255]),
        "gray" | "grey" => Some([165, 175, 190, 255]),
        "orange" => Some([250, 175, 90, 255]),
        _ => None,
    }
}

fn resolve_css_var(val: &str, vars: &HashMap<String, String>) -> String {
    let trimmed = val.trim();
    if let Some(inner) = trimmed.strip_prefix("var(").and_then(|s| s.strip_suffix(')')) {
        let (name, fallback) = match inner.split_once(',') {
            Some((n, fb)) => (n.trim(), Some(fb.trim())),
            None => (inner.trim(), None),
        };
        if let Some(found) = vars.get(name) {
            return found.clone();
        }
        if let Some(fb) = fallback {
            return fb.to_string();
        }
    }
    trimmed.to_string()
}

fn parse_declarations_with_cssparser(input: &str) -> Vec<(String, String)> {
    let mut parser = CssParser::new(input);
    let mut decls = Vec::new();
    let mut cur_prop: Option<String> = None;
    let mut cur_val = String::new();

    while !parser.is_exhausted() {
        let tok = match parser.next_including_whitespace() {
            Ok(t) => t.clone(),
            Err(_) => break,
        };
        match tok {
            CssToken::Colon if cur_prop.is_none() => {
                let prop = cur_val.trim().to_ascii_lowercase();
                if !prop.is_empty() {
                    cur_prop = Some(prop);
                }
                cur_val.clear();
            }
            CssToken::Semicolon => {
                if let Some(prop) = cur_prop.take() {
                    let v = cur_val.trim().to_string();
                    if !v.is_empty() {
                        decls.push((prop, v));
                    }
                }
                cur_val.clear();
            }
            CssToken::Ident(s) => cur_val.push_str(&s),
            CssToken::IDHash(s) | CssToken::Hash(s) => {
                cur_val.push('#');
                cur_val.push_str(&s);
            }
            CssToken::Dimension { value, unit, .. } => {
                cur_val.push_str(&format!("{value}{unit}"));
            }
            CssToken::Number { value, .. } => cur_val.push_str(&format!("{value}")),
            CssToken::Percentage { unit_value, .. } => {
                cur_val.push_str(&format!("{}%", unit_value * 100.0));
            }
            CssToken::Function(name) => {
                cur_val.push_str(&name);
                cur_val.push('(');
                let _ = parser.parse_nested_block(|nested| -> Result<(), cssparser::ParseError<()>> {
                    while !nested.is_exhausted() {
                        match nested.next_including_whitespace() {
                            Ok(CssToken::Ident(s)) => cur_val.push_str(&s),
                            Ok(CssToken::IDHash(s)) | Ok(CssToken::Hash(s)) => {
                                cur_val.push('#');
                                cur_val.push_str(&s);
                            }
                            Ok(CssToken::Comma) => cur_val.push(','),
                            Ok(CssToken::WhiteSpace(_)) => cur_val.push(' '),
                            Ok(CssToken::Number { value, .. }) => cur_val.push_str(&format!("{value}")),
                            Ok(CssToken::Dimension { value, unit, .. }) => {
                                cur_val.push_str(&format!("{value}{unit}"));
                            }
                            Ok(_) => {}
                            Err(_) => break,
                        }
                    }
                    Ok(())
                });
                cur_val.push(')');
            }
            CssToken::WhiteSpace(_) => {
                if !cur_val.ends_with(' ') && !cur_val.is_empty() {
                    cur_val.push(' ');
                }
            }
            CssToken::Delim(c) => cur_val.push(c),
            CssToken::QuotedString(s) => cur_val.push_str(&s),
            _ => {}
        }
    }
    if let Some(prop) = cur_prop.take() {
        let v = cur_val.trim().to_string();
        if !v.is_empty() {
            decls.push((prop, v));
        }
    }
    decls
}

fn apply_decls(style: &mut CssStyle, decls: &[(String, String)], vars: &HashMap<String, String>) {
    for (prop, raw_val) in decls {
        let val = resolve_css_var(raw_val, vars);
        let low = val.to_ascii_lowercase();
        match prop.as_str() {
            "color" => {
                if let Some(c) = parse_css_color(&val) {
                    style.color = Some(c);
                }
            }
            "background-color" | "background" => {
                if let Some(c) = parse_css_color(&val) {
                    style.background_color = Some(c);
                }
            }
            "font-size" => {
                if let Some(px) = low.strip_suffix("px").and_then(|n| n.trim().parse::<f32>().ok()) {
                    style.font_size = Some(px.clamp(10.0, 64.0));
                } else if let Some(em) = low.strip_suffix("em").and_then(|n| n.trim().parse::<f32>().ok()) {
                    style.font_size = Some((18.0 * em).clamp(10.0, 64.0));
                }
            }
            "font-weight" => {
                style.bold = low == "bold" || low.parse::<u32>().map(|n| n >= 600).unwrap_or(false);
            }
            "font-style" => {
                style.italic = low == "italic" || low == "oblique";
            }
            "text-align" => {
                style.text_align = Some(low);
            }
            "display" => {
                style.display_none = low == "none";
            }
            "position" => {
                style.position_absolute = low == "absolute";
            }
            _ => {}
        }
    }
}

impl CssStylesheet {
    /// Parses a CSS stylesheet using `cssparser 0.38` into rules and `--custom-properties`.
    pub fn parse(css: &str) -> Self {
        let mut sheet = Self::default();
        // Default Anki cloze highlight so real `render_existing_card` cloze spans stand out clearly
        sheet.rules.push(CssRule {
            selector: ".cloze".to_string(),
            decls: vec![
                ("color".into(), "#6ec3ff".into()),
                ("font-weight".into(), "bold".into()),
            ],
        });
        sheet.merge(css);
        sheet
    }

    pub fn merge(&mut self, css: &str) {
        let mut parser = CssParser::new(css);
        let mut sel_buf = String::new();
        while !parser.is_exhausted() {
            let tok = match parser.next_including_whitespace() {
                Ok(t) => t.clone(),
                Err(_) => break,
            };
            match tok {
                CssToken::CurlyBracketBlock => {
                    let selectors = sel_buf.trim().to_string();
                    sel_buf.clear();
                    let mut body_raw = String::new();
                    let _ = parser.parse_nested_block(|nested| -> Result<(), cssparser::ParseError<()>> {
                        let start = nested.position();
                        while !nested.is_exhausted() {
                            if nested.next_including_whitespace().is_err() {
                                break;
                            }
                        }
                        body_raw.push_str(nested.slice_from(start));
                        Ok(())
                    });
                    let decls = parse_declarations_with_cssparser(&body_raw);
                    for (k, v) in &decls {
                        if k.starts_with("--") {
                            self.vars.insert(k.clone(), v.clone());
                        }
                    }
                    for single_sel in selectors.split(',') {
                        let s = single_sel.trim();
                        if !s.is_empty() && !s.starts_with('@') {
                            self.rules.push(CssRule {
                                selector: s.to_ascii_lowercase(),
                                decls: decls.clone(),
                            });
                        }
                    }
                }
                CssToken::AtKeyword(kw) => {
                    sel_buf.push('@');
                    sel_buf.push_str(&kw);
                }
                CssToken::Ident(s) => sel_buf.push_str(&s),
                CssToken::IDHash(s) | CssToken::Hash(s) => {
                    sel_buf.push('#');
                    sel_buf.push_str(&s);
                }
                CssToken::Delim(c) => sel_buf.push(c),
                CssToken::Comma => sel_buf.push(','),
                CssToken::Colon => sel_buf.push(':'),
                CssToken::WhiteSpace(_) => {
                    if !sel_buf.ends_with(' ') && !sel_buf.is_empty() {
                        sel_buf.push(' ');
                    }
                }
                _ => {}
            }
        }
    }

    pub fn resolve_style(
        &self,
        tag: &str,
        id: Option<&str>,
        classes: &[&str],
        inline_style: Option<&str>,
        parent: &CssStyle,
    ) -> CssStyle {
        let mut style = parent.clone();
        // Non-inherited properties reset per element
        style.display_none = false;
        style.position_absolute = false;
        style.background_color = None;

        for rule in &self.rules {
            // Match the rightmost compound selector part (e.g. `.card .cloze` -> `.cloze`)
            let target = rule.selector.split_whitespace().last().unwrap_or("");
            if selector_matches(target, tag, id, classes) {
                apply_decls(&mut style, &rule.decls, &self.vars);
            }
        }
        if let Some(inline) = inline_style {
            let decls = parse_declarations_with_cssparser(inline);
            apply_decls(&mut style, &decls, &self.vars);
        }
        style
    }
}

fn selector_matches(sel: &str, tag: &str, id: Option<&str>, classes: &[&str]) -> bool {
    if sel.is_empty() {
        return false;
    }
    if sel == "*" {
        return true;
    }
    if let Some(req_id) = sel.strip_prefix('#') {
        return id.map(|i| i.eq_ignore_ascii_case(req_id)).unwrap_or(false);
    }
    if let Some(req_cls) = sel.strip_prefix('.') {
        return classes.iter().any(|c| c.eq_ignore_ascii_case(req_cls));
    }
    if let Some((req_tag, req_cls)) = sel.split_once('.') {
        return tag.eq_ignore_ascii_case(req_tag)
            && classes.iter().any(|c| c.eq_ignore_ascii_case(req_cls));
    }
    if let Some((req_tag, req_id)) = sel.split_once('#') {
        return tag.eq_ignore_ascii_case(req_tag)
            && id.map(|i| i.eq_ignore_ascii_case(req_id)).unwrap_or(false);
    }
    tag.eq_ignore_ascii_case(sel)
}

/// Parses inline CSS declarations using `cssparser 0.38` with inheritance from `parent`.
pub fn parse_inline_css(inline: &str, parent: &CssStyle) -> CssStyle {
    let mut style = parent.clone();
    let decls = parse_declarations_with_cssparser(inline);
    apply_decls(&mut style, &decls, &HashMap::new());
    style
}

/// Evaluates Anki conditional template blocks `{{#Field}}...{{/Field}}` and `{{^Field}}...{{/Field}}`.
pub fn expand_anki_conditionals(template: &str, fields: &HashMap<String, String>) -> String {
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
pub fn rasterize_svg_bounded(
    svg_str: &str,
    max_w: u32,
    max_h: u32,
) -> Result<(u32, u32, Vec<u8>), String> {
    let opt = resvg::usvg::Options::default();
    let tree =
        resvg::usvg::Tree::from_str(svg_str, &opt).map_err(|e| format!("usvg parse: {e}"))?;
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

// ============================================================================
// Sandboxed QuickJS Engine (`rquickjs 0.9`) with Structured JSON Bridge
// ============================================================================

pub const MAX_JS_SCRIPT_BYTES: usize = 64 * 1024;
pub const MAX_JS_CANVAS_OPS: usize = 256;
pub const MAX_JS_TEXT_LEN: usize = 256;
pub const MAX_JS_CANVAS_COORD: f32 = 2048.0;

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

fn filter_canvas_op(op: CanvasDrawOp) -> Option<CanvasDrawOp> {
    match &op {
        CanvasDrawOp::FillRect { x, y, w, h, .. }
        | CanvasDrawOp::StrokeRect { x, y, w, h, .. }
        | CanvasDrawOp::ClearRect { x, y, w, h } => {
            if x.is_finite()
                && y.is_finite()
                && w.is_finite()
                && h.is_finite()
                && *w >= 0.0
                && *h >= 0.0
                && x.abs() <= MAX_JS_CANVAS_COORD
                && y.abs() <= MAX_JS_CANVAS_COORD
                && *w <= MAX_JS_CANVAS_COORD
                && *h <= MAX_JS_CANVAS_COORD
            {
                Some(op)
            } else {
                None
            }
        }
        CanvasDrawOp::FillText { x, y, text, .. } => {
            if x.is_finite()
                && y.is_finite()
                && x.abs() <= MAX_JS_CANVAS_COORD
                && y.abs() <= MAX_JS_CANVAS_COORD
                && text.len() <= MAX_JS_TEXT_LEN
            {
                Some(op)
            } else {
                None
            }
        }
    }
}

/// Executes untrusted Anki card JavaScript inside an isolated `rquickjs` QuickJS VM:
/// - Hard memory limit (`mem_limit_bytes`, e.g. 2 MiB) & stack limit (`256 KiB`)
/// - Hard wall-clock interrupt timeout (`timeout_ms`, e.g. 50 ms)
/// - Fresh Context per card (zero cross-card leakage, zero OS/FS/net globals)
/// - Structured object extraction directly from QuickJS arrays (no `|` delimiter corruption!)
pub fn execute_card_js_sandboxed(
    script: &str,
    timeout_ms: u64,
    mem_limit_bytes: usize,
) -> SandboxedJsResult {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    use std::time::{Duration, Instant};

    if script.len() > MAX_JS_SCRIPT_BYTES {
        return SandboxedJsResult {
            canvas_ops: vec![],
            toggled_elements: vec![],
            timed_out: false,
            error: Some(format!("script exceeds {MAX_JS_SCRIPT_BYTES} byte limit")),
        };
    }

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
                    classList: {
                        _set: {},
                        toggle: function(c){ this._set[c] = !this._set[c]; },
                        add: function(c){ this._set[c] = true; },
                        remove: function(c){ delete this._set[c]; }
                    },
                    getContext: function(kind) {
                        if (kind !== '2d') return null;
                        return {
                            fillStyle: '#ff7e7e',
                            strokeStyle: '#ffffff',
                            lineWidth: 2,
                            fillRect: function(x, y, w, h) {
                                if (__ops.length < 512) __ops.push({k:'F', x:Number(x), y:Number(y), w:Number(w), h:Number(h), c:String(this.fillStyle)});
                            },
                            strokeRect: function(x, y, w, h) {
                                if (__ops.length < 512) __ops.push({k:'S', x:Number(x), y:Number(y), w:Number(w), h:Number(h), c:String(this.strokeStyle)});
                            },
                            clearRect: function(x, y, w, h) {
                                if (__ops.length < 512) __ops.push({k:'C', x:Number(x), y:Number(y), w:Number(w), h:Number(h)});
                            },
                            fillText: function(t, x, y) {
                                if (__ops.length < 512) __ops.push({k:'T', x:Number(x), y:Number(y), t:String(t), c:String(this.fillStyle)});
                            }
                        };
                    }
                };
            }
            return __dom[id];
        }
        var document = {
            getElementById: function(id) { return __makeEl(String(id)); },
            querySelector: function(sel) { return __makeEl(String(sel).replace(/^#/, '')); }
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
        if let Ok(arr) = ctx.eval::<rquickjs::Array, _>("__ops") {
            for item in arr.iter::<rquickjs::Object>().flatten() {
                if canvas_ops.len() >= MAX_JS_CANVAS_OPS {
                    break;
                }
                let kind: String = item.get("k").unwrap_or_default();
                let op = match kind.as_str() {
                    "F" => {
                        let (x, y, w, h) = (
                            item.get::<_, f64>("x").unwrap_or(f64::NAN) as f32,
                            item.get::<_, f64>("y").unwrap_or(f64::NAN) as f32,
                            item.get::<_, f64>("w").unwrap_or(f64::NAN) as f32,
                            item.get::<_, f64>("h").unwrap_or(f64::NAN) as f32,
                        );
                        let c: String = item.get("c").unwrap_or_default();
                        let color = parse_css_color(&c).unwrap_or([255, 126, 126, 255]);
                        Some(CanvasDrawOp::FillRect { x, y, w, h, color })
                    }
                    "S" => {
                        let (x, y, w, h) = (
                            item.get::<_, f64>("x").unwrap_or(f64::NAN) as f32,
                            item.get::<_, f64>("y").unwrap_or(f64::NAN) as f32,
                            item.get::<_, f64>("w").unwrap_or(f64::NAN) as f32,
                            item.get::<_, f64>("h").unwrap_or(f64::NAN) as f32,
                        );
                        let c: String = item.get("c").unwrap_or_default();
                        let color = parse_css_color(&c).unwrap_or([255, 255, 255, 255]);
                        Some(CanvasDrawOp::StrokeRect { x, y, w, h, color })
                    }
                    "C" => {
                        let (x, y, w, h) = (
                            item.get::<_, f64>("x").unwrap_or(f64::NAN) as f32,
                            item.get::<_, f64>("y").unwrap_or(f64::NAN) as f32,
                            item.get::<_, f64>("w").unwrap_or(f64::NAN) as f32,
                            item.get::<_, f64>("h").unwrap_or(f64::NAN) as f32,
                        );
                        Some(CanvasDrawOp::ClearRect { x, y, w, h })
                    }
                    "T" => {
                        let (x, y) = (
                            item.get::<_, f64>("x").unwrap_or(f64::NAN) as f32,
                            item.get::<_, f64>("y").unwrap_or(f64::NAN) as f32,
                        );
                        let text: String = item.get("t").unwrap_or_default();
                        let c: String = item.get("c").unwrap_or_default();
                        let color = parse_css_color(&c).unwrap_or([240, 244, 248, 255]);
                        Some(CanvasDrawOp::FillText { x, y, text, color })
                    }
                    _ => None,
                };
                if let Some(valid) = op.and_then(filter_canvas_op) {
                    canvas_ops.push(valid);
                }
            }
        }
        if let Ok(dom_arr) = ctx.eval::<rquickjs::Array, _>(
            "Object.keys(__dom).map(function(k){ return [k, String(__dom[k].style.display)]; })",
        ) {
            for pair in dom_arr.iter::<rquickjs::Array>().flatten() {
                if let (Ok(k), Ok(v)) = (pair.get::<String>(0), pair.get::<String>(1)) {
                    toggled_elements.push((k, v));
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

// ============================================================================
// Production HTML5 Tokenizer (`html5ever 0.40`) -> DOM -> LayoutDocument
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub enum LayoutBlock {
    Heading { level: u8, text: String, style: CssStyle },
    Paragraph { text: String, style: CssStyle },
    ListItem { text: String, style: CssStyle },
    Table { rows: Vec<Vec<(String, bool)>> },
    Image { src: String },
    ImageOcclusionStack { base_src: String, mask_svg_src: String },
    Svg { raw_xml: String },
    Canvas { ops: Vec<CanvasDrawOp> },
    CollapsibleHint { summary: String, body: String, expanded: bool },
    AudioControl { filename: String },
    HorizontalRule,
    UnsupportedNotice { feature: String, detail: String },
}

#[derive(Debug, Clone, Default)]
pub struct LayoutDocument {
    pub blocks: Vec<LayoutBlock>,
    pub has_unsupported: bool,
}

#[derive(Debug, Clone)]
enum DomNode {
    Element {
        tag: String,
        attrs: HashMap<String, String>,
        children: Vec<DomNode>,
    },
    Text(String),
}

struct DomBuilderSink {
    stack: RefCell<Vec<DomNode>>,
}

impl DomBuilderSink {
    fn new() -> Self {
        Self {
            stack: RefCell::new(vec![DomNode::Element {
                tag: "root".to_string(),
                attrs: HashMap::new(),
                children: Vec::new(),
            }]),
        }
    }

    fn into_root(self) -> Vec<DomNode> {
        let mut stack = self.stack.into_inner();
        while stack.len() > 1 {
            if let Some(child) = stack.pop() {
                if let Some(DomNode::Element { children, .. }) = stack.last_mut() {
                    children.push(child);
                }
            }
        }
        match stack.pop() {
            Some(DomNode::Element { children, .. }) => children,
            _ => Vec::new(),
        }
    }
}

fn is_void_tag(tag: &str) -> bool {
    matches!(
        tag,
        "br" | "hr" | "img" | "input" | "meta" | "link" | "area" | "base" | "col" | "source" | "wbr"
    )
}

impl TokenSink for DomBuilderSink {
    type Handle = ();

    fn process_token(&self, token: HtmlToken, _line_number: u64) -> TokenSinkResult<Self::Handle> {
        let mut stack = self.stack.borrow_mut();
        match token {
            HtmlToken::TagToken(Tag {
                kind: TagKind::StartTag,
                name,
                self_closing,
                attrs,
                ..
            }) => {
                let tag = name.to_string().to_ascii_lowercase();
                let mut attr_map = HashMap::new();
                for a in attrs {
                    attr_map.insert(
                        a.name.local.to_string().to_ascii_lowercase(),
                        a.value.to_string(),
                    );
                }
                let node = DomNode::Element {
                    tag: tag.clone(),
                    attrs: attr_map,
                    children: Vec::new(),
                };
                if self_closing || is_void_tag(&tag) {
                    if let Some(DomNode::Element { children, .. }) = stack.last_mut() {
                        children.push(node);
                    }
                } else {
                    stack.push(node);
                }
            }
            HtmlToken::TagToken(Tag {
                kind: TagKind::EndTag,
                name,
                ..
            }) => {
                let tag = name.to_string().to_ascii_lowercase();
                if let Some(pos) = stack
                    .iter()
                    .rposition(|n| matches!(n, DomNode::Element { tag: t, .. } if t == &tag))
                {
                    if pos > 0 {
                        while stack.len() > pos {
                            if let Some(node) = stack.pop() {
                                if let Some(DomNode::Element { children, .. }) = stack.last_mut() {
                                    children.push(node);
                                }
                            }
                        }
                    }
                }
            }
            HtmlToken::CharacterTokens(s) => {
                if let Some(DomNode::Element { children, .. }) = stack.last_mut() {
                    if let Some(DomNode::Text(prev)) = children.last_mut() {
                        prev.push_str(&s);
                    } else {
                        children.push(DomNode::Text(s.to_string()));
                    }
                }
            }
            _ => {}
        }
        TokenSinkResult::Continue
    }
}

fn parse_dom_html5(html: &str) -> Vec<DomNode> {
    let sink = DomBuilderSink::new();
    let tok = Tokenizer::new(sink, TokenizerOpts::default());
    let buf = BufferQueue::default();
    buf.push_back(StrTendril::from(html));
    let _ = tok.feed(&buf);
    tok.end();
    tok.sink.into_root()
}

fn collect_plain_text(nodes: &[DomNode], out: &mut String) {
    for n in nodes {
        match n {
            DomNode::Text(t) => out.push_str(t),
            DomNode::Element { tag, children, .. } => {
                if tag == "br" {
                    out.push('\n');
                } else if tag != "script" && tag != "style" {
                    collect_plain_text(children, out);
                }
            }
        }
    }
}

fn serialize_svg_node(node: &DomNode, out: &mut String) {
    match node {
        DomNode::Text(t) => out.push_str(t),
        DomNode::Element {
            tag,
            attrs,
            children,
        } => {
            out.push('<');
            out.push_str(tag);
            for (k, v) in attrs {
                out.push(' ');
                out.push_str(k);
                out.push_str("=\"");
                out.push_str(&v.replace('"', "&quot;"));
                out.push('"');
            }
            if children.is_empty() {
                out.push_str("/>");
            } else {
                out.push('>');
                for c in children {
                    serialize_svg_node(c, out);
                }
                out.push_str("</");
                out.push_str(tag);
                out.push('>');
            }
        }
    }
}

fn push_text_with_audio(
    text: String,
    style: CssStyle,
    doc: &mut LayoutDocument,
    is_list_item: bool,
    heading_level: Option<u8>,
) {
    let mut rem = text.as_str();
    let mut clean = String::new();
    while let Some(s) = rem.find("[sound:") {
        clean.push_str(&rem[..s]);
        if let Some(e) = rem[s + 7..].find(']') {
            let fname = rem[s + 7..s + 7 + e].trim().to_string();
            if !fname.is_empty() {
                doc.blocks.push(LayoutBlock::AudioControl { filename: fname });
            }
            rem = &rem[s + 7 + e + 1..];
        } else {
            clean.push_str(&rem[s..]);
            rem = "";
        }
    }
    clean.push_str(rem);
    let trimmed = clean.trim().to_string();
    if trimmed.is_empty() {
        return;
    }
    if trimmed.contains("\\(") || trimmed.contains("\\[") {
        doc.has_unsupported = true;
        doc.blocks.push(LayoutBlock::UnsupportedNotice {
            feature: "MathJax".into(),
            detail: "TeX/MathJax notation pending dedicated renderer".into(),
        });
    }
    if let Some(lvl) = heading_level {
        doc.blocks.push(LayoutBlock::Heading {
            level: lvl,
            text: trimmed,
            style,
        });
    } else if is_list_item {
        doc.blocks.push(LayoutBlock::ListItem {
            text: trimmed,
            style,
        });
    } else {
        doc.blocks.push(LayoutBlock::Paragraph {
            text: trimmed,
            style,
        });
    }
}

fn collect_styles_and_scripts(
    nodes: &[DomNode],
    sheet: &mut CssStylesheet,
    js_dom_display: &mut HashMap<String, String>,
    canvas_blocks: &mut Vec<LayoutBlock>,
    doc: &mut LayoutDocument,
) {
    for n in nodes {
        if let DomNode::Element {
            tag,
            attrs,
            children,
        } = n
        {
            if tag == "style" {
                let mut css_txt = String::new();
                for c in children {
                    if let DomNode::Text(t) = c {
                        css_txt.push_str(t);
                    }
                }
                sheet.merge(&css_txt);
            } else if tag == "script" {
                if let Some(src) = attrs.get("src") {
                    doc.has_unsupported = true;
                    doc.blocks.push(LayoutBlock::UnsupportedNotice {
                        feature: "Remote Script Blocked".into(),
                        detail: format!("Offline sandbox blocked external script: {src}"),
                    });
                } else {
                    let mut script_body = String::new();
                    for c in children {
                        if let DomNode::Text(t) = c {
                            script_body.push_str(t);
                        }
                    }
                    if script_body.len() > MAX_JS_SCRIPT_BYTES {
                        doc.has_unsupported = true;
                        doc.blocks.push(LayoutBlock::UnsupportedNotice {
                            feature: "Script Too Large".into(),
                            detail: format!("Script exceeded {MAX_JS_SCRIPT_BYTES} byte sandbox cap"),
                        });
                    } else if !script_body.trim().is_empty() {
                        let res = execute_card_js_sandboxed(&script_body, 50, 2 * 1024 * 1024);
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
                        for (id, disp) in res.toggled_elements {
                            js_dom_display.insert(id, disp);
                        }
                        if !res.canvas_ops.is_empty() {
                            canvas_blocks.push(LayoutBlock::Canvas {
                                ops: res.canvas_ops,
                            });
                        }
                    }
                }
            } else {
                collect_styles_and_scripts(children, sheet, js_dom_display, canvas_blocks, doc);
            }
        }
    }
}

fn has_block_descendant(nodes: &[DomNode]) -> bool {
    for n in nodes {
        if let DomNode::Element { tag, children, .. } = n {
            if matches!(
                tag.as_str(),
                "div"
                    | "p"
                    | "h1"
                    | "h2"
                    | "h3"
                    | "h4"
                    | "table"
                    | "ul"
                    | "ol"
                    | "li"
                    | "details"
                    | "svg"
                    | "canvas"
                    | "img"
                    | "hr"
                    | "button"
            ) || has_block_descendant(children)
            {
                return true;
            }
        }
    }
    false
}

fn walk_dom(
    nodes: &[DomNode],
    sheet: &CssStylesheet,
    parent_style: &CssStyle,
    js_dom_display: &HashMap<String, String>,
    hints_expanded: bool,
    doc: &mut LayoutDocument,
) {
    // Detect Anki Image Occlusion stack: sibling raster <img> + SVG <img> inside same container
    let mut raster_img: Option<String> = None;
    let mut svg_img: Option<String> = None;
    for n in nodes {
        if let DomNode::Element { tag, attrs, .. } = n {
            if tag == "img" {
                if let Some(src) = attrs.get("src") {
                    if !src.starts_with("http://") && !src.starts_with("https://") {
                        if src.to_ascii_lowercase().ends_with(".svg") {
                            svg_img = Some(src.clone());
                        } else {
                            raster_img = Some(src.clone());
                        }
                    }
                }
            }
        }
    }
    let emit_io_stack = raster_img.is_some() && svg_img.is_some();
    if let (Some(base), Some(mask)) = (raster_img, svg_img) {
        doc.blocks.push(LayoutBlock::ImageOcclusionStack {
            base_src: base,
            mask_svg_src: mask,
        });
    }

    for n in nodes {
        match n {
            DomNode::Text(t) => {
                if !t.trim().is_empty() {
                    push_text_with_audio(t.clone(), parent_style.clone(), doc, false, None);
                }
            }
            DomNode::Element {
                tag,
                attrs,
                children,
            } => {
                if tag == "script" || tag == "style" || tag == "head" {
                    continue;
                }
                let id = attrs.get("id").map(|s| s.as_str());
                let classes: Vec<&str> = attrs
                    .get("class")
                    .map(|c| c.split_whitespace().collect())
                    .unwrap_or_default();
                let mut style = sheet.resolve_style(
                    tag,
                    id,
                    &classes,
                    attrs.get("style").map(|s| s.as_str()),
                    parent_style,
                );
                if let Some(el_id) = id {
                    if let Some(disp) = js_dom_display.get(el_id) {
                        style.display_none = disp.eq_ignore_ascii_case("none");
                    }
                }
                if style.display_none {
                    continue;
                }
                if tag == "b" || tag == "strong" {
                    style.bold = true;
                }
                if tag == "i" || tag == "em" {
                    style.italic = true;
                }

                match tag.as_str() {
                    "hr" => doc.blocks.push(LayoutBlock::HorizontalRule),
                    "h1" | "h2" | "h3" | "h4" => {
                        let lvl = tag.as_bytes()[1].saturating_sub(b'0');
                        let mut txt = String::new();
                        collect_plain_text(children, &mut txt);
                        push_text_with_audio(txt, style, doc, false, Some(lvl));
                    }
                    "li" => {
                        let mut txt = String::new();
                        collect_plain_text(children, &mut txt);
                        push_text_with_audio(txt, style, doc, true, None);
                    }
                    "table" => {
                        let mut rows = Vec::new();
                        collect_table_rows(children, &mut rows);
                        if !rows.is_empty() {
                            doc.blocks.push(LayoutBlock::Table { rows });
                        }
                    }
                    "svg" => {
                        let mut raw_xml = String::new();
                        serialize_svg_node(n, &mut raw_xml);
                        doc.blocks.push(LayoutBlock::Svg { raw_xml });
                    }
                    "img" => {
                        if let Some(src) = attrs.get("src") {
                            if src.starts_with("http://") || src.starts_with("https://") {
                                doc.has_unsupported = true;
                                doc.blocks.push(LayoutBlock::UnsupportedNotice {
                                    feature: "Remote Image Blocked".into(),
                                    detail: format!("Offline sandbox blocked remote URL: {src}"),
                                });
                            } else if !emit_io_stack {
                                doc.blocks.push(LayoutBlock::Image { src: src.clone() });
                            }
                        }
                    }
                    "details" => {
                        let mut summary = String::new();
                        let mut body = String::new();
                        for c in children {
                            if let DomNode::Element {
                                tag: ct,
                                children: cc,
                                ..
                            } = c
                            {
                                if ct == "summary" {
                                    collect_plain_text(cc, &mut summary);
                                    continue;
                                }
                            }
                            collect_plain_text(std::slice::from_ref(c), &mut body);
                        }
                        if summary.trim().is_empty() {
                            summary = "Hint".to_string();
                        }
                        doc.blocks.push(LayoutBlock::CollapsibleHint {
                            summary: summary.trim().to_string(),
                            body: body.trim().to_string(),
                            expanded: hints_expanded,
                        });
                    }
                    "button" => {
                        let mut label = String::new();
                        collect_plain_text(children, &mut label);
                        if !label.trim().is_empty() {
                            doc.blocks.push(LayoutBlock::CollapsibleHint {
                                summary: label.trim().to_string(),
                                body: String::new(),
                                expanded: hints_expanded,
                            });
                        }
                    }
                    "p" | "div" => {
                        if has_block_descendant(children) || has_cloze_child(children) {
                            walk_dom(children, sheet, &style, js_dom_display, hints_expanded, doc);
                        } else {
                            let mut txt = String::new();
                            collect_plain_text(children, &mut txt);
                            push_text_with_audio(txt, style, doc, false, None);
                        }
                    }
                    "span" => {
                        let mut txt = String::new();
                        collect_plain_text(children, &mut txt);
                        push_text_with_audio(txt, style, doc, false, None);
                    }
                    _ => {
                        walk_dom(children, sheet, &style, js_dom_display, hints_expanded, doc);
                    }
                }
            }
        }
    }
}

fn has_cloze_child(nodes: &[DomNode]) -> bool {
    for n in nodes {
        if let DomNode::Element { attrs, children, .. } = n {
            if attrs
                .get("class")
                .map(|c| c.split_whitespace().any(|w| w.eq_ignore_ascii_case("cloze")))
                .unwrap_or(false)
                || has_cloze_child(children)
            {
                return true;
            }
        }
    }
    false
}

fn collect_table_rows(nodes: &[DomNode], rows: &mut Vec<Vec<(String, bool)>>) {
    for n in nodes {
        if let DomNode::Element { tag, children, .. } = n {
            if tag == "tr" {
                let mut cells = Vec::new();
                for c in children {
                    if let DomNode::Element {
                        tag: ct,
                        children: cc,
                        ..
                    } = c
                    {
                        if ct == "th" || ct == "td" {
                            let mut txt = String::new();
                            collect_plain_text(cc, &mut txt);
                            cells.push((txt.trim().to_string(), ct == "th"));
                        }
                    }
                }
                if !cells.is_empty() {
                    rows.push(cells);
                }
            } else {
                collect_table_rows(children, rows);
            }
        }
    }
}

/// Parses real Anki HTML + CSS into a structured `LayoutDocument` using `html5ever 0.40`,
/// `cssparser 0.38`, `roxmltree 0.21`, `resvg 0.44`, and sandboxed `rquickjs 0.9`.
pub fn parse_html_document(html: &str, css: &str, hints_expanded: bool) -> LayoutDocument {
    let mut doc = LayoutDocument::default();
    let dom = parse_dom_html5(html);
    let mut sheet = CssStylesheet::parse(css);
    let mut js_dom_display = HashMap::new();
    let mut canvas_blocks = Vec::new();

    collect_styles_and_scripts(&dom, &mut sheet, &mut js_dom_display, &mut canvas_blocks, &mut doc);
    walk_dom(
        &dom,
        &sheet,
        &CssStyle::default(),
        &js_dom_display,
        hints_expanded,
        &mut doc,
    );
    doc.blocks.extend(canvas_blocks);
    doc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloze_renders_question_hint_and_answer() {
        let src = "The {{c1::mitochondria::organelle}} generates {{c2::ATP}}.";
        let q = render_cloze(src, 1, CardSide::Question);
        assert_eq!(
            q,
            vec![
                RenderNode::Text("The ".into()),
                RenderNode::ClozeMasked {
                    hint: Some("organelle".into())
                },
                RenderNode::Text(" generates ".into()),
                RenderNode::Text("ATP".into()),
                RenderNode::Text(".".into()),
            ]
        );
        let a = render_cloze(src, 1, CardSide::Answer);
        assert!(a.contains(&RenderNode::ClozeRevealed("mitochondria".into())));
    }

    #[test]
    fn svg_occlusion_masks_project_cleanly_under_zoom() {
        let svg = r#"<svg width="2000" height="1000"><rect class="qshape" x="200" y="100" width="400" height="200"/></svg>"#;
        let masks = parse_svg_occlusion_masks(svg);
        assert_eq!(masks.len(), 1);
        assert!(masks[0].active);
        let vt = ViewportTransform::fit_centered(2000, 1000, 1024, 768, 1.0, 0.0, 0.0);
        let proj = project_occlusion_masks(&masks, &vt);
        assert_eq!(proj.len(), 1);
        assert!(proj[0].1.w > 200.0 && proj[0].1.w < 210.0);
    }

    #[test]
    fn non_silent_placeholders_for_remote_script_and_mathjax() {
        let html = r#"<script src="https://evil.example/x.js"></script><p>Formula: \(E = mc^2\)</p>"#;
        let doc = parse_card_html(html);
        assert!(doc.has_unsupported);
        assert!(doc
            .nodes
            .iter()
            .any(|n| matches!(n, RenderNode::UnsupportedPlaceholder { .. })));
    }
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
    fn css_stylesheet_cascade_supports_vars_classes_and_ids() {
        let css = ":root { --accent: #ff8800; } .cloze { color: var(--accent); font-weight: bold; } #secret { display: none; }";
        let sheet = CssStylesheet::parse(css);
        let st = sheet.resolve_style("span", None, &["cloze"], None, &CssStyle::default());
        assert_eq!(st.color, Some([255, 136, 0, 255]));
        assert!(st.bold);
        let hidden = sheet.resolve_style("div", Some("secret"), &[], None, &CssStyle::default());
        assert!(hidden.display_none);
    }

    #[test]
    fn conditionals_expand_positive_and_negative_sections() {
        let mut fields = HashMap::new();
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
    fn quickjs_sandbox_handles_structured_ops_pipe_text_nan_and_adversarial_scripts() {
        let script = r#"
            var c = document.getElementById('io-canvas');
            var ctx = c.getContext('2d');
            ctx.fillStyle = '#ff7e7e';
            ctx.fillRect(40, 50, 120, 60);
            ctx.fillRect(NaN, 10, -5, Infinity);
            ctx.fillText('A | B | C', 10, 20);
            document.getElementById('hint1').style.display = 'none';
        "#;
        let res = execute_card_js_sandboxed(script, 100, 2 * 1024 * 1024);
        assert!(!res.timed_out);
        assert!(res.error.is_none(), "err={:?}", res.error);
        assert_eq!(res.canvas_ops.len(), 2); // NaN/negative op filtered out!
        assert!(res
            .canvas_ops
            .iter()
            .any(|op| matches!(op, CanvasDrawOp::FillText { text, .. } if text == "A | B | C")));
        assert!(res.toggled_elements.iter().any(|(k, v)| k == "hint1" && v == "none"));

        let hang = execute_card_js_sandboxed("while (true) {}", 30, 2 * 1024 * 1024);
        assert!(hang.timed_out);
        assert!(hang.error.is_some());

        let oom = execute_card_js_sandboxed("var a = new Array(5000000).fill(1);", 100, 1024 * 1024);
        assert!(oom.error.is_some());

        let huge = "a".repeat(MAX_JS_SCRIPT_BYTES + 10);
        let big = execute_card_js_sandboxed(&huge, 50, 2 * 1024 * 1024);
        assert!(big.error.is_some());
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

#[cfg(test)]
mod layout_pipeline_tests {
    use super::*;

    #[test]
    fn parses_real_html5_css_cascade_io_stack_js_toggle_and_adversarial_scripts() {
        let html = r#"
            <style>.cloze { color: #55ddff; font-weight: bold; }</style>
            <h2>Cardiology</h2>
            <p>Which drug blocks <span class="cloze">[Beta-1]</span>?</p>
            <div id="hidden-box">Should be hidden by JS</div>
            <div class="io-wrap"><img src="heart.jpg"/><img src="mask.svg"/></div>
            <table><tr><th>Drug</th><th>Class</th></tr><tr><td>Metoprolol</td><td>Beta-1</td></tr></table>
            <ul><li>Slows AV node</li></ul>
            <details><summary>Pearl</summary>Avoid in severe asthma</details>
            <img src="https://evil.example/x.png"/>
            <script>
                document.getElementById('hidden-box').style.display = 'none';
                for (var i = 0; i < 400; i++) { document.getElementById('c').getContext('2d').fillRect(1,1,2,2); }
            </script>
        "#;
        let doc = parse_html_document(html, "", true);
        assert!(doc.has_unsupported);
        assert!(doc.blocks.iter().any(|b| matches!(b, LayoutBlock::Paragraph { text, style } if text == "[Beta-1]" && style.bold && style.color == Some([85, 221, 255, 255]))));
        assert!(!doc.blocks.iter().any(|b| matches!(b, LayoutBlock::Paragraph { text, .. } if text.contains("Should be hidden"))));
        assert!(doc.blocks.iter().any(|b| matches!(b, LayoutBlock::ImageOcclusionStack { base_src, mask_svg_src } if base_src == "heart.jpg" && mask_svg_src == "mask.svg")));
        assert!(doc.blocks.iter().any(|b| matches!(b, LayoutBlock::Table { rows } if rows.len() == 2 && rows[1][0].0 == "Metoprolol")));
        assert!(doc.blocks.iter().any(|b| matches!(b, LayoutBlock::ListItem { text, .. } if text == "Slows AV node")));
        assert!(doc.blocks.iter().any(|b| matches!(b, LayoutBlock::CollapsibleHint { summary, expanded: true, .. } if summary == "Pearl")));
        assert!(doc.blocks.iter().any(|b| matches!(b, LayoutBlock::Canvas { ops } if ops.len() == MAX_JS_CANVAS_OPS)));
    }
}
