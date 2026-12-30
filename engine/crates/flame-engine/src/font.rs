//! Fontes: casamento via fontconfig, moldagem por palavra com cache e máscaras
//! de glifo. Arquivos são mapeados (`mmap`), então as páginas são
//! compartilhadas com todos os processos que usam a mesma fonte.

use crate::atom::{Atom, Fx, FxMap};
use crate::css::sheet::FontFace;
use std::ffi::{c_char, c_int, CStr, CString};
use std::hash::Hasher;
use std::rc::Rc;
use swash::scale::{Render, ScaleContext, Source, StrikeWith};
use swash::shape::{Direction, ShapeContext};
use swash::text::Script;
use swash::{FontRef, NormalizedCoord};

mod fc {
    use super::*;
    pub enum Pat {}
    pub enum CharSet {}
    #[repr(C)]
    pub struct FontSet {
        pub nfont: c_int,
        pub sfont: c_int,
        pub fonts: *mut *mut Pat,
    }
    #[link(name = "fontconfig")]
    extern "C" {
        pub fn FcInit() -> c_int;
        pub fn FcPatternCreate() -> *mut Pat;
        pub fn FcPatternDestroy(p: *mut Pat);
        pub fn FcPatternAddString(p: *mut Pat, k: *const c_char, v: *const u8) -> c_int;
        pub fn FcPatternAddInteger(p: *mut Pat, k: *const c_char, v: c_int) -> c_int;
        pub fn FcPatternAddBool(p: *mut Pat, k: *const c_char, v: c_int) -> c_int;
        pub fn FcConfigSubstitute(c: *mut u8, p: *mut Pat, k: c_int) -> c_int;
        pub fn FcDefaultSubstitute(p: *mut Pat);
        pub fn FcFontMatch(c: *mut u8, p: *mut Pat, r: *mut c_int) -> *mut Pat;
        pub fn FcFontSort(c: *mut u8, p: *mut Pat, trim: c_int, cs: *mut *mut CharSet, r: *mut c_int) -> *mut FontSet;
        pub fn FcPatternGetString(p: *mut Pat, k: *const c_char, n: c_int, s: *mut *mut u8) -> c_int;
        pub fn FcPatternGetInteger(p: *mut Pat, k: *const c_char, n: c_int, s: *mut c_int) -> c_int;
        pub fn FcPatternGetCharSet(p: *mut Pat, k: *const c_char, n: c_int, s: *mut *mut CharSet) -> c_int;
        pub fn FcCharSetHasChar(c: *const CharSet, u: u32) -> c_int;
    }
}

pub struct Face {
    data: &'static [u8],
    offset: u32,
    key: swash::CacheKey,
    coords: Vec<NormalizedCoord>,
    bold: bool,
    italic: bool,
    /// Métricas por em.
    pub asc: f32,
    pub desc: f32,
    pub gap: f32,
    pub under: (f32, f32),
    pub strike: (f32, f32),
    pub xh: f32,
}
impl Face {
    fn font(&self) -> FontRef<'static> {
        FontRef { data: self.data, offset: self.offset, key: self.key }
    }
    fn has(&self, c: char) -> bool {
        self.font().charmap().map(c) != 0
    }
}
#[derive(Clone, Copy, Debug)]
pub struct Glyph {
    pub id: u16,
    pub face: u16,
    /// Posição relativa ao início da palavra.
    pub x: f32,
    pub y: f32,
    pub adv: f32,
    /// Byte inicial do cluster dentro da palavra.
    pub at: u16,
}
pub struct Shaped {
    pub text: Box<str>,
    pub glyphs: Box<[Glyph]>,
    pub w: f32,
    pub font: u32,
    /// Tamanho usado na moldagem (versaletes reduzem).
    pub size: f32,
    /// Hash do conteúdo, para comparar tiles sem olhar glifos.
    pub h: u64,
}
impl Shaped {
    /// Largura até o byte `at`.
    pub fn x_at(&self, at: usize) -> f32 {
        self.glyphs.iter().find(|g| g.at as usize >= at).map_or(self.w, |g| g.x)
    }
}
#[derive(Clone, PartialEq)]
struct Spec {
    family: Rc<[Atom]>,
    size: f32,
    weight: u16,
    italic: bool,
    letter: f32,
    small: bool,
}
struct Inst {
    spec: Spec,
    /// Faces na ordem de preferência; `u16::MAX` = web font não carregada.
    faces: Vec<u16>,
    webs: Vec<usize>,
    pub asc: f32,
    pub desc: f32,
    pub gap: f32,
    fallback: Option<Rc<Vec<Sorted>>>,
}
struct Sorted {
    path: CString,
    index: c_int,
    cs: *const fc::CharSet,
}
#[derive(Clone, Copy, PartialEq)]
pub enum WebState {
    Idle,
    Loading,
    Ready(u16),
    Failed,
}
pub struct Web {
    pub face: FontFace,
    pub state: WebState,
}
#[derive(Clone)]
pub enum Mask {
    Alpha { x: i32, y: i32, w: u32, h: u32, data: Rc<[u8]> },
    /// BGRA pré-multiplicado
    Color { x: i32, y: i32, w: u32, h: u32, data: Rc<[u8]> },
    Empty,
}

