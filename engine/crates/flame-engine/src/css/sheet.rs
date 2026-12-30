//! Folhas de estilo: regras achatadas, blocos preguiçosos e condições.

use super::props::{lookup, Prop};
use super::select::{parse_list, Selector};
use super::value::{func, length, number, parts, split, unquote, url, Units};
use crate::atom::Atom;
use std::cell::OnceCell;
use std::rc::Rc;

/// Texto-fonte + URL base para `url()` relativas.
pub struct Src {
    pub text: String,
    pub base: Rc<str>,
}

#[derive(Clone, Copy, Debug)]
pub struct Decl {
    pub prop: Prop,
    pub imp: bool,
    pub name: Atom,
    s: u32,
    e: u32,
}
pub struct Block {
    pub src: Rc<Src>,
    pub decls: Vec<Decl>,
}
impl Block {
    pub fn parse(s: &str) -> Block {
        let src = Rc::new(Src { text: strip_comments(s), base: "".into() });
        let e = src.text.len();
        Self::range(src, 0, e)
    }
    pub fn range(src: Rc<Src>, s: usize, e: usize) -> Block {
        let mut decls = vec![];
        let t = &src.text;
        let mut i = s;
        while i < e {
            let end = scan(t, i, e, b";").unwrap_or(e);
            let d = &t[i..end];
            if let Some(c) = d.find(':') {
                let name = d[..c].trim();
                if !name.is_empty() && !name.contains(['{', ' ', '\n']) {
                    let (prop, atom) = lookup(name);
                    let raw = &d[c + 1..];
                    let mut vs = i + c + 1 + (raw.len() - raw.trim_start().len());
                    let mut v = raw.trim();
                    let mut imp = false;
                    if let Some(b) = v.rfind('!') {
                        if v[b + 1..].trim().eq_ignore_ascii_case("important") {
                            imp = true;
                            v = v[..b].trim_end();
                        }
                    }
                    if v.is_empty() {
                        vs = vs.min(end);
                    }
                    if !v.is_empty() || prop == Prop::Custom {
                        decls.push(Decl { prop, imp, name: atom, s: vs as u32, e: (vs + v.len()) as u32 });
                    }
                }
            }
            i = end + 1;
        }
        decls.shrink_to_fit();
        Block { src, decls }
    }
    #[inline]
    pub fn val(&self, d: &Decl) -> &str {
        &self.src.text[d.s as usize..d.e as usize]
    }
    pub fn css_text(&self) -> String {
        let mut o = String::new();
        for d in &self.decls {
            if !o.is_empty() {
                o.push(' ');
            }
            o.push_str(d.name.s());
            o.push_str(": ");
            o.push_str(self.val(d));
            if d.imp {
                o.push_str(" !important");
            }
            o.push(';');
        }
        o
    }
}

#[derive(Clone, Debug)]
pub enum Cond {
    Media(Rc<str>),
    Container(Rc<str>),
}

pub struct Rule {
    pub sels: Rc<[Selector]>,
    pub src: Rc<Src>,
    range: (u32, u32),
    block: OnceCell<Rc<Block>>,
    /// Condições aninhadas (@media, @container).
    pub conds: Rc<[Cond]>,
    /// Índice em `Sheet::layers` + 1; 0 = sem camada.
    pub layer: u16,
    /// Índice da regra de topo (CSSOM).
    pub top: std::cell::Cell<u32>,
    /// Regra aninhada: `&` refere-se à lista do pai.
    pub scope: Option<Rc<[Selector]>>,
}
impl Rule {
    pub fn block(&self) -> &Rc<Block> {
        self.block.get_or_init(|| Rc::new(Block::range(self.src.clone(), self.range.0 as usize, self.range.1 as usize)))
    }
}
#[derive(Clone, Debug)]
pub struct FontFace {
    pub family: String,
    pub weight: (u16, u16),
    pub italic: bool,
    pub srcs: Vec<(String, bool)>, // (url ou nome local, é local)
    pub ranges: Vec<(u32, u32)>,
    pub base: Rc<str>,
}
pub struct Keyframes {
    pub name: Atom,
    pub frames: Vec<(f32, Rc<Block>)>,
}

