//! Tokenizador HTML incremental. Trabalha sobre um buffer; quando um token não
//! termina no buffer, volta ao início dele e pede mais dados.

use super::entities::ENTITIES;
use crate::atom::{self, Atom};
use std::rc::Rc;

#[derive(Debug)]
pub enum Token {
    Doctype { name: String, public: Option<String>, system: Option<String>, quirks: bool },
    Start(Tag),
    End(Atom),
    Text(String),
    Comment(String),
    Eof,
}
#[derive(Debug)]
pub struct Tag {
    pub name: Atom,
    pub attrs: Vec<(Atom, Rc<str>)>,
    pub self_closing: bool,
}
impl Tag {
    pub fn attr(&self, n: Atom) -> Option<&str> {
        self.attrs.iter().find(|a| a.0 == n).map(|a| &*a.1)
    }
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Model {
    Data,
    Rcdata,
    Raw,
    Script,
    Plain,
}

pub struct Tokenizer {
    pub buf: String,
    pub pos: usize,
    pub eof: bool,
    pub model: Model,
    pub last: Atom,
    /// Elemento ajustado corrente é estrangeiro: `<![CDATA[` vale.
    pub cdata: bool,
}

enum R<T> {
    Ok(T),
    More,
}

impl Tokenizer {
    pub fn new() -> Self {
        Self { buf: String::new(), pos: 0, eof: false, model: Model::Data, last: atom::EMPTY, cdata: false }
    }
    pub fn push(&mut self, s: &str) {
        if self.pos > 65536 && self.pos * 2 > self.buf.len() {
            self.buf.drain(..self.pos);
            self.pos = 0;
        }
        if s.contains('\r') {
            self.buf.push_str(&s.replace("\r\n", "\n").replace('\r', "\n"));
        } else {
            self.buf.push_str(s);
        }
    }
    pub fn next(&mut self) -> Option<Token> {
        loop {
            let b = self.buf.as_bytes();
            if self.pos >= b.len() {
                return if self.eof { Some(Token::Eof) } else { None };
            }
            if self.model == Model::Plain {
                let t = self.buf[self.pos..].to_string();
                self.pos = b.len();
                return Some(Token::Text(t));
            }
            if self.model != Model::Data {
                return self.raw_text();
            }
            if b[self.pos] != b'<' {
                return self.data_text();
            }
            let start = self.pos;
            match self.markup() {
                R::Ok(Some(t)) => return Some(t),
                R::Ok(None) => continue,
                R::More => {
                    if self.eof {
                        // Token truncado no fim: `<` solto vira texto, tag some.
                        let rest = &self.buf[start..];
                        let lone = rest.len() < 2 || !matches!(rest.as_bytes()[1], b'a'..=b'z' | b'A'..=b'Z' | b'/' | b'!');
                        let t = rest.to_string();
                        self.pos = self.buf.len();
                        if lone {
                            return Some(Token::Text(t));
                        }
                        continue;
                    }
                    self.pos = start;
                    return None;
                }
            }
        }
    }
    fn data_text(&mut self) -> Option<Token> {
        let b = self.buf.as_bytes();
        let end = b[self.pos..].iter().position(|&c| c == b'<').map(|i| self.pos + i);
        let mut e = end.unwrap_or(b.len());
        if end.is_none() && !self.eof {
            // Não parte uma entidade no meio.
            let from = e.saturating_sub(40).max(self.pos);
            if let Some(i) = b[from..e].iter().rposition(|&c| c == b'&') {
                if !b[from + i..e].contains(&b';') {
                    e = from + i;
                }
            }
            if e == self.pos {
                return None;
            }
        }
        let t = decode(&self.buf[self.pos..e], false);
        self.pos = e;
        Some(Token::Text(t))
    }
    fn raw_text(&mut self) -> Option<Token> {
        let b = self.buf.as_bytes();
        let name = self.last.s().as_bytes();
        let mut i = self.pos;
        let mut esc = 0; // 0 normal, 1 dentro de <!--, 2 <script> aninhado
        let end = loop {
            let Some(j) = memchr(if esc > 0 { b"<-" } else { b"<" }, &b[i..]) else { break None };
            i += j;
            let r = &b[i..];
            if self.model == Model::Script {
                if esc == 0 && r.starts_with(b"<!--") {
                    esc = 1;
                    i += 4;
                    continue;
                }
                if esc > 0 && r.starts_with(b"-->") {
                    esc = 0;
                    i += 3;
                    continue;
                }
                if esc == 1 && r.len() > 7 && r[1..7].eq_ignore_ascii_case(b"script") && is_tag_end(r[7]) {
                    esc = 2;
                    i += 7;
                    continue;
                }
                if esc == 2 && r.len() > 8 && r[..8].eq_ignore_ascii_case(b"</script") && is_tag_end(r[8]) {
                    esc = 1;
                    i += 8;
                    continue;
                }
            }
            let n = name.len();
            if r.len() > n + 2 && r[1] == b'/' && r[2..2 + n].eq_ignore_ascii_case(name) && is_tag_end(r[2 + n]) {
                break Some(i);
            }
            i += 1;
        };
        let end = match end {
            Some(e) => e,
            None if self.eof => {
                // Script não fechado com `<!--`: tenta o primeiro </script>.
                b.len()
            }
            None => return None,
        };
        if end > self.pos {
            let raw = &self.buf[self.pos..end];
            let t = if self.model == Model::Rcdata { decode(raw, false) } else { raw.to_string() };
            self.pos = end;
            return Some(Token::Text(t));
        }
        self.model = Model::Data;
        self.next()
    }
    fn markup(&mut self) -> R<Option<Token>> {
        let b = self.buf.as_bytes();
        let p = self.pos;
        let Some(&c) = b.get(p + 1) else { return R::More };
        match c {
            b'a'..=b'z' | b'A'..=b'Z' => self.tag(p + 1, false),
            b'/' => match b.get(p + 2) {
                None => R::More,
                Some(c) if c.is_ascii_alphabetic() => self.tag(p + 2, true),
                Some(b'>') => {
                    self.pos = p + 3;
                    R::Ok(None)
                }
                Some(_) => self.bogus(p + 2),
            },
            b'!' => {
                let r = &b[p + 2..];
                if r.starts_with(b"--") {
                    let s = p + 4;
                    if b[s..].starts_with(b">") {
                        self.pos = s + 1;
                        return R::Ok(Some(Token::Comment(String::new())));
                    }
                    if b[s..].starts_with(b"->") {
                        self.pos = s + 2;
                        return R::Ok(Some(Token::Comment(String::new())));
                    }
                    let t = &self.buf[s..];
                    let e = match (t.find("-->"), t.find("--!>")) {
                        (Some(a), Some(b)) if b < a => Some((b, 4)),
                        (Some(a), _) => Some((a, 3)),
                        (None, Some(b)) => Some((b, 4)),
                        _ => None,
                    };
                    return match e {
                        Some((e, n)) => {
                            let c = t[..e].to_string();
                            self.pos = s + e + n;
                            R::Ok(Some(Token::Comment(c)))
                        }
                        None if self.eof => {
                            let c = t.to_string();
                            self.pos = self.buf.len();
                            R::Ok(Some(Token::Comment(c)))
                        }
                        None => R::More,
                    };
                }
                if r.len() < 7 && !self.eof {
                    return R::More;
                }
                if r.len() >= 7 && r[..7].eq_ignore_ascii_case(b"doctype") {
                    let Some(e) = b[p..].iter().position(|&c| c == b'>') else { return R::More };
                    let t = parse_doctype(&self.buf[p + 9..p + e]);
                    self.pos = p + e + 1;
                    return R::Ok(Some(t));
                }
                if self.cdata && r.starts_with(b"[CDATA[") {
                    let s = p + 9;
                    return match self.buf[s..].find("]]>") {
                        Some(e) => {
                            let t = self.buf[s..s + e].to_string();
                            self.pos = s + e + 3;
                            R::Ok(Some(Token::Text(t)))
                        }
                        None => R::More,
                    };
                }
                self.bogus(p + 2)
            }
            b'?' => self.bogus(p + 1),
            _ => {
                self.pos += 1;
                R::Ok(Some(Token::Text("<".into())))
            }
        }
    }
    fn bogus(&mut self, s: usize) -> R<Option<Token>> {
        match self.buf[s..].find('>') {
            Some(e) => {
                let c = self.buf[s..s + e].to_string();
                self.pos = s + e + 1;
                R::Ok(Some(Token::Comment(c)))
            }
            None => R::More,
        }
    }
    fn tag(&mut self, mut i: usize, end: bool) -> R<Option<Token>> {
        let b = self.buf.as_bytes();
        let s = i;
        while i < b.len() && !is_tag_end(b[i]) {
            i += 1;
        }
        let name = Atom::lower(&self.buf[s..i]);
        let mut attrs: Vec<(Atom, Rc<str>)> = vec![];
        let mut sc = false;
        loop {
            while i < b.len() && (b[i].is_ascii_whitespace() || b[i] == b'/') {
                sc = b[i] == b'/';
                i += 1;
            }
            let Some(&c) = b.get(i) else { return R::More };
            if c == b'>' {
                i += 1;
                break;
            }
            sc = false;
            let ks = i;
            i += 1; // um '=' inicial faz parte do nome
            while i < b.len() && !matches!(b[i], b'=' | b'>' | b'/') && !b[i].is_ascii_whitespace() {
                i += 1;
            }
            let ke = i;
            while i < b.len() && b[i].is_ascii_whitespace() {
                i += 1;
            }
            let mut val: Rc<str> = "".into();
            if b.get(i) == Some(&b'=') {
                i += 1;
                while i < b.len() && b[i].is_ascii_whitespace() {
                    i += 1;
                }
                let Some(&q) = b.get(i) else { return R::More };
                if q == b'"' || q == b'\'' {
                    i += 1;
                    let Some(e) = b[i..].iter().position(|&c| c == q) else { return R::More };
                    val = attr_value(&self.buf[i..i + e]);
                    i += e + 1;
                } else if q != b'>' {
                    let vs = i;
                    while i < b.len() && b[i] != b'>' && !b[i].is_ascii_whitespace() {
                        i += 1;
                    }
                    val = attr_value(&self.buf[vs..i]);
                }
            }
            if !end {
                let k = Atom::lower(&self.buf[ks..ke]);
                if !attrs.iter().any(|a| a.0 == k) {
                    attrs.push((k, val));
                }
            }
        }
        self.pos = i;
        if end {
            return R::Ok(Some(Token::End(name)));
        }
        self.last = name;
        R::Ok(Some(Token::Start(Tag { name, attrs, self_closing: sc })))
    }
}

fn attr_value(s: &str) -> Rc<str> {
    if s.contains('&') {
        decode(s, true).into()
    } else {
        s.into()
    }
}
#[inline]
fn is_tag_end(c: u8) -> bool {
    c.is_ascii_whitespace() || c == b'>' || c == b'/'
}
#[inline]
fn memchr(set: &[u8], b: &[u8]) -> Option<usize> {
    if set.len() == 1 {
        let c = set[0];
        b.iter().position(|&x| x == c)
    } else {
        b.iter().position(|x| set.contains(x))
    }
}

fn parse_doctype(s: &str) -> Token {
    let s = s.trim_start();
    let e = s.find(|c: char| c.is_ascii_whitespace()).unwrap_or(s.len());
    let name = s[..e].to_ascii_lowercase();
    let mut r = s[e..].trim_start();
    fn quoted<'a>(r: &mut &'a str) -> Option<&'a str> {
        let t = r.trim_start();
        let q = t.chars().next().filter(|c| *c == '"' || *c == '\'')?;
        let e = t[1..].find(q).unwrap_or(t.len() - 1);
        let v = &t[1..1 + e];
        *r = t.get(e + 2..).unwrap_or("");
        Some(v)
    }
    let (mut public, mut system) = (None, None);
    let kw = r.get(..6).unwrap_or("").to_ascii_lowercase();
    if kw == "public" {
        r = &r[6..];
        public = quoted(&mut r).map(str::to_string);
        system = quoted(&mut r).map(str::to_string);
    } else if kw == "system" {
        r = &r[6..];
        system = quoted(&mut r).map(str::to_string);
    }
    let pl = public.as_deref().unwrap_or("").to_ascii_lowercase();
    let quirks = name != "html"
        || [
            "-//w3c//dtd html 3", "-//w3c//dtd html 4.0 transitional", "-//w3c//dtd html 4.0 frameset", "-//ietf//dtd html",
            "-//netscape", "-//microsoft", "-//softquad", "-//w3o//dtd", "html",
        ]
        .iter()
        .any(|p| pl.starts_with(p))
        || system.is_none() && (pl.starts_with("-//w3c//dtd html 4.01 transitional") || pl.starts_with("-//w3c//dtd html 4.01 frameset"));
    Token::Doctype { name, public, system, quirks }
}

