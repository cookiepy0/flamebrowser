//! Processo de rede: único que fala com a internet. Guarda cookies, cache e
//! listas de bloqueio, aplica CORS e devolve só o que a origem pode ler.

mod block;
mod cache;
mod curl;

use crate::ipc::{Conn, R, W};
use crate::url::Url;
use curl::*;
use std::collections::HashMap;
use std::ffi::{c_char, c_long, c_void, CStr, CString};
use std::os::fd::RawFd;
use std::path::PathBuf;

// conteúdo → rede
pub const FETCH: u8 = 1;
pub const ABORT: u8 = 2;
pub const COOKIE_GET: u8 = 3;
pub const COOKIE_SET: u8 = 4;
pub const WS_OPEN: u8 = 5;
pub const WS_SEND: u8 = 6;
pub const WS_CLOSE: u8 = 7;
// rede → conteúdo
pub const HEAD: u8 = 10;
pub const DATA: u8 = 11;
pub const END: u8 = 12;
pub const COOKIES: u8 = 13;
pub const WS_OPENED: u8 = 14;
pub const WS_MSG: u8 = 15;
pub const WS_CLOSED: u8 = 16;
// controlador → rede (canal 0)
pub const ADD_CLIENT: u8 = 20;
pub const RELOAD_LISTS: u8 = 21;
pub const SET_BLOCK: u8 = 22;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Dest {
    Document,
    Script,
    Style,
    Image,
    Font,
    Fetch,
    Frame,
    Media,
}
impl Dest {
    fn from(v: u8) -> Dest {
        use Dest::*;
        *[Document, Script, Style, Image, Font, Fetch, Frame, Media].get(v as usize).unwrap_or(&Fetch)
    }
}
pub const F_INCLUDE: u8 = 1;
pub const F_SAME: u8 = 2;
pub const F_CORS: u8 = 4;
pub const F_NOREDIR: u8 = 8;
pub const F_RELOAD: u8 = 16;
pub const F_SAME_ORIGIN: u8 = 32;

/// Pedido como o conteúdo o descreve.
#[derive(Clone, Debug)]
pub struct Req {
    pub id: u32,
    pub dest: Dest,
    pub flags: u8,
    pub method: String,
    pub url: String,
    pub top: String,
    pub origin: String,
    pub referrer: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}
impl Req {
    pub fn get(id: u32, dest: Dest, url: &str, top: &str) -> Req {
        Req {
            id,
            dest,
            flags: F_INCLUDE,
            method: "GET".into(),
            url: url.into(),
            top: top.into(),
            origin: String::new(),
            referrer: String::new(),
            headers: vec![],
            body: vec![],
        }
    }
    pub fn frame(&self) -> W {
        let mut w = W::new(FETCH).u32(self.id).u8(self.dest as u8).u8(self.flags);
        w = w.str(&self.method).str(&self.url).str(&self.top).str(&self.origin).str(&self.referrer).u32(self.headers.len() as u32);
        for (k, v) in &self.headers {
            w = w.str(k).str(v);
        }
        w.bytes(&self.body)
    }
    fn read(r: &mut R) -> Option<Req> {
        let (id, dest, flags) = (r.u32()?, Dest::from(r.u8()?), r.u8()?);
        let (method, url, top, origin, referrer) = (r.str()?, r.str()?, r.str()?, r.str()?, r.str()?);
        let n = r.u32()?.min(200);
        let mut headers = vec![];
        for _ in 0..n {
            headers.push((r.str()?, r.str()?));
        }
        Some(Req { id, dest, flags, method, url, top, origin, referrer, headers, body: r.bytes()?.to_vec() })
    }
}

struct Xfer {
    client: u32,
    req: Req,
    url: Url,
    easy: *mut c_void,
    slist: *mut c_void,
    hops: u32,
    /// Resposta parcial.
    status: u16,
    heads: Vec<(String, String)>,
    started: bool,
    /// Corpo suprimido (redirecionamento, CORS, ORB).
    mute: bool,
    err: Option<String>,
    preflight: bool,
    cross: bool,
    paused: bool,
    save: Option<Vec<u8>>,
    stale: Option<cache::Entry>,
    /// Saída apontada pelo laço enquanto o curl chama de volta.
    out: *mut Conn,
}
struct Ws {
    client: u32,
    id: u32,
    easy: *mut c_void,
    slist: *mut c_void,
    open: bool,
    buf: Vec<u8>,
    sock: RawFd,
    proto: String,
}
pub struct Opts {
    pub profile: Option<PathBuf>,
    pub ua: String,
    pub lang: String,
    pub block: bool,
}
struct Net {
    o: Opts,
    multi: *mut c_void,
    share: *mut c_void,
    jar: *mut c_void,
    dirty: bool,
    clients: HashMap<u32, Conn>,
    next: u32,
    x: HashMap<usize, Box<Xfer>>,
    ws: Vec<Ws>,
    cache: cache::Cache,
    block: block::Lists,
    pool: Vec<*mut c_void>,
}

