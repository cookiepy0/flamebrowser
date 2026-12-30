//! Pintura: percorre os fragmentos em ordem de empilhamento, gera uma lista
//! de operações só para a região visível e compara o hash de cada tile com o
//! que o apresentador já tem.

pub mod image;
pub mod raster;
mod svg;

use crate::atom::{self, Fx, FxMap};
use crate::css::color::Rgba;
use crate::css::style::*;
use crate::css::value::LenPct;
use crate::dom::{flag, Document, NodeId, Ns};
use crate::font::Fonts;
use crate::layout::{BoxId, FKind, Frag, Kid, Lay, Part};
use image::{Bitmap, Images};
use raster::{Raster, Tgt};
use std::cell::{Cell, OnceCell};
use std::hash::Hasher;
use std::rc::Rc;

pub const TILE: i32 = 64;
type R4 = [f32; 4];
type R8 = [f32; 8];
pub type Mat = [f32; 6];

pub struct TextOp {
    pub f: Rc<Frag>,
    pub x: f32,
    pub y: f32,
    pub color: Rgba,
    pub blur: f32,
}
pub struct ShadowOp {
    r: R4,
    rad: R8,
    sigma: f32,
    color: Rgba,
    inset: bool,
    clip: R4,
    crad: R8,
}
pub struct DashOp {
    r: R4,
    vert: bool,
    dot: bool,
    color: Rgba,
}
pub enum Geo {
    /// t = a·x + b·y + c
    Linear(f32, f32, f32),
    Radial(f32, f32, f32, f32),
    Conic(f32, f32, f32),
}
pub struct GradSh {
    geo: Geo,
    stops: Vec<(f32, Rgba)>,
    repeat: bool,
    lut: OnceCell<Box<[u32; 1024]>>,
}
pub enum Src {
    Bm(Rc<Bitmap>),
    Grad(GradSh),
}
pub struct TexSh {
    src: Src,
    /// dispositivo → espaço do ladrilho
    inv: Mat,
    tile: (f32, f32),
    step: (f32, f32),
    rep: (bool, bool),
}
pub struct TexOp {
    sh: TexSh,
    shape: Option<(R4, R8)>,
}
pub struct Group {
    opacity: f32,
    blend: Blend,
    filter: Vec<FilterOp>,
    spatial: bool,
    dst_in: bool,
    mask: Option<TexSh>,
    end: Cell<u32>,
}
pub enum Kind {
    Rect(Rgba),
    RRect(Box<(R4, R8, Rgba)>),
    Ring(Box<(R4, R8, R4, R8, Rgba)>),
    Dash(Box<DashOp>),
    Shadow(Box<ShadowOp>),
    Text(Box<TextOp>),
    Tex(Box<TexOp>),
    Path(Rc<tiny_skia::Path>, Rgba),
    Push(Box<Group>),
    Pop(u32),
    Hit,
}
pub struct Op {
    pub k: Kind,
    /// Retângulo local (antes da matriz).
    r: R4,
    pub bb: [i32; 4],
    pub clip: u32,
    pub m: u32,
    pub id: BoxId,
    h: u64,
}
enum ClipK {
    None,
    RR(R4, R8),
    Path(tiny_skia::Path),
}
pub struct ClipN {
    parent: u32,
    k: ClipK,
    m: u32,
    pub bb: [i32; 4],
    /// Recorte não retangular mais próximo (inclui este).
    soft: u32,
    h: u64,
    mask: OnceCell<tiny_skia::Mask>,
}
pub struct List {
    pub ops: Vec<Op>,
    pub clips: Vec<ClipN>,
    pub mats: Vec<Mat>,
    pub k: f32,
}
#[derive(Clone)]
struct Deco {
    kind: u8,
    color: Rgba,
    style: u8,
    thick: Option<f32>,
    off: f32,
    up: Option<Rc<Deco>>,
}
#[derive(Clone)]
struct St {
    x: f32,
    y: f32,
    m: u32,
    clip: u32,
    /// Área de rolagem mais próxima, para `sticky`.
    port: R4,
    table: Option<R4>,
    deco: Option<Rc<Deco>>,
}
struct Pos {
    z: i32,
    f: Rc<Frag>,
    st: St,
}
#[derive(Default)]
struct Sc {
    bg: Vec<Op>,
    fl: Vec<Op>,
    fg: Vec<Op>,
    pos: Vec<Pos>,
}
/// Dados da página de que a pintura precisa.
pub struct Scene<'a> {
    pub d: &'a Document,
    pub f: &'a mut Fonts,
    pub im: &'a mut Images,
    pub canvas: &'a FxMap<NodeId, Rc<Bitmap>>,
    /// Trechos selecionados por nó de texto.
    pub sel: &'a FxMap<NodeId, (u32, u32)>,
    pub scroll: (f32, f32),
    pub view: (f32, f32),
    pub scale: f32,
    pub caret: bool,
}
pub struct Builder<'a> {
    s: Scene<'a>,
    l: List,
    /// Região em px de dispositivo.
    region: [i32; 4],
    hits: bool,
    root_bg: NodeId,
}

pub fn mat_mul(a: &Mat, b: &Mat) -> Mat {
    [
        a[0] * b[0] + a[2] * b[1],
        a[1] * b[0] + a[3] * b[1],
        a[0] * b[2] + a[2] * b[3],
        a[1] * b[2] + a[3] * b[3],
        a[0] * b[4] + a[2] * b[5] + a[4],
        a[1] * b[4] + a[3] * b[5] + a[5],
    ]
}
pub fn mat_inv(m: &Mat) -> Option<Mat> {
    let d = m[0] * m[3] - m[1] * m[2];
    if d.abs() < 1e-9 {
        return None;
    }
    let (a, b, c, e) = (m[3] / d, -m[1] / d, -m[2] / d, m[0] / d);
    Some([a, b, c, e, -(a * m[4] + c * m[5]), -(b * m[4] + e * m[5])])
}
pub fn mat_rect(m: &Mat, r: &R4) -> R4 {
    let p = |x: f32, y: f32| (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]);
    let q = [p(r[0], r[1]), p(r[2], r[1]), p(r[2], r[3]), p(r[0], r[3])];
    [
        q.iter().map(|v| v.0).fold(f32::INFINITY, f32::min),
        q.iter().map(|v| v.1).fold(f32::INFINITY, f32::min),
        q.iter().map(|v| v.0).fold(f32::NEG_INFINITY, f32::max),
        q.iter().map(|v| v.1).fold(f32::NEG_INFINITY, f32::max),
    ]
}
/// Matriz de `transform` + `translate/rotate/scale` para a caixa dada, em
/// torno da origem; coordenadas relativas ao canto da caixa.
pub fn tf_matrix(s: &Style, w: f32, h: f32) -> Mat {
    let mut m: Mat = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    let one = |t: &Tf| match t {
        Tf::Translate(x, y) => [1.0, 0.0, 0.0, 1.0, x.resolve(w), y.resolve(h)],
        Tf::Matrix(m) => *m,
    };
    for t in s.p.tf_ind.iter().flatten().chain(&s.p.tf) {
        m = mat_mul(&m, &one(t));
    }
    let (ox, oy) = (s.p.origin.0.resolve(w), s.p.origin.1.resolve(h));
    m = mat_mul(&[1.0, 0.0, 0.0, 1.0, ox, oy], &m);
    mat_mul(&m, &[1.0, 0.0, 0.0, 1.0, -ox, -oy])
}
fn hf(h: &mut Fx, v: &[f32]) {
    for x in v {
        h.write_u32(x.to_bits());
    }
}
fn hc(h: &mut Fx, c: Rgba) {
    h.write_u32(u32::from_le_bytes([c.r, c.g, c.b, c.a]));
}
fn isect(a: [i32; 4], b: [i32; 4]) -> [i32; 4] {
    [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]
}
fn empty(b: &[i32; 4]) -> bool {
    b[2] <= b[0] || b[3] <= b[1]
}
/// Raios usados, reduzidos para caber na caixa.
fn radii(s: &Style, w: f32, h: f32, k: f32) -> R8 {
    let r = &s.p.radius;
    let mut o = [0.0; 8];
    for i in 0..4 {
        o[i * 2] = r[i].0.resolve(w).max(0.0);
        o[i * 2 + 1] = r[i].1.resolve(h).max(0.0);
        if o[i * 2] == 0.0 || o[i * 2 + 1] == 0.0 {
            o[i * 2] = 0.0;
            o[i * 2 + 1] = 0.0;
        }
    }
    let f = |a: f32, b: f32, l: f32| if a + b > l && a + b > 0.0 { l / (a + b) } else { 1.0 };
    let q = f(o[0], o[2], w).min(f(o[4], o[6], w)).min(f(o[1], o[7], h)).min(f(o[3], o[5], h)).max(0.0);
    o.map(|v| v * q * k)
}
fn inset_rad(r: &R8, b: &R4) -> R8 {
    let g = |v: f32, d: f32| (v - d).max(0.0);
    let mut o = [g(r[0], b[3]), g(r[1], b[0]), g(r[2], b[1]), g(r[3], b[0]), g(r[4], b[1]), g(r[5], b[2]), g(r[6], b[3]), g(r[7], b[2])];
    for i in 0..4 {
        if o[i * 2] == 0.0 || o[i * 2 + 1] == 0.0 {
            o[i * 2] = 0.0;
            o[i * 2 + 1] = 0.0;
        }
    }
    o
}
const NORAD: R8 = [0.0; 8];

