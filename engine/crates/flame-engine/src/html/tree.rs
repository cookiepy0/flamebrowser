//! Construção de árvore HTML5 (modos de inserção do padrão WHATWG).

use super::tokenizer::{Model, Tag, Token, Tokenizer};
use crate::atom::{self as a, Atom};
use crate::dom::{flag, Document, Kind, NodeId, Ns};

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    Initial,
    BeforeHtml,
    BeforeHead,
    InHead,
    AfterHead,
    InBody,
    Text,
    InTable,
    InCaption,
    InColgroup,
    InTableBody,
    InRow,
    InCell,
    InSelect,
    InTemplate,
    AfterBody,
    InFrameset,
    AfterFrameset,
}

pub enum Step {
    /// Buffer esgotado, o documento ainda não acabou.
    More,
    /// `</script>` fechado: o chamador executa e volta a chamar `run`.
    Script(NodeId),
    Done,
}

pub struct Parser {
    pub tk: Tokenizer,
    open: Vec<NodeId>,
    fmt: Vec<NodeId>, // 0 = marcador
    mode: Mode,
    orig: Mode,
    tmpl: Vec<Mode>,
    head: NodeId,
    form: NodeId,
    frameset_ok: bool,
    foster: bool,
    skip_lf: bool,
    ctx: NodeId,
    scripting: bool,
    done: bool,
    script: NodeId,
    /// Modo após `</head>` ausente etc. reprocessa o token.
    depth_cap: usize,
}

const SCOPE: &[Atom] = &[a::APPLET, a::CAPTION, a::HTML, a::TABLE, a::TD, a::TH, a::MARQUEE, a::OBJECT, a::TEMPLATE];

fn special(n: Atom) -> bool {
    matches!(
        n,
        a::ADDRESS | a::APPLET | a::AREA | a::ARTICLE | a::ASIDE | a::BASE | a::BASEFONT | a::BGSOUND | a::BLOCKQUOTE | a::BODY
            | a::BR | a::BUTTON | a::CAPTION | a::CENTER | a::COL | a::COLGROUP | a::DD | a::DETAILS | a::DIR | a::DIV | a::DL
            | a::DT | a::EMBED | a::FIELDSET | a::FIGCAPTION | a::FIGURE | a::FOOTER | a::FORM | a::FRAME | a::FRAMESET | a::H1
            | a::H2 | a::H3 | a::H4 | a::H5 | a::H6 | a::HEAD | a::HEADER | a::HGROUP | a::HR | a::HTML | a::IFRAME | a::IMG
            | a::INPUT | a::KEYGEN | a::LI | a::LINK | a::LISTING | a::MAIN | a::MARQUEE | a::MENU | a::META | a::NAV | a::NOEMBED
            | a::NOFRAMES | a::NOSCRIPT | a::OBJECT | a::OL | a::P | a::PARAM | a::PLAINTEXT | a::PRE | a::SCRIPT | a::SEARCH
            | a::SECTION | a::SELECT | a::SOURCE | a::STYLE | a::SUMMARY | a::TABLE | a::TBODY | a::TD | a::TEMPLATE | a::TEXTAREA
            | a::TFOOT | a::TH | a::THEAD | a::TITLE | a::TR | a::TRACK | a::UL | a::WBR | a::XMP
    )
}
fn formatting(n: Atom) -> bool {
    matches!(
        n,
        a::A | a::B | a::BIG | a::CODE | a::EM | a::FONT | a::I_ | a::NOBR | a::S | a::SMALL | a::STRIKE | a::STRONG | a::TT | a::U
    )
}
fn heading(n: Atom) -> bool {
    matches!(n, a::H1 | a::H2 | a::H3 | a::H4 | a::H5 | a::H6)
}
fn implied(n: Atom) -> bool {
    matches!(n, a::DD | a::DT | a::LI | a::OPTGROUP | a::OPTION | a::P | a::RB | a::RP | a::RT | a::RTC)
}

impl Parser {
    pub fn new(scripting: bool) -> Self {
        Self {
            tk: Tokenizer::new(),
            open: vec![],
            fmt: vec![],
            mode: Mode::Initial,
            orig: Mode::InBody,
            tmpl: vec![],
            head: 0,
            form: 0,
            frameset_ok: true,
            foster: false,
            skip_lf: false,
            ctx: 0,
            scripting,
            done: false,
            script: 0,
            depth_cap: 512,
        }
    }
    pub fn fragment(d: &mut Document, ctx: NodeId) -> Self {
        let mut p = Self::new(true);
        p.ctx = ctx;
        let html = d.element(a::HTML, Ns::Html);
        p.open.push(html);
        let n = d.n(ctx).name;
        if d.n(ctx).ns == Ns::Html {
            p.tk.last = n;
            p.tk.model = match n {
                a::TITLE | a::TEXTAREA => Model::Rcdata,
                a::STYLE | a::XMP | a::IFRAME | a::NOEMBED | a::NOFRAMES | a::NOSCRIPT => Model::Raw,
                a::SCRIPT => Model::Script,
                a::PLAINTEXT => Model::Plain,
                _ => Model::Data,
            };
        }
        if n == a::TEMPLATE {
            p.tmpl.push(Mode::InTemplate);
        }
        p.reset_mode(d);
        if p.tk.model != Model::Data {
            p.orig = p.mode;
            p.mode = Mode::InBody;
        }
        p
    }
    pub fn fragment_root(&self) -> NodeId {
        self.open[0]
    }
    pub fn push(&mut self, s: &str) {
        self.tk.push(s)
    }
    pub fn finish(&mut self) {
        self.tk.eof = true
    }
    pub fn is_done(&self) -> bool {
        self.done
    }
    /// Consome tokens até faltar dado, achar um script ou terminar.
    pub fn run(&mut self, d: &mut Document) -> Step {
        self.run_until(d, usize::MAX)
    }
    /// `tail`: para quando restarem `tail` bytes (document.write reentrante).
    pub fn run_until(&mut self, d: &mut Document, tail: usize) -> Step {
        if self.done {
            return Step::Done;
        }
        loop {
            if tail != usize::MAX && self.tk.buf.len() - self.tk.pos <= tail {
                return Step::More;
            }
            self.tk.cdata = self.open.last().is_some_and(|&n| d.n(n).ns != Ns::Html);
            let Some(t) = self.tk.next() else { return Step::More };
            let eof = matches!(t, Token::Eof);
            self.token(d, t);
            if self.script != 0 {
                return Step::Script(std::mem::take(&mut self.script));
            }
            if eof {
                self.done = true;
                self.open.truncate(1);
                return Step::Done;
            }
        }
    }

