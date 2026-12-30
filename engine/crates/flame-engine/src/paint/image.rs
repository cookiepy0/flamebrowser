//! Imagens: guarda os bytes comprimidos e só os bitmaps no tamanho exibido.
//! A decodificação acontece quando a imagem entra na região visível.

use crate::atom::{Fx, FxMap};
use std::hash::Hasher;
use std::rc::Rc;

pub struct Bitmap {
    pub w: u32,
    pub h: u32,
    /// BGRA pré-multiplicado.
    pub px: Vec<u32>,
    pub id: u32,
    pub opaque: bool,
}
enum Data {
    Raster(Rc<[u8]>),
    Svg(Rc<resvg::usvg::Tree>),
}
pub struct Img {
    pub w: f32,
    pub h: f32,
    data: Data,
    scaled: Vec<(u32, u32, u32, Rc<Bitmap>)>,
    broken: bool,
}
#[derive(PartialEq, Clone, Copy, Debug)]
pub enum State {
    Missing,
    Loading,
    Ready,
    Failed,
}
#[derive(Default)]
pub struct Images {
    map: FxMap<Rc<str>, (State, Option<Img>)>,
    /// URLs pedidas pela pintura ou pelo layout, ainda sem dados.
    pub wanted: Vec<Rc<str>>,
    /// Dimensões naturais por URL, consultadas pelo layout.
    pub dims: FxMap<Rc<str>, (f32, f32)>,
    /// URL escolhida por elemento (`src`/`srcset`).
    pub by_node: FxMap<u32, Rc<str>>,
    svg: FxMap<(u64, u32, u32), (u32, Option<Rc<Bitmap>>)>,
    next: u32,
    pub frame: u32,
    pub bytes: usize,
}
const BUDGET: usize = 24 << 20;

