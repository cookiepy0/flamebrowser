//! Uma página viva: carregamento incremental, folhas, scripts, imagens,
//! fontes e o ciclo estilo → layout → pintura. Nada roda sem evento.

mod form;
mod input;

use crate::atom::{self, Atom, FxMap};
use crate::css::cascade::{SheetRef, Stylist, LAYOUT, PAINT};
use crate::css::sheet::{media, Env, Sheet};
use crate::css::style::*;
use crate::dom::{flag, Document, Kind, NodeId, Ns};
use crate::font::{Fonts, WebState};
use crate::html::{Parser, Step};
use crate::ipc::{Conn, R};
use crate::js::Js;
use crate::layout::{self, BoxId, FKind, Frag, Lay, Part};
use crate::net::{self, Dest, Req, F_CORS, F_INCLUDE, F_SAME};
use crate::paint::image::{Bitmap, Images, State};
use crate::paint::{self, Builder, Painter, Scene, Tiles};
use crate::url::Url;
use flame_core::capsule::{SealedCapsule, MAX_TILES_PER_CAPSULE};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

pub use form::Submit;
pub use input::*;

/// Avisos para a interface.
pub enum Ui {
    Title(String),
    Url(String),
    Favicon(Vec<u8>),
    Cursor(String),
    Status(String),
    /// Navegar: (url, método, corpo, tipo, substituir)
    Navigate(Submit),
    Open(String),
    Progress(f32),
    Loaded,
    Error(String),
    Back(i32),
    /// pushState/replaceState: (url, substituir)
    History(String, bool),
    Download(String),
    Copy(String),
    Menu { x: f32, y: f32, link: String, image: String, text: String, edit: bool },
    /// Lista suspensa de `<select>`: nó, retângulo, opções, índice atual.
    Select { node: NodeId, rect: [f32; 4], items: Vec<(String, bool)>, cur: i32 },
    Dialog(String),
    Focus(bool),
}
pub enum Want {
    Doc,
    Text(String),
    Img(Rc<str>),
    Font(usize, usize),
    Js(u32),
    Icon,
}
struct Flight {
    want: Want,
    buf: Vec<u8>,
    status: u16,
    url: String,
    ctype: String,
}
#[derive(Default)]
struct Css {
    url: Option<String>,
    media: String,
    sheet: Option<SheetRef>,
    imports: Vec<Css>,
    done: bool,
    alt: bool,
}
enum Res {
    Pending,
    /// Texto, URL final, tipo.
    Ok(Rc<str>, String),
    Fail,
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum When {
    Block,
    Defer,
    Async,
    Order,
}
struct Scr {
    node: NodeId,
    url: Option<String>,
    module: bool,
    when: When,
}
#[derive(Clone, Copy, PartialEq, PartialOrd, Debug)]
pub enum Phase {
    Loading,
    Interactive,
    Complete,
}

pub struct Page {
    pub d: Document,
    pub url: Url,
    pub base: Url,
    pub origin: String,
    pub referrer: String,
    pub charset: &'static encoding_rs::Encoding,
    pub st: Stylist,
    pub f: Fonts,
    pub im: Images,
    pub net: Conn,
    pub js: Option<Box<Js>>,
    lc: layout::Cache,
    pub root: Option<Rc<Frag>>,
    counters: FxMap<BoxId, Vec<Rc<str>>>,
    use_counters: bool,
    nat: FxMap<NodeId, (f32, f32)>,
    css: FxMap<NodeId, Css>,
    pub adopted: FxMap<NodeId, Vec<SheetRef>>,
    parser: Option<Parser>,
    dec: Option<encoding_rs::Decoder>,
    raw: Vec<u8>,
    plain: bool,
    eof: bool,
    fl: FxMap<u32, Flight>,
    next: u32,
    res: FxMap<String, Res>,
    blocked: Option<Scr>,
    queue: Vec<Scr>,
    running: u32,
    pub phase: Phase,
    dcl: bool,
    pub vw: f32,
    pub vh: f32,
    pub scale: f32,
    pub dark: bool,
    pub scroll: (f32, f32),
    pub sel: FxMap<NodeId, (u32, u32)>,
    pub canvas: FxMap<NodeId, Rc<Bitmap>>,
    pub tiles: Tiles,
    pub seq: u64,
    pub ui: Vec<Ui>,
    pub paint_dirty: bool,
    full_layout: bool,
    geo: Option<FxMap<NodeId, Vec<[f32; 4]>>>,
    pub inp: Input,
    pub start: Instant,
    last_frame: Instant,
    frame_cost: Duration,
    painted: bool,
    pub stats: Stats,
    title: String,
    frag_done: bool,
    started: bool,
    /// Texto cujo script embutido escreve no documento em andamento.
    writing: u32,
}
#[derive(Default, Debug, Clone)]
pub struct Stats {
    pub style: Duration,
    pub layout: Duration,
    pub list: Duration,
    pub raster: Duration,
    pub js: Duration,
    pub parse: Duration,
    pub tiles: u32,
    pub frames: u32,
    pub layouts: u32,
}

pub struct View {
    pub w: f32,
    pub h: f32,
    pub scale: f32,
    pub dark: bool,
}

impl Page {
    pub fn new(url: Url, referrer: String, net: Conn, f: Fonts, v: &View, script: bool) -> Box<Page> {
        let env = Env { w: v.w, h: v.h, dark: v.dark, dpr: v.scale };
        let origin = url.origin();
        let mut p = Box::new(Page {
            d: Document::new(),
            base: url.clone(),
            url,
            origin,
            referrer,
            charset: encoding_rs::UTF_8,
            st: Stylist::new(env),
            f,
            im: Images::default(),
            net,
            js: None,
            lc: Default::default(),
            root: None,
            counters: FxMap::default(),
            use_counters: false,
            nat: FxMap::default(),
            css: FxMap::default(),
            adopted: FxMap::default(),
            parser: Some(Parser::new(script)),
            dec: None,
            raw: vec![],
            plain: false,
            eof: false,
            fl: FxMap::default(),
            next: 1,
            res: FxMap::default(),
            blocked: None,
            queue: vec![],
            running: 0,
            phase: Phase::Loading,
            dcl: false,
            vw: v.w,
            vh: v.h,
            scale: v.scale,
            dark: v.dark,
            scroll: (0.0, 0.0),
            sel: FxMap::default(),
            canvas: FxMap::default(),
            tiles: Tiles::default(),
            seq: 0,
            ui: vec![],
            paint_dirty: true,
            full_layout: true,
            geo: None,
            inp: Input::default(),
            start: Instant::now(),
            last_frame: Instant::now() - Duration::from_secs(1),
            frame_cost: Duration::ZERO,
            painted: false,
            stats: Stats::default(),
            title: String::new(),
            frag_done: false,
            started: false,
            writing: 0,
        });
        p.d.track_ce = script;
        if script {
            p.js = Some(Js::new(&mut p));
        }
        p
    }
    pub fn now(&self) -> f64 {
        self.start.elapsed().as_secs_f64() * 1000.0
    }

    // ---- rede ----