    // ---- pilha ----
    fn cur(&self) -> NodeId {
        self.open.last().copied().unwrap_or(0)
    }
    fn cur_is(&self, d: &Document, n: Atom) -> bool {
        let c = self.cur();
        c != 0 && d.is(c, n)
    }
    fn in_scope(&self, d: &Document, n: Atom, extra: &[Atom]) -> bool {
        for &e in self.open.iter().rev() {
            let x = d.n(e);
            if x.ns == Ns::Html {
                if x.name == n {
                    return true;
                }
                if SCOPE.contains(&x.name) || extra.contains(&x.name) {
                    return false;
                }
            } else if matches!(x.name, a::MI | a::MO | a::MN | a::MS | a::MTEXT | a::ANNOTATION_XML | a::FOREIGNOBJECT | a::DESC | a::TITLE)
            {
                return false;
            }
        }
        false
    }
    fn scope(&self, d: &Document, n: Atom) -> bool {
        self.in_scope(d, n, &[])
    }
    fn p_scope(&self, d: &Document) -> bool {
        self.in_scope(d, a::P, &[a::BUTTON])
    }
    fn table_scope(&self, d: &Document, n: Atom) -> bool {
        for &e in self.open.iter().rev() {
            if d.is(e, n) {
                return true;
            }
            if d.is(e, a::HTML) || d.is(e, a::TABLE) || d.is(e, a::TEMPLATE) {
                return false;
            }
        }
        false
    }
    fn on_stack(&self, d: &Document, n: Atom) -> bool {
        self.open.iter().any(|&e| d.is(e, n))
    }
    fn pop_until(&mut self, d: &Document, n: Atom) {
        while let Some(e) = self.open.pop() {
            if d.is(e, n) || self.open.is_empty() {
                if self.open.is_empty() {
                    self.open.push(e);
                }
                break;
            }
        }
    }
    fn implied_end(&mut self, d: &Document, except: Atom) {
        while let Some(&c) = self.open.last() {
            let n = d.n(c);
            if n.ns == Ns::Html && implied(n.name) && n.name != except {
                self.open.pop();
            } else {
                break;
            }
        }
    }
    fn close_p(&mut self, d: &Document) {
        if self.p_scope(d) {
            self.implied_end(d, a::P);
            self.pop_until(d, a::P);
        }
    }
    fn clear_to(&mut self, d: &Document, names: &[Atom]) {
        while self.open.len() > 1 {
            let c = self.cur();
            if d.n(c).ns == Ns::Html && (names.contains(&d.n(c).name) || matches!(d.n(c).name, a::HTML | a::TEMPLATE)) {
                break;
            }
            self.open.pop();
        }
    }

    // ---- inserção ----
    fn place(&self, d: &Document) -> (NodeId, NodeId) {
        let t = self.cur();
        if self.foster && d.n(t).ns == Ns::Html && matches!(d.n(t).name, a::TABLE | a::TBODY | a::TFOOT | a::THEAD | a::TR) {
            for (i, &e) in self.open.iter().enumerate().rev() {
                if d.is(e, a::TEMPLATE) {
                    return (d.ext_ref(e).unwrap().content, 0);
                }
                if d.is(e, a::TABLE) {
                    let p = d.n(e).parent;
                    return if p != 0 { (p, e) } else { (self.open[i - 1], 0) };
                }
            }
            return (self.open[0], 0);
        }
        (self.target(d, t), 0)
    }
    fn target(&self, d: &Document, t: NodeId) -> NodeId {
        if d.is(t, a::TEMPLATE) {
            d.ext_ref(t).map_or(t, |e| e.content)
        } else {
            t
        }
    }
    fn create(&self, d: &mut Document, t: &Tag, ns: Ns) -> NodeId {
        let id = d.element(t.name, ns);
        for (k, v) in &t.attrs {
            d.set_attr(id, *k, Some(v));
        }
        if t.name == a::SCRIPT {
            d.m(id).flags |= flag::PARSER_INSERTED | if self.ctx != 0 { flag::SCRIPT_DONE } else { 0 };
        }
        id
    }
    fn insert(&mut self, d: &mut Document, t: &Tag) -> NodeId {
        self.insert_ns(d, t, Ns::Html)
    }
    fn insert_ns(&mut self, d: &mut Document, t: &Tag, ns: Ns) -> NodeId {
        let id = self.create(d, t, ns);
        let (p, before) = self.place(d);
        d.insert(p, id, before);
        self.open.push(id);
        // Aninhamento patológico: achata em vez de estourar a pilha do layout.
        if self.open.len() > self.depth_cap && ns == Ns::Html && !special(t.name) {
            self.open.pop();
        }
        id
    }
    fn named(&mut self, d: &mut Document, n: Atom) -> NodeId {
        self.insert(d, &Tag { name: n, attrs: vec![], self_closing: false })
    }
    fn chars(&mut self, d: &mut Document, s: &str) {
        if s.is_empty() {
            return;
        }
        let (p, before) = self.place(d);
        if d.n(p).kind == Kind::Document {
            return;
        }
        let prev = if before != 0 { d.n(before).prev } else { d.n(p).last };
        if prev != 0 && d.n(prev).kind == Kind::Text {
            d.append_text(prev, s);
        } else {
            let t = d.text(s.to_string());
            d.insert(p, t, before);
        }
    }
    fn comment(&mut self, d: &mut Document, s: String, on: NodeId) {
        let c = d.comment(s);
        if on != 0 {
            d.append(on, c);
        } else {
            let (p, b) = self.place(d);
            d.insert(p, c, b);
        }
    }