extern "C" fn on_head(p: *const c_char, sz: usize, n: usize, u: *mut c_void) -> usize {
    let x = unsafe { &mut *(u as *mut Xfer) };
    let b = unsafe { std::slice::from_raw_parts(p as *const u8, sz * n) };
    let l = String::from_utf8_lossy(b);
    let l = l.trim_end();
    if l.starts_with("HTTP/") {
        x.heads.clear();
        x.status = l.split(' ').nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    } else if let Some((k, v)) = l.split_once(':') {
        if x.heads.len() < 200 {
            x.heads.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
        }
    }
    sz * n
}
extern "C" fn on_body(p: *const c_char, sz: usize, n: usize, u: *mut c_void) -> usize {
    let x = unsafe { &mut *(u as *mut Xfer) };
    let b = unsafe { std::slice::from_raw_parts(p as *const u8, sz * n) };
    let out = unsafe { &mut *x.out };
    if out.queued > 8 << 20 {
        x.paused = true;
        return WRITEFUNC_PAUSE;
    }
    if !x.started {
        x.begin();
    }
    if !x.mute {
        for c in b.chunks(1 << 18) {
            out.send(W::new(DATA).u32(x.req.id).bytes(c));
        }
        if let Some(s) = &mut x.save {
            if s.len() + b.len() > 8 << 20 {
                x.save = None;
            } else {
                s.extend_from_slice(b);
            }
        }
    }
    b.len()
}
pub fn header<'a>(h: &'a [(String, String)], k: &str) -> Option<&'a str> {
    h.iter().find(|x| x.0 == k).map(|x| x.1.as_str())
}
impl Xfer {
    fn redirect(&self) -> Option<Url> {
        if !matches!(self.status, 301 | 302 | 303 | 307 | 308) || self.preflight {
            return None;
        }
        Url::parse(header(&self.heads, "location")?, Some(&self.url))
    }
    /// Cabeçalhos completos: decide se o conteúdo pode ver a resposta.
    fn begin(&mut self) {
        self.started = true;
        if self.preflight || self.redirect().is_some() || self.status == 304 && self.stale.is_some() {
            self.mute = true;
            return;
        }
        if let Some(e) = judge(&self.req, &self.url, self.cross, &self.heads) {
            self.mute = true;
            self.err = Some(e);
            return;
        }
        if self.req.method == "GET" && self.status == 200 && cache::storable(&self.heads) {
            self.save = Some(vec![]);
        }
        let w = head(&self.req, &self.url, self.status, &self.heads, self.hops > 0, self.cross);
        unsafe { (*self.out).send(w) };
    }
}
/// CORS e bloqueio de leitura entre origens (ORB). `Some` = recusar.
fn judge(r: &Req, _u: &Url, cross: bool, h: &[(String, String)]) -> Option<String> {
    if !cross {
        return None;
    }
    if r.flags & F_CORS != 0 {
        let a = header(h, "access-control-allow-origin").unwrap_or("");
        let cred = r.flags & F_INCLUDE != 0;
        if a == r.origin && (!cred || header(h, "access-control-allow-credentials") == Some("true")) || a == "*" && !cred {
            return None;
        }
        return Some("CORS".into());
    }
    if matches!(r.dest, Dest::Document | Dest::Frame) {
        return None;
    }
    let ct = header(h, "content-type").unwrap_or("").to_ascii_lowercase();
    let sniff = header(h, "x-content-type-options").is_none_or(|v| !v.eq_ignore_ascii_case("nosniff"));
    let secret = ct.starts_with("text/html") || ct.contains("json") || ct.contains("xml") && !ct.contains("svg");
    if secret && (!sniff || r.dest == Dest::Fetch || r.dest == Dest::Image && !ct.contains("html")) {
        return Some("ORB".into());
    }
    None
}
fn head(r: &Req, u: &Url, status: u16, h: &[(String, String)], redir: bool, cross: bool) -> W {
    let expose = header(h, "access-control-expose-headers").unwrap_or("").to_ascii_lowercase();
    let all = expose.trim() == "*";
    let ok = |k: &str| {
        !cross
            || r.dest != Dest::Fetch
            || all
            || matches!(k, "cache-control" | "content-language" | "content-length" | "content-type" | "expires" | "last-modified" | "pragma")
            || expose.split(',').any(|x| x.trim() == k)
    };
    let l: Vec<_> = h.iter().filter(|(k, _)| k != "set-cookie" && ok(k)).collect();
    let mut w = W::new(HEAD).u32(r.id).u32(status as u32).str(&u.to_string()).u8(redir as u8).u32(l.len() as u32);
    for (k, v) in l {
        w = w.str(k).str(v);
    }
    w
}

pub fn site_of(u: &str) -> String {
    Url::parse(u, None).map(|u| u.site()).unwrap_or_default()
}

