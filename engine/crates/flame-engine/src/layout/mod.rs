//! Layout dirigido pelo DOM. Não há árvore de caixas persistente: cada nó
//! produz fragmentos imutáveis com posições relativas, guardados por
//! (nó, restrições). Mudar um nó invalida só o caminho até a raiz; mover um
//! subárvore não custa nada.

mod flex;
mod grid;
mod inline;
mod table;

use crate::atom::{self, Atom, FxMap};
use crate::css::style::*;
use crate::css::value::LenPct;
use crate::dom::{Document, Kind, NodeId, Ns};
use crate::font::{Fonts, Shaped};
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(u8)]
pub enum Part {
    Main,
    Before,
    After,
    Marker,
    Anon,
}
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct BoxId {
    pub n: NodeId,
    pub p: Part,
}
pub fn main(n: NodeId) -> BoxId {
    BoxId { n, p: Part::Main }
}
pub struct Kid {
    pub x: f32,
    pub y: f32,
    pub f: Rc<Frag>,
    /// Preso ao viewport (ignora a rolagem do documento).
    pub fixed: bool,
}
pub struct TextRun {
    pub node: NodeId,
    pub inst: u32,
    /// (x relativo, palavra, byte inicial no nó de texto)
    pub words: Vec<(f32, Rc<Shaped>, u32)>,
    pub asc: f32,
}
pub enum FKind {
    Box,
    Anon,
    Text(TextRun),
    /// Fatia de caixa inline em uma linha: (primeira, última).
    Inline(bool, bool),
    Replaced,
    Image(Rc<str>),
    /// Marcador gráfico de lista: 0 disco, 1 círculo, 2 quadrado, 3/4 triângulos.
    Bullet(u8),
}
#[derive(Clone, Copy)]
pub struct Oof {
    b: BoxId,
    x: f32,
    y: f32,
    fixed: bool,
}
#[derive(Clone, Copy, Debug)]
pub struct Flt {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    left: bool,
}
pub struct Frag {
    pub id: BoxId,
    pub kind: FKind,
    pub w: f32,
    pub h: f32,
    pub kids: Vec<Kid>,
    /// borda + padding (topo, direita, baixo, esquerda)
    pub bp: [f32; 4],
    pub base: f32,
    pub last: f32,
    /// Contém descendentes transformados/sticky: `ov` não serve para descarte.
    pub loose: bool,
    /// Legendas de tabela fora da caixa pintada: (acima, abaixo).
    pub cap: (f32, f32),
    /// Extensão visível incluindo descendentes: esquerda, topo, direita, baixo.
    pub ov: [f32; 4],
    oof: Vec<Oof>,
    floats: Vec<Flt>,
    mb: Strut,
    empty: bool,
}
#[derive(Clone, Copy, Default, Debug)]
pub struct Strut(f32, f32);
impl Strut {
    fn add(&mut self, m: f32) {
        if m >= 0.0 {
            self.0 = self.0.max(m)
        } else {
            self.1 = self.1.min(m)
        }
    }
    fn join(mut self, o: Strut) -> Strut {
        self.0 = self.0.max(o.0);
        self.1 = self.1.min(o.1);
        self
    }
    fn sum(self) -> f32 {
        self.0 + self.1
    }
}
/// Restrições de layout; NaN = indefinido.
#[derive(Clone, Copy, Debug)]
pub struct Cx {
    pub aw: f32,
    pub ah: f32,
    pub fw: f32,
    pub fh: f32,
    pub shrink: bool,
}
impl Cx {
    fn new(aw: f32, ah: f32) -> Cx {
        Cx { aw, ah, fw: f32::NAN, fh: f32::NAN, shrink: false }
    }
    fn same(&self, o: &Cx) -> bool {
        let e = |a: f32, b: f32| a.to_bits() == b.to_bits() || a.is_nan() && b.is_nan();
        e(self.aw, o.aw) && e(self.ah, o.ah) && e(self.fw, o.fw) && e(self.fh, o.fh) && self.shrink == o.shrink
    }
}
#[derive(Default)]
struct Entry {
    frags: Vec<(Cx, Rc<Frag>)>,
    intr: Option<(f32, f32)>,
    mt: Option<(f32, Strut)>,
}
#[derive(Default)]
pub struct Cache {
    e: Vec<Option<Box<Entry>>>,
    epoch: Vec<u32>,
    cur: u32,
    pub hits: u32,
    pub misses: u32,
}
impl Cache {
    fn get(&self, n: NodeId) -> Option<&Entry> {
        self.e.get(n as usize)?.as_deref()
    }
    fn slot(&mut self, n: NodeId) -> &mut Entry {
        let i = n as usize;
        if self.e.len() <= i {
            self.e.resize_with(i + 1, || None);
        }
        self.e[i].get_or_insert_with(Default::default)
    }
    pub fn clear(&mut self) {
        self.e.clear();
    }
    /// Consome a lista de nós sujos, invalidando cada caminho até a raiz.
    pub fn invalidate(&mut self, d: &mut Document) -> bool {
        let l = std::mem::take(&mut d.layout_dirty);
        if l.is_empty() {
            return false;
        }
        self.cur += 1;
        if self.epoch.len() < d.nodes.len() {
            self.epoch.resize(d.nodes.len(), 0);
        }
        for mut n in l {
            while n != 0 {
                if self.epoch[n as usize] == self.cur {
                    break;
                }
                self.epoch[n as usize] = self.cur;
                if let Some(e) = self.e.get_mut(n as usize) {
                    *e = None;
                }
                n = d.flat_parent(n);
            }
        }
        true
    }
}

#[derive(Default)]
pub struct Floats {
    l: Vec<Flt>,
}
impl Floats {
    /// Faixa livre em `[y, y+h)` dentro de `[x0, x1]`.
    fn range(&self, y: f32, h: f32, x0: f32, x1: f32) -> (f32, f32) {
        let (mut a, mut b) = (x0, x1);
        for f in &self.l {
            if f.y < y + h.max(0.01) && f.y + f.h > y + 0.005 && f.w > 0.0 {
                if f.left {
                    a = a.max(f.x + f.w)
                } else {
                    b = b.min(f.x)
                }
            }
        }
        (a, b)
    }
    /// Próxima borda inferior de float abaixo de `y`.
    fn next(&self, y: f32) -> Option<f32> {
        self.l.iter().map(|f| f.y + f.h).filter(|b| *b > y + 0.005).min_by(|a, b| a.total_cmp(b))
    }
    fn place(&mut self, w: f32, h: f32, left: bool, mut y: f32, x0: f32, x1: f32) -> (f32, f32) {
        // Um float nunca fica acima de outro anterior.
        if let Some(m) = self.l.iter().map(|f| f.y).max_by(|a, b| a.total_cmp(b)) {
            y = y.max(m);
        }
        loop {
            let (a, b) = self.range(y, h, x0, x1);
            if b - a >= w - 0.01 || (a <= x0 && b >= x1) {
                let x = if left { a } else { b - w };
                self.l.push(Flt { x, y, w, h, left });
                return (x, y);
            }
            match self.next(y) {
                Some(n) => y = n,
                None => {
                    let x = if left { x0 } else { x1 - w };
                    self.l.push(Flt { x, y, w, h, left });
                    return (x, y);
                }
            }
        }
    }
    fn clear(&self, c: Clear) -> f32 {
        self.l
            .iter()
            .filter(|f| match c {
                Clear::Left => f.left,
                Clear::Right => !f.left,
                Clear::Both => true,
                Clear::None => false,
            })
            .map(|f| f.y + f.h)
            .fold(f32::NEG_INFINITY, f32::max)
    }
    fn bottom(&self) -> f32 {
        self.l.iter().map(|f| f.y + f.h).fold(0.0, f32::max)
    }
}

/// Filho gerado: caixa, texto ou conteúdo sintético.
#[derive(Clone, Debug)]
pub enum K {
    Box(BoxId),
    Text(NodeId, BoxId),
    Gen(Rc<str>, BoxId),
    Img(Rc<str>, BoxId),
    Br(BoxId),
    Wbr,
}
enum Group {
    Inline(Vec<K>),
    Block(BoxId),
    Table(Vec<K>),
}
/// Resultado do conteúdo, relativo ao canto da caixa de conteúdo.
struct In {
    kids: Vec<Kid>,
    h: f32,
    base: f32,
    last: f32,
    mb: Strut,
    floats: Vec<Flt>,
    oof: Vec<Oof>,
    empty: bool,
    /// Largura usada quando o conteúdo decide (tabelas).
    w: f32,
    cap: (f32, f32),
}
impl Default for In {
    fn default() -> Self {
        In { kids: vec![], h: 0.0, base: f32::NAN, last: f32::NAN, mb: Strut::default(), floats: vec![], oof: vec![], empty: false, w: f32::NAN, cap: (0.0, 0.0) }
    }
}