    // ---- formatação ativa ----
    fn push_fmt(&mut self, d: &Document, id: NodeId) {
        let e = d.el(id).unwrap();
        let mut n = 0;
        let mut first = None;
        for (i, &f) in self.fmt.iter().enumerate().rev() {
            if f == 0 {
                break;
            }
            if d.n(f).name == d.n(id).name && d.el(f).is_some_and(|x| x.attrs == e.attrs) {
                n += 1;
                first = Some(i);
            }
        }
        if n >= 3 {
            self.fmt.remove(first.unwrap());
        }
        self.fmt.push(id);
    }
    fn clear_fmt(&mut self) {
        while let Some(x) = self.fmt.pop() {
            if x == 0 {
                break;
            }
        }
    }
    fn reconstruct(&mut self, d: &mut Document) {
        let Some(&l) = self.fmt.last() else { return };
        if l == 0 || self.open.contains(&l) {
            return;
        }
        let mut i = self.fmt.len() - 1;
        while i > 0 {
            let e = self.fmt[i - 1];
            if e == 0 || self.open.contains(&e) {
                break;
            }
            i -= 1;
        }
        for k in i..self.fmt.len() {
            let c = d.clone_node(self.fmt[k], false);
            let (p, b) = self.place(d);
            d.insert(p, c, b);
            self.open.push(c);
            self.fmt[k] = c;
        }
    }
    fn adoption(&mut self, d: &mut Document, name: Atom) {
        if self.cur_is(d, name) && !self.fmt.contains(&self.cur()) {
            self.open.pop();
            return;
        }
        for _ in 0..8 {
            let Some(fi) = self.fmt.iter().rposition(|&f| f == 0 || d.n(f).name == name).filter(|&i| self.fmt[i] != 0) else {
                return self.any_end(d, name);
            };
            let fe = self.fmt[fi];
            let Some(si) = self.open.iter().position(|&e| e == fe) else {
                self.fmt.remove(fi);
                return;
            };
            if !self.scope(d, name) {
                return;
            }
            let Some(fbi) = (si + 1..self.open.len()).find(|&i| d.n(self.open[i]).ns == Ns::Html && special(d.n(self.open[i]).name)) else {
                self.open.truncate(si);
                self.fmt.remove(fi);
                return;
            };
            let fb = self.open[fbi];
            let common = self.open[si - 1];
            let mut bookmark = fi;
            let mut last = fb;
            let mut ni = fbi;
            let mut inner = 0;
            loop {
                inner += 1;
                ni -= 1;
                let node = self.open[ni];
                if node == fe {
                    break;
                }
                let pos = self.fmt.iter().position(|&f| f == node);
                if inner > 3 {
                    if let Some(p) = pos {
                        self.fmt.remove(p);
                        if p < bookmark {
                            bookmark -= 1;
                        }
                    }
                    self.open.remove(ni);
                    continue;
                }
                let Some(p) = pos else {
                    self.open.remove(ni);
                    continue;
                };
                let c = d.clone_node(node, false);
                self.fmt[p] = c;
                self.open[ni] = c;
                if last == fb {
                    bookmark = p + 1;
                }
                d.append(c, last);
                last = c;
            }
            let saved = std::mem::replace(&mut self.foster, true);
            let (p, b) = if matches!(d.n(common).name, a::TABLE | a::TBODY | a::TFOOT | a::THEAD | a::TR) {
                let keep = self.open.clone();
                self.open.truncate(self.open.iter().position(|&e| e == common).unwrap() + 1);
                let r = self.place(d);
                self.open = keep;
                r
            } else {
                (self.target(d, common), 0)
            };
            self.foster = saved;
            d.insert(p, last, b);
            let c = d.clone_node(fe, false);
            let kids: Vec<NodeId> = d.children(fb).collect();
            for k in kids {
                d.append(c, k);
            }
            d.append(fb, c);
            if let Some(i) = self.fmt.iter().position(|&f| f == fe) {
                self.fmt.remove(i);
                if i < bookmark {
                    bookmark -= 1;
                }
            }
            self.fmt.insert(bookmark.min(self.fmt.len()), c);
            self.open.retain(|&e| e != fe);
            let i = self.open.iter().position(|&e| e == fb).unwrap();
            self.open.insert(i + 1, c);
        }
    }
    fn any_end(&mut self, d: &mut Document, name: Atom) {
        for i in (0..self.open.len()).rev() {
            let e = self.open[i];
            if d.is(e, name) {
                self.implied_end(d, name);
                let i = i.min(self.open.len());
                self.open.truncate(i.max(1));
                return;
            }
            if d.n(e).ns == Ns::Html && special(d.n(e).name) {
                return;
            }
        }
    }
    fn reset_mode(&mut self, d: &Document) {
        for i in (0..self.open.len()).rev() {
            let last = i == 0;
            let n = if last && self.ctx != 0 { self.ctx } else { self.open[i] };
            if d.n(n).ns != Ns::Html {
                if last {
                    break;
                }
                continue;
            }
            self.mode = match d.n(n).name {
                a::SELECT => Mode::InSelect,
                a::TD | a::TH if !last => Mode::InCell,
                a::TR => Mode::InRow,
                a::TBODY | a::THEAD | a::TFOOT => Mode::InTableBody,
                a::CAPTION => Mode::InCaption,
                a::COLGROUP => Mode::InColgroup,
                a::TABLE => Mode::InTable,
                a::TEMPLATE => self.tmpl.last().copied().unwrap_or(Mode::InTemplate),
                a::HEAD if !last => Mode::InHead,
                a::BODY => Mode::InBody,
                a::FRAMESET => Mode::InFrameset,
                a::HTML => {
                    if self.head == 0 && self.ctx == 0 {
                        Mode::BeforeHead
                    } else if self.ctx != 0 {
                        Mode::InBody
                    } else {
                        Mode::AfterHead
                    }
                }
                _ if last => Mode::InBody,
                _ => continue,
            };
            return;
        }
        self.mode = Mode::InBody;
    }
    fn raw(&mut self, d: &mut Document, t: &Tag, m: Model) {
        self.insert(d, t);
        self.tk.model = m;
        self.tk.last = t.name;
        self.orig = self.mode;
        self.mode = Mode::Text;
    }

    // ---- despacho ----
    fn token(&mut self, d: &mut Document, mut t: Token) {
        if self.skip_lf {
            self.skip_lf = false;
            if let Token::Text(s) = &mut t {
                if s.starts_with('\n') {
                    s.remove(0);
                }
                if s.is_empty() {
                    return;
                }
            }
        }
        if self.is_foreign(d, &t) {
            return self.foreign(d, t);
        }
        self.html(d, t);
    }
    fn is_foreign(&self, d: &Document, t: &Token) -> bool {
        let Some(&c) = self.open.last() else { return false };
        let c = if self.open.len() == 1 && self.ctx != 0 { self.ctx } else { c };
        let n = d.n(c);
        if n.ns == Ns::Html || matches!(t, Token::Eof) {
            return false;
        }
        let html_ip = n.ns == Ns::Svg && matches!(n.name, a::FOREIGNOBJECT | a::DESC | a::TITLE)
            || n.name == a::ANNOTATION_XML
                && d.attr(c, a::ENCODING).is_some_and(|e| e.eq_ignore_ascii_case("text/html") || e.eq_ignore_ascii_case("application/xhtml+xml"));
        let math_ip = n.ns == Ns::MathMl && matches!(n.name, a::MI | a::MO | a::MN | a::MS | a::MTEXT);
        match t {
            Token::Start(t) => !(html_ip || math_ip && !matches!(t.name, a::MGLYPH | a::MALIGNMARK) || n.name == a::ANNOTATION_XML && t.name == a::SVG),
            Token::Text(_) => !(html_ip || math_ip),
            _ => true,
        }
    }
    fn foreign(&mut self, d: &mut Document, t: Token) {
        match t {
            Token::Text(s) => self.chars(d, &s.replace('\0', "\u{fffd}")),
            Token::Comment(s) => self.comment(d, s, 0),
            Token::Doctype { .. } | Token::Eof => {}
            Token::Start(mut t) => {
                let breakout = matches!(
                    t.name,
                    a::B | a::BIG | a::BLOCKQUOTE | a::BODY | a::BR | a::CENTER | a::CODE | a::DD | a::DIV | a::DL | a::DT | a::EM
                        | a::EMBED | a::H1 | a::H2 | a::H3 | a::H4 | a::H5 | a::H6 | a::HEAD | a::HR | a::I_ | a::IMG | a::LI
                        | a::LISTING | a::MENU | a::META | a::NOBR | a::OL | a::P | a::PRE | a::RUBY | a::S | a::SMALL | a::SPAN
                        | a::STRONG | a::STRIKE | a::SUB | a::SUP | a::TABLE | a::TT | a::U | a::UL | a::VAR
                ) || t.name == a::FONT && t.attrs.iter().any(|x| matches!(x.0, a::COLOR | a::FACE | a::SIZE));
                if breakout {
                    while self.open.len() > 1 && d.n(self.cur()).ns != Ns::Html {
                        let c = self.cur();
                        if d.n(c).ns == Ns::Svg && matches!(d.n(c).name, a::FOREIGNOBJECT | a::DESC | a::TITLE) {
                            break;
                        }
                        self.open.pop();
                    }
                    return self.html(d, Token::Start(t));
                }
                let c = if self.open.len() == 1 && self.ctx != 0 { self.ctx } else { self.cur() };
                let ns = d.n(c).ns;
                if ns == Ns::Svg {
                    adjust_svg(&mut t);
                }
                let sc = t.self_closing;
                let id = self.insert_ns(d, &t, ns);
                if sc {
                    self.open.pop();
                    if t.name == a::SCRIPT {
                        self.script = id;
                    }
                }
            }
            Token::End(n) => {
                if n == a::SCRIPT && d.n(self.cur()).name == a::SCRIPT {
                    self.script = self.open.pop().unwrap();
                    return;
                }
                if matches!(n, a::BR | a::P) {
                    while self.open.len() > 1 && d.n(self.cur()).ns != Ns::Html {
                        self.open.pop();
                    }
                    return self.html(d, Token::End(n));
                }
                for i in (1..self.open.len()).rev() {
                    let e = d.n(self.open[i]);
                    if e.ns == Ns::Html {
                        return self.html(d, Token::End(n));
                    }
                    if e.name.s().eq_ignore_ascii_case(n.s()) {
                        self.open.truncate(i);
                        return;
                    }
                }
            }
        }
    }