    pub fn fetch(&mut self, want: Want, mut q: Req) -> u32 {
        let id = self.next;
        self.next += 1;
        q.id = id;
        q.top = self.url.to_string();
        if q.origin.is_empty() && q.dest != Dest::Document {
            q.origin = self.origin.clone();
        }
        if !matches!(want, Want::Doc) {
            q.referrer = self.url.no_frag();
        }
        self.fl.insert(id, Flight { want, buf: vec![], status: 0, url: q.url.clone(), ctype: String::new() });
        if let Some((t, b)) = data_url(&q.url) {
            // `data:` não passa pela rede.
            let fl = self.fl.get_mut(&id).unwrap();
            fl.ctype = t.clone();
            fl.status = 200;
            if let Want::Doc = fl.want {
                let u = q.url.clone();
                self.doc_head(&u, &[("content-type".into(), t)]);
                self.feed(&b);
            } else if let Want::Js(j) = fl.want {
                let u = q.url.clone();
                crate::js::fetch_head(self, j, 200, &u, false, &[("content-type".into(), t)]);
                crate::js::fetch_data(self, j, &b);
            } else {
                fl.buf = b;
            }
            self.finish(id, None);
            return id;
        }
        self.net.send(q.frame());
        id
    }
    pub fn abort(&mut self, id: u32) {
        if self.fl.remove(&id).is_some() {
            self.net.send(crate::ipc::W::new(net::ABORT).u32(id));
        }
    }
    pub fn abort_js(&mut self, j: u32) {
        if let Some(id) = self.fl.iter().find(|f| matches!(f.1.want, Want::Js(x) if x == j)).map(|f| *f.0) {
            self.abort(id);
        }
    }
    /// Pede o documento desta página.
    pub fn navigate(&mut self, method: &str, body: Vec<u8>, ctype: &str, reload: bool) {
        let u = self.url.to_string();
        if u.starts_with("about:") {
            self.started = true;
            self.eof = true;
            return self.feed(b"<!doctype html><body>");
        }
        let mut q = Req::get(0, Dest::Document, &self.url.no_frag(), &u);
        q.method = method.into();
        q.body = body;
        q.referrer = self.referrer.clone();
        if !ctype.is_empty() {
            q.headers.push(("Content-Type".into(), ctype.into()));
        }
        if method != "GET" {
            q.origin = Url::parse(&self.referrer, None).map_or("null".into(), |u| u.origin());
        }
        if reload {
            q.flags |= net::F_RELOAD;
        }
        self.fetch(Want::Doc, q);
    }
    /// Resposta do documento: URL final depois dos redirecionamentos.
    fn doc_head(&mut self, url: &str, h: &[(String, String)]) {
        self.started = true;
        if let Some(mut u) = Url::parse(url, None) {
            if u.frag.is_none() {
                u.frag = self.url.frag.clone();
            }
            self.origin = u.origin();
            self.base = u.clone();
            self.url = u;
        }
        self.ui.push(Ui::Url(self.url.to_string()));
        let ct = net::header(h, "content-type").unwrap_or("").to_string();
        let att = net::header(h, "content-disposition").is_some_and(|d| d.trim_start().to_ascii_lowercase().starts_with("attachment"));
        let t = ct.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
        let show = t.is_empty() || t.starts_with("text/") || t.starts_with("image/") || t.contains("json") || t.contains("xml") || t.contains("javascript");
        if att || !show {
            self.fl.retain(|_, f| !matches!(f.want, Want::Doc));
            self.ui.push(Ui::Download(self.url.to_string()));
            return;
        }
        if let Some((_, r)) = h.iter().find(|x| x.0 == "refresh") {
            let r = r.replace('"', "&quot;");
            self.parser.as_mut().unwrap().push(&format!("<meta http-equiv=refresh content=\"{r}\">"));
        }
        self.begin_doc(&ct);
    }
    fn error_page(&mut self, e: &str) {
        self.started = true;
        self.ui.push(Ui::Error(e.to_string()));
        let x = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;");
        let h = format!(
            "<!doctype html><title>{0}</title><style>body{{font:15px/1.5 system-ui;margin:0;display:grid;place-items:center;min-height:100vh;background:Canvas;color:CanvasText}}main{{max-width:34em;padding:2em}}h1{{font-size:1.4em}}p{{opacity:.75;word-break:break-word}}</style><main><h1>Não foi possível abrir a página</h1><p>{0}</p><p>{1}</p></main>",
            x(&self.url.to_string()),
            x(e)
        );
        self.dec = Some(encoding_rs::UTF_8.new_decoder());
        self.parser.as_mut().unwrap().push(&h);
    }
    /// Define como interpretar o corpo a partir do tipo.
    pub fn begin_doc(&mut self, ctype: &str) {
        let ct = ctype.to_ascii_lowercase();
        if let Some(c) = ct.split("charset=").nth(1) {
            let c = c.trim_matches(['"', '\'', ' ']).split(';').next().unwrap_or("");
            if let Some(e) = encoding_rs::Encoding::for_label(c.trim().as_bytes()) {
                self.dec = Some(e.new_decoder());
                self.charset = e;
            }
        }
        let t = ct.split(';').next().unwrap_or("").trim();
        if t.starts_with("image/") {
            self.plain = true;
            let u = self.url.to_string();
            let h = format!("<body style='margin:0;background:#1b1b1b;display:grid;place-items:center;min-height:100vh'><img src=\"{}\" style='max-width:100%'>", u.replace('"', "%22"));
            self.parser.as_mut().unwrap().push(&h);
        } else if !(t.is_empty() || t.contains("html") || t.ends_with("xml")) {
            self.plain = true;
            if self.dec.is_none() {
                self.dec = Some(encoding_rs::UTF_8.new_decoder());
            }
            self.parser.as_mut().unwrap().push("<body><pre style='white-space:pre-wrap;word-break:break-word'>");
        }
    }
    pub fn on_net(&mut self, k: u8, b: &[u8]) {
        let mut r = R(b);
        let Some(id) = (if matches!(k, net::COOKIES) { Some(0) } else { r.u32() }) else { return };
        match k {
            net::HEAD => {
                let (Some(st), Some(url), Some(red), Some(n)) = (r.u32(), r.str(), r.u8(), r.u32()) else { return };
                let mut h = vec![];
                for _ in 0..n.min(400) {
                    let (Some(k), Some(v)) = (r.str(), r.str()) else { break };
                    h.push((k, v));
                }
                let Some(f) = self.fl.get_mut(&id) else { return };
                f.status = st as u16;
                f.ctype = net::header(&h, "content-type").unwrap_or("").to_string();
                f.url = url.clone();
                match f.want {
                    Want::Js(j) => crate::js::fetch_head(self, j, st as u16, &url, red != 0, &h),
                    Want::Doc => self.doc_head(&url, &h),
                    _ => {}
                }
            }
            net::DATA => {
                let Some(d) = r.bytes() else { return };
                let Some(f) = self.fl.get_mut(&id) else { return };
                match f.want {
                    Want::Doc => self.feed(d),
                    Want::Js(j) => crate::js::fetch_data(self, j, d),
                    _ => f.buf.extend_from_slice(d),
                }
            }
            net::END => {
                let ok = r.u8() == Some(1);
                let e = r.str().unwrap_or_default();
                self.finish(id, (!ok).then_some(e));
            }
            net::WS_OPENED | net::WS_MSG | net::WS_CLOSED => crate::js::ws_event(self, k, id, &mut r),
            _ => {}
        }
    }
    fn finish(&mut self, id: u32, err: Option<String>) {
        let Some(f) = self.fl.remove(&id) else { return };
        let good = err.is_none() && (200..400).contains(&f.status);
        match f.want {
            Want::Doc => {
                if let Some(e) = err.filter(|_| !self.started) {
                    self.error_page(&e);
                }
                self.eof = true;
                self.feed(&[]);
                self.pump();
            }
            Want::Text(u) => {
                let r = if good {
                    let label = f.ctype.to_ascii_lowercase().split("charset=").nth(1).and_then(|c| encoding_rs::Encoding::for_label(c.trim_matches(['"', ' ', ';']).as_bytes()));
                    let enc = label.unwrap_or(self.charset);
                    let (t, _, _) = enc.decode(&f.buf);
                    Res::Ok(t.as_ref().into(), f.url)
                } else {
                    Res::Fail
                };
                self.res.insert(u.clone(), r);
                self.css_ready(&u);
                self.pump();
            }
            Want::Img(u) => {
                self.im.load(&u, good.then_some(f.buf));
                self.image_ready(&u);
            }
            Want::Font(i, src) => {
                if self.f.load_web(i, good.then_some(&f.buf)) {
                    self.lc.clear();
                    self.full_layout = true;
                } else {
                    self.font_src(i, src + 1);
                }
            }
            Want::Js(j) => crate::js::fetch_end(self, j, err),
            Want::Icon => {
                if good {
                    self.icon(&f.buf);
                }
            }
        }
        self.check_done();
    }
    fn icon(&mut self, b: &[u8]) {
        let u: Rc<str> = "flame:icon".into();
        if self.im.load(&u, Some(b.to_vec())) {
            if let Some(b) = self.im.bitmap(&u, 32.0, 32.0) {
                let mut o = vec![];
                o.extend_from_slice(&b.w.to_le_bytes());
                o.extend_from_slice(&b.h.to_le_bytes());
                for p in &b.px {
                    o.extend_from_slice(&p.to_le_bytes());
                }
                self.ui.push(Ui::Favicon(o));
            }
        }
    }

    // ---- análise ----