pub struct Lay<'a> {
    pub d: &'a Document,
    pub f: &'a mut Fonts,
    pub nat: &'a FxMap<NodeId, (f32, f32)>,
    pub cache: &'a mut Cache,
    pub counters: &'a FxMap<BoxId, Vec<Rc<str>>>,
    /// Dimensões das imagens citadas por URL (`content`, marcadores).
    pub urls: &'a FxMap<Rc<str>, (f32, f32)>,
    pub vw: f32,
    pub vh: f32,
    depth: u32,
}

pub fn is_block(d: Display) -> bool {
    use Display::*;
    matches!(d, Block | Flex | Grid | Table | ListItem | FlowRoot | WebkitBox | TableCaption)
}
fn table_part(d: Display) -> bool {
    use Display::*;
    matches!(d, TableRow | TableRowGroup | TableHeaderGroup | TableFooterGroup | TableCell | TableColumn | TableColumnGroup)
}
fn nan(v: f32) -> bool {
    v.is_nan()
}
fn or(a: f32, b: f32) -> f32 {
    if a.is_nan() {
        b
    } else {
        a
    }
}
pub fn anon_style(p: &Style) -> Rc<Style> {
    let mut s = Style::inherit(p);
    s.bm().display = Display::Block;
    Rc::new(s)
}

impl<'a> Lay<'a> {
    pub fn new(
        d: &'a Document,
        f: &'a mut Fonts,
        nat: &'a FxMap<NodeId, (f32, f32)>,
        cache: &'a mut Cache,
        counters: &'a FxMap<BoxId, Vec<Rc<str>>>,
        urls: &'a FxMap<Rc<str>, (f32, f32)>,
        vw: f32,
        vh: f32,
    ) -> Self {
        Lay { d, f, nat, cache, counters, urls, vw, vh, depth: 0 }
    }
    /// Layout do documento inteiro; o fragmento tem a largura do viewport.
    pub fn document(&mut self) -> Rc<Frag> {
        let r = self.d.doc_el();
        let mut kids = vec![];
        let mut oof = vec![];
        let mut h: f32 = 0.0;
        if r != 0 && self.d.style(r).is_some_and(|s| s.b.display != Display::None) {
            let b = main(r);
            let s = self.style(b);
            let (m, _) = self.edges(&s, self.vw);
            let cx = Cx::new(self.vw, self.vh);
            let mt = or(m[0], 0.0);
            let f = self.block(b, &cx, None);
            let ml = if nan(m[3]) { ((self.vw - f.w) / if nan(m[1]) { 2.0 } else { 1.0 }).max(0.0) } else { m[3] };
            h = mt + f.h + f.mb.sum().max(0.0);
            self.lift(&f, ml, mt, &mut oof);
            kids.push(Kid { x: ml, y: mt, f, fixed: false });
        }
        let rest = self.place_oof(&mut kids, oof, 0.0, 0.0, self.vw, self.vh, true, true);
        debug_assert!(rest.is_empty());
        let mut f = Frag {
            id: main(self.d.root),
            kind: FKind::Box,
            w: self.vw,
            h: h.max(self.vh),
            kids,
            bp: [0.0; 4],
            base: f32::NAN,
            last: f32::NAN,
            ov: [0.0; 4],
            cap: (0.0, 0.0),
            loose: false,
            oof: vec![],
            floats: vec![],
            mb: Strut::default(),
            empty: false,
        };
        f.ov = Self::overflow(&f, false);
        f.loose = true;
        Rc::new(f)
    }
    pub fn style(&self, b: BoxId) -> Rc<Style> {
        let e = self.d.el(b.n);
        let s = match b.p {
            Part::Main => e.and_then(|e| e.style.clone()),
            Part::Before => e.and_then(|e| e.before.clone()),
            Part::After => e.and_then(|e| e.after.clone()),
            Part::Marker => self.d.ext_ref(b.n).and_then(|x| x.marker.clone()).or_else(|| e.and_then(|e| e.style.clone())),
            Part::Anon => e.and_then(|e| e.style.as_ref().map(|s| anon_style(s))),
        };
        s.unwrap_or_else(Style::initial)
    }
    /// (margens, borda+padding); margem `auto` = NaN.
    fn edges(&self, s: &Style, w: f32) -> ([f32; 4], [f32; 4]) {
        let w = if w.is_finite() { w } else { 0.0 };
        let mut m = [0.0; 4];
        let mut p = s.border();
        // Bordas de linha/grupo não ocupam espaço; tabela colapsada não tem padding.
        if matches!(s.b.display, Display::TableRow | Display::TableRowGroup | Display::TableHeaderGroup | Display::TableFooterGroup) {
            return ([0.0; 4], [0.0; 4]);
        }
        let nopad = s.i.collapse_borders && matches!(s.b.display, Display::Table | Display::InlineTable);
        for i in 0..4 {
            m[i] = match &s.b.margin[i] {
                Size::L(l) => l.resolve(w),
                _ => f32::NAN,
            };
            if !nopad {
                p[i] += s.b.pad[i].resolve(w);
            }
        }
        (m, p)
    }
    /// Elementos cujo conteúdo não é layout de filhos do DOM.
    pub fn atomic(d: &Document, n: NodeId) -> bool {
        let x = d.n(n);
        match x.ns {
            Ns::Html => matches!(
                x.name,
                atom::IMG | atom::VIDEO | atom::CANVAS | atom::IFRAME | atom::INPUT | atom::TEXTAREA | atom::SELECT | atom::PROGRESS
                    | atom::METER | atom::EMBED | atom::AUDIO
            ) && !(x.name == atom::INPUT && Self::button_input(d, n)),
            Ns::Svg => d.is_svg_root(n),
            _ => false,
        }
    }
    fn button_input(d: &Document, n: NodeId) -> bool {
        matches!(d.input_type(n).to_ascii_lowercase().as_str(), "submit" | "button" | "reset")
    }

    // ---- geração de caixas ----

    fn kids(&self, b: BoxId) -> Vec<K> {
        let mut o = vec![];
        match b.p {
            Part::Main => {
                let s = self.style(b);
                if s.b.cv_hidden {
                    return o;
                }
                if s.b.display == Display::ListItem && s.i.list_inside {
                    if let Some(t) = self.marker_text(b.n, &s) {
                        o.push(K::Gen(t, BoxId { n: b.n, p: Part::Marker }));
                    }
                }
                self.push_kids(b.n, &mut o)
            }
            Part::Before | Part::After => {
                let s = self.style(b);
                let gen = self.counters.get(&b);
                let mut ci = 0;
                for c in s.m.content.iter().flat_map(|c| c.iter()) {
                    match c {
                        Content::Str(t) => o.push(K::Gen(t.clone(), b)),
                        Content::Attr(a) => o.push(K::Gen(self.d.attr(b.n, *a).unwrap_or("").into(), b)),
                        Content::Url(u) => o.push(K::Img(u.clone(), b)),
                        Content::Counter(..) | Content::Counters(..) => {
                            if let Some(t) = gen.and_then(|g| g.get(ci)) {
                                o.push(K::Gen(t.clone(), b));
                            }
                            ci += 1;
                        }
                        Content::Quote(open) => o.push(K::Gen(if *open { "“" } else { "”" }.into(), b)),
                        Content::None => {}
                    }
                }
            }
            _ => {}
        }
        o
    }
    fn push_kids(&self, n: NodeId, o: &mut Vec<K>) {
        let e = self.d.el(n).unwrap();
        if let Some(s) = &e.before {
            if s.b.display == Display::Contents {
                o.extend(self.kids(BoxId { n, p: Part::Before }));
            } else {
                o.push(K::Box(BoxId { n, p: Part::Before }));
            }
        }
        if self.d.is(n, atom::INPUT) {
            // Botões <input>: o rótulo é o valor.
            let v = if self.d.has_attr(n, atom::VALUE) || self.d.ext_ref(n).is_some_and(|x| x.value.is_some()) {
                self.d.value(n)
            } else {
                match self.d.input_type(n).to_ascii_lowercase().as_str() {
                    "submit" => "Enviar".into(),
                    "reset" => "Limpar".into(),
                    _ => String::new(),
                }
            };
            o.push(K::Gen(v.into(), main(n)));
        } else {
            let closed = self.d.is(n, atom::DETAILS) && !self.d.has_attr(n, atom::OPEN);
            let has_flat = self.d.ext_ref(n).is_some_and(|x| x.shadow != 0 || !x.assigned.is_empty());
            if has_flat {
                for c in self.d.flat_children(n) {
                    self.push_kid(n, c, closed, o);
                }
            } else {
                for c in self.d.children(n) {
                    self.push_kid(n, c, closed, o);
                }
            }
        }
        if let Some(s) = &e.after {
            if s.b.display == Display::Contents {
                o.extend(self.kids(BoxId { n, p: Part::After }));
            } else {
                o.push(K::Box(BoxId { n, p: Part::After }));
            }
        }
    }
    fn push_kid(&self, n: NodeId, c: NodeId, closed: bool, o: &mut Vec<K>) {
        let x = self.d.n(c);
        match x.kind {
            Kind::Text if !closed => {
                if !self.d.data(c).is_empty() {
                    o.push(K::Text(c, main(n)))
                }
            }
            Kind::Element => {
                if closed && !self.d.is(c, atom::SUMMARY) {
                    return;
                }
                let Some(s) = self.d.style(c) else { return };
                match s.b.display {
                    Display::None => {}
                    Display::Contents => self.push_kids(c, o),
                    _ if x.ns == Ns::Html && x.name == atom::BR => o.push(K::Br(main(n))),
                    _ if x.ns == Ns::Html && x.name == atom::WBR => o.push(K::Wbr),
                    _ if x.ns == Ns::Html && x.name == atom::IMG && !self.nat.contains_key(&c) && self.alt_text(c, s) => {
                        o.push(K::Gen(self.d.attr(c, atom::ALT).unwrap().into(), main(c)))
                    }
                    _ => o.push(K::Box(main(c))),
                }
            }
            _ => {}
        }
    }
    /// Imagem ausente e sem tamanho definido: mostra o texto alternativo.
    fn alt_text(&self, n: NodeId, s: &Style) -> bool {
        self.d.attr(n, atom::ALT).is_some_and(|a| !a.trim().is_empty())
            && s.b.w == Size::Auto
            && s.b.h == Size::Auto
            && !is_block(s.b.display)
            && !s.out_of_flow()
    }
    fn groups(&self, ks: Vec<K>) -> Vec<Group> {
        let mut o: Vec<Group> = vec![];
        let mut run: Vec<K> = vec![];
        let mut any_block = false;
        for k in ks {
            let blk = match &k {
                K::Box(b) => {
                    let s = self.style(*b);
                    if table_part(s.b.display) && !s.out_of_flow() && s.b.float == Float::None {
                        self.flush(&mut run, &mut o);
                        any_block = true;
                        match o.last_mut() {
                            Some(Group::Table(v)) => v.push(k),
                            _ => o.push(Group::Table(vec![k])),
                        }
                        continue;
                    }
                    // Floats e absolutos ficam no fluxo inline em curso.
                    let inflow = s.b.float == Float::None && !s.out_of_flow();
                    if inflow {
                        is_block(s.b.display)
                    } else {
                        run.is_empty()
                    }
                }
                _ => false,
            };
            if blk {
                let K::Box(b) = k else { unreachable!() };
                self.flush(&mut run, &mut o);
                any_block = true;
                o.push(Group::Block(b));
            } else {
                if matches!(o.last(), Some(Group::Table(_))) && run.is_empty() && self.blank(&k) {
                    continue;
                }
                run.push(k);
            }
        }
        let _ = any_block;
        self.flush(&mut run, &mut o);
        o
    }
    fn blank(&self, k: &K) -> bool {
        match k {
            K::Text(n, ow) => {
                let c = self.d.style(ow.n).map_or(Collapse::Collapse, |s| s.i.collapse);
                match c {
                    Collapse::Collapse => self.d.data(*n).bytes().all(|b| matches!(b, b' ' | b'\n' | b'\t' | b'\r' | 0xc)),
                    Collapse::PreserveBreaks => self.d.data(*n).bytes().all(|b| matches!(b, b' ' | b'\t')),
                    _ => false,
                }
            }
            K::Gen(t, _) => t.is_empty(),
            _ => false,
        }
    }
    fn flush(&self, run: &mut Vec<K>, o: &mut Vec<Group>) {
        if run.is_empty() {
            return;
        }
        let r = std::mem::take(run);
        if r.iter().all(|k| self.blank(k)) {
            return;
        }
        o.push(Group::Inline(r));
    }

