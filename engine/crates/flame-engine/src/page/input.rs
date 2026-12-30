//! Entrada do usuário: ponteiro, roda, teclado, foco, seleção e edição.

use super::*;
use crate::js;

pub const SHIFT: u32 = 1;
pub const CTRL: u32 = 2;
pub const ALT: u32 = 4;
pub const META: u32 = 8;

#[derive(Default, Clone, Copy, PartialEq, Debug)]
enum Drag {
    #[default]
    None,
    Text,
    Control(NodeId),
    Range(NodeId),
}
#[derive(Default)]
pub struct Input {
    pub mouse: (f32, f32),
    pub hover: NodeId,
    active: NodeId,
    pub focus: NodeId,
    pub buttons: u32,
    pub caret_on: bool,
    pub blink: f64,
    drag: Drag,
    pub anchor: Option<(NodeId, u32)>,
    pub head: Option<(NodeId, u32)>,
    click: (f64, f32, f32, u32),
    cursor: String,
    link: String,
    pub refresh: Option<(f64, String)>,
    pub scanned: usize,
    pub late: Vec<(u8, Vec<u8>)>,
    pub late_text: Vec<String>,
    change_from: Option<String>,
    goal_x: Option<f32>,
}

impl Page {
    fn up(&self, mut n: NodeId, f: impl Fn(&Document, NodeId) -> bool) -> NodeId {
        while n != 0 && !(self.d.is_el(n) && f(&self.d, n)) {
            n = self.d.flat_parent(n);
        }
        n
    }
    pub fn link_of(&self, n: NodeId) -> NodeId {
        self.up(n, |d, n| (d.is(n, atom::A) || d.is(n, atom::AREA) || d.n(n).ns == Ns::Svg && d.n(n).name == atom::A) && d.has_attr(n, atom::HREF))
    }
    /// Elemento sob o ponto (coordenadas do viewport).
    pub fn at(&mut self, x: f32, y: f32) -> (NodeId, Option<(NodeId, u32)>) {
        match self.hit(x, y) {
            Some(h) => (h.id.n, h.text),
            None => (self.d.doc_el(), None),
        }
    }
    fn chain(&self, mut n: NodeId) -> Vec<NodeId> {
        let mut o = vec![];
        while n != 0 {
            if self.d.is_el(n) {
                o.push(n);
            }
            n = self.d.flat_parent(n);
        }
        o
    }
    fn set_state(&mut self, old: NodeId, new: NodeId, bit: u32) {
        let (a, b) = (self.chain(old), self.chain(new));
        for n in a.iter().filter(|n| !b.contains(n)) {
            self.d.m(*n).flags &= !bit;
            self.st.state_changed(&mut self.d, *n, bit);
        }
        for n in b.iter().filter(|n| !a.contains(n)) {
            self.d.m(*n).flags |= bit;
            self.st.state_changed(&mut self.d, *n, bit);
        }
    }
    pub fn mouse_move(&mut self, x: f32, y: f32, mods: u32) {
        self.inp.mouse = (x, y);
        let (n, text) = self.at(x, y);
        let old = self.inp.hover;
        if n != old {
            self.set_state(old, n, flag::HOVER);
            self.inp.hover = n;
        }
        js::hover(self, old, n, x, y, mods);
        js::mouse(self, n, "mousemove", x, y, 0, 0, mods);
        match self.inp.drag {
            Drag::Text => {
                if let Some(t) = text.filter(|t| t.0 != 0) {
                    if self.inp.head != Some(t) {
                        self.inp.head = Some(t);
                        self.selection_changed();
                    }
                }
            }
            Drag::Control(c) => {
                let p = self.control_at(c, x, y);
                self.d.ext(c).sel.1 = p;
                self.paint_dirty = true;
            }
            Drag::Range(c) => self.range_to(c, x),
            Drag::None => {}
        }
        self.cursor(n, text.is_some());
    }
    fn cursor(&mut self, n: NodeId, text: bool) {
        let c = self.d.style(n).map_or(atom::AUTO, |s| s.i.cursor);
        let l = self.link_of(n);
        let c = match c.s() {
            "auto" if l != 0 => "pointer".to_string(),
            "auto" if text => "text".into(),
            "auto" => "default".into(),
            c => c.split(',').next_back().unwrap_or("default").trim().to_string(),
        };
        if c != self.inp.cursor {
            self.inp.cursor = c.clone();
            self.ui.push(Ui::Cursor(c));
        }
        let u = if l != 0 { self.abs(self.d.attr(l, atom::HREF).unwrap_or("")) } else { String::new() };
        if u != self.inp.link {
            self.inp.link = u.clone();
            self.ui.push(Ui::Status(u));
        }
    }
    pub fn mouse_leave(&mut self) {
        let old = self.inp.hover;
        self.set_state(old, 0, flag::HOVER);
        self.inp.hover = 0;
        js::hover(self, old, 0, -1.0, -1.0, 0);
    }
    fn scrolls(&self, n: NodeId) -> bool {
        self.d.style(n).is_some_and(|s| matches!(s.b.oy, Overflow::Auto | Overflow::Scroll) || matches!(s.b.ox, Overflow::Auto | Overflow::Scroll))
    }
    pub fn wheel(&mut self, x: f32, y: f32, dx: f32, dy: f32, mods: u32) {
        self.inp.mouse = (x, y);
        let (n, _) = self.at(x, y);
        if !js::wheel(self, n, x, y, dx, dy, mods) {
            return;
        }
        let mut p = n;
        while p != 0 && p != self.d.doc_el() && p != self.d.body() {
            if self.d.is(p, atom::TEXTAREA) {
                if self.scroll_area(p, dy) {
                    return;
                }
            } else if self.scrolls(p) {
                let (sx, sy) = self.d.ext_ref(p).map_or((0.0, 0.0), |e| e.scroll);
                if self.scroll_el(p, sx + dx, sy + dy) {
                    return self.after_scroll();
                }
            }
            p = self.d.flat_parent(p);
        }
        if self.scrollable() {
            let (sx, sy) = self.scroll;
            self.scroll_to(sx + dx, sy + dy);
            self.after_scroll();
        }
    }
    fn after_scroll(&mut self) {
        let (x, y) = self.inp.mouse;
        let (n, _) = self.at(x, y);
        let old = self.inp.hover;
        if n != old {
            self.set_state(old, n, flag::HOVER);
            self.inp.hover = n;
        }
    }
    pub fn mouse_down(&mut self, x: f32, y: f32, button: u32, mods: u32) {
        self.mouse_move(x, y, mods);
        let (n, text) = self.at(x, y);
        self.inp.buttons |= 1 << button;
        let t = self.now();
        let c = &mut self.inp.click;
        let near = (c.1 - x).abs() < 4.0 && (c.2 - y).abs() < 4.0;
        *c = (t, x, y, if near && t - c.0 < 450.0 { c.3 + 1 } else { 1 });
        let count = c.3;
        self.set_state(self.inp.active, n, flag::ACTIVE);
        self.inp.active = n;
        let ok = js::mouse(self, n, "mousedown", x, y, button, count, mods);
        if button == 2 {
            return self.context_menu(n, x, y, mods);
        }
        if !ok || button != 0 || !self.d.connected(n) {
            return;
        }
        let f = self.up(n, focusable);
        if f != self.inp.focus {
            // Clicar fora tira o foco, exceto em rótulos do próprio campo.
            self.focus(f, false);
        }
        let ctl = self.up(n, |d, n| d.is_text_input(n) || d.is(n, atom::TEXTAREA));
        if ctl != 0 {
            let p = self.control_at(ctl, x, y);
            let v = self.d.value(ctl);
            let s = match count {
                1 => (if mods & SHIFT != 0 { self.d.ext(ctl).sel.0 } else { p }, p),
                2 => word_at(&v, p as usize),
                _ => (0, v.len() as u32),
            };
            self.d.ext(ctl).sel = s;
            self.inp.drag = if count == 1 { Drag::Control(ctl) } else { Drag::None };
            self.inp.anchor = None;
            self.selection_changed();
            self.wake_caret();
            return;
        }
        if self.d.is(n, atom::INPUT) && self.d.input_type(n).eq_ignore_ascii_case("range") {
            self.inp.drag = Drag::Range(n);
            return self.range_to(n, x);
        }
        if self.d.is(n, atom::SELECT) && !self.d.has_attr(n, atom::MULTIPLE) && !self.d.disabled(n) {
            return self.open_select(n);
        }
        let nosel = self.d.style(n).is_some_and(|s| s.i.no_select);
        match text.filter(|t| t.0 != 0 && !nosel) {
            Some(t) => {
                let s = self.d.data(t.0).to_string();
                match count {
                    1 => {
                        if mods & SHIFT == 0 || self.inp.anchor.is_none() {
                            self.inp.anchor = Some(t);
                        }
                        self.inp.head = Some(t);
                        self.inp.drag = Drag::Text;
                    }
                    2 => {
                        let w = word_at(&s, t.1 as usize);
                        self.inp.anchor = Some((t.0, w.0));
                        self.inp.head = Some((t.0, w.1));
                    }
                    _ => {
                        self.inp.anchor = Some((t.0, 0));
                        self.inp.head = Some((t.0, s.len() as u32));
                    }
                }
            }
            None => {
                self.inp.anchor = None;
                self.inp.head = None;
                self.inp.drag = Drag::Text;
            }
        }
        self.selection_changed();
    }
    pub fn mouse_up(&mut self, x: f32, y: f32, button: u32, mods: u32) {
        let (n, _) = self.at(x, y);
        self.inp.buttons &= !(1 << button);
        let count = self.inp.click.3;
        if let Drag::Range(c) = self.inp.drag {
            js::fire(self, c, "change", true, false);
        }
        self.inp.drag = Drag::None;
        let a = self.inp.active;
        self.set_state(a, 0, flag::ACTIVE);
        self.inp.active = 0;
        js::mouse(self, n, "mouseup", x, y, button, count, mods);
        // O clique vai ao ancestral comum de onde desceu e onde subiu.
        let ca = self.chain(a);
        let t = self.chain(n).into_iter().find(|n| ca.contains(n)).unwrap_or(0);
        if t == 0 || !self.d.connected(t) {
            return;
        }
        if button == 1 {
            js::mouse(self, t, "auxclick", x, y, button, count, mods);
            let l = self.link_of(t);
            if l != 0 {
                let u = self.abs(self.d.attr(l, atom::HREF).unwrap_or(""));
                self.ui.push(Ui::Open(u));
            }
            return;
        }
        if button != 0 {
            return;
        }
        self.click(t, x, y, count, mods, true);
        if count == 2 {
            js::mouse(self, t, "dblclick", x, y, button, count, mods);
        }
    }
    /// Ativação completa: pré-ativação de controles, evento e ação padrão.
    pub fn click(&mut self, t: NodeId, x: f32, y: f32, count: u32, mods: u32, user: bool) {
        let ctl = self.up(t, |d, n| {
            matches!(d.n(n).name, atom::INPUT | atom::BUTTON | atom::SELECT | atom::TEXTAREA | atom::LABEL | atom::SUMMARY | atom::OPTION)
                || matches!(d.n(n).name, atom::A | atom::AREA) && d.has_attr(n, atom::HREF)
        });
        if ctl != 0 && self.d.disabled(ctl) {
            return;
        }
        let ty = if self.d.is(ctl, atom::INPUT) { self.d.input_type(ctl).to_ascii_lowercase() } else { String::new() };
        // Checkbox/radio mudam antes do evento e voltam se cancelado.
        let mut undo: Vec<(NodeId, Option<bool>)> = vec![];
        if ty == "checkbox" {
            let c = self.d.checked(ctl);
            undo.push((ctl, Some(c)));
            self.check(ctl, !c);
        } else if ty == "radio" {
            for r in self.radio_group(ctl) {
                undo.push((r, Some(self.d.checked(r))));
            }
            self.check(ctl, true);
        }
        let was = undo.iter().find(|u| u.0 == ctl).and_then(|u| u.1).unwrap_or(false);
        let ok = js::mouse_ex(self, t, "click", x, y, 0, count, mods, user);
        if !ok {
            for (n, c) in undo {
                self.d.ext(n).checked = c;
                self.st.state_changed(&mut self.d, n, js::CHECKED);
            }
            self.paint_dirty = true;
            return;
        }
        if ctl == 0 || !self.d.connected(ctl) && ty != "submit" {
            return;
        }
        match self.d.n(ctl).name {
            atom::INPUT => match ty.as_str() {
                "checkbox" | "radio" => {
                    if ty == "checkbox" || !was {
                        js::fire(self, ctl, "input", true, false);
                        js::fire(self, ctl, "change", true, false);
                    }
                }
                "submit" | "image" => self.submit_from(ctl),
                "reset" => self.reset_from(ctl),
                _ => {}
            },
            atom::BUTTON => match self.d.attr(ctl, atom::TYPE).unwrap_or("submit").to_ascii_lowercase().as_str() {
                "button" => self.popover_target(ctl),
                "reset" => self.reset_from(ctl),
                _ => {
                    self.popover_target(ctl);
                    self.submit_from(ctl)
                }
            },
            atom::LABEL => {
                let f = self.label_target(ctl);
                if f != 0 && f != t && !self.d.contains(f, t) {
                    if focusable(&self.d, f) {
                        self.focus(f, false);
                    }
                    self.click(f, x, y, count, mods, user);
                }
            }
            atom::SUMMARY => {
                let p = self.d.n(ctl).parent;
                if self.d.is(p, atom::DETAILS) {
                    let open = self.d.has_attr(p, atom::OPEN);
                    let old = self.d.set_attr(p, atom::OPEN, if open { None } else { Some("") });
                    self.attr_changed(p, atom::OPEN, old.as_deref());
                    js::later(self, p, "toggle");
                }
            }
            atom::A | atom::AREA => {
                let l = self.link_of(t);
                self.follow(l, mods);
            }
            _ => {}
        }
    }
    fn popover_target(&mut self, b: NodeId) {
        if let Some(i) = self.d.attr(b, Atom::new("popovertarget")).map(Atom::new) {
            let t = self.d.by_id(i);
            if t != 0 {
                let a = self.d.attr(b, Atom::new("popovertargetaction")).unwrap_or("toggle").to_string();
                js::popover(self, t, &a);
            }
        }
    }
    pub fn follow(&mut self, l: NodeId, mods: u32) {
        let Some(h) = self.d.attr(l, atom::HREF).map(|h| h.trim().to_string()) else { return };
        if let Some(j) = h.get(..11).filter(|p| p.eq_ignore_ascii_case("javascript:")).map(|_| h[11..].to_string()) {
            let j = String::from_utf8_lossy(&crate::url::percent_decode(&j)).into_owned();
            js::eval_url(self, &j);
            return;
        }
        let u = self.abs(&h);
        if u.is_empty() {
            return;
        }
        if self.d.has_attr(l, atom::DOWNLOAD) {
            return self.ui.push(Ui::Download(u));
        }
        let target = self.d.attr(l, atom::TARGET).unwrap_or("").to_ascii_lowercase();
        if mods & CTRL != 0 || target == "_blank" || !target.is_empty() && !target.starts_with('_') {
            return self.ui.push(Ui::Open(u));
        }
        self.go(&u, false);
    }
    /// Navega; mudanças só de fragmento ficam na página.
    pub fn go(&mut self, u: &str, replace: bool) {
        let Some(n) = Url::parse(u, Some(&self.base)) else { return };
        if n.scheme == "javascript" {
            return;
        }
        if n.frag.is_some() && n.no_frag() == self.url.no_frag() {
            let old = self.url.to_string();
            self.url = n;
            let s = self.url.to_string();
            if old != s {
                self.ui.push(Ui::History(s, replace));
                js::hash_changed(self, &old);
            }
            self.goto_frag();
            return;
        }
        self.ui.push(Ui::Navigate(Submit { url: n.to_string(), method: "GET".into(), body: vec![], ctype: String::new(), replace }));
    }
    fn context_menu(&mut self, n: NodeId, x: f32, y: f32, mods: u32) {
        if !js::mouse(self, n, "contextmenu", x, y, 2, 0, mods) {
            return;
        }
        let l = self.link_of(n);
        let link = if l != 0 { self.abs(self.d.attr(l, atom::HREF).unwrap_or("")) } else { String::new() };
        let image = self.im.source(n).map(|u| u.to_string()).unwrap_or_default();
        let edit = self.up(n, |d, n| d.is_text_input(n) || d.is(n, atom::TEXTAREA)) != 0;
        let text = self.selected_text();
        self.ui.push(Ui::Menu { x, y, link, image, text, edit });
    }

