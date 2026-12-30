//! Serializa um `<svg>` inline com os estilos computados para o rasterizador
//! vetorial, trazendo junto os elementos citados por `<use>`.

use crate::atom::{self, Atom, FxSet};
use crate::css::style::{Display, Vis};
use crate::dom::{Document, Kind, NodeId, Ns};
use std::fmt::Write;

fn esc(o: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '"' => o.push_str("&quot;"),
            c if (c as u32) < 32 => o.push(' '),
            c => o.push(c),
        }
    }
}
pub fn serialize(d: &Document, n: NodeId, w: f32, h: f32) -> String {
    let mut o = String::with_capacity(512);
    let mut refs = vec![];
    let mut done = FxSet::default();
    let c = d.style(n).map_or("#000".into(), |s| s.i.color.css());
    let _ = write!(o, "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" width=\"{w}\" height=\"{h}\" color=\"{c}\"");
    for (k, v) in &d.el(n).unwrap().attrs {
        if matches!(k.s().to_ascii_lowercase().as_str(), "viewbox" | "preserveaspectratio") {
            let _ = write!(o, " {}=\"", if k.s().eq_ignore_ascii_case("viewbox") { "viewBox" } else { "preserveAspectRatio" });
            esc(&mut o, v);
            o.push('"');
        }
    }
    style(d, n, true, &mut o);
    o.push('>');
    for k in d.children(n) {
        node(d, k, &mut o, &mut refs, &mut done, 0);
    }
    // Definições que vivem em outro <svg> do documento.
    let mut g = 0;
    while let Some(a) = refs.pop() {
        g += 1;
        let t = d.by_id(a);
        if t == 0 || d.contains(n, t) || !done.insert(t) || g > 64 {
            continue;
        }
        o.push_str("<defs>");
        node(d, t, &mut o, &mut refs, &mut done, 0);
        o.push_str("</defs>");
    }
    o.push_str("</svg>");
    o
}
fn style(d: &Document, n: NodeId, root: bool, o: &mut String) {
    let Some(s) = d.style(n) else { return };
    let par = if root { None } else { d.style(d.n(n).parent) };
    let mut t = String::new();
    if let Some(l) = &s.i.svg {
        if par.is_none_or(|p| p.i.svg.as_ref() != Some(l)) {
            for (k, v) in l.iter() {
                let _ = write!(t, "{}:{};", crate::css::props::name(*k), v);
            }
        }
    }
    if !root {
        if par.is_some_and(|p| p.i.color != s.i.color) {
            let _ = write!(o, " color=\"{}\"", s.i.color.css());
        }
        if s.p.opacity != 1.0 {
            let _ = write!(t, "opacity:{};", s.p.opacity);
        }
    }
    if s.i.vis != Vis::Visible {
        t.push_str("visibility:hidden;");
    }
    if !t.is_empty() {
        o.push_str(" style=\"");
        esc(o, &t);
        o.push('"');
    }
}
fn node(d: &Document, n: NodeId, o: &mut String, refs: &mut Vec<Atom>, done: &mut FxSet<NodeId>, dep: u32) {
    let x = d.n(n);
    if x.kind == Kind::Text {
        esc(o, d.data(n));
        return;
    }
    if x.kind != Kind::Element || x.ns != Ns::Svg || dep > 60 {
        return;
    }
    let name = x.name.s();
    if matches!(name, "script" | "foreignObject" | "title" | "desc" | "metadata") {
        return;
    }
    if name != "symbol" && name != "defs" && d.style(n).is_some_and(|s| s.b.display == Display::None) {
        return;
    }
    let _ = write!(o, "<{name}");
    for (k, v) in &d.el(n).unwrap().attrs {
        let k = k.s();
        if k == "class" || k == "color" || k.starts_with("on") || k.starts_with("data-") || k.starts_with("aria") || k.starts_with("xmlns") || k.contains(['@', '"', '<', '=']) {
            continue;
        }
        if k == "style" && !v.contains("stop-") {
            continue;
        }
        if k == "href" || k == "xlink:href" {
            if let Some(i) = v.strip_prefix('#') {
                refs.push(Atom::new(i));
            }
        } else if let Some(i) = v.find("url(") {
            let i = v[i + 4..].trim_start_matches(['"', '\'']);
            if let Some(i) = i.strip_prefix('#') {
                refs.push(Atom::new(i.split([')', '"', '\'']).next().unwrap_or("")));
            }
        }
        let _ = write!(o, " {k}=\"");
        esc(o, v);
        o.push('"');
    }
    let styled = o.len();
    if d.attr(n, atom::STYLE).is_none_or(|v| !v.contains("stop-")) {
        style(d, n, false, o);
    }
    let _ = (styled, &done);
    if d.n(n).first == 0 {
        o.push_str("/>");
        return;
    }
    o.push('>');
    for k in d.children(n) {
        node(d, k, o, refs, done, dep + 1);
    }
    let _ = write!(o, "</{name}>");
}