    // ---- tamanhos ----

    fn bb(s: &Style, v: f32, bp: f32) -> f32 {
        if s.b.border_box {
            v.max(bp)
        } else {
            v + bp
        }
    }
    /// Altura definida (border-box) ou NaN.
    fn def_h(&self, s: &Style, z: &Size, ah: f32, bpv: f32) -> f32 {
        match z {
            Size::L(l) if !l.has_pct() => Self::bb(s, l.resolve(0.0), bpv),
            Size::L(l) if !nan(ah) => Self::bb(s, l.resolve(ah), bpv),
            Size::Stretch if !nan(ah) => ah,
            _ => f32::NAN,
        }
    }
    fn clamp_h(&self, s: &Style, h: f32, ah: f32, bpv: f32) -> f32 {
        let mx = self.def_h(s, &s.b.max_h, ah, bpv);
        let mn = self.def_h(s, &s.b.min_h, ah, bpv);
        let h = if nan(mx) { h } else { h.min(mx) };
        if nan(mn) {
            h
        } else {
            h.max(mn)
        }
    }
    fn size_w(&mut self, b: BoxId, s: &Style, z: &Size, aw: f32, avail: f32, bph: f32) -> f32 {
        match z {
            Size::L(l) if !l.has_pct() || aw.is_finite() => Self::bb(s, l.resolve(aw), bph),
            Size::MinContent => self.intr(b).0,
            Size::MaxContent => self.intr(b).1,
            Size::Fit => {
                let (a, z) = self.intr(b);
                avail.max(a).min(z)
            }
            Size::Stretch => avail,
            _ => f32::NAN,
        }
    }
    fn clamp_w(&mut self, b: BoxId, s: &Style, w: f32, aw: f32, bph: f32) -> f32 {
        let mut w = w;
        if s.b.max_w != Size::None {
            let m = self.size_w(b, s, &s.b.max_w, aw, aw, bph);
            if !nan(m) {
                w = w.min(m);
            }
        }
        if s.b.min_w != Size::Auto {
            let m = self.size_w(b, s, &s.b.min_w, aw, aw, bph);
            if !nan(m) {
                w = w.max(m);
            }
        }
        w.max(bph)
    }
    /// Largura border-box usada.
    fn width(&mut self, b: BoxId, s: &Style, cx: &Cx, m: &[f32; 4], bp: &[f32; 4]) -> f32 {
        if !nan(cx.fw) {
            return cx.fw;
        }
        let bph = bp[1] + bp[3];
        let avail = (cx.aw - or(m[1], 0.0) - or(m[3], 0.0)).max(0.0);
        let mut w = self.size_w(b, s, &s.b.w, cx.aw, avail, bph);
        if nan(w) {
            if let Some(r) = s.b.ratio {
                let bpv = bp[0] + bp[2];
                let h = if !nan(cx.fh) { cx.fh } else { self.def_h(s, &s.b.h, cx.ah, bpv) };
                if !nan(h) {
                    w = if s.b.border_box { h * r } else { (h - bpv) * r + bph };
                }
            }
        }
        if nan(w) {
            w = if cx.shrink || s.b.display == Display::Table {
                let (a, z) = self.intr(b);
                avail.max(a).min(z)
            } else {
                avail
            };
        }
        self.clamp_w(b, s, w, cx.aw, bph)
    }

    /// Larguras mínima e máxima do conteúdo, border-box, ignorando `width`.
    pub fn intr(&mut self, b: BoxId) -> (f32, f32) {
        if b.p == Part::Main {
            if let Some(i) = self.cache.get(b.n).and_then(|e| e.intr) {
                return i;
            }
        }
        if self.depth > 400 {
            return (0.0, 0.0);
        }
        self.depth += 1;
        let s = self.style(b);
        let (_, bp) = self.edges(&s, 0.0);
        let bph = bp[1] + bp[3];
        let r = if b.p == Part::Main && Self::atomic(self.d, b.n) {
            let (w, _) = self.replaced(b, &s, &Cx::new(f32::INFINITY, f32::NAN), &bp);
            let min = if matches!(&s.b.w, Size::L(l) if l.has_pct()) || matches!(&s.b.max_w, Size::L(l) if l.has_pct()) { bph } else { w };
            (min, w)
        } else {
            let (a, z) = match s.b.display {
                Display::Flex | Display::InlineFlex => self.flex_intr(b, &s),
                Display::Grid | Display::InlineGrid => self.grid_intr(b, &s),
                Display::Table | Display::InlineTable => self.table_intr(b, &s),
                _ => {
                    let ks = self.kids(b);
                    self.flow_intr(ks, &s)
                }
            };
            (a + bph, z + bph)
        };
        self.depth -= 1;
        if b.p == Part::Main {
            self.cache.slot(b.n).intr = Some(r);
        }
        r
    }
    fn flow_intr(&mut self, ks: Vec<K>, s: &Rc<Style>) -> (f32, f32) {
        let (mut a, mut z) = (0.0f32, 0.0f32);
        let mut fl = 0.0; // floats lado a lado
        for g in self.groups(ks) {
            match g {
                Group::Inline(v) => {
                    let (x, y) = self.inline_intr(v, s);
                    a = a.max(x);
                    z = z.max(y + fl);
                }
                Group::Table(v) => {
                    let (x, y) = self.anon_table_intr(v, s);
                    a = a.max(x);
                    z = z.max(y);
                }
                Group::Block(k) => {
                    let ks = self.style(k);
                    if ks.out_of_flow() {
                        continue;
                    }
                    let (x, y) = self.contrib(k);
                    a = a.max(x);
                    if ks.b.float != Float::None {
                        fl += y;
                        z = z.max(fl);
                    } else {
                        if ks.b.clear != Clear::None {
                            fl = 0.0;
                        }
                        z = z.max(y + if self.is_bfc(&ks) { fl } else { 0.0 });
                    }
                }
            }
        }
        if s.b.cols > 1 {
            let g = s.b.col_gap.as_ref().map_or(s.i.size, |g| g.resolve(0.0));
            let n = s.b.cols as f32;
            return (a * n + g * (n - 1.0), z * n + g * (n - 1.0));
        }
        (a, z)
    }
    /// Contribuição externa (com margens) para o tamanho do pai.
    fn contrib(&mut self, b: BoxId) -> (f32, f32) {
        let s = self.style(b);
        let (m, bp) = self.edges(&s, 0.0);
        let bph = bp[1] + bp[3];
        let mg = or(m[1], 0.0) + or(m[3], 0.0);
        let (mut a, mut z) = match &s.b.w {
            Size::L(l) if !l.has_pct() => {
                let w = Self::bb(&s, l.resolve(0.0), bph);
                (w, w)
            }
            Size::MinContent => {
                let i = self.intr(b);
                (i.0, i.0)
            }
            Size::MaxContent => {
                let i = self.intr(b);
                (i.1, i.1)
            }
            _ => self.intr(b),
        };
        if let Size::L(l) = &s.b.max_w {
            if !l.has_pct() {
                let v = Self::bb(&s, l.resolve(0.0), bph);
                a = a.min(v);
                z = z.min(v);
            }
        }
        match &s.b.min_w {
            Size::L(l) if !l.has_pct() => {
                let v = Self::bb(&s, l.resolve(0.0), bph);
                a = a.max(v);
                z = z.max(v);
            }
            Size::MaxContent => {
                let i = self.intr(b);
                a = a.max(i.1);
                z = z.max(i.1);
            }
            _ => {}
        }
        ((a + mg).max(0.0), (z + mg).max(0.0))
    }

