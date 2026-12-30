//! Divisão de valores CSS em componentes e aritmética de comprimentos.

use std::rc::Rc;

/// Avança sobre string, função/parênteses ou escape a partir de `i`.
fn skip(b: &[u8], i: usize) -> usize {
    match b[i] {
        q @ (b'"' | b'\'') => {
            let mut j = i + 1;
            while j < b.len() {
                if b[j] == b'\\' {
                    j += 2;
                    continue;
                }
                if b[j] == q {
                    return j + 1;
                }
                j += 1;
            }
            b.len()
        }
        b'(' | b'[' | b'{' => {
            let mut j = i + 1;
            while j < b.len() {
                match b[j] {
                    b')' | b']' | b'}' => return j + 1,
                    b'"' | b'\'' | b'(' | b'[' | b'{' => j = skip(b, j),
                    b'\\' => j += 2,
                    _ => j += 1,
                }
            }
            b.len()
        }
        b'\\' => (i + 2).min(b.len()),
        _ => i + 1,
    }
}

/// Divide no separador, ignorando parênteses e strings.
pub fn split(s: &str, sep: u8) -> Vec<&str> {
    let b = s.as_bytes();
    let (mut i, mut st) = (0, 0);
    let mut out = vec![];
    while i < b.len() {
        if b[i] == sep {
            out.push(s[st..i].trim());
            i += 1;
            st = i;
        } else {
            i = skip(b, i).min(b.len());
        }
    }
    out.push(s[st.min(s.len())..].trim());
    out
}

/// Componentes separados por espaço; `/` e `,` viram componentes próprios.
pub fn parts(s: &str) -> Vec<&str> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(4);
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b[i] == b'/' || b[i] == b',' {
            out.push(&s[i..i + 1]);
            i += 1;
            continue;
        }
        let st = i;
        while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b'/' && b[i] != b',' {
            i = skip(b, i).min(b.len());
        }
        out.push(&s[st..i]);
    }
    out
}

/// `nome(args)` → `(nome, args)`; nome comparável sem caixa pelo chamador.
pub fn func(s: &str) -> Option<(&str, &str)> {
    let o = s.find('(')?;
    if !s.ends_with(')') || o == 0 {
        return None;
    }
    Some((&s[..o], s[o + 1..s.len() - 1].trim()))
}

pub fn unquote(s: &str) -> String {
    let s = s.trim();
    let b = s.as_bytes();
    let inner = if b.len() >= 2 && (b[0] == b'"' || b[0] == b'\'') && b[b.len() - 1] == b[0] { &s[1..s.len() - 1] } else { s };
    unescape(inner)
}
pub fn unescape(s: &str) -> String {
    if !s.contains('\\') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let mut v = 0u32;
        let mut n = 0;
        while n < 6 {
            match it.peek().and_then(|c| c.to_digit(16)) {
                Some(d) => {
                    v = v * 16 + d;
                    n += 1;
                    it.next();
                }
                None => break,
            }
        }
        if n > 0 {
            if it.peek().is_some_and(|c| c.is_ascii_whitespace()) {
                it.next();
            }
            out.push(char::from_u32(v).filter(|c| *c != '\0').unwrap_or('\u{fffd}'));
        } else if let Some(c) = it.next() {
            if c != '\n' {
                out.push(c)
            }
        }
    }
    out
}
pub fn url(s: &str) -> Option<String> {
    let (n, a) = func(s)?;
    if n.eq_ignore_ascii_case("url") || n.eq_ignore_ascii_case("src") {
        Some(unquote(a))
    } else {
        None
    }
}

/// Unidades relativas no momento do cálculo.
#[derive(Clone, Copy)]
pub struct Units {
    pub em: f32,
    pub rem: f32,
    pub vw: f32,
    pub vh: f32,
    pub lh: f32,
    pub cqw: f32,
    pub cqh: f32,
}