    fn feed(&mut self, b: &[u8]) {
        let t = Instant::now();
        let last = self.eof;
        let mut hold;
        let mut src = b;
        if self.dec.is_none() {
            self.raw.extend_from_slice(b);
            if self.raw.len() < 1024 && !last {
                return;
            }
            let e = sniff(&self.raw);
            self.charset = e;
            self.dec = Some(e.new_decoder());
            hold = std::mem::take(&mut self.raw);
            src = &hold;
        } else {
            hold = vec![];
        }
        if self.plain && self.url.path.is_empty() {
            src = &[];
        }
        if let Some(d) = &mut self.dec {
            let mut o = String::with_capacity(d.max_utf8_buffer_length(src.len()).unwrap_or(src.len() * 3));
            let _ = d.decode_to_string(src, &mut o, last);
            if let Some(p) = &mut self.parser {
                if self.plain {
                    if self.d.child_named(self.d.doc_el(), atom::BODY) != 0 || !o.is_empty() {
                        o = o.replace('&', "&amp;").replace('<', "&lt;");
                    }
                }
                p.push(&o);
            }
        }
        hold.clear();
        if last {
            if let Some(p) = &mut self.parser {
                p.finish();
            }
        }
        self.stats.parse += t.elapsed();
        self.pump();
    }
    /// Avança o parser até faltar dado ou um script bloquear.
    pub fn pump(&mut self) {
        if self.running > 0 {
            return;
        }
        loop {
            if let Some(s) = &self.blocked {
                if !self.ready(s) || self.css_pending() {
                    self.preload();
                    return;
                }
                let s = self.blocked.take().unwrap();
                self.exec(s);
                continue;
            }
            let Some(mut p) = self.parser.take() else { break };
            let t = Instant::now();
            let r = p.run(&mut self.d);
            self.stats.parse += t.elapsed();
            self.parser = Some(p);
            self.adopt();
            match r {
                Step::Script(n) => self.script(n, true),
                Step::More => break,
                Step::Done => {
                    self.parser = None;
                    self.phase = Phase::Interactive;
                    self.adopt();
                    if let Some(j) = &mut self.js {
                        j.ready_state();
                    }
                    self.doc_event("readystatechange");
                    break;
                }
            }
        }
        self.run_queue();
        self.check_done();
    }
    fn run_queue(&mut self) {
        loop {
            // Assíncronos assim que chegam; adiados em ordem após o parse.
            let mut pick = None;
            for (i, s) in self.queue.iter().enumerate() {
                let first = !self.queue[..i].iter().any(|q| q.when == s.when);
                let ok = match s.when {
                    When::Async => true,
                    When::Order => first,
                    _ => first && self.parser.is_none() && !self.css_pending(),
                };
                if ok && self.ready(s) {
                    pick = Some(i);
                    break;
                }
            }
            let Some(i) = pick else { return };
            let s = self.queue.remove(i);
            self.exec(s);
        }
    }
    fn check_done(&mut self) {
        if self.running > 0 || self.parser.is_some() {
            return;
        }
        if !self.dcl && !self.queue.iter().any(|s| s.when == When::Defer) {
            self.dcl = true;
            self.doc_event("DOMContentLoaded");
        }
        if self.dcl && self.phase == Phase::Interactive && self.queue.is_empty() {
            let busy = self.fl.values().any(|f| !matches!(f.want, Want::Js(_) | Want::Icon));
            if !busy {
                self.phase = Phase::Complete;
                if let Some(j) = &mut self.js {
                    j.ready_state();
                }
                self.doc_event("readystatechange");
                crate::js::window_event(self, "load");
                self.ui.push(Ui::Loaded);
                self.favicon();
            }
        }
    }
    fn doc_event(&mut self, n: &str) {
        let r = self.d.root;
        crate::js::fire(self, r, n, n == "DOMContentLoaded", false);
    }
    fn favicon(&mut self) {
        let h = self.d.child_named(self.d.doc_el(), atom::HEAD);
        let mut best: Option<String> = None;
        for l in self.d.children(h) {
            if self.d.is(l, atom::LINK) {
                let rel = self.d.attr(l, atom::REL).unwrap_or("").to_ascii_lowercase();
                if rel.split_ascii_whitespace().any(|r| r == "icon") {
                    if let Some(u) = self.d.attr(l, atom::HREF) {
                        best = Some(u.to_string());
                    }
                }
            }
        }
        let u = match best {
            Some(u) => self.abs(&u),
            None if self.url.scheme.starts_with("http") => format!("{}/favicon.ico", self.origin),
            None => return,
        };
        self.fetch(Want::Icon, Req::get(0, Dest::Image, &u, ""));
    }
    /// URL absoluta relativa à base do documento.
    pub fn abs(&self, u: &str) -> String {
        Url::parse(u.trim(), Some(&self.base)).map(|u| u.to_string()).unwrap_or_default()
    }

    // ---- nós recém-conectados ----

