//! Parser HTML5: tokenizador incremental + construtor de árvore.
mod entities;
pub mod tokenizer;
mod tree;
pub use tree::{Parser, Step};

use crate::dom::{Document, NodeId};

/// Parseia um documento inteiro de uma vez, sem executar scripts.
pub fn parse_document(html: &str) -> Document {
    let mut d = Document::new();
    let mut p = Parser::new(false);
    p.push(html);
    p.finish();
    while !matches!(p.run(&mut d), Step::Done) {}
    d
}

/// Parseia `html` como fragmento no contexto `ctx`; devolve um Fragment.
pub fn parse_fragment(d: &mut Document, ctx: NodeId, html: &str) -> NodeId {
    let frag = d.fragment();
    // Atalho comum: innerHTML = texto puro.
    if !html.contains(['<', '&', '\r', '\0']) {
        if !html.is_empty() {
            let t = d.text(html.to_string());
            d.append(frag, t);
        }
        return frag;
    }
    let obs = std::mem::replace(&mut d.observing, false);
    let mut p = Parser::fragment(d, ctx);
    p.push(html);
    p.finish();
    while !matches!(p.run(d), Step::Done) {}
    let root = p.fragment_root();
    let kids: Vec<NodeId> = d.children(root).collect();
    for k in kids {
        d.append(frag, k);
    }
    d.free_tree(root);
    d.observing = obs;
    frag
}