#[derive(Clone, PartialEq, Debug)]
pub enum LenPct {
    Px(f32),
    Pct(f32),
    Calc(Rc<Node>),
}
#[derive(Clone, PartialEq, Debug)]
pub enum Node {
    /// `px + pct%`
    Lin(f32, f32),
    Num(f32),
    Sum(Vec<Node>),
    Scale(Box<Node>, f32),
    Min(Vec<Node>),
    Max(Vec<Node>),
    Round(u8, Box<Node>, Box<Node>),
    Abs(Box<Node>),
}
impl Node {
    fn eval(&self, base: f32) -> f32 {
        match self {
            Node::Lin(p, c) => p + c * base / 100.0,
            Node::Num(n) => *n,
            Node::Sum(v) => v.iter().map(|n| n.eval(base)).sum(),
            Node::Scale(n, k) => n.eval(base) * k,
            Node::Min(v) => v.iter().map(|n| n.eval(base)).fold(f32::INFINITY, f32::min),
            Node::Max(v) => v.iter().map(|n| n.eval(base)).fold(f32::NEG_INFINITY, f32::max),
            Node::Round(m, a, b) => round(*m, a.eval(base), b.eval(base)),
            Node::Abs(a) => a.eval(base).abs(),
        }
    }
    fn constant(&self) -> bool {
        match self {
            Node::Lin(_, p) => *p == 0.0,
            Node::Num(_) => true,
            Node::Sum(v) | Node::Min(v) | Node::Max(v) => v.iter().all(|n| n.constant()),
            Node::Scale(n, _) | Node::Abs(n) => n.constant(),
            Node::Round(_, a, b) => a.constant() && b.constant(),
        }
    }
    fn is_num(&self) -> bool {
        match self {
            Node::Num(_) => true,
            Node::Lin(..) => false,
            Node::Sum(v) | Node::Min(v) | Node::Max(v) => v.iter().all(|n| n.is_num()),
            Node::Scale(n, _) | Node::Abs(n) => n.is_num(),
            Node::Round(_, a, _) => a.is_num(),
        }
    }
}
fn round(m: u8, a: f32, b: f32) -> f32 {
    if b == 0.0 {
        return a;
    }
    match m {
        1 => (a / b).ceil() * b,
        2 => (a / b).floor() * b,
        3 => (a / b).trunc() * b,
        4 => a - b * (a / b).floor(),
        5 => a % b,
        _ => (a / b).round() * b,
    }
}

impl LenPct {
    #[inline]
    pub fn resolve(&self, base: f32) -> f32 {
        match self {
            LenPct::Px(v) => *v,
            LenPct::Pct(p) => p * base / 100.0,
            LenPct::Calc(n) => n.eval(base),
        }
    }
    pub fn has_pct(&self) -> bool {
        match self {
            LenPct::Px(_) => false,
            LenPct::Pct(_) => true,
            LenPct::Calc(n) => !n.constant(),
        }
    }
    pub fn is_zero(&self) -> bool {
        matches!(self, LenPct::Px(v) | LenPct::Pct(v) if *v == 0.0)
    }
    pub const ZERO: LenPct = LenPct::Px(0.0);
    fn from(n: Node) -> LenPct {
        match n {
            Node::Lin(p, 0.0) => LenPct::Px(p),
            Node::Lin(0.0, c) => LenPct::Pct(c),
            n if n.constant() => LenPct::Px(n.eval(0.0)),
            n => LenPct::Calc(Rc::new(n)),
        }
    }
}

/// Número + unidade no início de `s`.
pub fn number(s: &str) -> Option<(f32, &str)> {
    let b = s.as_bytes();
    let mut i = 0;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        i += 1;
    }
    let ds = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i < b.len() && b[i] == b'.' && b.get(i + 1).is_some_and(|c| c.is_ascii_digit()) {
        i += 1;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
    }
    if i == ds {
        return None;
    }
    if i < b.len() && (b[i] | 32) == b'e' {
        let mut j = i + 1;
        if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
            j += 1;
        }
        if j < b.len() && b[j].is_ascii_digit() {
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            i = j;
        }
    }
    Some((s[..i].parse().ok()?, &s[i..]))
}