pub struct Fonts {
    pub faces: Vec<Face>,
    files: FxMap<(Vec<u8>, i32, u16, bool), u16>,
    insts: Vec<Inst>,
    words: FxMap<u64, Rc<Shaped>>,
    sys: FxMap<(Atom, u16, bool), Option<u16>>,
    sorts: FxMap<(u16, bool, bool), Rc<Vec<Sorted>>>,
    masks: FxMap<(u16, u16, u32, u8), Mask>,
    mask_bytes: usize,
    pub web: Vec<Web>,
    /// Web fonts pedidas pelo layout e ainda não baixadas.
    pub wanted: Vec<usize>,
    shaper: ShapeContext,
    scaler: ScaleContext,
}

fn mmap(path: &CStr) -> Option<&'static [u8]> {
    unsafe {
        let fd = libc::open(path.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC);
        if fd < 0 {
            return None;
        }
        let mut st: libc::stat = std::mem::zeroed();
        let ok = libc::fstat(fd, &mut st) == 0 && st.st_size > 0;
        let p = if ok {
            libc::mmap(std::ptr::null_mut(), st.st_size as usize, libc::PROT_READ, libc::MAP_PRIVATE, fd, 0)
        } else {
            libc::MAP_FAILED
        };
        libc::close(fd);
        if p == libc::MAP_FAILED {
            return None;
        }
        Some(std::slice::from_raw_parts(p as *const u8, st.st_size as usize))
    }
}
fn fc_weight(w: u16) -> c_int {
    // OpenType → fontconfig
    const T: [(u16, c_int); 10] =
        [(100, 0), (200, 40), (300, 50), (350, 55), (400, 80), (500, 100), (600, 180), (700, 200), (800, 205), (900, 210)];
    T.iter().min_by_key(|x| x.0.abs_diff(w)).unwrap().1
}
fn from_fc_weight(w: c_int) -> u16 {
    match w {
        ..=20 => 100,
        21..=45 => 200,
        46..=60 => 300,
        61..=90 => 400,
        91..=140 => 500,
        141..=190 => 600,
        191..=202 => 700,
        203..=207 => 800,
        _ => 900,
    }
}
fn is_emoji(c: char) -> bool {
    matches!(c as u32, 0x1F000..=0x1FAFF | 0x2600..=0x27BF | 0x2B00..=0x2BFF | 0x231A..=0x23FF)
}
fn emoji_default(c: char) -> bool {
    matches!(c as u32, 0x1F300..=0x1FAFF | 0x1F1E6..=0x1F1FF | 0x1F004 | 0x1F0CF | 0x231A..=0x231B | 0x23E9..=0x23EC | 0x23F0 | 0x23F3
        | 0x25FD..=0x25FE | 0x2614..=0x2615 | 0x2648..=0x2653 | 0x267F | 0x2693 | 0x26A1 | 0x26AA..=0x26AB | 0x26BD..=0x26BE
        | 0x26C4..=0x26C5 | 0x26CE | 0x26D4 | 0x26EA | 0x26F2..=0x26F3 | 0x26F5 | 0x26FA | 0x26FD | 0x2705 | 0x270A..=0x270B | 0x2728
        | 0x274C | 0x274E | 0x2753..=0x2755 | 0x2757 | 0x2795..=0x2797 | 0x27B0 | 0x27BF | 0x2B1B..=0x2B1C | 0x2B50 | 0x2B55)
}
fn script_of(c: char) -> Script {
    use swash::text::Codepoint;
    c.script()
}