impl Images {
    pub fn state(&self, u: &str) -> State {
        self.map.get(u).map_or(State::Missing, |x| x.0)
    }
    pub fn source(&self, n: u32) -> Option<Rc<str>> {
        self.by_node.get(&n).cloned()
    }
    pub fn want(&mut self, u: &Rc<str>) {
        if !u.is_empty() && !self.map.contains_key(u) {
            self.map.insert(u.clone(), (State::Loading, None));
            self.wanted.push(u.clone());
        }
    }
    /// Registra a resposta; devolve se a imagem é utilizável.
    pub fn load(&mut self, u: &Rc<str>, data: Option<Vec<u8>>) -> bool {
        let img = data.and_then(|d| Self::open(d));
        let ok = img.is_some();
        if let Some(i) = &img {
            self.dims.insert(u.clone(), (i.w, i.h));
        }
        self.map.insert(u.clone(), (if ok { State::Ready } else { State::Failed }, img));
        ok
    }
    fn open(d: Vec<u8>) -> Option<Img> {
        let head = &d[..d.len().min(1024)];
        let t = String::from_utf8_lossy(head);
        let t = t.trim_start_matches('\u{feff}').trim_start();
        if t.starts_with('<') && (t.contains("<svg") || t.starts_with("<?xml") || t.starts_with("<!")) {
            let s = String::from_utf8_lossy(&d);
            let tree = tree(&s)?;
            let z = tree.size();
            return Some(Img { w: z.width(), h: z.height(), data: Data::Svg(Rc::new(tree)), scaled: vec![], broken: false });
        }
        let r = image::ImageReader::new(std::io::Cursor::new(&d)).with_guessed_format().ok()?;
        let f = r.format()?;
        let (mut w, mut h) = r.into_dimensions().ok()?;
        if f == image::ImageFormat::Jpeg && exif_swapped(&d) {
            (w, h) = (h, w);
        }
        if w as u64 * h as u64 > 80_000_000 {
            return None;
        }
        Some(Img { w: w as f32, h: h as f32, data: Data::Raster(d.into()), scaled: vec![], broken: false })
    }
    pub fn dims(&self, u: &str) -> Option<(f32, f32)> {
        self.dims.get(u).copied()
    }
    /// Bitmap para ocupar `w`×`h` px de tela. Ampliações devolvem o natural.
    pub fn bitmap(&mut self, u: &str, w: f32, h: f32) -> Option<Rc<Bitmap>> {
        let frame = self.frame;
        let next = &mut self.next;
        let i = self.map.get_mut(u)?.1.as_mut()?;
        if i.broken {
            return None;
        }
        let (mut tw, mut th) = ((w.round() as u32).max(1), (h.round() as u32).max(1));
        if let Data::Raster(_) = i.data {
            if tw as f32 >= i.w * 0.95 && th as f32 >= i.h * 0.95 {
                (tw, th) = (i.w as u32, i.h as u32);
            }
        }
        (tw, th) = (tw.min(4096), th.min(4096));
        if let Some(s) = i.scaled.iter_mut().find(|s| s.0 == tw && s.1 == th) {
            s.2 = frame;
            return Some(s.3.clone());
        }
        *next += 1;
        let b = match &i.data {
            Data::Svg(t) => render(t, tw, th, *next),
            Data::Raster(d) => decode(d, tw, th, *next),
        };
        let Some(b) = b else {
            i.broken = true;
            return None;
        };
        let b = Rc::new(b);
        self.bytes += b.px.len() * 4;
        i.scaled.push((tw, th, frame, b.clone()));
        if i.scaled.len() > 3 {
            let o = i.scaled.remove(0);
            self.bytes -= o.3.px.len() * 4;
        }
        Some(b)
    }
    /// SVG inline já serializado, com cache por conteúdo e tamanho.
    pub fn inline_svg(&mut self, text: &str, w: u32, h: u32) -> Option<Rc<Bitmap>> {
        let mut f = Fx::default();
        f.write(text.as_bytes());
        let k = (f.finish(), w, h);
        if let Some(x) = self.svg.get_mut(&k) {
            x.0 = self.frame;
            return x.1.clone();
        }
        self.next += 1;
        let b = tree(text).and_then(|t| render(&t, w.clamp(1, 4096), h.clamp(1, 4096), self.next)).map(Rc::new);
        if let Some(b) = &b {
            self.bytes += b.px.len() * 4;
        }
        self.svg.insert(k, (self.frame, b.clone()));
        b
    }
    /// Descarta bitmaps fora de uso quando o orçamento estoura.
    pub fn trim(&mut self) {
        if self.bytes <= BUDGET {
            return;
        }
        let f = self.frame;
        let mut free = 0;
        for (_, i) in self.map.values_mut() {
            if let Some(i) = i {
                i.scaled.retain(|s| {
                    let keep = s.2 + 2 > f;
                    if !keep {
                        free += s.3.px.len() * 4;
                    }
                    keep
                });
            }
        }
        self.svg.retain(|_, x| {
            let keep = x.0 + 2 > f;
            if !keep {
                free += x.1.as_ref().map_or(0, |b| b.px.len() * 4);
            }
            keep
        });
        self.bytes = self.bytes.saturating_sub(free);
    }
}
fn tree(s: &str) -> Option<resvg::usvg::Tree> {
    let o = resvg::usvg::Options::default();
    if let Ok(t) = resvg::usvg::Tree::from_str(s, &o) {
        return Some(t);
    }
    // Corrige o que navegadores toleram: namespace ausente.
    if !s.contains("xmlns=") {
        let f = s.replacen("<svg", "<svg xmlns=\"http://www.w3.org/2000/svg\"", 1);
        return resvg::usvg::Tree::from_str(&f, &o).ok();
    }
    None
}
fn render(t: &resvg::usvg::Tree, w: u32, h: u32, id: u32) -> Option<Bitmap> {
    let mut p = tiny_skia::Pixmap::new(w, h)?;
    let z = t.size();
    resvg::render(t, tiny_skia::Transform::from_scale(w as f32 / z.width(), h as f32 / z.height()), &mut p.as_mut());
    let px = p.data().chunks_exact(4).map(|c| u32::from_le_bytes([c[2], c[1], c[0], c[3]])).collect();
    Some(Bitmap { w, h, px, id, opaque: false })
}
fn exif_orientation(d: &[u8]) -> u8 {
    // Procura o marcador APP1/Exif nos primeiros segmentos.
    let mut i = 2;
    while i + 4 < d.len() && d[i] == 0xff {
        let len = u16::from_be_bytes([d[i + 2], d[i + 3]]) as usize;
        if d[i + 1] == 0xe1 && d.get(i + 4..i + 10) == Some(b"Exif\0\0") {
            let t = &d[i + 10..(i + 2 + len).min(d.len())];
            let le = t.starts_with(b"II");
            let r16 = |o: usize| t.get(o..o + 2).map_or(0, |b| if le { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) });
            let r32 = |o: usize| t.get(o..o + 4).map_or(0, |b| if le { u32::from_le_bytes([b[0], b[1], b[2], b[3]]) } else { u32::from_be_bytes([b[0], b[1], b[2], b[3]]) });
            let o = r32(4) as usize;
            for k in 0..r16(o) as usize {
                let e = o + 2 + k * 12;
                if r16(e) == 0x112 {
                    return r16(e + 8) as u8;
                }
            }
            return 1;
        }
        if d[i + 1] == 0xda {
            break;
        }
        i += 2 + len;
    }
    1
}
fn exif_swapped(d: &[u8]) -> bool {
    exif_orientation(d) >= 5
}
fn decode(d: &[u8], w: u32, h: u32, id: u32) -> Option<Bitmap> {
    let r = image::ImageReader::new(std::io::Cursor::new(d)).with_guessed_format().ok()?;
    let jpg = r.format() == Some(image::ImageFormat::Jpeg);
    let mut i = r.decode().ok()?;
    if jpg {
        i = match exif_orientation(d) {
            2 => i.fliph(),
            3 => i.rotate180(),
            4 => i.flipv(),
            5 => i.rotate90().fliph(),
            6 => i.rotate90(),
            7 => i.rotate270().fliph(),
            8 => i.rotate270(),
            _ => i,
        };
    }
    let (iw, ih) = (i.width(), i.height());
    let opaque = !i.color().has_alpha();
    // Converte já no formato final, liberando o decodificado por linha lógica.
    let px: Vec<u32> = match &i {
        image::DynamicImage::ImageRgb8(b) => b.as_raw().chunks_exact(3).map(|c| 0xff000000 | (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32).collect(),
        _ => i
            .to_rgba8()
            .as_raw()
            .chunks_exact(4)
            .map(|c| super::raster::premul(crate::css::color::Rgba { r: c[0], g: c[1], b: c[2], a: c[3] }))
            .collect(),
    };
    drop(i);
    if (iw, ih) == (w, h) {
        return Some(Bitmap { w, h, px, id, opaque });
    }
    Some(Bitmap { w, h, px: resize(&px, iw as usize, ih as usize, w as usize, h as usize), id, opaque })
}
/// Redução por área (média ponderada), em duas passadas de ponto fixo.
pub fn resize(s: &[u32], sw: usize, sh: usize, w: usize, h: usize) -> Vec<u32> {
    let axis = |n: usize, m: usize| -> Vec<(usize, Vec<u16>)> {
        let k = n as f32 / m as f32;
        (0..m)
            .map(|i| {
                let (a, b) = if k > 1.0 { (i as f32 * k, (i + 1) as f32 * k) } else { let c = (i as f32 + 0.5) * k; (c - 0.5, c + 0.5) };
                let (a, b) = (a.max(0.0), b.min(n as f32));
                let (i0, i1) = (a.floor() as usize, (b.ceil() as usize).min(n).max(a.floor() as usize + 1));
                let mut v: Vec<f32> = (i0..i1).map(|j| ((j as f32 + 1.0).min(b) - (j as f32).max(a)).max(0.0)).collect();
                let t: f32 = v.iter().sum::<f32>().max(1e-6);
                let mut q: Vec<u16> = v.iter_mut().map(|x| (*x / t * 256.0).round() as u16).collect();
                let d = 256 - q.iter().map(|x| *x as i32).sum::<i32>();
                let l = q.len() / 2;
                q[l] = (q[l] as i32 + d).max(0) as u16;
                (i0, q)
            })
            .collect()
    };
    let (ax, ay) = (axis(sw, w), axis(sh, h));
    let mut out = vec![0u32; w * h];
    let mut acc = vec![[0u32; 4]; w];
    for (y, (y0, wy)) in ay.iter().enumerate() {
        acc.fill([0; 4]);
        for (j, ky) in wy.iter().enumerate() {
            let row = &s[(y0 + j) * sw..(y0 + j + 1) * sw];
            for (a, (x0, wx)) in acc.iter_mut().zip(&ax) {
                let mut c = [0u32; 4];
                for (p, k) in row[*x0..*x0 + wx.len()].iter().zip(wx) {
                    let k = *k as u32;
                    c[0] += (p & 255) * k;
                    c[1] += (p >> 8 & 255) * k;
                    c[2] += (p >> 16 & 255) * k;
                    c[3] += (p >> 24) * k;
                }
                for (a, c) in a.iter_mut().zip(c) {
                    *a += (c >> 4) * *ky as u32;
                }
            }
        }
        for (o, a) in out[y * w..].iter_mut().zip(&acc) {
            let f = |v: u32| ((v + 2048) >> 12).min(255);
            *o = f(a[3]) << 24 | f(a[2]) << 16 | f(a[1]) << 8 | f(a[0]);
        }
    }
    out
}