    /// Tamanho border-box de elementos substituídos e controles.
    fn replaced(&mut self, b: BoxId, s: &Rc<Style>, cx: &Cx, bp: &[f32; 4]) -> (f32, f32) {
        let (bph, bpv) = (bp[1] + bp[3], bp[0] + bp[2]);
        let n = b.n;
        let d = self.d;
        let name = d.n(n).name;
        let mut nat: (f32, f32) = (f32::NAN, f32::NAN);
        let mut ratio = f32::NAN;
        if d.n(n).ns == Ns::Svg {
            let vb: Vec<f32> = d
                .attr(n, atom::VIEWBOX)
                .map(|v| v.split([' ', ',']).filter_map(|x| x.trim().parse().ok()).collect())
                .unwrap_or_default();
            if vb.len() == 4 && vb[2] > 0.0 && vb[3] > 0.0 {
                ratio = vb[2] / vb[3];
            }
            nat = if nan(ratio) { (300.0, 150.0) } else { (f32::NAN, f32::NAN) };
        } else {
            match name {
                atom::IMG | atom::EMBED | atom::VIDEO => {
                    let aw = d.attr(n, atom::WIDTH).and_then(|v| v.trim().trim_end_matches("px").parse::<f32>().ok());
                    let ah = d.attr(n, atom::HEIGHT).and_then(|v| v.trim().trim_end_matches("px").parse::<f32>().ok());
                    match self.nat.get(&n) {
                        Some(&(w, h)) => {
                            nat = (w, h);
                            if h > 0.0 {
                                ratio = w / h;
                            }
                        }
                        None => {
                            // Ainda sem dados: reserva pelo atributo.
                            if let (Some(w), Some(h)) = (aw, ah) {
                                if h > 0.0 {
                                    ratio = w / h;
                                }
                            }
                            nat = if name == atom::VIDEO { (300.0, 150.0) } else { (0.0, 0.0) };
                        }
                    }
                }
                atom::CANVAS => {
                    let g = |a: Atom, v: f32| d.attr(n, a).and_then(|x| x.parse::<f32>().ok()).unwrap_or(v);
                    nat = (g(atom::WIDTH, 300.0), g(atom::HEIGHT, 150.0));
                    ratio = nat.0 / nat.1.max(1.0);
                }
                atom::INPUT | atom::TEXTAREA | atom::SELECT => nat = self.control(n, s),
                atom::IFRAME => nat = (300.0, 150.0),
                atom::PROGRESS | atom::METER => nat = (s.i.size * 10.0, s.i.size),
                atom::AUDIO => nat = (300.0, 54.0),
                _ => nat = (0.0, 0.0),
            }
        }
        if let Some(r) = s.b.ratio {
            if nan(ratio) || s.b.fit != Fit::Fill || true {
                ratio = r;
            }
        }
        let lim = |me: &mut Self, w: f32| me.clamp_w(b, s, w, cx.aw, bph);
        let mut w = if !nan(cx.fw) { cx.fw } else { self.size_w(b, s, &s.b.w, cx.aw, cx.aw, bph) };
        let mut h = if !nan(cx.fh) { cx.fh } else { self.def_h(s, &s.b.h, cx.ah, bpv) };
        if matches!(s.b.w, Size::MinContent | Size::MaxContent | Size::Fit) && nan(cx.fw) {
            w = f32::NAN;
        }
        let known_w = !nan(w);
        let known_h = !nan(h);
        if known_w && nan(cx.fw) {
            w = lim(self, w);
        }
        if known_h && nan(cx.fh) {
            h = self.clamp_h(s, h, cx.ah, bpv);
        }
        match (known_w, known_h) {
            (true, true) => {}
            (true, false) => {
                h = if !nan(ratio) { (w - bph).max(0.0) / ratio } else { or(nat.1, 150.0) } + bpv;
                h = self.clamp_h(s, h, cx.ah, bpv);
            }
            (false, true) => {
                w = if !nan(ratio) { (h - bpv).max(0.0) * ratio } else { or(nat.0, 300.0) } + bph;
                w = lim(self, w);
            }
            (false, false) => {
                let mut iw = nat.0;
                let mut ih = nat.1;
                if nan(iw) {
                    // SVG só com viewBox: ocupa a largura disponível.
                    iw = if cx.aw.is_finite() && !cx.shrink { (cx.aw - bph).max(0.0) } else { 300.0 };
                    ih = if nan(ratio) { 150.0 } else { iw / ratio };
                }
                let w0 = iw + bph;
                w = lim(self, w0);
                let h0 = if !nan(ratio) && w != w0 { (w - bph).max(0.0) / ratio } else { ih } + bpv;
                h = self.clamp_h(s, h0, cx.ah, bpv);
                if h != h0 && !nan(ratio) && s.b.fit == Fit::Fill {
                    w = lim(self, (h - bpv).max(0.0) * ratio + bph);
                }
            }
        }
        (w, h)
    }
    /// Tamanho natural do conteúdo de um controle de formulário.
    fn control(&mut self, n: NodeId, s: &Rc<Style>) -> (f32, f32) {
        let k = self.f.of(s);
        let (a, d, _) = self.f.metrics(k);
        let lh = match s.i.lh {
            LineHeight::Normal => a + d,
            _ => s.line_height(),
        };
        let ch = self.f.shape(k, "0").w;
        match self.d.n(n).name {
            atom::TEXTAREA => {
                let g = |x: Atom, v: f32| self.d.attr(n, x).and_then(|x| x.parse::<f32>().ok()).filter(|v| *v > 0.0).unwrap_or(v);
                (g(atom::COLS, 20.0) * ch, g(atom::ROWS, 2.0) * lh)
            }
            atom::SELECT => {
                let mut w: f32 = 0.0;
                for o in self.d.options(n) {
                    let t = self.d.attr(o, atom::LABEL).map(|x| x.to_string()).unwrap_or_else(|| self.d.text_content(o));
                    let t = t.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
                    w = w.max(self.f.shape(k, &t).w);
                }
                let rows = self.d.attr(n, atom::SIZE).and_then(|x| x.parse::<f32>().ok()).filter(|x| *x > 1.0);
                let rows = rows.or(self.d.has_attr(n, atom::MULTIPLE).then_some(4.0));
                (w, lh * rows.unwrap_or(1.0))
            }
            _ => match self.d.input_type(n).to_ascii_lowercase().as_str() {
                "checkbox" | "radio" => (13.0, 13.0),
                "range" => (129.0, 16.0),
                "color" => (44.0, 23.0),
                "file" => (240.0, lh + 6.0),
                "image" => self.nat.get(&n).copied().unwrap_or((0.0, 0.0)),
                _ => {
                    let sz = self.d.attr(n, atom::SIZE).and_then(|x| x.parse::<f32>().ok()).filter(|v| *v > 0.0).unwrap_or(20.0);
                    (sz * ch.max(s.i.size * 0.5), lh)
                }
            },
        }
    }

    // ---- blocos ----