/// Laço do processo de rede. `ctl` recebe novos clientes; `first` é opcional.
pub fn run(o: Opts, ctl: Option<RawFd>, first: Vec<RawFd>) -> ! {
    unsafe {
        libc::umask(0o077);
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
        curl_global_init(GLOBAL_DEFAULT);
    }
    let multi = unsafe { curl_multi_init() };
    let share = unsafe { curl_share_init() };
    let jar = unsafe { curl_easy_init() };
    unsafe {
        curl_multi_setopt(multi, MOPT_PIPELINING, 2 as c_long);
        curl_multi_setopt(multi, MOPT_MAX_HOST, 6 as c_long);
        curl_multi_setopt(multi, MOPT_MAX_TOTAL, 64 as c_long);
        curl_multi_setopt(multi, MOPT_MAXCONNECTS, 24 as c_long);
        for k in [LOCK_COOKIE, LOCK_SSL] {
            curl_share_setopt(share, SHOPT_SHARE, k);
        }
        curl_easy_setopt(jar, SHARE, share);
        curl_easy_setopt(jar, COOKIEFILE, c"".as_ptr());
        if let Some(p) = &o.profile {
            let _ = std::fs::create_dir_all(p);
            let f = CString::new(p.join("cookies.txt").to_string_lossy().as_bytes()).unwrap();
            curl_easy_setopt(jar, COOKIEFILE, f.as_ptr());
            curl_easy_setopt(jar, COOKIEJAR, f.as_ptr());
            curl_easy_setopt(jar, COOKIELIST, c"RELOAD".as_ptr());
        }
    }
    let cache = cache::Cache::open(o.profile.as_ref().map(|p| p.join("cache")));
    let block = if o.block { block::Lists::load(o.profile.as_deref()) } else { Default::default() };
    let mut n = Net {
        o,
        multi,
        share,
        jar,
        dirty: false,
        clients: HashMap::new(),
        next: 1,
        x: HashMap::new(),
        ws: vec![],
        cache,
        block,
        pool: vec![],
    };
    for f in first {
        n.add(f);
    }
    n.serve(ctl)
}
impl Net {
    fn add(&mut self, fd: RawFd) {
        self.clients.insert(self.next, Conn::new(fd));
        self.next += 1;
    }
    fn serve(&mut self, ctl: Option<RawFd>) -> ! {
        let mut flush = std::time::Instant::now();
        loop {
            let mut fds: Vec<WaitFd> = vec![];
            let mut ids = vec![];
            for (id, c) in &self.clients {
                fds.push(WaitFd { fd: c.fd, events: 1 | if c.pending() { 4 } else { 0 }, revents: 0 });
                ids.push(*id);
            }
            for w in &self.ws {
                if w.open {
                    fds.push(WaitFd { fd: w.sock, events: 1, revents: 0 });
                }
            }
            if let Some(c) = ctl {
                fds.push(WaitFd { fd: c, events: 1, revents: 0 });
            }
            let idle = self.x.is_empty() && !self.dirty;
            let mut num = 0;
            unsafe { curl_multi_poll(self.multi, fds.as_mut_ptr(), fds.len() as u32, if idle { 60_000 } else { 1000 }, &mut num) };
            if let Some(c) = ctl {
                if fds.last().unwrap().revents != 0 && !self.control(c) {
                    self.exit();
                }
            }
            for id in ids {
                let Some(c) = self.clients.get_mut(&id) else { continue };
                c.flush();
                if !c.closed {
                    c.fill();
                }
                while let Some((k, b)) = self.clients.get_mut(&id).and_then(|c| c.next()) {
                    self.message(id, k, &b);
                }
                let c = &self.clients[&id];
                if c.closed {
                    self.drop_client(id);
                    if ctl.is_none() && self.clients.is_empty() {
                        self.exit();
                    }
                } else if c.queued < 2 << 20 {
                    let l: Vec<*mut c_void> = self.x.values_mut().filter(|x| x.client == id && x.paused).map(|x| {
                        x.paused = false;
                        x.easy
                    }).collect();
                    for e in l {
                        unsafe { curl_easy_pause(e, 0) };
                    }
                }
            }
            let mut run = 0;
            unsafe { curl_multi_perform(self.multi, &mut run) };
            loop {
                let mut left = 0;
                let m = unsafe { curl_multi_info_read(self.multi, &mut left) };
                if m.is_null() {
                    break;
                }
                let (kind, easy, code) = unsafe { ((*m).msg, (*m).easy, (*m).result) };
                if kind == 1 {
                    self.finish(easy, code);
                }
            }
            self.ws_read();
            if self.dirty && flush.elapsed().as_secs() > 5 {
                self.save_cookies();
                flush = std::time::Instant::now();
            }
        }
    }
    fn save_cookies(&mut self) {
        self.dirty = false;
        if self.o.profile.is_some() {
            unsafe { curl_easy_setopt(self.jar, COOKIELIST, c"FLUSH".as_ptr()) };
        }
    }
    fn exit(&mut self) -> ! {
        self.save_cookies();
        std::process::exit(0)
    }
    fn control(&mut self, fd: RawFd) -> bool {
        // Um byte de comando, com descritor anexo quando há cliente novo.
        let mut b = [0u8; 1];
        let mut cb = [0u64; 4];
        let n = unsafe {
            let mut iov = libc::iovec { iov_base: b.as_mut_ptr() as *mut _, iov_len: 1 };
            let mut m: libc::msghdr = std::mem::zeroed();
            m.msg_iov = &mut iov;
            m.msg_iovlen = 1;
            m.msg_control = cb.as_mut_ptr() as *mut _;
            m.msg_controllen = 32;
            let n = libc::recvmsg(fd, &mut m, libc::MSG_CMSG_CLOEXEC | libc::MSG_DONTWAIT);
            if n > 0 {
                let c = libc::CMSG_FIRSTHDR(&m);
                if !c.is_null() && (*c).cmsg_type == libc::SCM_RIGHTS {
                    let f = *(libc::CMSG_DATA(c) as *const i32);
                    self.add(f);
                }
            }
            n
        };
        if n < 0 {
            return std::io::Error::last_os_error().raw_os_error() == Some(libc::EAGAIN);
        }
        if n > 0 && b[0] == RELOAD_LISTS {
            self.block = if self.o.block { block::Lists::load(self.o.profile.as_deref()) } else { Default::default() };
        }
        n > 0
    }
    fn drop_client(&mut self, id: u32) {
        self.clients.remove(&id);
        let l: Vec<usize> = self.x.iter().filter(|x| x.1.client == id).map(|x| *x.0).collect();
        for k in l {
            self.kill(k);
        }
        self.ws.retain(|w| {
            if w.client == id {
                unsafe {
                    curl_multi_remove_handle(self.multi, w.easy);
                    curl_easy_cleanup(w.easy);
                    curl_slist_free_all(w.slist);
                }
            }
            w.client != id
        });
    }
    fn kill(&mut self, k: usize) {
        if let Some(x) = self.x.remove(&k) {
            unsafe {
                curl_multi_remove_handle(self.multi, x.easy);
                curl_slist_free_all(x.slist);
            }
            self.recycle(x.easy);
        }
    }
    fn recycle(&mut self, e: *mut c_void) {
        if self.pool.len() < 8 {
            unsafe { curl_easy_reset(e) };
            self.pool.push(e);
        } else {
            unsafe { curl_easy_cleanup(e) };
        }
    }
    fn message(&mut self, id: u32, k: u8, b: &[u8]) {
        let mut r = R(b);
        match k {
            FETCH => {
                if let Some(q) = Req::read(&mut r) {
                    self.fetch(id, q);
                }
            }
            ABORT => {
                let Some(i) = r.u32() else { return };
                if let Some(k) = self.x.iter().find(|x| x.1.client == id && x.1.req.id == i).map(|x| *x.0) {
                    self.kill(k);
                }
            }
            COOKIE_GET => {
                let Some(u) = r.str().and_then(|u| Url::parse(&u, None)) else { return };
                let s = self.cookies(&u);
                self.send(id, W::new(COOKIES).str(&s));
            }
            COOKIE_SET => {
                if let (Some(u), Some(v)) = (r.str().and_then(|u| Url::parse(&u, None)), r.str()) {
                    self.set_cookie(&u, &v);
                }
            }
            WS_OPEN => {
                if let (Some(i), Some(u), Some(o), Some(p)) = (r.u32(), r.str(), r.str(), r.str()) {
                    self.ws_open(id, i, &u, &o, &p);
                }
            }
            WS_SEND => {
                if let (Some(i), Some(t), Some(b)) = (r.u32(), r.u8(), r.bytes()) {
                    if let Some(w) = self.ws.iter().find(|w| w.client == id && w.id == i && w.open) {
                        let mut off = 0;
                        // Mensagens grandes podem exigir várias tentativas.
                        for _ in 0..2000 {
                            let mut n = 0;
                            let rc = unsafe { curl_ws_send(w.easy, b[off..].as_ptr() as *const _, b.len() - off, &mut n, 0, if t == 1 { 1 } else { 2 }) };
                            off += n;
                            if rc == 0 && off >= b.len() || rc != 0 && rc != 81 {
                                break;
                            }
                            unsafe { libc::usleep(500) };
                        }
                    }
                }
            }
            WS_CLOSE => {
                if let (Some(i), Some(c)) = (r.u32(), r.u32()) {
                    if let Some(p) = self.ws.iter().position(|w| w.client == id && w.id == i) {
                        let w = self.ws.remove(p);
                        let code = (c as u16).to_be_bytes();
                        let mut n = 0;
                        unsafe {
                            if w.open {
                                curl_ws_send(w.easy, code.as_ptr() as *const _, 2, &mut n, 0, 8);
                            }
                            curl_multi_remove_handle(self.multi, w.easy);
                            curl_easy_cleanup(w.easy);
                            curl_slist_free_all(w.slist);
                        }
                        self.send(id, W::new(WS_CLOSED).u32(i).u32(c));
                    }
                }
            }
            _ => {}
        }
    }
    fn send(&mut self, id: u32, w: W) {
        if let Some(c) = self.clients.get_mut(&id) {
            c.send(w);
        }
    }
    fn fail(&mut self, id: u32, r: u32, e: &str) {
        self.send(id, W::new(END).u32(r).u8(0).str(e));
    }
    fn fetch(&mut self, id: u32, q: Req) {
        let Some(u) = Url::parse(&q.url, None) else { return self.fail(id, q.id, "URL inválida") };
        if u.scheme == "file" {
            return self.file(id, q, u);
        }
        if u.scheme != "http" && u.scheme != "https" {
            return self.fail(id, q.id, "esquema não suportado");
        }
        let top = site_of(&q.top);
        if q.dest != Dest::Document && self.block.hit(&u, &top, q.dest) {
            return self.fail(id, q.id, "bloqueado");
        }
        self.start(id, q, u, 0, false);
    }
    fn file(&mut self, id: u32, q: Req, u: Url) {
        // Páginas da web nunca leem arquivos locais.
        if q.dest != Dest::Document && !q.origin.is_empty() && !q.origin.starts_with("file") {
            return self.fail(id, q.id, "acesso negado");
        }
        let p = String::from_utf8_lossy(&crate::url::percent_decode(&u.path)).into_owned();
        match std::fs::metadata(&p).ok().filter(|m| m.is_file() && m.len() < 256 << 20).and_then(|_| std::fs::read(&p).ok()) {
            Some(b) => {
                let t = match p.rsplit('.').next().unwrap_or("").to_ascii_lowercase().as_str() {
                    "html" | "htm" => "text/html",
                    "css" => "text/css",
                    "js" | "mjs" => "text/javascript",
                    "json" => "application/json",
                    "svg" => "image/svg+xml",
                    "png" => "image/png",
                    "jpg" | "jpeg" => "image/jpeg",
                    "gif" => "image/gif",
                    "webp" => "image/webp",
                    "txt" => "text/plain",
                    "xhtml" | "xml" => "application/xml",
                    _ => "application/octet-stream",
                };
                let h = vec![("content-type".to_string(), t.to_string())];
                self.send(id, head(&q, &u, 200, &h, false, false));
                for c in b.chunks(1 << 18) {
                    self.send(id, W::new(DATA).u32(q.id).bytes(c));
                }
                self.send(id, W::new(END).u32(q.id).u8(1).str(""));
            }
            None => self.fail(id, q.id, "arquivo não encontrado"),
        }
    }
    fn start(&mut self, id: u32, q: Req, u: Url, hops: u32, checked: bool) {
        let nav = matches!(q.dest, Dest::Document | Dest::Frame);
        let cross = !nav && !q.origin.is_empty() && u.origin() != q.origin;
        if cross && q.flags & F_SAME_ORIGIN != 0 {
            return self.fail(id, q.id, "origem cruzada");
        }
        let simple = matches!(q.method.as_str(), "GET" | "HEAD" | "POST")
            && q.headers.iter().all(|(k, v)| {
                let k = k.to_ascii_lowercase();
                matches!(k.as_str(), "accept" | "accept-language" | "content-language" | "range")
                    || k == "content-type" && ["application/x-www-form-urlencoded", "multipart/form-data", "text/plain"].iter().any(|t| v.to_ascii_lowercase().starts_with(t))
            });
        let preflight = cross && q.flags & F_CORS != 0 && !simple && !checked;
        // Cache HTTP, particionado pelo site do topo.
        let site = site_of(&q.top);
        let mut stale = None;
        if q.method == "GET" && !preflight && !q.headers.iter().any(|h| h.0.eq_ignore_ascii_case("range")) {
            if let Some(e) = self.cache.get(&u.no_frag(), &site) {
                if e.fresh() && q.flags & F_RELOAD == 0 {
                    if let Some(e) = judge(&q, &u, cross, &e.heads) {
                        return self.fail(id, q.id, &e);
                    }
                    let mut u2 = u.clone();
                    u2.frag = u.frag.clone();
                    self.send(id, head(&q, &u2, e.status, &e.heads, hops > 0, cross));
                    for c in e.body.chunks(1 << 18) {
                        self.send(id, W::new(DATA).u32(q.id).bytes(c));
                    }
                    return self.send(id, W::new(END).u32(q.id).u8(1).str(""));
                }
                stale = Some(e);
            }
        }
        let Some(out) = self.clients.get_mut(&id) else { return };
        let out = out as *mut Conn;
        let easy = self.pool.pop().unwrap_or_else(|| unsafe { curl_easy_init() });
        let mut h: Vec<String> = vec![];
        let first = nav || u.site() == site;
        let creds = q.flags & F_INCLUDE != 0 || q.flags & F_SAME != 0 && !cross;
        if preflight {
            let mut n: Vec<String> = q.headers.iter().map(|h| h.0.to_ascii_lowercase()).filter(|k| !matches!(k.as_str(), "accept" | "accept-language" | "content-language")).collect();
            n.sort();
            h.push(format!("Access-Control-Request-Method: {}", q.method));
            if !n.is_empty() {
                h.push(format!("Access-Control-Request-Headers: {}", n.join(",")));
            }
        } else {
            for (k, v) in &q.headers {
                let l = k.to_ascii_lowercase();
                if matches!(l.as_str(), "host" | "cookie" | "origin" | "referer" | "connection" | "content-length" | "user-agent" | "accept-encoding")
                    || l.starts_with("sec-")
                    || k.contains([':', '\r', '\n', ' '])
                    || v.contains(['\r', '\n'])
                {
                    continue;
                }
                h.push(if v.is_empty() { format!("{k};") } else { format!("{k}: {v}") });
            }
        }
        let has = |h: &[String], k: &str| h.iter().any(|x| x.to_ascii_lowercase().starts_with(k));
        if !has(&h, "accept:") {
            h.push(format!("Accept: {}", match q.dest {
                Dest::Document | Dest::Frame => "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
                Dest::Style => "text/css,*/*;q=0.1",
                Dest::Image => "image/webp,image/svg+xml,image/*,*/*;q=0.8",
                _ => "*/*",
            }));
        }
        if !has(&h, "accept-language:") {
            h.push(format!("Accept-Language: {}", self.o.lang));
        }
        let https = u.scheme == "https";
        if https {
            let same = q.origin.is_empty() && q.referrer.is_empty();
            let from = if q.origin.is_empty() { site_of(&q.referrer) } else { site_of(&q.origin) };
            let rel = if same { "none" } else if !cross && !nav || u.origin() == q.origin { "same-origin" } else if from == u.site() { "same-site" } else { "cross-site" };
            h.push(format!("Sec-Fetch-Site: {rel}"));
            h.push(format!("Sec-Fetch-Mode: {}", if nav { "navigate" } else if q.flags & F_CORS != 0 { "cors" } else { "no-cors" }));
            h.push(format!("Sec-Fetch-Dest: {}", match q.dest {
                Dest::Document => "document",
                Dest::Script => "script",
                Dest::Style => "style",
                Dest::Image => "image",
                Dest::Font => "font",
                Dest::Frame => "iframe",
                Dest::Media => "video",
                Dest::Fetch => "empty",
            }));
            if q.dest == Dest::Document && !preflight {
                h.push("Sec-Fetch-User: ?1".into());
            }
        }
        if nav {
            h.push("Upgrade-Insecure-Requests: 1".into());
        }
        if !q.origin.is_empty() && (cross && q.flags & F_CORS != 0 || !matches!(q.method.as_str(), "GET" | "HEAD")) {
            h.push(format!("Origin: {}", q.origin));
        }
        // strict-origin-when-cross-origin
        if let Some(r) = Url::parse(&q.referrer, None).filter(|r| r.scheme.starts_with("http") && !(r.scheme == "https" && !https)) {
            let v = if r.origin() == u.origin() { r.no_frag() } else { format!("{}/", r.origin()) };
            h.push(format!("Referer: {v}"));
        }
        if let (Some(e), false) = (&stale, preflight) {
            if let Some(v) = header(&e.heads, "etag") {
                h.push(format!("If-None-Match: {v}"));
            }
            if let Some(v) = header(&e.heads, "last-modified") {
                h.push(format!("If-Modified-Since: {v}"));
            }
        }
        h.push("Expect:".into());
        let mut slist = std::ptr::null_mut();
        for l in h {
            if let Ok(c) = CString::new(l) {
                slist = unsafe { curl_slist_append(slist, c.as_ptr()) };
            }
        }
        let mut x = Box::new(Xfer {
            client: id,
            url: u,
            easy,
            slist,
            hops,
            status: 0,
            heads: vec![],
            started: false,
            mute: false,
            err: None,
            preflight,
            cross,
            paused: false,
            save: None,
            stale,
            out,
            req: q,
        });
        let c = |s: &str| CString::new(s.replace('\0', "")).unwrap();
        unsafe {
            let e = easy;
            curl_easy_setopt(e, URL, c(&x.url.no_frag()).as_ptr());
            curl_easy_setopt(e, PROTOCOLS, c"http,https".as_ptr());
            curl_easy_setopt(e, NOSIGNAL, 1 as c_long);
            curl_easy_setopt(e, SHARE, self.share);
            curl_easy_setopt(e, ACCEPT_ENCODING, c"".as_ptr());
            curl_easy_setopt(e, USERAGENT, c(&self.o.ua).as_ptr());
            curl_easy_setopt(e, HTTP_VERSION, 4 as c_long);
            curl_easy_setopt(e, PIPEWAIT, 1 as c_long);
            curl_easy_setopt(e, CONNECTTIMEOUT, 20 as c_long);
            curl_easy_setopt(e, LOW_LIMIT, 1 as c_long);
            curl_easy_setopt(e, LOW_TIME, 60 as c_long);
            curl_easy_setopt(e, HTTPHEADER, slist);
            curl_easy_setopt(e, BUFFERSIZE, (64 << 10) as c_long);
            curl_easy_setopt(e, WRITEFUNCTION, on_body as *const () as *const c_void);
            curl_easy_setopt(e, HEADERFUNCTION, on_head as *const () as *const c_void);
            let p = &mut *x as *mut Xfer as *mut c_void;
            curl_easy_setopt(e, WRITEDATA, p);
            curl_easy_setopt(e, HEADERDATA, p);
            // Cookies só para o próprio site: terceiros não rastreiam.
            if creds && first && !preflight {
                curl_easy_setopt(e, COOKIEFILE, c"".as_ptr());
                self.dirty = true;
            } else {
                curl_easy_setopt(e, SHARE, std::ptr::null_mut::<c_void>());
            }
            if preflight {
                curl_easy_setopt(e, CUSTOMREQUEST, c"OPTIONS".as_ptr());
            } else if x.req.method == "HEAD" {
                curl_easy_setopt(e, NOBODY, 1 as c_long);
            } else if x.req.method != "GET" {
                curl_easy_setopt(e, POSTFIELDSIZE, x.req.body.len() as i64);
                curl_easy_setopt(e, POSTFIELDS, x.req.body.as_ptr());
                curl_easy_setopt(e, CUSTOMREQUEST, c(&x.req.method).as_ptr());
            }
            if curl_multi_add_handle(self.multi, e) != 0 {
                let (i, r) = (x.client, x.req.id);
                curl_slist_free_all(slist);
                curl_easy_cleanup(e);
                return self.fail(i, r, "curl");
            }
        }
        self.x.insert(easy as usize, x);
    }
    fn finish(&mut self, easy: *mut c_void, code: i32) {
        if self.ws.iter().any(|w| w.easy == easy) {
            return self.ws_ready(easy, code);
        }
        let Some(mut x) = self.x.remove(&(easy as usize)) else { return };
        if code == 0 && !x.started {
            x.begin();
        }
        unsafe {
            curl_multi_remove_handle(self.multi, easy);
            curl_slist_free_all(x.slist);
        }
        self.recycle(easy);
        let (id, rid) = (x.client, x.req.id);
        if code != 0 {
            let e = unsafe { CStr::from_ptr(curl_easy_strerror(code)) }.to_string_lossy().into_owned();
            return self.fail(id, rid, &e);
        }
        if x.preflight {
            let l = |k: &str| header(&x.heads, k).unwrap_or("").to_ascii_lowercase();
            let (m, hs, o) = (l("access-control-allow-methods"), l("access-control-allow-headers"), header(&x.heads, "access-control-allow-origin").unwrap_or(""));
            let cred = x.req.flags & F_INCLUDE != 0;
            let star = |s: &str| s.trim() == "*" && !cred;
            let ok_h = x.req.headers.iter().all(|(k, _)| {
                let k = k.to_ascii_lowercase();
                matches!(k.as_str(), "accept" | "accept-language" | "content-language") || star(&hs) || hs.split(',').any(|v| v.trim() == k)
            });
            let meth = x.req.method.to_ascii_lowercase();
            let ok_m = matches!(meth.as_str(), "get" | "head" | "post") || star(&m) || m.split(',').any(|v| v.trim() == meth);
            if (200..300).contains(&x.status) && ok_h && ok_m && (o == x.req.origin || o == "*" && !cred) {
                return self.start(id, x.req, x.url, x.hops, true);
            }
            return self.fail(id, rid, "CORS (preflight)");
        }
        if let Some(mut u) = x.redirect() {
            if x.req.flags & F_NOREDIR != 0 || x.hops >= 20 {
                return self.fail(id, rid, "redirecionamento");
            }
            if u.scheme != "http" && u.scheme != "https" {
                return self.fail(id, rid, "redirecionamento");
            }
            if u.frag.is_none() {
                u.frag = x.url.frag.clone();
            }
            let mut q = x.req;
            if x.status == 303 && q.method != "HEAD" || matches!(x.status, 301 | 302) && q.method == "POST" {
                q.method = "GET".into();
                q.body.clear();
                q.headers.retain(|h| !h.0.to_ascii_lowercase().starts_with("content-"));
            }
            if q.dest == Dest::Document {
                // O topo passa a ser o destino.
                q.top = u.to_string();
            } else if self.block.hit(&u, &site_of(&q.top), q.dest) {
                return self.fail(id, rid, "bloqueado");
            }
            return self.start(id, q, u, x.hops + 1, false);
        }
        if let Some(e) = &x.err {
            let e = e.clone();
            return self.fail(id, rid, &e);
        }
        let site = site_of(&x.req.top);
        if x.status == 304 {
            if let Some(mut e) = x.stale.take() {
                for (k, v) in &x.heads {
                    if matches!(k.as_str(), "cache-control" | "expires" | "date" | "etag" | "last-modified") {
                        e.heads.retain(|h| h.0 != *k);
                        e.heads.push((k.clone(), v.clone()));
                    }
                }
                e.time = cache::now();
                self.cache.put(&x.url.no_frag(), &site, &e);
                self.send(id, head(&x.req, &x.url, e.status, &e.heads, x.hops > 0, x.cross));
                for c in e.body.chunks(1 << 18) {
                    self.send(id, W::new(DATA).u32(rid).bytes(c));
                }
            }
        } else if let Some(b) = x.save.take() {
            let e = cache::Entry { status: x.status, time: cache::now(), heads: std::mem::take(&mut x.heads), body: b };
            self.cache.put(&x.url.no_frag(), &site, &e);
        }
        self.send(id, W::new(END).u32(rid).u8(1).str(""));
    }

