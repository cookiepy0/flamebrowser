//! Rasterizador por tile: cada operação produz cobertura por linha, que passa
//! pelos recortes e por um sombreador. Os laços trabalham em linhas curtas que
//! cabem no L1 e autovetorizam sem exigir extensões de CPU.

use super::*;
use crate::font::{Fonts, Mask};
use tiny_skia as ts;

/// Alvo de pixels: um tile ou um buffer temporário de grupo.
pub struct Tgt {
    pub w: usize,
    pub h: usize,
    pub ox: i32,
    pub oy: i32,
}

#[inline(always)]
fn mul(c: u32, a: u32) -> u32 {
    let rb = (c & 0xff00ff) * a + 0x800080;
    let ag = ((c >> 8) & 0xff00ff) * a + 0x800080;
    let rb = ((rb + ((rb >> 8) & 0xff00ff)) >> 8) & 0xff00ff;
    let ag = (ag + ((ag >> 8) & 0xff00ff)) & 0xff00ff00;
    rb | ag
}
#[inline(always)]
fn over(d: u32, s: u32) -> u32 {
    s.wrapping_add(mul(d, 255 - (s >> 24)))
}
pub fn premul(c: Rgba) -> u32 {
    let a = c.a as u32;
    let m = |v: u8| (v as u32 * a + 127) / 255;
    a << 24 | m(c.r) << 16 | m(c.g) << 8 | m(c.b)
}
fn unpremul(p: u32) -> [f32; 4] {
    let a = (p >> 24) as f32;
    if a == 0.0 {
        return [0.0; 4];
    }
    let g = |s: u32| ((p >> s) & 255) as f32 / a;
    [g(16), g(8), g(0), a / 255.0]
}
fn pack(c: [f32; 4]) -> u32 {
    let a = c[3].clamp(0.0, 1.0);
    let m = |v: f32| (v.clamp(0.0, 1.0) * a * 255.0 + 0.5) as u32;
    ((a * 255.0 + 0.5) as u32) << 24 | m(c[0]) << 16 | m(c[1]) << 8 | m(c[2])
}

/// Multiplica `cov` (que começa no pixel `x0`) pela cobertura do retângulo
/// arredondado na linha `y`. `inv` recorta por fora.
pub fn rr_row(r: &[f32; 4], rad: &[f32; 8], y: i32, x0: i32, cov: &mut [u8], inv: bool) {
    let n = cov.len();
    let (l, t, rr, b) = (r[0], r[1], r[2], r[3]);
    let fy = y as f32;
    let top = rad[1].max(rad[3]);
    let bot = rad[5].max(rad[7]);
    let mut xs = [(0.0f32, -1.0f32); 4];
    let mut k = 1;
    let mut vw = 1.0;
    if fy >= t + top && fy + 1.0 <= b - bot {
        xs[0] = (l, rr);
    } else {
        k = 4;
        vw = 0.25;
        for (i, s) in xs.iter_mut().enumerate() {
            let q = fy + 0.125 + 0.25 * i as f32;
            if q < t || q >= b {
                continue;
            }
            let ins = |rx: f32, ry: f32, d: f32| {
                if ry > 0.0 && d < ry {
                    let u = 1.0 - d / ry;
                    rx * (1.0 - (1.0 - u * u).max(0.0).sqrt())
                } else {
                    0.0
                }
            };
            let a = ins(rad[0], rad[1], q - t).max(ins(rad[6], rad[7], b - q));
            let z = ins(rad[2], rad[3], q - t).max(ins(rad[4], rad[5], b - q));
            *s = (l + a, rr - z);
        }
    }
    let mut lo = f32::INFINITY;
    let mut hi = f32::NEG_INFINITY;
    let mut min = f32::INFINITY;
    let mut max = f32::NEG_INFINITY;
    let mut live = 0;
    for s in &xs[..k] {
        if s.1 > s.0 {
            live += 1;
            lo = lo.max(s.0);
            hi = hi.min(s.1);
            min = min.min(s.0);
            max = max.max(s.1);
        }
    }
    if live == 0 {
        if !inv {
            cov.fill(0);
        }
        return;
    }
    // Zona cheia: todos os sub-scanlines cobrem o pixel inteiro.
    let full = live == k;
    let (fa, fb) = if full { ((lo - x0 as f32).ceil().max(0.0) as usize, (hi - x0 as f32).floor().max(0.0) as usize) } else { (0, 0) };
    let ia = ((min - x0 as f32).floor().max(0.0) as usize).min(n);
    let ib = ((max - x0 as f32).ceil().max(0.0) as usize).min(n);
    let fa = fa.clamp(ia, ib);
    let fb = fb.clamp(fa, ib);
    let mut edge = |a: usize, z: usize| {
        for (i, c) in cov[a..z].iter_mut().enumerate() {
            let p = (x0 + (a + i) as i32) as f32;
            let mut s = 0.0;
            for q in &xs[..k] {
                s += ((p + 1.0).min(q.1) - p.max(q.0)).clamp(0.0, 1.0);
            }
            let mut v = s * vw;
            if inv {
                v = 1.0 - v;
            }
            *c = (*c as f32 * v + 0.5) as u8;
        }
    };
    edge(ia, fa);
    edge(fb, ib);
    if inv {
        cov[fa..fb].fill(0);
    } else {
        cov[..ia].fill(0);
        cov[ib..].fill(0);
    }
}