    fn is_bfc(&self, s: &Style) -> bool {
        use Display::*;
        !matches!(s.b.display, Block | ListItem)
            || s.b.float != Float::None
            || s.out_of_flow()
            || s.clips() && s.b.ox != Overflow::Clip
            || s.b.contain
            || s.b.cols > 1
            || s.b.col_w.is_some()
            || s.b.ctype != CType::Normal
    }
    /// Margem superior já colapsada com os primeiros filhos.
    fn top_strut(&mut self, b: BoxId, w: f32) -> Strut {
        if b.p == Part::Main {
            if let Some((cw, s)) = self.cache.get(b.n).and_then(|e| e.mt) {
                if cw == w {
                    return s;
                }
            }
        }
        let s = self.style(b);
        let (m, bp) = self.edges(&s, w);
        let mut o = Strut::default();
        o.add(or(m[0], 0.0));
        if bp[0] == 0.0 && !self.is_bfc(&s) && !(b.p == Part::Main && Self::atomic(self.d, b.n)) && self.depth < 300 {
            self.depth += 1;
            let ks = self.kids(b);
            for g in self.groups(ks) {
                match g {
                    Group::Inline(v) => {
                        // Só floats/absolutos não abrem linha.
                        if v.iter().all(|k| self.blank(k) || matches!(k, K::Box(b) if { let s = self.style(*b); s.out_of_flow() || s.b.float != Float::None })) {
                            continue;
                        }
                        break;
                    }
                    Group::Table(_) => break,
                    Group::Block(k) => {
                        let ks = self.style(k);
                        if ks.out_of_flow() || ks.b.float != Float::None {
                            continue;
                        }
                        if ks.b.clear != Clear::None {
                            break;
                        }
                        let t = self.top_strut(k, w);
                        o = o.join(t);
                        let (m, bp) = self.edges(&ks, w);
                        let hollow = bp[0] + bp[2] == 0.0
                            && !self.is_bfc(&ks)
                            && matches!(&ks.b.h, Size::Auto)
                            && matches!(&ks.b.min_h, Size::Auto)
                            && !(k.p == Part::Main && Self::atomic(self.d, k.n))
                            && {
                                let kk = self.kids(k);
                                kk.iter().all(|x| self.blank(x))
                            };
                        if hollow {
                            o.add(or(m[2], 0.0));
                            continue;
                        }
                        break;
                    }
                }
            }
            self.depth -= 1;
        }
        if b.p == Part::Main {
            self.cache.slot(b.n).mt = Some((w, o));
        }
        o
    }

    /// Layout de uma caixa. `fl` traz o contexto de floats do BFC externo
    /// quando a caixa participa dele: (floats, x, y da caixa no BFC).
    pub fn block(&mut self, b: BoxId, cx: &Cx, fl: Option<(&mut Floats, f32, f32)>) -> Rc<Frag> {
        let intr = fl.as_ref().is_some_and(|(f, _, y)| f.l.iter().any(|x| x.y + x.h > *y));
        if b.p == Part::Main && !intr {
            if let Some(f) = self.cache.get(b.n).and_then(|e| e.frags.iter().find(|x| x.0.same(cx)).map(|x| x.1.clone())) {
                self.cache.hits += 1;
                if let Some((o, x, y)) = fl {
                    o.l.extend(f.floats.iter().map(|g| Flt { x: g.x + x, y: g.y + y, ..*g }));
                }
                return f;
            }
        }
        self.cache.misses += 1;
        self.depth += 1;
        let f = Rc::new(if self.depth > 400 { Self::blank_frag(b) } else { self.block_uncached(b, cx, fl) });
        self.depth -= 1;
        if b.p == Part::Main && !intr {
            let e = self.cache.slot(b.n);
            if e.frags.len() >= 3 {
                e.frags.remove(0);
            }
            e.frags.push((*cx, f.clone()));
        }
        f
    }
    pub(crate) fn blank_frag(b: BoxId) -> Frag {
        Frag {
            id: b,
            kind: FKind::Box,
            w: 0.0,
            h: 0.0,
            kids: vec![],
            bp: [0.0; 4],
            base: f32::NAN,
            last: f32::NAN,
            ov: [0.0; 4],
            cap: (0.0, 0.0),
            loose: false,
            oof: vec![],
            floats: vec![],
            mb: Strut::default(),
            empty: false,
        }
    }
    fn block_uncached(&mut self, b: BoxId, cx: &Cx, fl: Option<(&mut Floats, f32, f32)>) -> Frag {
        let s = self.style(b);
        let (m, bp) = self.edges(&s, cx.aw);
        let bpv = bp[0] + bp[2];
        if b.p == Part::Main && Self::atomic(self.d, b.n) {
            let (w, h) = self.replaced(b, &s, cx, &bp);
            let mut f = Self::blank_frag(b);
            f.kind = FKind::Replaced;
            f.w = w;
            f.h = h;
            f.bp = bp;
            if self.d.n(b.n).ns == Ns::Html && matches!(self.d.n(b.n).name, atom::INPUT | atom::SELECT | atom::TEXTAREA) {
                let k = self.f.of(&s);
                let (a, d, _) = self.f.metrics(k);
                let ty = self.d.input_type(b.n).to_ascii_lowercase();
                f.base = if self.d.is(b.n, atom::TEXTAREA) || matches!(ty.as_str(), "checkbox" | "radio" | "range" | "image" | "color") {
                    f32::NAN
                } else {
                    bp[0] + (h - bpv - a - d) / 2.0 + a
                };
                f.last = f.base;
            }
            f.mb.add(or(m[2], 0.0));
            f.ov = [0.0, 0.0, w, h];
            return f;
        }
        let mut w = self.width(b, &s, cx, &m, &bp);
        let cw = (w - bp[1] - bp[3]).max(0.0);
        let mut hd = if !nan(cx.fh) { cx.fh } else { self.def_h(&s, &s.b.h, cx.ah, bpv) };
        if nan(cx.fh) && !nan(hd) {
            hd = self.clamp_h(&s, hd, cx.ah, bpv);
        }
        let mut ratio_h = f32::NAN;
        if let (Some(r), true) = (s.b.ratio, nan(hd)) {
            ratio_h = if s.b.border_box { w / r } else { cw / r + bpv };
            ratio_h = self.clamp_h(&s, ratio_h, cx.ah, bpv);
        }
        let ch = if !nan(hd) { (hd - bpv).max(0.0) } else if !nan(ratio_h) { (ratio_h - bpv).max(0.0) } else { f32::NAN };
        let mnh = or(self.def_h(&s, &s.b.min_h, cx.ah, bpv) - bpv, 0.0).max(0.0);
        let mxh = or(self.def_h(&s, &s.b.max_h, cx.ah, bpv) - bpv, f32::INFINITY).max(0.0);
        let bfc = self.is_bfc(&s) || fl.is_none();
        let mut inn = match s.b.display {
            Display::Flex | Display::InlineFlex => self.flex(b, &s, cw, ch, mnh, mxh),
            Display::Grid | Display::InlineGrid => self.grid(b, &s, cw, ch, mnh),
            Display::Table | Display::InlineTable => {
                let ks = self.kids(b);
                self.table(b, ks, &s, cw, ch)
            }
            _ => {
                let ks = self.kids(b);
                let top_open = !bfc && bp[0] == 0.0;
                let bot_open = !bfc && bp[2] == 0.0 && nan(ch) && mnh == 0.0;
                if s.b.cols > 1 || s.b.col_w.is_some() {
                    self.columns(ks, &s, cw, ch)
                } else if bfc {
                    let mut own = Floats::default();
                    let mut i = self.flow(b, ks, &s, cw, ch, &mut own, 0.0, 0.0, false, false);
                    i.h = i.h.max(own.bottom());
                    i.floats.clear();
                    i
                } else {
                    let (o, x, y) = fl.unwrap();
                    let n0 = o.l.len();
                    let mut i = self.flow(b, ks, &s, cw, ch, o, x + bp[3], y + bp[0], top_open, bot_open);
                    // Floats que saem desta caixa, relativos a ela.
                    i.floats = o.l[n0..].iter().map(|g| Flt { x: g.x - x, y: g.y - y, ..*g }).collect();
                    i
                }
            }
        };
        if !nan(inn.w) {
            w = inn.w + bp[1] + bp[3];
        }
        let auto = inn.h + bpv;
        let mut h = if !nan(hd) {
            if matches!(s.b.display, Display::Table | Display::InlineTable | Display::TableCell) && nan(cx.fh) { hd.max(auto) } else { hd }
        } else if !nan(ratio_h) {
            if s.clips() || matches!(s.b.min_h, Size::L(_)) { ratio_h } else { ratio_h.max(auto) }
        } else {
            self.clamp_h(&s, auto, cx.ah, bpv)
        };
        if s.b.ctype == CType::Size && nan(hd) {
            h = self.clamp_h(&s, bpv, cx.ah, bpv);
        }
        // Botões centralizam o conteúdo na vertical.
        let button = b.p == Part::Main && (self.d.is(b.n, atom::BUTTON) || self.d.is(b.n, atom::INPUT));
        if button && h > auto && !matches!(s.b.display, Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid) {
            let dy = ((h - auto) / 2.0).floor();
            for k in &mut inn.kids {
                k.y += dy;
            }
            inn.base += dy;
            inn.last += dy;
        }
        let mut kids = inn.kids;
        for k in &mut kids {
            k.x += bp[3];
            k.y += bp[0];
        }
        let mut oof = inn.oof;
        for o in &mut oof {
            o.x += bp[3];
            o.y += bp[0];
        }
        let base = inn.base + bp[0];
        if b.p == Part::Main && s.b.display == Display::ListItem && !s.i.list_inside {
            self.marker(b.n, &s, or(base, f32::NAN), bp, &mut kids);
        }
        let empty = !bfc && inn.empty && h == 0.0 && bpv == 0.0;
        let mut mb = Strut::default();
        mb.add(or(m[2], 0.0));
        mb = mb.join(inn.mb);
        if empty {
            mb.add(or(m[0], 0.0));
        }
        let cb_all = s.b.transformed || s.b.contain;
        if s.positioned() || cb_all {
            let bw = s.border();
            oof = self.place_oof(&mut kids, oof, bw[3], bw[0], w - bw[1] - bw[3], h - bw[0] - bw[2], cb_all, false);
        }
        let mut f = Frag {
            id: b,
            kind: FKind::Box,
            w,
            h,
            kids,
            bp,
            base,
            last: inn.last + bp[0],
            ov: [0.0; 4],
            cap: inn.cap,
            loose: false,
            oof,
            floats: inn.floats,
            mb,
            empty,
        };
        f.loose = s.b.transformed || s.b.position == Position::Sticky || f.kids.iter().any(|k| k.f.loose);
        f.ov = Self::overflow(&f, s.clips());
        f
    }
    /// Extensão rolável do conteúdo a partir da borda interna.
    pub fn scroll_extent(f: &Frag) -> (f32, f32) {
        let (mut r, mut b) = (0.0f32, 0.0f32);
        for k in &f.kids {
            if !k.fixed {
                r = r.max(k.x + k.f.ov[2]);
                b = b.max(k.y + k.f.ov[3]);
            }
        }
        (r + f.bp[1], b + f.bp[2])
    }
    fn overflow(f: &Frag, clip: bool) -> [f32; 4] {
        let mut o = [0.0, 0.0, f.w, f.h];
        if !clip {
            for k in &f.kids {
                if k.fixed {
                    continue;
                }
                o[0] = o[0].min(k.x + k.f.ov[0]);
                o[1] = o[1].min(k.y + k.f.ov[1]);
                o[2] = o[2].max(k.x + k.f.ov[2]);
                o[3] = o[3].max(k.y + k.f.ov[3]);
            }
        }
        o
    }
    /// Recolhe os absolutos pendentes de um fragmento filho.
    fn lift(&self, f: &Rc<Frag>, x: f32, y: f32, o: &mut Vec<Oof>) {
        o.extend(f.oof.iter().map(|q| Oof { b: q.b, x: q.x + x, y: q.y + y, fixed: q.fixed }));
    }