fn unit_px(v: f32, u: &str, un: &Units) -> Option<f32> {
    let mut buf = [0u8; 5];
    let n = u.len();
    if n == 0 || n > 5 {
        return None;
    }
    buf[..n].copy_from_slice(u.as_bytes());
    buf[..n].make_ascii_lowercase();
    Some(match &buf[..n] {
        b"px" => v,
        b"em" => v * un.em,
        b"rem" => v * un.rem,
        b"vw" | b"svw" | b"lvw" | b"dvw" | b"vi" => v * un.vw / 100.0,
        b"vh" | b"svh" | b"lvh" | b"dvh" | b"vb" => v * un.vh / 100.0,
        b"vmin" => v * un.vw.min(un.vh) / 100.0,
        b"vmax" => v * un.vw.max(un.vh) / 100.0,
        b"cqw" | b"cqi" => v * un.cqw / 100.0,
        b"cqh" | b"cqb" => v * un.cqh / 100.0,
        b"cqmin" => v * un.cqw.min(un.cqh) / 100.0,
        b"cqmax" => v * un.cqw.max(un.cqh) / 100.0,
        b"ex" => v * un.em * 0.519,
        b"ch" => v * un.em * 0.556,
        b"ic" => v * un.em,
        b"cap" => v * un.em * 0.7,
        b"lh" | b"rlh" => v * un.lh,
        b"pt" => v * 4.0 / 3.0,
        b"pc" => v * 16.0,
        b"in" => v * 96.0,
        b"cm" => v * 96.0 / 2.54,
        b"mm" => v * 96.0 / 25.4,
        b"q" => v * 96.0 / 101.6,
        _ => return None,
    })
}

/// Comprimento ou porcentagem, incluindo `calc()` e companhia.
pub fn length(s: &str, u: &Units) -> Option<LenPct> {
    length_q(s, u, false)
}
pub fn length_q(s: &str, u: &Units, unitless: bool) -> Option<LenPct> {
    if let Some((v, r)) = number(s) {
        return match r {
            "" => (v == 0.0 || unitless).then_some(LenPct::Px(v)),
            "%" => Some(LenPct::Pct(v)),
            r => unit_px(v, r, u).map(LenPct::Px),
        };
    }
    let n = math(s, u)?;
    if n.is_num() {
        return None;
    }
    Some(LenPct::from(n))
}
/// Número puro, também via `calc()`.
pub fn num(s: &str) -> Option<f32> {
    if let Some((v, r)) = number(s) {
        return r.is_empty().then_some(v);
    }
    let n = math(s, &Units { em: 16.0, rem: 16.0, vw: 0.0, vh: 0.0, lh: 16.0, cqw: 0.0, cqh: 0.0 })?;
    n.is_num().then(|| n.eval(0.0))
}
/// Número ou porcentagem (100% = 1).
pub fn num_pct(s: &str) -> Option<f32> {
    if let Some((v, "%")) = number(s) {
        return Some(v / 100.0);
    }
    if let Some(v) = num(s) {
        return Some(v);
    }
    match math(s, &Units { em: 16.0, rem: 16.0, vw: 0.0, vh: 0.0, lh: 16.0, cqw: 0.0, cqh: 0.0 })? {
        Node::Lin(0.0, p) => Some(p / 100.0),
        _ => None,
    }
}
pub fn angle(s: &str) -> Option<f32> {
    if let Some((v, r)) = number(s) {
        return Some(match r.to_ascii_lowercase().as_str() {
            "deg" => v,
            "rad" => v.to_degrees(),
            "grad" => v * 0.9,
            "turn" => v * 360.0,
            "" if v == 0.0 => 0.0,
            _ => return None,
        });
    }
    // calc(): ângulos entram como números em graus.
    let (n, a) = func(s)?;
    if !n.eq_ignore_ascii_case("calc") {
        return None;
    }
    let mut out = String::new();
    for p in a.split_inclusive([' ', '(', ')']) {
        let t = p.trim_end_matches([' ', '(', ')']);
        match angle(t) {
            Some(v) if !t.is_empty() => {
                out.push_str(&v.to_string());
                out.push_str(&p[t.len()..])
            }
            _ => out.push_str(p),
        }
    }
    num(&format!("calc({out})"))
}
pub fn time_ms(s: &str) -> Option<f32> {
    let (v, r) = number(s)?;
    match r {
        "s" | "S" => Some(v * 1000.0),
        "ms" => Some(v),
        _ => None,
    }
}