thread_local! {
    /// Normal acumulada em [-4, 4].
    static PHI: [f32; 513] = {
        let mut t = [0.0; 513];
        let mut s = 0.0f64;
        for (i, v) in t.iter_mut().enumerate() {
            let x = (i as f64 - 256.0) / 64.0;
            *v = s as f32;
            s += (-(x + 1.0 / 128.0) * (x + 1.0 / 128.0) / 2.0).exp() / (2.0 * std::f64::consts::PI).sqrt() / 64.0;
        }
        t
    };
}
#[inline(always)]
fn phi(t: &[f32; 513], x: f32) -> f32 {
    let v = (x * 64.0 + 256.0).clamp(0.0, 511.99);
    let i = v as usize;
    t[i] + (t[i + 1] - t[i]) * (v - i as f32)
}
/// Cobertura de um retângulo arredondado borrado (gaussiana analítica em x,
/// amostrada em y).
fn shadow_row(r: &[f32; 4], rad: &[f32; 8], sg: f32, y: i32, x0: i32, out: &mut [f32]) {
    out.fill(0.0);
    let cy = y as f32 + 0.5;
    let (lo, hi) = ((cy - 3.0 * sg).max(r[1]), (cy + 3.0 * sg).min(r[3]));
    if hi <= lo {
        return;
    }
    PHI.with(|t| {
        let mut sp: [(f32, f32, f32); 10] = [(0.0, 0.0, 0.0); 10];
        let rmax = rad.iter().copied().fold(0.0, f32::max);
        let straight = rmax < 0.5 || lo >= r[1] + rmax && hi <= r[3] - rmax;
        let k = if straight { 1 } else { 10 };
        let h = (hi - lo) / k as f32;
        for (i, s) in sp[..k].iter_mut().enumerate() {
            let (a, b) = (lo + h * i as f32, lo + h * (i + 1) as f32);
            let w = phi(t, (b - cy) / sg) - phi(t, (a - cy) / sg);
            let q = (a + b) / 2.0;
            let ins = |rx: f32, ry: f32, d: f32| {
                if !straight && ry > 0.0 && d < ry {
                    let u = 1.0 - d / ry;
                    rx * (1.0 - (1.0 - u * u).max(0.0).sqrt())
                } else {
                    0.0
                }
            };
            let l = ins(rad[0], rad[1], q - r[1]).max(ins(rad[6], rad[7], r[3] - q));
            let z = ins(rad[2], rad[3], q - r[1]).max(ins(rad[4], rad[5], r[3] - q));
            *s = (w, r[0] + l, r[2] - z);
        }
        for (i, o) in out.iter_mut().enumerate() {
            let x = (x0 + i as i32) as f32 + 0.5;
            let mut v = 0.0;
            for s in &sp[..k] {
                if s.2 > s.1 {
                    v += s.0 * (phi(t, (x - s.1) / sg) - phi(t, (x - s.2) / sg));
                }
            }
            *o = v;
        }
    });
}
/// Três passadas de caixa ≈ gaussiana.
fn blur8(p: &mut Vec<u8>, w: usize, h: usize, sg: f32) {
    let r = ((sg * 3.0 * (2.0 * std::f32::consts::PI).sqrt() / 4.0 + 0.5).floor() as usize / 2).max(1);
    let mut q = vec![0u8; p.len()];
    for _ in 0..3 {
        for y in 0..h {
            box1(&p[y * w..], &mut q[y..], w, 1, h, r);
        }
        for x in 0..w {
            box1(&q[x * h..], &mut p[x..], h, 1, w, r);
        }
    }
}
/// Média móvel; escreve transposto.
fn box1(s: &[u8], d: &mut [u8], n: usize, st: usize, dt: usize, r: usize) {
    let k = (2 * r + 1) as u32;
    let mut a: u32 = (0..r.min(n)).map(|i| s[i * st] as u32).sum();
    for i in 0..n {
        if i + r < n {
            a += s[(i + r) * st] as u32;
        }
        if i > r {
            a -= s[(i - r - 1) * st] as u32;
        }
        d[i * dt] = (a / k) as u8;
    }
}
fn blur32(p: &mut [u32], w: usize, h: usize, sg: f32) {
    for c in 0..4 {
        let mut v: Vec<u8> = p.iter().map(|x| (x >> (c * 8)) as u8).collect();
        blur8(&mut v, w, h, sg);
        for (x, b) in p.iter_mut().zip(&v) {
            *x = *x & !(255 << (c * 8)) | (*b as u32) << (c * 8);
        }
    }
}

