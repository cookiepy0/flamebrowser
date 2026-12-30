//! Contexto de formatação inline: texto colapsado de todo o parágrafo, pontos
//! de quebra UAX #14, preenchimento guloso de linhas ao redor de floats e
//! fragmentos aninhados por linha.

use super::*;
use std::borrow::Cow;

struct Bx {
    id: BoxId,
    st: Rc<Style>,
    inst: u32,
    asc: f32,
    desc: f32,
    /// Extensões com meia-entrelinha.
    la: f32,
    ld: f32,
    /// Deslocamento da linha de base em relação à raiz (positivo = abaixo).
    shift: f32,
    m: [f32; 4],
    bp: [f32; 4],
}
enum It {
    Open(u32),
    Close(u32),
    Word { sh: Rc<Shaped>, node: NodeId, at: u32, bx: u32, shy: bool },
    Space { w: f32, bx: u32, keep: bool, tab: bool },
    Atom { k: BoxId, bx: u32, f: Option<Rc<Frag>>, m: [f32; 4], img: Option<Rc<str>> },
    Float(BoxId, bool),
    Oof(BoxId),
    Br(u32),
    Wbr,
    Block(BoxId),
}
struct Items {
    it: Vec<It>,
    /// Quebra permitida depois do item.
    brk: Vec<bool>,
    lvl: Vec<u8>,
    bx: Vec<Bx>,
    bidi: bool,
}
enum P {
    Text { a: u32, b: u32, node: NodeId, src: u32, bx: u32 },
    I(It, u32),
}
struct Col {
    txt: String,
    p: Vec<P>,
    bx: Vec<Bx>,
    /// Espaço colapsável pendente: evita dois seguidos.
    sp: bool,
}

fn transform<'t>(s: &'t str, t: Transform, start: bool) -> Cow<'t, str> {
    match t {
        Transform::None => Cow::Borrowed(s),
        Transform::Upper => Cow::Owned(s.to_uppercase()),
        Transform::Lower => Cow::Owned(s.to_lowercase()),
        Transform::Cap => {
            let mut o = String::with_capacity(s.len());
            let mut w = start;
            for c in s.chars() {
                if w && c.is_alphanumeric() {
                    o.extend(c.to_uppercase());
                    w = false;
                } else {
                    o.push(c);
                    if !c.is_alphanumeric() && c != '\'' && c != '’' {
                        w = true;
                    }
                }
            }
            Cow::Owned(o)
        }
        Transform::FullWidth => Cow::Owned(
            s.chars().map(|c| if ('!'..='~').contains(&c) { char::from_u32(c as u32 + 0xfee0).unwrap() } else { c }).collect(),
        ),
    }
}
fn rtl_char(c: char) -> bool {
    matches!(c as u32, 0x590..=0x8ff | 0x200f | 0x202b | 0x202e | 0x2067 | 0xfb1d..=0xfdff | 0xfe70..=0xfeff | 0x10800..=0x10fff | 0x1e800..=0x1efff)
}
/// Só há quebra depois de espaços: dispensa o algoritmo completo.
fn simple(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b' ' | b'.' | b',' | b':' | b';' | b'\'' | b'"' | b'_'))
}

