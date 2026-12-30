//! Seletores: parser, especificidade e casamento da direita para a esquerda,
//! com filtro de Bloom de ancestrais para rejeição barata.

use super::value::{split, unescape, unquote};
use crate::atom::{self, Atom};
use crate::dom::{flag, Document, Kind, NodeId, Ns};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Comb {
    Desc,
    Child,
    Next,
    Later,
    /// Atravessa para a árvore do host (`::slotted`/`::part` internos).
    None,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum PseudoEl {
    None,
    Before,
    After,
    Marker,
    Placeholder,
    Selection,
    /// Reconhecido mas sem efeito.
    Other,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AttrOp {
    Has,
    Eq,
    Word,
    Dash,
    Prefix,
    Suffix,
    Sub,
}
#[derive(Debug)]
pub enum Simple {
    Attr { name: Atom, op: AttrOp, val: Box<str>, ci: bool },
    Is(Vec<Selector>, bool),
    Not(Vec<Selector>),
    Has(Vec<(Comb, Selector)>),
    Nth { a: i32, b: i32, last: bool, of_type: bool, of: Vec<Selector> },
    Host(Vec<Selector>),
    HostContext(Vec<Selector>),
    Slotted(Vec<Selector>),
    Part(Atom),
    Lang(Box<str>),
    Dir(bool),
    Flag(u32),
    Root,
    Empty,
    Link,
    Checked,
    Disabled,
    Enabled,
    Required,
    Optional,
    ReadOnly,
    ReadWrite,
    PlaceholderShown,
    Indeterminate,
    Default,
    Valid,
    Invalid,
    Defined,
    Scope,
    Open,
    Never,
}
#[derive(Debug, Default)]
pub struct Compound {
    pub tag: Atom,
    pub id: Atom,
    pub classes: Vec<Atom>,
    pub rest: Vec<Simple>,
}
#[derive(Debug)]
pub struct Selector {
    /// `parts[0]` é o sujeito; `comb` liga ao composto seguinte à esquerda.
    pub parts: Vec<(Compound, Comb)>,
    pub spec: u32,
    pub pseudo: PseudoEl,
    /// Hashes de nomes exigidos em ancestrais (para o Bloom).
    pub anc: [u32; 3],
}

pub struct SelParser<'a> {
    s: &'a str,
    i: usize,
}

const SPEC_ID: u32 = 1 << 16;
const SPEC_CLASS: u32 = 1 << 8;

/// Lista separada por vírgula. `None` se algum seletor é inválido (a regra
/// inteira cai, como manda o padrão).
pub fn parse_list(s: &str) -> Option<Vec<Selector>> {
    split(s, b',').into_iter().map(parse_one).collect()
}
/// Lista tolerante de `:is()`/`:where()`.
fn parse_forgiving(s: &str) -> Vec<Selector> {
    split(s, b',').into_iter().filter_map(parse_one).collect()
}
pub fn parse_one(s: &str) -> Option<Selector> {
    let mut p = SelParser { s: s.trim(), i: 0 };
    let r = p.complex()?;
    (p.i == p.s.len()).then_some(r)
}

pub fn hash(a: Atom, kind: u32) -> u32 {
    (a.0.wrapping_mul(0x9E37_79B1) ^ kind.wrapping_mul(0x85EB_CA77)) | 1
}

impl SelParser<'_> {
    fn b(&self) -> u8 {
        self.s.as_bytes().get(self.i).copied().unwrap_or(0)
    }
    fn ident(&mut self) -> Option<Atom> {
        let b = self.s.as_bytes();
        let st = self.i;
        let mut esc = false;
        while self.i < b.len() {
            let c = b[self.i];
            if c == b'\\' {
                esc = true;
                self.i += 1;
                if self.i < b.len() {
                    self.i += 1;
                    while self.i < b.len() && !self.s.is_char_boundary(self.i) {
                        self.i += 1;
                    }
                }
            } else if c.is_ascii_alphanumeric() || c == b'-' || c == b'_' || c >= 0x80 {
                self.i += 1;
            } else {
                // espaço que termina um escape hexadecimal
                if esc && c == b' ' && hex_escape_open(&self.s[st..self.i]) {
                    self.i += 1;
                    continue;
                }
                break;
            }
        }
        if st == self.i {
            return None;
        }
        let r = &self.s[st..self.i];
        Some(if esc { Atom::new(&unescape(r)) } else { Atom::new(r) })
    }
    fn args(&mut self) -> Option<&str> {
        // em '('
        let st = self.i + 1;
        let mut depth = 0;
        let b = self.s.as_bytes();
        let mut q = 0;
        while self.i < b.len() {
            let c = b[self.i];
            if q != 0 {
                if c == b'\\' {
                    self.i += 1
                } else if c == q {
                    q = 0
                }
            } else {
                match c {
                    b'"' | b'\'' => q = c,
                    b'(' => depth += 1,
                    b')' => {
                        depth -= 1;
                        if depth == 0 {
                            self.i += 1;
                            return Some(self.s[st..self.i - 1].trim());
                        }
                    }
                    b'\\' => self.i += 1,
                    _ => {}
                }
            }
            self.i += 1;
        }
        None
    }
    fn complex(&mut self) -> Option<Selector> {
        let mut seq: Vec<(Compound, Comb)> = vec![];
        let mut spec = 0;
        let mut pseudo = PseudoEl::None;
        loop {
            let mut c = Compound::default();
            let st = self.i;
            self.compound(&mut c, &mut spec, &mut pseudo)?;
            if st == self.i {
                return None;
            }
            let ws = self.b().is_ascii_whitespace();
            while self.b().is_ascii_whitespace() {
                self.i += 1;
            }
            let comb = match self.b() {
                0 => {
                    seq.push((c, Comb::None));
                    break;
                }
                b'>' => Comb::Child,
                b'+' => Comb::Next,
                b'~' => Comb::Later,
                _ if ws => {
                    seq.push((c, Comb::Desc));
                    continue;
                }
                _ => return None,
            };
            self.i += 1;
            while self.b().is_ascii_whitespace() {
                self.i += 1;
            }
            seq.push((c, comb));
        }
        // comb de cada composto passa a ligar ao da esquerda.
        let n = seq.len();
        let mut parts = Vec::with_capacity(n);
        let combs: Vec<Comb> = seq.iter().map(|x| x.1).collect();
        for (i, (c, _)) in seq.into_iter().enumerate().rev() {
            parts.push((c, if i == 0 { Comb::None } else { combs[i - 1] }));
        }
        let mut anc = [0; 3];
        let mut k = 0;
        let mut via = parts[0].1;
        for (c, cb) in parts.iter().skip(1) {
            if matches!(via, Comb::Desc | Comb::Child) {
                let mut add = |h: u32| {
                    if k < 3 {
                        anc[k] = h;
                        k += 1;
                    }
                };
                if !c.id.is_empty() {
                    add(hash(c.id, 1))
                } else if let Some(&x) = c.classes.first() {
                    add(hash(x, 2))
                } else if !c.tag.is_empty() {
                    add(hash(Atom::lower(c.tag.s()), 3))
                }
            }
            via = *cb;
        }
        Some(Selector { parts, spec, pseudo, anc })
    }
    fn compound(&mut self, c: &mut Compound, spec: &mut u32, pe: &mut PseudoEl) -> Option<()> {
        // namespace: `svg|a`, `*|a`
        if self.b() == b'*' {
            self.i += 1;
            if self.b() == b'|' {
                self.i += 1;
            }
        }
        if self.b() == b'&' {
            self.i += 1;
            c.rest.push(Simple::Scope);
        }
        if let Some(t) = self.ident() {
            if self.b() == b'|' && self.s.as_bytes().get(self.i + 1) != Some(&b'=') {
                self.i += 1;
                if self.b() == b'*' {
                    self.i += 1;
                } else {
                    c.tag = self.ident()?;
                }
            } else {
                c.tag = t;
            }
            *spec += 1;
        }
        loop {
            match self.b() {
                b'#' => {
                    self.i += 1;
                    let id = self.ident()?;
                    if c.id.is_empty() || c.id == id {
                        c.id = id;
                    } else {
                        c.rest.push(Simple::Never);
                    }
                    *spec += SPEC_ID;
                }
                b'.' => {
                    self.i += 1;
                    c.classes.push(self.ident()?);
                    *spec += SPEC_CLASS;
                }
                b'&' => {
                    self.i += 1;
                    c.rest.push(Simple::Scope);
                }
                b'[' => {
                    c.rest.push(self.attr()?);
                    *spec += SPEC_CLASS;
                }
                b':' => {
                    self.i += 1;
                    let el = self.b() == b':';
                    if el {
                        self.i += 1;
                    }
                    let name = Atom::lower(self.ident()?.s());
                    let arg = if self.b() == b'(' { Some(self.args()?.to_string()) } else { None };
                    self.pseudo(c, spec, pe, name.s(), arg.as_deref(), el)?;
                }
                _ => return Some(()),
            }
        }
    }
    fn attr(&mut self) -> Option<Simple> {
        self.i += 1;
        let st = self.i;
        let b = self.s.as_bytes();
        let mut q = 0;
        while self.i < b.len() && (q != 0 || b[self.i] != b']') {
            let c = b[self.i];
            if q != 0 {
                if c == b'\\' {
                    self.i += 1
                } else if c == q {
                    q = 0
                }
            } else if c == b'"' || c == b'\'' {
                q = c
            }
            self.i += 1;
        }
        if self.i >= b.len() {
            return None;
        }
        let t = self.s[st..self.i].trim();
        self.i += 1;
        let Some(eq) = t.find('=') else {
            let n = t.trim_start_matches("*|").trim_start_matches('|');
            return Some(Simple::Attr { name: Atom::new(&unescape(n)), op: AttrOp::Has, val: "".into(), ci: false });
        };
        let (mut k, mut v) = (&t[..eq], t[eq + 1..].trim());
        let op = match k.as_bytes().last()? {
            b'~' => AttrOp::Word,
            b'|' => AttrOp::Dash,
            b'^' => AttrOp::Prefix,
            b'$' => AttrOp::Suffix,
            b'*' => AttrOp::Sub,
            _ => AttrOp::Eq,
        };
        if op != AttrOp::Eq {
            k = &k[..k.len() - 1];
        }
        let mut ci = false;
        if let Some(r) = v.strip_suffix([' ', '"', '\'']).and(v.rsplit_once(['"', '\''])).map(|x| x.1.trim()) {
            if r.eq_ignore_ascii_case("i") || r.eq_ignore_ascii_case("s") {
                ci = r.eq_ignore_ascii_case("i");
            }
        }
        if v.len() > 2 && (v.starts_with('"') || v.starts_with('\'')) && !v.ends_with(v.chars().next().unwrap()) {
            let f = v.chars().last().unwrap();
            if matches!(f, 'i' | 'I' | 's' | 'S') {
                ci = matches!(f, 'i' | 'I');
                v = v[..v.len() - 1].trim_end();
            }
        }
        let k = unescape(k.trim().trim_start_matches("*|"));
        // `type` compara sem caixa em HTML.
        let name = Atom::new(&k);
        ci |= matches!(name, atom::TYPE | atom::REL | atom::METHOD | atom::ALIGN | atom::LANG | atom::DIR);
        Some(Simple::Attr { name, op, val: unquote(v).into(), ci })
    }
    fn pseudo(&mut self, c: &mut Compound, spec: &mut u32, pe: &mut PseudoEl, n: &str, arg: Option<&str>, el: bool) -> Option<()> {
        let maxs = |v: &[Selector]| v.iter().map(|s| s.spec).max().unwrap_or(0);
        if el || matches!(n, "before" | "after" | "first-line" | "first-letter") {
            match n {
                "before" => *pe = PseudoEl::Before,
                "after" => *pe = PseudoEl::After,
                "marker" => *pe = PseudoEl::Marker,
                "placeholder" | "-webkit-input-placeholder" | "-moz-placeholder" => *pe = PseudoEl::Placeholder,
                "selection" | "-moz-selection" => *pe = PseudoEl::Selection,
                "slotted" => {
                    let l = parse_list(arg?)?;
                    *spec += maxs(&l);
                    c.rest.push(Simple::Slotted(l));
                }
                "part" => c.rest.push(Simple::Part(Atom::new(arg?.split_whitespace().next()?))),
                "-moz-focus-inner" | "-moz-range-track" | "-moz-range-thumb" | "-moz-progress-bar" => return None,
                _ => *pe = PseudoEl::Other,
            }
            *spec += 1;
            return Some(());
        }
        let mut sp = SPEC_CLASS;
        let s = match n {
            "is" | "matches" | "-webkit-any" | "-moz-any" => {
                let l = parse_forgiving(arg?);
                sp = maxs(&l);
                Simple::Is(l, false)
            }
            "where" => {
                sp = 0;
                Simple::Is(parse_forgiving(arg?), true)
            }
            "not" => {
                let l = parse_list(arg?)?;
                sp = maxs(&l);
                Simple::Not(l)
            }
            "has" => {
                let mut l = vec![];
                for x in split(arg?, b',') {
                    let (cb, r) = match x.as_bytes().first()? {
                        b'>' => (Comb::Child, &x[1..]),
                        b'+' => (Comb::Next, &x[1..]),
                        b'~' => (Comb::Later, &x[1..]),
                        _ => (Comb::Desc, x),
                    };
                    l.push((cb, parse_one(r)?));
                }
                sp = l.iter().map(|x| x.1.spec).max().unwrap_or(0);
                Simple::Has(l)
            }
            "nth-child" | "nth-last-child" | "nth-of-type" | "nth-last-of-type" => {
                let a = arg?.to_ascii_lowercase();
                let (ab, of) = match a.find(" of ") {
                    Some(i) => (a[..i].to_string(), parse_list(&arg?[i + 4..])?),
                    None => (a, vec![]),
                };
                sp += maxs(&of);
                let (a, b) = parse_nth(&ab)?;
                Simple::Nth { a, b, last: n.contains("last"), of_type: n.ends_with("type"), of }
            }
            "first-child" => nth(false, false),
            "last-child" => nth(true, false),
            "first-of-type" => nth(false, true),
            "last-of-type" => nth(true, true),
            "only-child" => {
                c.rest.push(nth(false, false));
                nth(true, false)
            }
            "only-of-type" => {
                c.rest.push(nth(false, true));
                nth(true, true)
            }
            "host" => {
                let l = match arg {
                    Some(a) => parse_list(a)?,
                    None => vec![],
                };
                sp += maxs(&l);
                Simple::Host(l)
            }
            "host-context" => {
                let l = parse_list(arg?)?;
                sp += maxs(&l);
                Simple::HostContext(l)
            }
            "lang" => Simple::Lang(unquote(arg?).to_ascii_lowercase().into()),
            "dir" => Simple::Dir(arg?.eq_ignore_ascii_case("rtl")),
            "hover" => Simple::Flag(flag::HOVER),
            "active" => Simple::Flag(flag::ACTIVE),
            "focus" => Simple::Flag(flag::FOCUS),
            "focus-within" => Simple::Flag(flag::FOCUS_WITHIN),
            "focus-visible" | "-moz-focusring" => Simple::Flag(flag::FOCUS_VISIBLE),
            "target" => Simple::Flag(flag::TARGET),
            "root" => Simple::Root,
            "scope" => Simple::Scope,
            "empty" => Simple::Empty,
            "link" | "any-link" | "-webkit-any-link" => Simple::Link,
            "checked" => Simple::Checked,
            "disabled" => Simple::Disabled,
            "enabled" => Simple::Enabled,
            "required" => Simple::Required,
            "optional" => Simple::Optional,
            "read-only" | "-moz-read-only" => Simple::ReadOnly,
            "read-write" | "-moz-read-write" => Simple::ReadWrite,
            "placeholder-shown" | "-ms-input-placeholder" => Simple::PlaceholderShown,
            "indeterminate" => Simple::Indeterminate,
            "default" => Simple::Default,
            "valid" | "in-range" | "user-valid" => Simple::Valid,
            "invalid" | "out-of-range" | "user-invalid" | "-moz-ui-invalid" => Simple::Invalid,
            "defined" => Simple::Defined,
            "open" | "popover-open" | "modal" => Simple::Open,
            "visited" | "fullscreen" | "-webkit-full-screen" | "-moz-full-screen" | "-webkit-autofill" | "autofill" | "picture-in-picture"
            | "target-within" | "state" | "playing" | "paused" | "current" | "past" | "future" | "active-view-transition"
            | "active-view-transition-type" | "buffering" | "stalled" | "muted" | "seeking" => Simple::Never,
            _ => return None,
        };
        *spec += sp;
        c.rest.push(s);
        Some(())
    }
}
fn hex_escape_open(s: &str) -> bool {
    match s.rfind('\\') {
        Some(i) => {
            let t = &s[i + 1..];
            !t.is_empty() && t.len() <= 6 && t.bytes().all(|c| c.is_ascii_hexdigit())
        }
        None => false,
    }
}
fn nth(last: bool, of_type: bool) -> Simple {
    Simple::Nth { a: 0, b: 1, last, of_type, of: vec![] }
}
fn parse_nth(s: &str) -> Option<(i32, i32)> {
    let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    match s.as_str() {
        "odd" => return Some((2, 1)),
        "even" => return Some((2, 0)),
        _ => {}
    }
    if let Some(i) = s.find('n') {
        let a = match &s[..i] {
            "" | "+" => 1,
            "-" => -1,
            x => x.parse().ok()?,
        };
        let b = if i + 1 == s.len() { 0 } else { s[i + 1..].trim_start_matches('+').parse().ok()? };
        Some((a, b))
    } else {
        Some((0, s.trim_start_matches('+').parse().ok()?))
    }
}