impl<'a> Builder<'a> {
    pub fn new(s: Scene<'a>, region: [i32; 4], hits: bool) -> Self {
        let l = List {
            ops: vec![],
            clips: vec![ClipN { parent: 0, k: ClipK::None, m: 0, bb: region, soft: 0, h: 0, mask: OnceCell::new() }],
            mats: vec![[1.0, 0.0, 0.0, 1.0, 0.0, 0.0]],
            k: s.scale,
        };
        Builder { s, l, region, hits, root_bg: 0 }
    }
    pub fn build(mut self, root: &Rc<Frag>) -> List {
        let (sx, sy) = self.s.scroll;
        let (vw, vh) = self.s.view;
        let st = St { x: 0.0, y: 0.0, m: 0, clip: 0, port: [sx, sy, sx + vw, sy + vh], table: None, deco: None };
        let mut out = vec![];
        self.canvas(root, &st, &mut out);
        let mut sc = Sc::default();
        for k in &root.kids {
            self.kid(k, root, &st, &mut sc, false);
        }
        self.assemble(sc, &mut out, None);
        // Fecha os índices de grupo.
        let mut open = vec![];
        for (i, o) in out.iter().enumerate() {
            match &o.k {
                Kind::Push(_) => open.push(i),
                Kind::Pop(_) => {
                    if let Some(p) = open.pop() {
                        if let Kind::Push(g) = &out[p].k {
                            g.end.set(i as u32);
                        }
                    }
                }
                _ => {}
            }
        }
        self.l.ops = out;
        self.l
    }
    /// Fundo da página: o do `<html>`, ou o do `<body>` se aquele for vazio.
    fn canvas(&mut self, root: &Rc<Frag>, st: &St, out: &mut Vec<Op>) {
        let d = self.s.d;
        let h = d.doc_el();
        let mut src = 0;
        let mut dark = false;
        for n in [h, d.body()] {
            if n == 0 {
                continue;
            }
            if let Some(s) = d.style(n) {
                dark |= s.i.dark;
                if s.p.bg.a > 0 || s.p.layers.iter().any(|l| l.img != Image::None) {
                    src = n;
                    break;
                }
            }
        }
        let base = if dark { Rgba::rgb(0x121212) } else { Rgba::WHITE };
        let k = self.l.k;
        let r = self.region;
        let full = [r[0] as f32, r[1] as f32, r[2] as f32, r[3] as f32];
        let id = BoxId { n: d.root, p: Part::Main };
        self.emit(out, Kind::Rect(base), full, st, id);
        self.root_bg = src;
        if src != 0 {
            let s = d.style(src).unwrap().clone();
            let id = BoxId { n: src, p: Part::Main };
            if s.p.bg.a > 0 {
                self.emit(out, Kind::Rect(s.p.bg), full, st, id);
            }
            let (w, h) = (root.w.max(root.ov[2]), root.h.max(root.ov[3]));
            for l in s.p.layers.iter().rev() {
                if l.img != Image::None {
                    self.layer(out, l, &s, [0.0, 0.0, w * k, h * k], [0.0, 0.0, w * k, h * k], NORAD, st, id);
                }
            }
        }
    }
    fn assemble(&mut self, mut sc: Sc, out: &mut Vec<Op>, up: Option<&mut Vec<Pos>>) {
        match up {
            Some(p) => {
                out.append(&mut sc.bg);
                out.append(&mut sc.fl);
                out.append(&mut sc.fg);
                p.append(&mut sc.pos);
            }
            None => {
                sc.pos.sort_by_key(|p| p.z);
                let mut pos = std::mem::take(&mut sc.pos).into_iter().peekable();
                while pos.peek().is_some_and(|p| p.z < 0) {
                    let p = pos.next().unwrap();
                    self.context(&p.f, &p.st, out);
                }
                out.append(&mut sc.bg);
                out.append(&mut sc.fl);
                out.append(&mut sc.fg);
                for p in pos {
                    self.context(&p.f, &p.st, out);
                }
            }
        }
    }
    fn style(&self, b: BoxId) -> Rc<Style> {
        let d = self.s.d;
        let e = d.el(b.n);
        match b.p {
            Part::Main => e.and_then(|e| e.style.clone()),
            Part::Before => e.and_then(|e| e.before.clone()),
            Part::After => e.and_then(|e| e.after.clone()),
            Part::Marker => d.ext_ref(b.n).and_then(|x| x.marker.clone()).or_else(|| e.and_then(|e| e.style.clone())),
            Part::Anon => e.and_then(|e| e.style.as_ref().map(|s| crate::layout::anon_style(s))),
        }
        .unwrap_or_else(Style::initial)
    }
    fn dev(&self, m: u32, r: &R4) -> [i32; 4] {
        let r = if m == 0 { *r } else { mat_rect(&self.l.mats[m as usize], r) };
        let c = |v: f32| v.clamp(-1e8, 1e8) as i32;
        [c(r[0].floor()), c(r[1].floor()), c(r[2].ceil()), c(r[3].ceil())]
    }
    fn emit(&mut self, out: &mut Vec<Op>, k: Kind, r: R4, st: &St, id: BoxId) {
        let bb = isect(self.dev(st.m, &r), self.l.clips[st.clip as usize].bb);
        if empty(&bb) {
            return;
        }
        let mut h = Fx::default();
        h.write_u32(id.n);
        hf(&mut h, &r);
        h.write_u64(self.l.clips[st.clip as usize].h);
        if st.m != 0 {
            hf(&mut h, &self.l.mats[st.m as usize]);
        }
        match &k {
            Kind::Rect(c) => hc(&mut h, *c),
            Kind::RRect(q) => {
                h.write_u8(2);
                hf(&mut h, &q.1);
                hc(&mut h, q.2);
            }
            Kind::Ring(q) => {
                h.write_u8(3);
                hf(&mut h, &q.1);
                hf(&mut h, &q.2);
                hc(&mut h, q.4);
            }
            Kind::Dash(q) => {
                h.write_u8(4 + q.dot as u8);
                hc(&mut h, q.color);
            }
            Kind::Shadow(q) => {
                h.write_u8(6);
                hf(&mut h, &q.r);
                hf(&mut h, &q.rad);
                hf(&mut h, &q.clip);
                hf(&mut h, &[q.sigma]);
                hc(&mut h, q.color);
            }
            Kind::Text(q) => {
                h.write_u8(7);
                hc(&mut h, q.color);
                hf(&mut h, &[q.x, q.y, q.blur]);
                if let FKind::Text(t) = &q.f.kind {
                    for (x, w, _) in &t.words {
                        h.write_u64(w.h);
                        h.write_u32(x.to_bits());
                    }
                }
            }
            Kind::Tex(q) => {
                h.write_u8(8);
                hf(&mut h, &q.sh.inv);
                hf(&mut h, &[q.sh.tile.0, q.sh.tile.1, q.sh.step.0, q.sh.step.1]);
                if let Some(s) = &q.shape {
                    hf(&mut h, &s.1);
                }
                hash_src(&mut h, &q.sh.src);
            }
            Kind::Path(p, c) => {
                h.write_u8(9);
                hc(&mut h, *c);
                for q in p.points() {
                    hf(&mut h, &[q.x, q.y]);
                }
            }
            Kind::Push(g) => {
                h.write_u8(10 + g.dst_in as u8);
                hf(&mut h, &[g.opacity]);
                h.write_u8(g.blend as u8);
                for f in &g.filter {
                    match f {
                        FilterOp::Blur(b) => hf(&mut h, &[*b]),
                        FilterOp::Matrix(m) => hf(&mut h, &m[..]),
                        FilterOp::Shadow(s) => {
                            hf(&mut h, &[s.x, s.y, s.blur]);
                            hc(&mut h, s.color)
                        }
                    }
                }
                if let Some(m) = &g.mask {
                    hf(&mut h, &m.inv);
                    hash_src(&mut h, &m.src);
                }
            }
            Kind::Pop(_) => h.write_u8(12),
            Kind::Hit => {}
        }
        out.push(Op { k, r, bb, clip: st.clip, m: st.m, id, h: h.finish() });
    }
    fn clip(&mut self, st: &St, k: ClipK, r: &R4) -> u32 {
        let p = &self.l.clips[st.clip as usize];
        let bb = isect(self.dev(st.m, r), p.bb);
        let hard = matches!(&k, ClipK::RR(_, d) if *d == NORAD) && st.m == 0;
        let mut h = Fx::default();
        h.write_u64(p.h);
        for v in bb {
            h.write_u32(v as u32);
        }
        if let ClipK::RR(r, d) = &k {
            if !hard {
                hf(&mut h, r);
                hf(&mut h, d);
            }
        }
        if let ClipK::Path(p) = &k {
            for q in p.points() {
                hf(&mut h, &[q.x, q.y]);
            }
        }
        let soft = p.soft;
        let i = self.l.clips.len() as u32;
        // Eixos paralelos: o recorte pode mudar só um lado, e o hash por tile
        // continua conservador.
        self.l.clips.push(ClipN { parent: st.clip, k, m: st.m, bb, soft: if hard { soft } else { i }, h: h.finish(), mask: OnceCell::new() });
        i
    }
    /// Caixa em px locais de dispositivo, ajustada à grade.
    fn boxr(&self, f: &Frag, st: &St) -> R4 {
        let k = self.l.k;
        let (t, b) = f.cap;
        let r = [st.x * k, (st.y + t) * k, (st.x + f.w) * k, (st.y + f.h - b) * k];
        r.map(|v| v.round())
    }
    fn visible(&self, f: &Frag, st: &St) -> bool {
        if f.loose {
            return true;
        }
        let k = self.l.k;
        let pad = 48.0;
        let r = [(st.x + f.ov[0] - pad) * k, (st.y + f.ov[1] - pad) * k, (st.x + f.ov[2] + pad) * k, (st.y + f.ov[3] + pad) * k];
        !empty(&isect(self.dev(st.m, &r), self.l.clips[st.clip as usize].bb))
    }
    fn kid(&mut self, k: &Kid, p: &Frag, st: &St, sc: &mut Sc, items: bool) {
        let f = &k.f;
        let mut s2 = st.clone();
        s2.x += k.x;
        s2.y += k.y;
        if k.fixed {
            s2.x += self.s.scroll.0;
            s2.y += self.s.scroll.1;
            s2.clip = 0;
        }
        if !self.visible(f, &s2) {
            return;
        }
        match &f.kind {
            FKind::Text(_) => return self.text(f, &s2, &mut sc.fg),
            FKind::Bullet(t) => return self.bullet(f, *t, &s2, &mut sc.fg),
            FKind::Image(u) => {
                let r = self.boxr(f, &s2);
                return self.image(u, r, r, NORAD, f.id, &s2, &mut sc.fg);
            }
            FKind::Anon => {
                for k in &f.kids {
                    self.kid(k, f, &s2, sc, false);
                }
                return;
            }
            _ => {}
        }
        let s = self.style(f.id);
        if s.b.position == Position::Sticky {
            self.sticky(f, &s, p, st, &mut s2);
        }
        let z = if items { s.b.z } else { None };
        if s.positioned() || s.stacking() || z.is_some() {
            let zi = if s.positioned() || items { s.b.z.unwrap_or(0) } else { 0 };
            sc.pos.push(Pos { z: zi, f: f.clone(), st: s2 });
            return;
        }
        if s.b.float != Float::None {
            s2.deco = None;
            return self.pseudo(f, &s, &s2, &mut sc.fl, &mut sc.pos);
        }
        let atom_ = matches!(
            s.b.display,
            Display::InlineBlock | Display::InlineFlex | Display::InlineGrid | Display::InlineTable | Display::WebkitInlineBox
        );
        if atom_ || items {
            if atom_ {
                s2.deco = None;
            }
            return self.pseudo(f, &s, &s2, &mut sc.fg, &mut sc.pos);
        }
        match &f.kind {
            FKind::Inline(..) => {
                let mut o = std::mem::take(&mut sc.fg);
                self.decor(f, &s, &s2, &mut o);
                sc.fg = o;
                self.kids(f, &s, &s2, sc);
            }
            FKind::Replaced => {
                let inline = s.b.display == Display::Inline;
                let mut o = std::mem::take(if inline { &mut sc.fg } else { &mut sc.bg });
                self.decor(f, &s, &s2, &mut o);
                *(if inline { &mut sc.fg } else { &mut sc.bg }) = o;
                let mut o = std::mem::take(&mut sc.fg);
                self.replaced(f, &s, &s2, &mut o);
                sc.fg = o;
            }
            _ => {
                let mut o = std::mem::take(&mut sc.bg);
                self.decor(f, &s, &s2, &mut o);
                sc.bg = o;
                self.kids(f, &s, &s2, sc);
            }
        }
    }
    fn sticky(&self, f: &Frag, s: &Style, p: &Frag, pst: &St, st: &mut St) {
        // Contido no bloco do pai (ou na tabela, para células).
        let c = match (s.b.display, pst.table) {
            (Display::TableCell | Display::TableRow | Display::TableHeaderGroup | Display::TableRowGroup, Some(t)) => t,
            _ => [pst.x + p.bp[3], pst.y + p.bp[0], pst.x + p.w - p.bp[1], pst.y + p.h - p.bp[2]],
        };
        let v = st.port;
        let g = |z: &Size, b: f32| match z {
            Size::L(l) => Some(l.resolve(b)),
            _ => None,
        };
        let i = &s.b.inset;
        if let Some(b) = g(&i[2], v[3] - v[1]) {
            st.y = st.y.min((v[3] - b - f.h).max(c[1]));
        }
        if let Some(t) = g(&i[0], v[3] - v[1]) {
            st.y = st.y.max((v[1] + t).min(c[3] - f.h));
        }
        if let Some(r) = g(&i[1], v[2] - v[0]) {
            st.x = st.x.min((v[2] - r - f.w).max(c[0]));
        }
        if let Some(l) = g(&i[3], v[2] - v[0]) {
            st.x = st.x.max((v[0] + l).min(c[2] - f.w));
        }
    }
    /// Caixa atômica sem contexto próprio: posicionados sobem ao pai.
    fn pseudo(&mut self, f: &Rc<Frag>, s: &Rc<Style>, st: &St, out: &mut Vec<Op>, pos: &mut Vec<Pos>) {
        self.decor(f, s, st, out);
        if matches!(f.kind, FKind::Replaced) {
            return self.replaced(f, s, st, out);
        }
        let mut sc = Sc::default();
        self.kids(f, s, st, &mut sc);
        self.assemble(sc, out, Some(pos));
        self.scrollbars(f, s, st, out);
    }
    /// Contexto de empilhamento (ou posicionado com z-index auto).
    fn context(&mut self, f: &Rc<Frag>, st0: &St, out: &mut Vec<Op>) {
        let s = self.style(f.id);
        let mut st = st0.clone();
        if s.out_of_flow() || s.b.display != Display::Inline {
            st.deco = None;
        }
        if s.has_tf() {
            let m = tf_matrix(&s, f.w, f.h);
            if m[0] == 1.0 && m[1] == 0.0 && m[2] == 0.0 && m[3] == 1.0 {
                st.x += m[4];
                st.y += m[5];
            } else {
                // Matriz em px de dispositivo ao redor do canto da caixa.
                let k = self.l.k;
                let (x, y) = (st.x * k, st.y * k);
                let q = [m[0], m[1], m[2], m[3], m[4] * k, m[5] * k];
                let q = mat_mul(&mat_mul(&[1.0, 0.0, 0.0, 1.0, x, y], &q), &[1.0, 0.0, 0.0, 1.0, -x, -y]);
                let q = mat_mul(&self.l.mats[st.m as usize], &q);
                if (q[0] * q[3] - q[1] * q[2]).abs() < 1e-9 {
                    return;
                }
                self.l.mats.push(q);
                st.m = self.l.mats.len() as u32 - 1;
            }
        }
        if !self.visible(f, &st) {
            return;
        }
        let k = self.l.k;
        if let Some(c) = &s.p.clip {
            self.clip_path(c, f, &mut st);
            if empty(&self.l.clips[st.clip as usize].bb) {
                return;
            }
        }
        let p = &s.p;
        if p.opacity <= 0.0 && !self.hits {
            return;
        }
        let group = p.opacity < 1.0 || !p.filter.is_empty() || p.blend != Blend::Normal || p.mask.is_some();
        let mark = out.len();
        if group && !self.hits {
            let spatial = p.filter.iter().any(|f| !matches!(f, FilterOp::Matrix(_)));
            let mut pad = 0.0f32;
            for q in &p.filter {
                pad += match q {
                    FilterOp::Blur(b) => b * 3.0,
                    FilterOp::Shadow(s) => s.blur * 3.0 + s.x.abs().max(s.y.abs()),
                    _ => 0.0,
                };
            }
            let b = self.boxr(f, &st);
            let mask = p.mask.as_ref().and_then(|l| self.tex(l, &s, b, f, &st));
            let r = if f.loose {
                let g = self.region.map(|v| v as f32);
                // Sem extensão confiável: usa a região inteira.
                if st.m == 0 { g } else { mat_inv(&self.l.mats[st.m as usize]).map_or(g, |i| mat_rect(&i, &g)) }
            } else {
                let e = pad + 2.0 + p.shadow.iter().map(|s| s.blur * 1.5 + s.spread + s.x.abs().max(s.y.abs())).fold(0.0, f32::max);
                [(st.x + f.ov[0] - e) * k, (st.y + f.ov[1] - e) * k, (st.x + f.ov[2] + e) * k, (st.y + f.ov[3] + e) * k]
            };
            let g = Group { opacity: p.opacity, blend: p.blend, filter: p.filter.clone(), spatial, dst_in: false, mask, end: Cell::new(0) };
            self.emit(out, Kind::Push(Box::new(g)), r, &st, f.id);
            if out.len() == mark {
                return;
            }
        }
        let start = out.len();
        self.decor(f, &s, &st, out);
        if matches!(f.kind, FKind::Replaced) {
            self.replaced(f, &s, &st, out);
        } else {
            let mut sc = Sc::default();
            self.kids(f, &s, &st, &mut sc);
            // z-index auto sem contexto: descendentes ainda são ordenados aqui,
            // o que só difere em sobreposições entre subárvores.
            self.assemble(sc, out, None);
            self.scrollbars(f, &s, &st, out);
        }
        if group && !self.hits {
            if out.len() == start {
                out.truncate(mark);
            } else {
                let (r, bb, clip, m) = (out[mark].r, out[mark].bb, out[mark].clip, out[mark].m);
                out.push(Op { k: Kind::Pop(mark as u32), r, bb, clip, m, id: f.id, h: 12 });
            }
        }
    }
    fn clip_path(&mut self, c: &Clip, f: &Frag, st: &mut St) {
        let k = self.l.k;
        let (x, y, w, h) = (st.x, st.y, f.w, f.h);
        let (kind, r) = match c {
            Clip::Inset(i, rad) => {
                let r = [x + i[3].resolve(w), y + i[0].resolve(h), x + w - i[1].resolve(w), y + h - i[2].resolve(h)].map(|v| v * k);
                let q = rad.resolve(w.min(h)).min((r[2] - r[0]).min(r[3] - r[1]) / 2.0 / k).max(0.0) * k;
                (ClipK::RR(r, [q; 8]), r)
            }
            Clip::Circle(q, p) => {
                let (cx, cy) = (p.0.resolve(w), p.1.resolve(h));
                let q = match q {
                    Some(l) => l.resolve((w * w + h * h).sqrt() / std::f32::consts::SQRT_2),
                    None => cx.min(cy).min(w - cx).min(h - cy),
                }
                .max(0.0);
                let r = [x + cx - q, y + cy - q, x + cx + q, y + cy + q].map(|v| v * k);
                (ClipK::RR(r, [q * k; 8]), r)
            }
            Clip::Ellipse(a, b, p) => {
                let (cx, cy, a, b) = (p.0.resolve(w), p.1.resolve(h), a.resolve(w).max(0.0), b.resolve(h).max(0.0));
                let r = [x + cx - a, y + cy - b, x + cx + a, y + cy + b].map(|v| v * k);
                (ClipK::RR(r, [a * k, b * k, a * k, b * k, a * k, b * k, a * k, b * k]), r)
            }
            Clip::Polygon(p) => {
                let mut b = tiny_skia::PathBuilder::new();
                for (i, (px, py)) in p.iter().enumerate() {
                    let (px, py) = ((x + px.resolve(w)) * k, (y + py.resolve(h)) * k);
                    if i == 0 { b.move_to(px, py) } else { b.line_to(px, py) }
                }
                b.close();
                match b.finish() {
                    Some(p) => {
                        let q = p.bounds();
                        let r = [q.left(), q.top(), q.right(), q.bottom()];
                        (ClipK::Path(p), r)
                    }
                    None => (ClipK::RR([0.0; 4], NORAD), [0.0; 4]),
                }
            }
            Clip::Path(_) => return,
            Clip::Rect(q) => {
                let g = |v: f32, d: f32| if v.is_nan() { d } else { v };
                let r = [x + g(q[3], 0.0), y + g(q[0], 0.0), x + g(q[1], w), y + g(q[2], h)].map(|v| (v * k).round());
                (ClipK::RR(r, NORAD), r)
            }
        };
        st.clip = self.clip(st, kind, &r);
    }
    fn kids(&mut self, f: &Rc<Frag>, s: &Rc<Style>, st: &St, sc: &mut Sc) {
        let mut st = st.clone();
        if s.p.deco != 0 {
            st.deco = Some(Rc::new(Deco {
                kind: s.p.deco,
                color: s.p.deco_color.unwrap_or(s.i.fill.unwrap_or(s.i.color)),
                style: s.p.deco_style,
                thick: s.p.deco_thick,
                off: s.p.deco_off,
                up: st.deco.take(),
            }));
        }
        if matches!(s.b.display, Display::Table | Display::InlineTable) {
            st.table = Some([st.x, st.y, st.x + f.w, st.y + f.h]);
        }
        if s.clips() && matches!(f.kind, FKind::Box) && !self.is_viewport(f.id.n) {
            let b = s.border();
            let k = self.l.k;
            let o = self.boxr(f, &st);
            let bk = b.map(|v| (v * k).round());
            let r = [o[0] + bk[3], o[1] + bk[0], o[2] - bk[1], o[3] - bk[2]];
            let mut r = r;
            if s.b.ox == Overflow::Visible {
                (r[0], r[2]) = (-1e7, 1e7);
            }
            if s.b.oy == Overflow::Visible {
                (r[1], r[3]) = (-1e7, 1e7);
            }
            let rad = inset_rad(&radii(s, f.w, f.h, k), &bk);
            st.clip = self.clip(&st, ClipK::RR(r, rad), &r);
            if empty(&self.l.clips[st.clip as usize].bb) {
                return;
            }
            if s.b.ox != Overflow::Clip {
                st.port = [st.x + b[3], st.y + b[0], st.x + f.w - b[1], st.y + f.h - b[2]];
            }
            let (sx, sy) = self.s.d.ext_ref(f.id.n).filter(|_| f.id.p == Part::Main).map_or((0.0, 0.0), |x| x.scroll);
            st.x -= sx;
            st.y -= sy;
        }
        let items = matches!(s.b.display, Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid);
        for k in &f.kids {
            self.kid(k, f, &st, sc, items);
        }
    }
    /// `overflow` do `<html>`/`<body>` vale para o viewport.
    fn is_viewport(&self, n: NodeId) -> bool {
        let d = self.s.d;
        if n == d.doc_el() {
            return true;
        }
        n == d.body() && d.style(d.doc_el()).is_some_and(|s| !s.clips())
    }