    // ---- foco ----

    pub fn focus(&mut self, n: NodeId, key: bool) {
        let old = self.inp.focus;
        if n == old {
            return;
        }
        if old != 0 && self.d.connected(old) {
            self.commit_change(old);
        }
        self.inp.focus = n;
        self.set_state(old, n, flag::FOCUS_WITHIN);
        for (x, on) in [(old, false), (n, true)] {
            if x == 0 {
                continue;
            }
            let vis = on && (key || self.d.is_text_input(x) || self.d.is(x, atom::TEXTAREA));
            let f = &mut self.d.m(x).flags;
            *f &= !(flag::FOCUS | flag::FOCUS_VISIBLE);
            if on {
                *f |= flag::FOCUS | if vis { flag::FOCUS_VISIBLE } else { 0 };
            }
            self.st.state_changed(&mut self.d, x, flag::FOCUS);
            self.st.state_changed(&mut self.d, x, flag::FOCUS_VISIBLE);
        }
        self.paint_dirty = true;
        let edit = self.editing();
        self.inp.change_from = edit.then(|| self.d.value(n));
        self.wake_caret();
        self.ui.push(Ui::Focus(edit));
        js::focus_moved(self, old, n);
    }
    pub fn editing(&self) -> bool {
        let n = self.inp.focus;
        n != 0 && (self.d.is_text_input(n) || self.d.is(n, atom::TEXTAREA))
    }
    fn wake_caret(&mut self) {
        self.inp.caret_on = true;
        self.inp.blink = self.now() + 530.0;
    }
    /// Pisca o cursor; devolve quando acordar de novo.
    pub fn blink(&mut self) -> Option<f64> {
        if !self.editing() {
            return None;
        }
        let t = self.now();
        if t >= self.inp.blink {
            self.inp.caret_on = !self.inp.caret_on;
            self.inp.blink = t + 530.0;
            self.paint_dirty = true;
        }
        Some(self.inp.blink)
    }
    fn commit_change(&mut self, n: NodeId) {
        if let Some(v) = self.inp.change_from.take() {
            if self.d.value(n) != v {
                js::fire(self, n, "change", true, false);
            }
        }
    }
    fn tab(&mut self, back: bool) {
        let r = self.d.root;
        let mut l: Vec<(i32, NodeId)> = self
            .d
            .descendants(r)
            .filter(|n| focusable(&self.d, *n) && self.d.style(*n).is_some_and(|s| s.b.display != Display::None && s.i.vis == Vis::Visible))
            .map(|n| (self.d.attr(n, atom::TABINDEX).and_then(|t| t.trim().parse().ok()).unwrap_or(0), n))
            .filter(|x| x.0 >= 0)
            .collect();
        l.sort_by_key(|x| if x.0 == 0 { i32::MAX } else { x.0 });
        if l.is_empty() {
            return;
        }
        let i = l.iter().position(|x| x.1 == self.inp.focus);
        let i = match (i, back) {
            (Some(i), false) => (i + 1) % l.len(),
            (Some(i), true) => (i + l.len() - 1) % l.len(),
            (None, false) => 0,
            (None, true) => l.len() - 1,
        };
        let n = l[i].1;
        self.focus(n, true);
        if self.editing() {
            let e = self.d.value(n).len() as u32;
            self.d.ext(n).sel = (0, e);
        }
        self.into_view(n, false);
    }

