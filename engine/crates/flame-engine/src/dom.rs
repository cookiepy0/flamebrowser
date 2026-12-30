//! DOM em arena: handles de 32 bits, `0` é nulo. O nó é compacto; o que só
//! alguns elementos têm (shadow root, estado de formulário, scroll) fica em
//! `ElemExt`, alocado sob demanda.

use crate::atom::{self, Atom, FxMap};
use crate::css::style::Style;
use std::rc::Rc;

pub type NodeId = u32;
pub const NIL: NodeId = 0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Kind {
    Free = 0,
    Element = 1,
    Text = 3,
    Comment = 8,
    Document = 9,
    Doctype = 10,
    Fragment = 11,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[repr(u8)]
pub enum Ns {
    #[default]
    Html = 0,
    Svg = 1,
    MathMl = 2,
    Other = 3,
}

pub mod flag {
    /// Estilo próprio inválido.
    pub const RESTYLE: u32 = 1;
    /// Algum descendente (árvore achatada) tem estilo inválido.
    pub const CHILD_RESTYLE: u32 = 2;
    /// Todo o subárvore precisa de novo casamento de seletores.
    pub const RESTYLE_TREE: u32 = 4;
    pub const CONNECTED: u32 = 8;
    pub const HOVER: u32 = 16;
    pub const ACTIVE: u32 = 32;
    pub const FOCUS: u32 = 64;
    pub const FOCUS_WITHIN: u32 = 128;
    pub const FOCUS_VISIBLE: u32 = 256;
    pub const SHADOW_ROOT: u32 = 512;
    /// `<script>` que já rodou (ou criado por innerHTML, que nunca roda).
    pub const SCRIPT_DONE: u32 = 1024;
    pub const PARSER_INSERTED: u32 = 2048;
    /// Custom element já definido.
    pub const CE_DEFINED: u32 = 4096;
    pub const CE_FAILED: u32 = 8192;
    /// O nó está em `Document::observed` (IntersectionObserver/ResizeObserver).
    pub const OBSERVED: u32 = 1 << 14;
    pub const TARGET: u32 = 1 << 15;
    /// Filhos diretos precisam ser recasados (posição entre irmãos mudou).
    pub const RESTYLE_KIDS: u32 = 1 << 16;
}

pub struct Node {
    pub parent: NodeId,
    pub first: NodeId,
    pub last: NodeId,
    pub prev: NodeId,
    pub next: NodeId,
    pub name: Atom,
    pub flags: u32,
    pub kind: Kind,
    pub ns: Ns,
    pub body: Body,
}

pub enum Body {
    None,
    Text(String),
    Elem(Box<Elem>),
}

#[derive(Default)]
pub struct Elem {
    pub attrs: Vec<(Atom, Rc<str>)>,
    pub classes: Vec<Atom>,
    pub id: Atom,
    pub style: Option<Rc<Style>>,
    pub before: Option<Rc<Style>>,
    pub after: Option<Rc<Style>>,
    /// Bloco `style=""` já dividido em declarações.
    pub inline: Option<Rc<crate::css::sheet::Block>>,
    pub ext: Option<Box<ElemExt>>,
}

#[derive(Default)]
pub struct ElemExt {
    pub shadow: NodeId,
    /// Para ShadowRoot é o host; para `<template>` é o fragmento de conteúdo.
    pub content: NodeId,
    pub value: Option<String>,
    pub checked: Option<bool>,
    pub selected: Option<bool>,
    pub sel: (u32, u32),
    pub scroll: (f32, f32),
    pub assigned: Vec<NodeId>,
    pub slot: NodeId,
    pub marker: Option<Rc<Style>>,
    pub placeholder: Option<Rc<Style>>,
}

#[derive(Clone)]
pub enum Mutation {
    Attr { target: NodeId, name: Atom, old: Option<Rc<str>> },
    Text { target: NodeId, old: String },
    Children { target: NodeId, added: Vec<NodeId>, removed: Vec<NodeId>, prev: NodeId, next: NodeId },
}

pub struct Document {
    pub nodes: Vec<Node>,
    free: Vec<NodeId>,
    pub root: NodeId,
    pub ids: FxMap<Atom, Vec<NodeId>>,
    pub quirks: bool,
    pub observing: bool,
    pub mutations: Vec<Mutation>,
    /// Elementos conectados desde a última coleta (scripts, img, link...).
    pub inserted: Vec<NodeId>,
    pub removed: Vec<NodeId>,
    pub track_ce: bool,
    /// Layout sujo por nó: o cache de fragmentos consulta e limpa.
    pub layout_dirty: Vec<NodeId>,
    /// Incrementado a cada mutação; coleções vivas do DOM usam como versão.
    pub version: u32,
    pub sheets_dirty: bool,
    pub shadow_roots: Vec<NodeId>,
    /// Regras dependem da posição entre irmãos (0/1/2, ver `Index::sib`).
    pub sib_all: u8,
}

impl Default for Document {
    fn default() -> Self {
        Self::new()
    }
}

impl Document {
    pub fn new() -> Self {
        let mut d = Self {
            nodes: Vec::with_capacity(1024),
            free: vec![],
            root: 1,
            ids: FxMap::default(),
            quirks: false,
            observing: false,
            mutations: vec![],
            inserted: vec![],
            removed: vec![],
            track_ce: false,
            layout_dirty: vec![],
            version: 1,
            sheets_dirty: true,
            shadow_roots: vec![],
            sib_all: 0,
        };
        d.push(Kind::Free, atom::EMPTY, Ns::Html, Body::None);
        d.root = d.push(Kind::Document, atom::EMPTY, Ns::Html, Body::None);
        d.nodes[1].flags = flag::CONNECTED;
        d
    }
    fn push(&mut self, kind: Kind, name: Atom, ns: Ns, body: Body) -> NodeId {
        let n = Node { parent: 0, first: 0, last: 0, prev: 0, next: 0, name, flags: flag::RESTYLE, kind, ns, body };
        if let Some(i) = self.free.pop() {
            self.nodes[i as usize] = n;
            return i;
        }
        self.nodes.push(n);
        (self.nodes.len() - 1) as NodeId
    }
    pub fn element(&mut self, name: Atom, ns: Ns) -> NodeId {
        let id = self.push(Kind::Element, name, ns, Body::Elem(Box::default()));
        if name == atom::TEMPLATE && ns == Ns::Html {
            let f = self.fragment();
            self.ext(id).content = f;
        }
        id
    }
    pub fn text(&mut self, s: String) -> NodeId {
        self.push(Kind::Text, atom::EMPTY, Ns::Html, Body::Text(s))
    }
    pub fn comment(&mut self, s: String) -> NodeId {
        self.push(Kind::Comment, atom::EMPTY, Ns::Html, Body::Text(s))
    }
    pub fn doctype(&mut self, name: Atom) -> NodeId {
        self.push(Kind::Doctype, name, Ns::Html, Body::None)
    }
    pub fn fragment(&mut self) -> NodeId {
        self.push(Kind::Fragment, atom::EMPTY, Ns::Html, Body::Elem(Box::default()))
    }
    #[inline]
    pub fn n(&self, id: NodeId) -> &Node {
        &self.nodes[id as usize]
    }
    #[inline]
    pub fn m(&mut self, id: NodeId) -> &mut Node {
        &mut self.nodes[id as usize]
    }
    #[inline]
    pub fn el(&self, id: NodeId) -> Option<&Elem> {
        match &self.nodes[id as usize].body {
            Body::Elem(e) => Some(e),
            _ => None,
        }
    }
    #[inline]
    pub fn el_mut(&mut self, id: NodeId) -> Option<&mut Elem> {
        match &mut self.nodes[id as usize].body {
            Body::Elem(e) => Some(e),
            _ => None,
        }
    }
    pub fn ext(&mut self, id: NodeId) -> &mut ElemExt {
        self.el_mut(id).expect("ext em não-elemento").ext.get_or_insert_with(Default::default)
    }
    pub fn ext_ref(&self, id: NodeId) -> Option<&ElemExt> {
        self.el(id)?.ext.as_deref()
    }
    #[inline]
    pub fn is_el(&self, id: NodeId) -> bool {
        self.nodes[id as usize].kind == Kind::Element
    }
    /// Elemento HTML com o nome dado.
    #[inline]
    pub fn is(&self, id: NodeId, name: Atom) -> bool {
        let n = &self.nodes[id as usize];
        n.kind == Kind::Element && n.name == name && n.ns == Ns::Html
    }
    #[inline]
    pub fn has(&self, id: NodeId, f: u32) -> bool {
        self.nodes[id as usize].flags & f != 0
    }
    pub fn connected(&self, id: NodeId) -> bool {
        self.has(id, flag::CONNECTED)
    }
    pub fn attr(&self, id: NodeId, name: Atom) -> Option<&str> {
        self.el(id)?.attrs.iter().find(|a| a.0 == name).map(|a| &*a.1)
    }
    pub fn has_attr(&self, id: NodeId, name: Atom) -> bool {
        self.attr(id, name).is_some()
    }
    pub fn data(&self, id: NodeId) -> &str {
        match &self.n(id).body {
            Body::Text(t) => t,
            _ => "",
        }
    }
    pub fn style(&self, id: NodeId) -> Option<&Rc<Style>> {
        self.el(id)?.style.as_ref()
    }
    pub fn shadow(&self, id: NodeId) -> NodeId {
        self.ext_ref(id).map_or(0, |e| e.shadow)
    }
    pub fn doc_el(&self) -> NodeId {
        self.children(self.root).find(|&c| self.is_el(c)).unwrap_or(0)
    }
    pub fn child_named(&self, p: NodeId, name: Atom) -> NodeId {
        self.children(p).find(|&c| self.is(c, name)).unwrap_or(0)
    }
    pub fn body(&self) -> NodeId {
        let h = self.doc_el();
        if h == 0 {
            return 0;
        }
        self.children(h).find(|&c| self.is(c, atom::BODY) || self.is(c, atom::FRAMESET)).unwrap_or(0)
    }
    pub fn children(&self, id: NodeId) -> Siblings<'_> {
        Siblings { d: self, cur: self.n(id).first }
    }
    pub fn next_el(&self, mut id: NodeId) -> NodeId {
        loop {
            id = self.n(id).next;
            if id == 0 || self.is_el(id) {
                return id;
            }
        }
    }
    pub fn prev_el(&self, mut id: NodeId) -> NodeId {
        loop {
            id = self.n(id).prev;
            if id == 0 || self.is_el(id) {
                return id;
            }
        }
    }
    /// Próximo nó em pré-ordem dentro de `top` (sem alocar pilha).
    #[inline]
    pub fn next_in(&self, id: NodeId, top: NodeId) -> NodeId {
        let n = self.n(id);
        if n.first != 0 {
            return n.first;
        }
        self.next_skip(id, top)
    }
    #[inline]
    pub fn next_skip(&self, mut id: NodeId, top: NodeId) -> NodeId {
        while id != top && id != 0 {
            let n = self.n(id);
            if n.next != 0 {
                return n.next;
            }
            id = n.parent;
        }
        0
    }
    pub fn descendants(&self, top: NodeId) -> Descendants<'_> {
        Descendants { d: self, cur: self.n(top).first, top }
    }
    pub fn contains(&self, a: NodeId, mut b: NodeId) -> bool {
        while b != 0 {
            if a == b {
                return true;
            }
            b = self.n(b).parent;
        }
        false
    }
    pub fn tree_root(&self, mut id: NodeId) -> NodeId {
        while self.n(id).parent != 0 {
            id = self.n(id).parent;
        }
        id
    }
    pub fn host_of(&self, shadow_root: NodeId) -> NodeId {
        if self.has(shadow_root, flag::SHADOW_ROOT) {
            self.ext_ref(shadow_root).map_or(0, |e| e.content)
        } else {
            0
        }
    }
    /// Pai na árvore achatada (atravessa shadow root e slots).
    pub fn flat_parent(&self, id: NodeId) -> NodeId {
        let p = self.n(id).parent;
        if p == 0 {
            return 0;
        }
        if self.has(p, flag::SHADOW_ROOT) {
            return self.host_of(p);
        }
        if self.shadow(p) != 0 {
            return self.shadow_children_slot(p, id);
        }
        p
    }
    fn shadow_children_slot(&self, host: NodeId, id: NodeId) -> NodeId {
        // Texto não tem ext: procura nos slots da shadow tree.
        if let Some(e) = self.ext_ref(id) {
            return e.slot;
        }
        let sh = self.shadow(host);
        self.descendants(sh)
            .find(|&s| self.is(s, atom::SLOT) && self.ext_ref(s).is_some_and(|e| e.assigned.contains(&id)))
            .unwrap_or(0)
    }
    /// Filhos na árvore achatada.
    pub fn flat_children(&self, id: NodeId) -> Vec<NodeId> {
        if let Some(x) = self.ext_ref(id) {
            if x.shadow != 0 {
                return self.children(x.shadow).collect();
            }
            if !x.assigned.is_empty() {
                return x.assigned.clone();
            }
        }
        self.children(id).collect()
    }
    /// Refaz a atribuição de slots do host.
    pub fn assign_slots(&mut self, host: NodeId) {
        let sh = self.shadow(host);
        if sh == 0 {
            return;
        }
        let slots: Vec<NodeId> = self.descendants(sh).filter(|&s| self.is(s, atom::SLOT)).collect();
        let kids: Vec<NodeId> = self.children(host).collect();
        for &k in &kids {
            if self.is_el(k) && self.ext_ref(k).is_some_and(|e| e.slot != 0) {
                self.ext(k).slot = 0;
            }
        }
        let mut done: Vec<Atom> = vec![];
        for s in slots {
            let name = Atom::new(self.attr(s, atom::NAME).unwrap_or(""));
            let list: Vec<NodeId> = if done.contains(&name) {
                vec![]
            } else {
                kids.iter()
                    .copied()
                    .filter(|&k| match self.n(k).kind {
                        Kind::Element => self.attr(k, atom::SLOT).unwrap_or("") == name.s(),
                        Kind::Text => name.is_empty(),
                        _ => false,
                    })
                    .collect()
            };
            done.push(name);
            for &k in &list {
                if self.is_el(k) {
                    self.ext(k).slot = s;
                }
            }
            if self.ext_ref(s).map_or(!list.is_empty(), |e| e.assigned != list) {
                self.ext(s).assigned = list;
                self.dirty_tree(s);
            }
        }
    }
    pub fn attach_shadow(&mut self, host: NodeId) -> NodeId {
        let r = self.fragment();
        self.m(r).flags |= flag::SHADOW_ROOT | (self.n(host).flags & flag::CONNECTED);
        self.ext(r).content = host;
        self.ext(host).shadow = r;
        self.shadow_roots.push(r);
        self.assign_slots(host);
        self.dirty_tree(host);
        r
    }

    // ---- invalidação ----

    /// Marca o estilo do nó; o caminho até a raiz ganha `CHILD_RESTYLE`.
    pub fn dirty_style(&mut self, id: NodeId) {
        self.mark(id, flag::RESTYLE);
    }
    pub fn dirty_tree(&mut self, id: NodeId) {
        self.mark(id, flag::RESTYLE | flag::RESTYLE_TREE);
        self.layout_dirty.push(id);
    }
    fn mark(&mut self, id: NodeId, f: u32) {
        self.m(id).flags |= f;
        let mut p = self.flat_parent(id);
        while p != 0 {
            let n = self.m(p);
            if n.flags & flag::CHILD_RESTYLE != 0 {
                break;
            }
            n.flags |= flag::CHILD_RESTYLE;
            p = self.flat_parent(p);
        }
    }
    pub fn dirty_layout(&mut self, id: NodeId) {
        if id != 0 {
            self.layout_dirty.push(id);
        }
    }

    // ---- mutação ----

    pub fn append(&mut self, parent: NodeId, child: NodeId) {
        self.insert(parent, child, 0)
    }

    /// Insere `child` antes de `before` (0 = no fim). Fragmentos são esvaziados.
    pub fn insert(&mut self, parent: NodeId, child: NodeId, before: NodeId) {
        if child == before || child == 0 {
            return;
        }
        if self.n(child).kind == Kind::Fragment {
            let kids: Vec<NodeId> = self.children(child).collect();
            for k in kids {
                self.insert(parent, k, before);
            }
            return;
        }
        if self.n(child).parent != 0 {
            self.remove(child);
        }
        let prev = if before != 0 { self.n(before).prev } else { self.n(parent).last };
        {
            let c = self.m(child);
            c.parent = parent;
            c.prev = prev;
            c.next = before;
        }
        if prev != 0 {
            self.m(prev).next = child
        } else {
            self.m(parent).first = child
        }
        if before != 0 {
            self.m(before).prev = child
        } else {
            self.m(parent).last = child
        }
        self.version = self.version.wrapping_add(1);
        if self.observing {
            match self.mutations.last_mut() {
                Some(Mutation::Children { target, added, removed, next, .. })
                    if *target == parent && removed.is_empty() && *next == before && added.last() == Some(&prev) =>
                {
                    added.push(child)
                }
                _ => self.mutations.push(Mutation::Children {
                    target: parent,
                    added: vec![child],
                    removed: vec![],
                    prev,
                    next: before,
                }),
            }
        }
        if self.shadow(parent) != 0 {
            self.assign_slots(parent);
        }
        if self.has(parent, flag::CONNECTED) {
            self.connect(child);
            // Seletores estruturais (:first-child, +, ~, :empty) dependem dos
            // irmãos; o Stylist diz se alguma regra os usa.
            self.dirty_tree(child);
            self.sibling_change(parent, child);
            let host = self.enclosing_host(parent);
            if host != 0 && !self.shadow_roots.is_empty() {
                self.maybe_slots(child, host);
            }
        }
    }
    fn maybe_slots(&mut self, child: NodeId, host: NodeId) {
        if self.is(child, atom::SLOT) || self.descendants(child).any(|c| self.is(c, atom::SLOT)) {
            self.assign_slots(host);
        }
    }
    fn enclosing_host(&self, id: NodeId) -> NodeId {
        if self.shadow_roots.is_empty() {
            return 0;
        }
        let r = self.tree_root(id);
        self.host_of(r)
    }
    fn sibling_change(&mut self, parent: NodeId, around: NodeId) {
        // Pai recasa a si próprio (:empty, :has) e irmãos adjacentes são
        // revisados pelo Stylist via RESTYLE.
        if self.is_el(parent) {
            self.dirty_style(parent);
        }
        if self.sib_all > 0 {
            self.dirty_style(parent);
            self.m(parent).flags |= flag::RESTYLE_KIDS;
            self.layout_dirty.push(parent);
            return;
        }
        let (p, n) = if around != 0 { (self.prev_el(around), self.next_el(around)) } else { (0, 0) };
        for s in [p, n] {
            if s != 0 {
                self.dirty_style(s);
            }
        }
        self.layout_dirty.push(parent);
    }
    fn connect(&mut self, top: NodeId) {
        let mut id = top;
        loop {
            self.m(id).flags |= flag::CONNECTED;
            if self.is_el(id) {
                let a = self.el(id).unwrap().id;
                if !a.is_empty() {
                    self.ids.entry(a).or_default().push(id);
                }
                let nm = self.n(id).name;
                if self.track_ce && (nm.s().contains('-') || self.has_attr(id, atom::IS))
                    || matches!(
                        nm,
                        atom::SCRIPT | atom::IMG | atom::LINK | atom::STYLE | atom::IFRAME | atom::VIDEO | atom::AUDIO | atom::INPUT
                            | atom::BASE | atom::META | atom::SOURCE | atom::BODY | atom::IMAGE | atom::OBJECT | atom::EMBED
                    )
                {
                    self.inserted.push(id);
                }
                let sh = self.shadow(id);
                if sh != 0 {
                    self.m(sh).flags |= flag::CONNECTED;
                    if self.n(sh).first != 0 {
                        let ks: Vec<NodeId> = self.children(sh).collect();
                        for k in ks {
                            self.connect(k);
                        }
                    }
                }
            }
            id = self.next_in(id, top);
            if id == 0 {
                break;
            }
        }
    }
    fn disconnect(&mut self, top: NodeId) {
        let mut id = top;
        loop {
            self.m(id).flags &= !(flag::CONNECTED | flag::HOVER | flag::ACTIVE | flag::FOCUS | flag::FOCUS_WITHIN);
            if self.is_el(id) {
                let e = self.el_mut(id).unwrap();
                e.style = None;
                e.before = None;
                e.after = None;
                let a = e.id;
                if !a.is_empty() {
                    if let Some(v) = self.ids.get_mut(&a) {
                        v.retain(|&x| x != id);
                    }
                }
                let nm = self.n(id).name;
                if matches!(nm, atom::STYLE | atom::LINK) {
                    self.sheets_dirty = true;
                }
                if self.track_ce && self.has(id, flag::CE_DEFINED) || matches!(nm, atom::IFRAME | atom::VIDEO | atom::AUDIO) {
                    self.removed.push(id);
                }
                let sh = self.shadow(id);
                if sh != 0 {
                    self.m(sh).flags &= !flag::CONNECTED;
                    let ks: Vec<NodeId> = self.children(sh).collect();
                    for k in ks {
                        self.disconnect(k);
                    }
                }
            }
            id = self.next_in(id, top);
            if id == 0 {
                break;
            }
        }
    }
    pub fn remove(&mut self, id: NodeId) {
        let (parent, prev, next) = {
            let n = self.n(id);
            (n.parent, n.prev, n.next)
        };
        if parent == 0 {
            return;
        }
        let conn = self.has(id, flag::CONNECTED);
        if conn {
            self.sibling_change(parent, id);
            self.disconnect(id);
        }
        if prev != 0 {
            self.m(prev).next = next
        } else {
            self.m(parent).first = next
        }
        if next != 0 {
            self.m(next).prev = prev
        } else {
            self.m(parent).last = prev
        }
        let n = self.m(id);
        n.parent = 0;
        n.prev = 0;
        n.next = 0;
        self.version = self.version.wrapping_add(1);
        if self.observing {
            self.mutations.push(Mutation::Children { target: parent, added: vec![], removed: vec![id], prev, next });
        }
        if self.shadow(parent) != 0 {
            if self.is_el(id) {
                self.ext(id).slot = 0;
            }
            self.assign_slots(parent);
        } else if conn && !self.shadow_roots.is_empty() {
            let host = self.enclosing_host(parent);
            if host != 0 {
                self.maybe_slots(id, host);
            }
        }
    }
    pub fn set_text(&mut self, id: NodeId, s: String) {
        self.version = self.version.wrapping_add(1);
        let Body::Text(t) = &mut self.m(id).body else { return };
        if *t == s {
            return;
        }
        let old = std::mem::replace(t, s);
        if self.observing {
            self.mutations.push(Mutation::Text { target: id, old });
        }
        let p = self.n(id).parent;
        if self.connected(id) && p != 0 {
            if matches!(self.n(p).name, atom::STYLE) {
                self.sheets_dirty = true;
            }
            self.layout_dirty.push(id);
        }
    }
    pub fn append_text(&mut self, id: NodeId, s: &str) {
        if let Body::Text(t) = &mut self.m(id).body {
            t.push_str(s);
        }
        if self.connected(id) {
            self.layout_dirty.push(id);
        }
    }
    /// Define (ou remove, com `None`) um atributo e atualiza os índices.
    /// Devolve o valor antigo.
    pub fn set_attr(&mut self, id: NodeId, name: Atom, val: Option<&str>) -> Option<Rc<str>> {
        let conn = self.connected(id);
        let e = self.el_mut(id)?;
        let pos = e.attrs.iter().position(|a| a.0 == name);
        let old = pos.map(|p| e.attrs[p].1.clone());
        match (pos, val) {
            (Some(p), Some(v)) => {
                if &*e.attrs[p].1 == v {
                    if self.observing {
                        self.mutations.push(Mutation::Attr { target: id, name, old: old.clone() });
                    }
                    return old;
                }
                e.attrs[p].1 = v.into()
            }
            (Some(p), None) => {
                e.attrs.remove(p);
            }
            (None, Some(v)) => e.attrs.push((name, v.into())),
            (None, None) => return None,
        }
        let v = val.unwrap_or("");
        match name {
            atom::ID => {
                let old_id = std::mem::replace(&mut e.id, Atom::new(v));
                let new_id = e.id;
                if conn {
                    if let Some(l) = self.ids.get_mut(&old_id) {
                        l.retain(|&x| x != id);
                    }
                    if !new_id.is_empty() {
                        self.ids.entry(new_id).or_default().push(id);
                    }
                }
            }
            atom::CLASS => {
                e.classes.clear();
                e.classes.extend(v.split_ascii_whitespace().map(Atom::new));
            }
            atom::STYLE => {
                e.inline = val.map(|v| Rc::new(crate::css::sheet::Block::parse(v.into())));
            }
            _ => {}
        }
        self.version = self.version.wrapping_add(1);
        if self.observing {
            self.mutations.push(Mutation::Attr { target: id, name, old: old.clone() });
        }
        if name == atom::SLOT || name == atom::NAME && self.is(id, atom::SLOT) {
            let p = self.n(id).parent;
            let h = if name == atom::SLOT { p } else { self.enclosing_host(id) };
            if h != 0 && self.shadow(h) != 0 {
                self.assign_slots(h);
            }
        }
        old
    }
    pub fn by_id(&self, a: Atom) -> NodeId {
        match self.ids.get(&a) {
            Some(v) if v.len() == 1 => {
                if self.shadow_roots.is_empty() || self.tree_root(v[0]) == self.root {
                    v[0]
                } else {
                    0
                }
            }
            // Ids repetidos: vale o primeiro em ordem de documento.
            Some(v) if v.len() > 1 => self.descendants(self.root).find(|n| v.contains(n)).unwrap_or(0),
            _ => 0,
        }
    }
    pub fn text_content(&self, id: NodeId) -> String {
        if let Body::Text(t) = &self.n(id).body {
            return t.clone();
        }
        let mut s = String::new();
        for c in self.descendants(id) {
            if self.n(c).kind == Kind::Text {
                s.push_str(self.data(c));
            }
        }
        s
    }
    /// Libera uma árvore desconectada. Só pode ser chamada quando nenhum
    /// wrapper JS aponta para ela.
    pub fn free_tree(&mut self, top: NodeId) {
        let mut all = vec![top];
        all.extend(self.descendants(top));
        for id in all {
            if let Some(x) = self.ext_ref(id) {
                let (s, c) = (x.shadow, x.content);
                if s != 0 {
                    self.shadow_roots.retain(|&r| r != s);
                    self.free_tree(s);
                }
                if c != 0 && !self.has(id, flag::SHADOW_ROOT) {
                    self.free_tree(c);
                }
            }
            let n = self.m(id);
            n.kind = Kind::Free;
            n.body = Body::None;
            n.first = 0;
            n.last = 0;
            n.parent = 0;
            n.next = 0;
            n.prev = 0;
            self.free.push(id);
        }
    }
    pub fn clone_node(&mut self, id: NodeId, deep: bool) -> NodeId {
        let n = self.n(id);
        let (kind, name, ns) = (n.kind, n.name, n.ns);
        let new = match &n.body {
            Body::Text(t) => {
                let t = t.clone();
                self.push(kind, name, ns, Body::Text(t))
            }
            Body::Elem(e) if kind == Kind::Element => {
                let (attrs, classes, idn, inline) = (e.attrs.clone(), e.classes.clone(), e.id, e.inline.clone());
                let st = e.ext.as_ref().map(|x| (x.value.clone(), x.checked));
                let new = self.element(name, ns);
                let e = self.el_mut(new).unwrap();
                e.attrs = attrs;
                e.classes = classes;
                e.id = idn;
                e.inline = inline;
                if let Some((v, c)) = st {
                    if v.is_some() || c.is_some() {
                        let x = self.ext(new);
                        x.value = v;
                        x.checked = c;
                    }
                }
                if self.has(id, flag::SCRIPT_DONE) {
                    self.m(new).flags |= flag::SCRIPT_DONE;
                }
                if name == atom::TEMPLATE && deep {
                    let (src, dst) = (self.ext(id).content, self.ext(new).content);
                    let ks: Vec<NodeId> = self.children(src).collect();
                    for k in ks {
                        let c = self.clone_node(k, true);
                        self.append(dst, c);
                    }
                }
                new
            }
            Body::Elem(_) => self.fragment(),
            Body::None => self.push(kind, name, ns, Body::None),
        };
        if deep {
            let ks: Vec<NodeId> = self.children(id).collect();
            for k in ks {
                let c = self.clone_node(k, true);
                self.append(new, c);
            }
        }
        new
    }

    // ---- formulários ----

    pub fn is_svg_root(&self, id: NodeId) -> bool {
        self.n(id).name == atom::SVG && self.n(id).ns == Ns::Svg && self.n(self.n(id).parent).ns != Ns::Svg
    }
    pub fn input_type(&self, id: NodeId) -> &str {
        self.attr(id, atom::TYPE).unwrap_or("text")
    }
    pub fn is_text_input(&self, id: NodeId) -> bool {
        if self.is(id, atom::TEXTAREA) {
            return true;
        }
        self.is(id, atom::INPUT)
            && !["checkbox", "radio", "button", "submit", "reset", "image", "file", "hidden", "range", "color"]
                .iter()
                .any(|t| self.input_type(id).eq_ignore_ascii_case(t))
    }
    pub fn value(&self, id: NodeId) -> String {
        if let Some(v) = self.ext_ref(id).and_then(|x| x.value.clone()) {
            return v;
        }
        match self.n(id).name {
            atom::TEXTAREA => {
                let t = self.text_content(id);
                t.strip_prefix('\n').map(|s| s.to_string()).unwrap_or(t)
            }
            atom::SELECT => {
                let o = self.selected_option(id);
                if o == 0 {
                    String::new()
                } else {
                    self.value(o)
                }
            }
            atom::OPTION => match self.attr(id, atom::VALUE) {
                Some(v) => v.into(),
                None => self.text_content(id).split_ascii_whitespace().collect::<Vec<_>>().join(" "),
            },
            _ => self.attr(id, atom::VALUE).map(|s| s.to_string()).unwrap_or_else(|| {
                if matches!(self.input_type(id), "checkbox" | "radio") {
                    "on".into()
                } else {
                    String::new()
                }
            }),
        }
    }
    pub fn checked(&self, id: NodeId) -> bool {
        self.ext_ref(id).and_then(|x| x.checked).unwrap_or_else(|| self.has_attr(id, atom::CHECKED))
    }
    pub fn options(&self, sel: NodeId) -> Vec<NodeId> {
        self.descendants(sel).filter(|&o| self.is(o, atom::OPTION)).collect()
    }
    pub fn option_selected(&self, o: NodeId) -> bool {
        self.ext_ref(o).and_then(|x| x.selected).unwrap_or_else(|| self.has_attr(o, atom::SELECTED))
    }
    pub fn selected_option(&self, sel: NodeId) -> NodeId {
        let o = self.options(sel);
        o.iter()
            .rev()
            .find(|&&x| self.option_selected(x))
            .or_else(|| o.iter().find(|&&x| !self.has_attr(x, atom::DISABLED)))
            .copied()
            .unwrap_or(0)
    }
    pub fn disabled(&self, id: NodeId) -> bool {
        if !matches!(
            self.n(id).name,
            atom::BUTTON | atom::INPUT | atom::SELECT | atom::TEXTAREA | atom::OPTION | atom::OPTGROUP | atom::FIELDSET
        ) {
            return false;
        }
        if self.has_attr(id, atom::DISABLED) {
            return true;
        }
        let mut p = self.n(id).parent;
        while p != 0 {
            if self.is(p, atom::FIELDSET) && self.has_attr(p, atom::DISABLED) {
                return true;
            }
            p = self.n(p).parent;
        }
        false
    }
    pub fn form_of(&self, id: NodeId) -> NodeId {
        if let Some(f) = self.attr(id, Atom::new("form")) {
            return Atom::get(f).map_or(0, |a| self.by_id(a));
        }
        let mut p = self.n(id).parent;
        while p != 0 && !self.is(p, atom::FORM) {
            p = self.n(p).parent;
        }
        p
    }

    // ---- serialização ----

    pub fn inner_html(&self, id: NodeId) -> String {
        let mut s = String::new();
        let top = match self.ext_ref(id) {
            Some(x) if x.content != 0 && self.is(id, atom::TEMPLATE) => x.content,
            _ => id,
        };
        for c in self.children(top) {
            self.serialize(c, &mut s);
        }
        s
    }
    pub fn outer_html(&self, id: NodeId) -> String {
        let mut s = String::new();
        self.serialize(id, &mut s);
        s
    }
    pub fn serialize(&self, id: NodeId, out: &mut String) {
        let n = self.n(id);
        match n.kind {
            Kind::Text => {
                let raw = n.parent != 0
                    && self.n(n.parent).ns == Ns::Html
                    && matches!(
                        self.n(n.parent).name,
                        atom::STYLE | atom::SCRIPT | atom::XMP | atom::IFRAME | atom::NOEMBED | atom::NOFRAMES | atom::PLAINTEXT
                    );
                if raw {
                    out.push_str(self.data(id))
                } else {
                    escape(self.data(id), false, out)
                }
            }
            Kind::Comment => {
                out.push_str("<!--");
                out.push_str(self.data(id));
                out.push_str("-->");
            }
            Kind::Doctype => {
                out.push_str("<!DOCTYPE ");
                out.push_str(n.name.s());
                out.push('>');
            }
            Kind::Element => {
                let name = n.name.s();
                out.push('<');
                out.push_str(name);
                for (k, v) in &self.el(id).unwrap().attrs {
                    out.push(' ');
                    out.push_str(k.s());
                    out.push_str("=\"");
                    escape(v, true, out);
                    out.push('"');
                }
                out.push('>');
                if n.ns == Ns::Html && is_void(n.name) {
                    return;
                }
                out.push_str(&self.inner_html(id));
                out.push_str("</");
                out.push_str(name);
                out.push('>');
            }
            _ => out.push_str(&self.inner_html(id)),
        }
    }
}