/// Decodifica referências de caractere.
pub fn decode(s: &str, attr: bool) -> String {
    let Some(first) = s.find('&') else { return s.replace('\0', "") };
    let mut out = String::with_capacity(s.len());
    out.push_str(&s[..first]);
    let mut i = first;
    let b = s.as_bytes();
    while i < b.len() {
        if b[i] != b'&' {
            let e = s[i..].find('&').map_or(s.len(), |x| i + x);
            out.push_str(&s[i..e]);
            i = e;
            continue;
        }
        if b.get(i + 1) == Some(&b'#') {
            let hex = matches!(b.get(i + 2), Some(b'x' | b'X'));
            let ds = i + 2 + hex as usize;
            let mut e = ds;
            let mut v: u32 = 0;
            while e < b.len() && if hex { b[e].is_ascii_hexdigit() } else { b[e].is_ascii_digit() } {
                v = v.saturating_mul(if hex { 16 } else { 10 }).saturating_add((b[e] as char).to_digit(16).unwrap());
                e += 1;
            }
            if e > ds {
                const W: [u32; 32] = [
                    0x20AC, 0x81, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039, 0x0152, 0x8D, 0x017D,
                    0x8F, 0x90, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0x9D,
                    0x017E, 0x0178,
                ];
                let v = if (0x80..0xA0).contains(&v) { W[v as usize - 0x80] } else { v };
                out.push(if v == 0 { '\u{fffd}' } else { char::from_u32(v).unwrap_or('\u{fffd}') });
                i = e + (b.get(e) == Some(&b';')) as usize;
                continue;
            }
        } else {
            let mut e = i + 1;
            while e < b.len() && b[e].is_ascii_alphanumeric() && e - i < 34 {
                e += 1;
            }
            let look = |k: &str| ENTITIES.binary_search_by(|p| p.0.as_bytes().cmp(k.as_bytes())).ok().map(|x| ENTITIES[x].1);
            if e > i + 1 {
                if b.get(e) == Some(&b';') {
                    if let Some(v) = look(&s[i + 1..=e]) {
                        out.push_str(v);
                        i = e + 1;
                        continue;
                    }
                }
                // Sem `;`: prefixo mais longo da lista legada.
                let mut m = e;
                let mut hit = None;
                while m > i + 2 {
                    if let Some(v) = look(&s[i + 1..m]) {
                        hit = Some((v, m));
                        break;
                    }
                    m -= 1;
                }
                if let Some((v, m)) = hit {
                    let nx = b.get(m).copied().unwrap_or(b' ');
                    if !(attr && (nx == b'=' || nx.is_ascii_alphanumeric())) {
                        out.push_str(v);
                        i = m;
                        continue;
                    }
                }
            }
        }
        out.push('&');
        i += 1;
    }
    out
}