    // ---- decoração de caixas ----

    fn decor(&mut self, f: &Rc<Frag>, s: &Rc<Style>, st: &St, out: &mut Vec<Op>) {
        let k = self.l.k;
        if self.hits {
            if !s.i.no_pointer && s.i.vis == Vis::Visible {
                let r = [st.x * k, st.y * k, (st.x + f.w) * k, (st.y + f.h) * k];
                self.emit(out, Kind::Hit, r, st, f.id);
            }
            return;
        }
        if s.i.vis != Vis::Visible {
            return;
        }
        let p = &s.p;
        let r = self.boxr(f, st);
        let mut b = s.border();
        if matches!(
            s.b.display,
            Display::TableRow | Display::TableRowGroup | Display::TableHeaderGroup | Display::TableFooterGroup
        ) && !s.i.collapse_borders {
            b = [0.0; 4];
        }
        let (first, last) = match f.kind {
            FKind::Inline(a, b) => (a, b),
            _ => (true, true),
        };
        let mut bk = b.map(|v| if v > 0.0 { (v * k).floor().max(1.0) } else { 0.0 });
        if !first {
            bk[3] = 0.0;
        }
        if !last {
            bk[1] = 0.0;
        }
        let mut rad = if p.radius.iter().any(|r| !r.0.is_zero() || !r.1.is_zero()) { radii(s, f.w, f.h - f.cap.0 - f.cap.1, k) } else { NORAD };
        if !first {
            (rad[0], rad[1], rad[6], rad[7]) = (0.0, 0.0, 0.0, 0.0);
        }
        if !last {
            (rad[2], rad[3], rad[4], rad[5]) = (0.0, 0.0, 0.0, 0.0);
        }
        let id = f.id;
        for q in p.shadow.iter().rev().filter(|q| !q.inset && q.color.a > 0) {
            self.shadow(q, r, rad, false, st, id, out);
        }
        if self.root_bg != id.n || id.p != Part::Main {
            // Fundo sob borda opaca recua para não vazar na borda arredondada.
            let text_clip = p.layers.iter().any(|l| l.clip == BoxArea::Text);
            if text_clip {
                self.text_fill(f, s, st, r, rad, out);
            } else {
                if p.bg.a > 0 {
                    let area = p.layers.last().map_or(BoxArea::Border, |l| l.clip);
                    let (r, rad) = self.area(area, r, rad, &bk, s, f, k);
                    self.fill(out, r, rad, p.bg, st, id);
                }
                for l in p.layers.iter().rev() {
                    if l.img != Image::None {
                        let o = self.area(l.origin, r, rad, &bk, s, f, k).0;
                        let (c, cr) = self.area(l.clip, r, rad, &bk, s, f, k);
                        self.layer(out, l, s, o, c, cr, st, id);
                    }
                }
            }
        }
        for q in p.shadow.iter().rev().filter(|q| q.inset && q.color.a > 0) {
            let i = [r[0] + bk[3], r[1] + bk[0], r[2] - bk[1], r[3] - bk[2]];
            self.shadow(q, i, inset_rad(&rad, &bk), true, st, id, out);
        }
        if bk != [0.0; 4] {
            self.borders(r, rad, bk, s, st, id, out);
        }
        let (ow, os, oc, oo) = p.outline;
        if ow > 0.0 && !matches!(os, BStyle::None | BStyle::Hidden) && oc.a > 0 {
            let w = (ow * k).round().max(1.0);
            let o = oo * k;
            let i = [r[0] - o, r[1] - o, r[2] + o, r[3] + o];
            let e = [i[0] - w, i[1] - w, i[2] + w, i[3] + w];
            let g = |d: f32| rad.map(|v| if v > 0.0 { (v + d).max(0.0) } else { 0.0 });
            self.emit(out, Kind::Ring(Box::new((e, g(o + w), i, g(o), oc))), e, st, id);
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn area(&self, a: BoxArea, r: R4, rad: R8, bk: &R4, s: &Style, f: &Frag, k: f32) -> (R4, R8) {
        let d = match a {
            BoxArea::Border | BoxArea::Text => return (r, rad),
            BoxArea::Padding => *bk,
            BoxArea::Content => {
                let b = s.border();
                [0, 1, 2, 3].map(|i| (bk[i] + (f.bp[i] - b[i]).max(0.0) * k).round())
            }
        };
        ([r[0] + d[3], r[1] + d[0], r[2] - d[1], r[3] - d[2]], if rad == NORAD { rad } else { inset_rad(&rad, &d) })
    }
    fn fill(&mut self, out: &mut Vec<Op>, r: R4, rad: R8, c: Rgba, st: &St, id: BoxId) {
        if r[2] <= r[0] || r[3] <= r[1] || c.a == 0 {
            return;
        }
        let k = if rad == NORAD { Kind::Rect(c) } else { Kind::RRect(Box::new((r, rad, c))) };
        self.emit(out, k, r, st, id);
    }
    #[allow(clippy::too_many_arguments)]
    fn shadow(&mut self, q: &Shadow, r: R4, rad: R8, inset: bool, st: &St, id: BoxId, out: &mut Vec<Op>) {
        let k = self.l.k;
        let (dx, dy, sp) = (q.x * k, q.y * k, q.spread * k * if inset { -1.0 } else { 1.0 });
        let b = [r[0] + dx - sp, r[1] + dy - sp, r[2] + dx + sp, r[3] + dy + sp];
        if b[2] <= b[0] || b[3] <= b[1] {
            if !inset {
                return;
            }
        }
        let rd = rad.map(|v| if v > 0.0 { (v + sp).max(0.0) } else { 0.0 });
        let sg = q.blur * k / 2.0;
        let e = sg * 3.0 + 1.0;
        let bb = if inset { r } else { [b[0] - e, b[1] - e, b[2] + e, b[3] + e] };
        if !inset && sg == 0.0 && dx == 0.0 && dy == 0.0 {
            // Anel nítido: comum como borda falsa.
            return self.emit(out, Kind::Ring(Box::new((b, rd, r, rad, q.color))), b, st, id);
        }
        let op = ShadowOp { r: b, rad: rd, sigma: sg, color: q.color, inset, clip: r, crad: rad };
        self.emit(out, Kind::Shadow(Box::new(op)), bb, st, id);
    }
    #[allow(clippy::too_many_arguments)]
    fn borders(&mut self, r: R4, rad: R8, b: R4, s: &Style, st: &St, id: BoxId, out: &mut Vec<Op>) {
        let inner = [r[0] + b[3], r[1] + b[0], r[2] - b[1], r[3] - b[2]];
        let shade = |c: Rgba, dark: bool| {
            if dark {
                Rgba { r: (c.r as u32 * 2 / 3) as u8, g: (c.g as u32 * 2 / 3) as u8, b: (c.b as u32 * 2 / 3) as u8, a: c.a }
            } else {
                c
            }
        };
        let mut col = s.p.bcolor;
        for i in 0..4 {
            let tl = i == 0 || i == 3;
            match s.b.bstyle[i] {
                BStyle::Inset | BStyle::Groove => col[i] = shade(col[i], tl),
                BStyle::Outset | BStyle::Ridge => col[i] = shade(col[i], !tl),
                _ => {}
            }
        }
        let live: Vec<usize> = (0..4).filter(|i| b[*i] > 0.0 && col[*i].a > 0).collect();
        if live.is_empty() {
            return;
        }
        let sty = s.b.bstyle[live[0]];
        let all = (0..4).filter(|i| b[*i] > 0.0).all(|i| col[i] == col[live[0]] && s.b.bstyle[i] == sty);
        let side = |i: usize| -> R4 {
            match i {
                0 => [r[0], r[1], r[2], inner[1]],
                1 => [inner[2], r[1], r[2], r[3]],
                2 => [r[0], inner[3], r[2], r[3]],
                _ => [r[0], r[1], inner[0], r[3]],
            }
        };
        let dashed = |i: usize| matches!(s.b.bstyle[i], BStyle::Dashed | BStyle::Dotted);
        if live.iter().any(|i| dashed(*i)) && rad == NORAD {
            for i in live {
                if dashed(i) {
                    let q = side(i);
                    let op = DashOp { r: q, vert: i % 2 == 1, dot: s.b.bstyle[i] == BStyle::Dotted, color: col[i] };
                    self.emit(out, Kind::Dash(Box::new(op)), q, st, id);
                } else {
                    self.fill(out, side(i), NORAD, col[i], st, id);
                }
            }
            return;
        }
        if all && sty == BStyle::Double && b.iter().all(|v| *v >= 3.0 || *v == 0.0) {
            let t = b.map(|v| (v / 3.0).round());
            let i1 = [r[0] + t[3], r[1] + t[0], r[2] - t[1], r[3] - t[2]];
            let o2 = [inner[0] - t[3], inner[1] - t[0], inner[2] + t[1], inner[3] + t[2]];
            let u = [0, 1, 2, 3].map(|k| b[k] - t[k]);
            self.emit(out, Kind::Ring(Box::new((r, rad, i1, inset_rad(&rad, &t), col[live[0]]))), r, st, id);
            self.emit(out, Kind::Ring(Box::new((o2, inset_rad(&rad, &u), inner, inset_rad(&rad, &b), col[live[0]]))), o2, st, id);
            return;
        }
        if rad == NORAD {
            // Lados que se encontram com cores diferentes precisam de esquadria.
            let mitre = (0..4).any(|i| {
                let j = (i + 1) % 4;
                b[i] > 0.0 && b[j] > 0.0 && col[i] != col[j]
            });
            if !mitre {
                let c = col[live[0]];
                if all && live.len() == 4 && b.iter().all(|v| *v > 0.0) && c.a < 255 {
                    return self.emit(out, Kind::Ring(Box::new((r, NORAD, inner, NORAD, c))), r, st, id);
                }
                for i in live {
                    let mut q = side(i);
                    if i % 2 == 1 {
                        q[1] += b[0];
                        q[3] -= b[2];
                    }
                    self.fill(out, q, NORAD, col[i], st, id);
                }
                return;
            }
        }
        let ir = inset_rad(&rad, &b);
        if all && b.iter().all(|v| *v > 0.0) {
            return self.emit(out, Kind::Ring(Box::new((r, rad, inner, ir, col[live[0]]))), r, st, id);
        }
        // Caso geral: anel recortado pelo trapézio de cada lado.
        for i in live {
            let mut p = tiny_skia::PathBuilder::new();
            // Com raio, a esquadria segue até o centro da caixa.
            let (cx, cy) = ((inner[0] + inner[2]) / 2.0, (inner[1] + inner[3]) / 2.0);
            let ext = |ox: f32, oy: f32, ix: f32, iy: f32| -> (f32, f32) {
                if rad == NORAD || (ix == ox && iy == oy) {
                    return (ix, iy);
                }
                let (dx, dy) = (ix - ox, iy - oy);
                let t = (if dx != 0.0 { (cx - ox) / dx } else { f32::MAX }).min(if dy != 0.0 { (cy - oy) / dy } else { f32::MAX }).max(1.0);
                (ox + dx * t, oy + dy * t)
            };
            let tl = (r[0], r[1], ext(r[0], r[1], inner[0], inner[1]));
            let tr = (r[2], r[1], ext(r[2], r[1], inner[2], inner[1]));
            let br = (r[2], r[3], ext(r[2], r[3], inner[2], inner[3]));
            let bl = (r[0], r[3], ext(r[0], r[3], inner[0], inner[3]));
            let (a, z) = [(tl, tr), (tr, br), (br, bl), (bl, tl)][i];
            p.move_to(a.0, a.1);
            p.line_to(z.0, z.1);
            p.line_to(z.2 .0, z.2 .1);
            p.line_to(a.2 .0, a.2 .1);
            p.close();
            let Some(p) = p.finish() else { continue };
            if rad == NORAD {
                self.emit(out, Kind::Path(Rc::new(p), col[i]), side(i), st, id);
            } else {
                let mut s2 = st.clone();
                s2.clip = self.clip(st, ClipK::Path(p), &r);
                self.emit(out, Kind::Ring(Box::new((r, rad, inner, ir, col[i]))), r, &s2, id);
            }
        }
    }
    /// `background-clip: text`: fundo mascarado pelos glifos descendentes.
    fn text_fill(&mut self, f: &Rc<Frag>, s: &Rc<Style>, st: &St, r: R4, rad: R8, out: &mut Vec<Op>) {
        let id = f.id;
        let g = |dst_in| Group { opacity: 1.0, blend: Blend::Normal, filter: vec![], spatial: false, dst_in, mask: None, end: Cell::new(0) };
        let n = out.len();
        self.emit(out, Kind::Push(Box::new(g(false))), r, st, id);
        if out.len() == n {
            return;
        }
        self.fill(out, r, rad, s.p.bg, st, id);
        for l in s.p.layers.iter().rev() {
            if l.img != Image::None {
                self.layer(out, l, s, r, r, rad, st, id);
            }
        }
        self.emit(out, Kind::Push(Box::new(g(true))), r, st, id);
        let mut q = vec![(f.clone(), st.x, st.y)];
        while let Some((f, x, y)) = q.pop() {
            for k in &f.kids {
                let (kx, ky) = (x + k.x, y + k.y);
                if let FKind::Text(t) = &k.f.kind {
                    let e = self.l.k;
                    let op = TextOp { f: k.f.clone(), x: kx * e, y: (ky + t.asc) * e, color: Rgba::BLACK, blur: 0.0 };
                    let r = [kx * e - 4.0, ky * e - 4.0, (kx + k.f.w) * e + 4.0, (ky + k.f.h) * e + 4.0];
                    self.emit(out, Kind::Text(Box::new(op)), r, st, k.f.id);
                } else {
                    q.push((k.f.clone(), kx, ky));
                }
            }
        }
        for _ in 0..2 {
            let (r, bb, clip, m) = (out[n].r, out[n].bb, out[n].clip, out[n].m);
            out.push(Op { k: Kind::Pop(0), r, bb, clip, m, id, h: 12 });
        }
    }
    /// Sombreador de uma camada de fundo/máscara posicionada em `o`.
    fn tex(&mut self, l: &Layer, s: &Style, o: R4, f: &Frag, st: &St) -> Option<TexSh> {
        let _ = f;
        let k = self.l.k;
        let (mut o, mut vis) = (o, false);
        if l.fixed {
            let (sx, sy) = self.s.scroll;
            let (vw, vh) = self.s.view;
            o = [sx * k, sy * k, (sx + vw) * k, (sy + vh) * k];
            vis = true;
        }
        let _ = vis;
        let (aw, ah) = (o[2] - o[0], o[3] - o[1]);
        if aw <= 0.0 || ah <= 0.0 {
            return None;
        }
        let nat = match &l.img {
            Image::Url(u) => {
                self.s.im.want(u);
                let (w, h) = self.s.im.dims(u)?;
                Some((w * k, h * k))
            }
            _ => None,
        };
        let ratio = nat.map(|n| n.0 / n.1.max(0.01));
        let (mut tw, mut th) = match &l.size {
            BgSize::Auto => nat.unwrap_or((aw, ah)),
            BgSize::Cover | BgSize::Contain => match ratio {
                Some(q) => {
                    let wide = aw / ah > q;
                    if wide == (l.size == BgSize::Cover) { (aw, aw / q) } else { (ah * q, ah) }
                }
                None => (aw, ah),
            },
            BgSize::L(w, h) => {
                let w = w.as_ref().map(|v| v.resolve(aw / k) * k);
                let h = h.as_ref().map(|v| v.resolve(ah / k) * k);
                match (w, h, ratio) {
                    (Some(w), Some(h), _) => (w, h),
                    (Some(w), None, Some(q)) => (w, w / q),
                    (None, Some(h), Some(q)) => (h * q, h),
                    (Some(w), None, None) => (w, ah),
                    (None, Some(h), None) => (aw, h),
                    _ => nat.unwrap_or((aw, ah)),
                }
            }
        };
        if tw < 0.1 || th < 0.1 {
            return None;
        }
        let mut step = (tw, th);
        for (r, t, a, sp) in [(l.rep.0, &mut tw, aw, &mut step.0), (l.rep.1, &mut th, ah, &mut step.1)] {
            match r {
                Rep::Round => {
                    *t = a / (a / *t).round().max(1.0);
                    *sp = *t;
                }
                Rep::Space => {
                    let n = (a / *t).floor();
                    *sp = if n > 1.0 { *t + (a - n * *t) / (n - 1.0) } else { a };
                }
                _ => {}
            }
        }
        let pos = |p: &LenPct, a: f32, t: f32, r: Rep| if r == Rep::Space { 0.0 } else { p.resolve((a - t) / k) * k };
        let (px, py) = (o[0] + pos(&l.pos.0, aw, tw, l.rep.0), o[1] + pos(&l.pos.1, ah, th, l.rep.1));
        let src = match &l.img {
            Image::Url(u) => {
                (tw, th) = if nat.is_some() && l.size != BgSize::Auto { (tw.round().max(1.0), th.round().max(1.0)) } else { (tw, th) };
                if l.rep.0 != Rep::Space {
                    step.0 = tw;
                }
                if l.rep.1 != Rep::Space {
                    step.1 = th;
                }
                Src::Bm(self.s.im.bitmap(u, tw, th)?)
            }
            Image::Grad(g) => Src::Grad(self.grad(g, tw, th, s)),
            Image::None => return None,
        };
        let (px, py) = if matches!(src, Src::Bm(_)) { (px.round(), py.round()) } else { (px, py) };
        let base = [1.0, 0.0, 0.0, 1.0, px, py];
        let m = if st.m == 0 { base } else { mat_mul(&self.l.mats[st.m as usize], &base) };
        let once = |r: Rep| r != Rep::No;
        Some(TexSh { src, inv: mat_inv(&m)?, tile: (tw, th), step, rep: (once(l.rep.0), once(l.rep.1)) })
    }
    fn grad(&self, g: &Gradient, w: f32, h: f32, _s: &Style) -> GradSh {
        let k = self.l.k;
        let (geo, len) = match &g.kind {
            GradKind::Linear(_) | GradKind::Corner(..) => {
                let (dx, dy) = match &g.kind {
                    GradKind::Linear(a) => {
                        let r = a.to_radians();
                        (r.sin(), -r.cos())
                    }
                    GradKind::Corner(cx, cy) if *cx != 0.0 && *cy != 0.0 => {
                        // O gradiente a 50% passa pelos outros dois cantos.
                        let (x, y) = (cx * h, cy * w);
                        let n = x.hypot(y).max(0.001);
                        (x / n, y / n)
                    }
                    GradKind::Corner(cx, cy) => (*cx, *cy),
                    _ => unreachable!(),
                };
                let len = ((w * dx).abs() + (h * dy).abs()).max(0.001);
                (Geo::Linear(dx / len, dy / len, 0.5 - (w / 2.0 * dx + h / 2.0 * dy) / len), len)
            }
            GradKind::Radial { circle, size, dims, pos } => {
                let (cx, cy) = (pos.0.resolve(w / k) * k, pos.1.resolve(h / k) * k);
                let (l, r, t, b) = (cx.abs(), (w - cx).abs(), cy.abs(), (h - cy).abs());
                let (mut rx, mut ry) = match size {
                    // 0 farthest-corner, 1 closest-side, 2 farthest-side, 3 closest-corner
                    1 => (l.min(r), t.min(b)),
                    3 => (l.min(r), t.min(b)),
                    _ => (l.max(r), t.max(b)),
                };
                if *circle {
                    let v = match size {
                        1 => rx.min(ry),
                        2 => rx.max(ry),
                        _ => rx.hypot(ry),
                    };
                    (rx, ry) = (v, v);
                } else if matches!(size, 0 | 3) {
                    rx *= std::f32::consts::SQRT_2;
                    ry *= std::f32::consts::SQRT_2;
                }
                if let Some(d) = dims {
                    rx = d.0.resolve(w / k) * k;
                    ry = if *circle { rx } else { d.1.resolve(h / k) * k };
                }
                (Geo::Radial(cx, cy, rx.max(0.01), ry.max(0.01)), rx)
            }
            GradKind::Conic { from, pos } => (Geo::Conic(pos.0.resolve(w / k) * k, pos.1.resolve(h / k) * k, *from), 0.0),
        };
        // Posições: resolve em fração do comprimento e preenche lacunas.
        let mut st: Vec<(f32, Rgba)> = vec![];
        let n = g.stops.len();
        let mut last = f32::NEG_INFINITY;
        for (i, (c, p)) in g.stops.iter().enumerate() {
            let v = match p {
                Some(p) if len > 0.0 => p.resolve(len / k) * k / len,
                Some(p) => p.resolve(360.0) / if p.has_pct() { 360.0 } else { 1.0 },
                None if i == 0 => 0.0,
                None if i + 1 == n => 1.0f32.max(last),
                None => f32::NAN,
            };
            let v = if v.is_nan() { v } else { v.max(last) };
            if !v.is_nan() {
                last = v;
            }
            st.push((v, *c));
        }
        let mut i = 0;
        while i < st.len() {
            if st[i].0.is_nan() {
                let j = (i..st.len()).find(|j| !st[*j].0.is_nan()).unwrap_or(st.len() - 1);
                let (a, b) = (st[i - 1].0, st[j].0);
                for q in i..j {
                    st[q].0 = a + (b - a) * (q - i + 1) as f32 / (j - i + 1) as f32;
                }
                i = j;
            }
            i += 1;
        }
        if st.is_empty() {
            st.push((0.0, Rgba::TRANSPARENT));
        }
        GradSh { geo, stops: st, repeat: g.repeat, lut: OnceCell::new() }
    }
    #[allow(clippy::too_many_arguments)]
    fn layer(&mut self, out: &mut Vec<Op>, l: &Layer, s: &Style, o: R4, clip: R4, rad: R8, st: &St, id: BoxId) {
        if clip[2] <= clip[0] || clip[3] <= clip[1] || empty(&isect(self.dev(st.m, &clip), self.l.clips[st.clip as usize].bb)) {
            return;
        }
        let f = Lay::blank_frag(id);
        let Some(sh) = self.tex(l, s, o, &f, st) else { return };
        let mut r = clip;
        if st.m == 0 {
            // Sem repetição, limita a área ao ladrilho.
            let (x, y) = (-sh.inv[4], -sh.inv[5]);
            if !sh.rep.0 {
                r[0] = r[0].max(x.floor());
                r[2] = r[2].min((x + sh.tile.0).ceil());
            }
            if !sh.rep.1 {
                r[1] = r[1].max(y.floor());
                r[3] = r[3].min((y + sh.tile.1).ceil());
            }
        }
        let shape = (rad != NORAD).then_some((clip, rad));
        self.emit(out, Kind::Tex(Box::new(TexOp { sh, shape })), r, st, id);
    }
    /// Imagem esticada em `r`, recortada por `clip`.
    #[allow(clippy::too_many_arguments)]
    fn image(&mut self, u: &Rc<str>, r: R4, clip: R4, rad: R8, id: BoxId, st: &St, out: &mut Vec<Op>) {
        self.s.im.want(u);
        if r[2] <= r[0] || r[3] <= r[1] || empty(&isect(self.dev(st.m, &r), self.l.clips[st.clip as usize].bb)) {
            return;
        }
        let k = if st.m == 0 { 1.0 } else { let m = &self.l.mats[st.m as usize]; (m[0] * m[3] - m[1] * m[2]).abs().sqrt() };
        if let Some(b) = self.s.im.bitmap(u, (r[2] - r[0]) * k, (r[3] - r[1]) * k) {
            self.bitmap(b, r, clip, rad, id, st, out);
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn bitmap(&mut self, b: Rc<Bitmap>, r: R4, clip: R4, rad: R8, id: BoxId, st: &St, out: &mut Vec<Op>) {
        let t = [1.0, 0.0, 0.0, 1.0, r[0], r[1]];
        let m = if st.m == 0 { t } else { mat_mul(&self.l.mats[st.m as usize], &t) };
        let Some(inv) = mat_inv(&m) else { return };
        let tile = (r[2] - r[0], r[3] - r[1]);
        let sh = TexSh { src: Src::Bm(b), inv, tile, step: tile, rep: (false, false) };
        let q = [r[0].max(clip[0]), r[1].max(clip[1]), r[2].min(clip[2]), r[3].min(clip[3])];
        self.emit(out, Kind::Tex(Box::new(TexOp { sh, shape: (rad != NORAD).then_some((clip, rad)) })), q, st, id);
    }
    fn bullet(&mut self, f: &Rc<Frag>, t: u8, st: &St, out: &mut Vec<Op>) {
        let s = self.style(f.id);
        if s.i.vis != Vis::Visible || self.hits {
            return;
        }
        let r = self.boxr(f, st);
        let c = s.i.color;
        let q = (r[2] - r[0]) / 2.0;
        match t {
            0 => self.fill(out, r, [q; 8], c, st, f.id),
            1 => {
                let i = [r[0] + 1.0, r[1] + 1.0, r[2] - 1.0, r[3] - 1.0];
                self.emit(out, Kind::Ring(Box::new((r, [q; 8], i, [q - 1.0; 8], c))), r, st, f.id)
            }
            2 => self.fill(out, r, NORAD, c, st, f.id),
            _ => self.tri(out, r, if t == 3 { 0 } else { 1 }, c, st, f.id),
        }
    }
    /// Triângulo: 0 para a direita, 1 para baixo.
    fn tri(&mut self, out: &mut Vec<Op>, r: R4, dir: u8, c: Rgba, st: &St, id: BoxId) {
        let mut p = tiny_skia::PathBuilder::new();
        p.move_to(r[0], r[1]);
        if dir == 0 {
            p.line_to(r[2], (r[1] + r[3]) / 2.0);
            p.line_to(r[0], r[3]);
        } else {
            p.line_to(r[2], r[1]);
            p.line_to((r[0] + r[2]) / 2.0, r[3]);
        }
        p.close();
        if let Some(p) = p.finish() {
            self.emit(out, Kind::Path(Rc::new(p), c), r, st, id);
        }
    }

    // ---- texto ----

    fn text(&mut self, f: &Rc<Frag>, st: &St, out: &mut Vec<Op>) {
        let FKind::Text(t) = &f.kind else { return };
        let k = self.l.k;
        let s = self.style(f.id);
        let r = [st.x * k, st.y * k, (st.x + f.w) * k, (st.y + f.h) * k];
        if self.hits {
            if !s.i.no_pointer && s.i.vis == Vis::Visible {
                let op = TextOp { f: f.clone(), x: r[0], y: r[1], color: Rgba::BLACK, blur: 0.0 };
                self.emit(out, Kind::Text(Box::new(op)), r, st, f.id);
            }
            return;
        }
        if s.i.vis != Vis::Visible {
            return;
        }
        let color = s.i.fill.unwrap_or(s.i.color);
        let by = (st.y + t.asc) * k;
        if let Some(&(a, b)) = self.s.sel.get(&t.node).filter(|_| t.node != 0) {
            // Realce da seleção por palavra parcial.
            let (mut x0, mut x1) = (f32::INFINITY, f32::NEG_INFINITY);
            for (x, w, at) in &t.words {
                let e = at + w.text.len() as u32;
                if *at < b && e > a {
                    x0 = x0.min(x + if a > *at { w.x_at((a - at) as usize) } else { 0.0 });
                    x1 = x1.max(x + if b < e { w.x_at((b - at) as usize) } else { w.w });
                }
            }
            if x1 > x0 {
                let q = [(st.x + x0) * k, r[1], (st.x + x1) * k, r[3]].map(|v| v.round());
                self.emit(out, Kind::Rect(Rgba { r: 232, g: 89, b: 12, a: 90 }), q, st, f.id);
            }
        }
        self.lines(f, t.inst, st, by, out, true);
        if color.a > 0 || s.i.shadow.is_some() {
            let pad = f.h * k * 0.4 + 2.0;
            let q = [r[0] - pad, r[1] - pad, r[2] + pad, r[3] + pad];
            if let Some(sh) = &s.i.shadow {
                for h in sh.iter().rev() {
                    let (dx, dy, e) = (h.x * k, h.y * k, h.blur * k * 1.5);
                    let op = TextOp { f: f.clone(), x: r[0] + dx, y: by + dy, color: h.color, blur: h.blur };
                    self.emit(out, Kind::Text(Box::new(op)), [q[0] + dx - e, q[1] + dy - e, q[2] + dx + e, q[3] + dy + e], st, f.id);
                }
            }
            if color.a > 0 {
                let op = TextOp { f: f.clone(), x: r[0], y: by, color, blur: 0.0 };
                self.emit(out, Kind::Text(Box::new(op)), q, st, f.id);
            }
        }
        self.lines(f, t.inst, st, by, out, false);
    }
    /// Sublinhados antes do texto; riscado depois.
    fn lines(&mut self, f: &Rc<Frag>, inst: u32, st: &St, by: f32, out: &mut Vec<Op>, under: bool) {
        let mut d = st.deco.clone();
        let k = self.l.k;
        while let Some(q) = d {
            let size = self.s.f.size(inst) * k;
            let face = self.s.f.primary(inst);
            let (uo, ut) = face.under;
            let so = face.strike.0;
            let asc = face.asc;
            let th = q.thick.map_or(ut * size, |t| t * k).round().max(1.0);
            let (x0, x1) = ((st.x * k).round(), ((st.x + f.w) * k).round());
            let mut one = |me: &mut Self, y: f32| {
                let y = y.round();
                let r = [x0, y, x1, y + th];
                match q.style {
                    1 => {
                        me.fill(out, r, NORAD, q.color, st, f.id);
                        me.fill(out, [x0, y + th * 2.0, x1, y + th * 3.0], NORAD, q.color, st, f.id);
                    }
                    2 | 3 | 4 => {
                        let op = DashOp { r, vert: false, dot: q.style != 3, color: q.color };
                        me.emit(out, Kind::Dash(Box::new(op)), r, st, f.id);
                    }
                    _ => me.fill(out, r, NORAD, q.color, st, f.id),
                }
            };
            if under {
                if q.kind & 1 != 0 {
                    one(self, by + (-uo * size).max(1.0) + q.off * k);
                }
                if q.kind & 2 != 0 {
                    one(self, by - asc * size);
                }
            } else if q.kind & 4 != 0 {
                one(self, by - so * size);
            }
            d = q.up.clone();
        }
    }
    /// Texto avulso (controles): uma linha com recorte externo.
    fn label(&mut self, t: &str, s: &Rc<Style>, x: f32, y: f32, color: Rgba, st: &St, id: BoxId, out: &mut Vec<Op>) -> f32 {
        let i = self.s.f.of(s);
        let (a, d, _) = self.s.f.metrics(i);
        let mut words = vec![];
        let mut w = 0.0;
        for p in t.split_inclusive(' ') {
            let q = self.s.f.shape(i, p);
            words.push((w, q.clone(), 0));
            w += q.w;
        }
        let mut f = Lay::blank_frag(id);
        f.w = w;
        f.h = a + d;
        f.kind = FKind::Text(crate::layout::TextRun { node: 0, inst: i, words, asc: a });
        let k = self.l.k;
        let op = TextOp { f: Rc::new(f), x: x * k, y: (y + a) * k, color, blur: 0.0 };
        let r = [x * k - 4.0, y * k - 4.0, (x + w) * k + 4.0, (y + a + d) * k + 4.0];
        self.emit(out, Kind::Text(Box::new(op)), r, st, id);
        w
    }

    // ---- substituídos ----

    fn replaced(&mut self, f: &Rc<Frag>, s: &Rc<Style>, st: &St, out: &mut Vec<Op>) {
        if self.hits || s.i.vis != Vis::Visible {
            return;
        }
        let d = self.s.d;
        let n = f.id.n;
        let k = self.l.k;
        let b = self.boxr(f, st);
        let e = f.bp.map(|v| (v * k).round());
        let c = [b[0] + e[3], b[1] + e[0], b[2] - e[1], b[3] - e[2]];
        if c[2] <= c[0] || c[3] <= c[1] {
            return;
        }
        let rad = radii(s, f.w, f.h, k);
        let rad = if rad == NORAD { rad } else { inset_rad(&rad, &e) };
        if d.n(n).ns == Ns::Svg {
            let (w, h) = ((c[2] - c[0]) as u32, (c[3] - c[1]) as u32);
            let m = &self.l.mats[st.m as usize];
            let z = if st.m == 0 { 1.0 } else { (m[0] * m[3] - m[1] * m[2]).abs().sqrt().clamp(0.1, 4.0) };
            let t = svg::serialize(d, n, f.w - f.bp[1] - f.bp[3], f.h - f.bp[0] - f.bp[2]);
            let (sw, sh) = (((w as f32 * z).round() as u32).max(1), ((h as f32 * z).round() as u32).max(1));
            if let Some(bm) = self.s.im.inline_svg(&t, sw, sh) {
                self.bitmap(bm, c, c, rad, f.id, st, out);
            }
            return;
        }
        match d.n(n).name {
            atom::IMG | atom::EMBED | atom::VIDEO | atom::CANVAS => {
                let cv = self.s.canvas.get(&n).cloned();
                let url: Option<Rc<str>> = if cv.is_some() { None } else { self.s.im.source(n) };
                let nat = match (&cv, &url) {
                    (Some(b), _) => (b.w as f32, b.h as f32),
                    (None, Some(u)) => match self.s.im.dims(u) {
                        Some(v) => v,
                        None => {
                            self.s.im.want(u);
                            return;
                        }
                    },
                    _ => return,
                };
                let (cw, ch) = (c[2] - c[0], c[3] - c[1]);
                let (nw, nh) = (nat.0 * k, nat.1 * k);
                let q = nw / nh.max(0.01);
                let (w, h) = match s.b.fit {
                    Fit::Fill => (cw, ch),
                    Fit::None => (nw, nh),
                    Fit::Cover => if cw / ch > q { (cw, cw / q) } else { (ch * q, ch) },
                    Fit::Contain => if cw / ch > q { (ch * q, ch) } else { (cw, cw / q) },
                    Fit::ScaleDown => {
                        let (a, z) = if cw / ch > q { (ch * q, ch) } else { (cw, cw / q) };
                        if nw < a { (nw, nh) } else { (a, z) }
                    }
                };
                let p = &s.b.fit_pos;
                let x = c[0] + p.0.resolve((cw - w) / k) * k;
                let y = c[1] + p.1.resolve((ch - h) / k) * k;
                let r = [x.round(), y.round(), (x + w).round(), (y + h).round()];
                match (cv, url) {
                    (Some(b), _) => self.bitmap(b, r, c, rad, f.id, st, out),
                    (_, Some(u)) => {
                        let mut s2 = st.clone();
                        if r[0] < c[0] || r[1] < c[1] || r[2] > c[2] || r[3] > c[3] {
                            s2.clip = self.clip(st, ClipK::RR(c, NORAD), &c);
                        }
                        self.image(&u, r, c, rad, f.id, &s2, out)
                    }
                    _ => {}
                }
            }
            atom::INPUT | atom::TEXTAREA | atom::SELECT => self.control(f, s, st, c, out),
            atom::PROGRESS | atom::METER => {
                let g = |a, v: f32| d.attr(n, a).and_then(|x| x.trim().parse::<f32>().ok()).unwrap_or(v);
                let max = g(atom::MAX, 1.0).max(1e-6);
                let v = (g(atom::VALUE, 0.0) / max).clamp(0.0, 1.0);
                let q = [(c[3] - c[1]) / 2.0; 8];
                self.fill(out, c, q, Rgba::rgb(0xdddddd), st, f.id);
                self.fill(out, [c[0], c[1], c[0] + (c[2] - c[0]) * v, c[3]], q, Rgba::rgb(0xe8590c), st, f.id);
            }
            atom::IFRAME => {
                if s.p.bg.a == 0 {
                    self.fill(out, c, NORAD, Rgba::WHITE, st, f.id);
                }
            }
            atom::AUDIO => {
                self.fill(out, c, [8.0; 8], Rgba::rgb(0xeeeeee), st, f.id);
            }
            _ => {}
        }
    }
    fn control(&mut self, f: &Rc<Frag>, s: &Rc<Style>, st: &St, c: R4, out: &mut Vec<Op>) {
        let d = self.s.d;
        let n = f.id.n;
        let id = f.id;
        let k = self.l.k;
        let ty = d.input_type(n).to_ascii_lowercase();
        let accent = Rgba::rgb(0xe8590c);
        let gray = Rgba::rgb(0x767676);
        let i = self.s.f.of(s);
        let (a, ds, _) = self.s.f.metrics(i);
        let (cx, cy) = (c[0] / k, c[1] / k);
        let (cw, ch) = ((c[2] - c[0]) / k, (c[3] - c[1]) / k);
        if d.is(n, atom::SELECT) {
            if d.has_attr(n, atom::MULTIPLE) {
                return;
            }
            let o = d.selected_option(n);
            let t = if o != 0 { d.attr(o, atom::LABEL).map(|x| x.to_string()).unwrap_or_else(|| d.text_content(o)) } else { String::new() };
            let t = t.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
            let mut s2 = st.clone();
            s2.clip = self.clip(st, ClipK::RR(c, NORAD), &c);
            self.label(&t, s, cx, cy + (ch - a - ds) / 2.0, s.i.color, &s2, id, out);
            if !s.b.no_appearance {
                let (x, y) = (st.x + f.w - 14.0, st.y + f.h / 2.0 - 2.0);
                self.tri(out, [x * k, y * k, (x + 8.0) * k, (y + 4.5) * k], 1, s.i.color, st, id);
            }
            return;
        }
        match ty.as_str() {
            "checkbox" | "radio" if !d.is(n, atom::TEXTAREA) => {
                if s.b.no_appearance {
                    return;
                }
                let on = d.checked(n);
                let r = if ty == "radio" { (c[2] - c[0]).min(c[3] - c[1]) / 2.0 } else { 2.0 * k };
                let w = k.round().max(1.0);
                let q = [c[0] + w, c[1] + w, c[2] - w, c[3] - w];
                self.fill(out, c, [r; 8], if on { accent } else { gray }, st, id);
                if ty == "radio" {
                    self.fill(out, q, [r - w; 8], Rgba::WHITE, st, id);
                    if on {
                        let g = ((c[2] - c[0]) * 0.24).round();
                        self.fill(out, [c[0] + g, c[1] + g, c[2] - g, c[3] - g], [r; 8], accent, st, id);
                    }
                } else if !on {
                    self.fill(out, q, [(r - w).max(0.0); 8], Rgba::WHITE, st, id);
                } else {
                    let (w, h) = (c[2] - c[0], c[3] - c[1]);
                    let mut p = tiny_skia::PathBuilder::new();
                    for (j, (x, y)) in [(0.2, 0.52), (0.32, 0.4), (0.43, 0.52), (0.7, 0.24), (0.82, 0.35), (0.43, 0.76)].into_iter().enumerate() {
                        let (x, y) = (c[0] + x * w, c[1] + y * h);
                        if j == 0 { p.move_to(x, y) } else { p.line_to(x, y) }
                    }
                    p.close();
                    if let Some(p) = p.finish() {
                        self.emit(out, Kind::Path(Rc::new(p), Rgba::WHITE), c, st, id);
                    }
                }
            }
            "range" if !d.is(n, atom::TEXTAREA) => {
                if s.b.no_appearance {
                    return;
                }
                let g = |a, v: f32| d.attr(n, a).and_then(|x| x.trim().parse::<f32>().ok()).unwrap_or(v);
                let (mn, mx) = (g(atom::MIN, 0.0), g(atom::MAX, 100.0));
                let v = d.value(n).parse::<f32>().unwrap_or((mn + mx) / 2.0);
                let t = if mx > mn { ((v - mn) / (mx - mn)).clamp(0.0, 1.0) } else { 0.0 };
                let my = (c[1] + c[3]) / 2.0;
                let x = c[0] + 8.0 * k + (c[2] - c[0] - 16.0 * k) * t;
                self.fill(out, [c[0], my - 2.0 * k, c[2], my + 2.0 * k], [2.0 * k; 8], Rgba::rgb(0xcccccc), st, id);
                self.fill(out, [c[0], my - 2.0 * k, x, my + 2.0 * k], [2.0 * k; 8], accent, st, id);
                self.fill(out, [x - 8.0 * k, my - 8.0 * k, x + 8.0 * k, my + 8.0 * k], [8.0 * k; 8], accent, st, id);
            }
            "color" if !d.is(n, atom::TEXTAREA) => {
                let v = crate::css::color::parse(&d.value(n), Rgba::BLACK, false).unwrap_or(Rgba::BLACK);
                self.fill(out, c, NORAD, v, st, id);
            }
            "file" if !d.is(n, atom::TEXTAREA) => {
                let v = d.value(n);
                self.label(if v.is_empty() { "Escolher arquivo…" } else { &v }, s, cx, cy + (ch - a - ds) / 2.0, s.i.color, st, id, out);
            }
            "image" => {
                if let Some(u) = self.s.im.source(n) {
                    self.image(&u, c, c, NORAD, id, st, out);
                }
            }
            _ => {
                let area = d.is(n, atom::TEXTAREA);
                let v = d.value(n);
                let focus = d.has(n, flag::FOCUS);
                let mut s2 = st.clone();
                s2.clip = self.clip(st, ClipK::RR(c, NORAD), &c);
                let lh = match s.i.lh {
                    LineHeight::Normal => a + ds,
                    _ => s.line_height(),
                };
                let x = d.ext_ref(n);
                let scroll = x.map_or((0.0, 0.0), |x| x.scroll);
                if v.is_empty() {
                    if let Some(p) = d.attr(n, atom::PLACEHOLDER) {
                        let ps = x.and_then(|x| x.placeholder.clone()).unwrap_or_else(|| {
                            let mut q = (**s).clone();
                            q.im().color = gray;
                            Rc::new(q)
                        });
                        let col = ps.i.color.with_alpha(ps.p.opacity);
                        let ww = self.s.f.shape(i, p).w;
                        let dx = match s.i.align {
                            TextAlign::Center => (cw - ww) / 2.0,
                            TextAlign::Right | TextAlign::End => cw - ww,
                            _ => 0.0,
                        };
                        let y = if area { cy + (lh - a - ds) / 2.0 } else { cy + (ch - a - ds) / 2.0 };
                        self.label(p, &ps, cx + dx.max(0.0), y, col, &s2, id, out);
                    }
                }
                let txt = if ty == "password" && !area { "•".repeat(v.chars().count()) } else { v.clone() };
                let sel = x.map_or((0, 0), |x| x.sel);
                let map = |p: u32| if ty == "password" && !area { v[..(p as usize).min(v.len())].chars().count() * 3 } else { (p as usize).min(txt.len()) };
                let (s0, s1) = (map(sel.0.min(sel.1)), map(sel.0.max(sel.1)));
                let ls = if area { control_lines(self.s.f, i, &txt, cw, !s.i.nowrap) } else { vec![(0, txt.len())] };
                for (li, (p, q)) in ls.into_iter().enumerate() {
                    let y = if area { cy + li as f32 * lh + (lh - a - ds) / 2.0 - scroll.1 } else { cy + (ch - a - ds) / 2.0 };
                    if (y + lh) * k < c[1] || y * k > c[3] {
                        continue;
                    }
                    let t = &txt[p..q];
                    let ww = if s.i.align == TextAlign::Start || s.i.align == TextAlign::Left { 0.0 } else { text_w(self.s.f, i, t) };
                    let dx = match s.i.align {
                        TextAlign::Center => ((cw - ww) / 2.0).max(0.0),
                        TextAlign::Right | TextAlign::End => (cw - ww).max(0.0),
                        _ => 0.0,
                    };
                    let x0 = cx + dx - scroll.0;
                    if focus && s1 > s0 && s0 <= q && s1 >= p {
                        let xa = x0 + text_w(self.s.f, i, &txt[p..s0.clamp(p, q)]);
                        let xb = x0 + text_w(self.s.f, i, &txt[p..s1.clamp(p, q)]);
                        self.fill(out, [xa * k, y * k, xb * k, (y + a + ds) * k].map(|v| v.round()), NORAD, Rgba { r: 232, g: 89, b: 12, a: 90 }, &s2, id);
                    }
                    if !t.is_empty() {
                        self.label(t, s, x0, y, s.i.fill.unwrap_or(s.i.color), &s2, id, out);
                    }
                    let cur = map(sel.1);
                    if focus && self.s.caret && s0 == s1 && cur >= p && cur <= q {
                        let xa = ((x0 + text_w(self.s.f, i, &txt[p..cur])) * k).round();
                        self.fill(out, [xa, (y * k).round(), xa + k.round().max(1.0), ((y + a + ds) * k).round()], NORAD, s.i.color, &s2, id);
                    }
                }
            }
        }
    }
    fn scrollbars(&mut self, f: &Rc<Frag>, s: &Style, st: &St, out: &mut Vec<Op>) {
        if self.hits || !s.scrolls_y() || f.id.p != Part::Main || self.is_viewport(f.id.n) {
            return;
        }
        let b = s.border();
        let port = f.h - b[0] - b[2];
        let all = Lay::scroll_extent(f).1 - b[0];
        if all <= port + 1.0 || port < 24.0 {
            return;
        }
        let sy = self.s.d.ext_ref(f.id.n).map_or(0.0, |x| x.scroll.1);
        let k = self.l.k;
        let h = (port * port / all).max(20.0);
        let y = st.y + b[0] + (port - h) * (sy / (all - port)).clamp(0.0, 1.0);
        let x = st.x + f.w - b[1] - 7.0;
        let c = if s.i.dark { Rgba { r: 255, g: 255, b: 255, a: 90 } } else { Rgba { r: 0, g: 0, b: 0, a: 80 } };
        self.fill(out, [x * k, y * k, (x + 5.0) * k, (y + h) * k], [2.5 * k; 8], c, st, f.id);
    }
}
fn hash_src(h: &mut Fx, s: &Src) {
    match s {
        Src::Bm(b) => h.write_u32(b.id),
        Src::Grad(g) => {
            match g.geo {
                Geo::Linear(a, b, c) => hf(h, &[a, b, c]),
                Geo::Radial(a, b, c, d) => hf(h, &[a, b, c, d, 1.0]),
                Geo::Conic(a, b, c) => hf(h, &[a, b, c, 2.0, 2.0]),
            }
            for s in &g.stops {
                hf(h, &[s.0]);
                hc(h, s.1);
            }
        }
    }
}
/// Largura de um texto somando palavras (usa o cache de moldagem).
pub fn text_w(f: &mut Fonts, i: u32, t: &str) -> f32 {
    t.split_inclusive(' ').map(|p| f.shape(i, p).w).sum()
}
/// Linhas visuais de um `<textarea>`: intervalos de bytes.
pub fn control_lines(f: &mut Fonts, i: u32, t: &str, w: f32, wrap: bool) -> Vec<(usize, usize)> {
    let mut o = vec![];
    let mut at = 0;
    for l in t.split('\n') {
        let mut st = at;
        let mut x = 0.0;
        let mut p = at;
        if wrap {
            for q in l.split_inclusive(' ') {
                let ww = f.shape(i, q).w;
                if x > 0.0 && x + f.shape(i, q.trim_end()).w > w {
                    o.push((st, p));
                    st = p;
                    x = 0.0;
                }
                x += ww;
                p += q.len();
            }
        }
        o.push((st, at + l.len()));
        at += l.len() + 1;
    }
    o
}

/// Índice por tile e comparação com o que o apresentador já exibe.
#[derive(Default)]
pub struct Tiles {
    /// Hash por posição do toro (coluna, linha) → (tx, ty, hash).
    slots: Vec<(i32, i32, u64)>,
    pub cols: i32,
    pub rows: i32,
}
pub struct Dirty {
    pub tx: i32,
    pub ty: i32,
    ops: Vec<u32>,
}
impl Tiles {
    /// Ajusta o toro ao viewport (px de dispositivo); devolve se mudou.
    pub fn resize(&mut self, w: i32, h: i32) -> bool {
        let (c, r) = ((w + TILE - 1) / TILE + 1, (h + TILE - 1) / TILE + 1);
        if (c, r) == (self.cols, self.rows) {
            return false;
        }
        (self.cols, self.rows) = (c, r);
        self.reset();
        true
    }
    pub fn reset(&mut self) {
        self.slots = vec![(i32::MIN, 0, 0); (self.cols * self.rows) as usize];
    }
    /// Região em px coberta pelos tiles que tocam o viewport.
    pub fn region(&self, sx: i32, sy: i32) -> [i32; 4] {
        let (x, y) = (sx.div_euclid(TILE) * TILE, sy.div_euclid(TILE) * TILE);
        [x, y, x + self.cols * TILE, y + self.rows * TILE]
    }
    pub fn slot(&self, tx: i32, ty: i32) -> (i32, i32) {
        (tx.rem_euclid(self.cols), ty.rem_euclid(self.rows))
    }
    pub fn diff(&mut self, l: &List, r: [i32; 4]) -> Vec<Dirty> {
        let (x0, y0) = (r[0] / TILE, r[1] / TILE);
        let n = (self.cols * self.rows) as usize;
        let mut hs = vec![0xcbf29ce484222325u64; n];
        let mut first = vec![0u32; n];
        let mut depth = 0;
        let span = |b: &[i32; 4]| {
            (
                (b[0].div_euclid(TILE) - x0).max(0),
                (b[1].div_euclid(TILE) - y0).max(0),
                ((b[2] - 1).div_euclid(TILE) - x0).min(self.cols - 1),
                ((b[3] - 1).div_euclid(TILE) - y0).min(self.rows - 1),
            )
        };
        for (i, o) in l.ops.iter().enumerate() {
            match o.k {
                Kind::Push(_) => depth += 1,
                Kind::Pop(_) => depth -= 1,
                Kind::Hit => continue,
                _ => {}
            }
            let (a, b, c, d) = span(&o.bb);
            // Retângulo opaco que cobre o tile esconde tudo o que veio antes.
            let solid = depth == 0 && o.m == 0 && matches!(o.k, Kind::Rect(c) if c.a == 255) && l.clips[o.clip as usize].soft == 0;
            for ty in b..=d {
                for tx in a..=c {
                    let k = (ty * self.cols + tx) as usize;
                    let (px, py) = ((x0 + tx) * TILE, (y0 + ty) * TILE);
                    if solid && o.bb[0] <= px && o.bb[1] <= py && o.bb[2] >= px + TILE && o.bb[3] >= py + TILE {
                        let Kind::Rect(c) = o.k else { unreachable!() };
                        hs[k] = 0x9e3779b97f4a7c15 ^ u32::from_le_bytes([c.r, c.g, c.b, c.a]) as u64;
                        first[k] = i as u32;
                        continue;
                    }
                    hs[k] = (hs[k].rotate_left(5) ^ o.h).wrapping_mul(0x517cc1b727220a95);
                }
            }
        }
        let mut out = vec![];
        let mut at = vec![u32::MAX; n];
        for ty in 0..self.rows {
            for tx in 0..self.cols {
                let k = (ty * self.cols + tx) as usize;
                let (gx, gy) = (x0 + tx, y0 + ty);
                let (sx, sy) = self.slot(gx, gy);
                let s = &mut self.slots[(sy * self.cols + sx) as usize];
                if *s != (gx, gy, hs[k]) {
                    *s = (gx, gy, hs[k]);
                    at[k] = out.len() as u32;
                    out.push(Dirty { tx: gx, ty: gy, ops: vec![] });
                }
            }
        }
        if out.is_empty() {
            return out;
        }
        for (i, o) in l.ops.iter().enumerate() {
            if matches!(o.k, Kind::Hit) {
                continue;
            }
            let (a, b, c, d) = span(&o.bb);
            for ty in b..=d {
                for tx in a..=c {
                    let k = (ty * self.cols + tx) as usize;
                    if at[k] != u32::MAX && i as u32 >= first[k] {
                        out[at[k] as usize].ops.push(i as u32);
                    }
                }
            }
        }
        out
    }
}
pub struct Painter<'a> {
    r: Raster<'a>,
}
impl<'a> Painter<'a> {
    pub fn new(l: &'a List, f: &'a mut Fonts) -> Self {
        Painter { r: Raster::new(l, f) }
    }
    pub fn tile(&mut self, t: &Dirty, px: &mut [u32]) {
        px.fill(0xffffffff);
        let g = Tgt { w: TILE as usize, h: TILE as usize, ox: t.tx * TILE, oy: t.ty * TILE };
        self.r.run(&t.ops, px, &g);
    }
}

/// Alvo sob um ponto (px de dispositivo do documento).
pub struct HitAt {
    pub id: BoxId,
    /// Nó de texto e byte, se o ponto caiu em texto.
    pub text: Option<(NodeId, u32)>,
}
pub fn hit(s: Scene, root: &Rc<Frag>, x: f32, y: f32) -> Option<HitAt> {
    let (ix, iy) = (x.floor() as i32, y.floor() as i32);
    let l = Builder::new(s, [ix, iy, ix + 1, iy + 1], true).build(root);
    for o in l.ops.iter().rev() {
        let (mut px, py) = (ix as f32 + 0.5, iy as f32 + 0.5);
        if o.m != 0 {
            let Some(i) = mat_inv(&l.mats[o.m as usize]) else { continue };
            let q = mat_rect(&i, &[px, py, px, py]);
            if q[0] < o.r[0] || q[0] > o.r[2] || q[1] < o.r[1] || q[1] > o.r[3] {
                continue;
            }
            px = q[0];
        }
        match &o.k {
            Kind::Hit => return Some(HitAt { id: o.id, text: None }),
            Kind::Text(q) => {
                let FKind::Text(t) = &q.f.kind else { continue };
                return Some(HitAt { id: o.id, text: Some((t.node, text_at(t, (px - q.x) / l.k))) });
            }
            _ => {}
        }
    }
    None
}
/// Byte do nó de texto mais próximo de `x` (relativo ao fragmento).
pub fn text_at(t: &crate::layout::TextRun, x: f32) -> u32 {
    let mut best = t.words.first().map_or(0, |w| w.2);
    for (wx, w, at) in &t.words {
        if x < *wx {
            break;
        }
        best = at + w.text.len() as u32;
        if x < wx + w.w {
            let mut p = 0;
            for g in w.glyphs.iter() {
                if x < wx + g.x + g.adv / 2.0 {
                    p = g.at as u32;
                    return at + p;
                }
                p = g.at as u32;
            }
            let _ = p;
            return best;
        }
    }
    best
}