impl Default for Fonts {
    fn default() -> Self {
        Self::new()
    }
}

impl Fonts {
    pub fn new() -> Self {
        unsafe {
            fc::FcInit();
        }
        Self {
            faces: vec![],
            files: FxMap::default(),
            insts: vec![],
            words: FxMap::default(),
            sys: FxMap::default(),
            sorts: FxMap::default(),
            masks: FxMap::default(),
            mask_bytes: 0,
            web: vec![],
            wanted: vec![],
            shaper: ShapeContext::new(),
            scaler: ScaleContext::new(),
        }
    }
    /// Aquece as faces genéricas no zygote: as abas herdam por COW.
    pub fn preheat(&mut self) {
        for f in ["sans-serif", "serif", "monospace", "system-ui", "arial"] {
            for w in [400, 700] {
                let k = self.inst(&Rc::from([Atom::new(f)]), 16.0, w, false, 0.0, false);
                self.shape(k, "The");
                self.sorted(w, false, f == "monospace");
            }
        }
        self.emoji();
    }
    fn add_face(&mut self, data: &'static [u8], index: usize, weight: u16, bold: bool, italic: bool) -> Option<u16> {
        let f = FontRef::from_index(data, index)?;
        let mut coords = vec![];
        let mut bold = bold;
        if let Some(v) = f.variations().find_by_tag(swash::tag_from_bytes(b"wght")) {
            let w = (weight as f32).clamp(v.min_value(), v.max_value());
            coords = f.variations().normalized_coords([(swash::tag_from_bytes(b"wght"), w)]).collect();
            bold = false;
        }
        let m = f.metrics(&coords);
        let u = m.units_per_em as f32;
        self.faces.push(Face {
            data,
            offset: f.offset,
            key: f.key,
            coords,
            bold,
            italic,
            asc: m.ascent / u,
            desc: m.descent / u,
            gap: m.leading / u,
            under: (m.underline_offset / u, m.stroke_size / u),
            strike: (m.strikeout_offset / u, m.stroke_size / u),
            xh: if m.x_height > 0.0 { m.x_height / u } else { 0.5 },
        });
        Some((self.faces.len() - 1) as u16)
    }
    fn file(&mut self, path: &CStr, index: c_int, weight: u16, got: u16, italic: bool, got_italic: bool) -> Option<u16> {
        let k = (path.to_bytes().to_vec(), index, weight, italic);
        if let Some(&f) = self.files.get(&k) {
            return Some(f);
        }
        let d = mmap(path)?;
        let f = self.add_face(d, (index & 0xffff) as usize, weight, weight >= 600 && got < 600, italic && !got_italic)?;
        self.files.insert(k, f);
        Some(f)
    }
    fn pattern(fam: &str, weight: u16, italic: bool) -> *mut fc::Pat {
        unsafe {
            let p = fc::FcPatternCreate();
            if let Ok(c) = CString::new(fam) {
                fc::FcPatternAddString(p, c"family".as_ptr(), c.as_ptr() as *const u8);
            }
            fc::FcPatternAddInteger(p, c"weight".as_ptr(), fc_weight(weight));
            fc::FcPatternAddInteger(p, c"slant".as_ptr(), if italic { 100 } else { 0 });
            fc::FcPatternAddBool(p, c"scalable".as_ptr(), 1);
            fc::FcConfigSubstitute(std::ptr::null_mut(), p, 0);
            fc::FcDefaultSubstitute(p);
            p
        }
    }
    fn system(&mut self, fam: Atom, weight: u16, italic: bool) -> Option<u16> {
        if let Some(r) = self.sys.get(&(fam, weight, italic)) {
            return *r;
        }
        let r = self.system_uncached(fam.s(), weight, italic);
        self.sys.insert((fam, weight, italic), r);
        r
    }
    fn system_uncached(&mut self, fam: &str, weight: u16, italic: bool) -> Option<u16> {
        let (q, generic) = match fam {
            "sans-serif" | "system-ui" | "ui-sans-serif" | "-apple-system" | "blinkmacsystemfont" | "ui-rounded" => ("sans-serif", true),
            "serif" | "ui-serif" => ("serif", true),
            "monospace" | "ui-monospace" => ("monospace", true),
            "cursive" => ("cursive", true),
            "fantasy" => ("fantasy", true),
            "emoji" => ("emoji", true),
            f => (f, false),
        };
        unsafe {
            let p = Self::pattern(q, weight, italic);
            let mut r = 0;
            let m = fc::FcFontMatch(std::ptr::null_mut(), p, &mut r);
            fc::FcPatternDestroy(p);
            if m.is_null() {
                return None;
            }
            let mut ok = generic;
            // Só aceita se a família é a pedida ou um equivalente métrico;
            // senão a lista `font-family` deve seguir para o próximo nome.
            let mut n = 0;
            let mut s = std::ptr::null_mut();
            while !ok && fc::FcPatternGetString(m, c"family".as_ptr(), n, &mut s) == 0 {
                let g = CStr::from_ptr(s as *const c_char).to_string_lossy().to_lowercase();
                ok = g == q
                    || matches!(
                        (q, g.as_str()),
                        ("arial" | "helvetica" | "arimo", "liberation sans" | "arimo")
                            | ("times" | "times new roman", "liberation serif" | "tinos")
                            | ("courier" | "courier new", "liberation mono" | "cousine")
                            | ("calibri", "carlito")
                            | ("cambria", "caladea")
                    );
                n += 1;
            }
            let out = if ok { self.from_pattern(m, weight, italic) } else { None };
            fc::FcPatternDestroy(m);
            out
        }
    }
    unsafe fn from_pattern(&mut self, m: *mut fc::Pat, weight: u16, italic: bool) -> Option<u16> {
        let mut s = std::ptr::null_mut();
        if fc::FcPatternGetString(m, c"file".as_ptr(), 0, &mut s) != 0 {
            return None;
        }
        let path = CStr::from_ptr(s as *const c_char).to_owned();
        let (mut idx, mut gw, mut gs) = (0, 80, 0);
        fc::FcPatternGetInteger(m, c"index".as_ptr(), 0, &mut idx);
        fc::FcPatternGetInteger(m, c"weight".as_ptr(), 0, &mut gw);
        fc::FcPatternGetInteger(m, c"slant".as_ptr(), 0, &mut gs);
        self.file(&path, idx, weight, from_fc_weight(gw), italic, gs > 0)
    }
    fn emoji(&mut self) -> Option<u16> {
        self.system(Atom::new("emoji"), 400, false)
    }
    fn sorted(&mut self, weight: u16, italic: bool, mono: bool) -> Rc<Vec<Sorted>> {
        let w = if weight >= 600 { 700 } else { 400 };
        if let Some(s) = self.sorts.get(&(w, italic, mono)) {
            return s.clone();
        }
        let mut v = vec![];
        unsafe {
            let p = Self::pattern(if mono { "monospace" } else { "sans-serif" }, w, italic);
            let mut r = 0;
            let fs = fc::FcFontSort(std::ptr::null_mut(), p, 1, std::ptr::null_mut(), &mut r);
            if !fs.is_null() {
                for i in 0..(*fs).nfont as usize {
                    let q = *(*fs).fonts.add(i);
                    let mut s = std::ptr::null_mut();
                    let mut cs = std::ptr::null_mut();
                    let mut idx = 0;
                    if fc::FcPatternGetString(q, c"file".as_ptr(), 0, &mut s) == 0 && fc::FcPatternGetCharSet(q, c"charset".as_ptr(), 0, &mut cs) == 0 {
                        fc::FcPatternGetInteger(q, c"index".as_ptr(), 0, &mut idx);
                        v.push(Sorted { path: CStr::from_ptr(s as *const c_char).to_owned(), index: idx, cs });
                    }
                }
            }
            // `fs` e o padrão vivem até o fim do processo: os charsets apontam para eles.
        }
        let v = Rc::new(v);
        self.sorts.insert((w, italic, mono), v.clone());
        v
    }