    // ---- cookies ----

    fn cookies(&mut self, u: &Url) -> String {
        let mut o = vec![];
        let now = cache::now();
        unsafe {
            let mut l: *mut Slist = std::ptr::null_mut();
            curl_easy_getinfo(self.jar, INFO_COOKIELIST, &mut l);
            let mut p = l;
            while !p.is_null() {
                let s = CStr::from_ptr((*p).data).to_string_lossy();
                let f: Vec<&str> = s.split('\t').collect();
                if f.len() == 7 && !f[0].starts_with("#HttpOnly_") {
                    let d = f[0].trim_start_matches('.');
                    let dom = u.host == d || f[1] == "TRUE" && u.host.ends_with(&format!(".{d}"));
                    let path = u.path.starts_with(f[2]) && (f[2].ends_with('/') || u.path.len() == f[2].len() || u.path[f[2].len()..].starts_with('/'));
                    let exp = f[4].parse::<u64>().unwrap_or(0);
                    if dom && path && (f[3] != "TRUE" || u.scheme == "https") && (exp == 0 || exp > now) {
                        o.push(if f[5].is_empty() { f[6].to_string() } else { format!("{}={}", f[5], f[6]) });
                    }
                }
                p = (*p).next;
            }
            curl_slist_free_all(l as *mut c_void);
        }
        o.join("; ")
    }
    fn set_cookie(&mut self, u: &Url, v: &str) {
        if !u.scheme.starts_with("http") || v.contains(['\r', '\n', '\t', '\0']) {
            return;
        }
        let mut it = v.split(';');
        let nv = it.next().unwrap_or("");
        let (n, val) = nv.split_once('=').unwrap_or(("", nv));
        let (mut dom, mut sub, mut path, mut sec, mut exp) = (u.host.clone(), false, None, false, 0u64);
        for a in it {
            let (k, v) = a.split_once('=').unwrap_or((a, ""));
            let v = v.trim();
            match k.trim().to_ascii_lowercase().as_str() {
                "domain" => {
                    let d = v.trim_start_matches('.').to_ascii_lowercase();
                    // Só o próprio site; nunca um sufixo público.
                    if !d.is_empty() {
                        if !(u.host == d || u.host.ends_with(&format!(".{d}"))) || !d.ends_with(&u.site()) {
                            return;
                        }
                        dom = d;
                        sub = true;
                    }
                }
                "path" if v.starts_with('/') => path = Some(v.to_string()),
                "secure" => sec = true,
                "httponly" => return,
                "max-age" => {
                    if let Ok(s) = v.parse::<i64>() {
                        exp = if s <= 0 { 1 } else { cache::now() + s as u64 }
                    }
                }
                "expires" if exp == 0 => exp = cache::date(v).map_or(0, |t| t.max(1)),
                _ => {}
            }
        }
        if sec && u.scheme != "https" {
            return;
        }
        let path = path.unwrap_or_else(|| match u.path.rfind('/') {
            Some(i) if i > 0 => u.path[..i].to_string(),
            _ => "/".into(),
        });
        let b = |v: bool| if v { "TRUE" } else { "FALSE" };
        let l = format!("{}{}\t{}\t{}\t{}\t{}\t{}\t{}", if sub { "." } else { "" }, dom, b(sub), path, b(sec), exp, n.trim(), val.trim());
        if let Ok(c) = CString::new(l) {
            unsafe { curl_easy_setopt(self.jar, COOKIELIST, c.as_ptr()) };
            self.dirty = true;
        }
    }