#[derive(Default)]
pub struct Sheet {
    pub rules: Vec<Rc<Rule>>,
    pub fonts: Vec<FontFace>,
    pub keyframes: Vec<Keyframes>,
    pub imports: Vec<(String, String)>, // url, mídia
    pub layers: Vec<String>,
    pub props: Vec<(Atom, Rc<str>)>, // @property com initial-value
    pub tops: u32,
    pub media: String,
    pub disabled: bool,
}

/// Procura um dos bytes no nível de topo (fora de parênteses e strings).
fn scan(t: &str, mut i: usize, e: usize, set: &[u8]) -> Option<usize> {
    let b = t.as_bytes();
    let mut depth = 0i32;
    while i < e {
        let c = b[i];
        if depth == 0 && set.contains(&c) {
            return Some(i);
        }
        match c {
            b'"' | b'\'' => {
                i += 1;
                while i < e && b[i] != c {
                    if b[i] == b'\\' {
                        i += 1;
                    } else if b[i] == b'\n' {
                        break;
                    }
                    i += 1;
                }
            }
            b'\\' => i += 1,
            b'(' => {
                // url(...) sem aspas pode conter `;` e `{`.
                if i >= 3 && t.is_char_boundary(i - 3) && b[i - 3..i].eq_ignore_ascii_case(b"url") {
                    let mut j = i + 1;
                    while j < e && b[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j < e && b[j] != b'"' && b[j] != b'\'' {
                        while j < e && b[j] != b')' {
                            j += if b[j] == b'\\' { 2 } else { 1 };
                        }
                        i = j + 1;
                        continue;
                    }
                }
                depth += 1
            }
            b'[' => depth += 1,
            b')' | b']' => depth = (depth - 1).max(0),
            b'{' => depth += 1,
            b'}' => depth = (depth - 1).max(0),
            _ => {}
        }
        i += 1;
    }
    None
}

pub fn strip_comments(s: &str) -> String {
    if !s.contains("/*") {
        return s.to_string();
    }
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let (mut i, mut st) = (0, 0);
    let mut q = 0u8;
    while i < b.len() {
        let c = b[i];
        if q != 0 {
            if c == b'\\' {
                i += 1;
            } else if c == q || c == b'\n' {
                q = 0;
            }
        } else if c == b'"' || c == b'\'' {
            q = c;
        } else if c == b'/' && b.get(i + 1) == Some(&b'*') {
            out.push_str(&s[st..i]);
            let e = s[i + 2..].find("*/").map_or(s.len(), |x| i + 2 + x + 2);
            i = e;
            st = e;
            continue;
        }
        i += 1;
    }
    out.push_str(&s[st.min(s.len())..]);
    out
}

struct Pc {
    conds: Rc<[Cond]>,
    layer: u16,
    parent: Option<Rc<[Selector]>>,
    prefix: String,
}

impl Sheet {
    pub fn parse(text: &str, base: &str) -> Sheet {
        let mut s = Sheet::default();
        let text = strip_comments(text).replace("<!--", "").replace("-->", "");
        let src = Rc::new(Src { text, base: base.into() });
        let e = src.text.len();
        s.rules(&src, 0, e, &Pc { conds: Rc::new([]), layer: 0, parent: None, prefix: String::new() }, true);
        s.rules.shrink_to_fit();
        s
    }
    /// `CSSStyleSheet.insertRule`.
    pub fn insert_rule(&mut self, text: &str, base: &str, index: u32) -> bool {
        let mut t = Sheet::parse(text, base);
        if t.tops == 0 {
            return false;
        }
        let index = index.min(self.tops);
        for r in &self.rules {
            if r.top.get() >= index {
                r.top.set(r.top.get() + 1);
            }
        }
        let at = self.rules.iter().position(|r| r.top.get() > index).unwrap_or(self.rules.len());
        for r in t.rules.iter_mut().filter_map(Rc::get_mut) {
            r.top.set(index);
            if r.layer > 0 {
                let n = t.layers[r.layer as usize - 1].clone();
                r.layer = self.layer(&n);
            }
        }
        self.rules.splice(at..at, t.rules);
        self.fonts.append(&mut t.fonts);
        self.keyframes.append(&mut t.keyframes);
        self.tops += 1;
        true
    }
    pub fn delete_rule(&mut self, index: u32) {
        self.rules.retain(|r| r.top.get() != index);
        for r in &self.rules {
            if r.top.get() > index {
                r.top.set(r.top.get() - 1);
            }
        }
        self.tops = self.tops.saturating_sub(1);
    }
    fn layer(&mut self, n: &str) -> u16 {
        match self.layers.iter().position(|l| l == n) {
            Some(i) => i as u16 + 1,
            None => {
                self.layers.push(n.into());
                self.layers.len() as u16
            }
        }
    }
    fn rules(&mut self, src: &Rc<Src>, mut i: usize, e: usize, pc: &Pc, top: bool) {
        let t = &src.text;
        let b = t.as_bytes();
        while i < e {
            while i < e && (b[i].is_ascii_whitespace() || b[i] == b';' || b[i] == b'}') {
                i += 1;
            }
            if i >= e {
                break;
            }
            let Some(p) = scan(t, i, e, b"{;") else { break };
            let head = t[i..p].trim();
            if b[p] == b';' {
                self.statement(head, pc);
                if top && head.starts_with('@') {
                    self.tops += 1;
                }
                i = p + 1;
                continue;
            }
            let close = scan(t, p + 1, e, b"}").unwrap_or(e);
            if head.starts_with('@') {
                self.at_rule(src, head, p + 1, close, pc);
            } else {
                self.style_rule(src, head, p + 1, close, pc);
            }
            if top {
                self.tops += 1;
            }
            i = close + 1;
        }
    }
    fn statement(&mut self, h: &str, pc: &Pc) {
        if let Some(r) = strip_at(h, "@import") {
            let p = parts(r);
            if let Some(u) = p.first() {
                let u = url(u).unwrap_or_else(|| unquote(u));
                let m = p[1..].iter().filter(|x| !x.starts_with("layer") && !x.starts_with("supports")).copied().collect::<Vec<_>>().join(" ");
                self.imports.push((u, m));
            }
        } else if let Some(r) = strip_at(h, "@layer") {
            for n in split(r, b',') {
                self.layer(&format!("{}{}", pc.prefix, n));
            }
        }
    }
    fn style_rule(&mut self, src: &Rc<Src>, head: &str, s: usize, e: usize, pc: &Pc) {
        let nested_head;
        let head = if pc.parent.is_some() && !head.contains('&') {
            // Seletor aninhado sem `&` é descendente do pai.
            nested_head = split(head, b',').iter().map(|x| format!("& {x}")).collect::<Vec<_>>().join(",");
            &nested_head
        } else {
            head
        };
        let Some(sels) = parse_list(head) else { return };
        let sels: Rc<[Selector]> = sels.into();
        // Regras aninhadas: separa declarações de blocos.
        let mut decl_end = e;
        let mut nested = vec![];
        if src.text[s..e].contains('{') {
            let mut i = s;
            while i < e {
                let Some(p) = scan(&src.text, i, e, b"{;") else { break };
                if src.text.as_bytes()[p] == b'{' {
                    decl_end = decl_end.min(i);
                    let c = scan(&src.text, p + 1, e, b"}").unwrap_or(e);
                    nested.push((i, c + 1));
                    i = c + 1;
                } else {
                    if !nested.is_empty() {
                        nested.push((i, p + 1));
                    }
                    i = p + 1;
                }
            }
            if !nested.is_empty() && i < e && !src.text[i..e].trim().is_empty() {
                nested.push((i, e));
            }
        }
        let push = |me: &mut Self, s: usize, e: usize| {
            me.rules.push(Rc::new(Rule {
                sels: sels.clone(),
                src: src.clone(),
                range: (s as u32, e as u32),
                block: OnceCell::new(),
                conds: pc.conds.clone(),
                layer: pc.layer,
                top: std::cell::Cell::new(me.tops),
                scope: pc.parent.clone(),
            }))
        };
        push(self, s, decl_end);
        if !nested.is_empty() {
            let inner = Pc { conds: pc.conds.clone(), layer: pc.layer, parent: Some(sels.clone()), prefix: pc.prefix.clone() };
            for (a, b) in nested {
                let end = b.min(e);
                if src.text[a..end].contains('{') {
                    self.rules(src, a, end, &inner, false);
                } else {
                    push(self, a, end);
                }
            }
        }
    }
    fn at_rule(&mut self, src: &Rc<Src>, h: &str, s: usize, e: usize, pc: &Pc) {
        let body = &src.text[s..e];
        let sub = |c: Option<Cond>, layer: u16, prefix: String| Pc {
            conds: match c {
                Some(c) => pc.conds.iter().cloned().chain([c]).collect(),
                None => pc.conds.clone(),
            },
            layer,
            parent: pc.parent.clone(),
            prefix,
        };
        let inner = |me: &mut Self, p: Pc| {
            // Dentro de uma regra aninhada, @media pode conter só declarações.
            if let (Some(par), false) = (&p.parent, body.contains('{')) {
                me.rules.push(Rc::new(Rule {
                    sels: par.clone(),
                    src: src.clone(),
                    range: (s as u32, e as u32),
                    block: OnceCell::new(),
                    conds: p.conds.clone(),
                    layer: p.layer,
                    top: std::cell::Cell::new(me.tops),
                    scope: None,
                }));
                return;
            }
            me.rules(src, s, e, &p, false)
        };
        if let Some(q) = strip_at(h, "@media") {
            inner(self, sub(Some(Cond::Media(q.into())), pc.layer, pc.prefix.clone()));
        } else if let Some(q) = strip_at(h, "@supports") {
            if supports(q) {
                inner(self, sub(None, pc.layer, pc.prefix.clone()));
            }
        } else if let Some(q) = strip_at(h, "@container") {
            inner(self, sub(Some(Cond::Container(q.into())), pc.layer, pc.prefix.clone()));
        } else if let Some(n) = strip_at(h, "@layer") {
            let n = if n.is_empty() { format!("{}#{}", pc.prefix, self.layers.len()) } else { format!("{}{}", pc.prefix, n) };
            let l = self.layer(&n);
            inner(self, sub(None, l, n + "."));
        } else if h.starts_with("@scope") || h.starts_with("@document") || h.starts_with("@-moz-document") {
            if let Some(q) = strip_at(h, "@scope") {
                if let Some((_, a)) = func(split(q, b' ').first().map(|x| if x.starts_with('(') { *x } else { "" }).unwrap_or("")).or(None) {
                    let _ = a;
                }
                let inner_sel = q.trim().strip_prefix('(').and_then(|x| x.find(')').map(|i| &x[..i]));
                if let Some(l) = inner_sel.and_then(parse_list) {
                    let p = Pc { conds: pc.conds.clone(), layer: pc.layer, parent: Some(l.into()), prefix: pc.prefix.clone() };
                    self.rules(src, s, e, &p, false);
                }
            }
        } else if h.starts_with("@font-face") {
            let b = Block::range(src.clone(), s, e);
            if let Some(f) = font_face(&b) {
                self.fonts.push(f);
            }
        } else if let Some(n) = strip_at(h, "@keyframes").or_else(|| strip_at(h, "@-webkit-keyframes")) {
            let mut frames = vec![];
            let mut i = s;
            while let Some(p) = scan(&src.text, i, e, b"{") {
                let c = scan(&src.text, p + 1, e, b"}").unwrap_or(e);
                let bl = Rc::new(Block::range(src.clone(), p + 1, c));
                for k in split(&src.text[i..p], b',') {
                    let o = match k {
                        "from" => 0.0,
                        "to" => 1.0,
                        k => match number(k) {
                            Some((v, "%")) => v / 100.0,
                            _ => continue,
                        },
                    };
                    frames.push((o, bl.clone()));
                }
                i = c + 1;
            }
            frames.sort_by(|a, b| a.0.total_cmp(&b.0));
            self.keyframes.push(Keyframes { name: Atom::new(&unquote(n)), frames });
        } else if let Some(n) = strip_at(h, "@property") {
            let b = Block::range(src.clone(), s, e);
            for d in &b.decls {
                if d.name.s() == "initial-value" {
                    self.props.push((Atom::new(n), b.val(d).into()));
                }
            }
        }
    }
}
fn strip_at<'a>(h: &'a str, k: &str) -> Option<&'a str> {
    if h.len() >= k.len() && h.is_char_boundary(k.len()) && h[..k.len()].eq_ignore_ascii_case(k) {
        let r = &h[k.len()..];
        if r.is_empty() || !r.as_bytes()[0].is_ascii_alphanumeric() && r.as_bytes()[0] != b'-' {
            return Some(r.trim());
        }
    }
    None
}