    #[allow(clippy::too_many_arguments)]
    fn flow(&mut self, b: BoxId, ks: Vec<K>, s: &Rc<Style>, cw: f32, ch: f32, fl: &mut Floats, ox: f32, oy: f32, top_open: bool, bot_open: bool) -> In {
        let mut r = In::default();
        let mut y = 0.0f32;
        let mut st = Strut::default();
        let mut first = true;
        let gs = self.groups(ks);
        for g in gs {
            match g {
                Group::Inline(v) => {
                    let y0 = y + if first && top_open { 0.0 } else { st.sum() };
                    let l = self.inline(b, v, s, cw, ch, fl, ox, oy + y0);
                    for mut k in l.kids {
                        k.y += y0;
                        r.kids.push(k);
                    }
                    r.oof.extend(l.oof.into_iter().map(|o| Oof { y: o.y + y0, ..o }));
                    if l.empty {
                        continue;
                    }
                    if nan(r.base) {
                        r.base = l.base + y0;
                    }
                    r.last = l.last + y0;
                    y = y0 + l.h;
                    st = Strut::default();
                    first = false;
                }
                Group::Table(v) => {
                    let y0 = y + if first && top_open { 0.0 } else { st.sum() };
                    let a = anon_style(s);
                    let (_, mx) = self.anon_table_intr(v.clone(), s);
                    let (mn, _) = self.anon_table_intr(v.clone(), s);
                    let t = self.table(BoxId { n: b.n, p: Part::Anon }, v, &a, cw.min(mx).max(mn), f32::NAN);
                    if nan(r.base) {
                        r.base = t.base + y0;
                    }
                    for mut k in t.kids {
                        k.y += y0;
                        r.kids.push(k);
                    }
                    r.oof.extend(t.oof.into_iter().map(|o| Oof { y: o.y + y0, ..o }));
                    y = y0 + t.h;
                    st = Strut::default();
                    first = false;
                }
                Group::Block(k) => {
                    let c = self.style(k);
                    if c.out_of_flow() {
                        let inl = !is_block(c.b.orig_display) && c.b.orig_display != Display::Contents;
                        let _ = inl;
                        r.oof.push(Oof { b: k, x: 0.0, y: y + st.sum(), fixed: c.b.position == Position::Fixed });
                        continue;
                    }
                    if c.b.float != Float::None {
                        let y0 = y + if first && top_open { 0.0 } else { st.sum() };
                        self.float(k, &c, cw, ch, fl, ox, oy, y0, &mut r.kids, &mut r.oof);
                        continue;
                    }
                    let (m, _) = self.edges(&c, cw);
                    let mt = self.top_strut(k, cw);
                    let mut y0 = if first && top_open { y } else { y + st.join(mt).sum() };
                    if c.b.clear != Clear::None {
                        let cy = fl.clear(c.b.clear) - oy;
                        if cy > y0 {
                            y0 = cy;
                        }
                    }
                    let (ml, mr) = (or(m[3], 0.0), or(m[1], 0.0));
                    let mut cx = Cx::new(cw, ch);
                    let (mut x0, mut avail) = (0.0, cw);
                    let f = if self.is_bfc(&c) || Self::atomic(self.d, k.n) && k.p == Part::Main {
                        // Não pode invadir floats: usa a faixa livre.
                        if !fl.l.is_empty() {
                            let auto = matches!(c.b.w, Size::Auto) && c.b.display != Display::Table && !Self::atomic(self.d, k.n);
                            let need = if auto { self.contrib(k).0.min(cw) } else { 0.0 };
                            let mut t;
                            loop {
                                let (a, z) = fl.range(oy + y0, 1.0, ox, ox + cw);
                                let free = z - a;
                                let mut cx2 = cx;
                                if auto && free < cw {
                                    // Margens podem sobrepor o float.
                                    let (l, r_) = ((a - ox).max(ml), (ox + cw - z).max(mr));
                                    cx2.fw = (cw - l - r_).max(0.0);
                                    cx2.fw = self.clamp_w(k, &c, cx2.fw, cw, 0.0);
                                }
                                t = self.block(k, &cx2, None);
                                if (t.w <= free + 0.01 && need <= free + 0.01) || fl.next(oy + y0).is_none() {
                                    if free < cw {
                                        x0 = a - ox;
                                        avail = free;
                                        if auto {
                                            x0 = (a - ox - ml).max(0.0);
                                        }
                                    }
                                    break;
                                }
                                y0 = fl.next(oy + y0).unwrap() - oy;
                            }
                            t
                        } else {
                            self.block(k, &cx, None)
                        }
                    } else {
                        cx.shrink = false;
                        let w = self.width(k, &c, &cx, &m, &self.edges(&c, cw).1);
                        let x = self.hpos(s, &m, w, cw);
                        let mut q = self.block(k, &cx, Some((fl, ox + x, oy + y0)));
                        if q.w != w {
                            q = self.block(k, &cx, Some((fl, ox + x, oy + y0)));
                        }
                        q
                    };
                    let x = x0 + self.hpos(s, &m, f.w, avail);
                    self.lift(&f, x, y0, &mut r.oof);
                    if f.empty {
                        st = st.join(mt).join(f.mb);
                    } else {
                        if nan(r.base) && !nan(f.base) {
                            r.base = y0 + f.base;
                        }
                        if !nan(f.last) {
                            r.last = y0 + f.last;
                        }
                        y = y0 + f.h;
                        st = f.mb;
                        first = false;
                    }
                    let (dx, dy) = self.relative(&c, cw, ch);
                    r.kids.push(Kid { x: x + dx, y: y0 + dy, f, fixed: false });
                }
            }
        }
        if bot_open {
            r.mb = st;
            r.h = y;
        } else {
            r.h = (y + if first && top_open { 0.0 } else { st.sum() }).max(0.0);
        }
        r.empty = first;
        r
    }
    /// Posição horizontal de um bloco em fluxo.
    fn hpos(&self, parent: &Style, m: &[f32; 4], w: f32, cw: f32) -> f32 {
        match (nan(m[3]), nan(m[1])) {
            (true, true) => ((cw - w) / 2.0).max(0.0),
            (true, false) => (cw - w - m[1]).max(0.0),
            (false, true) => m[3],
            _ => match parent.i.align {
                TextAlign::WebkitCenter => m[3] + ((cw - w - m[1] - m[3]) / 2.0).max(0.0),
                TextAlign::WebkitRight => cw - w - m[1],
                _ if parent.i.rtl => cw - w - m[1],
                _ => m[3],
            },
        }
    }
    fn relative(&self, s: &Style, cw: f32, ch: f32) -> (f32, f32) {
        if s.b.position != Position::Relative {
            return (0.0, 0.0);
        }
        let g = |z: &Size, b: f32| match z {
            Size::L(l) if !l.has_pct() || !nan(b) => l.resolve(b),
            _ => f32::NAN,
        };
        let i = &s.b.inset;
        let (t, r, b, l) = (g(&i[0], ch), g(&i[1], cw), g(&i[2], ch), g(&i[3], cw));
        (if !nan(l) { l } else { -or(r, 0.0) }, if !nan(t) { t } else { -or(b, 0.0) })
    }
    #[allow(clippy::too_many_arguments)]
    fn float(&mut self, k: BoxId, c: &Rc<Style>, cw: f32, ch: f32, fl: &mut Floats, ox: f32, oy: f32, y: f32, kids: &mut Vec<Kid>, oof: &mut Vec<Oof>) {
        let (m, _) = self.edges(c, cw);
        let mut cx = Cx::new(cw, ch);
        cx.shrink = true;
        let f = self.block(k, &cx, None);
        let (mt, mr, mb, ml) = (or(m[0], 0.0), or(m[1], 0.0), or(m[2], 0.0), or(m[3], 0.0));
        let mut y = oy + y;
        if c.b.clear != Clear::None {
            y = y.max(fl.clear(c.b.clear));
        }
        let (x, y) = fl.place((f.w + ml + mr).max(0.0), (f.h + mt + mb).max(0.0), c.b.float == Float::Left, y, ox, ox + cw);
        let (dx, dy) = self.relative(c, cw, ch);
        let (x, y) = (x - ox + ml + dx, y - oy + mt + dy);
        self.lift(&f, x, y, oof);
        kids.push(Kid { x, y, f, fixed: false });
    }