    fn html(&mut self, d: &mut Document, t: Token) {
        match self.mode {
            Mode::Initial => match t {
                Token::Text(s) if s.trim_ascii().is_empty() => {}
                Token::Text(s) => {
                    d.quirks = true;
                    self.mode = Mode::BeforeHtml;
                    self.html(d, Token::Text(s.trim_ascii_start().into()))
                }
                Token::Comment(s) => self.comment(d, s, d.root),
                Token::Doctype { name, quirks, .. } => {
                    let n = d.doctype(Atom::new(&name));
                    let r = d.root;
                    d.append(r, n);
                    d.quirks = quirks;
                    self.mode = Mode::BeforeHtml;
                }
                t => {
                    d.quirks = true;
                    self.mode = Mode::BeforeHtml;
                    self.html(d, t)
                }
            },
            Mode::BeforeHtml => match t {
                Token::Text(s) if s.trim_ascii().is_empty() => {}
                Token::Comment(s) => self.comment(d, s, d.root),
                Token::Doctype { .. } => {}
                Token::Start(t) if t.name == a::HTML => {
                    let id = self.create(d, &t, Ns::Html);
                    let r = d.root;
                    d.append(r, id);
                    self.open.push(id);
                    self.mode = Mode::BeforeHead;
                }
                Token::End(n) if !matches!(n, a::HEAD | a::BODY | a::HTML | a::BR) => {}
                t => {
                    let id = d.element(a::HTML, Ns::Html);
                    let r = d.root;
                    d.append(r, id);
                    self.open.push(id);
                    self.mode = Mode::BeforeHead;
                    self.html(d, t)
                }
            },
            Mode::BeforeHead => match t {
                Token::Text(s) if s.trim_ascii().is_empty() => {}
                Token::Comment(s) => self.comment(d, s, 0),
                Token::Doctype { .. } => {}
                Token::Start(t) if t.name == a::HTML => self.merge_attrs(d, &t),
                Token::Start(t) if t.name == a::HEAD => {
                    self.head = self.insert(d, &t);
                    self.mode = Mode::InHead;
                }
                Token::End(n) if !matches!(n, a::HEAD | a::BODY | a::HTML | a::BR) => {}
                t => {
                    self.head = self.named(d, a::HEAD);
                    self.mode = Mode::InHead;
                    self.html(d, t)
                }
            },
            Mode::InHead => self.in_head(d, t),
            Mode::AfterHead => match t {
                Token::Text(s) => {
                    let ws = s.len() - s.trim_ascii_start().len();
                    self.chars(d, &s[..ws]);
                    if ws < s.len() {
                        self.named(d, a::BODY);
                        self.mode = Mode::InBody;
                        self.html(d, Token::Text(s[ws..].into()))
                    }
                }
                Token::Comment(s) => self.comment(d, s, 0),
                Token::Doctype { .. } => {}
                Token::Start(t) if t.name == a::HTML => self.merge_attrs(d, &t),
                Token::Start(t) if t.name == a::BODY => {
                    self.insert(d, &t);
                    self.frameset_ok = false;
                    self.mode = Mode::InBody;
                }
                Token::Start(t) if t.name == a::FRAMESET => {
                    self.insert(d, &t);
                    self.mode = Mode::InFrameset;
                }
                Token::Start(t)
                    if matches!(
                        t.name,
                        a::BASE | a::BASEFONT | a::BGSOUND | a::LINK | a::META | a::NOFRAMES | a::SCRIPT | a::STYLE | a::TEMPLATE | a::TITLE
                    ) =>
                {
                    let h = self.head;
                    self.open.push(h);
                    self.in_head(d, Token::Start(t));
                    self.open.retain(|&e| e != h);
                }
                Token::Start(t) if t.name == a::HEAD => {}
                Token::End(a::TEMPLATE) => self.in_head(d, Token::End(a::TEMPLATE)),
                Token::End(n) if !matches!(n, a::BODY | a::HTML | a::BR) => {}
                t => {
                    self.named(d, a::BODY);
                    self.mode = Mode::InBody;
                    self.html(d, t)
                }
            },
            Mode::InBody => self.in_body(d, t),
            Mode::Text => match t {
                Token::Text(s) => self.chars(d, &s),
                Token::Eof => {
                    self.open.pop();
                    self.mode = self.orig;
                    self.html(d, Token::Eof)
                }
                Token::End(n) => {
                    let e = self.open.pop().unwrap_or(0);
                    self.mode = self.orig;
                    if n == a::SCRIPT {
                        self.script = e;
                    }
                }
                _ => {}
            },
            Mode::InTable => self.in_table(d, t),
            Mode::InCaption => match t {
                Token::End(a::CAPTION) => self.end_caption(d),
                Token::Start(t)
                    if matches!(t.name, a::CAPTION | a::COL | a::COLGROUP | a::TBODY | a::TD | a::TFOOT | a::TH | a::THEAD | a::TR) =>
                {
                    if self.table_scope(d, a::CAPTION) {
                        self.end_caption(d);
                        self.html(d, Token::Start(t))
                    }
                }
                Token::End(a::TABLE) => {
                    if self.table_scope(d, a::CAPTION) {
                        self.end_caption(d);
                        self.html(d, Token::End(a::TABLE))
                    }
                }
                Token::End(a::BODY | a::COL | a::COLGROUP | a::HTML | a::TBODY | a::TD | a::TFOOT | a::TH | a::THEAD | a::TR) => {}
                t => self.in_body(d, t),
            },
            Mode::InColgroup => match t {
                Token::Text(s) if s.trim_ascii().is_empty() => self.chars(d, &s),
                Token::Comment(s) => self.comment(d, s, 0),
                Token::Start(t) if t.name == a::COL => {
                    self.insert(d, &t);
                    self.open.pop();
                }
                Token::Start(t) if t.name == a::TEMPLATE => self.in_head(d, Token::Start(t)),
                Token::End(a::TEMPLATE) => self.in_head(d, Token::End(a::TEMPLATE)),
                Token::End(a::COL) => {}
                Token::Eof => self.in_body(d, Token::Eof),
                t => {
                    if self.cur_is(d, a::COLGROUP) {
                        self.open.pop();
                        self.mode = Mode::InTable;
                        if !matches!(t, Token::End(a::COLGROUP)) {
                            self.html(d, t)
                        }
                    }
                }
            },
            Mode::InTableBody => match t {
                Token::Start(t) if t.name == a::TR => {
                    self.clear_to(d, &[a::TBODY, a::TFOOT, a::THEAD]);
                    self.insert(d, &t);
                    self.mode = Mode::InRow;
                }
                Token::Start(t) if matches!(t.name, a::TH | a::TD) => {
                    self.clear_to(d, &[a::TBODY, a::TFOOT, a::THEAD]);
                    self.named(d, a::TR);
                    self.mode = Mode::InRow;
                    self.html(d, Token::Start(t))
                }
                Token::End(n @ (a::TBODY | a::TFOOT | a::THEAD)) => {
                    if self.table_scope(d, n) {
                        self.clear_to(d, &[a::TBODY, a::TFOOT, a::THEAD]);
                        self.open.pop();
                        self.mode = Mode::InTable;
                    }
                }
                Token::Start(Tag { name: a::CAPTION | a::COL | a::COLGROUP | a::TBODY | a::TFOOT | a::THEAD, .. }) | Token::End(a::TABLE) => {
                    if [a::TBODY, a::THEAD, a::TFOOT].iter().any(|&n| self.table_scope(d, n)) {
                        self.clear_to(d, &[a::TBODY, a::TFOOT, a::THEAD]);
                        self.open.pop();
                        self.mode = Mode::InTable;
                        self.html(d, t)
                    }
                }
                Token::End(a::BODY | a::CAPTION | a::COL | a::COLGROUP | a::HTML | a::TD | a::TH | a::TR) => {}
                t => self.in_table(d, t),
            },
            Mode::InRow => match t {
                Token::Start(t) if matches!(t.name, a::TH | a::TD) => {
                    self.clear_to(d, &[a::TR]);
                    self.insert(d, &t);
                    self.mode = Mode::InCell;
                    self.fmt.push(0);
                }
                Token::End(a::TR) => {
                    self.end_row(d);
                }
                Token::Start(Tag { name: a::CAPTION | a::COL | a::COLGROUP | a::TBODY | a::TFOOT | a::THEAD | a::TR, .. })
                | Token::End(a::TABLE) => {
                    if self.end_row(d) {
                        self.html(d, t)
                    }
                }
                Token::End(n @ (a::TBODY | a::TFOOT | a::THEAD)) => {
                    if self.table_scope(d, n) && self.end_row(d) {
                        self.html(d, t)
                    }
                }
                Token::End(a::BODY | a::CAPTION | a::COL | a::COLGROUP | a::HTML | a::TD | a::TH) => {}
                t => self.in_table(d, t),
            },
            Mode::InCell => match t {
                Token::End(n @ (a::TD | a::TH)) => {
                    if self.table_scope(d, n) {
                        self.implied_end(d, a::EMPTY);
                        self.pop_until(d, n);
                        self.clear_fmt();
                        self.mode = Mode::InRow;
                    }
                }
                Token::Start(Tag {
                    name: a::CAPTION | a::COL | a::COLGROUP | a::TBODY | a::TD | a::TFOOT | a::TH | a::THEAD | a::TR, ..
                }) => {
                    if self.close_cell(d) {
                        self.html(d, t)
                    }
                }
                Token::End(a::BODY | a::CAPTION | a::COL | a::COLGROUP | a::HTML) => {}
                Token::End(n @ (a::TABLE | a::TBODY | a::TFOOT | a::THEAD | a::TR)) => {
                    if self.table_scope(d, n) && self.close_cell(d) {
                        self.html(d, t)
                    }
                }
                t => self.in_body(d, t),
            },
            Mode::InSelect => match t {
                Token::Text(s) => self.chars(d, &s.replace('\0', "")),
                Token::Comment(s) => self.comment(d, s, 0),
                Token::Doctype { .. } => {}
                Token::Start(t) => match t.name {
                    a::HTML => self.in_body(d, Token::Start(t)),
                    a::OPTION | a::OPTGROUP | a::HR => {
                        if self.cur_is(d, a::OPTION) {
                            self.open.pop();
                        }
                        if t.name != a::OPTION && self.cur_is(d, a::OPTGROUP) {
                            self.open.pop();
                        }
                        self.insert(d, &t);
                        if t.name == a::HR {
                            self.open.pop();
                        }
                    }
                    a::SELECT => {
                        self.pop_until(d, a::SELECT);
                        self.reset_mode(d);
                    }
                    a::INPUT | a::TEXTAREA | a::CAPTION | a::TABLE | a::TBODY | a::TFOOT | a::THEAD | a::TR | a::TD | a::TH => {
                        if self.on_stack(d, a::SELECT) {
                            self.pop_until(d, a::SELECT);
                            self.reset_mode(d);
                            self.html(d, Token::Start(t))
                        }
                    }
                    a::SCRIPT | a::TEMPLATE => self.in_head(d, Token::Start(t)),
                    // <select> personalizável: conteúdo comum é aceito.
                    a::BUTTON | a::DIV | a::SPAN | a::SVG | a::IMG | a::B | a::I_ | a::P => self.in_body(d, Token::Start(t)),
                    _ => {}
                },
                Token::End(n) => match n {
                    a::OPTGROUP => {
                        if self.cur_is(d, a::OPTION) && self.open.len() > 1 && d.is(self.open[self.open.len() - 2], a::OPTGROUP) {
                            self.open.pop();
                        }
                        if self.cur_is(d, a::OPTGROUP) {
                            self.open.pop();
                        }
                    }
                    a::OPTION => {
                        if self.on_stack(d, a::OPTION) {
                            self.pop_until(d, a::OPTION);
                        }
                    }
                    a::SELECT => {
                        if self.on_stack(d, a::SELECT) {
                            self.pop_until(d, a::SELECT);
                            self.reset_mode(d);
                        }
                    }
                    a::TEMPLATE => self.in_head(d, t),
                    a::TABLE | a::TBODY | a::TFOOT | a::THEAD | a::TR | a::TD | a::TH | a::CAPTION => {
                        if self.table_scope(d, n) {
                            self.pop_until(d, a::SELECT);
                            self.reset_mode(d);
                            self.html(d, t)
                        }
                    }
                    _ => self.any_end(d, n),
                },
                Token::Eof => self.in_body(d, Token::Eof),
            },
            Mode::InTemplate => match t {
                Token::Text(_) | Token::Comment(_) | Token::Doctype { .. } => self.in_body(d, t),
                Token::Start(ref s) => {
                    let m = match s.name {
                        a::BASE | a::BASEFONT | a::BGSOUND | a::LINK | a::META | a::NOFRAMES | a::SCRIPT | a::STYLE | a::TEMPLATE
                        | a::TITLE => return self.in_head(d, t),
                        a::CAPTION | a::COLGROUP | a::TBODY | a::TFOOT | a::THEAD => Mode::InTable,
                        a::COL => Mode::InColgroup,
                        a::TR => Mode::InTableBody,
                        a::TD | a::TH => Mode::InRow,
                        _ => Mode::InBody,
                    };
                    self.tmpl.pop();
                    self.tmpl.push(m);
                    self.mode = m;
                    self.html(d, t)
                }
                Token::End(a::TEMPLATE) => self.in_head(d, t),
                Token::End(_) => {}
                Token::Eof => {
                    if self.on_stack(d, a::TEMPLATE) {
                        self.pop_until(d, a::TEMPLATE);
                        self.clear_fmt();
                        self.tmpl.pop();
                        self.reset_mode(d);
                        self.html(d, Token::Eof)
                    }
                }
            },
            Mode::AfterBody => match t {
                Token::Text(s) if s.trim_ascii().is_empty() => self.in_body(d, Token::Text(s)),
                Token::Comment(s) => {
                    let h = self.open[0];
                    self.comment(d, s, h)
                }
                Token::Doctype { .. } | Token::End(a::HTML) | Token::Eof => {}
                Token::Start(t) if t.name == a::HTML => self.merge_attrs(d, &t),
                t => {
                    self.mode = Mode::InBody;
                    self.in_body(d, t)
                }
            },
            Mode::InFrameset => match t {
                Token::Start(t) if t.name == a::FRAMESET => {
                    self.insert(d, &t);
                }
                Token::Start(t) if t.name == a::FRAME => {
                    self.insert(d, &t);
                    self.open.pop();
                }
                Token::Start(t) if t.name == a::NOFRAMES => self.in_head(d, Token::Start(t)),
                Token::End(a::FRAMESET) => {
                    if self.open.len() > 1 {
                        self.open.pop();
                    }
                    if !self.cur_is(d, a::FRAMESET) {
                        self.mode = Mode::AfterFrameset;
                    }
                }
                _ => {}
            },
            Mode::AfterFrameset => {
                if let Token::Start(t) = t {
                    if t.name == a::NOFRAMES {
                        self.in_head(d, Token::Start(t))
                    }
                }
            }
        }
    }
    fn merge_attrs(&mut self, d: &mut Document, t: &Tag) {
        let h = self.open[0];
        for (k, v) in &t.attrs {
            if !d.has_attr(h, *k) {
                d.set_attr(h, *k, Some(v));
            }
        }
    }
    fn end_caption(&mut self, d: &mut Document) {
        if self.table_scope(d, a::CAPTION) {
            self.implied_end(d, a::EMPTY);
            self.pop_until(d, a::CAPTION);
            self.clear_fmt();
            self.mode = Mode::InTable;
        }
    }
    fn end_row(&mut self, d: &mut Document) -> bool {
        if !self.table_scope(d, a::TR) {
            return false;
        }
        self.clear_to(d, &[a::TR]);
        self.open.pop();
        self.mode = Mode::InTableBody;
        true
    }
    fn close_cell(&mut self, d: &mut Document) -> bool {
        let n = if self.table_scope(d, a::TD) {
            a::TD
        } else if self.table_scope(d, a::TH) {
            a::TH
        } else {
            return false;
        };
        self.implied_end(d, a::EMPTY);
        self.pop_until(d, n);
        self.clear_fmt();
        self.mode = Mode::InRow;
        true
    }
    fn in_head(&mut self, d: &mut Document, t: Token) {
        match t {
            Token::Text(s) => {
                let ws = s.len() - s.trim_ascii_start().len();
                self.chars(d, &s[..ws]);
                if ws < s.len() {
                    self.leave_head(d);
                    self.html(d, Token::Text(s[ws..].into()))
                }
            }
            Token::Comment(s) => self.comment(d, s, 0),
            Token::Doctype { .. } => {}
            Token::Start(t) => match t.name {
                a::HTML => self.merge_attrs(d, &t),
                a::BASE | a::BASEFONT | a::BGSOUND | a::LINK | a::META => {
                    self.insert(d, &t);
                    self.open.pop();
                }
                a::TITLE => self.raw(d, &t, Model::Rcdata),
                a::NOSCRIPT if !self.scripting => {
                    self.insert(d, &t);
                }
                a::NOFRAMES | a::STYLE | a::NOSCRIPT => self.raw(d, &t, Model::Raw),
                a::SCRIPT => self.raw(d, &t, Model::Script),
                a::TEMPLATE => {
                    if self.ctx == 0 {
                        if let Some(m) = t.attr(a::SHADOWROOTMODE) {
                            let host = self.cur();
                            if (m == "open" || m == "closed") && host != 0 && d.shadow(host) == 0 && !matches!(d.n(host).name, a::HTML | a::HEAD) {
                                // Shadow DOM declarativo: o conteúdo vai direto
                                // para a shadow root.
                                let r = d.attach_shadow(host);
                                let id = d.element(a::TEMPLATE, Ns::Html);
                                d.ext(id).content = r;
                                self.open.push(id);
                                self.fmt.push(0);
                                self.frameset_ok = false;
                                self.mode = Mode::InTemplate;
                                self.tmpl.push(Mode::InTemplate);
                                return;
                            }
                        }
                    }
                    self.insert(d, &t);
                    self.fmt.push(0);
                    self.frameset_ok = false;
                    self.mode = Mode::InTemplate;
                    self.tmpl.push(Mode::InTemplate);
                }
                a::HEAD => {}
                _ => {
                    self.leave_head(d);
                    self.html(d, Token::Start(t))
                }
            },
            Token::End(a::HEAD) => self.leave_head(d),
            Token::End(a::NOSCRIPT) if self.cur_is(d, a::NOSCRIPT) => {
                self.open.pop();
            }
            Token::End(a::TEMPLATE) => {
                if self.on_stack(d, a::TEMPLATE) {
                    while let Some(&c) = self.open.last() {
                        if d.is(c, a::TEMPLATE) {
                            break;
                        }
                        self.open.pop();
                    }
                    self.open.pop();
                    self.clear_fmt();
                    self.tmpl.pop();
                    self.reset_mode(d);
                }
            }
            Token::End(n) if !matches!(n, a::BODY | a::HTML | a::BR) => {}
            t => {
                self.leave_head(d);
                self.html(d, t)
            }
        }
    }
    fn leave_head(&mut self, d: &Document) {
        while self.open.len() > 1 && !self.cur_is(d, a::HEAD) {
            self.open.pop();
        }
        if self.open.len() > 1 {
            self.open.pop();
        }
        if self.mode == Mode::InHead {
            self.mode = Mode::AfterHead;
        }
    }
    fn in_table(&mut self, d: &mut Document, t: Token) {
        match t {
            Token::Text(s) => {
                let c = self.cur();
                let tbl = d.n(c).ns == Ns::Html
                    && matches!(d.n(c).name, a::TABLE | a::TBODY | a::TFOOT | a::THEAD | a::TR | a::TEMPLATE);
                if tbl && s.trim_ascii().is_empty() {
                    self.chars(d, &s)
                } else {
                    self.foster = true;
                    self.in_body(d, Token::Text(s));
                    self.foster = false;
                }
            }
            Token::Comment(s) => self.comment(d, s, 0),
            Token::Doctype { .. } => {}
            Token::Start(t) => match t.name {
                a::CAPTION => {
                    self.clear_to(d, &[a::TABLE]);
                    self.fmt.push(0);
                    self.insert(d, &t);
                    self.mode = Mode::InCaption;
                }
                a::COLGROUP => {
                    self.clear_to(d, &[a::TABLE]);
                    self.insert(d, &t);
                    self.mode = Mode::InColgroup;
                }
                a::COL => {
                    self.clear_to(d, &[a::TABLE]);
                    self.named(d, a::COLGROUP);
                    self.mode = Mode::InColgroup;
                    self.html(d, Token::Start(t))
                }
                a::TBODY | a::TFOOT | a::THEAD => {
                    self.clear_to(d, &[a::TABLE]);
                    self.insert(d, &t);
                    self.mode = Mode::InTableBody;
                }
                a::TD | a::TH | a::TR => {
                    self.clear_to(d, &[a::TABLE]);
                    self.named(d, a::TBODY);
                    self.mode = Mode::InTableBody;
                    self.html(d, Token::Start(t))
                }
                a::TABLE => {
                    if self.table_scope(d, a::TABLE) {
                        self.pop_until(d, a::TABLE);
                        self.reset_mode(d);
                        self.html(d, Token::Start(t))
                    }
                }
                a::STYLE | a::SCRIPT | a::TEMPLATE => self.in_head(d, Token::Start(t)),
                a::INPUT if t.attr(a::TYPE).is_some_and(|v| v.eq_ignore_ascii_case("hidden")) => {
                    self.insert(d, &t);
                    self.open.pop();
                }
                a::FORM => {
                    if self.form == 0 && !self.on_stack(d, a::TEMPLATE) {
                        self.form = self.insert(d, &t);
                        self.open.pop();
                    }
                }
                _ => {
                    self.foster = true;
                    self.in_body(d, Token::Start(t));
                    self.foster = false;
                }
            },
            Token::End(n) => match n {
                a::TABLE => {
                    if self.table_scope(d, a::TABLE) {
                        self.pop_until(d, a::TABLE);
                        self.reset_mode(d);
                    }
                }
                a::BODY | a::CAPTION | a::COL | a::COLGROUP | a::HTML | a::TBODY | a::TD | a::TFOOT | a::TH | a::THEAD | a::TR => {}
                a::TEMPLATE => self.in_head(d, t),
                _ => {
                    self.foster = true;
                    self.in_body(d, t);
                    self.foster = false;
                }
            },
            Token::Eof => self.in_body(d, Token::Eof),
        }
    }
    fn in_body(&mut self, d: &mut Document, t: Token) {
        match t {
            Token::Text(s) => {
                let s = if s.contains('\0') { s.replace('\0', "") } else { s };
                self.reconstruct(d);
                self.chars(d, &s);
                if self.frameset_ok && !s.trim_ascii().is_empty() {
                    self.frameset_ok = false;
                }
            }
            Token::Comment(s) => self.comment(d, s, 0),
            Token::Doctype { .. } => {}
            Token::Start(t) => self.body_start(d, t),
            Token::End(n) => self.body_end(d, n),
            Token::Eof => {
                if !self.tmpl.is_empty() {
                    self.mode = Mode::InTemplate;
                    self.html(d, Token::Eof)
                }
            }
        }
    }
    fn void(&mut self, d: &mut Document, t: &Tag) {
        self.insert(d, t);
        self.open.pop();
    }
    fn body_start(&mut self, d: &mut Document, mut t: Tag) {
        match t.name {
            a::HTML => self.merge_attrs(d, &t),
            a::BASE | a::BASEFONT | a::BGSOUND | a::LINK | a::META | a::NOFRAMES | a::SCRIPT | a::STYLE | a::TEMPLATE | a::TITLE => {
                self.in_head(d, Token::Start(t))
            }
            a::BODY => {
                if self.open.len() > 1 && d.is(self.open[1], a::BODY) {
                    let b = self.open[1];
                    self.frameset_ok = false;
                    for (k, v) in &t.attrs {
                        if !d.has_attr(b, *k) {
                            d.set_attr(b, *k, Some(v));
                        }
                    }
                }
            }
            a::FRAMESET => {
                if self.frameset_ok && self.open.len() > 1 && d.is(self.open[1], a::BODY) {
                    let b = self.open[1];
                    d.remove(b);
                    self.open.truncate(1);
                    self.insert(d, &t);
                    self.mode = Mode::InFrameset;
                }
            }
            a::ADDRESS | a::ARTICLE | a::ASIDE | a::BLOCKQUOTE | a::CENTER | a::DETAILS | a::DIALOG | a::DIR | a::DIV | a::DL
            | a::FIELDSET | a::FIGCAPTION | a::FIGURE | a::FOOTER | a::HEADER | a::HGROUP | a::MAIN | a::MENU | a::NAV | a::OL | a::P
            | a::SEARCH | a::SECTION | a::SUMMARY | a::UL => {
                self.close_p(d);
                self.insert(d, &t);
            }
            n if heading(n) => {
                self.close_p(d);
                if heading(d.n(self.cur()).name) && d.n(self.cur()).ns == Ns::Html {
                    self.open.pop();
                }
                self.insert(d, &t);
            }
            a::PRE | a::LISTING => {
                self.close_p(d);
                self.insert(d, &t);
                self.skip_lf = true;
                self.frameset_ok = false;
            }
            a::FORM => {
                let tm = self.on_stack(d, a::TEMPLATE);
                if self.form == 0 || tm {
                    self.close_p(d);
                    let f = self.insert(d, &t);
                    if !tm {
                        self.form = f;
                    }
                }
            }
            a::LI => {
                self.frameset_ok = false;
                for &e in self.open.clone().iter().rev() {
                    if d.is(e, a::LI) {
                        self.implied_end(d, a::LI);
                        self.pop_until(d, a::LI);
                        break;
                    }
                    let x = d.n(e);
                    if x.ns == Ns::Html && special(x.name) && !matches!(x.name, a::ADDRESS | a::DIV | a::P) {
                        break;
                    }
                }
                self.close_p(d);
                self.insert(d, &t);
            }
            a::DD | a::DT => {
                self.frameset_ok = false;
                for &e in self.open.clone().iter().rev() {
                    let x = d.n(e);
                    if x.ns == Ns::Html && matches!(x.name, a::DD | a::DT) {
                        let n = x.name;
                        self.implied_end(d, n);
                        self.pop_until(d, n);
                        break;
                    }
                    if x.ns == Ns::Html && special(x.name) && !matches!(x.name, a::ADDRESS | a::DIV | a::P) {
                        break;
                    }
                }
                self.close_p(d);
                self.insert(d, &t);
            }
            a::PLAINTEXT => {
                self.close_p(d);
                self.insert(d, &t);
                self.tk.model = Model::Plain;
            }
            a::BUTTON => {
                if self.scope(d, a::BUTTON) {
                    self.implied_end(d, a::EMPTY);
                    self.pop_until(d, a::BUTTON);
                }
                self.reconstruct(d);
                self.insert(d, &t);
                self.frameset_ok = false;
            }
            a::A => {
                if let Some(i) = self.fmt.iter().rposition(|&f| f == 0 || d.n(f).name == a::A) {
                    let f = self.fmt[i];
                    if f != 0 {
                        self.adoption(d, a::A);
                        self.fmt.retain(|&x| x != f);
                        self.open.retain(|&x| x != f);
                    }
                }
                self.reconstruct(d);
                let e = self.insert(d, &t);
                self.push_fmt(d, e);
            }
            a::NOBR => {
                self.reconstruct(d);
                if self.scope(d, a::NOBR) {
                    self.adoption(d, a::NOBR);
                    self.reconstruct(d);
                }
                let e = self.insert(d, &t);
                self.push_fmt(d, e);
            }
            n if formatting(n) => {
                self.reconstruct(d);
                let e = self.insert(d, &t);
                self.push_fmt(d, e);
            }
            a::APPLET | a::MARQUEE | a::OBJECT => {
                self.reconstruct(d);
                self.insert(d, &t);
                self.fmt.push(0);
                self.frameset_ok = false;
            }
            a::TABLE => {
                if !d.quirks {
                    self.close_p(d);
                }
                self.insert(d, &t);
                self.frameset_ok = false;
                self.mode = Mode::InTable;
            }
            a::AREA | a::BR | a::EMBED | a::IMG | a::KEYGEN | a::WBR => {
                self.reconstruct(d);
                self.void(d, &t);
                self.frameset_ok = false;
            }
            a::IMAGE => {
                t.name = a::IMG;
                self.body_start(d, t)
            }
            a::INPUT => {
                self.reconstruct(d);
                self.void(d, &t);
                if !t.attr(a::TYPE).is_some_and(|v| v.eq_ignore_ascii_case("hidden")) {
                    self.frameset_ok = false;
                }
            }
            a::PARAM | a::SOURCE | a::TRACK => self.void(d, &t),
            a::HR => {
                self.close_p(d);
                self.void(d, &t);
                self.frameset_ok = false;
            }
            a::TEXTAREA => {
                self.raw(d, &t, Model::Rcdata);
                self.skip_lf = true;
                self.frameset_ok = false;
            }
            a::XMP => {
                self.close_p(d);
                self.reconstruct(d);
                self.frameset_ok = false;
                self.raw(d, &t, Model::Raw)
            }
            a::IFRAME => {
                self.frameset_ok = false;
                self.raw(d, &t, Model::Raw)
            }
            a::NOEMBED => self.raw(d, &t, Model::Raw),
            a::NOSCRIPT if self.scripting => self.raw(d, &t, Model::Raw),
            a::SELECT => {
                self.reconstruct(d);
                self.insert(d, &t);
                self.frameset_ok = false;
                self.mode = Mode::InSelect;
            }
            a::OPTGROUP | a::OPTION => {
                if self.cur_is(d, a::OPTION) {
                    self.open.pop();
                }
                self.reconstruct(d);
                self.insert(d, &t);
            }
            a::RB | a::RTC => {
                if self.scope(d, a::RUBY) {
                    self.implied_end(d, a::EMPTY);
                }
                self.insert(d, &t);
            }
            a::RP | a::RT => {
                if self.scope(d, a::RUBY) {
                    self.implied_end(d, a::RTC);
                }
                self.insert(d, &t);
            }
            a::MATH | a::SVG => {
                self.reconstruct(d);
                let ns = if t.name == a::SVG { Ns::Svg } else { Ns::MathMl };
                if ns == Ns::Svg {
                    adjust_svg(&mut t);
                }
                self.insert_ns(d, &t, ns);
                if t.self_closing {
                    self.open.pop();
                }
            }
            a::CAPTION | a::COL | a::COLGROUP | a::FRAME | a::HEAD | a::TBODY | a::TD | a::TFOOT | a::TH | a::THEAD | a::TR => {}
            _ => {
                self.reconstruct(d);
                self.insert(d, &t);
            }
        }
    }
    fn body_end(&mut self, d: &mut Document, n: Atom) {
        match n {
            a::TEMPLATE => self.in_head(d, Token::End(n)),
            a::BODY | a::HTML => {
                if self.scope(d, a::BODY) {
                    self.mode = Mode::AfterBody;
                }
            }
            a::ADDRESS | a::ARTICLE | a::ASIDE | a::BLOCKQUOTE | a::BUTTON | a::CENTER | a::DETAILS | a::DIALOG | a::DIR | a::DIV
            | a::DL | a::FIELDSET | a::FIGCAPTION | a::FIGURE | a::FOOTER | a::HEADER | a::HGROUP | a::LISTING | a::MAIN | a::MENU
            | a::NAV | a::OL | a::PRE | a::SEARCH | a::SECTION | a::SUMMARY | a::UL => {
                if self.scope(d, n) {
                    self.implied_end(d, a::EMPTY);
                    self.pop_until(d, n);
                }
            }
            a::FORM => {
                if !self.on_stack(d, a::TEMPLATE) {
                    let f = std::mem::take(&mut self.form);
                    if f != 0 && self.open.contains(&f) {
                        self.implied_end(d, a::EMPTY);
                        self.open.retain(|&e| e != f);
                    }
                } else if self.scope(d, a::FORM) {
                    self.implied_end(d, a::EMPTY);
                    self.pop_until(d, a::FORM);
                }
            }
            a::P => {
                if !self.p_scope(d) {
                    self.named(d, a::P);
                }
                self.close_p(d);
            }
            a::LI => {
                if self.in_scope(d, a::LI, &[a::OL, a::UL]) {
                    self.implied_end(d, a::LI);
                    self.pop_until(d, a::LI);
                }
            }
            a::DD | a::DT => {
                if self.scope(d, n) {
                    self.implied_end(d, n);
                    self.pop_until(d, n);
                }
            }
            n if heading(n) => {
                if [a::H1, a::H2, a::H3, a::H4, a::H5, a::H6].iter().any(|&h| self.scope(d, h)) {
                    self.implied_end(d, a::EMPTY);
                    while self.open.len() > 1 {
                        let e = self.open.pop().unwrap();
                        if heading(d.n(e).name) {
                            break;
                        }
                    }
                }
            }
            n if formatting(n) => self.adoption(d, n),
            a::APPLET | a::MARQUEE | a::OBJECT => {
                if self.scope(d, n) {
                    self.implied_end(d, a::EMPTY);
                    self.pop_until(d, n);
                    self.clear_fmt();
                }
            }
            a::BR => {
                self.reconstruct(d);
                self.named(d, a::BR);
                self.open.pop();
                self.frameset_ok = false;
            }
            _ => self.any_end(d, n),
        }
    }
}

