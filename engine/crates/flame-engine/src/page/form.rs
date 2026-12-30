//! Formulários: grupos de rádio, rótulos, envio e reinício.

use super::*;
use crate::js;

#[derive(Clone, Debug)]
pub struct Submit {
    pub url: String,
    pub method: String,
    pub body: Vec<u8>,
    pub ctype: String,
    pub replace: bool,
}
fn enc(s: &str, o: &mut String) {
    for b in s.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => o.push(b as char),
            b' ' => o.push('+'),
            _ => o.push_str(&format!("%{b:02X}")),
        }
    }
}
impl Page {
    pub fn radio_group(&self, n: NodeId) -> Vec<NodeId> {
        let d = &self.d;
        let name = d.attr(n, atom::NAME).unwrap_or("");
        if name.is_empty() {
            return vec![n];
        }
        let f = d.form_of(n);
        d.descendants(d.tree_root(n))
            .filter(|x| d.is(*x, atom::INPUT) && d.input_type(*x).eq_ignore_ascii_case("radio") && d.attr(*x, atom::NAME) == Some(name) && d.form_of(*x) == f)
            .collect()
    }
    pub fn check(&mut self, n: NodeId, on: bool) {
        if on && self.d.input_type(n).eq_ignore_ascii_case("radio") {
            for r in self.radio_group(n) {
                if r != n {
                    self.d.ext(r).checked = Some(false);
                    self.st.state_changed(&mut self.d, r, js::CHECKED);
                }
            }
        }
        self.d.ext(n).checked = Some(on);
        self.st.state_changed(&mut self.d, n, js::CHECKED);
        self.paint_dirty = true;
    }
    pub fn label_target(&self, l: NodeId) -> NodeId {
        let d = &self.d;
        if let Some(f) = d.attr(l, atom::FOR) {
            return d.by_id(Atom::new(f));
        }
        d.descendants(l)
            .find(|n| matches!(d.n(*n).name, atom::INPUT | atom::SELECT | atom::TEXTAREA | atom::BUTTON) && !d.input_type(*n).eq_ignore_ascii_case("hidden"))
            .unwrap_or(0)
    }
    pub(super) fn implicit_submit(&mut self, n: NodeId) {
        let f = self.d.form_of(n);
        if f == 0 {
            return;
        }
        let r = self.d.root;
        let b = self.d.descendants(r).find(|x| self.is_submit(*x) && self.d.form_of(*x) == f).unwrap_or(0);
        if b != 0 {
            if !self.d.disabled(b) {
                self.click(b, 0.0, 0.0, 0, 0, true);
            }
        } else {
            self.submit(f, 0, true);
        }
    }
    fn is_submit(&self, n: NodeId) -> bool {
        let d = &self.d;
        d.is(n, atom::BUTTON) && !matches!(d.attr(n, atom::TYPE).unwrap_or("submit").to_ascii_lowercase().as_str(), "button" | "reset")
            || d.is(n, atom::INPUT) && matches!(d.input_type(n).to_ascii_lowercase().as_str(), "submit" | "image")
    }
    pub(super) fn submit_from(&mut self, b: NodeId) {
        let f = self.d.form_of(b);
        if f != 0 {
            self.submit(f, b, true);
        }
    }
    pub(super) fn reset_from(&mut self, b: NodeId) {
        let f = self.d.form_of(b);
        if f != 0 {
            self.reset(f);
        }
    }
    pub fn controls(&self, f: NodeId) -> Vec<NodeId> {
        let d = &self.d;
        d.descendants(d.tree_root(f))
            .filter(|n| matches!(d.n(*n).name, atom::INPUT | atom::SELECT | atom::TEXTAREA | atom::BUTTON | atom::OUTPUT | atom::FIELDSET) && d.form_of(*n) == f)
            .collect()
    }
    pub fn reset(&mut self, f: NodeId) {
        if !js::fire(self, f, "reset", true, true) {
            return;
        }
        for n in self.controls(f) {
            let opts = if self.d.is(n, atom::SELECT) { self.d.options(n) } else { vec![] };
            for o in opts {
                self.d.ext(o).selected = None;
            }
            let x = self.d.ext(n);
            x.value = None;
            x.checked = None;
            self.st.state_changed(&mut self.d, n, js::CHECKED);
            self.d.dirty_layout(n);
        }
        self.paint_dirty = true;
    }
    /// Pares nome/valor na ordem do documento.
    pub fn entries(&self, f: NodeId, by: NodeId) -> Vec<(String, String)> {
        let d = &self.d;
        let mut o = vec![];
        for n in self.controls(f) {
            let name = d.attr(n, atom::NAME).unwrap_or("").to_string();
            if d.disabled(n) {
                continue;
            }
            let ty = d.input_type(n).to_ascii_lowercase();
            match d.n(n).name {
                atom::BUTTON if n != by => {}
                atom::FIELDSET | atom::OUTPUT => {}
                atom::INPUT if ty == "image" => {
                    if n == by {
                        let p = if name.is_empty() { String::new() } else { format!("{name}.") };
                        o.push((format!("{p}x"), "0".into()));
                        o.push((format!("{p}y"), "0".into()));
                    }
                }
                _ if name.is_empty() => {}
                atom::INPUT if matches!(ty.as_str(), "submit" | "button" | "reset") && n != by => {}
                atom::INPUT if matches!(ty.as_str(), "checkbox" | "radio") => {
                    if d.checked(n) {
                        o.push((name, d.attr(n, atom::VALUE).unwrap_or("on").to_string()));
                    }
                }
                atom::SELECT => {
                    if d.has_attr(n, atom::MULTIPLE) {
                        for x in d.options(n) {
                            if d.option_selected(x) {
                                o.push((name.clone(), d.value(x)));
                            }
                        }
                    } else {
                        let x = d.selected_option(n);
                        if x != 0 {
                            o.push((name, d.value(x)));
                        }
                    }
                }
                _ => o.push((name, d.value(n))),
            }
        }
        o
    }
    fn invalid(&self, f: NodeId) -> NodeId {
        let d = &self.d;
        self.controls(f)
            .into_iter()
            .find(|n| {
                if d.disabled(*n) || !d.has_attr(*n, atom::REQUIRED) {
                    return false;
                }
                match d.input_type(*n).to_ascii_lowercase().as_str() {
                    "checkbox" => !d.checked(*n),
                    "radio" => !self.radio_group(*n).iter().any(|r| d.checked(*r)),
                    _ => d.value(*n).is_empty(),
                }
            })
            .unwrap_or(0)
    }
    /// `fire`: passa por validação e pelo evento `submit`.
    pub fn submit(&mut self, f: NodeId, by: NodeId, fire: bool) {
        if fire {
            if !self.d.has_attr(f, atom::NOVALIDATE) && !(by != 0 && self.d.has_attr(by, atom::FORMNOVALIDATE)) {
                let b = self.invalid(f);
                if b != 0 {
                    if js::fire(self, b, "invalid", false, true) {
                        self.focus(b, true);
                        self.into_view(b, false);
                    }
                    return;
                }
            }
            if !js::submit(self, f, by) {
                return;
            }
        }
        let d = &self.d;
        let g = |a: Atom, b: Atom| (if by != 0 { d.attr(by, a) } else { None }).or(d.attr(f, b)).unwrap_or("").to_string();
        let action = g(atom::FORMACTION, atom::ACTION);
        let method = g(atom::FORMMETHOD, atom::METHOD).to_ascii_uppercase();
        let enct = g(atom::FORMENCTYPE, atom::ENCTYPE).to_ascii_lowercase();
        let target = g(atom::FORMTARGET, atom::TARGET);
        if method == "DIALOG" {
            let p = self.up_dialog(f);
            if p != 0 {
                js::close_dialog(self, p);
            }
            return;
        }
        let u = if action.trim().is_empty() { self.url.to_string() } else { self.abs(&action) };
        let Some(mut u) = Url::parse(&u, None) else { return };
        let list = self.entries(f, by);
        let mut q = String::new();
        for (k, v) in &list {
            if !q.is_empty() {
                q.push('&');
            }
            enc(k, &mut q);
            q.push('=');
            enc(&v.replace("\r\n", "\n").replace('\n', "\r\n"), &mut q);
        }
        let s = if method == "POST" {
            let (body, ctype) = if enct == "multipart/form-data" {
                let b = format!("----FlameBoundary{:016x}", (self.now() * 1e6) as u64);
                let mut o = String::new();
                for (k, v) in &list {
                    o.push_str(&format!("--{b}\r\nContent-Disposition: form-data; name=\"{}\"\r\n\r\n{v}\r\n", k.replace('"', "%22")));
                }
                o.push_str(&format!("--{b}--\r\n"));
                (o.into_bytes(), format!("multipart/form-data; boundary={b}"))
            } else {
                (q.into_bytes(), "application/x-www-form-urlencoded".to_string())
            };
            Submit { url: u.to_string(), method, body, ctype, replace: false }
        } else {
            u.query = Some(q);
            u.frag = None;
            Submit { url: u.to_string(), method: "GET".into(), body: vec![], ctype: String::new(), replace: false }
        };
        if target.eq_ignore_ascii_case("_blank") && s.method == "GET" {
            self.ui.push(Ui::Open(s.url));
        } else {
            self.ui.push(Ui::Navigate(s));
        }
    }
    fn up_dialog(&self, mut n: NodeId) -> NodeId {
        while n != 0 && !self.d.is(n, atom::DIALOG) {
            n = self.d.n(n).parent;
        }
        n
    }
}