    // ---- teclado ----

    /// `key` e `code` no vocabulário do DOM; `text` é o que seria digitado.
    pub fn key_down(&mut self, key: &str, code: &str, text: &str, mods: u32, repeat: bool) {
        let t = if self.inp.focus != 0 { self.inp.focus } else { let b = self.d.body(); if b != 0 { b } else { self.d.doc_el() } };
        let mut ok = js::key(self, t, "keydown", key, code, mods, repeat);
        let cmd = mods & (CTRL | META) != 0;
        if ok && !cmd && (!text.is_empty() || key == "Enter") {
            ok = js::key(self, t, "keypress", key, code, mods, repeat);
        }
        if !ok {
            return;
        }
        if key == "Tab" && !cmd {
            return self.tab(mods & SHIFT != 0);
        }
        if self.editing() && self.edit_key(self.inp.focus, key, text, mods) {
            return self.reveal_caret();
        }
        let ed = self.editable(self.inp.focus);
        if ed && !cmd && self.edit_rich(key, text) {
            return;
        }
        let f = self.inp.focus;
        if f != 0 && !cmd {
            let btn = matches!(self.d.n(f).name, atom::BUTTON | atom::SUMMARY) || self.d.is(f, atom::INPUT);
            if key == "Enter" && (btn || self.link_of(f) == f) || key == " " && btn {
                return self.click(f, 0.0, 0.0, 0, mods, true);
            }
            if self.d.is(f, atom::SELECT) && matches!(key, "ArrowDown" | "ArrowUp" | "Enter" | " ") {
                return self.open_select(f);
            }
        }
        if cmd {
            match key.to_ascii_lowercase().as_str() {
                "c" => {
                    let s = self.selected_text();
                    if !s.is_empty() {
                        self.ui.push(Ui::Copy(s));
                    }
                }
                "a" => self.select_all(),
                "home" => self.scroll_to(0.0, 0.0),
                "end" => self.scroll_to(0.0, 1e9),
                _ => {}
            }
            return;
        }
        let (sx, sy) = self.scroll;
        let page = self.vh * 0.9;
        let d = match key {
            "ArrowDown" => (0.0, 40.0),
            "ArrowUp" => (0.0, -40.0),
            "ArrowRight" => (40.0, 0.0),
            "ArrowLeft" => (-40.0, 0.0),
            "PageDown" => (0.0, page),
            "PageUp" => (0.0, -page),
            " " => (0.0, if mods & SHIFT != 0 { -page } else { page }),
            "Home" => (0.0, -1e9),
            "End" => (0.0, 1e9),
            _ => return,
        };
        // Rola o contêiner sob o mouse se a página em si não rola.
        if self.doc_size().1 <= self.vh + 1.0 || !self.scrollable() {
            let mut p = self.inp.hover;
            while p != 0 {
                if self.scrolls(p) {
                    let s = self.d.ext_ref(p).map_or((0.0, 0.0), |e| e.scroll);
                    if self.scroll_el(p, s.0 + d.0, s.1 + d.1) {
                        return;
                    }
                }
                p = self.d.flat_parent(p);
            }
        }
        if self.scrollable() {
            self.scroll_to(sx + d.0, sy + d.1);
        }
    }
    pub fn key_up(&mut self, key: &str, code: &str, mods: u32) {
        let t = if self.inp.focus != 0 { self.inp.focus } else { let b = self.d.body(); if b != 0 { b } else { self.d.doc_el() } };
        js::key(self, t, "keyup", key, code, mods, false);
    }
    pub fn editable(&self, n: NodeId) -> bool {
        n != 0 && self.up(n, |d, n| d.attr(n, atom::CONTENTEDITABLE).is_some_and(|v| !v.eq_ignore_ascii_case("false"))) != 0
    }
    /// Edição mínima em `contenteditable`: texto no nó sob o cursor.
    fn edit_rich(&mut self, key: &str, text: &str) -> bool {
        let f = self.inp.focus;
        let ins = match key {
            "Backspace" => "",
            "Enter" => "\n",
            _ if !text.is_empty() => text,
            _ => return false,
        };
        let ty = if key == "Backspace" { "deleteContentBackward" } else if key == "Enter" { "insertParagraph" } else { "insertText" };
        if !js::input(self, f, "beforeinput", ins, ty) {
            return true;
        }
        let (n, at) = match self.inp.head.filter(|h| self.d.connected(h.0) && self.d.contains(f, h.0)) {
            Some(h) => h,
            None => {
                let last = self.d.descendants(f).filter(|n| self.d.n(*n).kind == Kind::Text).last();
                let n = match last {
                    Some(n) => n,
                    None => {
                        let t = self.d.text(String::new());
                        self.d.append(f, t);
                        t
                    }
                };
                (n, self.d.data(n).len() as u32)
            }
        };
        let mut s = self.d.data(n).to_string();
        let mut at = (at as usize).min(s.len());
        if key == "Backspace" {
            if let Some(c) = s[..at].chars().next_back() {
                at -= c.len_utf8();
                s.remove(at);
            }
        } else {
            s.insert_str(at, ins);
            at += ins.len();
        }
        self.d.set_text(n, s);
        self.inp.head = Some((n, at as u32));
        self.inp.anchor = self.inp.head;
        js::input(self, f, "input", ins, ty);
        true
    }
    pub fn set_value(&mut self, n: NodeId, v: String) {
        let e = v.len() as u32;
        let x = self.d.ext(n);
        x.value = Some(v);
        x.sel = (e, e);
        self.st.state_changed(&mut self.d, n, js::VALUE);
        self.paint_dirty = true;
        if self.d.is(n, atom::INPUT) && matches!(self.d.input_type(n).to_ascii_lowercase().as_str(), "submit" | "button" | "reset") {
            self.d.dirty_layout(n);
        }
    }
    fn replace(&mut self, n: NodeId, a: usize, b: usize, s: &str, ty: &str) {
        if self.d.has_attr(n, atom::READONLY) || self.d.disabled(n) {
            return;
        }
        if !js::input(self, n, "beforeinput", s, ty) {
            return;
        }
        let mut v = self.d.value(n);
        let (a, b) = (a.min(v.len()), b.min(v.len()));
        if !v.is_char_boundary(a) || !v.is_char_boundary(b) {
            return;
        }
        let area = self.d.is(n, atom::TEXTAREA);
        let mut s = if area { s.replace("\r\n", "\n") } else { s.replace(['\n', '\r'], " ") };
        if let Some(m) = self.d.attr(n, atom::MAXLENGTH).and_then(|m| m.parse::<usize>().ok()) {
            let left = m.saturating_sub(v.chars().count() - v[a..b].chars().count());
            s = s.chars().take(left).collect();
        }
        v.replace_range(a..b, &s);
        let e = (a + s.len()) as u32;
        self.set_value(n, v);
        self.d.ext(n).sel = (e, e);
        js::input(self, n, "input", &s, ty);
    }
    pub fn paste(&mut self, s: &str) {
        let n = self.inp.focus;
        if !js::paste(self, n, s) {
            return;
        }
        if self.editing() {
            let (a, b) = self.d.ext(n).sel;
            self.replace(n, a.min(b) as usize, a.max(b) as usize, s, "insertFromPaste");
            self.reveal_caret();
        } else if self.editable(n) {
            self.edit_rich("", s);
        }
    }
    fn edit_key(&mut self, n: NodeId, key: &str, text: &str, mods: u32) -> bool {
        let v = self.d.value(n);
        let (a, b) = self.d.ext(n).sel;
        let (a, b) = ((a as usize).min(v.len()), (b as usize).min(v.len()));
        let (lo, hi) = (a.min(b), a.max(b));
        let area = self.d.is(n, atom::TEXTAREA);
        let shift = mods & SHIFT != 0;
        let ctrl = mods & CTRL != 0;
        self.wake_caret();
        if !matches!(key, "ArrowUp" | "ArrowDown") {
            self.inp.goal_x = None;
        }
        let prev = |p: usize| v[..p].char_indices().next_back().map_or(0, |c| c.0);
        let next = |p: usize| v[p..].chars().next().map_or(p, |c| p + c.len_utf8());
        let wprev = |p: usize| {
            let t = v[..p].trim_end_matches(|c: char| !c.is_alphanumeric());
            t.rfind(|c: char| !c.is_alphanumeric()).map_or(0, |i| next(i))
        };
        let wnext = |p: usize| {
            let r = &v[p..];
            let i = r.find(|c: char| c.is_alphanumeric()).unwrap_or(r.len());
            p + i + r[i..].find(|c: char| !c.is_alphanumeric()).unwrap_or(r.len() - i)
        };
        let mv = |me: &mut Self, p: usize| {
            me.d.ext(n).sel = (if shift { a as u32 } else { p as u32 }, p as u32);
            me.paint_dirty = true;
            true
        };
        match key {
            "Backspace" => {
                let s = if lo < hi { lo } else if ctrl { wprev(lo) } else { prev(lo) };
                if s < hi {
                    self.replace(n, s, hi, "", if ctrl { "deleteWordBackward" } else { "deleteContentBackward" });
                }
                true
            }
            "Delete" => {
                let e = if lo < hi { hi } else if ctrl { wnext(hi) } else { next(hi) };
                if lo < e {
                    self.replace(n, lo, e, "", "deleteContentForward");
                }
                true
            }
            "ArrowLeft" => {
                let p = if lo < hi && !shift { lo } else if ctrl { wprev(b) } else { prev(b) };
                mv(self, p)
            }
            "ArrowRight" => {
                let p = if lo < hi && !shift { hi } else if ctrl { wnext(b) } else { next(b) };
                mv(self, p)
            }
            "Home" | "End" | "ArrowUp" | "ArrowDown" if area => {
                let l = self.area_lines(n);
                let i = l.iter().rposition(|x| x.0 <= b).unwrap_or(0);
                let p = match key {
                    "Home" if ctrl => 0,
                    "End" if ctrl => v.len(),
                    "Home" => l[i].0,
                    "End" => l[i].1,
                    _ => {
                        let j = if key == "ArrowUp" { i.checked_sub(1) } else { Some(i + 1).filter(|j| *j < l.len()) };
                        match j {
                            None => if key == "ArrowUp" { 0 } else { v.len() },
                            Some(j) => {
                                let k = self.control_font(n);
                                let gx = self.inp.goal_x.unwrap_or_else(|| paint::text_w(&mut self.f, k, &v[l[i].0..b]));
                                self.inp.goal_x = Some(gx);
                                l[j].0 + nearest(&mut self.f, k, &v[l[j].0..l[j].1], gx)
                            }
                        }
                    }
                };
                mv(self, p)
            }
            "Home" => mv(self, 0),
            "End" => mv(self, v.len()),
            "Enter" if area => {
                self.replace(n, lo, hi, "\n", "insertLineBreak");
                true
            }
            "Enter" => {
                self.commit_change(n);
                self.inp.change_from = Some(self.d.value(n));
                self.implicit_submit(n);
                true
            }
            "ArrowUp" | "ArrowDown" if self.d.input_type(n).eq_ignore_ascii_case("number") => {
                let g = |a, d: f64| self.d.attr(n, a).and_then(|v| v.parse::<f64>().ok()).unwrap_or(d);
                let s = g(atom::STEP, 1.0);
                let x = v.parse::<f64>().unwrap_or(0.0) + if key == "ArrowUp" { s } else { -s };
                let x = x.max(g(atom::MIN, f64::NEG_INFINITY)).min(g(atom::MAX, f64::INFINITY));
                self.set_value(n, format!("{x}"));
                js::fire(self, n, "input", true, false);
                true
            }
            "ArrowUp" | "ArrowDown" => true,
            _ if ctrl => match key.to_ascii_lowercase().as_str() {
                "a" => {
                    self.d.ext(n).sel = (0, v.len() as u32);
                    self.paint_dirty = true;
                    true
                }
                "c" | "x" => {
                    if lo < hi && !self.d.input_type(n).eq_ignore_ascii_case("password") {
                        self.ui.push(Ui::Copy(v[lo..hi].to_string()));
                        if key.eq_ignore_ascii_case("x") {
                            self.replace(n, lo, hi, "", "deleteByCut");
                        }
                    }
                    true
                }
                _ => false,
            },
            _ if !text.is_empty() && mods & META == 0 => {
                self.replace(n, lo, hi, text, "insertText");
                true
            }
            _ => false,
        }
    }
    fn control_font(&mut self, n: NodeId) -> u32 {
        let s = self.d.style(n).cloned().unwrap_or_else(Style::initial);
        self.f.of(&s)
    }
    /// Área de conteúdo do controle em coordenadas do documento.
    fn control_box(&mut self, n: NodeId) -> Option<[f32; 4]> {
        let r = *self.rects(n).first()?;
        let f = self.frag(n)?;
        Some([r[0] + f.bp[3], r[1] + f.bp[0], r[2] - f.bp[1], r[3] - f.bp[2]])
    }
    fn area_lines(&mut self, n: NodeId) -> Vec<(usize, usize)> {
        self.layout();
        let k = self.control_font(n);
        let v = self.d.value(n);
        let w = self.control_box(n).map_or(100.0, |b| b[2] - b[0]);
        let wrap = self.d.style(n).is_none_or(|s| !s.i.nowrap);
        paint::control_lines(&mut self.f, k, &v, w, wrap)
    }
    fn line_h(&mut self, n: NodeId) -> f32 {
        let k = self.control_font(n);
        let (a, d, _) = self.f.metrics(k);
        self.d.style(n).map_or(a + d, |s| if s.i.lh == LineHeight::Normal { a + d } else { s.line_height() })
    }
    fn control_at(&mut self, n: NodeId, x: f32, y: f32) -> u32 {
        self.layout();
        let Some(b) = self.control_box(n) else { return 0 };
        let k = self.control_font(n);
        let v = self.d.value(n);
        let (sx, sy) = self.d.ext_ref(n).map_or((0.0, 0.0), |e| e.scroll);
        let (x, y) = (x + self.scroll.0 - b[0] + sx, y + self.scroll.1 - b[1] + sy);
        if self.d.is(n, atom::TEXTAREA) {
            let l = self.area_lines(n);
            let h = self.line_h(n);
            let i = ((y / h).max(0.0) as usize).min(l.len() - 1);
            return (l[i].0 + nearest(&mut self.f, k, &v[l[i].0..l[i].1], x)) as u32;
        }
        if self.d.input_type(n).eq_ignore_ascii_case("password") {
            let w = paint::text_w(&mut self.f, k, "•").max(1.0);
            let c = (x / w).round().max(0.0) as usize;
            return v.char_indices().nth(c).map_or(v.len(), |c| c.0) as u32;
        }
        nearest(&mut self.f, k, &v, x) as u32
    }
    fn scroll_area(&mut self, n: NodeId, dy: f32) -> bool {
        let Some(b) = self.control_box(n) else { return false };
        let max = (self.area_lines(n).len() as f32 * self.line_h(n) - (b[3] - b[1])).max(0.0);
        let s = &mut self.d.ext(n).scroll;
        let y = (s.1 + dy).clamp(0.0, max).round();
        let ch = y != s.1;
        s.1 = y;
        self.paint_dirty |= ch;
        ch
    }
    /// Mantém o cursor de texto visível dentro do controle.
    fn reveal_caret(&mut self) {
        let n = self.inp.focus;
        if !self.editing() {
            return;
        }
        let Some(b) = self.control_box(n) else { return };
        let k = self.control_font(n);
        let v = self.d.value(n);
        let at = (self.d.ext(n).sel.1 as usize).min(v.len());
        let (w, h) = (b[2] - b[0], b[3] - b[1]);
        if self.d.is(n, atom::TEXTAREA) {
            let l = self.area_lines(n);
            let i = l.iter().rposition(|x| x.0 <= at).unwrap_or(0) as f32;
            let lh = self.line_h(n);
            let s = &mut self.d.ext(n).scroll;
            s.1 = s.1.min(i * lh).max((i + 1.0) * lh - h).max(0.0).round();
        } else {
            let t = if self.d.input_type(n).eq_ignore_ascii_case("password") { "•".repeat(v[..at].chars().count()) } else { v[..at].to_string() };
            let x = paint::text_w(&mut self.f, k, &t);
            let s = &mut self.d.ext(n).scroll;
            s.0 = s.0.min(x).max(x + 2.0 - w).max(0.0).round();
        }
        self.paint_dirty = true;
        self.into_view(n, false);
    }
    fn range_to(&mut self, n: NodeId, x: f32) {
        let Some(b) = self.control_box(n) else { return };
        let g = |a, d: f64| self.d.attr(n, a).and_then(|v| v.parse::<f64>().ok()).unwrap_or(d);
        let (mn, mx, st) = (g(atom::MIN, 0.0), g(atom::MAX, 100.0), g(atom::STEP, 1.0));
        let t = ((x + self.scroll.0 - b[0] - 8.0) / (b[2] - b[0] - 16.0).max(1.0)).clamp(0.0, 1.0) as f64;
        let mut v = mn + (mx - mn) * t;
        if st > 0.0 {
            v = mn + ((v - mn) / st).round() * st;
        }
        let v = format!("{}", (v * 1e6).round() / 1e6);
        if self.d.value(n) != v {
            self.set_value(n, v);
            js::fire(self, n, "input", true, false);
        }
    }
    fn open_select(&mut self, n: NodeId) {
        let Some(r) = self.rects(n).first().copied() else { return };
        let (sx, sy) = self.scroll;
        let cur = self.d.selected_option(n);
        let o = self.d.options(n);
        let items = o
            .iter()
            .map(|o| {
                let t = self.d.attr(*o, atom::LABEL).map(|s| s.to_string()).unwrap_or_else(|| self.d.text_content(*o));
                (t.split_whitespace().collect::<Vec<_>>().join(" "), self.d.disabled(*o))
            })
            .collect();
        let cur = o.iter().position(|x| *x == cur).map_or(-1, |i| i as i32);
        self.ui.push(Ui::Select { node: n, rect: [r[0] - sx, r[1] - sy, r[2] - sx, r[3] - sy], items, cur });
    }
    pub fn choose(&mut self, n: NodeId, i: usize) {
        if (n as usize) >= self.d.nodes.len() || !self.d.is(n, atom::SELECT) {
            return;
        }
        let o = self.d.options(n);
        let Some(&pick) = o.get(i) else { return };
        if self.d.selected_option(n) == pick {
            return;
        }
        self.select_option(n, pick);
        js::fire(self, n, "input", true, false);
        js::fire(self, n, "change", true, false);
    }
    pub fn select_option(&mut self, n: NodeId, pick: NodeId) {
        for x in self.d.options(n) {
            self.d.ext(x).selected = Some(x == pick);
        }
        self.d.dirty_layout(n);
        self.paint_dirty = true;
    }