    /// Reage a elementos inseridos: folhas, imagens, scripts dinâmicos.
    pub fn adopt(&mut self) {
        while !self.d.inserted.is_empty() {
            for n in std::mem::take(&mut self.d.inserted) {
                if !self.d.connected(n) {
                    continue;
                }
                let x = self.d.n(n);
                if x.ns != Ns::Html {
                    if x.name == atom::STYLE && x.ns == Ns::Svg {
                        self.style_el(n);
                    }
                    continue;
                }
                match x.name {
                    atom::STYLE => {
                        if self.parser.is_none() || self.d.n(n).first != 0 || !self.d.has(n, flag::PARSER_INSERTED) {
                            self.style_el(n)
                        }
                    }
                    atom::LINK => self.link_el(n),
                    atom::IMG | atom::VIDEO | atom::INPUT | atom::IMAGE => self.img_el(n),
                    atom::SOURCE => {
                        let p = self.d.n(n).parent;
                        if self.d.is(p, atom::PICTURE) {
                            let l: Vec<NodeId> = self.d.children(p).filter(|c| self.d.is(*c, atom::IMG)).collect();
                            for i in l {
                                self.img_el(i);
                            }
                        }
                    }
                    atom::BASE => {
                        if let Some(u) = self.d.attr(n, atom::HREF).and_then(|u| Url::parse(u, Some(&self.url))) {
                            self.base = u;
                        }
                    }
                    atom::META => self.meta_el(n),
                    atom::SCRIPT => {
                        if !self.d.has(n, flag::PARSER_INSERTED) {
                            self.script(n, false)
                        }
                    }
                    _ => {}
                }
            }
        }
        if !self.d.removed.is_empty() {
            self.d.removed.retain(|_| false);
        }
    }
    fn meta_el(&mut self, n: NodeId) {
        if self.d.attr(n, Atom::new("http-equiv")).is_some_and(|v| v.eq_ignore_ascii_case("refresh")) {
            if let Some(c) = self.d.attr(n, atom::CONTENT) {
                let (t, u) = c.split_once([';', ',']).unwrap_or((c, ""));
                let secs = t.trim().parse::<f64>().unwrap_or(0.0);
                let u = u.trim();
                let u = u.get(..4).filter(|p| p.eq_ignore_ascii_case("url=")).map_or(u, |_| &u[4..]).trim_matches(['"', '\'', ' ']);
                let u = if u.is_empty() { self.url.to_string() } else { self.abs(u) };
                if secs <= 5.0 && self.js.is_none() || secs <= 30.0 && !u.is_empty() && u != self.url.to_string() {
                    self.inp.refresh = Some((self.now() + secs * 1000.0, u));
                }
            }
        }
    }
    fn style_el(&mut self, n: NodeId) {
        let t = self.d.attr(n, atom::TYPE).unwrap_or("").to_ascii_lowercase();
        if !t.is_empty() && t != "text/css" {
            return;
        }
        let text = self.d.text_content(n);
        let media = self.d.attr(n, atom::MEDIA).unwrap_or("").to_string();
        let base = self.base.to_string();
        let sheet = Rc::new(RefCell::new(Sheet::parse(&text, &base)));
        let mut c = Css { url: None, media, sheet: Some(sheet), imports: vec![], done: true, alt: false };
        self.imports(&mut c, 0);
        self.css.insert(n, c);
        self.d.sheets_dirty = true;
    }
    /// `<style>` cujo texto mudou depois de inserido.
    pub fn style_changed(&mut self, n: NodeId) {
        if self.d.connected(n) {
            self.style_el(n);
        }
    }
    pub fn sheet_of(&self, n: NodeId) -> Option<SheetRef> {
        self.css.get(&n)?.sheet.clone()
    }
    fn link_el(&mut self, n: NodeId) {
        let rel = self.d.attr(n, atom::REL).unwrap_or("").to_ascii_lowercase();
        let has = |r: &str| rel.split_ascii_whitespace().any(|x| x == r);
        let Some(h) = self.d.attr(n, atom::HREF).filter(|h| !h.trim().is_empty()) else { return };
        let u = self.abs(h);
        if has("stylesheet") {
            let media = self.d.attr(n, atom::MEDIA).unwrap_or("").to_string();
            let c = Css { url: Some(u.clone()), media, sheet: None, imports: vec![], done: false, alt: has("alternate") || self.d.has_attr(n, atom::DISABLED) };
            if self.css.get(&n).is_some_and(|o| o.url == c.url && o.done) {
                let o = self.css.get_mut(&n).unwrap();
                o.media = c.media;
                o.alt = c.alt;
                self.d.sheets_dirty = true;
                return;
            }
            self.css.insert(n, c);
            self.text(&u, Dest::Style, false);
            self.css_ready(&u);
        } else if has("preload") || has("modulepreload") {
            let k = self.d.attr(n, Atom::new("as")).unwrap_or(if has("modulepreload") { "script" } else { "" }).to_ascii_lowercase();
            match k.as_str() {
                "script" => {
                    let cors = has("modulepreload") || self.d.has_attr(n, atom::CROSSORIGIN);
                    self.text(&u, Dest::Script, cors)
                }
                "style" => self.text(&u, Dest::Style, false),
                _ => {}
            }
            crate::js::later(self, n, "load");
        }
    }
    /// Pede um recurso textual uma única vez por página.
    fn text(&mut self, u: &str, dest: Dest, cors: bool) {
        if self.res.contains_key(u) {
            return;
        }
        self.res.insert(u.to_string(), Res::Pending);
        let mut q = Req::get(0, dest, u, "");
        q.flags = if cors { F_CORS | F_SAME } else { F_INCLUDE };
        self.fetch(Want::Text(u.to_string()), q);
    }
    fn imports(&mut self, c: &mut Css, dep: u32) {
        let l = c.sheet.as_ref().map(|s| s.borrow().imports.clone()).unwrap_or_default();
        for (u, m) in l {
            if dep > 8 {
                break;
            }
            let u = Url::parse(&u, Some(&self.base)).map(|u| u.to_string()).unwrap_or(u);
            self.text(&u, Dest::Style, false);
            let mut k = Css { url: Some(u), media: m, sheet: None, imports: vec![], done: false, alt: false };
            self.css_fill(&mut k, dep + 1);
            c.imports.push(k);
        }
    }
    fn css_fill(&mut self, c: &mut Css, dep: u32) {
        if !c.done {
            if let Some(u) = &c.url {
                match self.res.get(u) {
                    Some(Res::Ok(t, base)) => {
                        let s = Sheet::parse(t, base);
                        c.sheet = Some(Rc::new(RefCell::new(s)));
                        c.done = true;
                        self.imports(c, dep);
                    }
                    Some(Res::Fail) => c.done = true,
                    _ => {}
                }
            }
        }
        for k in &mut c.imports {
            self.css_fill(k, dep + 1);
        }
    }
    fn css_ready(&mut self, u: &str) {
        fn uses(c: &Css, u: &str) -> bool {
            !c.done && c.url.as_deref() == Some(u) || c.imports.iter().any(|c| uses(c, u))
        }
        if matches!(self.res.get(u), Some(Res::Pending) | None) {
            return;
        }
        let l: Vec<NodeId> = self.css.iter().filter(|c| uses(c.1, u)).map(|c| *c.0).collect();
        let fail = matches!(self.res.get(u), Some(Res::Fail));
        for n in l {
            let mut c = self.css.remove(&n).unwrap();
            self.css_fill(&mut c, 0);
            let own = c.url.as_deref() == Some(u);
            self.css.insert(n, c);
            self.d.sheets_dirty = true;
            if own {
                crate::js::later(self, n, if fail { "error" } else { "load" });
            }
        }
    }
    /// Alguma folha que se aplica ainda está a caminho?
    fn css_pending(&self) -> bool {
        fn p(c: &Css, e: &Env) -> bool {
            media(&c.media, e) && !c.alt && (!c.done || c.imports.iter().any(|c| p(c, e)))
        }
        self.css.iter().any(|(n, c)| self.d.connected(*n) && p(c, &self.st.env))
    }
    pub fn restyle_sheets(&mut self) {
        self.d.sheets_dirty = false;
        fn flat(c: &Css, e: &Env, o: &mut Vec<SheetRef>) {
            if c.alt || !media(&c.media, e) {
                return;
            }
            for i in &c.imports {
                flat(i, e, o);
            }
            if let Some(s) = &c.sheet {
                if !s.borrow().disabled {
                    o.push(s.clone());
                }
            }
        }
        self.css.retain(|n, _| self.d.connected(*n));
        let env = self.st.env;
        let mut roots: Vec<(NodeId, Vec<(NodeId, Vec<SheetRef>)>)> = vec![(self.d.root, vec![])];
        for r in &self.d.shadow_roots {
            if self.d.connected(*r) {
                roots.push((*r, vec![]));
            }
        }
        for (n, c) in &self.css {
            let r = self.d.tree_root(*n);
            let mut l = vec![];
            flat(c, &env, &mut l);
            if let Some(x) = roots.iter_mut().find(|x| x.0 == r) {
                x.1.push((*n, l));
            }
        }
        let mut lists = vec![];
        for (r, mut l) in roots {
            if l.len() > 1 {
                // Ordem do documento entre os donos.
                let mut ord: FxMap<NodeId, usize> = FxMap::default();
                for (i, x) in self.d.descendants(r).enumerate() {
                    if matches!(self.d.n(x).name, atom::STYLE | atom::LINK) {
                        ord.insert(x, i);
                    }
                }
                l.sort_by_key(|x| ord.get(&x.0).copied().unwrap_or(usize::MAX));
            }
            let mut o: Vec<SheetRef> = l.into_iter().flat_map(|x| x.1).collect();
            if let Some(a) = self.adopted.get(&r) {
                o.extend(a.iter().filter(|s| !s.borrow().disabled).cloned());
            }
            lists.push((r, o));
        }
        self.use_counters = lists.iter().any(|l| l.1.iter().any(|s| s.borrow().rules.first().is_some_and(|r| r.src.text.contains("counter"))));
        self.st.set_sheets(&mut self.d, lists);
        let r = self.d.doc_el();
        if r != 0 {
            self.d.dirty_tree(r);
        }
        let fonts = self.st.fonts();
        self.f.set_web(fonts);
        self.lc.clear();
        self.full_layout = true;
    }

    // ---- imagens ----