/// Bloom contador simples de ancestrais: 1024 bits, reconstruído na descida.
pub struct Bloom(pub [u8; 1024]);
impl Bloom {
    pub fn new() -> Self {
        Bloom([0; 1024])
    }
    #[inline]
    pub fn add(&mut self, h: u32, d: i8) {
        for i in [h as usize & 1023, (h >> 12) as usize & 1023] {
            self.0[i] = self.0[i].saturating_add_signed(d);
        }
    }
    #[inline]
    pub fn maybe(&self, h: u32) -> bool {
        self.0[h as usize & 1023] != 0 && self.0[(h >> 12) as usize & 1023] != 0
    }
    pub fn node(&mut self, d: &Document, id: NodeId, sign: i8) {
        let Some(e) = d.el(id) else { return };
        if !e.id.is_empty() {
            self.add(hash(e.id, 1), sign);
        }
        for &c in &e.classes {
            self.add(hash(c, 2), sign);
        }
        self.add(hash(Atom::lower(d.n(id).name.s()), 3), sign);
    }
}

#[derive(Clone, Copy)]
pub struct Cx<'a> {
    pub d: &'a Document,
    /// Elemento `:scope` (querySelector); 0 = `:root`.
    pub scope: NodeId,
    /// Host da shadow tree de onde vem a regra; 0 = documento.
    pub host: NodeId,
}