impl<'a> Lay<'a> {
    fn mk_bx(&mut self, id: BoxId, st: Rc<Style>, w: f32, parent: Option<&Bx>, own: bool) -> Bx {
        let inst = self.f.of(&st);
        let (asc, desc, gap) = self.f.metrics(inst);
        let lh = match st.i.lh {
            LineHeight::Normal => asc + desc + gap,
            _ => st.line_height(),
        };
        let half = (lh - asc - desc) / 2.0;
        let (la, ld) = (asc + half, desc + half);
        let (mut m, bp) = if own { self.edges(&st, w) } else { ([0.0; 4], [0.0; 4]) };
        m[1] = or(m[1], 0.0);
        m[3] = or(m[3], 0.0);
        let shift = match parent {
            None => 0.0,
            Some(p) if own => p.shift + self.valign(&st, p, la, ld, lh),
            Some(p) => p.shift,
        };
        Bx { id, st, inst, asc, desc, la, ld, shift, m, bp }
    }
    fn valign(&self, st: &Style, p: &Bx, a: f32, d: f32, lh: f32) -> f32 {
        match &st.b.valign {
            VAlign::L(l) => -l.resolve(lh),
            VAlign::K(k) => match k {
                VAlignKw::Sub => p.st.i.size * 0.2,
                VAlignKw::Super => -p.st.i.size * 0.34,
                VAlignKw::TextTop => a - p.asc,
                VAlignKw::TextBottom => p.desc - d,
                VAlignKw::Middle => (a - d) / 2.0 - self.f.x_height(p.inst) / 2.0,
                _ => 0.0,
            },
        }
    }
    fn collect(&mut self, c: &mut Col, ks: Vec<K>, cur: u32, w: f32) {
        for k in ks {
            match k {
                K::Text(n, ow) => {
                    let bi = self.owner(c, ow, cur, w);
                    let d = self.d;
                    self.add_text(c, d.data(n), n, bi);
                }
                K::Gen(t, ow) => {
                    let bi = self.owner(c, ow, cur, w);
                    self.add_text(c, &t, 0, bi);
                }
                K::Br(_) => {
                    c.txt.push('\n');
                    c.p.push(P::I(It::Br(cur), c.txt.len() as u32));
                    c.sp = true;
                }
                K::Wbr => {
                    c.txt.push('\u{200b}');
                    c.p.push(P::I(It::Wbr, c.txt.len() as u32));
                }
                K::Img(u, ow) => {
                    c.txt.push('\u{fffc}');
                    c.p.push(P::I(It::Atom { k: ow, bx: cur, f: None, m: [0.0; 4], img: Some(u) }, c.txt.len() as u32));
                    c.sp = false;
                }
                K::Box(b) => {
                    let s = self.style(b);
                    let end = c.txt.len() as u32;
                    if s.out_of_flow() {
                        c.p.push(P::I(It::Oof(b), end));
                    } else if s.b.float != Float::None {
                        c.p.push(P::I(It::Float(b, false), end));
                    } else if is_block(s.b.display) {
                        c.txt.push('\n');
                        c.p.push(P::I(It::Block(b), c.txt.len() as u32));
                        c.sp = true;
                    } else if matches!(s.b.display, Display::Inline | Display::Ruby | Display::RubyText)
                        && !(b.p == Part::Main && Self::atomic(self.d, b.n))
                    {
                        let x = self.mk_bx(b, s, w, Some(&c.bx[cur as usize]), true);
                        c.bx.push(x);
                        let bi = c.bx.len() as u32 - 1;
                        c.p.push(P::I(It::Open(bi), end));
                        if self.depth < 400 {
                            self.depth += 1;
                            let kk = self.kids(b);
                            self.collect(c, kk, bi, w);
                            self.depth -= 1;
                        }
                        c.p.push(P::I(It::Close(bi), c.txt.len() as u32));
                    } else {
                        c.txt.push('\u{fffc}');
                        c.p.push(P::I(It::Atom { k: b, bx: cur, f: None, m: [0.0; 4], img: None }, c.txt.len() as u32));
                        c.sp = false;
                    }
                }
            }
        }
    }
    /// Caixa dona do texto; `display: contents` cria uma dona virtual.
    fn owner(&mut self, c: &mut Col, ow: BoxId, cur: u32, w: f32) -> u32 {
        if c.bx[cur as usize].id == ow {
            return cur;
        }
        if let Some(l) = c.bx.last() {
            if l.id == ow && c.bx.len() > 1 && l.bp == [0.0; 4] && l.shift == c.bx[cur as usize].shift {
                return c.bx.len() as u32 - 1;
            }
        }
        let st = self.style(ow);
        let x = self.mk_bx(ow, st, w, Some(&c.bx[cur as usize]), false);
        c.bx.push(x);
        c.bx.len() as u32 - 1
    }
    fn add_text(&mut self, c: &mut Col, s: &str, node: NodeId, bx: u32) {
        let b = &c.bx[bx as usize];
        let i = b.st.i.clone();
        let inst = b.inst;
        let start = c.sp || c.txt.is_empty() || c.txt.ends_with(|c: char| !c.is_alphanumeric());
        let t = transform(s, i.transform, start);
        let same = matches!(t, Cow::Borrowed(_));
        let scale = |p: usize| if same || t.is_empty() { p } else { (p * s.len() / t.len()).min(s.len()) };
        let spw = self.f.shape(inst, " ").w + i.word;
        let by = t.as_bytes();
        let (keep, nl) = match i.collapse {
            Collapse::Collapse => (false, false),
            Collapse::PreserveBreaks => (false, true),
            _ => (true, true),
        };
        let mut p = 0;
        while p < by.len() {
            let q = by[p];
            if matches!(q, b' ' | b'\t' | b'\n' | b'\r' | 0xc) {
                if keep {
                    match q {
                        b'\n' => {
                            c.txt.push('\n');
                            c.p.push(P::I(It::Br(bx), c.txt.len() as u32));
                        }
                        b'\r' => {}
                        _ => {
                            c.txt.push(' ');
                            let it = It::Space { w: if q == b'\t' { spw * i.tab } else { spw }, bx, keep: true, tab: q == b'\t' };
                            c.p.push(P::I(it, c.txt.len() as u32));
                        }
                    }
                    p += 1;
                    c.sp = false;
                    continue;
                }
                let st = p;
                while p < by.len() && matches!(by[p], b' ' | b'\t' | b'\n' | b'\r' | 0xc) {
                    p += 1;
                }
                if nl && by[st..p].contains(&b'\n') {
                    for _ in by[st..p].iter().filter(|x| **x == b'\n') {
                        c.txt.push('\n');
                        c.p.push(P::I(It::Br(bx), c.txt.len() as u32));
                    }
                    c.sp = true;
                } else if !c.sp {
                    c.txt.push(' ');
                    c.p.push(P::I(It::Space { w: spw, bx, keep: false, tab: false }, c.txt.len() as u32));
                    c.sp = true;
                }
                continue;
            }
            let st = p;
            while p < by.len() && !matches!(by[p], b' ' | b'\t' | b'\n' | b'\r' | 0xc) {
                p += 1;
            }
            let a = c.txt.len() as u32;
            c.txt.push_str(&t[st..p]);
            c.p.push(P::Text { a, b: c.txt.len() as u32, node, src: scale(st) as u32, bx });
            c.sp = false;
        }
    }
    fn items(&mut self, id: BoxId, ks: Vec<K>, s: &Rc<Style>, w: f32) -> Items {
        let root = self.mk_bx(id, s.clone(), w, None, false);
        let mut c = Col { txt: String::new(), p: vec![], bx: vec![root], sp: true };
        self.collect(&mut c, ks, 0, w);
        let mut br = vec![];
        let easy = simple(&c.txt);
        if !easy {
            br.extend(unicode_linebreak::linebreaks(&c.txt).map(|x| x.0 as u32));
        }
        let by = c.txt.as_bytes();
        let can = |at: u32| {
            if easy {
                at > 0 && by[at as usize - 1] == b' ' && by.get(at as usize).is_none_or(|b| *b != b' ')
            } else {
                br.binary_search(&at).is_ok()
            }
        };
        let bidi = s.i.rtl || !c.txt.is_ascii() && c.txt.chars().any(rtl_char);
        let levels = if bidi {
            let l = if s.i.rtl { unicode_bidi::Level::rtl() } else { unicode_bidi::Level::ltr() };
            unicode_bidi::BidiInfo::new(&c.txt, Some(l)).levels
        } else {
            vec![]
        };
        let lv = |at: u32| levels.get(at as usize).map_or(0, |l| l.number());
        let mut o = Items { it: Vec::with_capacity(c.p.len()), brk: Vec::with_capacity(c.p.len()), lvl: vec![], bx: vec![], bidi };
        for p in c.p {
            match p {
                P::Text { a, b, node, src, bx } => {
                    let inst = c.bx[bx as usize].inst;
                    let mut x = a;
                    let mut lo = if easy { 0 } else { br.partition_point(|v| *v <= a) };
                    while x < b {
                        let mut e = if easy { b } else { br.get(lo).copied().unwrap_or(b).min(b) };
                        lo += 1;
                        if bidi {
                            // Um trecho nunca mistura direções.
                            let l = lv(x);
                            let mut z = x + 1;
                            while z < e && (lv(z) == l || !c.txt.is_char_boundary(z as usize)) {
                                z += 1;
                            }
                            if z < e {
                                e = z;
                                lo -= 1;
                            }
                        }
                        // `at` do glifo tem 16 bits.
                        if e - x > 4000 {
                            e = x + 4000;
                            while !c.txt.is_char_boundary(e as usize) {
                                e -= 1;
                            }
                            lo = lo.saturating_sub(1);
                        }
                        let t = &c.txt[x as usize..e as usize];
                        let (t, shy) = match t.strip_suffix('\u{ad}') {
                            Some(t) => (t, true),
                            None => (t, false),
                        };
                        o.it.push(It::Word { sh: self.f.shape(inst, t), node, at: src + x - a, bx, shy });
                        o.brk.push(can(e));
                        if bidi {
                            o.lvl.push(lv(x));
                        }
                        x = e;
                    }
                }
                P::I(it, end) => {
                    let b = match &it {
                        It::Open(_) | It::Close(_) | It::Oof(_) | It::Float(..) => false,
                        It::Wbr => true,
                        _ => can(end),
                    };
                    if bidi {
                        o.lvl.push(match it {
                            It::Open(_) => lv(end),
                            It::Oof(_) | It::Float(..) => 0,
                            _ => lv(end.saturating_sub(1)),
                        });
                    }
                    o.it.push(it);
                    o.brk.push(b);
                }
            }
        }
        // Quebra antes de um átomo: a oportunidade fica no item anterior.
        o.bx = c.bx;
        o
    }
    pub(super) fn inline_intr(&mut self, ks: Vec<K>, s: &Rc<Style>) -> (f32, f32) {
        let t = self.items(BoxId { n: 0, p: Part::Anon }, ks, s, 0.0);
        let (mut mn, mut mx, mut unit, mut line) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
        let mut trail = 0.0;
        let mut fl = 0.0;
        unit += lp(&s.i.indent, 0.0);
        line += unit;
        for (i, it) in t.it.iter().enumerate() {
            let mut nw = s.i.nowrap;
            match it {
                It::Open(b) => {
                    let b = &t.bx[*b as usize];
                    let w = b.m[3] + b.bp[3];
                    unit += w;
                    line += w;
                }
                It::Close(b) => {
                    let b = &t.bx[*b as usize];
                    let w = b.m[1] + b.bp[1];
                    unit += w;
                    line += w;
                }
                It::Word { sh, bx, .. } => {
                    let i = &t.bx[*bx as usize].st.i;
                    nw = i.nowrap;
                    line += trail + sh.w;
                    trail = 0.0;
                    if i.break_ == WordBreak::BreakAll || i.break_ == WordBreak::BreakWord || i.ovwrap == OvWrap::Anywhere {
                        if !nw {
                            mn = mn.max(unit);
                            unit = sh.glyphs.iter().map(|g| g.adv).fold(0.0, f32::max);
                        } else {
                            unit += sh.w;
                        }
                    } else {
                        unit += sh.w;
                    }
                }
                It::Space { w, bx, keep, .. } => {
                    nw = t.bx[*bx as usize].st.i.nowrap;
                    if *keep {
                        line += *w;
                    } else {
                        trail += *w;
                    }
                    if nw {
                        unit += *w;
                    }
                }
                It::Atom { k, bx, img, .. } => {
                    nw = t.bx[*bx as usize].st.i.nowrap;
                    let (a, z) = match img {
                        Some(u) => self.urls.get(u).map_or((0.0, 0.0), |x| (x.0, x.0)),
                        None => self.contrib(*k),
                    };
                    line += trail + z;
                    trail = 0.0;
                    unit += a;
                }
                It::Float(k, _) => {
                    let (a, z) = self.contrib(*k);
                    mn = mn.max(a);
                    fl += z;
                }
                It::Oof(_) => {}
                It::Wbr => {}
                It::Br(_) => {
                    mx = mx.max(line);
                    mn = mn.max(unit);
                    line = 0.0;
                    unit = 0.0;
                    trail = 0.0;
                    continue;
                }
                It::Block(k) => {
                    let (a, z) = self.contrib(*k);
                    mn = mn.max(unit).max(a);
                    mx = mx.max(line).max(z);
                    line = 0.0;
                    unit = 0.0;
                    trail = 0.0;
                    continue;
                }
            }
            if t.brk[i] && !nw {
                mn = mn.max(unit);
                unit = 0.0;
            }
        }
        mx = mx.max(line) + fl;
        mn = mn.max(unit);
        (mn.min(mx).max(0.0), mx.max(0.0))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn inline(&mut self, id: BoxId, ks: Vec<K>, s: &Rc<Style>, cw: f32, ch: f32, fl: &mut Floats, ox: f32, oy: f32) -> In {
        let mut t = self.items(id, ks, s, cw);
        let mut r = In { empty: true, ..Default::default() };
        let mut y = 0.0f32;
        let mut i = 0;
        let mut open: Vec<u32> = vec![];
        let mut lines = 0u32;
        let mut late: Vec<usize> = vec![];
        let n = t.it.len();
        let clip = s.b.ellipsis && s.clips();
        let ind = lp(&s.i.indent, cw);
        let mut st = Strut::default();
        let est = t.bx[0].la + t.bx[0].ld;
        while i < n {
            // Bloco dentro de inline interrompe as linhas.
            if let It::Block(k) = t.it[i] {
                let c = self.style(k);
                let (m, _) = self.edges(&c, cw);
                let mt = self.top_strut(k, cw);
                let mut y0 = y + st.join(mt).sum();
                if c.b.clear != Clear::None {
                    y0 = y0.max(fl.clear(c.b.clear) - oy);
                }
                let cx = Cx::new(cw, ch);
                let (f, x) = if self.is_bfc(&c) || Self::atomic(self.d, k.n) {
                    let f = self.block(k, &cx, None);
                    let x = self.hpos(s, &m, f.w, cw);
                    (f, x)
                } else {
                    let bp = self.edges(&c, cw).1;
                    let w = self.width(k, &c, &cx, &m, &bp);
                    let x = self.hpos(s, &m, w, cw);
                    (self.block(k, &cx, Some((fl, ox + x, oy + y0))), x)
                };
                let (dx, dy) = self.relative(&c, cw, ch);
                self.lift(&f, x + dx, y0 + dy, &mut r.oof);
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
                    r.empty = false;
                }
                r.kids.push(Kid { x: x + dx, y: y0 + dy, f, fixed: false });
                i += 1;
                continue;
            }
            // Fim de linha com só fechamentos: descarta.
            let y1 = y + st.sum();
            let mut ly = y1;
            let (mut a, mut z) = fl.range(oy + ly, est, ox, ox + cw);
            let start = i;
            let mut w = if lines == 0 { ind } else { 0.0 };
            let mut cand: Option<usize> = None;
            let mut has = false; // conteúdo que ocupa a linha
            let mut solid = false;
            let mut end;
            let mut forced = false;
            let mut last_open = open.len();
            loop {
                if i >= n {
                    end = n;
                    break;
                }
                let avail = z - a;
                let nw;
                let mut add = 0.0;
                match &mut t.it[i] {
                    It::Open(b) => {
                        let b = &t.bx[*b as usize];
                        add = b.m[3] + b.bp[3];
                        nw = true;
                        solid |= add != 0.0;
                        last_open += 1;
                    }
                    It::Close(b) => {
                        let b = &t.bx[*b as usize];
                        add = b.m[1] + b.bp[1];
                        nw = true;
                        solid |= add != 0.0;
                        if cand == Some(i) && w + add <= avail + 0.01 {
                            cand = Some(i + 1);
                        }
                    }
                    It::Word { sh, bx, .. } => {
                        let q = &t.bx[*bx as usize].st.i;
                        nw = q.nowrap;
                        add = sh.w;
                        let any = q.break_ == WordBreak::BreakAll;
                        if w + add > avail + 0.02 && !nw && (any || cand.is_none() && (q.ovwrap != OvWrap::Normal || q.break_ == WordBreak::BreakWord)) {
                            if a > ox || z < ox + cw {
                                if !has {
                                    if let Some(ny) = fl.next(oy + ly) {
                                        ly = ny - oy;
                                        (a, z) = fl.range(oy + ly, est, ox, ox + cw);
                                        continue;
                                    }
                                }
                            }
                            // Corta a palavra no maior prefixo que cabe.
                            let room = avail - w;
                            let mut cut = 0;
                            for g in sh.glyphs.iter() {
                                if g.at > 0 && sh.x_at(g.at as usize) <= room {
                                    cut = cut.max(g.at as usize);
                                }
                            }
                            if cut == 0 && !has {
                                cut = sh.text.chars().next().map_or(0, |c| c.len_utf8());
                            }
                            if cut > 0 && cut < sh.text.len() && sh.text.is_char_boundary(cut) {
                                self.split(&mut t, i, cut);
                                i += 1;
                                end = i;
                                has = true;
                                break;
                            }
                            if cut == 0 && has {
                                end = i;
                                break;
                            }
                        }
                        solid = true;
                    }
                    It::Space { w: sw, bx, keep, tab } => {
                        nw = t.bx[*bx as usize].st.i.nowrap;
                        if *keep {
                            if *tab {
                                let q = &t.bx[*bx as usize];
                                let stop = (self.f.shape(q.inst, " ").w * q.st.i.tab).max(1.0);
                                *sw = ((w / stop).floor() + 1.0) * stop - w;
                            }
                            solid = true;
                            has = true;
                            w += *sw;
                        } else if has {
                            w += *sw;
                        }
                        if t.brk[i] && !nw {
                            cand = Some(i + 1);
                        }
                        i += 1;
                        continue;
                    }
                    It::Atom { k, bx, f, m, img } => {
                        nw = t.bx[*bx as usize].st.i.nowrap;
                        if f.is_none() {
                            let (k, img) = (*k, img.clone());
                            let c = self.style(k);
                            let (fr, mg) = match img {
                                Some(u) => {
                                    let (iw, ih) = self.urls.get(&u).copied().unwrap_or((0.0, 0.0));
                                    let mut f = Self::blank_frag(k);
                                    f.kind = FKind::Image(u);
                                    f.w = iw;
                                    f.h = ih;
                                    f.ov = [0.0, 0.0, iw, ih];
                                    (Rc::new(f), [0.0; 4])
                                }
                                None => {
                                    let mut cx = Cx::new(cw, ch);
                                    cx.shrink = true;
                                    let (mut g, _) = self.edges(&c, cw);
                                    for v in &mut g {
                                        *v = or(*v, 0.0);
                                    }
                                    (self.block(k, &cx, None), g)
                                }
                            };
                            let It::Atom { f, m, .. } = &mut t.it[i] else { unreachable!() };
                            *f = Some(fr);
                            *m = mg;
                            continue;
                        }
                        add = f.as_ref().unwrap().w + m[1] + m[3];
                        solid = true;
                    }
                    It::Float(k, done) => {
                        if !*done {
                            let k = *k;
                            let c = self.style(k);
                            let mut cx = Cx::new(cw, ch);
                            cx.shrink = true;
                            let f = self.block(k, &cx, None);
                            let (m, _) = self.edges(&c, cw);
                            let fw = f.w + or(m[1], 0.0) + or(m[3], 0.0);
                            *match &mut t.it[i] {
                                It::Float(_, d) => d,
                                _ => unreachable!(),
                            } = true;
                            if !has || w + fw <= avail + 0.01 && c.b.clear == Clear::None {
                                self.float(k, &c, cw, ch, fl, ox, oy, ly, &mut r.kids, &mut r.oof);
                                (a, z) = fl.range(oy + ly, est, ox, ox + cw);
                            } else {
                                late.push(i);
                            }
                        }
                        i += 1;
                        continue;
                    }
                    It::Oof(_) => {
                        i += 1;
                        continue;
                    }
                    It::Wbr => {
                        cand = Some(i + 1);
                        i += 1;
                        continue;
                    }
                    It::Br(_) => {
                        i += 1;
                        end = i;
                        forced = true;
                        solid = true;
                        break;
                    }
                    It::Block(_) => {
                        end = i;
                        forced = true;
                        break;
                    }
                }
                if add > 0.0 && w + add > avail + 0.02 {
                    if let Some(c) = cand {
                        i = c;
                        end = c;
                        break;
                    }
                    if !has && (a > ox || z < ox + cw) {
                        // Desce até caber ao lado dos floats.
                        if let Some(ny) = fl.next(oy + ly) {
                            ly = ny - oy;
                            (a, z) = fl.range(oy + ly, est, ox, ox + cw);
                            if matches!(t.it[i], It::Open(_)) {
                                last_open -= 1;
                            }
                            continue;
                        }
                    }
                }
                w += add;
                if matches!(t.it[i], It::Word { .. } | It::Atom { .. }) {
                    has = true;
                    if t.brk[i] && !nw {
                        cand = Some(i + 1);
                    }
                }
                i += 1;
            }
            let _ = last_open;
            if end == start && i == start {
                // Garantia de progresso.
                i += 1;
                end = i;
            }
            let clamp = s.b.clamp > 0 && lines + 1 == s.b.clamp && t.it[end..].iter().any(|x| matches!(x, It::Word { .. } | It::Atom { .. }));
            let mut done = i >= n || forced;
            if clamp {
                done = false;
            }
            if !solid {
                // Linha sem conteúdo: só anota absolutos e caixas abertas.
                for j in start..end {
                    match t.it[j] {
                        It::Oof(b) => {
                            let f = self.style(b).b.position == Position::Fixed;
                            r.oof.push(Oof { b, x: a - ox, y: ly, fixed: f })
                        }
                        It::Open(b) => open.push(b),
                        It::Close(_) => {
                            open.pop();
                        }
                        _ => {}
                    }
                }
                continue;
            }
            let h = self.line(&t, start, end, &mut open, s, a - ox, z - a, ly, if lines == 0 { ind } else { 0.0 }, done, clip || clamp, clamp, cw, ch, &mut r);
            y = ly + h;
            st = Strut::default();
            r.empty = false;
            lines += 1;
            for j in late.drain(..) {
                let It::Float(k, _) = t.it[j] else { continue };
                let c = self.style(k);
                self.float(k, &c, cw, ch, fl, ox, oy, y, &mut r.kids, &mut r.oof);
            }
            if clamp {
                break;
            }
        }
        r.h = y + st.sum().max(0.0);
        r
    }
    fn split(&mut self, t: &mut Items, i: usize, cut: usize) {
        let It::Word { sh, node, at, bx, shy } = &t.it[i] else { return };
        let (sh, node, at, bx, shy) = (sh.clone(), *node, *at, *bx, *shy);
        let k = sh.font;
        let (a, b) = sh.text.split_at(cut);
        t.it[i] = It::Word { sh: self.f.shape(k, a), node, at, bx, shy: false };
        t.it.insert(i + 1, It::Word { sh: self.f.shape(k, b), node, at: at + cut as u32, bx, shy });
        let old = t.brk[i];
        t.brk[i] = true;
        t.brk.insert(i + 1, old);
        if t.bidi {
            let l = t.lvl[i];
            t.lvl.insert(i + 1, l);
        }
    }
    /// Emite uma linha pronta; devolve a altura.
    #[allow(clippy::too_many_arguments)]
    fn line(&mut self, t: &Items, start: usize, end: usize, open: &mut Vec<u32>, s: &Rc<Style>, x0: f32, avail: f32, y: f32, ind: f32, last: bool, clip: bool, force: bool, cw: f32, ch: f32, r: &mut In) -> f32 {
        struct Cell {
            i: usize,
            x: f32,
            w: f32,
            sh: Option<Rc<Shaped>>,
        }
        // Espaços colapsáveis do fim não contam.
        let mut tail = end;
        while tail > start {
            match &t.it[tail - 1] {
                It::Space { keep: false, .. } | It::Open(_) | It::Oof(_) | It::Float(..) | It::Wbr | It::Br(_) => tail -= 1,
                It::Close(b) if t.bx[*b as usize].bp[1] + t.bx[*b as usize].m[1] == 0.0 => tail -= 1,
                _ => break,
            }
        }
        let mut cells: Vec<Cell> = Vec::with_capacity(end - start + 1);
        let mut x = ind;
        let mut has = false;
        let mut nsp = 0;
        for i in start..end {
            let mut sh0 = None;
            let w = match &t.it[i] {
                It::Open(b) => t.bx[*b as usize].m[3] + t.bx[*b as usize].bp[3],
                It::Close(b) => t.bx[*b as usize].m[1] + t.bx[*b as usize].bp[1],
                It::Word { sh, shy, .. } => {
                    has = true;
                    let mut w = sh.w;
                    sh0 = Some(sh.clone());
                    if *shy && i + 1 == tail && !last {
                        let q = self.f.shape(sh.font, &format!("{}-", sh.text));
                        w = q.w;
                        sh0 = Some(q);
                    }
                    w
                }
                It::Space { w, keep, .. } => {
                    if *keep || has && i < tail {
                        nsp += 1;
                        *w
                    } else {
                        0.0
                    }
                }
                It::Atom { f, m, .. } => {
                    has = true;
                    f.as_ref().map_or(0.0, |f| f.w) + m[1] + m[3]
                }
                _ => 0.0,
            };
            cells.push(Cell { i, x, w, sh: sh0 });
            x += w;
        }
        let mut w = x;
        if clip && (w > avail + 0.5 || force) {
            // Reticências no lugar do excesso.
            let k = t.bx[0].inst;
            let e = self.f.shape(k, "…");
            let lim = avail - e.w;
            let mut c = 0;
            while c < cells.len() && cells[c].x + cells[c].w <= lim + 0.01 {
                c += 1;
            }
            let mut o = vec![];
            let mut pen = cells.get(c).map_or(w, |q| q.x);
            let mut at = None;
            for (j, mut q) in cells.into_iter().enumerate() {
                if j < c {
                    if matches!(t.it[q.i], It::Word { .. }) {
                        at = Some(q.i);
                    }
                    o.push(q);
                    continue;
                }
                match &t.it[q.i] {
                    It::Word { sh, .. } if j == c => {
                        let mut cut = 0;
                        for g in sh.glyphs.iter() {
                            if g.at > 0 && q.x + sh.x_at(g.at as usize) <= lim {
                                cut = cut.max(g.at as usize);
                            }
                        }
                        if cut > 0 && sh.text.is_char_boundary(cut) {
                            let p = self.f.shape(sh.font, &sh.text[..cut]);
                            q.w = p.w;
                            q.sh = Some(p);
                            pen = q.x + q.w;
                            at = Some(q.i);
                            o.push(q);
                        } else if at.is_none() {
                            at = Some(q.i);
                        }
                    }
                    It::Open(_) | It::Close(_) | It::Oof(_) => {
                        q.x = pen;
                        q.w = 0.0;
                        o.push(q)
                    }
                    _ => {}
                }
            }
            // Insere a reticência logo após o último conteúdo visível.
            if let Some(i) = at {
                let p = o.iter().rposition(|q| q.i == i).map_or(0, |p| p + 1);
                o.insert(p, Cell { i, x: pen, w: e.w, sh: Some(e.clone()) });
            }
            w = pen + e.w;
            cells = o;
        }
        let free = (avail - w).max(0.0);
        let rtl = s.i.rtl;
        let mut dx = match s.i.align {
            TextAlign::Right | TextAlign::WebkitRight => free,
            TextAlign::Center | TextAlign::WebkitCenter => free / 2.0,
            TextAlign::End if !rtl => free,
            TextAlign::Start | TextAlign::MatchParent if rtl => free,
            TextAlign::Justify => {
                if !last && nsp > 0 && free > 0.0 {
                    let add = free / nsp as f32;
                    let mut sh = 0.0;
                    for c in &mut cells {
                        c.x += sh;
                        if matches!(t.it[c.i], It::Space { .. }) && c.w > 0.0 {
                            c.w += add;
                            sh += add;
                        }
                    }
                    0.0
                } else if rtl {
                    free
                } else {
                    0.0
                }
            }
            _ => 0.0,
        };
        dx += x0;
        if t.bidi {
            // Regra L2: inverte trechos do maior nível ao menor ímpar.
            let lv: Vec<u8> = cells.iter().map(|c| t.lvl[c.i]).collect();
            let mut ord: Vec<usize> = (0..cells.len()).collect();
            let hi = lv.iter().copied().max().unwrap_or(0);
            let lo = lv.iter().copied().filter(|l| l % 2 == 1).min().unwrap_or(hi + 1);
            for l in (lo..=hi).rev() {
                let mut i = 0;
                while i < ord.len() {
                    if lv[ord[i]] >= l {
                        let mut j = i;
                        while j < ord.len() && lv[ord[j]] >= l {
                            j += 1;
                        }
                        ord[i..j].reverse();
                        i = j;
                    } else {
                        i += 1;
                    }
                }
            }
            let mut x = if rtl { 0.0 } else { ind };
            for i in ord {
                cells[i].x = x;
                x += cells[i].w;
            }
        }

        // Métricas verticais.
        let (mut up, mut dn) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
        let strut = !self.d.quirks || cells.iter().any(|c| matches!(t.it[c.i], It::Word { .. } | It::Br(_) | It::Space { keep: true, .. }));
        if strut {
            up = t.bx[0].la;
            dn = t.bx[0].ld;
        }
        macro_rules! grow {
            ($b:expr) => {{
                let b: &Bx = $b;
                up = up.max(b.la - b.shift);
                dn = dn.max(b.ld + b.shift);
            }};
        }
        if strut {
            for b in open.iter() {
                grow!(&t.bx[*b as usize]);
            }
        }
        let mut edge = 0.0f32;
        let atom_up = |me: &Self, f: &Frag, k: BoxId, m: &[f32; 4], p: &Bx| -> f32 {
            // Distância do topo da margem até a linha de base da raiz.
            let c = me.style(k);
            let tot = f.h + m[0] + m[2];
            let own = if matches!(f.kind, FKind::Image(_)) {
                tot
            } else if matches!(c.b.display, Display::InlineBlock | Display::Inline | Display::WebkitInlineBox) {
                if c.b.oy != Overflow::Visible && matches!(f.kind, FKind::Box) || nan(f.last) { tot } else { m[0] + f.last }
            } else if nan(f.base) {
                tot
            } else {
                m[0] + f.base
            };
            let sh = match &c.b.valign {
                VAlign::K(VAlignKw::Top | VAlignKw::Bottom) => 0.0,
                VAlign::K(VAlignKw::Middle) => return tot / 2.0 + me.f.x_height(p.inst) / 2.0 - p.shift,
                VAlign::L(l) => -l.resolve(or(c.line_height(), 0.0)),
                _ => me.valign(&c, p, own, tot - own, tot),
            };
            own - p.shift - sh
        };
        for c in &cells {
            match &t.it[c.i] {
                It::Open(b) if strut => grow!(&t.bx[*b as usize]),
                It::Word { bx, .. } => grow!(&t.bx[*bx as usize]),
                It::Atom { k, bx, f: Some(f), m, img } => {
                    let tot = f.h + m[0] + m[2];
                    let c = self.style(*k);
                    if img.is_none() && matches!(c.b.valign, VAlign::K(VAlignKw::Top | VAlignKw::Bottom)) {
                        edge = edge.max(tot);
                    } else {
                        let u = atom_up(self, f, *k, m, &t.bx[*bx as usize]);
                        up = up.max(u);
                        dn = dn.max(tot - u);
                    }
                }
                _ => {}
            }
        }
        if up == f32::NEG_INFINITY {
            up = edge;
            dn = 0.0;
        }
        let mut lh = up + dn;
        if edge > lh {
            dn += edge - lh;
            lh = edge;
        }
        let base = y + up;
        if nan(r.base) {
            r.base = base;
        }
        r.last = base;

        // Fragmentos aninhados, em coordenadas da linha até fechar.
        struct Lv {
            b: u32,
            x0: f32,
            x1: f32,
            first: bool,
            kids: Vec<Kid>,
            oof: Vec<Oof>,
        }
        let mut stack: Vec<Lv> = vec![Lv { b: 0, x0: dx, x1: dx, first: false, kids: vec![], oof: vec![] }];
        for b in open.iter() {
            stack.push(Lv { b: *b, x0: f32::NAN, x1: f32::NAN, first: false, kids: vec![], oof: vec![] });
        }
        type Run = (u32, NodeId, f32, f32, Vec<(f32, Rc<Shaped>, u32)>);
        let mut run: Option<Run> = None;
        fn end_run(run: &mut Option<Run>, t: &Items, base: f32, out: &mut Vec<Kid>) {
            let Some((bx, node, a, z, mut words)) = run.take() else { return };
            let b = &t.bx[bx as usize];
            for w in &mut words {
                w.0 -= a;
            }
            words.shrink_to_fit();
            let mut f = Lay::blank_frag(b.id);
            f.w = z - a;
            f.h = b.asc + b.desc;
            f.kind = FKind::Text(TextRun { node, inst: b.inst, words, asc: b.asc });
            f.ov = [0.0, 0.0, f.w, f.h];
            out.push(Kid { x: a, y: base + b.shift - b.asc, f: Rc::new(f), fixed: false });
        }
        macro_rules! ext {
            ($a:expr, $z:expr) => {
                for l in stack.iter_mut().skip(1) {
                    l.x0 = l.x0.min($a);
                    l.x1 = l.x1.max($z);
                }
            };
        }
        for c in cells {
            let (a, z) = (c.x + dx, c.x + dx + c.w);
            match &t.it[c.i] {
                It::Word { node, at, bx, .. } => {
                    ext!(a, z);
                    let sh = c.sh.unwrap();
                    match &mut run {
                        Some(q) if q.0 == *bx && q.1 == *node => {
                            q.2 = q.2.min(a);
                            q.3 = q.3.max(z);
                            q.4.push((a, sh, *at));
                        }
                        _ => {
                            end_run(&mut run, t, base, &mut stack.last_mut().unwrap().kids);
                            run = Some((*bx, *node, a, z, vec![(a, sh, *at)]));
                        }
                    }
                }
                It::Space { bx, keep, .. } => {
                    ext!(a, z);
                    if *keep {
                        if let Some(q) = &mut run {
                            if q.0 == *bx {
                                q.3 = q.3.max(z);
                            }
                        }
                    }
                }
                It::Atom { k, bx, f: Some(f), m, img } => {
                    end_run(&mut run, t, base, &mut stack.last_mut().unwrap().kids);
                    ext!(a, z);
                    let st = self.style(*k);
                    let tot = f.h + m[0] + m[2];
                    let top = match &st.b.valign {
                        VAlign::K(VAlignKw::Top) if img.is_none() => y,
                        VAlign::K(VAlignKw::Bottom) if img.is_none() => y + lh - tot,
                        _ => base - atom_up(self, f, *k, m, &t.bx[*bx as usize]),
                    };
                    let (rx, ry) = self.relative(&st, cw, ch);
                    let (px, py) = (a + m[3] + rx, top + m[0] + ry);
                    let l = stack.last_mut().unwrap();
                    self.lift(f, px, py, &mut l.oof);
                    l.kids.push(Kid { x: px, y: py, f: f.clone(), fixed: false });
                }
                It::Oof(b) => {
                    let q = self.style(*b);
                    let blk = is_block(q.b.orig_display);
                    // Posição estática: bloco vai para a linha seguinte.
                    let (px, py) = if blk { (x0, if c.x > ind { y + lh } else { y }) } else { (a, y) };
                    stack.last_mut().unwrap().oof.push(Oof { b: *b, x: px, y: py, fixed: q.b.position == Position::Fixed });
                }
                It::Open(b) => {
                    end_run(&mut run, t, base, &mut stack.last_mut().unwrap().kids);
                    ext!(a, z);
                    open.push(*b);
                    let q = &t.bx[*b as usize];
                    let (l, rr) = if t.bidi && t.lvl[c.i] % 2 == 1 { (a, z - q.m[3]) } else { (a + q.m[3], z) };
                    stack.push(Lv { b: *b, x0: l, x1: rr.max(l), first: true, kids: vec![], oof: vec![] });
                }
                It::Close(b) => {
                    end_run(&mut run, t, base, &mut stack.last_mut().unwrap().kids);
                    let q = &t.bx[*b as usize];
                    let mut l = stack.pop().unwrap();
                    open.pop();
                    let (na, nz) = if t.bidi && t.lvl[c.i] % 2 == 1 { (a + q.m[1], z) } else { (a, z - q.m[1]) };
                    l.x0 = l.x0.min(na);
                    l.x1 = l.x1.max(nz);
                    ext!(a, z);
                    let k = self.close(q, l.x0, l.x1, l.first, true, l.kids, l.oof, base, cw, ch);
                    let p = stack.last_mut().unwrap();
                    self.lift(&k.f, k.x, k.y, &mut p.oof);
                    p.kids.push(k);
                }
                _ => {}
            }
        }
        end_run(&mut run, t, base, &mut stack.last_mut().unwrap().kids);
        while stack.len() > 1 {
            let l = stack.pop().unwrap();
            if nan(l.x0) && l.kids.is_empty() && l.oof.is_empty() {
                continue;
            }
            let q = &t.bx[l.b as usize];
            let x = or(l.x0, dx);
            let k = self.close(q, x, or(l.x1, x), l.first, false, l.kids, l.oof, base, cw, ch);
            let p = stack.last_mut().unwrap();
            self.lift(&k.f, k.x, k.y, &mut p.oof);
            p.kids.push(k);
        }
        let l = stack.pop().unwrap();
        r.kids.extend(l.kids);
        r.oof.extend(l.oof);
        lh
    }
    #[allow(clippy::too_many_arguments)]
    fn close(&mut self, q: &Bx, x0: f32, x1: f32, first: bool, last: bool, mut kids: Vec<Kid>, mut oof: Vec<Oof>, base: f32, cw: f32, ch: f32) -> Kid {
        let y0 = base + q.shift - q.asc - q.bp[0];
        for k in &mut kids {
            k.x -= x0;
            k.y -= y0;
        }
        for o in &mut oof {
            o.x -= x0;
            o.y -= y0;
        }
        let (w, h) = ((x1 - x0).max(0.0), q.asc + q.desc + q.bp[0] + q.bp[2]);
        if q.st.positioned() || q.st.b.transformed || q.st.b.contain {
            let b = q.st.border();
            let all = q.st.b.transformed || q.st.b.contain;
            oof = self.place_oof(&mut kids, oof, b[3], b[0], w - b[3] - b[1], h - b[0] - b[2], all, false);
        }
        let mut f = Self::blank_frag(q.id);
        f.kind = FKind::Inline(first, last);
        f.w = w;
        f.h = h;
        f.bp = q.bp;
        f.kids = kids;
        f.oof = oof;
        f.ov = Self::overflow(&f, false);
        f.loose = f.kids.iter().any(|k| k.f.loose);
        let (dx, dy) = self.relative(&q.st, cw, ch);
        Kid { x: x0 + dx, y: y0 + dy, f: Rc::new(f), fixed: false }
    }
}