    /// Escolhe a fonte de `<img>`/`<picture>`/`<video poster>`.
    pub fn img_el(&mut self, n: NodeId) {
        let d = &self.d;
        let name = d.n(n).name;
        if name == atom::INPUT && !d.input_type(n).eq_ignore_ascii_case("image") {
            return;
        }
        let pick = if name == atom::VIDEO {
            d.attr(n, atom::POSTER).map(|s| s.to_string())
        } else {
            let mut o = None;
            let p = d.n(n).parent;
            if d.is(p, atom::PICTURE) {
                for s in d.children(p) {
                    if s == n {
                        break;
                    }
                    if !d.is(s, atom::SOURCE) || !media(d.attr(s, atom::MEDIA).unwrap_or(""), &self.st.env) {
                        continue;
                    }
                    let t = d.attr(s, atom::TYPE).unwrap_or("").to_ascii_lowercase();
                    if !t.is_empty() && !matches!(t.as_str(), "image/webp" | "image/png" | "image/jpeg" | "image/gif" | "image/svg+xml") {
                        continue;
                    }
                    if let Some(ss) = d.attr(s, atom::SRCSET) {
                        o = self.srcset(ss, d.attr(s, atom::SIZES).unwrap_or("100vw"));
                        if o.is_some() {
                            break;
                        }
                    }
                }
            }
            o.or_else(|| d.attr(n, atom::SRCSET).and_then(|s| self.srcset(s, d.attr(n, atom::SIZES).unwrap_or("100vw"))))
                .or_else(|| d.attr(n, atom::SRC).map(|s| s.to_string()))
        };
        let Some(u) = pick.filter(|u| !u.trim().is_empty()) else {
            if self.im.by_node.remove(&n).is_some() {
                self.nat.remove(&n);
                self.d.dirty_layout(n);
            }
            return;
        };
        let u: Rc<str> = self.abs(&u).into();
        if self.im.by_node.get(&n) == Some(&u) {
            return;
        }
        self.im.by_node.insert(n, u.clone());
        self.paint_dirty = true;
        match self.im.state(&u) {
            State::Ready | State::Failed => {
                self.node_image(n, &u);
            }
            _ => {
                self.nat.remove(&n);
                self.d.dirty_layout(n);
                let lazy = self.d.attr(n, atom::LOADING).is_some_and(|l| l.eq_ignore_ascii_case("lazy"));
                if !lazy {
                    self.im.want(&u);
                }
            }
        }
    }
    fn srcset(&self, s: &str, sizes: &str) -> Option<String> {
        let mut l: Vec<(String, f32)> = vec![];
        let mut wide = false;
        let mut r = s.trim_start();
        while !r.is_empty() {
            let r2 = r.trim_start_matches([',', ' ', '\n', '\t', '\r']);
            let e = r2.find(|c: char| c.is_ascii_whitespace()).unwrap_or(r2.len());
            let mut u = &r2[..e];
            let mut rest = &r2[e..];
            let mut desc = "";
            if u.ends_with(',') {
                u = u.trim_end_matches(',');
            } else {
                let c = rest.find(',').unwrap_or(rest.len());
                desc = rest[..c].trim();
                rest = &rest[(c + 1).min(rest.len())..];
            }
            if !u.is_empty() {
                let v = if let Some(w) = desc.strip_suffix('w') {
                    wide = true;
                    w.parse().unwrap_or(1.0)
                } else {
                    desc.strip_suffix('x').and_then(|x| x.parse().ok()).unwrap_or(1.0)
                };
                l.push((u.to_string(), v));
            }
            r = rest.trim_start();
        }
        if l.is_empty() {
            return None;
        }
        if wide {
            let un = crate::css::value::Units { em: 16.0, rem: 16.0, vw: self.vw, vh: self.vh, lh: 18.0, cqw: self.vw, cqh: self.vh };
            let mut w = self.vw;
            for s in crate::css::value::split(sizes, b',') {
                let s = s.trim();
                let (q, len) = match s.rfind(')').filter(|_| s.starts_with('(')) {
                    Some(i) if i + 1 < s.len() => (&s[..=i], s[i + 1..].trim()),
                    _ => match s.rfind(' ') {
                        Some(i) if s.starts_with('(') => (&s[..i], &s[i + 1..]),
                        _ => ("", s),
                    },
                };
                if q.is_empty() || media(q, &self.st.env) {
                    if let Some(v) = crate::css::value::length(len, &un) {
                        w = v.resolve(self.vw);
                    }
                    break;
                }
            }
            for x in &mut l {
                x.1 /= w.max(1.0);
            }
        }
        l.sort_by(|a, b| a.1.total_cmp(&b.1));
        let want = self.scale * 0.95;
        l.iter().find(|x| x.1 >= want).or(l.last()).map(|x| x.0.clone())
    }
    fn node_image(&mut self, n: NodeId, u: &Rc<str>) {
        if let Some(z) = self.im.dims(u) {
            if self.nat.insert(n, z) != Some(z) {
                self.d.dirty_layout(n);
            }
            crate::js::later(self, n, "load");
        } else {
            self.nat.remove(&n);
            self.d.dirty_layout(n);
            crate::js::later(self, n, "error");
        }
        self.paint_dirty = true;
    }
    fn image_ready(&mut self, u: &Rc<str>) {
        let l: Vec<NodeId> = self.im.by_node.iter().filter(|x| x.1 == u).map(|x| *x.0).collect();
        for n in l {
            self.node_image(n, u);
        }
        crate::js::image_ready(self, u);
        self.paint_dirty = true;
    }
    pub fn natural(&self, n: NodeId) -> Option<(f32, f32)> {
        self.nat.get(&n).copied()
    }
    /// Envia à rede o que a pintura e o layout descobriram faltar.
    fn wants(&mut self) {
        for u in std::mem::take(&mut self.im.wanted) {
            let q = Req::get(0, Dest::Image, &u, "");
            self.fetch(Want::Img(u), q);
        }
        for i in std::mem::take(&mut self.f.wanted) {
            if self.f.web[i].state == WebState::Idle {
                self.f.web[i].state = WebState::Loading;
                self.font_src(i, 0);
            }
        }
    }
    fn font_src(&mut self, i: usize, from: usize) {
        let Some(w) = self.f.web.get(i) else { return };
        for (k, (u, local)) in w.face.srcs.iter().enumerate().skip(from) {
            if *local {
                continue;
            }
            let u = Url::parse(u, Url::parse(&w.face.base, None).as_ref().or(Some(&self.base))).map(|u| u.to_string()).unwrap_or_default();
            let mut q = Req::get(0, Dest::Font, &u, "");
            q.flags = F_CORS | F_SAME;
            self.fetch(Want::Font(i, k), q);
            return;
        }
        self.f.web[i].state = WebState::Failed;
    }

    // ---- scripts ----

    fn script(&mut self, n: NodeId, parser: bool) {
        if self.js.is_none() || self.d.has(n, flag::SCRIPT_DONE) {
            return;
        }
        let d = &self.d;
        let ty = d.attr(n, atom::TYPE).unwrap_or("").trim().to_ascii_lowercase();
        let module = ty == "module";
        if !module && !matches!(ty.as_str(), "" | "text/javascript" | "application/javascript" | "application/x-javascript" | "text/ecmascript" | "application/ecmascript" | "text/jscript") {
            if ty == "importmap" {
                let t = d.text_content(n);
                self.d.m(n).flags |= flag::SCRIPT_DONE;
                crate::js::import_map(self, &t);
            }
            return;
        }
        if !module && d.has_attr(n, atom::NOMODULE) {
            return;
        }
        let src = d.attr(n, atom::SRC).map(|s| s.to_string());
        if src.is_none() && d.n(n).first == 0 {
            return;
        }
        let (is_async, is_defer) = (d.has_attr(n, atom::ASYNC), d.has_attr(n, atom::DEFER));
        let cors = module || d.has_attr(n, atom::CROSSORIGIN);
        self.d.m(n).flags |= flag::SCRIPT_DONE;
        let url = match src {
            Some(s) => {
                let u = self.abs(&s);
                if u.is_empty() {
                    crate::js::later(self, n, "error");
                    return;
                }
                self.text(&u, Dest::Script, cors);
                Some(u)
            }
            None => None,
        };
        let when = if url.is_none() && !module {
            When::Block
        } else if module {
            if is_async { When::Async } else if parser { When::Defer } else { When::Async }
        } else if !parser {
            // `async` é o padrão para scripts dinâmicos, salvo `async = false`.
            if crate::js::ordered(self, n) { When::Order } else { When::Async }
        } else if is_async {
            When::Async
        } else if is_defer {
            When::Defer
        } else {
            When::Block
        };
        let s = Scr { node: n, url, module, when };
        if when == When::Block {
            if parser {
                self.blocked = Some(s);
            } else {
                self.exec(s);
            }
        } else {
            self.queue.push(s);
        }
    }
    fn ready(&self, s: &Scr) -> bool {
        match &s.url {
            Some(u) => !matches!(self.res.get(u), Some(Res::Pending)),
            None => true,
        }
    }
    fn exec(&mut self, s: Scr) {
        let (text, url) = match &s.url {
            Some(u) => match self.res.get(u) {
                Some(Res::Ok(t, f)) => (t.clone(), f.clone()),
                _ => return crate::js::later(self, s.node, "error"),
            },
            None => (self.d.text_content(s.node).into(), self.url.to_string()),
        };
        self.running += 1;
        let t = Instant::now();
        crate::js::run(self, s.node, &text, &url, s.module, s.url.is_some());
        self.stats.js += t.elapsed();
        self.running -= 1;
        self.adopt();
        if s.url.is_some() {
            crate::js::later(self, s.node, "load");
            // Bibliotecas não são executadas duas vezes: solta o texto.
            if let Some(u) = &s.url {
                if !s.module && !self.queue.iter().any(|q| q.url.as_ref() == Some(u)) {
                    self.res.remove(u);
                }
            }
        }
    }
    /// `document.write` durante a análise; reinicia o documento se já acabou.
    pub fn write(&mut self, s: &str) {
        let Some(mut p) = self.parser.take() else { return };
        let tail = p.tk.buf.len() - p.tk.pos;
        let at = p.tk.pos;
        p.tk.buf.insert_str(at, s);
        self.writing += 1;
        loop {
            match p.run_until(&mut self.d, tail) {
                Step::Script(n) => {
                    self.parser = Some(p);
                    self.adopt();
                    self.script(n, true);
                    // Script externo escrito: fica bloqueado até chegar.
                    let inline = self.blocked.as_ref().is_some_and(|b| b.url.is_none());
                    if inline {
                        let s = self.blocked.take().unwrap();
                        self.exec(s);
                    }
                    p = match self.parser.take() {
                        Some(p) => p,
                        None => {
                            self.writing -= 1;
                            return;
                        }
                    };
                    if self.blocked.is_some() {
                        self.parser = Some(p);
                        self.writing -= 1;
                        return;
                    }
                }
                _ => break,
            }
        }
        self.writing -= 1;
        self.parser = Some(p);
        self.adopt();
    }
    /// Texto de módulo: do cache ou por espera síncrona.
    pub fn module_text(&mut self, u: &str) -> Option<(Rc<str>, String)> {
        self.text(u, Dest::Script, true);
        let t = Instant::now();
        while matches!(self.res.get(u), Some(Res::Pending)) && t.elapsed() < Duration::from_secs(20) {
            if !self.net.wait(1000) && self.net.closed {
                return None;
            }
            // Só entrega textos: o resto espera a volta ao laço.
            while let Some((k, b)) = self.net.next() {
                let id = R(&b).u32().unwrap_or(0);
                let mine = self.fl.get(&id).is_some_and(|f| matches!(f.want, Want::Text(_)));
                if mine && k == net::END {
                    let f = self.fl.remove(&id).unwrap();
                    let ok = R(&b[4..]).u8() == Some(1) && f.status < 400;
                    let Want::Text(w) = f.want else { unreachable!() };
                    let r = if ok { Res::Ok(String::from_utf8_lossy(&f.buf).as_ref().into(), f.url) } else { Res::Fail };
                    self.res.insert(w.clone(), r);
                    self.inp.late_text.push(w);
                } else if mine {
                    self.on_net(k, &b);
                } else {
                    self.inp.late.push((k, b));
                }
            }
        }
        match self.res.get(u) {
            Some(Res::Ok(t, f)) => Some((t.clone(), f.clone())),
            _ => None,
        }
    }
    pub fn prefetch_module(&mut self, u: &str) {
        self.text(u, Dest::Script, true);
    }
    /// Adianta downloads vistos no trecho ainda não analisado.
    fn preload(&mut self) {
        let Some(p) = &self.parser else { return };
        let from = p.tk.pos.max(self.inp.scanned);
        let b = &p.tk.buf;
        if from >= b.len() || !b.is_char_boundary(from) {
            return;
        }
        let s = b[from..].to_string();
        self.inp.scanned = b.len();
        let attr = |t: &str, k: &str| -> Option<String> {
            let l = t.to_ascii_lowercase();
            let i = l.find(&format!(" {k}="))? + k.len() + 2;
            let r = &t[i..];
            let q = r.chars().next()?;
            Some(if q == '"' || q == '\'' { r[1..].split(q).next()?.to_string() } else { r.split([' ', '>']).next()?.to_string() }.replace("&amp;", "&"))
        };
        let mut l = vec![];
        for t in s.split('<').skip(1) {
            let Some(e) = t.find('>') else { continue };
            let t = &t[..e];
            if t.get(..7).is_some_and(|x| x.eq_ignore_ascii_case("script ")) {
                let ty = attr(t, "type").unwrap_or_default();
                if let Some(u) = attr(t, "src").filter(|_| (ty.is_empty() || ty.contains("javascript") || ty == "module") && !t.contains("nomodule")) {
                    l.push((u, Dest::Script, ty == "module" || t.contains("crossorigin")));
                }
            } else if t.get(..5).is_some_and(|x| x.eq_ignore_ascii_case("link ")) && attr(t, "rel").is_some_and(|r| r.eq_ignore_ascii_case("stylesheet")) {
                if let Some(u) = attr(t, "href") {
                    l.push((u, Dest::Style, false));
                }
            }
        }
        for (u, d, c) in l {
            let u = self.abs(&u);
            if !u.is_empty() {
                self.text(&u, d, c);
            }
        }
    }