    // ---- WebSocket ----

    fn ws_open(&mut self, client: u32, id: u32, url: &str, origin: &str, protos: &str) {
        let Some(u) = Url::parse(url, None).filter(|u| u.scheme == "ws" || u.scheme == "wss") else {
            return self.send(client, W::new(WS_CLOSED).u32(id).u32(1006));
        };
        unsafe {
            let e = curl_easy_init();
            let c = |s: &str| CString::new(s.replace('\0', "")).unwrap();
            curl_easy_setopt(e, URL, c(&u.no_frag()).as_ptr());
            curl_easy_setopt(e, PROTOCOLS, c"ws,wss".as_ptr());
            curl_easy_setopt(e, NOSIGNAL, 1 as c_long);
            curl_easy_setopt(e, CONNECT_ONLY, 2 as c_long);
            curl_easy_setopt(e, USERAGENT, c(&self.o.ua).as_ptr());
            if site_of(origin) == u.site() {
                curl_easy_setopt(e, SHARE, self.share);
                curl_easy_setopt(e, COOKIEFILE, c"".as_ptr());
            }
            let mut s = curl_slist_append(std::ptr::null_mut(), c(&format!("Origin: {origin}")).as_ptr());
            if !protos.is_empty() {
                s = curl_slist_append(s, c(&format!("Sec-WebSocket-Protocol: {protos}")).as_ptr());
            }
            curl_easy_setopt(e, HTTPHEADER, s);
            curl_multi_add_handle(self.multi, e);
            let proto = protos.split(',').next().unwrap_or("").trim().to_string();
            self.ws.push(Ws { client, id, easy: e, slist: s, open: false, buf: vec![], sock: -1, proto });
        }
    }
    fn ws_ready(&mut self, easy: *mut c_void, code: i32) {
        let i = self.ws.iter().position(|w| w.easy == easy).unwrap();
        let (c, id) = (self.ws[i].client, self.ws[i].id);
        if code != 0 {
            let w = self.ws.remove(i);
            unsafe {
                curl_multi_remove_handle(self.multi, w.easy);
                curl_easy_cleanup(w.easy);
                curl_slist_free_all(w.slist);
            }
            return self.send(c, W::new(WS_CLOSED).u32(id).u32(1006));
        }
        let w = &mut self.ws[i];
        w.open = true;
        unsafe { curl_easy_getinfo(easy, INFO_SOCKET, &mut w.sock) };
        let p = w.proto.clone();
        self.send(c, W::new(WS_OPENED).u32(id).str(&p));
    }
    fn ws_read(&mut self) {
        let mut out = vec![];
        let mut dead = vec![];
        for (i, w) in self.ws.iter_mut().enumerate() {
            if !w.open {
                continue;
            }
            loop {
                let mut b = [0u8; 16 << 10];
                let mut n = 0;
                let mut m: *const WsFrame = std::ptr::null();
                let rc = unsafe { curl_ws_recv(w.easy, b.as_mut_ptr() as *mut _, b.len(), &mut n, &mut m) };
                if rc == 81 {
                    break;
                }
                if rc != 0 || m.is_null() {
                    out.push((w.client, W::new(WS_CLOSED).u32(w.id).u32(1006)));
                    dead.push(i);
                    break;
                }
                let (fl, left) = unsafe { ((*m).flags, (*m).bytesleft) };
                if fl & 8 != 0 {
                    let c = if n >= 2 { u16::from_be_bytes([b[0], b[1]]) } else { 1005 };
                    out.push((w.client, W::new(WS_CLOSED).u32(w.id).u32(c as u32)));
                    dead.push(i);
                    break;
                }
                if fl & 3 != 0 {
                    w.buf.extend_from_slice(&b[..n]);
                    if left == 0 && fl & 4 == 0 {
                        out.push((w.client, W::new(WS_MSG).u32(w.id).u8((fl & 3) as u8).bytes(&w.buf)));
                        w.buf.clear();
                    }
                    if w.buf.len() > 32 << 20 {
                        w.buf.clear();
                    }
                }
            }
        }
        for (c, w) in out {
            self.send(c, w);
        }
        for i in dead.into_iter().rev() {
            let w = self.ws.remove(i);
            unsafe {
                curl_multi_remove_handle(self.multi, w.easy);
                curl_easy_cleanup(w.easy);
                curl_slist_free_all(w.slist);
            }
        }
    }
}
