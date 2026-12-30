//! CSS Grid (nível 2, sem subgrid): expansão de trilhas, colocação e
//! dimensionamento.

use super::flex::distribute;
use super::*;
use crate::css::style::{Grid, Line, Track, TrackItem};

struct Item {
    b: BoxId,
    s: Rc<Style>,
    ks: Option<Vec<K>>,
    /// coluna inicial, final; linha inicial, final
    c: (i32, i32),
    r: (i32, i32),
}
struct Axis {
    t: Vec<Track>,
    /// Trilhas de auto-fit que colapsam se vazias.
    fit: (usize, usize),
    names: Vec<(Atom, i32)>,
}
#[derive(Clone, Copy)]
struct Tk {
    base: f32,
    lim: f32,
    size: f32,
}
fn z(v: f32) -> f32 {
    or(v, 0.0)
}
fn track_px(t: &Track, b: f32) -> Option<f32> {
    match t {
        Track::L(l) if !l.has_pct() || !nan(b) => Some(l.resolve(z(b))),
        Track::MinMax(a, m) => match (track_px(a, b), track_px(m, b)) {
            (Some(a), Some(m)) => Some(m.max(a)),
            (x, y) => y.or(x),
        },
        Track::Fit(l) if !l.has_pct() || !nan(b) => Some(l.resolve(z(b))),
        _ => None,
    }
}
fn min_of(t: &Track) -> &Track {
    match t {
        Track::MinMax(a, _) => a,
        t => t,
    }
}
fn max_of(t: &Track) -> &Track {
    match t {
        Track::MinMax(_, b) => b,
        t => t,
    }
}

