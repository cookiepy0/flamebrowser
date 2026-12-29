//! Parser HTML mínimo, tolerante a HTML hostil (nunca entra em pânico).
//!
//! Cobre: elementos, atributos (com e sem aspas), comentários, doctype,
//! entidades básicas e numéricas, void elements, texto cru de script/style e
//! fechamento implícito de p/li/dt/dd/tr/td/th/option. Não é um parser
//! WHATWG completo — isso é escopo incremental da fase de compatibilidade;
//! a árvore resultante é sempre bem formada.

use crate::dom::{Document, NodeData, NodeId};

const VOID_ELEMENTS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param",
    "source", "track", "wbr",
];

fn is_void(tag: &str) -> bool {
    VOID_ELEMENTS.contains(&tag)
}

fn is_raw_text(tag: &str) -> bool {
    tag == "script" || tag == "style"
}

fn closes_p(tag: &str) -> bool {
    matches!(
        tag,
        "address"
            | "article"
            | "aside"
            | "blockquote"
            | "details"
            | "div"
            | "dl"
            | "fieldset"
            | "figcaption"
            | "figure"
            | "footer"
            | "form"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "header"
            | "hr"
            | "main"
            | "nav"
            | "ol"
            | "p"
            | "pre"
            | "section"
            | "table"
            | "ul"
    )
}

fn auto_close(stack: &mut Vec<NodeId>, doc: &Document, new_tag: &str) {
    loop {
        let Some(&top) = stack.last() else { break };
        let Some(open) = doc.tag_name(top) else { break };
        let close = match new_tag {
            "li" => open == "li",
            "dt" | "dd" => open == "dt" || open == "dd",
            "tr" => open == "tr",
            "td" | "th" => open == "td" || open == "th",
            "option" => open == "option",
            t if closes_p(t) => open == "p",
            _ => false,
        };
        if close {
            stack.pop();
        } else {
            break;
        }
    }
}