    // ---- seleção de texto ----

    pub fn select_all(&mut self) {
        let b = self.d.body();
        let t: Vec<NodeId> = self.d.descendants(b).filter(|n| self.d.n(*n).kind == Kind::Text).collect();
        if let (Some(a), Some(z)) = (t.first(), t.last()) {
            self.inp.anchor = Some((*a, 0));
            self.inp.head = Some((*z, self.d.data(*z).len() as u32));
            self.selection_changed();
        }
    }
    pub fn selection_changed(&mut self) {
        self.sel.clear();
        if let (Some(a), Some(b)) = (self.inp.anchor, self.inp.head) {
            if a != b && self.d.connected(a.0) && self.d.connected(b.0) {
                let (s, e) = if a.0 == b.0 {
                    if a.1 <= b.1 { (a, b) } else { (b, a) }
                } else if self.before(a.0, b.0) {
                    (a, b)
                } else {
                    (b, a)
                };
                let mut n = s.0;
                let root = self.d.root;
                while n != 0 {
                    if self.d.n(n).kind == Kind::Text {
                        let len = self.d.data(n).len() as u32;
                        self.sel.insert(n, (if n == s.0 { s.1 } else { 0 }, if n == e.0 { e.1 } else { len }));
                    }
                    if n == e.0 {
                        break;
                    }
                    n = self.d.next_in(n, root);
                }
            }
        }
        self.paint_dirty = true;
        js::selection(self);
    }
    /// `a` vem antes de `b` na ordem do documento?
    pub fn before(&self, a: NodeId, b: NodeId) -> bool {
        let path = |mut n: NodeId| {
            let mut v = vec![];
            while n != 0 {
                v.push(n);
                n = self.d.n(n).parent;
            }
            v.reverse();
            v
        };
        let (p, q) = (path(a), path(b));
        let i = p.iter().zip(&q).take_while(|(x, y)| x == y).count();
        if i == p.len() {
            return true;
        }
        if i == q.len() || i == 0 {
            return false;
        }
        let mut n = p[i];
        while n != 0 {
            if n == q[i] {
                return true;
            }
            n = self.d.n(n).next;
        }
        false
    }
    pub fn selected_text(&self) -> String {
        if self.editing() {
            let n = self.inp.focus;
            let v = self.d.value(n);
            let (a, b) = self.d.ext_ref(n).map_or((0, 0), |e| e.sel);
            return v.get(a.min(b) as usize..(a.max(b) as usize).min(v.len())).unwrap_or("").to_string();
        }
        if self.sel.is_empty() {
            return String::new();
        }
        let mut o = String::new();
        let mut n = self.d.doc_el();
        let root = self.d.root;
        let mut nl = false;
        while n != 0 {
            if let Some(&(a, b)) = self.sel.get(&n) {
                let p = self.d.n(n).parent;
                if self.d.style(p).is_some_and(|s| s.b.display != Display::None) {
                    let s = self.d.data(n).get(a as usize..b as usize).unwrap_or("");
                    let pre = self.d.style(p).is_some_and(|s| s.i.collapse == Collapse::Preserve);
                    if nl && !o.is_empty() && !o.ends_with('\n') {
                        o.push('\n');
                    }
                    nl = false;
                    if pre {
                        o.push_str(s);
                    } else {
                        if s.starts_with(|c: char| c.is_ascii_whitespace()) && !o.ends_with([' ', '\n']) && !o.is_empty() {
                            o.push(' ');
                        }
                        let t = s.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
                        o.push_str(&t);
                        if !t.is_empty() && s.ends_with(|c: char| c.is_ascii_whitespace()) {
                            o.push(' ');
                        }
                    }
                }
            } else if self.d.is_el(n) && (self.d.is(n, atom::BR) || self.d.style(n).is_some_and(|s| layout::is_block(s.b.display) || s.b.display == Display::TableRow)) {
                nl = true;
            }
            n = self.d.next_in(n, root);
        }
        o.trim().to_string()
    }
    /// Procura texto na página; devolve quantas ocorrências há.
    pub fn find(&mut self, q: &str, back: bool) -> u32 {
        self.layout();
        let q = q.to_lowercase();
        self.sel.clear();
        self.paint_dirty = true;
        if q.is_empty() {
            return 0;
        }
        let r = self.d.root;
        let mut l = vec![];
        for n in self.d.descendants(r) {
            if self.d.n(n).kind != Kind::Text || !self.d.style(self.d.n(n).parent).is_some_and(|s| s.b.display != Display::None && s.i.vis == Vis::Visible) {
                continue;
            }
            let t = self.d.data(n);
            let low = t.to_lowercase();
            if low.len() == t.len() {
                l.extend(low.match_indices(&q).map(|m| (n, m.0 as u32)));
            }
        }
        if l.is_empty() {
            return 0;
        }
        let i = l.iter().position(|x| Some(*x) == self.inp.anchor);
        let i = match (i, back) {
            (Some(i), false) => (i + 1) % l.len(),
            (Some(i), true) => (i + l.len() - 1) % l.len(),
            _ => 0,
        };
        self.inp.anchor = Some(l[i]);
        self.inp.head = Some((l[i].0, l[i].1 + q.len() as u32));
        self.selection_changed();
        self.into_view(self.d.n(l[i].0).parent, false);
        l.len() as u32
    }
}
pub fn focusable(d: &Document, n: NodeId) -> bool {
    if d.disabled(n) {
        return false;
    }
    if d.has_attr(n, atom::TABINDEX) || d.attr(n, atom::CONTENTEDITABLE).is_some_and(|v| !v.eq_ignore_ascii_case("false")) {
        return true;
    }
    match d.n(n).name {
        atom::A | atom::AREA => d.has_attr(n, atom::HREF),
        atom::INPUT => !d.input_type(n).eq_ignore_ascii_case("hidden"),
        atom::BUTTON | atom::SELECT | atom::TEXTAREA | atom::IFRAME => d.n(n).ns == Ns::Html,
        atom::SUMMARY => true,
        _ => false,
    }
}
fn word_at(s: &str, p: usize) -> (u32, u32) {
    let p = p.min(s.len());
    let w = |c: char| c.is_alphanumeric() || c == '_';
    let a = s[..p].char_indices().rev().take_while(|c| w(c.1)).last().map_or(p, |c| c.0);
    let b = s[p..].char_indices().find(|c| !w(c.1)).map_or(s.len(), |c| p + c.0);
    (a as u32, b as u32)
}
/// Byte mais próximo de `x` em uma linha de texto.
fn nearest(f: &mut Fonts, k: u32, s: &str, x: f32) -> usize {
    let mut at = 0;
    let mut px = 0.0;
    for w in s.split_inclusive(' ') {
        let q = f.shape(k, w);
        if x < px + q.w {
            for g in q.glyphs.iter() {
                if x < px + g.x + g.adv / 2.0 {
                    return at + g.at as usize;
                }
            }
            let e = w.trim_end_matches(' ').len();
            return at + if e < w.len() { e } else { w.len() };
        }
        px += q.w;
        at += w.len();
    }
    s.len()
}
