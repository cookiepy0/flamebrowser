//! Flexbox (css-flexbox-1 §9) sobre fragmentos.

use super::*;

struct Item {
    b: BoxId,
    s: Rc<Style>,
    /// margens principais/cruzadas: (início, fim); NaN = auto
    mm: (f32, f32),
    mc: (f32, f32),
    base: f32,
    hypo: f32,
    min: f32,
    max: f32,
    size: f32,
    frozen: bool,
    f: Option<Rc<Frag>>,
}
fn z(v: f32) -> f32 {
    or(v, 0.0)
}

impl<'a> Lay<'a> {
    /// Itens de flex/grid: caixas ordenadas; texto solto vira caixa anônima.
    pub(super) fn boxed_items(&mut self, b: BoxId) -> (Vec<(BoxId, Rc<Style>, Option<Vec<K>>)>, Vec<BoxId>) {
        let mut o: Vec<(BoxId, Rc<Style>, Option<Vec<K>>)> = vec![];
        let mut oof = vec![];
        let mut run: Vec<K> = vec![];
        let anon = |me: &Self, run: &mut Vec<K>, o: &mut Vec<(BoxId, Rc<Style>, Option<Vec<K>>)>| {
            let r = std::mem::take(run);
            if !r.is_empty() && !r.iter().all(|k| me.blank(k)) {
                o.push((BoxId { n: b.n, p: Part::Anon }, anon_style(&me.style(b)), Some(r)));
            }
        };
        for k in self.kids(b) {
            match k {
                K::Box(c) => {
                    let s = self.style(c);
                    if s.out_of_flow() {
                        oof.push(c);
                        continue;
                    }
                    anon(self, &mut run, &mut o);
                    o.push((c, s, None));
                }
                k => run.push(k),
            }
        }
        anon(self, &mut run, &mut o);
        if o.iter().any(|x| x.1.b.order != 0) {
            o.sort_by_key(|x| x.1.b.order);
        }
        (o, oof)
    }
    pub(super) fn item_block(&mut self, b: BoxId, s: &Rc<Style>, ks: &Option<Vec<K>>, cx: &Cx) -> Rc<Frag> {
        match ks {
            None => self.block(b, cx, None),
            Some(k) => {
                let mut fl = Floats::default();
                let w = if !nan(cx.fw) {
                    cx.fw
                } else if cx.shrink {
                    let (a, m) = self.flow_intr(k.clone(), s);
                    m.min(cx.aw.max(a))
                } else {
                    cx.aw
                };
                let i = self.flow(b, k.clone(), s, w, f32::NAN, &mut fl, 0.0, 0.0, false, false);
                let mut f = Self::blank_frag(b);
                f.kind = FKind::Anon;
                f.w = w;
                f.h = or(cx.fh, i.h.max(fl.bottom()));
                f.kids = i.kids;
                f.oof = i.oof;
                f.base = i.base;
                f.last = i.last;
                f.ov = Self::overflow(&f, false);
        f.loose = f.kids.iter().any(|k| k.f.loose);
                Rc::new(f)
            }
        }
    }
    pub(super) fn item_contrib(&mut self, b: BoxId, s: &Rc<Style>, ks: &Option<Vec<K>>) -> (f32, f32) {
        match ks {
            None => self.contrib(b),
            Some(k) => self.flow_intr(k.clone(), s),
        }
    }
    pub(super) fn gap(s: &Style, row: bool, b: f32) -> f32 {
        if row {
            lp(&s.b.row_gap, b)
        } else {
            s.b.col_gap.as_ref().map_or(0.0, |g| lp(g, b))
        }
    }
    pub(super) fn flex_intr(&mut self, b: BoxId, s: &Rc<Style>) -> (f32, f32) {
        let (it, _) = self.boxed_items(b);
        let row = matches!(s.b.fdir, FlexDir::Row | FlexDir::RowRev);
        let (mut a, mut m) = (0.0f32, 0.0f32);
        let n = it.len();
        for (k, st, ks) in &it {
            let (mut x, mut y) = self.item_contrib(*k, st, ks);
            if row && !matches!(st.b.basis, Size::Auto) {
                if let Size::L(l) = &st.b.basis {
                    if !l.has_pct() {
                        let (mg, bp) = self.edges(st, 0.0);
                        let v = Self::bb(st, l.resolve(0.0), bp[1] + bp[3]) + z(mg[1]) + z(mg[3]);
                        if st.b.grow == 0.0 {
                            y = y.min(v.max(x));
                        }
                        if v > 0.0 && st.b.shrink == 0.0 {
                            x = x.max(v);
                            y = y.max(v);
                        }
                    }
                }
            }
            if row {
                m += y;
                a = if s.b.fwrap == FlexWrap::No { a + x } else { a.max(x) };
            } else {
                a = a.max(x);
                m = m.max(y);
            }
        }
        if row && n > 1 {
            let g = Self::gap(s, false, 0.0) * (n - 1) as f32;
            m += g;
            if s.b.fwrap == FlexWrap::No {
                a += g;
            }
        }
        (a.min(m), m)
    }
    pub(super) fn flex(&mut self, b: BoxId, s: &Rc<Style>, cw: f32, ch: f32, mnh: f32, mxh: f32) -> In {
        let row = matches!(s.b.fdir, FlexDir::Row | FlexDir::RowRev);
        let rev = matches!(s.b.fdir, FlexDir::RowRev | FlexDir::ColRev) != (row && s.i.rtl);
        let (list, oofs) = self.boxed_items(b);
        let main_def = if row { cw } else { ch };
        let main_lim = if row { cw } else if !nan(ch) { ch } else { mxh };
        let cross_def = if row { ch } else { cw };
        let gap = Self::gap(s, !row, or(main_def, 0.0));
        let cgap = Self::gap(s, row, or(cross_def, 0.0));
        let mut r = In::default();
        let mut anons: Vec<Option<Vec<K>>> = Vec::with_capacity(list.len());
        let mut it: Vec<Item> = Vec::with_capacity(list.len());
        let single = s.b.fwrap == FlexWrap::No;
        for (k, st, ks) in list {
            let (m, bp) = self.edges(&st, cw);
            let (bpm, mm, mc) = if row {
                (bp[1] + bp[3], (m[3], m[1]), (m[0], m[2]))
            } else {
                (bp[0] + bp[2], (m[0], m[2]), (m[3], m[1]))
            };
            let bpv = bp[0] + bp[2];
            let bph = bp[1] + bp[3];
            let atomic = k.p == Part::Main && Self::atomic(self.d, k.n);
            // Altura cruzada definida quando o item estica.
            let align = self.self_align(s, &st);
            let stretch = matches!(align, Align::Stretch | Align::Normal) && !nan(mc.0) && !nan(mc.1);
            let cross_fixed = if row {
                let h = self.def_h(&st, &st.b.h, ch, bpv);
                if nan(h) && stretch && single && !nan(ch) { ch - z(mc.0) - z(mc.1) } else { h }
            } else {
                f32::NAN
            };
            let prop = if row { &st.b.w } else { &st.b.h };
            let basis = if matches!(st.b.basis, Size::Auto) { prop } else { &st.b.basis };
            let def = match basis {
                Size::L(l) if !l.has_pct() || !nan(main_def) => Self::bb(&st, l.resolve(z(main_def)), bpm),
                _ => f32::NAN,
            };
            // Tamanho de conteúdo no eixo principal.
            let mut content: Option<f32> = None;
            let mut get_content = |me: &mut Self| -> f32 {
                if let Some(c) = content {
                    return c;
                }
                let c = if row {
                    if atomic || st.b.ratio.is_some() && !nan(cross_fixed) {
                        let mut cx = Cx::new(cw, ch);
                        cx.shrink = true;
                        cx.fh = cross_fixed;
                        me.block(k, &cx, None).w
                    } else if let Some(k) = &ks {
                        me.flow_intr(k.clone(), &st).1
                    } else {
                        me.intr(k).1
                    }
                } else {
                    let mut cx = Cx::new(cw, f32::NAN);
                    cx.shrink = !stretch;
                    let f = me.item_block(k, &st, &ks, &cx);
                    // Altura natural ignorando `height`/`flex-basis: 0`.
                    if matches!(st.b.h, Size::Auto) || atomic { f.h } else { f.h }
                };
                content = Some(c);
                c
            };
            let base = if nan(def) {
                match basis {
                    Size::MinContent if row => self.intr(k).0,
                    _ => get_content(self),
                }
            } else {
                def
            };
            // Mínimo automático.
            let (pmin, pmax) = if row { (&st.b.min_w, &st.b.max_w) } else { (&st.b.min_h, &st.b.max_h) };
            let lim = |me: &mut Self, z_: &Size| -> f32 {
                if row {
                    me.size_w(k, &st, z_, cw, cw, bph)
                } else {
                    me.def_h(&st, z_, ch, bpv)
                }
            };
            let max = if matches!(pmax, Size::None) { f32::INFINITY } else { or(lim(self, pmax), f32::INFINITY) };
            let min = if matches!(pmin, Size::Auto) {
                let scroll = if row { st.b.ox } else { st.b.oy };
                if scroll != Overflow::Visible && scroll != Overflow::Clip {
                    bpm
                } else {
                    let spec = match prop {
                        Size::L(l) if !l.has_pct() || !nan(main_def) => Self::bb(&st, l.resolve(z(main_def)), bpm),
                        _ => f32::INFINITY,
                    };
                    // Só mede o conteúdo se ele puder limitar algo.
                    let c = if spec <= bpm {
                        spec
                    } else if row {
                        if atomic {
                            get_content(self)
                        } else if let Some(k) = &ks {
                            self.flow_intr(k.clone(), &st).0
                        } else {
                            self.intr(k).0
                        }
                    } else if matches!(st.b.h, Size::Auto) || atomic || spec == f32::INFINITY {
                        get_content(self)
                    } else {
                        // Altura fixa: mínimo é o conteúdo, limitado por ela.
                        let mut cx = Cx::new(cw, f32::NAN);
                        cx.shrink = !stretch;
                        let f = self.item_block(k, &st, &ks, &cx);
                        let e = Self::scroll_extent(&f).1;
                        e.min(spec)
                    };
                    c.min(spec).min(max).max(bpm)
                }
            } else {
                z(lim(self, pmin)).max(bpm)
            };
            let hypo = base.min(max).max(min);
            it.push(Item { b: k, s: st, mm, mc, base, hypo, min, max, size: hypo, frozen: false, f: None });
            anons.push(ks);
        }
        // Linhas.
        let mut lines: Vec<(usize, usize)> = vec![];
        if single || !main_lim.is_finite() {
            if !it.is_empty() {
                lines.push((0, it.len()));
            }
        } else {
            let (mut a, mut w) = (0, 0.0);
            for i in 0..it.len() {
                let o = it[i].hypo + z(it[i].mm.0) + z(it[i].mm.1);
                if i > a && w + gap + o > main_lim + 0.01 {
                    lines.push((a, i));
                    a = i;
                    w = o;
                } else {
                    w += o + if i > a { gap } else { 0.0 };
                }
            }
            if a < it.len() {
                lines.push((a, it.len()));
            }
        }
        // Tamanho principal do contêiner.
        let outer = |l: &[Item]| l.iter().map(|x| x.hypo + z(x.mm.0) + z(x.mm.1)).sum::<f32>() + gap * (l.len().max(1) - 1) as f32;
        let main = if !nan(main_def) {
            main_def
        } else {
            let m = lines.iter().map(|l| outer(&it[l.0..l.1])).fold(0.0, f32::max);
            m.max(mnh).min(mxh.max(mnh))
        };
        for &(a, e) in &lines {
            Self::flexlen(&mut it[a..e], main, gap);
        }
        // Tamanhos cruzados.
        let mut lh: Vec<(f32, f32)> = vec![]; // (tamanho, linha de base)
        for (li, &(a, e)) in lines.iter().enumerate() {
            let _ = li;
            let (mut size, mut up, mut dn) = (0.0f32, 0.0f32, 0.0f32);
            for i in a..e {
                let align = self.self_align(s, &it[i].s);
                let x = &it[i];
                let stretch = matches!(align, Align::Stretch | Align::Normal);
                let mut cx = Cx::new(cw, ch);
                cx.shrink = !stretch || row;
                if row {
                    cx.fw = x.size;
                    // Contêiner de uma linha com altura definida estica já.
                    if stretch && single && !nan(ch) && matches!(x.s.b.h, Size::Auto) && !nan(x.mc.0) && !nan(x.mc.1) {
                        let bp = self.edges(&x.s, cw).1;
                        cx.fh = self.clamp_h(&x.s, (ch - x.mc.0 - x.mc.1).max(0.0), ch, bp[0] + bp[2]);
                    }
                } else {
                    cx.fh = x.size;
                    if stretch && single && matches!(x.s.b.w, Size::Auto) && !nan(x.mc.0) && !nan(x.mc.1) {
                        let bp = self.edges(&x.s, cw).1;
                        cx.fw = self.clamp_w(x.b, &x.s.clone(), (cw - x.mc.0 - x.mc.1).max(0.0), cw, bp[1] + bp[3]);
                    } else if nan(x.mc.0) || nan(x.mc.1) {
                        cx.shrink = true;
                    }
                }
                let (k, st) = (it[i].b, it[i].s.clone());
                let f = self.item_block(k, &st, &anons[i], &cx);
                let c = (if row { f.h } else { f.w }) + z(it[i].mc.0) + z(it[i].mc.1);
                if row && matches!(align, Align::Baseline) {
                    let bl = or(f.base, f.h) + z(it[i].mc.0);
                    up = up.max(bl);
                    dn = dn.max(c - bl);
                } else {
                    size = size.max(c);
                }
                it[i].f = Some(f);
            }
            size = size.max(up + dn);
            if single && !nan(cross_def) {
                size = cross_def;
            } else if single && row {
                size = size.max(mnh).min(mxh.max(mnh));
            }
            lh.push((size, up));
        }
        // align-content.
        let total: f32 = lh.iter().map(|l| l.0).sum::<f32>() + cgap * lh.len().max(1).saturating_sub(1) as f32;
        let cross = if !nan(cross_def) { cross_def } else { total.max(mnh).min(mxh.max(mnh)) };
        let free = cross - total;
        let (mut cpos, mut cbet) = (0.0, 0.0);
        if !single && !lh.is_empty() {
            if matches!(s.b.align_content, Align::Normal | Align::Stretch | Align::Auto) {
                if free > 0.0 {
                    let add = free / lh.len() as f32;
                    for l in &mut lh {
                        l.0 += add;
                    }
                }
            } else {
                (cpos, cbet) = distribute(s.b.align_content, free, lh.len(), s.b.fwrap == FlexWrap::Rev, false);
            }
        }
        for (li, &(a, e)) in lines.iter().enumerate() {
            let (lsize, up) = lh[li];
            // Margens automáticas e justify-content.
            let used: f32 = it[a..e].iter().map(|x| x.size + z(x.mm.0) + z(x.mm.1)).sum::<f32>() + gap * (e - a - 1) as f32;
            let free = main - used;
            let autos = it[a..e].iter().map(|x| nan(x.mm.0) as u32 + nan(x.mm.1) as u32).sum::<u32>();
            let au = if autos > 0 && free > 0.0 { free / autos as f32 } else { 0.0 };
            let (mut pos, bet) = if autos > 0 && free > 0.0 { (0.0, 0.0) } else { distribute(s.b.justify_content, free, e - a, rev, row && s.i.rtl) };
            let cline = if s.b.fwrap == FlexWrap::Rev { cross - cpos - lsize } else { cpos };
            for i in a..e {
                let align = self.self_align(s, &it[i].s);
                let (k, st, mm, mc, sz) = (it[i].b, it[i].s.clone(), it[i].mm, it[i].mc, it[i].size);
                let mut f = it[i].f.clone().unwrap();
                let cs = if row { f.h } else { f.w };
                let autoc = nan(mc.0) || nan(mc.1);
                let prop = if row { &st.b.h } else { &st.b.w };
                if matches!(align, Align::Stretch | Align::Normal) && !autoc && matches!(prop, Size::Auto) {
                    let want = (lsize - mc.0 - mc.1).max(0.0);
                    let bp = self.edges(&st, cw).1;
                    let want = if row { self.clamp_h(&st, want, ch, bp[0] + bp[2]) } else { self.clamp_w(k, &st, want, cw, bp[1] + bp[3]) };
                    let atomic = k.p == Part::Main && Self::atomic(self.d, k.n) && self.d.n(k.n).ns == Ns::Svg;
                    if (want - cs).abs() > 0.01 && !atomic {
                        let mut cx = Cx::new(cw, ch);
                        if row {
                            cx.fw = sz;
                            cx.fh = want;
                        } else {
                            cx.fh = sz;
                            cx.fw = want;
                        }
                        cx.shrink = true;
                        f = self.item_block(k, &st, &anons[i], &cx);
                    }
                }
                let cs = if row { f.h } else { f.w };
                let room = lsize - cs - z(mc.0) - z(mc.1);
                let c = if autoc && room > 0.0 {
                    match (nan(mc.0), nan(mc.1)) {
                        (true, true) => room / 2.0,
                        (true, false) => room,
                        _ => 0.0,
                    }
                } else {
                    let flip = s.b.fwrap == FlexWrap::Rev;
                    match align {
                        Align::Center => room / 2.0,
                        Align::End | Align::SelfEnd => room,
                        Align::FlexEnd if !flip => room,
                        Align::FlexStart | Align::Normal | Align::Stretch if flip => room,
                        Align::Baseline if row => up - or(f.base, f.h) - z(mc.0),
                        _ if !row && s.i.rtl => room,
                        _ => 0.0,
                    }
                } + cline
                    + z(mc.0);
                pos += if nan(mm.0) { au } else { mm.0 };
                let m = if rev { main - pos - sz } else { pos };
                let m = if rev { m + if nan(mm.0) { 0.0 } else { mm.0 } - if nan(mm.0) { 0.0 } else { mm.0 } } else { m };
                pos += sz + if nan(mm.1) { au } else { mm.1 } + gap + bet;
                let (x, y) = if row { (m, c) } else { (c, m) };
                let (dx, dy) = self.relative(&st, cw, ch);
                let (x, y) = (x + dx, y + dy);
                self.lift(&f, x, y, &mut r.oof);
                if nan(r.base) || row && matches!(align, Align::Baseline) && li == 0 {
                    r.base = y + or(f.base, f.h);
                }
                r.last = y + or(f.last, f.h);
                r.kids.push(Kid { x, y, f, fixed: false });
            }
            cpos += lsize + cgap + cbet;
        }
        // Posição estática dos absolutos segue o alinhamento do contêiner.
        for o in oofs {
            let st = self.style(o);
            let mut cx = Cx::new(cw, ch);
            cx.shrink = true;
            let need = matches!(s.b.justify_content, Align::Center | Align::End | Align::FlexEnd) || matches!(self.self_align(s, &st), Align::Center | Align::End | Align::FlexEnd);
            let (mut w, mut h) = (0.0, 0.0);
            if need {
                let f = self.block(o, &cx, None);
                let m = self.edges(&st, cw).0;
                w = f.w + z(m[1]) + z(m[3]);
                h = f.h + z(m[0]) + z(m[2]);
            }
            let (ms, csz) = if row { (w, h) } else { (h, w) };
            let mp = distribute(s.b.justify_content, main - ms, 1, rev, false).0;
            let cp = match self.self_align(s, &st) {
                Align::Center => (cross - csz) / 2.0,
                Align::End | Align::FlexEnd => cross - csz,
                _ => 0.0,
            };
            let mp = if rev { main - mp - ms } else { mp };
            let (x, y) = if row { (mp, cp) } else { (cp, mp) };
            r.oof.push(Oof { b: o, x, y, fixed: st.b.position == Position::Fixed });
        }
        r.h = if row { cross } else { main };
        r
    }
    pub(super) fn self_align(&self, p: &Style, c: &Style) -> Align {
        match c.b.align_self {
            Align::Auto => p.b.align_items,
            a => a,
        }
    }
    fn flexlen(it: &mut [Item], main: f32, gap: f32) {
        let gaps = gap * (it.len() - 1) as f32;
        let sum: f32 = it.iter().map(|x| x.hypo + z(x.mm.0) + z(x.mm.1)).sum::<f32>() + gaps;
        let growing = sum < main;
        for x in it.iter_mut() {
            let k = if growing { x.s.b.grow } else { x.s.b.shrink };
            x.frozen = k == 0.0 || growing && x.base > x.hypo || !growing && x.base < x.hypo;
            x.size = if x.frozen { x.hypo } else { x.base };
        }
        let free0 = main - gaps - it.iter().map(|x| x.size + z(x.mm.0) + z(x.mm.1)).sum::<f32>();
        for _ in 0..it.len() + 1 {
            if it.iter().all(|x| x.frozen) {
                break;
            }
            let mut free = main - gaps - it.iter().map(|x| if x.frozen { x.size } else { x.base } + z(x.mm.0) + z(x.mm.1)).sum::<f32>();
            let fs: f32 = it.iter().filter(|x| !x.frozen).map(|x| if growing { x.s.b.grow } else { x.s.b.shrink }).sum();
            if fs < 1.0 && (free0 * fs).abs() < free.abs() {
                free = free0 * fs;
            }
            let scaled: f32 = it.iter().filter(|x| !x.frozen).map(|x| x.s.b.shrink * x.base).sum();
            let mut viol = 0.0;
            let mut v = vec![0i8; it.len()];
            for (i, x) in it.iter_mut().enumerate() {
                if x.frozen {
                    continue;
                }
                let t = if growing {
                    x.base + if fs > 0.0 { free * x.s.b.grow / fs } else { 0.0 }
                } else {
                    x.base + if scaled > 0.0 { free * x.s.b.shrink * x.base / scaled } else { 0.0 }
                };
                x.size = t.min(x.max).max(x.min).max(0.0);
                viol += x.size - t;
                v[i] = if x.size > t + 0.001 { 1 } else if x.size < t - 0.001 { -1 } else { 0 };
            }
            for (i, x) in it.iter_mut().enumerate() {
                if !x.frozen && (viol.abs() < 0.001 || viol > 0.0 && v[i] == 1 || viol < 0.0 && v[i] == -1) {
                    x.frozen = true;
                }
            }
        }
    }
}
/// (deslocamento inicial, espaço extra entre itens)
pub(super) fn distribute(a: Align, free: f32, n: usize, rev: bool, rtl: bool) -> (f32, f32) {
    let n = n as f32;
    match a {
        Align::Center => (free / 2.0, 0.0),
        Align::FlexEnd => (free, 0.0),
        Align::End | Align::SelfEnd | Align::Right => (if rev != rtl { 0.0 } else { free }, 0.0),
        Align::Start | Align::SelfStart | Align::Left if rev != rtl => (free, 0.0),
        Align::Between if free > 0.0 && n > 1.0 => (0.0, free / (n - 1.0)),
        Align::Around if free > 0.0 => (free / n / 2.0, free / n),
        Align::Evenly if free > 0.0 => (free / (n + 1.0), free / (n + 1.0)),
        _ => (0.0, 0.0),
    }
}
