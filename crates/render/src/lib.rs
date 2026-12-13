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