fn adjust_svg(t: &mut Tag) {
    const TAGS: &[&str] = &[
        "altGlyph", "animateMotion", "animateTransform", "clipPath", "feBlend", "feColorMatrix", "feComponentTransfer", "feComposite",
        "feConvolveMatrix", "feDiffuseLighting", "feDisplacementMap", "feDistantLight", "feDropShadow", "feFlood", "feFuncA", "feFuncB",
        "feFuncG", "feFuncR", "feGaussianBlur", "feImage", "feMerge", "feMergeNode", "feMorphology", "feOffset", "fePointLight",
        "feSpecularLighting", "feSpotLight", "feTile", "feTurbulence", "foreignObject", "linearGradient", "radialGradient", "textPath",
    ];
    const ATTRS: &[&str] = &[
        "attributeName", "attributeType", "baseFrequency", "calcMode", "clipPathUnits", "diffuseConstant", "edgeMode", "filterUnits",
        "gradientTransform", "gradientUnits", "kernelMatrix", "keyPoints", "keySplines", "keyTimes", "lengthAdjust", "limitingConeAngle",
        "markerHeight", "markerUnits", "markerWidth", "maskContentUnits", "maskUnits", "numOctaves", "pathLength", "patternContentUnits",
        "patternTransform", "patternUnits", "pointsAtX", "pointsAtY", "pointsAtZ", "preserveAlpha", "preserveAspectRatio",
        "primitiveUnits", "refX", "refY", "repeatCount", "repeatDur", "spreadMethod", "startOffset", "stdDeviation", "stitchTiles",
        "surfaceScale", "tableValues", "targetX", "targetY", "textLength", "viewBox", "viewTarget", "xChannelSelector",
        "yChannelSelector", "zoomAndPan",
    ];
    let fix = |n: Atom, list: &[&str]| {
        list.iter().find(|x| x.len() == n.s().len() && x.eq_ignore_ascii_case(n.s())).map_or(n, |x| Atom::new(x))
    };
    t.name = fix(t.name, TAGS);
    for (k, _) in &mut t.attrs {
        *k = fix(*k, ATTRS);
    }
}