    // ---- ciclo de quadro ----

    pub fn resize(&mut self, w: f32, h: f32, scale: f32) {
        if (w, h, scale) == (self.vw, self.vh, self.scale) {
            return;
        }
        (self.vw, self.vh, self.scale) = (w, h, scale);
        self.st.env = Env { w, h, dark: self.dark, dpr: scale };
        self.st.env_changed();
        self.restyle_sheets();
        self.tiles.reset();
        self.paint_dirty = true;
        crate::js::resized(self);
    }
    /// Deixa estilo e layout em dia. Chamado antes de pintar e por leituras
    /// síncronas de geometria.
    pub fn layout(&mut self) {
        self.adopt();
        if self.d.sheets_dirty {
            self.restyle_sheets();
        }
        for _ in 0..3 {
            let r = self.d.doc_el();
            if r == 0 {
                return;
            }
            let t = Instant::now();
            let root = self.d.root;
            let mut dmg = 0;
            if (self.d.n(root).flags | self.d.n(r).flags) & (flag::CHILD_RESTYLE | flag::RESTYLE | flag::RESTYLE_TREE | flag::RESTYLE_KIDS) != 0 || self.d.style(r).is_none() {
                dmg = self.st.restyle(&mut self.d);
            }
            if dmg & PAINT != 0 {
                self.paint_dirty = true;
            }
            self.stats.style += t.elapsed();
            let t = Instant::now();
            let dirty = self.lc.invalidate(&mut self.d);
            if !(dirty || self.full_layout || self.root.is_none() || dmg & LAYOUT != 0) {
                return;
            }
            self.full_layout = false;
            self.counters = if self.use_counters { layout::counters(&self.d) } else { FxMap::default() };
            let f = Lay::new(&self.d, &mut self.f, &self.nat, &mut self.lc, &self.counters, &self.im.dims, self.vw, self.vh).document();
            self.root = Some(f);
            self.geo = None;
            self.paint_dirty = true;
            self.stats.layout += t.elapsed();
            self.stats.layouts += 1;
            self.clamp_scroll();
            if !self.st.uses_containers || !self.measure_containers() {
                return;
            }
        }
    }
    /// Atualiza tamanhos de contêineres; devolve se algum mudou.
    fn measure_containers(&mut self) -> bool {
        let mut l: FxMap<NodeId, (f32, f32)> = FxMap::default();
        let mut q = vec![self.root.clone().unwrap()];
        while let Some(f) = q.pop() {
            if f.id.p == Part::Main && matches!(f.kind, FKind::Box) {
                if self.d.style(f.id.n).is_some_and(|s| s.b.ctype != CType::Normal) {
                    l.insert(f.id.n, (f.w - f.bp[1] - f.bp[3], f.h - f.bp[0] - f.bp[2]));
                }
            }
            q.extend(f.kids.iter().map(|k| k.f.clone()));
        }
        let mut ch = false;
        for (n, z) in &l {
            if self.st.containers.get(n) != Some(z) {
                self.d.dirty_tree(*n);
                ch = true;
            }
        }
        self.st.containers = l;
        ch
    }
    pub fn doc_size(&self) -> (f32, f32) {
        self.root.as_ref().map_or((self.vw, self.vh), |r| (r.ov[2].max(self.vw), r.ov[3].max(self.vh)))
    }
    /// O viewport rola nesse eixo? (`overflow` propagado do html/body)
    pub fn scrollable(&self) -> bool {
        let h = self.d.doc_el();
        let s = self.d.style(h).filter(|s| s.clips()).or_else(|| self.d.style(self.d.body()));
        s.is_none_or(|s| !matches!(s.b.oy, Overflow::Hidden | Overflow::Clip))
    }
    fn clamp_scroll(&mut self) {
        let (w, h) = self.doc_size();
        let s = (self.scroll.0.min(w - self.vw).max(0.0), self.scroll.1.min(h - self.vh).max(0.0));
        if s != self.scroll {
            self.scroll = s;
        }
    }
    pub fn scroll_to(&mut self, x: f32, y: f32) {
        self.layout();
        let old = self.scroll;
        // Inteiro em px de dispositivo: o toro de tiles não reamostra.
        let r = |v: f32| (v * self.scale).round() / self.scale;
        self.scroll = (r(x), r(y));
        self.clamp_scroll();
        if self.scroll != old {
            self.paint_dirty = true;
            self.geo = None;
            crate::js::scrolled(self, 0);
        }
    }
    pub fn scroll_el(&mut self, n: NodeId, x: f32, y: f32) -> bool {
        self.layout();
        let Some(f) = self.frag(n) else { return false };
        let s = self.d.style(n).cloned().unwrap();
        let b = s.border();
        let (ew, eh) = Lay::scroll_extent(&f);
        let mx = (ew - b[3] - (f.w - b[1] - b[3])).max(0.0);
        let my = (eh - b[0] - (f.h - b[0] - b[2])).max(0.0);
        let v = (x.clamp(0.0, mx).round(), y.clamp(0.0, my).round());
        let e = self.d.ext(n);
        if e.scroll == v {
            return false;
        }
        e.scroll = v;
        self.geo = None;
        self.paint_dirty = true;
        crate::js::scrolled(self, n);
        true
    }
    /// Fragmento principal de um elemento.
    pub fn frag(&self, n: NodeId) -> Option<Rc<Frag>> {
        // Desce pela cadeia de ancestrais em vez de percorrer tudo.
        let mut q = vec![self.root.clone()?];
        while let Some(f) = q.pop() {
            for k in &f.kids {
                if k.f.id == layout::main(n) {
                    return Some(k.f.clone());
                }
                if !k.f.kids.is_empty() {
                    q.push(k.f.clone());
                }
            }
        }
        None
    }
    /// Retângulos (coordenadas do documento) de todas as caixas de um nó.
    pub fn rects(&mut self, n: NodeId) -> &[[f32; 4]] {
        self.layout();
        if self.geo.is_none() {
            let mut g: FxMap<NodeId, Vec<[f32; 4]>> = FxMap::default();
            if let Some(r) = self.root.clone() {
                self.walk_geo(&r, 0.0, 0.0, None, &mut g);
            }
            self.geo = Some(g);
        }
        self.geo.as_ref().unwrap().get(&n).map_or(&[], |v| v)
    }
    fn walk_geo(&self, f: &Rc<Frag>, x: f32, y: f32, m: Option<paint::Mat>, g: &mut FxMap<NodeId, Vec<[f32; 4]>>) {
        let (mut x, mut y, mut m) = (x, y, m);
        if f.id.p == Part::Main && matches!(f.kind, FKind::Box | FKind::Replaced | FKind::Inline(..)) {
            if let Some(s) = self.d.style(f.id.n) {
                if s.has_tf() {
                    let t = paint::tf_matrix(s, f.w, f.h);
                    if t[0] == 1.0 && t[1] == 0.0 && t[2] == 0.0 && t[3] == 1.0 {
                        x += t[4];
                        y += t[5];
                    } else {
                        let q = paint::mat_mul(&paint::mat_mul(&[1.0, 0.0, 0.0, 1.0, x, y], &t), &[1.0, 0.0, 0.0, 1.0, -x, -y]);
                        m = Some(m.map_or(q, |m| paint::mat_mul(&m, &q)));
                    }
                }
                let r = [x, y, x + f.w, y + f.h];
                g.entry(f.id.n).or_default().push(m.map_or(r, |m| paint::mat_rect(&m, &r)));
                if s.clips() && f.id.n != self.d.doc_el() && f.id.n != self.d.body() {
                    let (sx, sy) = self.d.ext_ref(f.id.n).map_or((0.0, 0.0), |e| e.scroll);
                    x -= sx;
                    y -= sy;
                }
            }
        } else if let FKind::Text(t) = &f.kind {
            if t.node != 0 {
                let r = [x, y, x + f.w, y + f.h];
                g.entry(t.node).or_default().push(m.map_or(r, |m| paint::mat_rect(&m, &r)));
            }
        }
        for k in &f.kids {
            let (fx, fy) = if k.fixed { self.scroll } else { (0.0, 0.0) };
            self.walk_geo(&k.f, x + k.x + fx, y + k.y + fy, m, g);
        }
    }
    fn scene(&mut self) -> Scene<'_> {
        Scene {
            d: &self.d,
            f: &mut self.f,
            im: &mut self.im,
            canvas: &self.canvas,
            sel: &self.sel,
            scroll: self.scroll,
            view: (self.vw, self.vh),
            scale: self.scale,
            caret: self.inp.caret_on,
        }
    }
    pub fn hit(&mut self, x: f32, y: f32) -> Option<paint::HitAt> {
        self.layout();
        let r = self.root.clone()?;
        let (sx, sy) = self.scroll;
        let k = self.scale;
        paint::hit(self.scene(), &r, (x + sx) * k, (y + sy) * k)
    }
    pub fn can_paint(&self) -> bool {
        self.d.body() != 0 && (self.painted || !self.css_pending() || self.start.elapsed() > Duration::from_secs(4))
    }
    /// Há trabalho visual pendente?
    pub fn dirty(&self) -> bool {
        self.paint_dirty
            || self.full_layout
            || !self.d.layout_dirty.is_empty()
            || self.d.sheets_dirty
            || !self.d.inserted.is_empty()
            || self.d.n(self.d.root).flags & flag::CHILD_RESTYLE != 0
            || self.d.doc_el() != 0 && self.d.n(self.d.doc_el()).flags & (flag::RESTYLE | flag::RESTYLE_TREE | flag::CHILD_RESTYLE) != 0
            || self.js.as_ref().is_some_and(|j| j.wants_frame())
    }
    /// Quando o próximo quadro pode sair, se houver algo a pintar.
    pub fn frame_due(&self) -> Option<Instant> {
        if !self.dirty() || !self.can_paint() {
            return None;
        }
        // Durante a carga, limita o custo de repintar a uma fração do tempo.
        let gap = if self.phase == Phase::Complete { Duration::from_millis(15) } else { Duration::from_millis(30) + self.frame_cost * 3 };
        Some(self.last_frame + gap)
    }
    /// Produz um quadro: cápsulas seladas com os tiles que mudaram.
    pub fn frame(&mut self) -> Vec<SealedCapsule> {
        let t0 = Instant::now();
        self.last_frame = t0;
        crate::js::frame(self);
        self.layout();
        if !self.frag_done && self.painted {
            self.frag_done = true;
            self.goto_frag();
        }
        self.lazy_images();
        let mut out = vec![];
        if self.paint_dirty && self.root.is_some() {
            self.paint_dirty = false;
            let (dw, dh) = ((self.vw * self.scale).round() as i32, (self.vh * self.scale).round() as i32);
            self.tiles.resize(dw, dh);
            let t = Instant::now();
            let (l, reg) = self.list();
            let dirty = self.tiles.diff(&l, reg);
            self.stats.list += t.elapsed();
            let t = Instant::now();
            self.stats.tiles += dirty.len() as u32;
            self.stats.frames += 1;
            let (lw, lh) = ((self.tiles.cols * paint::TILE) as u32, (self.tiles.rows * paint::TILE) as u32);
            let mut p = Painter::new(&l, &mut self.f);
            for c in dirty.chunks(MAX_TILES_PER_CAPSULE) {
                let e: Vec<(u16, u16)> = c.iter().map(|d| self.tiles.slot(d.tx, d.ty)).map(|s| (s.0 as u16, s.1 as u16)).collect();
                self.seq += 1;
                match SealedCapsule::render(1, self.seq, lw, lh, &e, |i, px| p.tile(&c[i], px)) {
                    Ok(c) => out.push(c),
                    Err(_) => {
                        self.tiles.reset();
                        self.paint_dirty = true;
                        break;
                    }
                }
            }
            self.stats.raster += t.elapsed();
            self.painted = true;
            self.im.trim();
        }
        self.wants();
        self.set_title();
        self.frame_cost = t0.elapsed();
        self.last_frame = Instant::now();
        out
    }
    fn list(&mut self) -> (paint::List, [i32; 4]) {
        self.im.frame += 1;
        let k = self.scale;
        let reg = self.tiles.region((self.scroll.0 * k).round() as i32, (self.scroll.1 * k).round() as i32);
        let r = self.root.clone().unwrap();
        (Builder::new(self.scene(), reg, false).build(&r), reg)
    }
    fn lazy_images(&mut self) {
        // Imagens `loading=lazy` entram quando chegam perto do viewport.
        let l: Vec<(NodeId, Rc<str>)> = self.im.by_node.iter().filter(|x| self.im.state(x.1) == State::Missing).map(|x| (*x.0, x.1.clone())).collect();
        if l.is_empty() {
            return;
        }
        let (y0, y1) = (self.scroll.1 - 600.0, self.scroll.1 + self.vh + 1200.0);
        for (n, u) in l {
            if !self.d.connected(n) {
                self.im.by_node.remove(&n);
                continue;
            }
            if self.rects(n).iter().any(|r| r[3] >= y0 && r[1] <= y1) {
                self.im.want(&u);
            }
        }
    }
    fn set_title(&mut self) {
        let h = self.d.child_named(self.d.doc_el(), atom::HEAD);
        let t = if h != 0 { self.d.child_named(h, atom::TITLE) } else { 0 };
        let s = if t != 0 { self.d.text_content(t).split_whitespace().collect::<Vec<_>>().join(" ") } else { String::new() };
        if s != self.title {
            self.title = s.clone();
            self.ui.push(Ui::Title(s));
        }
    }
    pub fn goto_frag(&mut self) -> bool {
        let Some(f) = self.url.frag.clone().filter(|f| !f.is_empty()) else { return false };
        let f = String::from_utf8_lossy(&crate::url::percent_decode(&f)).into_owned();
        let mut n = self.d.by_id(Atom::new(&f));
        if n == 0 {
            let r = self.d.root;
            n = self.d.descendants(r).find(|x| self.d.is(*x, atom::A) && self.d.attr(*x, atom::NAME) == Some(&f)).unwrap_or(0);
        }
        if n == 0 {
            if f.eq_ignore_ascii_case("top") {
                self.scroll_to(0.0, 0.0);
            }
            return false;
        }
        let old: Vec<NodeId> = self.d.descendants(self.d.root).filter(|x| self.d.has(*x, flag::TARGET)).collect();
        for o in old {
            self.d.m(o).flags &= !flag::TARGET;
            self.st.state_changed(&mut self.d, o, flag::TARGET);
        }
        self.d.m(n).flags |= flag::TARGET;
        self.st.state_changed(&mut self.d, n, flag::TARGET);
        self.into_view(n, true);
        true
    }
    pub fn into_view(&mut self, n: NodeId, top: bool) {
        let r = match self.rects(n).first() {
            Some(r) => *r,
            None => return,
        };
        // Rola primeiro os contêineres internos.
        let mut p = self.d.flat_parent(n);
        while p != 0 && p != self.d.body() && p != self.d.doc_el() {
            if self.d.style(p).is_some_and(|s| s.clips() && s.b.oy != Overflow::Clip) {
                if let Some(q) = self.rects(p).first().copied() {
                    let cur = self.d.ext_ref(p).map_or((0.0, 0.0), |e| e.scroll);
                    if r[1] < q[1] || r[3] > q[3] {
                        self.scroll_el(p, cur.0, cur.1 + r[1] - q[1]);
                    }
                    if r[0] < q[0] || r[2] > q[2] {
                        self.scroll_el(p, cur.0 + r[0] - q[0], cur.1);
                    }
                }
            }
            p = self.d.flat_parent(p);
        }
        let r = self.rects(n).first().copied().unwrap_or(r);
        let (_, sy) = self.scroll;
        if top || r[1] < sy || r[3] > sy + self.vh {
            let y = if top || r[1] < sy || r[3] - r[1] > self.vh { r[1] } else { r[3] - self.vh };
            self.scroll_to(self.scroll.0, y);
        }
    }
    /// Imagem do viewport para testes: BGRA do conteúdo visível.
    pub fn snapshot(&mut self, w: u32, h: u32) -> Vec<u32> {
        self.tiles.resize(w as i32, h as i32);
        self.tiles.reset();
        let (l, reg) = self.list();
        let dirty = self.tiles.diff(&l, reg);
        let (sx, sy) = ((self.scroll.0 * self.scale).round() as i32, (self.scroll.1 * self.scale).round() as i32);
        let mut out = vec![0xffffffffu32; (w * h) as usize];
        let mut p = Painter::new(&l, &mut self.f);
        let mut px = vec![0u32; 4096];
        for d in &dirty {
            p.tile(d, &mut px);
            for y in 0..64 {
                for x in 0..64 {
                    let (gx, gy) = (d.tx * 64 + x - sx, d.ty * 64 + y - sy);
                    if gx >= 0 && gy >= 0 && gx < w as i32 && gy < h as i32 {
                        out[(gy * w as i32 + gx) as usize] = px[(y * 64 + x) as usize];
                    }
                }
            }
        }
        self.tiles.reset();
        self.paint_dirty = true;
        out
    }
    /// Atributo alterado por script: refaz o que depende dele.
    pub fn attr_changed(&mut self, n: NodeId, a: Atom, old: Option<&str>) {
        self.st.attr_changed(&mut self.d, n, a, old);
        if !self.d.connected(n) {
            if a == atom::SRC && self.d.is(n, atom::IMG) || a == atom::SRCSET && self.d.is(n, atom::IMG) {
                // `new Image().src` carrega mesmo fora da árvore.
                self.img_el(n);
                if let Some(u) = self.im.source(n) {
                    self.im.want(&u);
                }
            }
            return;
        }
        let x = self.d.n(n);
        if x.ns == Ns::Svg {
            self.paint_dirty = true;
            return;
        }
        match (x.name, a) {
            (atom::IMG, atom::SRC | atom::SRCSET | atom::SIZES | atom::LOADING) | (atom::VIDEO, atom::POSTER) => self.img_el(n),
            (atom::LINK, atom::HREF | atom::REL | atom::MEDIA | atom::DISABLED) => {
                self.link_el(n);
                self.d.sheets_dirty = true;
            }
            (atom::STYLE, atom::MEDIA) => {
                let m = self.d.attr(n, a).unwrap_or("").to_string();
                if let Some(c) = self.css.get_mut(&n) {
                    c.media = m;
                }
                self.d.sheets_dirty = true;
            }
            (atom::SCRIPT, atom::SRC) => {
                if old.is_none() {
                    self.script(n, false)
                }
            }
            (atom::INPUT | atom::TEXTAREA | atom::SELECT | atom::OPTION | atom::PROGRESS | atom::METER | atom::LI | atom::OL | atom::DETAILS | atom::TD | atom::TH | atom::COL | atom::CANVAS, _) => {
                self.d.dirty_layout(n);
                self.paint_dirty = true;
            }
            _ => {}
        }
    }
    pub fn text_changed(&mut self, n: NodeId) {
        let p = self.d.n(n).parent;
        if self.d.is(p, atom::STYLE) {
            self.style_changed(p);
        }
        if self.d.n(p).ns == Ns::Svg {
            self.paint_dirty = true;
        }
    }
    /// Pedidos de recursos ainda em andamento.
    pub fn busy(&self) -> bool {
        !self.fl.is_empty()
    }
    pub fn text_done(&mut self, u: &str) {
        self.css_ready(u);
        self.pump();
    }
    /// Muda só a altura visível, sem refazer estilo por `vh`.
    pub fn resize_view(&mut self, h: f32) {
        self.vh = h;
        self.full_layout = true;
        self.paint_dirty = true;
    }
    pub fn is_kind(&self, n: NodeId, k: Kind) -> bool {
        self.d.n(n).kind == k
    }
}

