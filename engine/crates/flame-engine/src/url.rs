//! URLs no modelo WHATWG (o necessário para http/https/data/blob/about).

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Url {
    pub scheme: String,
    pub user: String,
    pub pass: String,
    pub host: String,
    pub port: Option<u16>,
    pub path: String,
    pub query: Option<String>,
    pub frag: Option<String>,
    /// Sem `//`: data:, blob:, javascript:, about:, mailto:
    pub opaque: bool,
}
fn default_port(s: &str) -> Option<u16> {
    match s {
        "http" | "ws" => Some(80),
        "https" | "wss" => Some(443),
        "ftp" => Some(21),
        _ => None,
    }
}
fn special(s: &str) -> bool {
    matches!(s, "http" | "https" | "ws" | "wss" | "ftp" | "file")
}
fn enc(s: &str, extra: &[u8]) -> String {
    let mut o = String::with_capacity(s.len());
    for b in s.bytes() {
        if b <= 0x20 || b >= 0x7f || extra.contains(&b) {
            o.push_str(&format!("%{b:02X}"));
        } else {
            o.push(b as char)
        }
    }
    o
}
pub fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut o = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() + 0 {
            if let Some(v) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok()) {
                o.push(v);
                i += 3;
                continue;
            }
        }
        o.push(b[i]);
        i += 1;
    }
    o
}
fn punycode(label: &str) -> String {
    if label.is_ascii() {
        return label.to_ascii_lowercase();
    }
    let input: Vec<u32> = label.to_lowercase().chars().map(|c| c as u32).collect();
    let mut out: String = input.iter().filter(|c| **c < 128).map(|c| *c as u8 as char).collect();
    let b = out.len() as u32;
    let mut h = b;
    if b > 0 {
        out.push('-');
    }
    let (mut n, mut delta, mut bias) = (128u32, 0u32, 72u32);
    while (h as usize) < input.len() {
        let m = *input.iter().filter(|c| **c >= n).min().unwrap();
        delta += (m - n) * (h + 1);
        n = m;
        for &c in &input {
            if c < n {
                delta += 1
            }
            if c == n {
                let mut q = delta;
                let mut k = 36;
                loop {
                    let t = if k <= bias { 1 } else if k >= bias + 26 { 26 } else { k - bias };
                    if q < t {
                        break;
                    }
                    let d = t + (q - t) % (36 - t);
                    out.push((if d < 26 { b'a' + d as u8 } else { b'0' + (d - 26) as u8 }) as char);
                    q = (q - t) / (36 - t);
                    k += 36;
                }
                out.push((if q < 26 { b'a' + q as u8 } else { b'0' + (q - 26) as u8 }) as char);
                let mut d = if h == b { delta / 700 } else { delta / 2 };
                d += d / (h + 1);
                let mut k = 0;
                while d > 455 {
                    d /= 35;
                    k += 36;
                }
                bias = k + 36 * d / (d + 38);
                delta = 0;
                h += 1;
            }
        }
        delta += 1;
        n += 1;
    }
    format!("xn--{out}")
}