fn font_face(b: &Block) -> Option<FontFace> {
    let mut f =
        FontFace { family: String::new(), weight: (400, 400), italic: false, srcs: vec![], ranges: vec![], base: b.src.base.clone() };
    for d in &b.decls {
        let v = b.val(d);
        match d.name.s() {
            "font-family" => f.family = unquote(v).to_ascii_lowercase(),
            "font-style" => f.italic = v.starts_with("italic") || v.starts_with("oblique"),
            "font-weight" => {
                let w: Vec<u16> = parts(v)
                    .iter()
                    .filter_map(|x| match *x {
                        "normal" => Some(400),
                        "bold" => Some(700),
                        x => number(x).map(|n| n.0 as u16),
                    })
                    .collect();
                if let Some(&a) = w.first() {
                    f.weight = (a, *w.last().unwrap());
                }
            }
            "src" => {
                let mut l = vec![];
                for s in split(v, b',') {
                    let p = parts(s);
                    let Some(first) = p.first() else { continue };
                    if let Some((n, a)) = func(first) {
                        if n.eq_ignore_ascii_case("local") {
                            l.push((unquote(a), true));
                            continue;
                        }
                    }
                    let Some(u) = url(first) else { continue };
                    let fmt = p.get(1).copied().unwrap_or("").to_ascii_lowercase();
                    let lu = u.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
                    if fmt.contains("svg") || fmt.contains("embedded-opentype") || lu.ends_with(".eot") || lu.ends_with(".svg") {
                        continue;
                    }
                    l.push((u, false));
                }
                if !l.is_empty() {
                    f.srcs = l;
                }
            }
            "unicode-range" => {
                for r in split(v, b',') {
                    let r = r.trim_start_matches(['U', 'u']).trim_start_matches('+');
                    let (a, z) = match r.split_once('-') {
                        Some((a, z)) => (a.to_string(), z.to_string()),
                        None => (r.replace('?', "0"), r.replace('?', "F")),
                    };
                    if let (Ok(a), Ok(z)) = (u32::from_str_radix(a.trim(), 16), u32::from_str_radix(z.trim(), 16)) {
                        f.ranges.push((a, z));
                    }
                }
            }
            _ => {}
        }
    }
    (!f.family.is_empty() && !f.srcs.is_empty()).then_some(f)
}