/// Função matemática (`calc`, `min`, `max`, `clamp`, ...).
pub fn math(s: &str, u: &Units) -> Option<Node> {
    let (n, a) = func(s)?;
    let args = || -> Option<Vec<Node>> { split(a, b',').into_iter().map(|x| expr(x, u)).collect() };
    let fold = |n: Node| if n.constant() { if n.is_num() { Node::Num(n.eval(0.0)) } else { Node::Lin(n.eval(0.0), 0.0) } } else { n };
    let n = n.to_ascii_lowercase();
    Some(fold(match n.as_str() {
        "calc" | "-webkit-calc" | "" => return expr(a, u),
        "min" => Node::Min(args()?),
        "max" => Node::Max(args()?),
        "clamp" => {
            let mut v = args()?;
            if v.len() != 3 {
                return None;
            }
            let hi = v.pop()?;
            let mid = v.pop()?;
            let lo = v.pop()?;
            Node::Max(vec![lo, Node::Min(vec![mid, hi])])
        }
        "round" | "mod" | "rem" => {
            let mut p = split(a, b',');
            let mut m = match n.as_str() {
                "mod" => 4,
                "rem" => 5,
                _ => 0,
            };
            if let Some(k) = ["nearest", "up", "down", "to-zero"].iter().position(|x| *x == p[0]) {
                m = k as u8;
                p.remove(0);
            }
            let x = expr(p.first()?, u)?;
            let y = p.get(1).map_or(Some(Node::Num(1.0)), |y| expr(y, u))?;
            Node::Round(m, Box::new(x), Box::new(y))
        }
        "abs" => Node::Abs(Box::new(expr(a, u)?)),
        "sign" => Node::Num(expr(a, u)?.eval(0.0).signum()),
        "sqrt" => Node::Num(expr(a, u)?.eval(0.0).sqrt()),
        "sin" | "cos" | "tan" => {
            let v = angle(a).map(f32::to_radians).or_else(|| Some(expr(a, u)?.eval(0.0)))?;
            Node::Num(match n.as_str() {
                "sin" => v.sin(),
                "cos" => v.cos(),
                _ => v.tan(),
            })
        }
        "pow" => {
            let v = args()?;
            Node::Num(v.first()?.eval(0.0).powf(v.get(1)?.eval(0.0)))
        }
        "env" | "constant" => match split(a, b',').get(1) {
            Some(d) => expr(d, u)?,
            None => Node::Lin(0.0, 0.0),
        },
        _ => return None,
    }))
}