impl GradSh {
    fn lut(&self) -> &[u32; 1024] {
        self.lut.get_or_init(|| {
            let mut t = Box::new([0u32; 1024]);
            let s = &self.stops;
            let mut j = 0;
            for (i, v) in t.iter_mut().enumerate() {
                let p = i as f32 / 1023.0;
                while j + 1 < s.len() && s[j + 1].0 <= p {
                    j += 1;
                }
                let c = |c: Rgba| {
                    let a = c.a as f32 / 255.0;
                    [c.r as f32 * a, c.g as f32 * a, c.b as f32 * a, c.a as f32]
                };
                let q = if p <= s[0].0 {
                    c(s[0].1)
                } else if j + 1 >= s.len() {
                    c(s[s.len() - 1].1)
                } else {
                    let (a, b) = (&s[j], &s[j + 1]);
                    let t = if b.0 > a.0 { (p - a.0) / (b.0 - a.0) } else { 1.0 };
                    let (x, y) = (c(a.1), c(b.1));
                    [0, 1, 2, 3].map(|k| x[k] + (y[k] - x[k]) * t)
                };
                let r = |v: f32| (v + 0.5) as u32;
                *v = r(q[3]) << 24 | r(q[0]) << 16 | r(q[1]) << 8 | r(q[2]);
            }
            t
        })
    }
    fn at(&self, x: f32, y: f32) -> f32 {
        let t = match self.geo {
            Geo::Linear(a, b, c) => a * x + b * y + c,
            Geo::Radial(cx, cy, rx, ry) => (((x - cx) / rx).powi(2) + ((y - cy) / ry).powi(2)).sqrt(),
            Geo::Conic(cx, cy, from) => ((x - cx).atan2(cy - y).to_degrees() - from).rem_euclid(360.0) / 360.0,
        };
        if self.repeat {
            let (a, b) = (self.stops[0].0, self.stops[self.stops.len() - 1].0);
            if b > a {
                return a + (t - a).rem_euclid(b - a);
            }
        }
        t
    }
}
impl TexSh {
    /// Preenche `out` com as cores da linha `y` a partir de `x0`.
    fn row(&self, y: i32, x0: i32, out: &mut [u32]) {
        let v = &self.inv;
        let (px, py) = (x0 as f32 + 0.5, y as f32 + 0.5);
        let mut u = v[0] * px + v[2] * py + v[4];
        let mut w = v[1] * px + v[3] * py + v[5];
        let (tw, th) = self.tile;
        let (sx, sy) = self.step;
        match &self.src {
            Src::Bm(b) => {
                let (bw, bh) = (b.w as i32, b.h as i32);
                if bw == 0 || bh == 0 {
                    out.fill(0);
                    return;
                }
                let (kx, ky) = (b.w as f32 / tw, b.h as f32 / th);
                let axis = v[1] == 0.0 && v[2] == 0.0 && v[0] == 1.0 && v[3] == 1.0;
                if axis && (kx - 1.0).abs() < 0.002 && (ky - 1.0).abs() < 0.002 && (u.fract() - 0.5).abs() < 0.01 {
                    // Cópia direta 1:1.
                    let mut iy = w.floor();
                    if self.rep.1 {
                        iy = iy.rem_euclid(sy);
                    }
                    let iy = iy as i32;
                    if iy < 0 || iy >= bh {
                        out.fill(0);
                        return;
                    }
                    let row = &b.px[(iy * bw) as usize..((iy + 1) * bw) as usize];
                    let mut i = 0;
                    let ux = u.floor();
                    while i < out.len() {
                        let mut x = ux + i as f32;
                        if self.rep.0 {
                            x = x.rem_euclid(sx);
                        }
                        let x = x as i32;
                        if x < 0 {
                            let k = ((-x) as usize).min(out.len() - i);
                            out[i..i + k].fill(0);
                            i += k;
                        } else if x >= bw {
                            let k = if self.rep.0 { ((sx - x as f32).ceil().max(1.0) as usize).min(out.len() - i) } else { out.len() - i };
                            out[i..i + k].fill(0);
                            i += k;
                        } else {
                            let k = ((bw - x) as usize).min(out.len() - i);
                            out[i..i + k].copy_from_slice(&row[x as usize..x as usize + k]);
                            i += k;
                        }
                    }
                    return;
                }
                for o in out.iter_mut() {
                    let (mut a, mut c) = (u, w);
                    if self.rep.0 {
                        a = a.rem_euclid(sx);
                    }
                    if self.rep.1 {
                        c = c.rem_euclid(sy);
                    }
                    *o = if a < 0.0 || c < 0.0 || a >= tw || c >= th {
                        0
                    } else {
                        let (fx, fy) = (a * kx - 0.5, c * ky - 0.5);
                        let (ix, iy) = (fx.floor(), fy.floor());
                        let (qx, qy) = (((fx - ix) * 256.0) as u32, ((fy - iy) * 256.0) as u32);
                        let (x1, y1) = ((ix as i32).clamp(0, bw - 1), (iy as i32).clamp(0, bh - 1));
                        let (x2, y2) = ((ix as i32 + 1).clamp(0, bw - 1), (iy as i32 + 1).clamp(0, bh - 1));
                        let g = |x: i32, y: i32| b.px[(y * bw + x) as usize];
                        let mix = |a: u32, b: u32, t: u32| {
                            let rb = ((a & 0xff00ff) * (256 - t) + (b & 0xff00ff) * t) >> 8 & 0xff00ff;
                            let ag = ((a >> 8 & 0xff00ff) * (256 - t) + (b >> 8 & 0xff00ff) * t) & 0xff00ff00;
                            rb | ag
                        };
                        mix(mix(g(x1, y1), g(x2, y1), qx), mix(g(x1, y2), g(x2, y2), qx), qy)
                    };
                    u += v[0];
                    w += v[1];
                }
            }
            Src::Grad(g) => {
                let lut = g.lut();
                for o in out.iter_mut() {
                    let (mut a, mut c) = (u, w);
                    if self.rep.0 {
                        a = a.rem_euclid(sx);
                    }
                    if self.rep.1 {
                        c = c.rem_euclid(sy);
                    }
                    *o = if a < 0.0 || c < 0.0 || a > tw || c > th { 0 } else { lut[(g.at(a, c) * 1023.0).clamp(0.0, 1023.0) as usize] };
                    u += v[0];
                    w += v[1];
                }
            }
        }
    }
}
fn blend_px(m: Blend, d: u32, s: u32) -> u32 {
    if s >> 24 == 0 {
        return d;
    }
    let (a, b) = (unpremul(s), unpremul(d));
    let f = |s: f32, d: f32| -> f32 {
        match m {
            Blend::Multiply => s * d,
            Blend::Screen => s + d - s * d,
            Blend::Overlay => if d <= 0.5 { 2.0 * s * d } else { 1.0 - 2.0 * (1.0 - s) * (1.0 - d) },
            Blend::HardLight => if s <= 0.5 { 2.0 * s * d } else { 1.0 - 2.0 * (1.0 - s) * (1.0 - d) },
            Blend::Darken => s.min(d),
            Blend::Lighten => s.max(d),
            Blend::ColorDodge => if d == 0.0 { 0.0 } else if s >= 1.0 { 1.0 } else { (d / (1.0 - s)).min(1.0) },
            Blend::ColorBurn => if d >= 1.0 { 1.0 } else if s <= 0.0 { 0.0 } else { 1.0 - ((1.0 - d) / s).min(1.0) },
            Blend::SoftLight => {
                if s <= 0.5 {
                    d - (1.0 - 2.0 * s) * d * (1.0 - d)
                } else {
                    let g = if d <= 0.25 { ((16.0 * d - 12.0) * d + 4.0) * d } else { d.sqrt() };
                    d + (2.0 * s - 1.0) * (g - d)
                }
            }
            Blend::Difference => (s - d).abs(),
            Blend::Exclusion => s + d - 2.0 * s * d,
            Blend::PlusLighter => (s + d).min(1.0),
            _ => s,
        }
    };
    let lum = |c: &[f32; 4]| 0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2];
    let mut o = [0.0; 4];
    let ao = a[3] + b[3] - a[3] * b[3];
    let non = |k: usize| -> f32 {
        // Modos não separáveis, aproximados por luminância.
        match m {
            Blend::Luminosity => b[k] + lum(&a) - lum(&b),
            Blend::Color | Blend::Hue | Blend::Saturation => a[k] + lum(&b) - lum(&a),
            _ => f(a[k], b[k]),
        }
        .clamp(0.0, 1.0)
    };
    for k in 0..3 {
        let mixed = (1.0 - b[3]) * a[k] + b[3] * non(k);
        o[k] = (a[3] * mixed + (1.0 - a[3]) * b[3] * b[k]) / ao.max(1e-6);
    }
    o[3] = ao;
    pack(o)
}