/// Ambiente avaliado por media queries.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Env {
    pub w: f32,
    pub h: f32,
    pub dark: bool,
    pub dpr: f32,
}

pub fn media(q: &str, env: &Env) -> bool {
    let q = q.trim();
    q.is_empty()
        || split(q, b',').iter().any(|q| {
            let l = q.to_ascii_lowercase();
            let (neg, r) = match l.strip_prefix("not ") {
                Some(r) if !r.trim_start().starts_with('(') => (true, r),
                _ => (false, l.strip_prefix("only ").unwrap_or(&l)),
            };
            cond(r, &|f| match f {
                "all" | "screen" => Some(true),
                "print" | "speech" | "tty" | "tv" | "projection" | "handheld" | "braille" | "embossed" | "aural" => Some(false),
                f => feature(f, env),
            })
            .unwrap_or(false)
                != neg
        })
}

/// Expressão booleana com `and`/`or`/`not` e parênteses. `None` = desconhecido.
fn cond(s: &str, leaf: &dyn Fn(&str) -> Option<bool>) -> Option<bool> {
    let s = s.trim();
    let mut toks = vec![];
    for p in split_words(s) {
        toks.push(p);
    }
    let mut acc: Option<bool> = None;
    let mut op = "and";
    let mut neg = false;
    for t in toks {
        match t {
            "and" | "or" => op = t,
            "not" => neg = !neg,
            t => {
                let mut v = if let Some(r) = t.strip_prefix('(') {
                    let r = r.strip_suffix(')').unwrap_or(r).trim();
                    let nested = r.starts_with('(') || r.starts_with("not ") || r.contains(") and ") || r.contains(") or ");
                    if nested {
                        cond(r, leaf)
                    } else {
                        leaf(r)
                    }
                } else {
                    leaf(t)
                };
                if neg {
                    v = v.map(|x| !x);
                    neg = false;
                }
                acc = match acc {
                    None => Some(v?),
                    Some(a) => Some(if op == "or" { a || v.unwrap_or(false) } else { a && v.unwrap_or(false) }),
                };
            }
        }
    }
    acc
}
fn split_words(s: &str) -> Vec<&str> {
    // Parênteses contam como uma palavra mesmo colados em `and`.
    let b = s.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let st = i;
        let mut d = 0;
        while i < b.len() && (d > 0 || !b[i].is_ascii_whitespace()) {
            match b[i] {
                b'(' => d += 1,
                b')' => {
                    d -= 1;
                    if d == 0 {
                        i += 1;
                        break;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        out.push(&s[st..i]);
    }
    out
}
fn feature(f: &str, env: &Env) -> Option<bool> {
    let un = Units { em: 16.0, rem: 16.0, vw: env.w, vh: env.h, lh: 16.0, cqw: env.w, cqh: env.h };
    range_feature(f, &un, &|n| {
        Some(match n {
            "width" | "device-width" => env.w,
            "height" | "device-height" => env.h,
            "aspect-ratio" | "device-aspect-ratio" => env.w / env.h.max(1.0),
            "resolution" | "device-pixel-ratio" | "-webkit-device-pixel-ratio" => env.dpr,
            "color" => 8.0,
            "monochrome" | "color-index" | "grid" => 0.0,
            _ => return None,
        })
    })
    .or_else(|| {
        let (n, v) = match f.split_once(':') {
            Some((n, v)) => (n.trim(), Some(v.trim())),
            None => (f.trim(), None),
        };
        let is = |x: &str| v.is_none_or(|v| v == x);
        Some(match n {
            "orientation" => is(if env.w >= env.h { "landscape" } else { "portrait" }),
            "prefers-color-scheme" => is(if env.dark { "dark" } else { "light" }),
            // O perfil de baixo consumo anuncia movimento reduzido.
            "prefers-reduced-motion" => is("reduce"),
            "prefers-reduced-data" | "prefers-reduced-transparency" | "prefers-contrast" | "inverted-colors" => v == Some("no-preference") || v == Some("none"),
            "forced-colors" => v == Some("none"),
            "hover" | "any-hover" => is("hover"),
            "pointer" | "any-pointer" => is("fine"),
            "update" => is("fast"),
            "scripting" => is("enabled"),
            "display-mode" => is("browser"),
            "color-gamut" => is("srgb"),
            "dynamic-range" | "video-dynamic-range" => is("standard"),
            "overflow-block" => is("scroll"),
            "overflow-inline" => is("scroll"),
            _ => return None,
        })
    })
}
fn range_feature(f: &str, un: &Units, get: &dyn Fn(&str) -> Option<f32>) -> Option<bool> {
    let val = |s: &str| -> Option<f32> {
        let s = s.trim();
        if let Some((a, b)) = s.split_once('/') {
            return Some(number(a.trim())?.0 / number(b.trim())?.0);
        }
        if let Some((v, u)) = number(s) {
            match u.trim() {
                "" => return Some(v),
                "dppx" | "x" => return Some(v),
                "dpi" => return Some(v / 96.0),
                "dpcm" => return Some(v / 37.8),
                _ => {}
            }
        }
        length(s, un).map(|l| l.resolve(0.0))
    };
    if let Some((n, v)) = f.split_once(':') {
        let n = n.trim();
        let v = val(v)?;
        let (n, op) = if let Some(r) = n.strip_prefix("min-") {
            (r.to_string(), 1)
        } else if let Some(r) = n.strip_prefix("max-") {
            (r.to_string(), -1)
        } else if n.contains("min--moz-device") || n.starts_with("-webkit-min-") {
            ("resolution".to_string(), 1)
        } else if n.starts_with("-webkit-max-") {
            ("resolution".to_string(), -1)
        } else {
            (n.to_string(), 0)
        };
        let x = get(&n)?;
        return Some(match op {
            1 => x >= v - 0.001,
            -1 => x <= v + 0.001,
            _ => (x - v).abs() < 0.01,
        });
    }
    if f.contains(['<', '>', '=']) {
        // `a <= width < b`, `width >= a`
        let mut toks = vec![];
        let mut st = 0;
        let b = f.as_bytes();
        let mut i = 0;
        while i < b.len() {
            if matches!(b[i], b'<' | b'>' | b'=') {
                let e = if b.get(i + 1) == Some(&b'=') { i + 2 } else { i + 1 };
                toks.push(f[st..i].trim());
                toks.push(&f[i..e]);
                st = e;
                i = e;
            } else {
                i += 1;
            }
        }
        toks.push(f[st..].trim());
        let v = |s: &str| get(s).or_else(|| val(s));
        let mut i = 0;
        while i + 2 < toks.len() {
            let (a, c) = (v(toks[i])?, v(toks[i + 2])?);
            let ok = match toks[i + 1] {
                "<" => a < c,
                "<=" => a <= c,
                ">" => a > c,
                ">=" => a >= c,
                _ => (a - c).abs() < 0.01,
            };
            if !ok {
                return Some(false);
            }
            i += 2;
        }
        return Some(true);
    }
    get(f.trim()).map(|v| v != 0.0)
}

/// `[nome] (cond)`: `(nome, condição)`.
pub fn container_prelude(q: &str) -> (Option<&str>, &str) {
    let q = q.trim();
    if q.starts_with('(') || q.starts_with("not ") || q.starts_with("style(") {
        return (None, q);
    }
    match q.find([' ', '(']) {
        Some(i) => (Some(q[..i].trim()), q[i..].trim()),
        None => (Some(q), ""),
    }
}
pub fn container(q: &str, w: f32, h: f32) -> bool {
    let un = Units { em: 16.0, rem: 16.0, vw: w, vh: h, lh: 16.0, cqw: w, cqh: h };
    q.is_empty()
        || cond(&q.to_ascii_lowercase(), &|f| {
            range_feature(f, &un, &|n| match n {
                "width" | "inline-size" => Some(w),
                "height" | "block-size" => Some(h),
                "aspect-ratio" => Some(w / h.max(1.0)),
                _ => None,
            })
            .or_else(|| match f.split_once(':')?.1.trim() {
                "landscape" => Some(w >= h),
                "portrait" => Some(w < h),
                _ => None,
            })
        })
        .unwrap_or(false)
}

pub fn supports(q: &str) -> bool {
    cond(q, &|f| {
        if let Some((n, a)) = func(f) {
            if n == "selector" {
                return Some(parse_list(a).is_some());
            }
            if n.starts_with("font-") {
                return Some(true);
            }
        }
        let (n, v) = f.split_once(':')?;
        Some(super::style::supports_decl(n.trim(), v.trim()))
    })
    .unwrap_or(false)
}