    /// Múltiplas colunas: conteúdo em coluna única, fatiado por altura.
    fn columns(&mut self, ks: Vec<K>, s: &Rc<Style>, cw: f32, ch: f32) -> In {
        let gap = s.b.col_gap.as_ref().map_or(s.i.size, |g| g.resolve(cw));
        let n = match (s.b.cols, s.b.col_w) {
            (n, Some(w)) => {
                let k = ((cw + gap) / (w + gap)).floor().max(1.0) as u32;
                if n > 0 { k.min(n) } else { k }
            }
            (n, None) => n.max(1),
        };
        let w = ((cw - gap * (n - 1) as f32) / n as f32).max(1.0);
        let b = BoxId { n: 0, p: Part::Anon };
        let mut fl = Floats::default();
        let i = self.flow(b, ks, s, w, f32::NAN, &mut fl, 0.0, 0.0, false, false);
        if n == 1 {
            return i;
        }
        // Unidades indivisíveis: linhas e blocos folha, achatando blocos simples.
        let mut u: Vec<Kid> = vec![];
        fn flat(k: Kid, u: &mut Vec<Kid>, me: &Lay, dep: u32) {
            let s = me.style(k.f.id);
            let simple = matches!(k.f.kind, FKind::Box)
                && k.f.id.p == Part::Main
                && dep < 6
                && k.f.kids.len() > 1
                && matches!(s.b.display, Display::Block | Display::ListItem)
                && s.p.bg.a == 0
                && s.p.layers.is_empty()
                && s.border() == [0.0; 4]
                && !s.stacking()
                && !s.clips();
            if simple {
                for c in &k.f.kids {
                    flat(Kid { x: k.x + c.x, y: k.y + c.y, f: c.f.clone(), fixed: false }, u, me, dep + 1);
                }
            } else {
                u.push(k)
            }
        }
        for k in i.kids {
            flat(k, &mut u, self, 0);
        }
        let total = i.h;
        let mut h = if nan(ch) { total / n as f32 } else { ch };
        let assign = |h: f32, u: &[Kid]| -> (u32, Vec<(u32, f32)>) {
            let (mut c, mut top) = (0u32, 0.0f32);
            let mut o = vec![];
            let mut started = false;
            for k in u {
                if started && k.y + k.f.h - top > h + 0.5 && k.y > top {
                    c += 1;
                    top = k.y;
                }
                started = true;
                o.push((c, top));
            }
            (c + 1, o)
        };
        let (mut c, mut a) = assign(h, &u);
        let mut guard = 0;
        while nan(ch) && c > n && guard < 200 {
            h += (total / n as f32 * 0.02).max(4.0);
            (c, a) = assign(h, &u);
            guard += 1;
        }
        let mut r = In { base: i.base, last: i.last, oof: i.oof, ..Default::default() };
        let mut mh = 0.0f32;
        for (k, (c, top)) in u.into_iter().zip(a) {
            mh = mh.max(k.y - top + k.f.h);
            r.kids.push(Kid { x: k.x + c as f32 * (w + gap), y: k.y - top, f: k.f, fixed: false });
        }
        r.h = mh;
        r
    }

    // ---- posicionados ----

    /// Posiciona os absolutos cujo bloco de contenção é esta caixa de padding.
    /// Devolve os que ainda procuram um ancestral.
    #[allow(clippy::too_many_arguments)]
    fn place_oof(&mut self, kids: &mut Vec<Kid>, oof: Vec<Oof>, bx: f32, by: f32, w: f32, h: f32, all: bool, root: bool) -> Vec<Oof> {
        let mut rest = vec![];
        let mut q: std::collections::VecDeque<Oof> = oof.into();
        while let Some(o) = q.pop_front() {
            if o.fixed && !all {
                rest.push(o);
                continue;
            }
            let s = self.style(o.b);
            let (m, bp) = self.edges(&s, w);
            let g = |z: &Size, b: f32| match z {
                Size::L(l) => l.resolve(b),
                _ => f32::NAN,
            };
            let i = &s.b.inset;
            let (t, r, b, l) = (g(&i[0], h), g(&i[1], w), g(&i[2], h), g(&i[3], w));
            let (mt, mr, mb, ml) = (or(m[0], 0.0), or(m[1], 0.0), or(m[2], 0.0), or(m[3], 0.0));
            let mut cx = Cx::new(w, h);
            cx.shrink = true;
            let atomic = o.b.p == Part::Main && Self::atomic(self.d, o.b.n);
            let sx = o.x - bx;
            if !nan(l) && !nan(r) {
                if matches!(s.b.w, Size::Auto) && !atomic && s.b.ratio.is_none_or(|_| matches!(s.b.h, Size::Auto)) {
                    let fw = (w - l - r - ml - mr).max(0.0);
                    cx.fw = self.clamp_w(o.b, &s, fw, w, bp[1] + bp[3]);
                } else {
                    cx.shrink = matches!(s.b.w, Size::Auto);
                }
            } else {
                // Encolher para caber no espaço restante.
                let avail = w - or(l, if nan(r) { sx.max(0.0) } else { 0.0 }) - or(r, 0.0);
                if matches!(s.b.w, Size::Auto | Size::Fit) && !atomic {
                    let (a, z) = self.intr(o.b);
                    let fw = (avail - ml - mr).max(a).min(z);
                    if s.b.ratio.is_none() || matches!(s.b.h, Size::Auto) && (nan(t) || nan(b)) {
                        cx.fw = self.clamp_w(o.b, &s, fw, w, bp[1] + bp[3]);
                    }
                }
            }
            if !nan(t) && !nan(b) && matches!(s.b.h, Size::Auto) && !atomic && !(s.b.ratio.is_some() && !(nan(l) || nan(r)) && false) {
                let fh = (h - t - b - mt - mb).max(0.0);
                cx.fh = self.clamp_h(&s, fh, h, bp[0] + bp[2]);
            }
            let f = self.block(o.b, &cx, None);
            let x = if !nan(l) && !nan(r) && nan(m[3]) && nan(m[1]) {
                l + ((w - l - r - f.w) / 2.0).max(0.0)
            } else if !nan(l) && !nan(r) && nan(m[3]) {
                w - r - mr - f.w
            } else if !nan(l) && !(s.i.rtl && !nan(r) && !matches!(s.b.w, Size::Auto)) {
                l + ml
            } else if !nan(r) {
                w - r - mr - f.w
            } else {
                sx + ml
            };
            let y = if !nan(t) && !nan(b) && nan(m[0]) && nan(m[2]) {
                t + ((h - t - b - f.h) / 2.0).max(0.0)
            } else if !nan(t) {
                t + mt
            } else if !nan(b) {
                h - b - mb - f.h
            } else {
                o.y - by + mt
            };
            let (x, y) = (x + bx, y + by);
            for z in &f.oof {
                q.push_back(Oof { b: z.b, x: z.x + x, y: z.y + y, fixed: z.fixed });
            }
            let fixed = root && o.fixed;
            // Fixos dentro de um fixo acompanham o viewport pelo próprio kid.
            kids.push(Kid { x, y, f, fixed });
        }
        rest
    }

    // ---- listas ----