    // ---- web fonts ----

    pub fn set_web(&mut self, faces: Vec<FontFace>) {
        let mut old = std::mem::take(&mut self.web);
        for f in faces {
            let st = old
                .iter_mut()
                .find(|w| w.face.family == f.family && w.face.weight == f.weight && w.face.italic == f.italic && w.face.srcs == f.srcs && w.face.ranges == f.ranges)
                .map_or(WebState::Idle, |w| w.state);
            self.web.push(Web { face: f, state: st });
        }
        self.reset();
    }
    /// Esquece as resoluções de família (web font nova disponível).
    pub fn reset(&mut self) {
        for i in &mut self.insts {
            i.faces.clear();
            i.asc = f32::NAN;
        }
        self.words.clear();
        self.wanted.clear();
    }
    pub fn load_web(&mut self, i: usize, data: Option<&[u8]>) -> bool {
        let sf = data.and_then(|d| match d.get(..4)? {
            b"wOF2" => wuff::decompress_woff2(d).ok(),
            b"wOFF" => wuff::decompress_woff1(d).ok(),
            b"\0\x01\0\0" | b"OTTO" | b"true" | b"ttcf" => Some(d.to_vec()),
            _ => None,
        });
        let Some(w) = self.web.get(i) else { return false };
        let (lo, hi) = w.face.weight;
        let it = w.face.italic;
        let ok = sf.and_then(|v| {
            let d: &'static [u8] = Box::leak(v.into_boxed_slice());
            // Valida antes de usar: fonte da rede é entrada hostil.
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| FontRef::from_index(d, 0).map(|f| f.charmap().map('a'))));
            r.ok().flatten()?;
            self.add_face(d, 0, 400.clamp(lo, hi.max(lo)), false, false)
        });
        let _ = it;
        self.web[i].state = ok.map_or(WebState::Failed, WebState::Ready);
        self.reset();
        ok.is_some()
    }

    // ---- instâncias ----

    pub fn inst(&mut self, family: &Rc<[Atom]>, size: f32, weight: u16, italic: bool, letter: f32, small: bool) -> u32 {
        if let Some(i) = self.insts.iter().position(|i| {
            i.spec.size == size
                && i.spec.weight == weight
                && i.spec.italic == italic
                && i.spec.letter == letter
                && i.spec.small == small
                && (Rc::ptr_eq(&i.spec.family, family) || i.spec.family == *family)
        }) {
            if self.insts[i].faces.is_empty() {
                self.fill(i);
            }
            return i as u32;
        }
        self.insts.push(Inst {
            spec: Spec { family: family.clone(), size, weight, italic, letter, small },
            faces: vec![],
            webs: vec![],
            asc: 0.0,
            desc: 0.0,
            gap: 0.0,
            fallback: None,
        });
        let i = self.insts.len() - 1;
        self.fill(i);
        i as u32
    }
    pub fn of(&mut self, s: &crate::css::style::Style) -> u32 {
        let i = &s.i;
        self.inst(&i.family, i.size, i.weight, i.italic, i.letter, i.small_caps)
    }
    fn fill(&mut self, k: usize) {
        let sp = self.insts[k].spec.clone();
        let mut faces = vec![];
        let mut webs = vec![];
        let mut first = None;
        for fam in sp.family.iter() {
            if self.web.iter().any(|w| w.face.family == fam.s()) {
                // Melhor peso/estilo por família; várias faces com unicode-range.
                let score = |f: &FontFace| {
                    let (a, b) = f.weight;
                    let d = if sp.weight < a { a - sp.weight } else { sp.weight.saturating_sub(b) } as u32;
                    d * 2 + (f.italic != sp.italic) as u32 * 2000 + if sp.weight >= 600 && b < 600 { 300 } else { 0 }
                };
                let best = self.web.iter().filter(|w| w.face.family == fam.s() && w.state != WebState::Failed).map(|w| score(&w.face)).min();
                let ids: Vec<usize> = (0..self.web.len())
                    .filter(|&i| self.web[i].face.family == fam.s() && self.web[i].state != WebState::Failed && Some(score(&self.web[i].face)) == best)
                    .collect();
                for &i in ids.iter().rev() {
                    webs.push(i);
                    if let WebState::Ready(f) = self.web[i].state {
                        let f = self.variant(f, &sp, i);
                        faces.push(f);
                        first = first.or(Some(f));
                    } else if self.web[i].face.srcs.iter().all(|s| s.1) {
                        // só local()
                        let names: Vec<String> = self.web[i].face.srcs.iter().map(|s| s.0.to_ascii_lowercase()).collect();
                        self.web[i].state = WebState::Failed;
                        for n in names {
                            if let Some(f) = self.system(Atom::new(&n), sp.weight, sp.italic) {
                                self.web[i].state = WebState::Ready(f);
                                faces.push(f);
                                break;
                            }
                        }
                    }
                }
                continue;
            }
            if let Some(f) = self.system(*fam, sp.weight, sp.italic) {
                faces.push(f);
                first = first.or(Some(f));
            }
        }
        if let Some(f) = self.system(Atom::new("sans-serif"), sp.weight, sp.italic) {
            faces.push(f);
            first = first.or(Some(f));
        }
        let (a, d, g) = first.map_or((0.9, 0.2, 0.0), |f| {
            let f = &self.faces[f as usize];
            (f.asc, f.desc, f.gap)
        });
        let i = &mut self.insts[k];
        i.asc = (a * sp.size).round();
        i.desc = (d * sp.size).round();
        i.gap = g * sp.size;
        i.faces = faces;
        i.webs = webs;
    }
    /// Face de web font com o peso pedido (variável) ou negrito/itálico sintéticos.
    fn variant(&mut self, f: u16, sp: &Spec, web: usize) -> u16 {
        let (lo, hi) = self.web[web].face.weight;
        let w = sp.weight.clamp(lo, hi.max(lo));
        let bold = sp.weight >= 600 && hi < 600;
        let italic = sp.italic && !self.web[web].face.italic;
        let k = (format!("web:{f}").into_bytes(), 0, w + bold as u16, italic);
        if let Some(&x) = self.files.get(&k) {
            return x;
        }
        let d = self.faces[f as usize].data;
        let r = self.add_face(d, 0, w, bold, italic).unwrap_or(f);
        self.files.insert(k, r);
        r
    }
    /// (ascendente, descendente, entrelinha) em px.
    pub fn metrics(&self, k: u32) -> (f32, f32, f32) {
        let i = &self.insts[k as usize];
        (i.asc, i.desc, i.gap)
    }
    pub fn primary(&self, k: u32) -> &Face {
        let i = &self.insts[k as usize];
        &self.faces[i.faces.first().copied().unwrap_or(0) as usize]
    }
    pub fn size(&self, k: u32) -> f32 {
        self.insts[k as usize].spec.size
    }
    pub fn x_height(&self, k: u32) -> f32 {
        self.primary(k).xh * self.size(k)
    }
    fn face_for(&mut self, k: u32, c: char, next: Option<char>) -> u16 {
        let emoji = next == Some('\u{fe0f}') || emoji_default(c) && next != Some('\u{fe0e}');
        if emoji {
            if let Some(e) = self.emoji() {
                if self.faces[e as usize].has(c) {
                    return e;
                }
            }
        }
        for j in 0..self.insts[k as usize].webs.len() {
            let i = self.insts[k as usize].webs[j];
            let w = &self.web[i];
            if w.state == WebState::Idle && (w.face.ranges.is_empty() || w.face.ranges.iter().any(|r| (r.0..=r.1).contains(&(c as u32)))) && !self.wanted.contains(&i) {
                self.wanted.push(i);
            }
        }
        let i = &self.insts[k as usize];
        for &f in &i.faces {
            if self.faces[f as usize].has(c) {
                return f;
            }
        }
        if c.is_whitespace() || c.is_control() {
            return i.faces.first().copied().unwrap_or(0);
        }
        let (w, it) = (i.spec.weight, i.spec.italic);
        let mono = i.spec.family.iter().any(|f| f.s().contains("mono"));
        let l = match &i.fallback {
            Some(l) => l.clone(),
            None => {
                let l = self.sorted(w, it, mono);
                self.insts[k as usize].fallback = Some(l.clone());
                l
            }
        };
        for s in l.iter() {
            if unsafe { fc::FcCharSetHasChar(s.cs, c as u32) } != 0 {
                if let Some(f) = self.file(&s.path, s.index, w, w, it, it) {
                    return f;
                }
            }
        }
        if is_emoji(c) {
            if let Some(e) = self.emoji() {
                return e;
            }
        }
        self.insts[k as usize].faces.first().copied().unwrap_or(0)
    }
    /// Molda uma palavra (sem quebras internas), com cache.
    pub fn shape(&mut self, k: u32, s: &str) -> Rc<Shaped> {
        let mut h = Fx::default();
        h.add(k as u64);
        h.write(s.as_bytes());
        let key = h.finish();
        if let Some(w) = self.words.get(&key) {
            if w.font == k && &*w.text == s {
                return w.clone();
            }
        }
        if self.words.len() > 24_000 {
            self.words.clear();
        }
        let r = Rc::new(Shaped { h: key, ..self.shape_uncached(k, s) });
        self.words.insert(key, r.clone());
        r
    }
    fn shape_uncached(&mut self, k: u32, s: &str) -> Shaped {
        let sp = self.insts[k as usize].spec.clone();
        let up;
        let src = s;
        let mut size = sp.size;
        let s: &str = if sp.small && s.chars().any(|c| c.is_lowercase()) {
            // Versalete sintético: maiúsculas a 80%.
            up = s.to_uppercase();
            size *= 0.8;
            &up
        } else {
            s
        };
        let mut glyphs: Vec<Glyph> = Vec::with_capacity(s.len());
        let mut x = 0.0;
        // Trechos com a mesma face e o mesmo script.
        let mut runs: Vec<(usize, usize, u16, Script)> = vec![];
        let mut it = s.char_indices().peekable();
        while let Some((i, c)) = it.next() {
            let e = i + c.len_utf8();
            let join = matches!(c, '\u{200d}' | '\u{fe0f}' | '\u{fe0e}' | '\u{1f3fb}'..='\u{1f3ff}' | '\u{300}'..='\u{36f}' | '\u{20e3}');
            let sc = script_of(c);
            if let Some(r) = runs.last_mut() {
                if join || matches!(sc, Script::Common | Script::Inherited) && c.is_ascii() && self.faces[r.2 as usize].has(c) && !is_emoji(c) {
                    r.1 = e;
                    continue;
                }
            }
            let f = self.face_for(k, c, it.peek().map(|x| x.1));
            match runs.last_mut() {
                Some(r) if r.2 == f && (r.3 == sc || matches!(sc, Script::Common | Script::Inherited) || matches!(r.3, Script::Common)) => {
                    r.1 = e;
                    if matches!(r.3, Script::Common) {
                        r.3 = sc;
                    }
                }
                _ => runs.push((i, e, f, sc)),
            }
        }
        for (a, b, f, sc) in runs {
            let face = &self.faces[f as usize];
            let rtl = matches!(sc, Script::Arabic | Script::Hebrew | Script::Syriac | Script::Thaana | Script::Nko);
            let mut sh = self
                .shaper
                .builder(face.font())
                .script(if matches!(sc, Script::Common | Script::Inherited | Script::Unknown) { Script::Latin } else { sc })
                .direction(if rtl { Direction::RightToLeft } else { Direction::LeftToRight })
                .size(size)
                .normalized_coords(&face.coords)
                .build();
            sh.add_str(&s[a..b]);
            let ls = sp.letter;
            sh.shape_with(|c| {
                let at = (a + c.source.start as usize).min(65535) as u16;
                let n = c.glyphs.len();
                for (i, g) in c.glyphs.iter().enumerate() {
                    let adv = g.advance + if i + 1 == n { ls } else { 0.0 };
                    glyphs.push(Glyph { id: g.id, face: f, x: x + g.x, y: g.y, adv, at });
                    x += adv;
                }
            });
        }
        Shaped { text: src.into(), glyphs: glyphs.into(), w: x, font: k, size, h: 0 }
    }

    /// Máscara do glifo no tamanho e subpixel (quartos de px) dados.
    pub fn mask(&mut self, face: u16, id: u16, size: f32, sub: u8) -> Mask {
        let k = (face, id, size.to_bits(), sub);
        if let Some(m) = self.masks.get(&k) {
            return m.clone();
        }
        if self.mask_bytes > 3 << 20 {
            self.masks.clear();
            self.mask_bytes = 0;
        }
        let f = &self.faces[face as usize];
        let mut sc = self.scaler.builder(f.font()).size(size).hint(false).normalized_coords(&f.coords).build();
        let src = [Source::ColorOutline(0), Source::ColorBitmap(StrikeWith::BestFit), Source::Outline];
        let mut r = Render::new(&src);
        r.offset(swash::zeno::Vector::new(sub as f32 / 4.0, 0.0));
        if f.bold {
            r.embolden(size / 36.0);
        }
        if f.italic {
            r.transform(Some(swash::zeno::Transform::skew(swash::zeno::Angle::from_degrees(12.0), swash::zeno::Angle::ZERO)));
        }
        let m = match r.render(&mut sc, id) {
            Some(i) if i.placement.width > 0 && i.placement.height > 0 => {
                let p = i.placement;
                self.mask_bytes += i.data.len();
                match i.content {
                    swash::scale::image::Content::Color => {
                        let mut d = i.data;
                        for q in d.chunks_exact_mut(4) {
                            let a = q[3] as u32;
                            let m = |v: u8| ((v as u32 * a + 127) / 255) as u8;
                            (q[0], q[1], q[2]) = (m(q[2]), m(q[1]), m(q[0]));
                        }
                        Mask::Color { x: p.left, y: -p.top, w: p.width, h: p.height, data: d.into() }
                    }
                    _ => Mask::Alpha { x: p.left, y: -p.top, w: p.width, h: p.height, data: i.data.into() },
                }
            }
            _ => Mask::Empty,
        };
        self.masks.insert(k, m.clone());
        m
    }
    /// Contorno do glifo para texto sob transformação ou muito grande.
    pub fn outline(&mut self, face: u16, id: u16, size: f32) -> Option<tiny_skia::Path> {
        let f = &self.faces[face as usize];
        let mut sc = self.scaler.builder(f.font()).size(size).hint(false).normalized_coords(&f.coords).build();
        let mut o = sc.scale_outline(id)?;
        if f.bold {
            o.embolden(size / 36.0, size / 36.0);
        }
        let mut pb = tiny_skia::PathBuilder::new();
        use swash::zeno::{Command, PathData};
        for c in o.path().commands() {
            match c {
                Command::MoveTo(p) => pb.move_to(p.x, -p.y),
                Command::LineTo(p) => pb.line_to(p.x, -p.y),
                Command::QuadTo(a, p) => pb.quad_to(a.x, -a.y, p.x, -p.y),
                Command::CurveTo(a, b, p) => pb.cubic_to(a.x, -a.y, b.x, -b.y, p.x, -p.y),
                Command::Close => pb.close(),
            }
        }
        pb.finish()
    }
    pub fn mem(&self) -> (usize, usize) {
        (self.words.len(), self.mask_bytes)
    }
}