impl<'a> Lay<'a> {
    fn axis(list: &[TrackItem], avail: f32, floor: f32, gap: f32) -> Axis {
        let mut a = Axis { t: vec![], fit: (0, 0), names: vec![] };
        // Soma das trilhas fixas fora do auto-repeat.
        let fixed: f32 = list
            .iter()
            .map(|t| match t {
                TrackItem::One(t) => track_px(t, avail).unwrap_or(0.0) + gap,
                _ => 0.0,
            })
            .sum();
        for i in list {
            match i {
                TrackItem::One(t) => a.t.push(t.clone()),
                TrackItem::Names(n) => a.names.extend(n.iter().map(|n| (*n, a.t.len() as i32 + 1))),
                TrackItem::Auto(fit, ts) => {
                    let w: f32 = ts.iter().map(|t| track_px(t, avail).unwrap_or(0.0).max(1.0) + gap).sum();
                    let n = if !nan(avail) && avail.is_finite() {
                        ((avail + gap - fixed) / w + 0.001).floor().max(1.0)
                    } else if floor > 0.0 {
                        ((floor + gap - fixed) / w).ceil().max(1.0)
                    } else {
                        1.0
                    }
                    .min(1000.0) as usize;
                    let s = a.t.len();
                    for _ in 0..n {
                        a.t.extend(ts.iter().cloned());
                    }
                    if *fit {
                        a.fit = (s, a.t.len());
                    }
                }
            }
        }
        a
    }
    fn gline(names: &[(Atom, i32)], n: i32, l: &Line, end: bool) -> Result<i32, u32> {
        match l {
            Line::Auto => Err(1),
            Line::Span(k) => Err(*k),
            Line::SpanName(_) => Err(1),
            Line::N(k) if *k > 0 => Ok(*k - 1),
            Line::N(k) => Ok(n + 1 + *k),
            Line::Name(a, k) => {
                let suf = Atom::new(&format!("{}{}", a.s(), if end { "-end" } else { "-start" }));
                let mut c: Vec<i32> = names.iter().filter(|x| x.0 == suf).map(|x| x.1).collect();
                if c.is_empty() {
                    c = names.iter().filter(|x| x.0 == *a).map(|x| x.1).collect();
                }
                c.sort_unstable();
                let i = if *k >= 0 { (*k).max(1) as usize - 1 } else { (c.len() as i32 + *k).max(0) as usize };
                match c.get(i).or(c.last()) {
                    Some(v) => Ok(*v - 1),
                    None => Ok(n + 1),
                }
            }
        }
    }
    fn span(names: &[(Atom, i32)], n: i32, a: &Line, b: &Line) -> (Option<i32>, i32) {
        match (Self::gline(names, n, a, false), Self::gline(names, n, b, true)) {
            (Ok(s), Ok(e)) if s == e => (Some(s), 1),
            (Ok(s), Ok(e)) => (Some(s.min(e)), (e - s).abs()),
            (Ok(s), Err(k)) => {
                if let Line::SpanName(q) = b {
                    if let Some(e) = names.iter().find(|x| x.0 == *q && x.1 - 1 > s) {
                        return (Some(s), e.1 - 1 - s);
                    }
                }
                (Some(s), k as i32)
            }
            (Err(k), Ok(e)) => (Some(e - k as i32), k as i32),
            (Err(k), Err(j)) => (None, k.max(j) as i32),
        }
    }
    /// Coloca os itens; devolve itens e trilhas finais (colunas, linhas).
    fn grid_place(&mut self, b: BoxId, s: &Rc<Style>, cw: f32, ch: f32, mnh: f32) -> (Vec<Item>, Vec<Track>, Vec<Track>, Vec<BoxId>, (i32, i32), [Axis; 2]) {
        let none = Grid::default();
        let g = s.g.as_deref().unwrap_or(&none);
        let mut cols = Self::axis(&g.cols, cw, 0.0, Self::gap(s, false, cw));
        let mut rows = Self::axis(&g.rows, ch, mnh, Self::gap(s, true, ch));
        for (y, r) in g.areas.iter().enumerate() {
            for (x, a) in r.iter().enumerate() {
                if a.s() == "." {
                    continue;
                }
                if (y == 0 || g.areas[y - 1].get(x) != Some(a)) && (x == 0 || r[x - 1] != *a) {
                    let mut x2 = x;
                    while r.get(x2) == Some(a) {
                        x2 += 1;
                    }
                    let mut y2 = y;
                    while g.areas.get(y2).and_then(|r| r.get(x)) == Some(a) {
                        y2 += 1;
                    }
                    let st = Atom::new(&format!("{}-start", a.s()));
                    let en = Atom::new(&format!("{}-end", a.s()));
                    cols.names.push((st, x as i32 + 1));
                    cols.names.push((en, x2 as i32 + 1));
                    rows.names.push((st, y as i32 + 1));
                    rows.names.push((en, y2 as i32 + 1));
                }
            }
        }
        let ac = g.areas.iter().map(|r| r.len()).max().unwrap_or(0);
        let auto = |v: &[Track], i: usize| if v.is_empty() { Track::Auto } else { v[i % v.len()].clone() };
        let mut k = 0;
        while cols.t.len() < ac {
            cols.t.push(auto(&g.auto_cols, k));
            k += 1;
        }
        k = 0;
        while rows.t.len() < g.areas.len() {
            rows.t.push(auto(&g.auto_rows, k));
            k += 1;
        }
        let (nc, nr) = (cols.t.len() as i32, rows.t.len() as i32);
        let (list, oof) = self.boxed_items(b);
        let mut it: Vec<Item> = vec![];
        type Want = (Option<i32>, i32);
        let mut want: Vec<(Want, Want)> = vec![];
        for (b, st, ks) in list {
            let p = st.g.as_ref().filter(|_| ks.is_none()).map(|g| g.place.clone()).unwrap_or_default();
            want.push((Self::span(&cols.names, nc, &p[0], &p[1]), Self::span(&rows.names, nr, &p[2], &p[3])));
            it.push(Item { b, s: st, ks, c: (0, 0), r: (0, 0) });
        }
        // Linhas implícitas antes da primeira deslocam a grade.
        let oc = want.iter().filter_map(|w| w.0 .0).min().unwrap_or(0).min(0);
        let or_ = want.iter().filter_map(|w| w.1 .0).min().unwrap_or(0).min(0);
        for w in &mut want {
            if let Some(v) = &mut w.0 .0 {
                *v -= oc;
            }
            if let Some(v) = &mut w.1 .0 {
                *v -= or_;
            }
        }
        // `minor` é o eixo limitado (colunas quando o fluxo é por linhas).
        let fc = g.flow_col;
        let lim0 = if fc { nr - or_ } else { nc - oc };
        let mut lim = lim0.max(1);
        for w in &want {
            let m = if fc { &w.1 } else { &w.0 };
            lim = lim.max(m.0.unwrap_or(0) + m.1).min(2000);
        }
        let mut occ: Vec<Vec<bool>> = vec![];
        fn free(occ: &[Vec<bool>], a: i32, b: i32, w: i32, h: i32) -> bool {
            (a..a + h).all(|y| occ.get(y as usize).is_none_or(|r| (b..b + w).all(|x| !r[x as usize])))
        }
        fn mark(occ: &mut Vec<Vec<bool>>, a: i32, b: i32, w: i32, h: i32, lim: i32) {
            let e = (a + h).clamp(0, 5000) as usize;
            while occ.len() < e {
                occ.push(vec![false; lim as usize]);
            }
            for y in a..(a + h).min(5000) {
                for x in b..(b + w).min(lim) {
                    occ[y as usize][x as usize] = true;
                }
            }
        }
        let mut pos: Vec<Option<(i32, i32)>> = vec![None; it.len()]; // (maior, menor)
        let ax = |w: &(Want, Want)| if fc { (w.0, w.1) } else { (w.1, w.0) };
        for (i, w) in want.iter().enumerate() {
            let (ma, mi) = ax(w);
            if let (Some(a), Some(b)) = (ma.0, mi.0) {
                mark(&mut occ, a, b, mi.1, ma.1, lim);
                pos[i] = Some((a, b));
            }
        }
        for (i, w) in want.iter().enumerate() {
            let (ma, mi) = ax(w);
            if let (Some(a), None) = (ma.0, mi.0) {
                let mut b = 0;
                while b + mi.1 < lim && !free(&occ, a, b, mi.1.min(lim), ma.1) {
                    b += 1;
                }
                mark(&mut occ, a, b, mi.1, ma.1, lim);
                pos[i] = Some((a, b));
            }
        }
        let (mut ca, mut cb) = (0, 0);
        for (i, w) in want.iter().enumerate() {
            if pos[i].is_some() {
                continue;
            }
            let (ma, mi) = ax(w);
            let wd = mi.1.min(lim);
            if g.dense {
                (ca, cb) = (0, 0);
            }
            let p = if let Some(b) = mi.0 {
                if b < cb {
                    ca += 1;
                }
                let mut a = ca;
                while a < 5000 && !free(&occ, a, b, wd.min(lim - b), ma.1) {
                    a += 1;
                }
                (a, b)
            } else {
                let (mut a, mut b) = (ca, cb);
                loop {
                    if b + wd > lim {
                        a += 1;
                        b = 0;
                    }
                    if a >= 5000 || free(&occ, a, b, wd, ma.1) {
                        break;
                    }
                    b += 1;
                }
                (a, b)
            };
            (ca, cb) = (p.0, p.1);
            mark(&mut occ, p.0, p.1, wd, ma.1, lim);
            pos[i] = Some(p);
        }
        let (mut mc, mut mr) = (nc - oc, nr - or_);
        for (i, x) in it.iter_mut().enumerate() {
            let (a, b) = pos[i].unwrap();
            let (c, r) = if fc { (a, b) } else { (b, a) };
            let (cs, rs) = (want[i].0 .1.min(5000), want[i].1 .1.min(5000));
            x.c = (c, c + cs);
            x.r = (r, r + rs);
            mc = mc.max(x.c.1);
            mr = mr.max(x.r.1);
        }
        let ext = |t: &Vec<Track>, off: i32, n: i32, au: &[Track]| -> Vec<Track> {
            let e = t.len() as i32;
            (0..n)
                .map(|i| {
                    let j = i + off;
                    if (0..e).contains(&j) {
                        t[j as usize].clone()
                    } else {
                        auto(au, if j < 0 { (au.len().max(1) as i32 + j % au.len().max(1) as i32) as usize } else { (j - e) as usize })
                    }
                })
                .collect()
        };
        let ct = ext(&cols.t, oc, mc, &g.auto_cols);
        let rt = ext(&rows.t, or_, mr, &g.auto_rows);
        (it, ct, rt, oof, (-oc, -or_), [cols, rows])
    }
    /// Dimensiona trilhas. `items`: (início, fim, mínimo, máximo).
    fn tracks(ts: &[Track], items: &mut [(i32, i32, f32, f32)], avail: f32, floor: f32, gap: f32, stretch: bool, collapsed: &[bool]) -> Vec<f32> {
        let n = ts.len();
        let def = !nan(avail) && avail.is_finite();
        let b = if def { avail } else { f32::NAN };
        let mut tk: Vec<Tk> = ts
            .iter()
            .enumerate()
            .map(|(i, t)| {
                if collapsed.get(i) == Some(&true) {
                    return Tk { base: 0.0, lim: 0.0, size: 0.0 };
                }
                let lo = match min_of(t) {
                    Track::L(l) if !l.has_pct() || def => l.resolve(z(b)),
                    _ => 0.0,
                };
                let hi = match max_of(t) {
                    Track::L(l) if !l.has_pct() || def => l.resolve(z(b)).max(lo),
                    _ => f32::INFINITY,
                };
                Tk { base: lo, lim: hi, size: 0.0 }
            })
            .collect();
        let content = |t: &Track| !matches!(t, Track::L(l) if !l.has_pct() || def) && !matches!(t, Track::Fr(_));
        let isfr = |t: &Track| matches!(max_of(t), Track::Fr(_));
        items.sort_by_key(|x| x.1 - x.0);
        for &mut (s, e, mn, mx) in items.iter_mut() {
            let (s, e) = (s as usize, (e as usize).min(n));
            if s >= e {
                continue;
            }
            if e - s == 1 {
                let t = &ts[s];
                if collapsed.get(s) == Some(&true) {
                    continue;
                }
                let k = &mut tk[s];
                let lo = min_of(t);
                match lo {
                    Track::Max => k.base = k.base.max(mx),
                    Track::Min | Track::Auto | Track::Fit(_) => k.base = k.base.max(mn),
                    Track::Fr(_) => k.base = k.base.max(mn),
                    _ if content(lo) => k.base = k.base.max(mn),
                    _ => {}
                }
                match max_of(t) {
                    Track::Min => k.lim = if k.lim.is_finite() { k.lim.max(mn) } else { mn },
                    Track::Max | Track::Auto => k.lim = if k.lim.is_finite() { k.lim.max(mx) } else { mx },
                    Track::Fit(l) => {
                        let c = mx.min(l.resolve(z(b))).max(mn);
                        k.lim = if k.lim.is_finite() { k.lim.max(c) } else { c }
                    }
                    Track::L(l) if l.has_pct() && !def => k.lim = if k.lim.is_finite() { k.lim.max(mx) } else { mx },
                    _ => {}
                }
                if k.lim < k.base {
                    k.lim = k.base;
                }
                continue;
            }
            // Item com várias trilhas: distribui o que falta.
            let g = gap * (e - s - 1) as f32;
            let grow = |tk: &mut Vec<Tk>, need: f32, lim: bool, pick: &dyn Fn(usize) -> bool| {
                let ix: Vec<usize> = (s..e).filter(|i| pick(*i) && collapsed.get(*i) != Some(&true)).collect();
                if ix.is_empty() || need <= 0.0 {
                    return;
                }
                let mut rest = need;
                if !lim {
                    // Primeiro até os limites de crescimento.
                    let mut open: Vec<usize> = ix.clone();
                    while rest > 0.01 && !open.is_empty() {
                        let q = rest / open.len() as f32;
                        let mut used = 0.0;
                        open.retain(|i| {
                            let room = tk[*i].lim - tk[*i].base;
                            let d = q.min(room.max(0.0));
                            tk[*i].base += d;
                            used += d;
                            d >= q - 0.001
                        });
                        rest -= used;
                        if used <= 0.0 {
                            break;
                        }
                    }
                    if rest > 0.01 {
                        for i in &ix {
                            tk[*i].base += rest / ix.len() as f32;
                        }
                    }
                } else {
                    for i in &ix {
                        let k = &mut tk[*i];
                        k.lim = if k.lim.is_finite() { k.lim } else { k.base } + need / ix.len() as f32;
                    }
                }
            };
            let anyfr = (s..e).any(|i| isfr(&ts[i]));
            let sum: f32 = tk[s..e].iter().map(|t| t.base).sum::<f32>() + g;
            if anyfr {
                if matches!((s..e).find(|i| isfr(&ts[*i])).map(|i| min_of(&ts[i])), Some(Track::L(_))) {
                    continue;
                }
                grow(&mut tk, mn - sum, false, &|i| isfr(&ts[i]));
            } else {
                grow(&mut tk, mn - sum, false, &|i| content(min_of(&ts[i])));
                let sum: f32 = tk[s..e].iter().map(|t| t.base).sum::<f32>() + g;
                grow(&mut tk, mx - sum, false, &|i| matches!(min_of(&ts[i]), Track::Max));
                let sl: f32 = tk[s..e].iter().map(|t| if t.lim.is_finite() { t.lim } else { t.base }).sum::<f32>() + g;
                grow(&mut tk, mx - sl, true, &|i| matches!(max_of(&ts[i]), Track::Max | Track::Auto));
            }
            for k in &mut tk {
                k.lim = k.lim.max(k.base);
            }
        }
        for (i, k) in tk.iter_mut().enumerate() {
            if !k.lim.is_finite() && !isfr(&ts[i]) {
                k.lim = k.base;
            }
            k.size = k.base;
        }
        let live = (0..n).filter(|i| collapsed.get(*i) != Some(&true)).count();
        let gaps = gap * live.saturating_sub(1) as f32;
        let sum = |tk: &[Tk]| tk.iter().map(|t| t.size).sum::<f32>() + gaps;
        // Maximiza até os limites.
        if def {
            let mut free = avail - sum(&tk);
            let mut open: Vec<usize> = (0..n).filter(|i| !isfr(&ts[*i]) && tk[*i].lim > tk[*i].size).collect();
            while free > 0.01 && !open.is_empty() {
                let q = free / open.len() as f32;
                let mut used = 0.0;
                open.retain(|i| {
                    let k = &mut tk[*i];
                    let d = q.min(k.lim - k.size);
                    k.size += d;
                    used += d;
                    d >= q - 0.001
                });
                free -= used;
                if used <= 0.001 {
                    break;
                }
            }
        } else {
            for (i, k) in tk.iter_mut().enumerate() {
                if !isfr(&ts[i]) && k.lim.is_finite() {
                    k.size = k.lim;
                }
            }
        }
        // Frações.
        let fr = |i: usize| match max_of(&ts[i]) {
            Track::Fr(f) if collapsed.get(i) != Some(&true) => *f,
            _ => 0.0,
        };
        let tot: f32 = (0..n).map(fr).sum();
        if tot > 0.0 {
            let space = if def { avail } else { floor };
            let mut hyp = 0.0f32;
            if def || floor > 0.0 {
                let mut fixed = vec![false; n];
                loop {
                    let left = space - gaps - (0..n).filter(|i| fr(*i) == 0.0 || fixed[*i]).map(|i| tk[i].size).sum::<f32>();
                    let f: f32 = (0..n).filter(|i| !fixed[*i]).map(fr).sum();
                    if f <= 0.0 {
                        break;
                    }
                    hyp = (left / f.max(1.0)).max(0.0);
                    let mut again = false;
                    for i in 0..n {
                        if fr(i) > 0.0 && !fixed[i] && fr(i) * hyp < tk[i].base - 0.01 {
                            fixed[i] = true;
                            again = true;
                        }
                    }
                    if !again {
                        break;
                    }
                }
            }
            if !def {
                for i in 0..n {
                    if fr(i) > 0.0 {
                        hyp = hyp.max(tk[i].base / fr(i).max(1.0));
                    }
                }
                for &mut (s, e, _, mx) in items.iter_mut() {
                    let (s, e) = (s as usize, (e as usize).min(n));
                    let f: f32 = (s..e).map(fr).sum();
                    if f > 0.0 {
                        let o: f32 = (s..e).filter(|i| fr(*i) == 0.0).map(|i| tk[i].size).sum();
                        hyp = hyp.max((mx - o - gap * (e - s - 1) as f32) / f.max(1.0));
                    }
                }
            }
            for i in 0..n {
                if fr(i) > 0.0 {
                    tk[i].size = tk[i].base.max(hyp * fr(i));
                }
            }
        }
        // `stretch` das trilhas auto.
        if stretch {
            let free = (if def { avail } else { floor }) - sum(&tk);
            let ix: Vec<usize> = (0..n).filter(|i| matches!(max_of(&ts[*i]), Track::Auto) && collapsed.get(*i) != Some(&true)).collect();
            if free > 0.0 && !ix.is_empty() {
                for i in &ix {
                    tk[*i].size += free / ix.len() as f32;
                }
            }
        }
        tk.iter().map(|t| t.size).collect()
    }
    fn fit_empty(ax: &Axis, off: i32, n: usize, items: &[(i32, i32)]) -> Vec<bool> {
        let mut v = vec![false; n];
        for i in ax.fit.0..ax.fit.1 {
            let j = i as i32 + off;
            if (j as usize) < n {
                v[j as usize] = !items.iter().any(|x| x.0 <= j && x.1 > j);
            }
        }
        v
    }
    pub(super) fn grid_intr(&mut self, b: BoxId, s: &Rc<Style>) -> (f32, f32) {
        let (it, ct, _, _, off, ax) = self.grid_place(b, s, f32::NAN, f32::NAN, 0.0);
        let mut v: Vec<(i32, i32, f32, f32)> = vec![];
        for x in &it {
            let (a, m) = self.item_contrib(x.b, &x.s, &x.ks);
            v.push((x.c.0, x.c.1, a, m));
        }
        let gap = Self::gap(s, false, 0.0);
        let spans: Vec<_> = it.iter().map(|x| x.c).collect();
        let col = Self::fit_empty(&ax[0], off.0, ct.len(), &spans);
        let g = gap * ct.len().saturating_sub(1) as f32;
        let max = Self::tracks(&ct, &mut v, f32::NAN, 0.0, gap, false, &col).iter().sum::<f32>() + g;
        for x in &mut v {
            x.3 = x.2;
        }
        let min = Self::tracks(&ct, &mut v, f32::NAN, 0.0, gap, false, &col).iter().sum::<f32>() + g;
        (min.min(max), max)
    }
    pub(super) fn grid(&mut self, b: BoxId, s: &Rc<Style>, cw: f32, ch: f32, mnh: f32) -> In {
        let (it, ct, rt, oofs, off, ax) = self.grid_place(b, s, cw, ch, mnh);
        let (cg, rg) = (Self::gap(s, false, cw), Self::gap(s, true, ch));
        let just = |c: &Style| match c.b.justify_self {
            Align::Auto => s.b.justify_items,
            a => a,
        };
        // Colunas.
        let needs = ct.iter().any(|t| !matches!((min_of(t), max_of(t)), (Track::L(_), Track::L(_) | Track::Fr(_))));
        let mut v = vec![];
        for x in &it {
            let (a, m) = if needs {
                let auto_min = (x.c.0..x.c.1).any(|i| !matches!(min_of(&ct[i as usize]), Track::L(_)));
                let (a, m) = self.item_contrib(x.b, &x.s, &x.ks);
                // `min-width: 0` e rolagem anulam o mínimo automático.
                let zero = !matches!(x.s.b.min_w, Size::Auto) && matches!(x.s.b.w, Size::Auto) || !matches!(x.s.b.ox, Overflow::Visible | Overflow::Clip);
                let mut a = a;
                if zero && !(x.c.0..x.c.1).any(|i| matches!(min_of(&ct[i as usize]), Track::Min | Track::Max)) {
                    let (mg, bp) = self.edges(&x.s, cw);
                    let mw = match &x.s.b.min_w {
                        Size::L(l) => Self::bb(&x.s, l.resolve(cw), bp[1] + bp[3]),
                        _ => bp[1] + bp[3],
                    };
                    a = mw + z(mg[1]) + z(mg[3]);
                }
                if auto_min { (a, m) } else { (0.0, m) }
            } else {
                (0.0, 0.0)
            };
            v.push((x.c.0, x.c.1, a, m.max(a)));
        }
        let cspans: Vec<_> = it.iter().map(|x| x.c).collect();
        let rspans: Vec<_> = it.iter().map(|x| x.r).collect();
        let ccol = Self::fit_empty(&ax[0], off.0, ct.len(), &cspans);
        let rcol = Self::fit_empty(&ax[1], off.1, rt.len(), &rspans);
        let st = |a: Align| matches!(a, Align::Normal | Align::Stretch | Align::Auto);
        let cs = Self::tracks(&ct, &mut v, cw, 0.0, cg, st(s.b.justify_content), &ccol);
        let line = |sz: &[f32], gap: f32, col: &[bool], total: f32, al: Align, rtl: bool| -> Vec<(f32, f32)> {
            let n = sz.len();
            let live = col.iter().filter(|c| !**c).count().max(if col.is_empty() { n } else { 0 });
            let used = sz.iter().sum::<f32>() + gap * live.saturating_sub(1) as f32;
            let (mut p, bet) = distribute(al, total - used, live.max(1), false, rtl);
            let mut o = vec![];
            for i in 0..n {
                o.push((p, p + sz[i]));
                if col.get(i) != Some(&true) {
                    p += sz[i] + gap + bet;
                }
            }
            o
        };
        let cl = line(&cs, cg, &ccol, cw, s.b.justify_content, false);
        // Linhas: altura natural de cada item na largura da área.
        let mut v = vec![];
        let mut geo: Vec<(f32, Option<Rc<Frag>>)> = vec![];
        let simple = |t: &Track| matches!((min_of(t), max_of(t)), (Track::L(a), Track::L(b)) if !a.has_pct() && !b.has_pct());
        let mut rowbase: FxMap<i32, f32> = FxMap::default();
        for x in &it {
            let aw = cl[x.c.1 as usize - 1].1 - cl[x.c.0 as usize].0;
            let need = (x.r.0..x.r.1).any(|i| !simple(&rt[i as usize]));
            let base = matches!(self.self_align(s, &x.s), Align::Baseline);
            if !need && !base {
                v.push((x.r.0, x.r.1, 0.0, 0.0));
                geo.push((aw, None));
                continue;
            }
            let cx = self.cell_cx(x, aw, f32::NAN, just(&x.s), Align::Start);
            let f = self.item_block(x.b, &x.s, &x.ks, &cx);
            let (m, bp) = self.edges(&x.s, aw);
            let h = f.h + z(m[0]) + z(m[2]);
            if base {
                let q = rowbase.entry(x.r.0).or_insert(0.0);
                *q = q.max(z(m[0]) + or(f.base, f.h));
            }
            let mn = if !matches!(x.s.b.oy, Overflow::Visible | Overflow::Clip) && matches!(x.s.b.h, Size::Auto) {
                self.def_h(&x.s, &x.s.b.min_h, f32::NAN, bp[0] + bp[2]).max(bp[0] + bp[2]) + z(m[0]) + z(m[2])
            } else {
                h
            };
            v.push((x.r.0, x.r.1, mn, h));
            geo.push((aw, Some(f)));
        }
        let rs = Self::tracks(&rt, &mut v.clone(), ch, mnh, rg, st(s.b.align_content), &rcol);
        let live = rcol.iter().filter(|c| !**c).count();
        let used = rs.iter().sum::<f32>() + rg * live.saturating_sub(1) as f32;
        let h = or(ch, used.max(mnh));
        let rl = line(&rs, rg, &rcol, h, s.b.align_content, false);
        let mut r = In { h, ..Default::default() };
        let rtl = s.i.rtl;
        for (x, (aw, nat)) in it.iter().zip(geo) {
            let (cx0, ry0) = (cl[x.c.0 as usize].0, rl[x.r.0 as usize].0);
            let ah = rl[x.r.1 as usize - 1].1 - ry0;
            let (m, _) = self.edges(&x.s, aw);
            let (ja, al) = (just(&x.s), self.self_align(s, &x.s));
            let cx = self.cell_cx(x, aw, ah, ja, al);
            let f = match nat {
                Some(f) if (nan(cx.fh) || (f.h - cx.fh).abs() < 0.01) && matches!(x.s.b.h, Size::Auto) && (f.w - or(cx.fw, f.w)).abs() < 0.01 => f,
                _ => self.item_block(x.b, &x.s, &x.ks, &cx),
            };
            let place = |a: Align, free: f32, m0: f32, m1: f32, rtl: bool| -> f32 {
                let room = free - z(m0) - z(m1);
                if (nan(m0) || nan(m1)) && room > 0.0 {
                    return match (nan(m0), nan(m1)) {
                        (true, true) => room / 2.0,
                        (true, false) => room,
                        _ => z(m0),
                    };
                }
                z(m0)
                    + match a {
                        Align::Center => room / 2.0,
                        Align::End | Align::FlexEnd | Align::SelfEnd => if rtl { 0.0 } else { room },
                        Align::Right => room,
                        _ if rtl => room,
                        _ => 0.0,
                    }
            };
            let mut px = cx0 + place(ja, aw - f.w, m[3], m[1], rtl);
            if rtl {
                px = cw - (cx0 + aw) + (px - cx0);
            }
            let mut py = ry0 + place(al, ah - f.h, m[0], m[2], false);
            if matches!(al, Align::Baseline) {
                py = ry0 + rowbase.get(&x.r.0).copied().unwrap_or(0.0) - or(f.base, f.h);
            }
            let (dx, dy) = self.relative(&x.s, aw, ah);
            let (px, py) = (px + dx, py + dy);
            self.lift(&f, px, py, &mut r.oof);
            if nan(r.base) {
                r.base = py + or(f.base, f.h);
            }
            r.last = py + or(f.last, f.h);
            r.kids.push(Kid { x: px, y: py, f, fixed: false });
        }
        for o in oofs {
            // Posição estática: a área declarada, se houver.
            let q = self.style(o);
            let (mut x, mut y) = (0.0, 0.0);
            if let Some(g) = &q.g {
                if let Ok(c) = Self::gline(&ax[0].names, ax[0].t.len() as i32, &g.place[0], false) {
                    x = cl.get((c + off.0).max(0) as usize).map_or(0.0, |v| v.0);
                }
                if let Ok(c) = Self::gline(&ax[1].names, ax[1].t.len() as i32, &g.place[2], false) {
                    y = rl.get((c + off.1).max(0) as usize).map_or(0.0, |v| v.0);
                }
            }
            let (ja, al) = (just(&q), self.self_align(s, &q));
            if matches!(ja, Align::Center | Align::End) || matches!(al, Align::Center | Align::End) {
                let mut cx = Cx::new(cw, h);
                cx.shrink = true;
                let f = self.block(o, &cx, None);
                match ja {
                    Align::Center => x += (cw - x - f.w) / 2.0,
                    Align::End => x = cw - f.w,
                    _ => {}
                }
                match al {
                    Align::Center => y += (h - y - f.h) / 2.0,
                    Align::End => y = h - f.h,
                    _ => {}
                }
            }
            r.oof.push(Oof { b: o, x, y, fixed: q.b.position == Position::Fixed });
        }
        r
    }
    fn cell_cx(&mut self, x: &Item, aw: f32, ah: f32, ja: Align, al: Align) -> Cx {
        let (m, bp) = self.edges(&x.s, aw);
        let atomic = x.b.p == Part::Main && Self::atomic(self.d, x.b.n) || x.s.b.ratio.is_some() && !matches!(x.s.b.h, Size::Auto);
        let mut cx = Cx::new(aw, ah);
        let st = |a: Align| matches!(a, Align::Stretch) || matches!(a, Align::Normal | Align::Auto) && !atomic;
        cx.shrink = true;
        if st(ja) && matches!(x.s.b.w, Size::Auto) && !nan(m[1]) && !nan(m[3]) {
            cx.fw = self.clamp_w(x.b, &x.s, (aw - m[1] - m[3]).max(0.0), aw, bp[1] + bp[3]);
        }
        if st(al) && !nan(ah) && matches!(x.s.b.h, Size::Auto) && !nan(m[0]) && !nan(m[2]) && x.s.b.ratio.is_none() {
            cx.fh = self.clamp_h(&x.s, (ah - m[0] - m[2]).max(0.0), ah, bp[0] + bp[2]);
        }
        cx
    }
}