    fn ordinal(&self, n: NodeId) -> i32 {
        let val = |n: NodeId| self.d.attr(n, atom::VALUE).and_then(|v| v.trim().parse::<i32>().ok());
        if let Some(v) = val(n) {
            return v;
        }
        let p = self.d.n(n).parent;
        let rev = self.d.has_attr(p, atom::REVERSED);
        let is_li = |x: NodeId| self.d.style(x).is_some_and(|s| s.b.display == Display::ListItem);
        let mut k = 0;
        let mut x = self.d.prev_el(n);
        while x != 0 {
            if is_li(x) {
                k += 1;
                if let Some(v) = val(x) {
                    return if rev { v - k } else { v + k };
                }
            }
            x = self.d.prev_el(x);
        }
        let start = self.d.attr(p, atom::START).and_then(|v| v.trim().parse::<i32>().ok());
        if rev {
            let total = self.d.children(p).filter(|&c| self.d.is_el(c) && is_li(c)).count() as i32;
            return start.unwrap_or(total) - k;
        }
        start.unwrap_or(1) + k
    }
    fn marker_text(&self, n: NodeId, s: &Style) -> Option<Rc<str>> {
        if let Some(m) = self.d.ext_ref(n).and_then(|x| x.marker.as_ref()) {
            match m.m.content.as_deref() {
                Some([Content::None]) => return None,
                Some(c) => {
                    let mut t = String::new();
                    for x in c {
                        match x {
                            Content::Str(q) => t.push_str(q),
                            Content::Counter(_, st) => t.push_str(&counter_text(self.ordinal(n), st)),
                            _ => {}
                        }
                    }
                    return Some(t.into());
                }
                None => {}
            }
        }
        let t = &*s.i.list_type;
        if t == "none" {
            return None;
        }
        if let Some(q) = t.strip_prefix('"') {
            return Some(q.into());
        }
        Some(match t {
            "disc" => "• ".into(),
            "circle" => "◦ ".into(),
            "square" => "▪ ".into(),
            "disclosure-closed" => "▸ ".into(),
            "disclosure-open" => "▾ ".into(),
            t => format!("{}. ", counter_text(self.ordinal(n), t)).into(),
        })
    }
    fn marker(&mut self, n: NodeId, s: &Rc<Style>, base: f32, bp: [f32; 4], kids: &mut Vec<Kid>) {
        let id = BoxId { n, p: Part::Marker };
        let ms = self.style(id);
        let k = self.f.of(&ms);
        let (a, d, _) = self.f.metrics(k);
        let lh = match s.i.lh {
            LineHeight::Normal => a + d,
            _ => s.line_height(),
        };
        let base = or(base, bp[0] + (lh - a - d) / 2.0 + a);
        if let Some(u) = &s.i.list_image {
            let mut f = Self::blank_frag(id);
            f.kind = FKind::Image(u.clone());
            f.w = s.i.size;
            f.h = s.i.size;
            f.ov = [0.0, 0.0, f.w, f.h];
            kids.push(Kid { x: -f.w - 4.0, y: base - f.h, f: Rc::new(f), fixed: false });
            return;
        }
        let has = self.d.ext_ref(n).and_then(|x| x.marker.as_ref()).is_some_and(|m| m.m.content.is_some());
        let bullet = match &*s.i.list_type {
            _ if has => None,
            "disc" => Some(0),
            "circle" => Some(1),
            "square" => Some(2),
            "disclosure-closed" => Some(3),
            "disclosure-open" => Some(4),
            _ => None,
        };
        if let Some(t) = bullet {
            let mut f = Self::blank_frag(id);
            let z = (s.i.size * 0.36).round().max(3.0);
            f.kind = FKind::Bullet(t);
            f.w = z;
            f.h = z;
            f.ov = [0.0, 0.0, z, z];
            let x = -z - (s.i.size * 0.5).round();
            let x = if s.i.rtl { -x } else { x };
            kids.push(Kid { x, y: (base - self.f.x_height(k) / 2.0 - z / 2.0).round(), f: Rc::new(f), fixed: false });
            return;
        }
        let Some(t) = self.marker_text(n, s) else { return };
        let mut x = 0.0;
        let mut words = vec![];
        for w in t.split_inclusive(' ') {
            let q = self.f.shape(k, w);
            words.push((x, q.clone(), 0));
            x += q.w;
        }
        let mut f = Self::blank_frag(id);
        f.w = x;
        f.h = a + d;
        f.ov = [0.0, 0.0, x, f.h];
        f.kind = FKind::Text(TextRun { node: 0, inst: k, words, asc: a });
        kids.push(Kid { x: -x, y: base - a, f: Rc::new(f), fixed: false });
    }
}

pub fn counter_text(v: i32, style: &str) -> String {
    let alpha = |base: u8, n: u32| {
        let mut v = v;
        let mut s = vec![];
        while v > 0 {
            v -= 1;
            s.push(base + (v as u32 % n) as u8);
            v /= n as i32;
        }
        s.reverse();
        String::from_utf8(s).unwrap()
    };
    match style {
        "none" => String::new(),
        "decimal-leading-zero" => format!("{v:02}"),
        "lower-alpha" | "lower-latin" if v > 0 => alpha(b'a', 26),
        "upper-alpha" | "upper-latin" if v > 0 => alpha(b'A', 26),
        "lower-roman" | "upper-roman" if (1..4000).contains(&v) => {
            const R: [(i32, &str); 13] = [
                (1000, "m"), (900, "cm"), (500, "d"), (400, "cd"), (100, "c"), (90, "xc"), (50, "l"), (40, "xl"), (10, "x"), (9, "ix"),
                (5, "v"), (4, "iv"), (1, "i"),
            ];
            let mut n = v;
            let mut s = String::new();
            for (k, t) in R {
                while n >= k {
                    s.push_str(t);
                    n -= k;
                }
            }
            if style.starts_with('u') {
                s.to_uppercase()
            } else {
                s
            }
        }
        "lower-greek" if (1..=24).contains(&v) => char::from_u32(0x3b0 + v as u32 + (v > 17) as u32).unwrap().to_string(),
        "disc" => "•".into(),
        "circle" => "◦".into(),
        "square" => "▪".into(),
        _ => v.to_string(),
    }
}

/// Calcula os textos de `counter()`/`counters()` em ordem de documento.
pub fn counters(d: &Document) -> FxMap<BoxId, Vec<Rc<str>>> {
    let mut out = FxMap::default();
    let mut st: FxMap<Atom, Vec<(NodeId, i32)>> = FxMap::default();
    fn apply(m: &Misc, own: NodeId, st: &mut FxMap<Atom, Vec<(NodeId, i32)>>, made: &mut Vec<Atom>) {
        for (a, v) in &m.reset {
            st.entry(*a).or_default().push((own, *v));
            made.push(*a);
        }
        for (a, v) in &m.incr {
            let l = st.entry(*a).or_default();
            if l.is_empty() {
                l.push((own, 0));
            }
            l.last_mut().unwrap().1 += v;
        }
        for (a, v) in &m.set {
            let l = st.entry(*a).or_default();
            if l.is_empty() {
                l.push((own, 0));
            }
            l.last_mut().unwrap().1 = *v;
        }
    }
    fn text(s: &Style, id: BoxId, st: &FxMap<Atom, Vec<(NodeId, i32)>>, out: &mut FxMap<BoxId, Vec<Rc<str>>>) {
        let Some(c) = &s.m.content else { return };
        let mut v = vec![];
        for x in c.iter() {
            match x {
                Content::Counter(a, k) => v.push(counter_text(st.get(a).and_then(|l| l.last()).map_or(0, |x| x.1), k).into()),
                Content::Counters(a, sep, k) => v.push(
                    st.get(a).map_or("0".into(), |l| l.iter().map(|x| counter_text(x.1, k)).collect::<Vec<_>>().join(sep)).into(),
                ),
                _ => {}
            }
        }
        if !v.is_empty() {
            out.insert(id, v);
        }
    }
    fn walk(d: &Document, n: NodeId, st: &mut FxMap<Atom, Vec<(NodeId, i32)>>, out: &mut FxMap<BoxId, Vec<Rc<str>>>, up: &mut Vec<Atom>) {
        let Some(e) = d.el(n) else { return };
        let Some(s) = &e.style else { return };
        if s.b.display == Display::None {
            return;
        }
        apply(&s.m, n, st, up);
        let mut made = vec![];
        if let Some(b) = &e.before {
            apply(&b.m, n, st, &mut made);
            text(b, BoxId { n, p: Part::Before }, st, out);
        }
        for c in d.flat_children(n) {
            if d.is_el(c) {
                walk(d, c, st, out, &mut made);
            }
        }
        if let Some(b) = &e.after {
            apply(&b.m, n, st, &mut made);
            text(b, BoxId { n, p: Part::After }, st, out);
        }
        // Contadores criados pelos filhos saem de escopo com o pai.
        for a in made {
            if let Some(l) = st.get_mut(&a) {
                l.pop();
            }
        }
    }
    let r = d.doc_el();
    if r != 0 {
        walk(d, r, &mut st, &mut out, &mut vec![]);
    }
    out
}
pub(crate) fn lp(l: &LenPct, b: f32) -> f32 {
    l.resolve(if b.is_finite() { b } else { 0.0 })
}