pub fn is_void(n: Atom) -> bool {
    matches!(
        n,
        atom::AREA | atom::BASE | atom::BR | atom::COL | atom::EMBED | atom::HR | atom::IMG | atom::INPUT | atom::LINK
            | atom::META | atom::PARAM | atom::SOURCE | atom::TRACK | atom::WBR | atom::BASEFONT | atom::BGSOUND | atom::FRAME
            | atom::KEYGEN
    )
}

fn escape(s: &str, attr: bool, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '\u{a0}' => out.push_str("&nbsp;"),
            '"' if attr => out.push_str("&quot;"),
            '<' if !attr => out.push_str("&lt;"),
            '>' if !attr => out.push_str("&gt;"),
            c => out.push(c),
        }
    }
}

pub struct Siblings<'a> {
    d: &'a Document,
    cur: NodeId,
}
impl Iterator for Siblings<'_> {
    type Item = NodeId;
    #[inline]
    fn next(&mut self) -> Option<NodeId> {
        if self.cur == 0 {
            return None;
        }
        let r = self.cur;
        self.cur = self.d.n(r).next;
        Some(r)
    }
}
pub struct Descendants<'a> {
    d: &'a Document,
    cur: NodeId,
    top: NodeId,
}
impl Iterator for Descendants<'_> {
    type Item = NodeId;
    #[inline]
    fn next(&mut self) -> Option<NodeId> {
        if self.cur == 0 {
            return None;
        }
        let r = self.cur;
        self.cur = self.d.next_in(r, self.top);
        Some(r)
    }
}