fn expr(s: &str, u: &Units) -> Option<Node> {
    let mut p = Px { s, i: 0, u };
    let n = p.sum()?;
    p.ws();
    (p.i == s.len()).then_some(n)
}
struct Px<'a> {
    s: &'a str,
    i: usize,
    u: &'a Units,
}
impl Px<'_> {
    fn ws(&mut self) {
        let b = self.s.as_bytes();
        while self.i < b.len() && b[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
    }
    fn peek(&self) -> u8 {
        self.s.as_bytes().get(self.i).copied().unwrap_or(0)
    }
    fn sum(&mut self) -> Option<Node> {
        let mut v = vec![self.prod()?];
        loop {
            self.ws();
            let c = self.peek();
            if c != b'+' && c != b'-' {
                break;
            }
            self.i += 1;
            let n = self.prod()?;
            v.push(if c == b'-' { scale(n, -1.0) } else { n });
        }
        if v.len() == 1 {
            return v.pop();
        }
        // Dobra termos lineares e números.
        if v.iter().all(|n| matches!(n, Node::Num(_))) {
            return Some(Node::Num(v.iter().map(|n| n.eval(0.0)).sum()));
        }
        let (mut a, mut b) = (0.0, 0.0);
        let mut rest = vec![];
        for n in v {
            match n {
                Node::Lin(p, q) => {
                    a += p;
                    b += q
                }
                Node::Num(0.0) => {}
                Node::Num(_) => return None,
                n => rest.push(n),
            }
        }
        if rest.is_empty() {
            return Some(Node::Lin(a, b));
        }
        rest.push(Node::Lin(a, b));
        Some(Node::Sum(rest))
    }
    fn prod(&mut self) -> Option<Node> {
        let mut n = self.atom()?;
        loop {
            self.ws();
            let c = self.peek();
            if c != b'*' && c != b'/' {
                return Some(n);
            }
            self.i += 1;
            let m = self.atom()?;
            if c == b'/' {
                let d = m.eval(0.0);
                if !m.is_num() && !n.is_num() {
                    // comprimento/comprimento = razão
                    n = Node::Num(n.eval(0.0) / d);
                    continue;
                }
                if !m.is_num() || d == 0.0 {
                    return None;
                }
                n = scale(n, 1.0 / d);
            } else if m.is_num() {
                n = scale(n, m.eval(0.0));
            } else if n.is_num() {
                n = scale(m, n.eval(0.0));
            } else {
                return None;
            }
        }
    }
    fn atom(&mut self) -> Option<Node> {
        self.ws();
        let r = &self.s[self.i..];
        let b = r.as_bytes();
        if b.is_empty() {
            return None;
        }
        if b[0] == b'(' {
            let e = skip(b, 0);
            self.i += e;
            return expr(&r[1..e - 1], self.u);
        }
        if let Some((v, rest)) = number(r) {
            let e = rest.find(|c: char| !(c.is_ascii_alphabetic() || c == '%')).unwrap_or(rest.len());
            let unit = &rest[..e];
            self.i = self.s.len() - rest.len() + e;
            return Some(match unit {
                "" => Node::Num(v),
                "%" => Node::Lin(0.0, v),
                un => Node::Lin(unit_px(v, un, self.u)?, 0.0),
            });
        }
        let (neg, off) = if b[0] == b'-' && b.get(1) != Some(&b'w') { (true, 1) } else { (false, 0) };
        let id = r[off..].find(|c: char| !(c.is_ascii_alphanumeric() || c == '-')).map_or(r.len(), |x| x + off);
        if b.get(id) == Some(&b'(') {
            let e = skip(b, id);
            self.i += e;
            let n = math(&r[off..e], self.u)?;
            return Some(if neg { scale(n, -1.0) } else { n });
        }
        self.i += id;
        match r[..id].to_ascii_lowercase().as_str() {
            "pi" => Some(Node::Num(std::f32::consts::PI)),
            "e" => Some(Node::Num(std::f32::consts::E)),
            "infinity" => Some(Node::Num(f32::MAX)),
            "-infinity" => Some(Node::Num(f32::MIN)),
            _ => None,
        }
    }
}
fn scale(n: Node, k: f32) -> Node {
    match n {
        Node::Lin(a, b) => Node::Lin((a * k).clamp(-3.3e7, 3.3e7), b * k),
        Node::Num(a) => Node::Num(a * k),
        n => Node::Scale(Box::new(n), k),
    }
}

/// Formata número como o CSSOM (até 4 casas, sem zeros à direita).
pub fn fmt(v: f32) -> String {
    let r = (v * 10000.0).round() / 10000.0;
    if r == r.trunc() {
        format!("{}", r as i64)
    } else {
        format!("{r}")
    }
}
impl LenPct {
    pub fn css(&self) -> String {
        match self {
            LenPct::Px(v) => fmt(*v) + "px",
            LenPct::Pct(v) => fmt(*v) + "%",
            LenPct::Calc(n) => match &**n {
                Node::Lin(p, c) => format!("calc({}% + {}px)", fmt(*c), fmt(*p)),
                _ => "calc(0px)".into(),
            },
        }
    }
}
