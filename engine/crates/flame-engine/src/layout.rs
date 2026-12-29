//! Layout de bloco + fluxo inline com fonte bitmap inteira.
//!
//! Coordenadas de layout são pixels inteiros (arredondados na fronteira do
//! layout); o contrato de composição continua inteiro. Margens verticais não
//! colapsam nesta fatia (simplificação explícita; entra com o motor de estilo
//! incremental). Blocos e grupos inline são caixas com ordem de pintura
//! preservada para o rasterizador.

use crate::css::{ComputedStyle, Display, Length, Rgba, TextAlign};
use crate::dom::{Document, NodeData, NodeId};
use crate::font;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LayoutRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl LayoutRect {
    pub fn right(&self) -> i32 {
        self.x.saturating_add(self.w)
    }
    pub fn bottom(&self) -> i32 {
        self.y.saturating_add(self.h)
    }
    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }
}

#[derive(Debug, Clone)]
pub struct TextFragment {
    pub text: String,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub scale: i32,
    pub color: Rgba,
    pub bold: bool,
    pub background: Rgba,
}

#[derive(Debug, Clone)]
pub struct LineBox {
    pub rect: LayoutRect,
    pub fragments: Vec<TextFragment>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoxKind {
    Document,
    Block,
    InlineGroup,
}

#[derive(Debug, Clone)]
pub struct LayoutBox {
    pub node: NodeId,
    pub kind: BoxKind,
    pub style: ComputedStyle,
    pub border_rect: LayoutRect,
    pub content_rect: LayoutRect,
    pub margin_bottom: i32,
    pub children: Vec<LayoutBox>,
    pub lines: Vec<LineBox>,
}

impl LayoutBox {
    /// Visita a árvore de layout em pré-ordem (ordem de pintura).
    pub fn walk(&self, f: &mut impl FnMut(&LayoutBox)) {
        f(self);
        for c in &self.children {
            c.walk(f);
        }
    }
}

#[derive(Clone)]
enum InlinePiece {
    Text {
        text: String,
        color: Rgba,
        background: Rgba,
        font_size: f32,
        bold: bool,
    },
    Break,
}

fn resolve_px(len: Length, base: i32) -> Option<i32> {
    match len {
        Length::Auto | Length::MaxContent | Length::MinContent | Length::FitContent => None,
        Length::Px(v) => Some(v.round() as i32),
        Length::Percent(p) => Some(((base as f32) * p / 100.0).round() as i32),
        Length::Calc(c) => Some(((base as f32) * c.percent / 100.0 + c.px).round() as i32),
    }
}

fn collect_inline(
    doc: &Document,
    styles: &[ComputedStyle],
    node: NodeId,
    current_bg: Rgba,
    pieces: &mut Vec<InlinePiece>,
) {
    match &doc.node(node).data {
        NodeData::Text(t) => {
            let s = styles[node as usize].clone();
            if !t.is_empty() {
                pieces.push(InlinePiece::Text {
                    text: t.clone(),
                    color: s.color,
                    background: current_bg,
                    font_size: s.font_size,
                    bold: s.bold,
                });
            }
        }
        NodeData::Element { tag, .. } => {
            if tag == "br" {
                pieces.push(InlinePiece::Break);
                return;
            }
            let own_bg = styles[node as usize].background;
            let bg = if own_bg[3] > 0 { own_bg } else { current_bg };
            for c in doc.children(node) {
                let cs = &styles[c as usize];
                if cs.display == Display::None {
                    continue;
                }
                if cs.display == Display::Inline || cs.display == Display::Block {
                    // Blocos dentro de inline são achatados nesta fatia para
                    // não perder conteúdo; o fluxo de bloco real entra depois.
                    collect_inline(doc, styles, c, bg, pieces);
                }
            }
        }
        NodeData::Document => {}
    }
}

fn tokenize_text(text: &str) -> Vec<String> {
    // Colapso de espaços em branco no estilo CSS `white-space: normal`.
    let mut out = Vec::new();
    let mut word = String::new();
    let mut pending_space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !word.is_empty() {
                out.push(std::mem::take(&mut word));
            }
            pending_space = true;
        } else {
            if pending_space {
                out.push(" ".to_string());
                pending_space = false;
            }
            word.push(ch);
        }
    }
    if !word.is_empty() {
        out.push(word);
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn build_inline_group(
    parent: NodeId,
    pieces: &[InlinePiece],
    content_x: i32,
    start_y: i32,
    avail_w: i32,
    align: TextAlign,
    background: Rgba,
) -> Option<(LayoutBox, i32)> {
    let avail_w = avail_w.max(1);
    let mut lines: Vec<LineBox> = Vec::new();
    let mut cur_frags: Vec<TextFragment> = Vec::new();
    let mut cur_x = 0i32;
    let mut cur_height = 0i32;
    let mut line_y = start_y;
    let mut max_line_w = 0i32;

    let flush = |cur_frags: &mut Vec<TextFragment>,
                 cur_x: i32,
                 cur_height: i32,
                 line_y: &mut i32,
                 lines: &mut Vec<LineBox>,
                 max_line_w: &mut i32| {
        if cur_frags.is_empty() {
            return;
        }
        let width = cur_x;
        let offset = match align {
            TextAlign::Left => 0,
            TextAlign::Center => ((avail_w - width) / 2).max(0),
            TextAlign::Right => (avail_w - width).max(0),
        };
        let mut frags = std::mem::take(cur_frags);
        for f in &mut frags {
            f.x += content_x + offset;
            // Centraliza o glifo na altura da linha.
            let glyph_h = font::GLYPH_H * f.scale;
            f.y = *line_y + ((cur_height - glyph_h) / 2).max(0);
        }
        lines.push(LineBox {
            rect: LayoutRect {
                x: content_x + offset,
                y: *line_y,
                w: width,
                h: cur_height,
            },
            fragments: frags,
        });
        *max_line_w = (*max_line_w).max(width);
        *line_y += cur_height;
    };

    for piece in pieces {
        match piece {
            InlinePiece::Break => {
                if cur_frags.is_empty() {
                    let lh = font::line_height(2);
                    line_y += lh;
                } else {
                    flush(
                        &mut cur_frags,
                        cur_x,
                        cur_height,
                        &mut line_y,
                        &mut lines,
                        &mut max_line_w,
                    );
                    cur_x = 0;
                    cur_height = 0;
                }
            }
            InlinePiece::Text {
                text,
                color,
                background: bg,
                font_size,
                bold,
            } => {
                let scale = font::scale_for(*font_size);
                let lh = font::line_height(scale);
                for tok in tokenize_text(text) {
                    let w = font::text_width(&tok, *font_size);
                    let is_space = tok == " ";
                    if is_space {
                        if cur_frags.is_empty() {
                            continue;
                        }
                        if cur_x + w > avail_w {
                            flush(
                                &mut cur_frags,
                                cur_x,
                                cur_height,
                                &mut line_y,
                                &mut lines,
                                &mut max_line_w,
                            );
                            cur_x = 0;
                            cur_height = 0;
                            continue;
                        }
                    } else if cur_x > 0 && cur_x + w > avail_w {
                        flush(
                            &mut cur_frags,
                            cur_x,
                            cur_height,
                            &mut line_y,
                            &mut lines,
                            &mut max_line_w,
                        );
                        cur_x = 0;
                        cur_height = 0;
                    }
                    cur_height = cur_height.max(lh);
                    let fragment_bg = if bg[3] > 0 { *bg } else { background };
                    cur_frags.push(TextFragment {
                        text: tok,
                        x: cur_x,
                        y: line_y,
                        w,
                        scale,
                        color: *color,
                        bold: *bold,
                        background: fragment_bg,
                    });
                    cur_x += w;
                }
            }
        }
    }
    if !cur_frags.is_empty() {
        flush(
            &mut cur_frags,
            cur_x,
            cur_height,
            &mut line_y,
            &mut lines,
            &mut max_line_w,
        );
    }
    if lines.is_empty() {
        return None;
    }
    let height = line_y - start_y;
    let group = LayoutBox {
        node: parent,
        kind: BoxKind::InlineGroup,
        style: ComputedStyle::initial(),
        border_rect: LayoutRect {
            x: content_x,
            y: start_y,
            w: max_line_w.max(0),
            h: height,
        },
        content_rect: LayoutRect {
            x: content_x,
            y: start_y,
            w: max_line_w.max(0),
            h: height,
        },
        margin_bottom: 0,
        children: Vec::new(),
        lines,
    };
    Some((group, height))
}

fn layout_box(
    doc: &Document,
    styles: &[ComputedStyle],
    node: NodeId,
    style: &ComputedStyle,
    cb_x: i32,
    cb_y: i32,
    cb_w: i32,
    cb_h: Option<i32>,
) -> Option<LayoutBox> {
    if style.display == Display::None {
        return None;
    }
    let is_doc = matches!(doc.node(node).data, NodeData::Document);
    let (border_w_px, pt, pr, pb, pl) = if is_doc {
        (0, 0, 0, 0, 0)
    } else {
        let bw = if style.border_solid {
            style.border_width.round().max(0.0) as i32
        } else {
            0
        };
        (
            bw,
            style.padding_top.round().max(0.0) as i32,
            style.padding_right.round().max(0.0) as i32,
            style.padding_bottom.round().max(0.0) as i32,
            style.padding_left.round().max(0.0) as i32,
        )
    };
    let cb_w = cb_w.max(0);
    let mb = if is_doc {
        0
    } else {
        resolve_px(style.margin_bottom, cb_w).unwrap_or(0)
    };
    let mt = if is_doc {
        0
    } else {
        resolve_px(style.margin_top, cb_w).unwrap_or(0)
    };
    let ml_auto = style.margin_left == Length::Auto;
    let mr_auto = style.margin_right == Length::Auto;
    let ml_fixed = if ml_auto {
        0
    } else {
        resolve_px(style.margin_left, cb_w).unwrap_or(0)
    };
    let mr_fixed = if mr_auto {
        0
    } else {
        resolve_px(style.margin_right, cb_w).unwrap_or(0)
    };
    let extra = 2 * border_w_px + pl + pr;

    let tag = doc.tag_name(node).unwrap_or("");
    let mut content_w_spec = resolve_px(style.width, cb_w);
    let mut content_h_spec = resolve_px(style.height, cb_h.unwrap_or(0));

    // Placeholder de <img> sem decodificador de imagem: usa atributos
    // width/height ou um tamanho padrão visível.
    if tag == "img" {
        let attr_w = doc
            .attr(node, "width")
            .and_then(|v| v.trim().parse::<i32>().ok());
        let attr_h = doc
            .attr(node, "height")
            .and_then(|v| v.trim().parse::<i32>().ok());
        if style.width == Length::Auto && attr_w.is_none() && attr_h.is_none() {
            content_w_spec = Some(100);
            content_h_spec = Some(80);
        } else {
            if style.width == Length::Auto {
                content_w_spec = attr_w;
            }
            if style.height == Length::Auto {
                content_h_spec = attr_h;
            }
            if content_w_spec.is_none() && content_h_spec.is_some() {
                content_w_spec = content_h_spec;
            }
            if content_h_spec.is_none() && content_w_spec.is_some() {
                content_h_spec = content_w_spec;
            }
        }
    }

    let (ml, _mr, content_w) = if is_doc {
        (0, 0, cb_w)
    } else if let Some(spec_w) = content_w_spec {
        let spec_w = spec_w.max(0);
        let leftover = cb_w - (spec_w + extra);
        let (ml_u, mr_u) = match (ml_auto, mr_auto) {
            (true, true) => {
                let l = leftover / 2;
                (l.max(0), (leftover - l).max(0))
            }
            (true, false) => ((leftover - mr_fixed).max(0), mr_fixed),
            (false, true) => (ml_fixed, (leftover - ml_fixed).max(0)),
            (false, false) => (ml_fixed, mr_fixed),
        };
        (ml_u, mr_u, spec_w)
    } else {
        let w = (cb_w - ml_fixed - mr_fixed - extra).max(0);
        (ml_fixed, mr_fixed, w)
    };

    let border_x = cb_x.saturating_add(ml);
    let border_y = cb_y.saturating_add(mt);
    let content_x = border_x + border_w_px + pl;
    let content_y = border_y + border_w_px + pt;

    let mut children: Vec<LayoutBox> = Vec::new();
    let mut pending: Vec<InlinePiece> = Vec::new();
    let mut cur_y = content_y;

    let flush_inline = |pending: &mut Vec<InlinePiece>,
                        children: &mut Vec<LayoutBox>,
                        cur_y: &mut i32| {
        if pending.is_empty() {
            return;
        }
        if let Some((group, h)) = build_inline_group(
            node,
            pending,
            content_x,
            *cur_y,
            content_w,
            style.text_align,
            [0, 0, 0, 0],
        ) {
            children.push(group);
            *cur_y += h;
        }
        pending.clear();
    };

    for child in doc.children(node) {
        let cs = &styles[child as usize];
        if cs.display == Display::None {
            continue;
        }
        match &doc.node(child).data {
            NodeData::Text(_) => {
                collect_inline(doc, styles, child, [0, 0, 0, 0], &mut pending);
            }
            NodeData::Element { .. } => {
                if cs.display == Display::Inline {
                    let own_bg = cs.background;
                    let bg = if own_bg[3] > 0 { own_bg } else { [0, 0, 0, 0] };
                    collect_inline(doc, styles, child, bg, &mut pending);
                } else {
                    flush_inline(&mut pending, &mut children, &mut cur_y);
                    if let Some(cbox) = layout_box(
                        doc,
                        styles,
                        child,
                        cs,
                        content_x,
                        cur_y,
                        content_w,
                        content_h_spec.or(cb_h.map(|h| h - (content_y - cb_y))),
                    ) {
                        let bottom = cbox.border_rect.bottom() + cbox.margin_bottom;
                        children.push(cbox);
                        cur_y = bottom;
                    }
                }
            }
            NodeData::Document => {}
        }
    }
    flush_inline(&mut pending, &mut children, &mut cur_y);

    let used_h = (cur_y - content_y).max(0);
    let content_h = if is_doc {
        used_h
    } else if let Some(h_spec) = content_h_spec {
        h_spec.max(0)
    } else {
        used_h
    };
    let min_h = resolve_px(style.min_height, cb_h.unwrap_or(0)).unwrap_or(0);
    let content_h = content_h.max(min_h.max(0));

    let border_w = content_w + extra;
    let border_h = content_h + 2 * border_w_px + pt + pb;
    let border_rect = LayoutRect {
        x: border_x,
        y: border_y,
        w: border_w,
        h: border_h,
    };
    let content_rect = LayoutRect {
        x: content_x,
        y: content_y,
        w: content_w,
        h: content_h,
    };
    Some(LayoutBox {
        node,
        kind: if is_doc {
            BoxKind::Document
        } else {
            BoxKind::Block
        },
        style: style.clone(),
        border_rect,
        content_rect,
        margin_bottom: mb,
        children,
        lines: Vec::new(),
    })
}

/// Layout completo do documento para um viewport. O fundo do documento é
/// transparente; o rasterizador pinta a tela de branco antes.
pub fn layout_document(
    doc: &Document,
    styles: &[ComputedStyle],
    viewport_w: i32,
    viewport_h: i32,
) -> LayoutBox {
    let mut root_style = ComputedStyle::initial();
    root_style.display = Display::Block;
    root_style.background = [0, 0, 0, 0];
    root_style.width = Length::Px(viewport_w.max(1) as f32);
    layout_box(
        doc,
        styles,
        doc.root,
        &root_style,
        0,
        0,
        viewport_w.max(1),
        Some(viewport_h.max(1)),
    )
    .expect("documento nunca é display:none")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::{collect_stylesheets, compute_styles};
    use crate::html::parse_html;

    fn layout_of(html: &str, w: i32, h: i32) -> (Document, LayoutBox) {
        let doc = parse_html(html);
        let sheet = collect_stylesheets(&doc);
        let styles = compute_styles(&doc, &sheet);
        let root = layout_document(&doc, &styles, w, h);
        (doc, root)
    }

    fn find_box<'a>(doc: &Document, b: &'a LayoutBox, tag: &str) -> Option<&'a LayoutBox> {
        if doc.tag_name(b.node) == Some(tag) {
            return Some(b);
        }
        for c in &b.children {
            if let Some(f) = find_box(doc, c, tag) {
                return Some(f);
            }
        }
        None
    }

    #[test]
    fn block_layout_positions_and_auto_width() {
        let (doc, root) = layout_of(
            "<body><div id=a style='width: 200px; height: 50px; margin-left: auto; margin-right: auto; background: #ff0000'></div>\
             <div id=b style='height: 30px; padding: 10px; border: 2px solid black'>x</div></body>",
            800,
            600,
        );
        let body = find_box(&doc, &root, "body").unwrap();
        // body margin 8 de cada lado
        assert_eq!(body.border_rect.x, 8);
        assert_eq!(body.border_rect.y, 8);
        assert_eq!(body.border_rect.w, 800 - 16);
        let divs = root.walk_collect(&doc, "div");
        let div_a = divs[0];
        assert_eq!(div_a.border_rect.w, 200);
        assert_eq!(div_a.border_rect.x, 8 + (784 - 200) / 2);
        let b = divs[1];
        // b começa logo após o bloco anterior (sem margem vertical).
        assert_eq!(b.border_rect.y, div_a.border_rect.bottom());
        assert_eq!(b.content_rect.x, b.border_rect.x + 2 + 10);
        assert_eq!(b.content_rect.w, 784 - 4 - 20);
    }

    #[test]
    fn inline_text_wraps_and_aligns() {
        let (doc, root) = layout_of(
            "<div style='width: 60px; font-size: 12px; text-align: center'>\
             um dois tres quatro</div>",
            200,
            200,
        );
        let div = root.walk_collect(&doc, "div").into_iter().next().unwrap();
        assert_eq!(div.children.len(), 1);
        let group = &div.children[0];
        assert_eq!(group.kind, BoxKind::InlineGroup);
        assert!(
            group.lines.len() >= 2,
            "deveria quebrar em várias linhas (linhas={})",
            group.lines.len()
        );
        let mut total_frags = 0;
        for l in &group.lines {
            assert!(l.rect.w <= 60);
            total_frags += l.fragments.len();
            if !l.fragments.is_empty() {
                assert!(l.rect.x >= div.content_rect.x);
            }
        }
        assert!(total_frags >= 4);
    }

    #[test]
    fn display_none_skips_subtree() {
        let (doc, root) = layout_of(
            "<div style='display:none'><span>nao</span></div><p>sim</p>",
            200,
            200,
        );
        assert!(root.walk_collect(&doc, "span").is_empty());
        assert!(!root.walk_collect(&doc, "p").is_empty());
    }
}

// Helpers de teste: coleta caixas por tag.
#[cfg(test)]
impl LayoutBox {
    fn walk_collect<'a>(&'a self, doc: &Document, tag: &str) -> Vec<&'a LayoutBox> {
        let mut out = Vec::new();
        fn rec<'a>(b: &'a LayoutBox, doc: &Document, tag: &str, out: &mut Vec<&'a LayoutBox>) {
            if b.kind != BoxKind::InlineGroup && doc.tag_name(b.node) == Some(tag) {
                out.push(b);
            }
            for c in &b.children {
                rec(c, doc, tag, out);
            }
        }
        rec(self, doc, tag, &mut out);
        out
    }
}