impl Url {
    pub fn parse(s: &str, base: Option<&Url>) -> Option<Url> {
        let s: String = s.trim_matches(|c: char| c <= ' ').chars().filter(|c| !matches!(c, '\t' | '\n' | '\r')).collect();
        let (s, frag) = match s.find('#') {
            Some(i) => (&s[..i], Some(enc(&s[i + 1..], b"\"<>`"))),
            None => (&s[..], None),
        };
        let sc = s.find(':').filter(|&i| {
            let p = s[..i].as_bytes();
            !p.is_empty() && p[0].is_ascii_alphabetic() && p.iter().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'-' | b'.'))
        });
        if let Some(i) = sc {
            let scheme = s[..i].to_ascii_lowercase();
            let rest = &s[i + 1..];
            let sp = special(&scheme);
            if sp && !rest.starts_with(['/', '\\']) {
                // `https:foo` relativo à mesma origem
                if let Some(b) = base.filter(|b| b.scheme == scheme) {
                    return b.rel(rest, frag);
                }
            }
            if sp || rest.starts_with("//") {
                return Self::authority(scheme, rest.trim_start_matches(if sp { &['/', '\\'][..] } else { &['/'][..] }), frag, rest);
            }
            let (p, q) = match rest.split_once('?') {
                Some((p, q)) => (p, Some(q.to_string())),
                None => (rest, None),
            };
            return Some(Url { scheme, path: p.into(), query: q, frag, opaque: true, ..Default::default() });
        }
        let b = base?;
        if b.opaque {
            if s.is_empty() && frag.is_some() {
                return Some(Url { frag, ..b.clone() });
            }
            return None;
        }
        b.rel(s, frag)
    }
    fn authority(scheme: String, r: &str, frag: Option<String>, orig: &str) -> Option<Url> {
        let sp = special(&scheme);
        if scheme == "file" {
            let p = orig.trim_start_matches("//");
            let (p, q) = match p.split_once('?') {
                Some((p, q)) => (p, Some(q.to_string())),
                None => (p, None),
            };
            return Some(Url { scheme, path: norm(&enc(&format!("/{}", p.trim_start_matches('/')), b"\"<>`{}")), query: q, frag, ..Default::default() });
        }
        let e = r.find(|c| matches!(c, '/' | '?') || sp && c == '\\').unwrap_or(r.len());
        let (auth, rest) = r.split_at(e);
        let (cred, hp) = match auth.rfind('@') {
            Some(i) => (&auth[..i], &auth[i + 1..]),
            None => ("", auth),
        };
        let (host, port) = match hp.rfind(':') {
            Some(i) if !hp.ends_with(']') => {
                let p = &hp[i + 1..];
                (&hp[..i], if p.is_empty() { None } else { Some(p.parse::<u16>().ok()?) })
            }
            _ => (hp, None),
        };
        if sp && host.is_empty() {
            return None;
        }
        let host = if host.starts_with('[') {
            host.to_ascii_lowercase()
        } else {
            let d = String::from_utf8(percent_decode(host)).ok()?;
            if d.contains([' ', '<', '>', '^', '|', '%', '#', '\\']) {
                return None;
            }
            d.split('.').map(punycode).collect::<Vec<_>>().join(".")
        };
        let (user, pass) = cred.split_once(':').unwrap_or((cred, ""));
        let port = port.filter(|p| Some(*p) != default_port(&scheme));
        let mut u = Url { scheme, user: user.into(), pass: pass.into(), host, port, path: "/".into(), query: None, frag, opaque: false };
        u.set_path_query(rest);
        Some(u)
    }
    fn set_path_query(&mut self, r: &str) {
        let (p, q) = match r.split_once('?') {
            Some((p, q)) => (p, Some(enc(q, b"\"<>'"))),
            None => (r, None),
        };
        let p = if special(&self.scheme) { p.replace('\\', "/") } else { p.into() };
        self.path = norm(&enc(&if p.starts_with('/') { p } else { format!("/{p}") }, b"\"<>`{}"));
        self.query = q;
    }
    fn rel(&self, s: &str, frag: Option<String>) -> Option<Url> {
        let mut u = Url { frag, ..self.clone() };
        let t = if special(&self.scheme) { s.replace('\\', "/") } else { s.to_string() };
        if s.is_empty() {
            return Some(u);
        }
        if t.starts_with("//") {
            return Self::authority(self.scheme.clone(), t[2..].trim_start_matches('/'), u.frag, &t);
        }
        if s.starts_with('?') {
            u.query = Some(enc(&s[1..], b"\"<>'"));
            return Some(u);
        }
        if t.starts_with('/') {
            u.set_path_query(&t);
        } else {
            let d = &self.path[..self.path.rfind('/').map_or(0, |i| i + 1)];
            u.set_path_query(&format!("{d}{t}"));
        }
        Some(u)
    }
    pub fn host_port(&self) -> String {
        match self.port {
            Some(p) => format!("{}:{}", self.host, p),
            None => self.host.clone(),
        }
    }
    pub fn origin(&self) -> String {
        match self.scheme.as_str() {
            "http" | "https" | "ws" | "wss" | "ftp" => format!("{}://{}", self.scheme, self.host_port()),
            "blob" => Url::parse(&self.path, None).map_or("null".into(), |u| u.origin()),
            _ => "null".into(),
        }
    }
    pub fn no_frag(&self) -> String {
        Url { frag: None, ..self.clone() }.to_string()
    }
    /// Domínio registrável aproximado (sem PSL completa).
    pub fn site(&self) -> String {
        site(&self.host)
    }
}
/// eTLD+1 aproximado: cobre os sufixos compostos comuns.
pub fn site(host: &str) -> String {
    let p: Vec<&str> = host.split('.').collect();
    if p.len() <= 2 || host.parse::<std::net::Ipv4Addr>().is_ok() {
        return host.into();
    }
    let sld = p[p.len() - 2];
    let two = p[p.len() - 1].len() == 2 && (sld.len() <= 3 || matches!(sld, "gouv" | "blog"))
        || matches!(&p[p.len() - 2..], ["github" | "gitlab", "io"] | ["pages" | "workers", "dev"] | ["vercel" | "netlify", "app"] | ["blogspot" | "herokuapp" | "appspot" | "cloudfront", _]);
    p[p.len() - if two { 3 } else { 2 }..].join(".")
}
impl std::fmt::Display for Url {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:", self.scheme)?;
        if !self.opaque {
            f.write_str("//")?;
            if !self.user.is_empty() || !self.pass.is_empty() {
                f.write_str(&self.user)?;
                if !self.pass.is_empty() {
                    write!(f, ":{}", self.pass)?;
                }
                f.write_str("@")?;
            }
            f.write_str(&self.host_port())?;
        }
        f.write_str(&self.path)?;
        if let Some(q) = &self.query {
            write!(f, "?{q}")?;
        }
        if let Some(q) = &self.frag {
            write!(f, "#{q}")?;
        }
        Ok(())
    }
}
fn norm(p: &str) -> String {
    let mut o: Vec<&str> = vec![];
    let segs: Vec<&str> = p.split('/').skip(1).collect();
    let n = segs.len();
    for (i, s) in segs.iter().enumerate() {
        let dot = matches!(*s, "." | "%2e" | "%2E");
        let dd = matches!(*s, ".." | "%2e%2e" | "%2E%2E" | ".%2e" | "%2e.");
        if dd {
            o.pop();
        }
        if dot || dd {
            if i == n - 1 {
                o.push("");
            }
            continue;
        }
        o.push(s);
    }
    format!("/{}", o.join("/"))
}

pub fn join(base: &str, u: &str) -> String {
    if u.starts_with("data:") || base.is_empty() {
        return u.to_string();
    }
    let b = Url::parse(base, None);
    Url::parse(u, b.as_ref()).map_or_else(|| u.to_string(), |x| x.to_string())
}
