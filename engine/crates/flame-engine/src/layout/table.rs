//! Tabelas: modelo de linhas/células com caixas anônimas, larguras do CSS
//! Tables 3 e bordas colapsadas por sobreposição.

use super::*;

struct Cell {
    b: BoxId,
    s: Rc<Style>,
    ks: Option<Vec<K>>,
    c: usize,
    cs: usize,
    rs: usize,
}
struct Row {
    b: BoxId,
    s: Rc<Style>,
    cells: Vec<Cell>,
}
struct Group {
    b: BoxId,
    s: Rc<Style>,
    rows: Vec<Row>,
}
#[derive(Clone, Copy, Default)]
struct Col {
    min: f32,
    max: f32,
    pct: f32,
    fixed: f32,
}
struct Model {
    g: Vec<Group>,
    caps: Vec<BoxId>,
    oof: Vec<BoxId>,
    cols: Vec<Col>,
    n: usize,
    /// Espaçamento (negativo = sobreposição de bordas colapsadas).
    sx: f32,
    sy: f32,
    /// Espaçamento nas bordas externas.
    ex: f32,
    ey: f32,
}

impl<'a> Lay<'a> {
    fn table_model(&mut self, b: BoxId, ks: Vec<K>, s: &Rc<Style>) -> Model {
        let mut m = Model { g: vec![], caps: vec![], oof: vec![], cols: vec![], n: 0, sx: 0.0, sy: 0.0, ex: 0.0, ey: 0.0 };
        let an = BoxId { n: b.n, p: Part::Anon };
        let ast = anon_style(s);
        let mut colspec: Vec<Col> = vec![];
        let mut head = vec![];
        let mut foot = vec![];
        // Linhas e células soltas entram em um grupo anônimo.
        let mut loose: Vec<Row> = vec![];
        let mut cells: Vec<K> = vec![];
        macro_rules! end_cells {
            () => {
                if !cells.is_empty() {
                    let r = self.table_row(an, &ast, std::mem::take(&mut cells));
                    if !r.cells.is_empty() {
                        loose.push(r);
                    }
                }
            };
        }
        macro_rules! end_rows {
            () => {
                end_cells!();
                if !loose.is_empty() {
                    m.g.push(Group { b: an, s: ast.clone(), rows: std::mem::take(&mut loose) });
                }
            };
        }
        for k in ks {
            let K::Box(c) = &k else {
                if !self.blank(&k) || !cells.is_empty() {
                    cells.push(k);
                }
                continue;
            };
            let c = *c;
            let st = self.style(c);
            if st.out_of_flow() {
                m.oof.push(c);
                continue;
            }
            match st.b.display {
                Display::TableCaption => m.caps.push(c),
                Display::TableColumn => self.table_col(c, &st, &mut colspec),
                Display::TableColumnGroup => {
                    let kk = self.kids(c);
                    let mut any = false;
                    for x in kk {
                        if let K::Box(x) = x {
                            let q = self.style(x);
                            if q.b.display == Display::TableColumn {
                                any = true;
                                self.table_col(x, &q, &mut colspec);
                            }
                        }
                    }
                    if !any {
                        self.table_col(c, &st, &mut colspec);
                    }
                }
                Display::TableRow => {
                    end_cells!();
                    let kk = self.kids(c);
                    let r = self.table_row(c, &st, kk);
                    loose.push(r);
                }
                Display::TableRowGroup | Display::TableHeaderGroup | Display::TableFooterGroup => {
                    end_rows!();
                    let mut g = Group { b: c, s: st.clone(), rows: vec![] };
                    let mut lc: Vec<K> = vec![];
                    for x in self.kids(c) {
                        if let K::Box(r) = &x {
                            let q = self.style(*r);
                            if q.b.display == Display::TableRow {
                                if !lc.is_empty() {
                                    let r = self.table_row(BoxId { n: c.n, p: Part::Anon }, &ast, std::mem::take(&mut lc));
                                    if !r.cells.is_empty() {
                                        g.rows.push(r);
                                    }
                                }
                                let kk = self.kids(*r);
                                let r = self.table_row(*r, &q, kk);
                                g.rows.push(r);
                                continue;
                            }
                        }
                        if !self.blank(&x) || !lc.is_empty() {
                            lc.push(x);
                        }
                    }
                    if !lc.is_empty() {
                        let r = self.table_row(BoxId { n: c.n, p: Part::Anon }, &ast, lc);
                        if !r.cells.is_empty() {
                            g.rows.push(r);
                        }
                    }
                    match st.b.display {
                        Display::TableHeaderGroup if head.is_empty() => head.push(g),
                        Display::TableFooterGroup if foot.is_empty() => foot.push(g),
                        _ => m.g.push(g),
                    }
                }
                _ => cells.push(k),
            }
        }
        end_rows!();
        head.append(&mut m.g);
        head.append(&mut foot);
        m.g = head;
        // Índices de coluna, contando rowspans anteriores.
        let mut n = colspec.len();
        let (mut mh, mut mv) = (0.0f32, 0.0f32);
        let (mut el, mut et) = (0.0f32, 0.0f32);
        let mut first = true;
        for g in &mut m.g {
            let mut busy: Vec<usize> = vec![];
            let left = g.rows.len();
            for (ri, r) in g.rows.iter_mut().enumerate() {
                let mut c = 0;
                for x in &mut r.cells {
                    while busy.get(c).is_some_and(|b| *b > 0) {
                        c += 1;
                    }
                    x.c = c;
                    x.rs = if x.rs == 0 { left - ri } else { x.rs.min(left - ri) };
                    if busy.len() < c + x.cs {
                        busy.resize(c + x.cs, 0);
                    }
                    for b in &mut busy[c..c + x.cs] {
                        *b = x.rs;
                    }
                    c += x.cs;
                    n = n.max(c);
                    if s.i.collapse_borders {
                        let bw = x.s.border();
                        mh = mh.max(bw[1].min(bw[3]));
                        mv = mv.max(bw[0].min(bw[2]));
                        if x.c == 0 {
                            el = el.max(bw[3]);
                        }
                        if first {
                            et = et.max(bw[0]);
                        }
                    }
                }
                first = false;
                for b in &mut busy {
                    *b = b.saturating_sub(1);
                }
            }
        }
        m.n = n;
        if s.i.collapse_borders {
            let t = s.border();
            m.sx = -mh;
            m.sy = -mv;
            m.ex = -el.min(t[3]);
            m.ey = -et.min(t[0]);
        } else {
            (m.sx, m.sy) = s.i.spacing;
            (m.ex, m.ey) = s.i.spacing;
        }
        colspec.resize(n, Col::default());
        m.cols = colspec;
        m
    }
    fn table_col(&self, c: BoxId, s: &Style, o: &mut Vec<Col>) {
        let k = self.d.attr(c.n, atom::SPAN).and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(1).clamp(1, 1000);
        let mut q = Col::default();
        if let Size::L(l) = &s.b.w {
            if l.has_pct() {
                q.pct = l.resolve(100.0) / 100.0
            } else {
                q.fixed = l.resolve(0.0)
            }
        }
        o.extend(std::iter::repeat_n(q, k));
    }
    fn table_row(&mut self, b: BoxId, s: &Rc<Style>, ks: Vec<K>) -> Row {
        let mut r = Row { b, s: s.clone(), cells: vec![] };
        let mut run: Vec<K> = vec![];
        let end = |me: &Self, run: &mut Vec<K>, r: &mut Row| {
            let v = std::mem::take(run);
            if !v.iter().all(|k| me.blank(k)) {
                let mut st = Style::clone(&anon_style(s));
                st.bm().display = Display::TableCell;
                r.cells.push(Cell { b: BoxId { n: b.n, p: Part::Anon }, s: Rc::new(st), ks: Some(v), c: 0, cs: 1, rs: 1 });
            }
        };
        for k in ks {
            if let K::Box(c) = &k {
                let st = self.style(*c);
                if st.b.display == Display::TableCell && !st.out_of_flow() {
                    end(self, &mut run, &mut r);
                    let g = |a: Atom| self.d.attr(c.n, a).and_then(|v| v.trim().parse::<usize>().ok());
                    let main = c.p == Part::Main;
                    let cs = if main { g(atom::COLSPAN).unwrap_or(1).clamp(1, 1000) } else { 1 };
                    let rs = if main { g(atom::ROWSPAN).unwrap_or(1).min(65534) } else { 1 };
                    r.cells.push(Cell { b: *c, s: st, ks: None, c: 0, cs, rs });
                    continue;
                }
            }
            if !run.is_empty() || !self.blank(&k) {
                run.push(k);
            }
        }
        end(self, &mut run, &mut r);
        r
    }
    fn table_cols(&mut self, m: &mut Model, s: &Style) {
        let mut spans: Vec<(usize, usize, f32, f32, f32)> = vec![];
        let fixed = s.b.fixed_table && !matches!(s.b.w, Size::Auto);
        let mut first = true;
        for g in &m.g {
            for r in &g.rows {
                if fixed && !first {
                    break;
                }
                for c in &r.cells {
                    let (mut a, mut z) = if fixed {
                        (0.0, 0.0)
                    } else {
                        match &c.ks {
                            None => self.intr(c.b),
                            Some(k) => self.flow_intr(k.clone(), &c.s),
                        }
                    };
                    let bp = self.edges(&c.s, 0.0).1;
                    let bph = bp[1] + bp[3];
                    let mut pct = 0.0;
                    let mut fx = 0.0;
                    match &c.s.b.w {
                        Size::L(l) if l.has_pct() => pct = l.resolve(100.0) / 100.0,
                        Size::L(l) if l.resolve(0.0) > 0.0 => {
                            fx = Self::bb(&c.s, l.resolve(0.0), bph);
                            z = fx.max(a);
                        }
                        _ => {}
                    }
                    if let Size::L(l) = &c.s.b.min_w {
                        if !l.has_pct() {
                            let v = Self::bb(&c.s, l.resolve(0.0), bph);
                            a = a.max(v);
                            z = z.max(v);
                        }
                    }
                    if let Size::L(l) = &c.s.b.max_w {
                        if !l.has_pct() {
                            z = z.min(Self::bb(&c.s, l.resolve(0.0), bph)).max(a);
                        }
                    }
                    if c.cs == 1 {
                        let k = &mut m.cols[c.c];
                        if !(fixed && (k.fixed > 0.0 || k.pct > 0.0)) {
                            k.min = k.min.max(a);
                            k.max = k.max.max(z);
                            k.pct = k.pct.max(pct);
                            k.fixed = k.fixed.max(fx);
                        }
                    } else {
                        spans.push((c.c, c.cs, a, z, pct));
                        if fixed && fx > 0.0 {
                            for k in &mut m.cols[c.c..c.c + c.cs] {
                                k.fixed = k.fixed.max(fx / c.cs as f32);
                            }
                        }
                    }
                }
                first = false;
            }
        }
        for k in &mut m.cols {
            if k.fixed > 0.0 {
                k.max = k.fixed.max(k.min);
            }
            k.max = k.max.max(k.min);
        }
        spans.sort_by_key(|x| x.1);
        for (c, n, a, z, pct) in spans {
            let gap = m.sx * (n - 1) as f32;
            let r = &mut m.cols[c..c + n];
            let have: f32 = r.iter().map(|k| k.pct).sum();
            if pct > have {
                let fr = r.iter().filter(|k| k.pct == 0.0).count();
                for k in r.iter_mut() {
                    if k.pct == 0.0 {
                        k.pct = (pct - have) / fr as f32;
                    }
                }
            }
            let smax: f32 = r.iter().map(|k| k.max).sum();
            let smin: f32 = r.iter().map(|k| k.min).sum();
            // Colunas sem largura fixa absorvem primeiro.
            let free: Vec<bool> = r.iter().map(|k| k.fixed == 0.0).collect();
            let any = free.iter().any(|f| *f);
            let wt = |k: &Col, i: usize| if any && !free[i] { 0.0 } else if smax > 0.0 { k.max.max(0.001) } else { 1.0 };
            let tot: f32 = r.iter().enumerate().map(|(i, k)| wt(k, i)).sum::<f32>().max(0.001);
            let (da, dz) = ((a - gap - smin).max(0.0), (z - gap - smax).max(0.0));
            let ws: Vec<f32> = r.iter().enumerate().map(|(i, k)| wt(k, i) / tot).collect();
            for (k, w) in r.iter_mut().zip(ws) {
                k.min += da * w;
                k.max = (k.max + dz * w).max(k.min);
            }
        }
    }
    fn table_extra(m: &Model) -> f32 {
        if m.n == 0 {
            0.0
        } else {
            m.sx * (m.n - 1) as f32 + 2.0 * m.ex
        }
    }
    fn table_sum(&mut self, m: &mut Model, s: &Style) -> (f32, f32) {
        self.table_cols(m, s);
        let e = Self::table_extra(m);
        let mn: f32 = m.cols.iter().map(|c| c.min).sum::<f32>() + e;
        let mut mx: f32 = m.cols.iter().map(|c| c.max).sum::<f32>();
        // Porcentagens alargam a tabela até caberem.
        let p: f32 = m.cols.iter().map(|c| c.pct).sum();
        if p > 0.0 {
            let rest: f32 = m.cols.iter().filter(|c| c.pct == 0.0).map(|c| c.max).sum();
            for c in &m.cols {
                if c.pct > 0.0 {
                    mx = mx.max(c.max / c.pct);
                }
            }
            if rest > 0.0 {
                mx = mx.max(if p < 0.999 { rest / (1.0 - p) } else { 1e6 });
            }
        }
        let mut c = 0.0f32;
        for k in m.caps.clone() {
            c = c.max(self.contrib(k).0);
        }
        (mn.max(c), (mx + e).max(c))
    }
    pub(super) fn table_intr(&mut self, b: BoxId, s: &Rc<Style>) -> (f32, f32) {
        let ks = self.kids(b);
        let mut m = self.table_model(b, ks, s);
        self.table_sum(&mut m, s)
    }
    pub(super) fn anon_table_intr(&mut self, ks: Vec<K>, s: &Rc<Style>) -> (f32, f32) {
        let mut m = self.table_model(BoxId { n: 0, p: Part::Anon }, ks, &anon_style(s));
        self.table_sum(&mut m, s)
    }
    fn table_widths(m: &Model, w: f32, fixed: bool) -> Vec<f32> {
        let c = &m.cols;
        let n = c.len();
        if fixed {
            let mut o: Vec<f32> = c.iter().map(|k| if k.pct > 0.0 { k.pct * w } else { k.fixed }).collect();
            let used: f32 = o.iter().sum();
            let fr = o.iter().filter(|v| **v == 0.0).count();
            if fr > 0 {
                for v in &mut o {
                    if *v == 0.0 {
                        *v = ((w - used) / fr as f32).max(0.0);
                    }
                }
            } else if used > 0.0 && w > used {
                for v in &mut o {
                    *v *= w / used;
                }
            }
            return o;
        }
        // Palpites crescentes; interpola entre os dois que cercam `w`.
        let g1: Vec<f32> = c.iter().map(|k| k.min).collect();
        let g2: Vec<f32> = c.iter().map(|k| if k.pct > 0.0 { (k.pct * w).max(k.min) } else { k.min }).collect();
        let g3: Vec<f32> = (0..n).map(|i| if c[i].pct == 0.0 && c[i].fixed > 0.0 { c[i].max } else { g2[i] }).collect();
        let g4: Vec<f32> = (0..n).map(|i| if c[i].pct > 0.0 { g2[i] } else { c[i].max }).collect();
        let sum = |g: &[f32]| g.iter().sum::<f32>();
        let mut lo = &g1;
        if w <= sum(&g1) {
            return g1;
        }
        for hi in [&g2, &g3, &g4] {
            let (a, b) = (sum(lo), sum(hi));
            if w <= b {
                let t = if b > a { (w - a) / (b - a) } else { 0.0 };
                return lo.iter().zip(hi).map(|(x, y)| x + (y - x) * t).collect();
            }
            lo = hi;
        }
        let extra = w - sum(&g4);
        let mut o = g4;
        let pick: Vec<usize> = {
            let au: Vec<usize> = (0..n).filter(|i| c[*i].pct == 0.0 && c[*i].fixed == 0.0 && c[*i].max > 0.0).collect();
            let au = if au.is_empty() { (0..n).filter(|i| c[*i].pct == 0.0 && c[*i].fixed == 0.0).collect() } else { au };
            if !au.is_empty() {
                au
            } else {
                let fx: Vec<usize> = (0..n).filter(|i| c[*i].pct == 0.0).collect();
                if fx.is_empty() { (0..n).collect() } else { fx }
            }
        };
        let t: f32 = pick.iter().map(|i| o[*i]).sum();
        let k = pick.len() as f32;
        for i in pick {
            o[i] += if t > 0.0 { extra * o[i] / t } else { extra / k };
        }
        o
    }
    pub(super) fn table(&mut self, b: BoxId, ks: Vec<K>, s: &Rc<Style>, cw: f32, ch: f32) -> In {
        let mut m = self.table_model(b, ks, s);
        let (mn, _) = self.table_sum(&mut m, s);
        let fixed = s.b.fixed_table && !matches!(s.b.w, Size::Auto);
        let w = cw.max(mn);
        let e = Self::table_extra(&m);
        let ws = Self::table_widths(&m, (w - e).max(0.0), fixed);
        let mut x = m.ex;
        let mut xs = vec![];
        for v in &ws {
            xs.push((x, x + v));
            x += v + m.sx;
        }
        let w = if m.n > 0 { (x - m.sx + m.ex).max(w) } else { w };
        let mut r = In { w, ..Default::default() };
        // Legendas acima.
        let (mut top, mut caps) = (0.0, vec![]);
        for c in &m.caps {
            let st = self.style(*c);
            let (mg, _) = self.edges(&st, w);
            let f = self.block(*c, &Cx::new(w, f32::NAN), None);
            let h = f.h + or(mg[0], 0.0) + or(mg[2], 0.0);
            caps.push((f, or(mg[3], 0.0), or(mg[0], 0.0), h, st.i.caption_bottom));
            if !st.i.caption_bottom {
                top += h;
            }
        }
        // Primeira passada: alturas naturais.
        let mut frs: Vec<Vec<Vec<Rc<Frag>>>> = vec![];
        let mut hs: Vec<f32> = vec![];
        let mut bl: Vec<f32> = vec![];
        let mut auto: Vec<bool> = vec![];
        let mut spans: Vec<(usize, usize, f32)> = vec![];
        for g in &m.g {
            let mut gv = vec![];
            for row in &g.rows {
                let ri = hs.len();
                let mut rv = vec![];
                let (mut up, mut dn) = (0.0f32, 0.0f32);
                let mut h = z0(self.def_h(&row.s, &row.s.b.h, ch, 0.0)).max(z0(self.def_h(&row.s, &row.s.b.min_h, ch, 0.0)));
                auto.push(matches!(row.s.b.h, Size::Auto));
                for c in &row.cells {
                    let cx = Self::cell_w(c, &xs);
                    let f = self.item_block(c.b, &c.s, &c.ks, &cx);
                    if matches!(c.s.b.valign, VAlign::K(VAlignKw::Baseline) | VAlign::L(_)) && !nan(f.base) {
                        up = up.max(f.base);
                        if c.rs == 1 {
                            dn = dn.max(f.h - f.base);
                        }
                    }
                    if c.rs == 1 {
                        h = h.max(f.h);
                    } else {
                        spans.push((ri, c.rs, f.h));
                    }
                    rv.push(f);
                }
                hs.push(h.max(up + dn));
                bl.push(up);
                gv.push(rv);
            }
            frs.push(gv);
        }
        spans.sort_by_key(|x| x.1);
        for (i, n, h) in spans {
            let e = (i + n).min(hs.len());
            let have: f32 = hs[i..e].iter().sum::<f32>() + m.sy * (e - i - 1) as f32;
            if h > have {
                hs[e - 1] += h - have;
            }
        }
        let nr = hs.len();
        let extra = if nr > 0 { m.sy * (nr - 1) as f32 + 2.0 * m.ey } else { 0.0 };
        let total: f32 = hs.iter().sum::<f32>() + extra;
        if !nan(ch) && ch - top > total && nr > 0 {
            let add = ch - top - total;
            let any = auto.iter().any(|a| *a);
            let t: f32 = (0..nr).filter(|i| !any || auto[*i]).map(|i| hs[i].max(0.1)).sum();
            for i in 0..nr {
                if !any || auto[i] {
                    hs[i] += add * hs[i].max(0.1) / t;
                }
            }
        }
        // Emissão.
        let mut y = top + m.ey;
        let mut ri = 0;
        let rtl = s.i.rtl;
        for (g, gv) in m.g.iter().zip(frs) {
            let gy = y;
            let mut gk = vec![];
            let mut goof = vec![];
            for (row, rv) in g.rows.iter().zip(gv) {
                let h = hs[ri];
                let mut rk = vec![];
                let mut roof = vec![];
                for (c, f) in row.cells.iter().zip(rv) {
                    let e = (ri + c.rs).min(nr);
                    let full = hs[ri..e].iter().sum::<f32>() + m.sy * (e - ri - 1) as f32;
                    let mut f = f;
                    if (f.h - full).abs() > 0.01 {
                        let dy = match &c.s.b.valign {
                            VAlign::K(VAlignKw::Middle) => (full - f.h) / 2.0,
                            VAlign::K(VAlignKw::Bottom) => full - f.h,
                            VAlign::K(VAlignKw::Baseline) | VAlign::L(_) if !nan(f.base) => bl[ri] - f.base,
                            _ => 0.0,
                        };
                        f = if dy.abs() < 0.01 && c.ks.is_none() {
                            // Altura final definida: porcentagens resolvem.
                            let mut cx = Self::cell_w(c, &xs);
                            cx.fh = full;
                            self.block(c.b, &cx, None)
                        } else {
                            shift(&f, full, dy.max(0.0))
                        };
                    }
                    let (a, z) = (xs[c.c].0, xs[c.c + c.cs - 1].1);
                    let px = if rtl { w - z } else { a };
                    let (dx, dy) = self.relative(&c.s, w, f32::NAN);
                    self.lift(&f, px + dx, dy, &mut roof);
                    rk.push(Kid { x: px + dx, y: dy, f, fixed: false });
                }
                let (f, oof) = self.table_box(row.b, &row.s, w, h, rk, roof, bl[ri]);
                if nan(r.base) {
                    r.base = y + if bl[ri] > 0.0 { bl[ri] } else { h };
                }
                r.last = y + if bl[ri] > 0.0 { bl[ri] } else { h };
                goof.extend(oof.into_iter().map(|o| Oof { y: o.y + y - gy, ..o }));
                gk.push(Kid { x: 0.0, y: y - gy, f, fixed: false });
                y += h + m.sy;
                ri += 1;
            }
            let gh = (y - m.sy - gy).max(0.0);
            let (f, oof) = self.table_box(g.b, &g.s, w, gh, gk, goof, f32::NAN);
            r.oof.extend(oof.into_iter().map(|o| Oof { y: o.y + gy, ..o }));
            r.kids.push(Kid { x: 0.0, y: gy, f, fixed: false });
        }
        r.h = if nr > 0 { y - m.sy + m.ey } else { top };
        if !nan(ch) {
            r.h = r.h.max(ch);
        }
        let bp = self.edges(s, w).1;
        let (mut cy, mut by) = (-bp[0], r.h + bp[2]);
        let mut low = 0.0;
        for (f, x, mt, h, bot) in caps {
            let y = if bot { &mut by } else { &mut cy };
            self.lift(&f, x - bp[3], *y + mt, &mut r.oof);
            r.kids.push(Kid { x: x - bp[3], y: *y + mt, f, fixed: false });
            *y += h;
            if bot {
                low += h;
            }
        }
        r.h += low;
        r.cap = (top, low);
        for b in m.oof {
            let fixed = self.style(b).b.position == Position::Fixed;
            r.oof.push(Oof { b, x: 0.0, y: 0.0, fixed });
        }
        r
    }
    fn cell_w(c: &Cell, xs: &[(f32, f32)]) -> Cx {
        let w = (xs[c.c + c.cs - 1].1 - xs[c.c].0).max(0.0);
        let mut cx = Cx::new(w, f32::NAN);
        cx.fw = w;
        cx
    }
    #[allow(clippy::too_many_arguments)]
    fn table_box(&mut self, b: BoxId, s: &Rc<Style>, w: f32, h: f32, mut kids: Vec<Kid>, mut oof: Vec<Oof>, base: f32) -> (Rc<Frag>, Vec<Oof>) {
        let all = s.b.transformed || s.b.contain;
        if b.p == Part::Main && (s.positioned() || all) {
            oof = self.place_oof(&mut kids, oof, 0.0, 0.0, w, h, all, false);
        }
        let mut f = Self::blank_frag(b);
        f.kind = if b.p == Part::Main { FKind::Box } else { FKind::Anon };
        f.w = w;
        f.h = h;
        f.kids = kids;
        f.base = base;
        f.ov = Self::overflow(&f, false);
        f.loose = f.kids.iter().any(|k| k.f.loose);
        (Rc::new(f), oof)
    }
}
fn z0(v: f32) -> f32 {
    or(v, 0.0)
}
/// Cópia com altura nova e conteúdo deslocado (alinhamento vertical).
fn shift(f: &Rc<Frag>, h: f32, dy: f32) -> Rc<Frag> {
    let mut o = Lay::blank_frag(f.id);
    o.kind = match f.kind {
        FKind::Anon => FKind::Anon,
        _ => FKind::Box,
    };
    o.w = f.w;
    o.h = h;
    o.bp = f.bp;
    o.kids = f.kids.iter().map(|k| Kid { x: k.x, y: k.y + dy, f: k.f.clone(), fixed: k.fixed }).collect();
    o.oof = f.oof.iter().map(|q| Oof { y: q.y + dy, ..*q }).collect();
    o.base = f.base + dy;
    o.last = f.last + dy;
    o.loose = f.loose;
    o.cap = f.cap;
    o.ov = [f.ov[0], f.ov[1], f.ov[2], (f.ov[3] + dy).max(h)];
    Rc::new(o)
}