impl Cx<'_> {
    pub fn matches(&self, id: NodeId, s: &Selector) -> bool {
        self.at(id, s, 0)
    }
    pub fn any(&self, id: NodeId, l: &[Selector]) -> bool {
        l.iter().any(|s| s.pseudo == PseudoEl::None && self.at(id, s, 0))
    }
    fn parent(&self, id: NodeId) -> NodeId {
        let p = self.d.n(id).parent;
        if p != 0 && self.d.n(p).kind == Kind::Element {
            return p;
        }
        // Dentro de uma shadow tree, `:host` é o pai do topo.
        if p != 0 && self.host != 0 && self.d.has(p, flag::SHADOW_ROOT) && self.d.host_of(p) == self.host {
            return self.host;
        }
        0
    }
    fn at(&self, id: NodeId, s: &Selector, i: usize) -> bool {
        let (c, comb) = &s.parts[i];
        if !self.compound(id, c) {
            return false;
        }
        let mut id = id;
        // `::slotted(x)` continua no slot.
        if i == 0 && c.rest.iter().any(|x| matches!(x, Simple::Slotted(_))) {
            id = self.d.ext_ref(id).map_or(0, |e| e.slot);
            if id == 0 {
                return false;
            }
            let mut rest = Compound::default();
            rest.tag = c.tag;
            if !self.compound(id, &rest) {
                return false;
            }
        }
        match comb {
            Comb::None => true,
            Comb::Desc => {
                let mut p = self.parent(id);
                while p != 0 {
                    if self.at(p, s, i + 1) {
                        return true;
                    }
                    if p == self.host {
                        return false;
                    }
                    p = self.parent(p);
                }
                false
            }
            Comb::Child => {
                let p = self.parent(id);
                p != 0 && self.at(p, s, i + 1)
            }
            Comb::Next => {
                let p = self.d.prev_el(id);
                p != 0 && self.at(p, s, i + 1)
            }
            Comb::Later => {
                let mut p = self.d.prev_el(id);
                while p != 0 {
                    if self.at(p, s, i + 1) {
                        return true;
                    }
                    p = self.d.prev_el(p);
                }
                false
            }
        }
    }
    fn compound(&self, id: NodeId, c: &Compound) -> bool {
        let n = self.d.n(id);
        let Some(e) = self.d.el(id) else { return false };
        let slotted = c.rest.iter().any(|x| matches!(x, Simple::Slotted(_)));
        // O host só é visível para `:host` dentro da própria shadow tree.
        if self.host != 0 && id == self.host && !c.rest.iter().any(|x| matches!(x, Simple::Host(_) | Simple::HostContext(_) | Simple::Is(..) | Simple::Scope))
        {
            return false;
        }
        if !slotted {
            if !c.tag.is_empty() && c.tag != n.name && !(c.tag.0 != n.name.0 && c.tag.s().eq_ignore_ascii_case(n.name.s())) {
                return false;
            }
        }
        if !c.id.is_empty() && c.id != e.id {
            return false;
        }
        for k in &c.classes {
            if !e.classes.contains(k) && !(self.d.quirks && e.classes.iter().any(|x| x.s().eq_ignore_ascii_case(k.s()))) {
                return false;
            }
        }
        c.rest.iter().all(|s| self.simple(id, s))
    }
    fn simple(&self, id: NodeId, s: &Simple) -> bool {
        let d = self.d;
        match s {
            Simple::Attr { name, op, val, ci } => {
                let v = match d.attr(id, *name) {
                    Some(v) => v,
                    None => {
                        // Seletores podem vir com caixa mista; HTML guarda minúsculas.
                        let l = Atom::lower(name.s());
                        match if l != *name { d.attr(id, l) } else { None } {
                            Some(v) => v,
                            None => return false,
                        }
                    }
                };
                if *op == AttrOp::Has {
                    return true;
                }
                let (lv, lx);
                let (v, x): (&str, &str) = if *ci {
                    lv = v.to_ascii_lowercase();
                    lx = val.to_ascii_lowercase();
                    (&lv, &lx)
                } else {
                    (v, val)
                };
                match op {
                    AttrOp::Eq => v == x,
                    AttrOp::Word => !x.is_empty() && v.split_ascii_whitespace().any(|w| w == x),
                    AttrOp::Dash => v == x || v.strip_prefix(x).is_some_and(|r| r.starts_with('-')),
                    AttrOp::Prefix => !x.is_empty() && v.starts_with(x),
                    AttrOp::Suffix => !x.is_empty() && v.ends_with(x),
                    AttrOp::Sub => !x.is_empty() && v.contains(x),
                    AttrOp::Has => true,
                }
            }
            Simple::Is(l, _) => self.any(id, l),
            Simple::Not(l) => !self.any(id, l),
            Simple::Has(l) => l.iter().any(|(cb, s)| {
                let cx = Cx { scope: id, ..*self };
                match cb {
                    Comb::Desc => d.descendants(id).any(|x| d.is_el(x) && cx.has_match(x, s, id)),
                    Comb::Child => d.children(id).any(|x| d.is_el(x) && cx.matches(x, s))
                        || s.parts.len() > 1 && d.descendants(id).any(|x| d.is_el(x) && cx.has_match(x, s, id)),
                    Comb::Next => {
                        let n = d.next_el(id);
                        n != 0 && (cx.matches(n, s) || s.parts.len() > 1 && d.descendants(n).any(|x| d.is_el(x) && cx.matches(x, s)))
                    }
                    _ => {
                        let mut n = d.next_el(id);
                        while n != 0 {
                            if cx.matches(n, s) {
                                return true;
                            }
                            n = d.next_el(n);
                        }
                        false
                    }
                }
            }),
            Simple::Nth { a, b, last, of_type, of } => {
                if d.n(id).parent == 0 {
                    return false;
                }
                if !of.is_empty() && !self.any(id, of) {
                    return false;
                }
                let name = d.n(id).name;
                let mut i = 1;
                let mut x = id;
                loop {
                    x = if *last { d.next_el(x) } else { d.prev_el(x) };
                    if x == 0 {
                        break;
                    }
                    if (!of_type || d.n(x).name == name) && (of.is_empty() || self.any(x, of)) {
                        i += 1;
                        if *a == 0 && i > *b {
                            return false;
                        }
                    }
                }
                let r = i - b;
                if *a == 0 {
                    r == 0
                } else {
                    r % a == 0 && r / a >= 0
                }
            }
            Simple::Host(l) => {
                self.host != 0 && id == self.host && (l.is_empty() || Cx { host: 0, ..*self }.any(id, l))
            }
            Simple::HostContext(l) => {
                if self.host == 0 || id != self.host {
                    return false;
                }
                let cx = Cx { host: 0, ..*self };
                let mut p = id;
                while p != 0 {
                    if d.is_el(p) && cx.any(p, l) {
                        return true;
                    }
                    p = d.flat_parent(p);
                }
                false
            }
            Simple::Slotted(l) => {
                let sl = d.ext_ref(id).map_or(0, |e| e.slot);
                sl != 0 && d.host_of(d.tree_root(sl)) == self.host && Cx { host: 0, ..*self }.any(id, l)
            }
            Simple::Part(p) => d.attr(id, atom::PART).is_some_and(|v| v.split_ascii_whitespace().any(|x| x == p.s())),
            Simple::Lang(l) => {
                let mut p = id;
                while p != 0 {
                    if let Some(v) = d.attr(p, atom::LANG) {
                        let v = v.to_ascii_lowercase();
                        return v == **l || v.strip_prefix(&**l).is_some_and(|r| r.starts_with('-'));
                    }
                    p = d.flat_parent(p);
                }
                false
            }
            Simple::Dir(rtl) => {
                let mut p = id;
                while p != 0 {
                    if let Some(v) = d.attr(p, atom::DIR) {
                        return v.eq_ignore_ascii_case("rtl") == *rtl;
                    }
                    p = d.flat_parent(p);
                }
                !rtl
            }
            Simple::Flag(f) => d.has(id, *f),
            Simple::Root => d.n(id).parent == d.root,
            Simple::Scope => {
                if self.scope != 0 {
                    id == self.scope || d.has(self.scope, flag::SHADOW_ROOT) && d.host_of(self.scope) == id
                } else {
                    d.n(id).parent == d.root
                }
            }
            Simple::Empty => !d.children(id).any(|c| match d.n(c).kind {
                Kind::Element => true,
                Kind::Text => !d.data(c).is_empty(),
                _ => false,
            }),
            Simple::Link => matches!(d.n(id).name, atom::A | atom::AREA) && d.has_attr(id, atom::HREF),
            Simple::Checked => {
                if d.is(id, atom::OPTION) {
                    d.option_selected(id)
                } else {
                    d.is(id, atom::INPUT) && matches!(d.input_type(id), "checkbox" | "radio") && d.checked(id)
                }
            }
            Simple::Disabled => d.disabled(id),
            Simple::Enabled => {
                matches!(
                    d.n(id).name,
                    atom::BUTTON | atom::INPUT | atom::SELECT | atom::TEXTAREA | atom::OPTION | atom::OPTGROUP | atom::FIELDSET
                ) && !d.disabled(id)
            }
            Simple::Required => d.has_attr(id, atom::REQUIRED),
            Simple::Optional => {
                matches!(d.n(id).name, atom::INPUT | atom::SELECT | atom::TEXTAREA) && !d.has_attr(id, atom::REQUIRED)
            }
            Simple::ReadOnly => !self.editable(id),
            Simple::ReadWrite => self.editable(id),
            Simple::PlaceholderShown => d.has_attr(id, atom::PLACEHOLDER) && d.value(id).is_empty(),
            Simple::Indeterminate => d.is(id, atom::PROGRESS) && !d.has_attr(id, atom::VALUE),
            Simple::Default => d.has_attr(id, atom::CHECKED) || d.has_attr(id, atom::SELECTED),
            Simple::Valid => self.form_el(id) && !(d.has_attr(id, atom::REQUIRED) && d.value(id).is_empty()),
            Simple::Invalid => self.form_el(id) && d.has_attr(id, atom::REQUIRED) && d.value(id).is_empty(),
            Simple::Defined => d.n(id).ns != Ns::Html || !d.n(id).name.s().contains('-') || d.has(id, flag::CE_DEFINED),
            Simple::Open => d.has_attr(id, atom::OPEN) || d.has_attr(id, Atom::new("data-popover-open")),
            Simple::Never => false,
        }
    }
    fn form_el(&self, id: NodeId) -> bool {
        matches!(self.d.n(id).name, atom::INPUT | atom::SELECT | atom::TEXTAREA)
    }
    fn editable(&self, id: NodeId) -> bool {
        self.d.is_text_input(id) && !self.d.has_attr(id, atom::READONLY) && !self.d.disabled(id)
            || self.d.attr(id, atom::CONTENTEDITABLE).is_some_and(|v| v != "false")
    }
    /// Casa `s` sem que o caminho saia de `top`.
    fn has_match(&self, id: NodeId, s: &Selector, top: NodeId) -> bool {
        if s.parts.len() == 1 {
            return self.matches(id, s);
        }
        self.matches(id, s) && {
            // O composto mais à esquerda precisa estar dentro de `top`.
            let left = &s.parts.last().unwrap().0;
            let mut p = id;
            loop {
                p = self.d.n(p).parent;
                if p == top || p == 0 {
                    return false;
                }
                if self.d.is_el(p) && self.compound(p, left) {
                    return true;
                }
            }
        }
    }
    pub fn select(&self, root: NodeId, l: &[Selector], first: bool) -> Vec<NodeId> {
        let mut out = vec![];
        // Atalho: `#id` simples.
        if let [s] = l {
            if s.parts.len() == 1 && self.d.connected(root) && self.d.tree_root(root) == self.d.root {
                let c = &s.parts[0].0;
                if !c.id.is_empty() {
                    if let Some(v) = self.d.ids.get(&c.id) {
                        if v.len() == 1 {
                            if v[0] != root && self.d.contains(root, v[0]) && self.matches(v[0], s) {
                                out.push(v[0]);
                            }
                            return out;
                        }
                    } else {
                        return out;
                    }
                }
            }
        }
        let mut id = self.d.n(root).first;
        while id != 0 {
            if self.d.is_el(id) && self.any(id, l) {
                out.push(id);
                if first {
                    break;
                }
            }
            id = self.d.next_in(id, root);
        }
        out
    }
}