pub struct Raster<'a> {
    pub l: &'a List,
    pub f: &'a mut Fonts,
    /// Grupos com filtros espaciais, já resolvidos para a região visível.
    pub pre: FxMap<u32, (Vec<u32>, Tgt)>,
    cov: Vec<u8>,
    tmp: Vec<u32>,
    fl: Vec<f32>,
    pool: Vec<Vec<u32>>,
}
impl<'a> Raster<'a> {
    pub fn new(l: &'a List, f: &'a mut Fonts) -> Self {
        Raster { l, f, pre: FxMap::default(), cov: vec![], tmp: vec![], fl: vec![], pool: vec![] }
    }
    /// Executa as operações `ix` sobre `px`.
    pub fn run(&mut self, ix: &[u32], px: &mut [u32], t: &Tgt) {
        let mut st: Vec<(Vec<u32>, u32)> = vec![];
        self.cov.resize(t.w, 0);
        self.tmp.resize(t.w, 0);
        self.fl.resize(t.w, 0.0);
        let l = self.l;
        let mut skip = 0u32;
        for &i in ix {
            let op = &l.ops[i as usize];
            if skip > 0 {
                match op.k {
                    Kind::Push(_) => skip += 1,
                    Kind::Pop(_) => skip -= 1,
                    _ => {}
                }
                if skip > 0 {
                    continue;
                }
            }
            match &op.k {
                Kind::Push(g) => {
                    let mut b = self.pool.pop().unwrap_or_default();
                    b.clear();
                    b.resize(t.w * t.h, 0);
                    if g.spatial {
                        self.spatial(i, g);
                        // Conteúdo já filtrado: copia a interseção e pula.
                        let (src, r) = &self.pre[&i];
                        for y in 0..t.h as i32 {
                            let sy = y + t.oy - r.oy;
                            if sy < 0 || sy >= r.h as i32 {
                                continue;
                            }
                            for x in 0..t.w as i32 {
                                let sx = x + t.ox - r.ox;
                                if sx >= 0 && sx < r.w as i32 {
                                    b[(y as usize) * t.w + x as usize] = src[sy as usize * r.w + sx as usize];
                                }
                            }
                        }
                        skip = 1;
                    }
                    st.push((b, i));
                }
                Kind::Pop(_) => {
                    let Some((src, gi)) = st.pop() else { continue };
                    let Kind::Push(g) = &l.ops[gi as usize].k else { unreachable!() };
                    let d: &mut [u32] = match st.last_mut() {
                        Some(x) => &mut x.0,
                        None => px,
                    };
                    self.compose(&src, d, g, &l.ops[gi as usize], t);
                    self.pool.push(src);
                }
                Kind::Hit => {}
                _ => {
                    let d: &mut [u32] = match st.last_mut() {
                        Some(x) => &mut x.0,
                        None => px,
                    };
                    self.op(op, d, t);
                }
            }
        }
    }
    /// Renderiza o grupo inteiro na região visível e aplica borrões.
    fn spatial(&mut self, i: u32, g: &Group) {
        if self.pre.contains_key(&i) {
            return;
        }
        let l = self.l;
        let e = g.end.get();
        let b = &l.ops[i as usize].bb;
        let r = Tgt { w: (b[2] - b[0]).clamp(1, 8192) as usize, h: (b[3] - b[1]).clamp(1, 8192) as usize, ox: b[0], oy: b[1] };
        let mut px = vec![0u32; r.w * r.h];
        let ix: Vec<u32> = (i + 1..e).collect();
        let (c, tmp, fl) = (std::mem::take(&mut self.cov), std::mem::take(&mut self.tmp), std::mem::take(&mut self.fl));
        self.run(&ix, &mut px, &r);
        (self.cov, self.tmp, self.fl) = (c, tmp, fl);
        for f in &g.filter {
            match f {
                FilterOp::Blur(s) if *s > 0.0 => blur32(&mut px, r.w, r.h, *s * l.k),
                FilterOp::Shadow(s) => {
                    let mut a: Vec<u8> = px.iter().map(|p| (p >> 24) as u8).collect();
                    if s.blur > 0.0 {
                        blur8(&mut a, r.w, r.h, s.blur * l.k);
                    }
                    let c = premul(s.color);
                    let (dx, dy) = ((s.x * l.k).round() as i32, (s.y * l.k).round() as i32);
                    for y in 0..r.h as i32 {
                        for x in 0..r.w as i32 {
                            let (sx, sy) = (x - dx, y - dy);
                            if sx >= 0 && sy >= 0 && sx < r.w as i32 && sy < r.h as i32 {
                                let m = a[sy as usize * r.w + sx as usize] as u32;
                                if m > 0 {
                                    let p = &mut px[y as usize * r.w + x as usize];
                                    *p = over(mul(c, m), *p);
                                }
                            }
                        }
                    }
                }
                FilterOp::Matrix(m) => matrix(&mut px, m),
                _ => {}
            }
        }
        self.pre.insert(i, (px, r));
    }
    fn compose(&mut self, s: &[u32], d: &mut [u32], g: &Group, op: &Op, t: &Tgt) {
        let mut s = std::borrow::Cow::Borrowed(s);
        if !g.spatial {
            for f in &g.filter {
                if let FilterOp::Matrix(m) = f {
                    matrix(s.to_mut(), m);
                }
            }
        }
        let a = (g.opacity * 255.0 + 0.5) as u32;
        let b = clip_to(op.bb, t);
        for y in 0..t.h {
            let (sr, dr) = (&s[y * t.w..(y + 1) * t.w], &mut d[y * t.w..(y + 1) * t.w]);
            if g.dst_in {
                let inside = y as i32 >= b[1] && (y as i32) < b[3];
                for (x, (q, p)) in dr.iter_mut().zip(sr).enumerate() {
                    if inside && x as i32 >= b[0] && (x as i32) < b[2] {
                        *q = mul(*q, p >> 24);
                    }
                }
                continue;
            }
            if (y as i32) < b[1] || y as i32 >= b[3] {
                continue;
            }
            let (xa, xb) = (b[0] as usize, b[2] as usize);
            if xb <= xa {
                continue;
            }
            let cov = &mut self.cov[xa..xb];
            cov.fill(255);
            clips(self.l, op.clip, y as i32 + t.oy, xa as i32 + t.ox, cov, t, &mut self.fl);
            if let Some(m) = &g.mask {
                let tm = &mut self.tmp[xa..xb];
                m.row(y as i32 + t.oy, xa as i32 + t.ox, tm);
                for (c, v) in cov.iter_mut().zip(tm.iter()) {
                    *c = ((*c as u32 * (v >> 24) + 127) / 255) as u8;
                }
            }
            for ((q, p), c) in dr[xa..xb].iter_mut().zip(&sr[xa..xb]).zip(cov.iter()) {
                if *p == 0 || *c == 0 {
                    continue;
                }
                let k = (*c as u32 * a + 127) / 255;
                let v = if k == 255 { *p } else { mul(*p, k) };
                *q = if g.blend == Blend::Normal { over(*q, v) } else { blend_px(g.blend, *q, v) };
            }
        }
    }
    fn op(&mut self, op: &Op, px: &mut [u32], t: &Tgt) {
        let b = clip_to(op.bb, t);
        if b[2] <= b[0] || b[3] <= b[1] {
            return;
        }
        let (xa, xb) = (b[0] as usize, b[2] as usize);
        let l = self.l;
        let clip = l.clips[op.clip as usize].soft;
        let gx = b[0] + t.ox;
        match &op.k {
            Kind::Rect(c) if op.m == 0 && clip == 0 => {
                let c = premul(*c);
                for y in b[1]..b[3] {
                    let r = &mut px[y as usize * t.w + xa..y as usize * t.w + xb];
                    if c >> 24 == 255 {
                        r.fill(c);
                    } else {
                        for p in r {
                            *p = over(*p, c);
                        }
                    }
                }
            }
            Kind::Text(x) if op.m == 0 => self.text(op, x, px, t, b, clip),
            _ => {
                // Formas sob transformação viram máscara por caminho.
                let path = self.path_of(op, t);
                let mut mask = None;
                if let Some((p, tf)) = &path {
                    let Some(mut m) = ts::Mask::new(t.w as u32, t.h as u32) else { return };
                    let tf = tf.post_translate(-t.ox as f32, -t.oy as f32);
                    m.fill_path(p, ts::FillRule::EvenOdd, true, tf);
                    mask = Some(m);
                }
                for y in b[1]..b[3] {
                    let gy = y + t.oy;
                    let cov = &mut self.cov[xa..xb];
                    match &mask {
                        Some(m) => cov.copy_from_slice(&m.data()[y as usize * t.w + xa..y as usize * t.w + xb]),
                        None => {
                            cov.fill(255);
                            match &op.k {
                                Kind::RRect(q) => rr_row(&q.0, &q.1, gy, gx, cov, false),
                                Kind::Ring(q) => {
                                    rr_row(&q.0, &q.1, gy, gx, cov, false);
                                    rr_row(&q.2, &q.3, gy, gx, cov, true);
                                }
                                Kind::Dash(q) => dash_row(q, gy, gx, cov),
                                Kind::Shadow(q) => {
                                    let f = &mut self.fl[xa..xb];
                                    let half = q.sigma.max(0.01);
                                    shadow_row(&q.r, &q.rad, half, gy, gx, f);
                                    for (c, v) in cov.iter_mut().zip(f.iter()) {
                                        let v = if q.inset { 1.0 - v } else { *v };
                                        *c = (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                                    }
                                    rr_row(&q.clip, &q.crad, gy, gx, cov, !q.inset);
                                }
                                Kind::Tex(q) if q.shape.is_some() => {
                                    let s = q.shape.as_ref().unwrap();
                                    rr_row(&s.0, &s.1, gy, gx, cov, false)
                                }
                                _ => {}
                            }
                        }
                    }
                    if clip != 0 {
                        clips(l, clip, gy, gx, cov, t, &mut self.fl);
                    }
                    let d = &mut px[y as usize * t.w + xa..y as usize * t.w + xb];
                    let col = match &op.k {
                        Kind::Rect(c) => *c,
                        Kind::RRect(q) => q.2,
                        Kind::Ring(q) => q.4,
                        Kind::Dash(q) => q.color,
                        Kind::Shadow(q) => q.color,
                        Kind::Text(q) => q.color,
                        Kind::Path(_, c) => *c,
                        Kind::Tex(q) => {
                            let tm = &mut self.tmp[xa..xb];
                            q.sh.row(gy, gx, tm);
                            for ((p, s), c) in d.iter_mut().zip(tm.iter()).zip(cov.iter()) {
                                let s = if *c == 255 { *s } else { mul(*s, *c as u32) };
                                if s != 0 {
                                    *p = over(*p, s);
                                }
                            }
                            continue;
                        }
                        _ => continue,
                    };
                    let c = premul(col);
                    for (p, k) in d.iter_mut().zip(cov.iter()) {
                        if *k > 0 {
                            *p = over(*p, mul(c, *k as u32));
                        }
                    }
                }
            }
        }
    }
    /// Caminho equivalente quando a operação não é alinhada aos eixos.
    fn path_of(&mut self, op: &Op, t: &Tgt) -> Option<(ts::Path, ts::Transform)> {
        let m = &self.l.mats[op.m as usize];
        let tf = ts::Transform::from_row(m[0], m[1], m[2], m[3], m[4], m[5]);
        if let Kind::Path(p, _) = &op.k {
            return Some(((**p).clone(), tf));
        }
        if op.m == 0 {
            return None;
        }
        let mut pb = ts::PathBuilder::new();
        match &op.k {
            Kind::Rect(_) => rr_path(&mut pb, &op.r, &[0.0; 8]),
            Kind::RRect(q) => rr_path(&mut pb, &q.0, &q.1),
            Kind::Ring(q) => {
                rr_path(&mut pb, &q.0, &q.1);
                rr_path(&mut pb, &q.2, &q.3);
            }
            Kind::Dash(q) => rr_path(&mut pb, &q.r, &[0.0; 8]),
            Kind::Shadow(q) => {
                // Sombra sob rotação: mancha sem borrão, mais clara.
                rr_path(&mut pb, &q.r, &q.rad)
            }
            Kind::Tex(q) => match &q.shape {
                Some(s) => rr_path(&mut pb, &s.0, &s.1),
                None => rr_path(&mut pb, &op.r, &[0.0; 8]),
            },
            Kind::Text(q) => {
                let _ = t;
                let FKind::Text(run) = &q.f.kind else { return None };
                for (wx, w, _) in &run.words {
                    let size = w.size * self.l.k;
                    for g in w.glyphs.iter() {
                        if let Some(p) = self.f.outline(g.face, g.id, size) {
                            let (x, y) = (q.x + (wx + g.x) * self.l.k, q.y - g.y * self.l.k);
                            if let Some(p) = p.transform(ts::Transform::from_translate(x, y)) {
                                pb.push_path(&p);
                            }
                        }
                    }
                }
            }
            _ => return None,
        }
        Some((pb.finish()?, tf))
    }
    fn text(&mut self, op: &Op, q: &TextOp, px: &mut [u32], t: &Tgt, b: [i32; 4], clip: u32) {
        let FKind::Text(run) = &q.f.kind else { return };
        let l = self.l;
        let k = l.k;
        let size = self.f.size(run.inst) * k;
        let c = premul(q.color);
        let base = q.y.round() as i32;
        let blur = q.blur * k;
        let pad = if blur > 0.0 { (blur * 1.5).ceil() as i32 + 2 } else { 0 };
        let (bw, bh) = ((b[2] - b[0] + 2 * pad) as usize, (b[3] - b[1] + 2 * pad) as usize);
        let mut acc = if pad > 0 { vec![0u8; bw * bh] } else { vec![] };
        let (gx0, gx1) = (b[0] + t.ox - pad, b[2] + t.ox + pad);
        let (gy0, gy1) = (b[1] + t.oy - pad, b[3] + t.oy + pad);
        for (wx, w, _) in &run.words {
            let x0 = q.x + wx * k;
            if x0 > gx1 as f32 + size * 2.0 || x0 + w.w * k < gx0 as f32 - size * 2.0 {
                continue;
            }
            for g in w.glyphs.iter() {
                let x = x0 + g.x * k;
                if x > gx1 as f32 + size || x + g.adv * k < gx0 as f32 - size {
                    continue;
                }
                let sz = w.size * k;
                let fx = x.floor();
                let sub = (((x - fx) * 4.0).round() as u8).min(3);
                let gy = base - (g.y * k).round() as i32;
                match self.f.mask(g.face, g.id, sz, sub) {
                    Mask::Empty => {}
                    Mask::Alpha { x: mx, y: my, w: mw, h: mh, data } => {
                        let (gx, gy) = (fx as i32 + mx, gy + my);
                        let (ya, yb) = (gy.max(gy0), (gy + mh as i32).min(gy1));
                        let (xa, xb) = (gx.max(gx0), (gx + mw as i32).min(gx1));
                        if xa >= xb {
                            continue;
                        }
                        for y in ya..yb {
                            let o = (y - gy) as usize * mw as usize;
                            let m = &data[o + (xa - gx) as usize..o + (xb - gx) as usize];
                            if pad > 0 {
                                let o = (y - gy0) as usize * bw + (xa - gx0) as usize;
                                for (a, v) in acc[o..].iter_mut().zip(m) {
                                    *a = a.saturating_add(*v);
                                }
                                continue;
                            }
                            let o = (y - t.oy) as usize * t.w + (xa - t.ox) as usize;
                            let d = &mut px[o..o + m.len()];
                            if clip == 0 {
                                for (p, v) in d.iter_mut().zip(m) {
                                    if *v > 0 {
                                        *p = over(*p, mul(c, *v as u32));
                                    }
                                }
                            } else {
                                let cov = &mut self.cov[..m.len()];
                                cov.copy_from_slice(m);
                                clips(l, clip, y, xa, cov, t, &mut self.fl);
                                for (p, v) in d.iter_mut().zip(cov.iter()) {
                                    if *v > 0 {
                                        *p = over(*p, mul(c, *v as u32));
                                    }
                                }
                            }
                        }
                    }
                    Mask::Color { x: mx, y: my, w: mw, h: mh, data } => {
                        // Emoji: bitmap reamostrado para o tamanho pedido.
                        if pad > 0 {
                            continue;
                        }
                        let (gx, gy) = (fx as i32 + mx, gy + my);
                        for y in gy.max(gy0)..(gy + mh as i32).min(gy1) {
                            for x in gx.max(gx0)..(gx + mw as i32).min(gx1) {
                                let i = ((y - gy) as usize * mw as usize + (x - gx) as usize) * 4;
                                let v = u32::from_le_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]);
                                let p = &mut px[(y - t.oy) as usize * t.w + (x - t.ox) as usize];
                                *p = over(*p, mul(v, c >> 24));
                            }
                        }
                    }
                }
            }
        }
        if pad > 0 {
            blur8(&mut acc, bw, bh, blur / 2.0);
            for y in b[1]..b[3] {
                let o = (y + t.oy - gy0) as usize * bw + pad as usize;
                let n = (b[2] - b[0]) as usize;
                let cov = &mut self.cov[..n];
                cov.copy_from_slice(&acc[o..o + n]);
                clips(l, clip, y + t.oy, b[0] + t.ox, cov, t, &mut self.fl);
                for (p, v) in px[y as usize * t.w + b[0] as usize..].iter_mut().zip(cov.iter()) {
                    if *v > 0 {
                        *p = over(*p, mul(c, *v as u32));
                    }
                }
            }
        }
        let _ = op;
    }
}
fn matrix(px: &mut [u32], m: &[f32; 20]) {
    for p in px {
        if *p == 0 && m[19] == 0.0 {
            continue;
        }
        let c = unpremul(*p);
        let f = |r: usize| m[r * 5] * c[0] + m[r * 5 + 1] * c[1] + m[r * 5 + 2] * c[2] + m[r * 5 + 3] * c[3] + m[r * 5 + 4];
        *p = pack([f(0), f(1), f(2), f(3)]);
    }
}
fn clip_to(b: [i32; 4], t: &Tgt) -> [i32; 4] {
    [
        (b[0] - t.ox).clamp(0, t.w as i32),
        (b[1] - t.oy).clamp(0, t.h as i32),
        (b[2] - t.ox).clamp(0, t.w as i32),
        (b[3] - t.oy).clamp(0, t.h as i32),
    ]
}
/// Aplica a cadeia de recortes não retangulares.
fn clips(l: &List, mut c: u32, y: i32, x0: i32, cov: &mut [u8], _t: &Tgt, _f: &mut [f32]) {
    c = l.clips[c as usize].soft;
    while c != 0 {
        let n = &l.clips[c as usize];
        match &n.k {
            ClipK::RR(r, rad) if n.m == 0 => rr_row(r, rad, y, x0, cov, false),
            ClipK::RR(..) | ClipK::Path(_) => {
                let m = n.mask.get_or_init(|| {
                    // Máscara do recorte inteiro na região visível.
                    let b = n.bb;
                    let (w, h) = ((b[2] - b[0]).clamp(1, 8192) as u32, (b[3] - b[1]).clamp(1, 8192) as u32);
                    let mut m = ts::Mask::new(w, h).unwrap();
                    let t = &l.mats[n.m as usize];
                    let tf = ts::Transform::from_row(t[0], t[1], t[2], t[3], t[4], t[5]).post_translate(-b[0] as f32, -b[1] as f32);
                    let mut pb = ts::PathBuilder::new();
                    match &n.k {
                        ClipK::RR(r, rad) => rr_path(&mut pb, r, rad),
                        ClipK::Path(p) => pb.push_path(p),
                        _ => {}
                    }
                    if let Some(p) = pb.finish() {
                        m.fill_path(&p, ts::FillRule::Winding, true, tf);
                    }
                    m
                });
                let (w, h) = (m.width() as i32, m.height() as i32);
                let my = y - n.bb[1];
                for (i, c) in cov.iter_mut().enumerate() {
                    let mx = x0 + i as i32 - n.bb[0];
                    let v = if my < 0 || my >= h || mx < 0 || mx >= w { 0 } else { m.data()[(my * w + mx) as usize] };
                    *c = ((*c as u32 * v as u32 + 127) / 255) as u8;
                }
            }
            ClipK::None => {}
        }
        c = l.clips[n.parent as usize].soft;
    }
}
fn dash_row(q: &DashOp, y: i32, x0: i32, cov: &mut [u8]) {
    let (l, t, r, b) = (q.r[0], q.r[1], q.r[2], q.r[3]);
    let vert = q.vert;
    let th = if vert { r - l } else { b - t };
    let len = if vert { b - t } else { r - l };
    let fy = y as f32 + 0.5;
    for (i, c) in cov.iter_mut().enumerate() {
        let x = (x0 + i as i32) as f32 + 0.5;
        let (u, v) = if vert { (fy - t, x - l) } else { (x - l, fy - t) };
        let k = if q.dot {
            let n = (len / (th * 2.0)).round().max(1.0);
            let p = len / n;
            let d = (u.rem_euclid(p) - p / 2.0).hypot(v - th / 2.0);
            if th < 1.6 { if u.rem_euclid(p) < p / 2.0 { 1.0 } else { 0.0 } } else { (th / 2.0 - d + 0.5).clamp(0.0, 1.0) }
        } else {
            let d = if th < 3.0 { th * 3.0 } else { th * 2.0 };
            let g = d * 0.66;
            let n = ((len + g) / (d + g)).round().max(1.0);
            let g = if n > 1.0 { (len - n * d) / (n - 1.0) } else { 0.0 };
            if g <= 0.0 || u.rem_euclid(d + g) < d { 1.0 } else { 0.0 }
        };
        *c = (*c as f32 * k) as u8;
    }
}
pub fn rr_path(p: &mut ts::PathBuilder, r: &[f32; 4], d: &[f32; 8]) {
    if d.iter().all(|v| *v == 0.0) {
        if let Some(r) = ts::Rect::from_ltrb(r[0], r[1], r[2], r[3]) {
            p.push_rect(r);
        }
        return;
    }
    const K: f32 = 0.552_284_8;
    let (l, t, rr, b) = (r[0], r[1], r[2], r[3]);
    p.move_to(l + d[0], t);
    p.line_to(rr - d[2], t);
    p.cubic_to(rr - d[2] * (1.0 - K), t, rr, t + d[3] * (1.0 - K), rr, t + d[3]);
    p.line_to(rr, b - d[5]);
    p.cubic_to(rr, b - d[5] * (1.0 - K), rr - d[4] * (1.0 - K), b, rr - d[4], b);
    p.line_to(l + d[6], b);
    p.cubic_to(l + d[6] * (1.0 - K), b, l, b - d[7] * (1.0 - K), l, b - d[7]);
    p.line_to(l, t + d[1]);
    p.cubic_to(l, t + d[1] * (1.0 - K), l + d[0] * (1.0 - K), t, l + d[0], t);
    p.close();
}
