//! Flame Engine — fatia vertical inicial do motor de conteúdo próprio.
//!
//! Fluxo implementado e testado ponta a ponta:
//!
//! ```text
//! HTML -> DOM (arena, handles u32) -> CSS (seletores/cascata) -> layout
//!      -> pintura software (RGBA8) -> tiles 64×64 -> cápsula selada memfd
//!      -> apresentador (validação de geometria/IDs + backing store)
//! ```
//!
//! Ainda não fazem parte desta fatia: VM JavaScript, rede/HTML completo,
//! imagens decodificadas, mídia, incrementalidade de estilo/layout,
//! acessibilidade e fontes reais. O objetivo é ter o esqueleto executável do
//! pipeline e dos contratos de segurança (cápsula selada, geometria inteira,
//! orçamento por aba) desde o começo.

pub mod css;
pub mod dom;
pub mod font;
pub mod html;
pub mod layout;
pub mod paint;

pub use css::{
    collect_stylesheets, collect_stylesheets_for, compute_styles, ComputedStyle, Stylesheet,
};
pub use dom::{Document, NodeData, NodeId};
pub use html::parse_html;
pub use layout::{layout_document, LayoutBox};
pub use paint::{framebuffer_to_capsules, paint_tree, paint_tree_on, Framebuffer};

/// Resultado completo de renderizar um documento em um viewport.
pub struct RenderedPage {
    pub doc: Document,
    pub styles: Vec<ComputedStyle>,
    pub root: LayoutBox,
    pub framebuffer: Framebuffer,
}

/// Renderiza `html` para um framebuffer `width × height` (fundo branco).
/// Sem diretório base: apenas `<style>` inline é considerado.
pub fn render_html(html: &str, width: i32, height: i32) -> RenderedPage {
    render_html_with_base(html, width, height, None)
}

/// Renderiza com diretório base para resolver `<link rel=stylesheet>`,
/// imagens e outros recursos locais relativos ao arquivo HTML.
pub fn render_html_with_base(
    html: &str,
    width: i32,
    height: i32,
    base_dir: Option<&std::path::Path>,
) -> RenderedPage {
    let doc = parse_html(html);
    let sheet = collect_stylesheets_for(&doc, base_dir, width, height);
    let styles = compute_styles(&doc, &sheet);
    let root = layout_document(&doc, &styles, width, height);
    // Propagação do fundo de html/body para o canvas (comportamento CSS):
    // usa o primeiro fundo opaco entre html e body; se nenhum, branco.
    let mut canvas_bg = [255u8, 255, 255, 255];
    let html = doc
        .preorder()
        .find(|&id| doc.tag_name(id) == Some("html"));
    let body = doc
        .preorder()
        .find(|&id| doc.tag_name(id) == Some("body"));
    if let Some(h) = html {
        let c = styles[h as usize].background;
        if c[3] > 0 {
            canvas_bg = c;
        } else if let Some(b) = body {
            let c = styles[b as usize].background;
            if c[3] > 0 {
                canvas_bg = c;
            }
        }
    } else if let Some(b) = body {
        let c = styles[b as usize].background;
        if c[3] > 0 {
            canvas_bg = c;
        }
    }
    let framebuffer = paint_tree_on(&root, width, height, canvas_bg);
    RenderedPage {
        doc,
        styles,
        root,
        framebuffer,
    }
}

/// Conta caixas de layout para diagnóstico/observabilidade.
pub fn count_boxes(root: &LayoutBox) -> usize {
    let mut n = 0;
    root.walk(&mut |_| n += 1);
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipeline_renders_sample_page() {
        let html = "<!doctype html><html><head><title>Teste</title>\
            <style>body { margin: 0; background: #f0f0f0 } \
            .box { width: 200px; height: 80px; margin: 10px; \
                   background: #336699; border: 2px solid #000; } \
            h1 { color: #cc0000; font-size: 24px; }</style></head>\
            <body><div class=\"box\"></div><h1>Flame</h1><p>Olá, mundo!</p></body></html>";
        let page = render_html(html, 400, 300);
        assert_eq!(page.doc.title.as_deref(), Some("Teste"));
        assert!(count_boxes(&page.root) > 5);
        // fundo do body em (0,0)-(390,290) é cinza claro porque margin 0
        assert_eq!(page.framebuffer.pixel(0, 0), Some([0xf0, 0xf0, 0xf0, 255]));
        // interior da caixa em (12,12)
        assert_eq!(page.framebuffer.pixel(12, 12), Some([0x33, 0x66, 0x99, 255]));
        // borda preta em (10,10)
        assert_eq!(page.framebuffer.pixel(10, 10), Some([0, 0, 0, 255]));
        // alguma área para baixo é cinza de novo
        assert_eq!(
            page.framebuffer.pixel(350, 250),
            Some([0xf0, 0xf0, 0xf0, 255])
        );
    }
}