/// Codificação por BOM, `<meta charset>` ou validade UTF-8.
fn sniff(b: &[u8]) -> &'static encoding_rs::Encoding {
    if let Some((e, _)) = encoding_rs::Encoding::for_bom(b) {
        return e;
    }
    let h = String::from_utf8_lossy(&b[..b.len().min(4096)]).to_ascii_lowercase();
    for (i, _) in h.match_indices("charset") {
        let r = h[i + 7..].trim_start();
        if let Some(r) = r.strip_prefix('=') {
            let r = r.trim_start_matches([' ', '"', '\'']);
            let e = r.find(['"', '\'', ' ', ';', '>', '/']).unwrap_or(r.len());
            if let Some(e) = encoding_rs::Encoding::for_label(r[..e].as_bytes()) {
                return if e == encoding_rs::UTF_16LE || e == encoding_rs::UTF_16BE { encoding_rs::UTF_8 } else { e };
            }
        }
    }
    match std::str::from_utf8(b) {
        Err(e) if e.error_len().is_some() => encoding_rs::WINDOWS_1252,
        _ => encoding_rs::UTF_8,
    }
}
/// Decodifica `data:` → (tipo, bytes).
pub fn data_url(u: &str) -> Option<(String, Vec<u8>)> {
    let r = u.strip_prefix("data:")?;
    let (h, b) = r.split_once(',')?;
    let b64 = h.trim_end().to_ascii_lowercase().ends_with(";base64");
    let t = if b64 { &h[..h.trim_end().len() - 7] } else { h };
    let raw = crate::url::percent_decode(b);
    let d = if b64 { b64_decode(&raw) } else { raw };
    Some((if t.is_empty() { "text/plain".into() } else { t.to_string() }, d))
}
pub fn b64_decode(s: &[u8]) -> Vec<u8> {
    let mut o = Vec::with_capacity(s.len() * 3 / 4);
    let (mut a, mut n) = (0u32, 0);
    for c in s {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => continue,
        };
        a = a << 6 | v as u32;
        n += 6;
        if n >= 8 {
            n -= 8;
            o.push((a >> n) as u8);
            a &= (1 << n) - 1;
        }
    }
    o
}