fn decode_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            if let Some(semi) = input[i..].find(';') {
                let semi = i + semi;
                let entity = &input[i + 1..semi];
                let decoded: Option<String> = match entity {
                    "amp" => Some("&".into()),
                    "lt" => Some("<".into()),
                    "gt" => Some(">".into()),
                    "quot" => Some("\"".into()),
                    "apos" => Some("'".into()),
                    "nbsp" => Some("\u{00A0}".into()),
                    _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                        u32::from_str_radix(&entity[2..], 16)
                            .ok()
                            .and_then(char::from_u32)
                            .map(|c| c.to_string())
                    }
                    _ if entity.starts_with('#') => entity[1..]
                        .parse::<u32>()
                        .ok()
                        .and_then(char::from_u32)
                        .map(|c| c.to_string()),
                    _ => None,
                };
                if let Some(d) = decoded {
                    out.push_str(&d);
                    i = semi + 1;
                    continue;
                }
            }
            out.push('&');
            i += 1;
        } else {
            let ch = input[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

struct Parser<'a> {
    src: &'a str,
    pos: usize,
    doc: Document,
    stack: Vec<NodeId>,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Self {
        let doc = Document::new();
        let stack = vec![doc.root];
        Self {
            src,
            pos: 0,
            doc,
            stack,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.src.as_bytes().get(self.pos).copied()
    }

    fn starts_with_ci(&self, needle: &str) -> bool {
        let rest = &self.src[self.pos..];
        if rest.len() < needle.len() {
            return false;
        }
        rest.as_bytes()[..needle.len()].eq_ignore_ascii_case(needle.as_bytes())
    }

    fn append_text(&mut self, text: &str, decode: bool) {
        if text.is_empty() {
            return;
        }
        let data = if decode {
            decode_entities(text)
        } else {
            text.to_string()
        };
        let id = self.doc.alloc(NodeData::Text(data));
        let parent = *self.stack.last().unwrap_or(&self.doc.root);
        self.doc.append_child(parent, id);
    }

    fn parse_start_tag(&mut self) -> Option<(String, Vec<(String, String)>, bool)> {
        // pos está em '<'
        debug_assert_eq!(self.peek(), Some(b'<'));
        self.pos += 1;
        let name_start = self.pos;
        while let Some(b) = self.peek() {
            if b.is_ascii_alphanumeric() || b == b'-' || b == b':' || b == b'_' {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == name_start {
            return None;
        }
        let mut tag = self.src[name_start..self.pos].to_ascii_lowercase();
        if tag.is_empty() {
            return None;
        }
        let mut attrs: Vec<(String, String)> = Vec::new();
        let mut self_closing = false;
        loop {
            while let Some(b) = self.peek() {
                if b.is_ascii_whitespace() {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            match self.peek() {
                None => break,
                Some(b'>') => {
                    self.pos += 1;
                    break;
                }
                Some(b'/') => {
                    self.pos += 1;
                    if self.peek() == Some(b'>') {
                        self.pos += 1;
                        self_closing = true;
                        break;
                    }
                    continue;
                }
                _ => {}
            }
            // nome do atributo
            let a_start = self.pos;
            while let Some(b) = self.peek() {
                if b.is_ascii_whitespace() || b == b'=' || b == b'>' || b == b'/' {
                    break;
                }
                self.pos += 1;
            }
            if self.pos == a_start {
                // caractere estranho: consome para não travar.
                self.pos += 1;
                continue;
            }
            let mut aname = self.src[a_start..self.pos].to_ascii_lowercase();
            // descarta atributos duplicados (mantém o primeiro)
            while let Some(b) = self.peek() {
                if b.is_ascii_whitespace() {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            let mut aval = String::new();
            if self.peek() == Some(b'=') {
                self.pos += 1;
                while let Some(b) = self.peek() {
                    if b.is_ascii_whitespace() {
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
                match self.peek() {
                    Some(q @ (b'"' | b'\'')) => {
                        self.pos += 1;
                        let v_start = self.pos;
                        while let Some(b) = self.peek() {
                            if b == q {
                                break;
                            }
                            self.pos += 1;
                        }
                        aval = decode_entities(&self.src[v_start..self.pos]);
                        if self.peek() == Some(q) {
                            self.pos += 1;
                        }
                    }
                    Some(_) => {
                        let v_start = self.pos;
                        while let Some(b) = self.peek() {
                            if b.is_ascii_whitespace() || b == b'>' {
                                break;
                            }
                            self.pos += 1;
                        }
                        aval = decode_entities(&self.src[v_start..self.pos]);
                    }
                    None => {}
                }
            }
            if !attrs.iter().any(|(k, _)| k == &aname) {
                attrs.push((std::mem::take(&mut aname), aval));
            }
        }
        if tag.is_empty() {
            tag = "span".into();
        }
        Some((tag, attrs, self_closing))
    }

    fn find_raw_end(&self, tag: &str) -> Option<(usize, usize)> {
        // Procura `</tag` seguido de whitespace, '>' ou '/'.
        let lower = self.src[self.pos..].to_ascii_lowercase();
        let needle = format!("</{tag}");
        let mut from = 0;
        while let Some(idx) = lower[from..].find(&needle) {
            let start = self.pos + from + idx;
            let after = start + needle.len();
            match self.src.as_bytes().get(after) {
                Some(b'>') => return Some((start, after + 1)),
                Some(b) if b.is_ascii_whitespace() || *b == b'/' => {
                    if let Some(gt) = self.src[after..].find('>') {
                        return Some((start, after + gt + 1));
                    }
                    return Some((start, self.src.len()));
                }
                _ => {
                    from += idx + 1;
                }
            }
        }
        None
    }

    fn parse_document(mut self) -> Document {
        while let Some(b) = self.peek() {
            if b == b'<' {
                if self.starts_with_ci("<!--") {
                    self.pos += 4;
                    if let Some(end) = self.src[self.pos..].find("-->") {
                        self.pos += end + 3;
                    } else {
                        self.pos = self.src.len();
                    }
                    continue;
                }
                if self.src[self.pos..].len() >= 2
                    && self.src.as_bytes()[self.pos + 1] == b'!'
                {
                    // doctype / declaração
                    if let Some(end) = self.src[self.pos..].find('>') {
                        self.pos += end + 1;
                    } else {
                        self.pos = self.src.len();
                    }
                    continue;
                }
                if self.peek() == Some(b'<') && self.src[self.pos..].starts_with("</") {
                    self.pos += 2;
                    let name_start = self.pos;
                    while let Some(c) = self.peek() {
                        if c.is_ascii_alphanumeric() || c == b'-' || c == b':' {
                            self.pos += 1;
                        } else {
                            break;
                        }
                    }
                    let tag = self.src[name_start..self.pos].to_ascii_lowercase();
                    // consome até '>'
                    if let Some(end) = self.src[self.pos..].find('>') {
                        self.pos += end + 1;
                    } else {
                        self.pos = self.src.len();
                    }
                    // fecha o elemento mais interno com esse nome
                    if let Some(idx) = self
                        .stack
                        .iter()
                        .rposition(|&id| self.doc.tag_name(id) == Some(tag.as_str()))
                    {
                        if idx > 0 {
                            self.stack.truncate(idx);
                        }
                    }
                    continue;
                }
                // start tag
                if self.src.as_bytes().get(self.pos + 1).is_some_and(|c| {
                    c.is_ascii_alphabetic()
                }) {
                    let Some((tag, attrs, self_closing)) = self.parse_start_tag() else {
                        // '<' solto vira texto
                        let start = self.pos;
                        self.pos += 1;
                        self.append_text(&self.src[start..self.pos], false);
                        continue;
                    };
                    auto_close(&mut self.stack, &self.doc, &tag);
                    let id = self.doc.alloc(NodeData::Element {
                        tag: tag.clone(),
                        attrs,
                    });
                    let parent = *self.stack.last().unwrap_or(&self.doc.root);
                    self.doc.append_child(parent, id);
                    if is_raw_text(&tag) && !self_closing {
                        if let Some((text_end, after)) = self.find_raw_end(&tag) {
                            let raw = self.src[self.pos..text_end].to_string();
                            self.pos = after;
                            if !raw.is_empty() {
                                let tid = self.doc.alloc(NodeData::Text(raw));
                                self.doc.append_child(id, tid);
                            }
                            // não empilha: já consumiu o fechamento
                            continue;
                        } else {
                            let raw = self.src[self.pos..].to_string();
                            self.pos = self.src.len();
                            if !raw.is_empty() {
                                let tid = self.doc.alloc(NodeData::Text(raw));
                                self.doc.append_child(id, tid);
                            }
                            continue;
                        }
                    }
                    if !self_closing && !is_void(&tag) {
                        self.stack.push(id);
                    }
                    continue;
                }
                // '<' literal
                let start = self.pos;
                self.pos += 1;
                self.append_text(&self.src[start..self.pos], false);
                continue;
            }
            // texto até o próximo '<'
            let start = self.pos;
            while let Some(c) = self.peek() {
                if c == b'<' {
                    break;
                }
                self.pos += 1;
            }
            let text = &self.src[start..self.pos];
            self.append_text(text, true);
        }
        self.doc
    }
}

/// Faz o parse de `src` em uma árvore DOM bem formada.
pub fn parse_html(src: &str) -> Document {
    let mut doc = Parser::new(src).parse_document();
    // Extrai <title> do head, se houver.
    for id in 0..doc.len() as NodeId {
        if doc.tag_name(id) == Some("title") {
            let t = doc.text_content(id);
            let t = t.trim();
            if !t.is_empty() {
                doc.title = Some(t.to_string());
                break;
            }
        }
    }
    doc
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count_elements(doc: &Document) -> usize {
        doc.preorder()
            .filter(|&id| doc.tag_name(id).is_some())
            .count()
    }

    #[test]
    fn parses_simple_tree_and_attrs() {
        let doc = parse_html(
            "<!doctype html><html><head><title>Oi &amp; Tchau</title></head>\
             <body class='x' id=main><div data-a=\"1\">Olá <b>mundo</b></div></body></html>",
        );
        assert_eq!(doc.title.as_deref(), Some("Oi & Tchau"));
        assert_eq!(
            doc.tag_name(doc.root).is_none(),
            true
        );
        let html = doc.children(doc.root).next().unwrap();
        assert_eq!(doc.tag_name(html), Some("html"));
        let body = doc
            .preorder()
            .find(|&id| doc.tag_name(id) == Some("body"))
            .unwrap();
        assert_eq!(doc.attr(body, "class"), Some("x"));
        assert_eq!(doc.attr(body, "id"), Some("main"));
        let div = doc.children(body).next().unwrap();
        assert_eq!(doc.attr(div, "data-a"), Some("1"));
        assert_eq!(doc.text_content(div), "Olá mundo");
        assert_eq!(count_elements(&doc), 6);
    }

    #[test]
    fn handles_void_rawtext_comments_and_implicit_close() {
        let doc = parse_html(
            "<div><!-- comentario --><br><img src=x><p>um<p>dois\
             <script>if (a < b) { x = '</div>'; }</script>\
             <style>.a { color: red; }</style></div>",
        );
        let div = doc.children(doc.root).next().unwrap();
        let kids: Vec<NodeId> = doc.children(div).collect();
        // br, img, p(um), p(dois); script/style ficam dentro do p(dois),
        // como no parser HTML real (conteúdo phrasing).
        assert_eq!(kids.len(), 4);
        assert_eq!(doc.tag_name(kids[0]), Some("br"));
        assert_eq!(doc.tag_name(kids[1]), Some("img"));
        assert_eq!(doc.tag_name(kids[2]), Some("p"));
        assert_eq!(doc.tag_name(kids[3]), Some("p"));
        let p2_kids: Vec<NodeId> = doc.children(kids[3]).collect();
        let script = p2_kids
            .iter()
            .copied()
            .find(|&id| doc.tag_name(id) == Some("script"))
            .unwrap();
        let style = p2_kids
            .iter()
            .copied()
            .find(|&id| doc.tag_name(id) == Some("style"))
            .unwrap();
        assert_eq!(doc.text_content(script), "if (a < b) { x = '</div>'; }");
        assert_eq!(doc.text_content(style), ".a { color: red; }");
    }

    #[test]
    fn tolerates_unclosed_and_garbage() {
        let doc = parse_html("<div><span>abc");
        assert_eq!(count_elements(&doc), 2);
        let doc = parse_html("<<<>>></div></p>&bogus;&#65;&#x42;");
        assert_eq!(doc.text_content(doc.root), "<<<>>>&bogus;AB");
        let doc = parse_html("<div title='unterminated");
        assert_eq!(count_elements(&doc), 1);
    }

    #[test]
    fn fuzz_never_panics() {
        let mut s: u64 = 0x12345678;
        let mut next = || {
            s ^= s >> 12;
            s ^= s << 25;
            s ^= s >> 27;
            s.wrapping_mul(0x2545F4914F6CDD1D)
        };
        let alphabet: &[u8] = b"<>/=\"' abcdefdivspanstyle&;!-\n\t0123456789";
        for _ in 0..2000 {
            let len = (next() as usize) % 200;
            let mut v = Vec::with_capacity(len);
            for _ in 0..len {
                v.push(alphabet[(next() as usize) % alphabet.len()]);
            }
            if let Ok(s) = String::from_utf8(v) {
                let _ = parse_html(&s);
            }
        }
    }
}
