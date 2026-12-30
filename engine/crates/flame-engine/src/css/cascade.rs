//! Índice de regras, casamento e cálculo de estilos com compartilhamento.

use super::select::{self, hash, Bloom, Comb, PseudoEl, Selector, Simple};
use super::sheet::{self, Block, Cond, Env, FontFace, Rule, Sheet};
use super::style::{self, CType, Display, Style};
use crate::atom::{self, Atom, FxMap};
use crate::dom::{flag, Document, Kind, NodeId, Ns};
use std::cell::RefCell;
use std::collections::hash_map::Entry as MapEntry;
use std::hash::Hasher;
use std::rc::Rc;

pub type SheetRef = Rc<RefCell<Sheet>>;

#[derive(Clone)]
struct Entry {
    rule: Rc<Rule>,
    sel: u16,
    /// origem(8) | camada(16) | especificidade(24) | ordem(16 altos no desempate)
    key: u64,
    order: u32,
    /// Condição @container pendente (avaliada por elemento).
    cont: bool,
}
#[derive(Default)]
pub struct Index {
    id: FxMap<Atom, Vec<Entry>>,
    class: FxMap<Atom, Vec<Entry>>,
    tag: FxMap<Atom, Vec<Entry>>,
    any: Vec<Entry>,
    host: Vec<Entry>,
    slotted: Vec<Entry>,
    pseudo: [Vec<Entry>; 5],
    pub fonts: Vec<FontFace>,
    keyframes: FxMap<Atom, Rc<Vec<(f32, Rc<Block>)>>>,
    props: Vec<(Atom, Rc<str>)>,
    /// Nome (classe/id/atributo/estado) → o que revalidar quando muda.
    deps: FxMap<(u8, u32), u8>,
    /// Posição entre irmãos importa: 1 = no sujeito, 2 = em ancestral.
    sib: u8,
    n: u32,
}
pub mod dep {
    pub const SELF: u8 = 1;
    pub const DESC: u8 = 2;
    pub const SIB: u8 = 4;
    pub const HAS: u8 = 8;
    pub const CLASS: u8 = 0;
    pub const ID: u8 = 1;
    pub const ATTR: u8 = 2;
    pub const STATE: u8 = 3;
}

impl Index {
    pub fn build(sheets: &[SheetRef], env: &Env, ua: bool) -> Index {
        let mut ix = Index::default();
        // Ordem global das camadas: na ordem em que os nomes aparecem.
        let mut layers: Vec<String> = vec![];
        for s in sheets {
            for l in &s.borrow().layers {
                if !layers.contains(l) {
                    // Camada pai vem depois das filhas.
                    layers.push(l.clone());
                }
            }
        }
        let rank = |s: &Sheet, l: u16| -> u64 {
            if l == 0 {
                return 0xffff;
            }
            let n = &s.layers[l as usize - 1];
            // "a.b" ordena dentro de "a", antes das regras diretas de "a".
            let parts: Vec<&str> = n.split('.').collect();
            let top = layers.iter().position(|x| x == n).unwrap_or(0) as u64;
            let root = layers.iter().position(|x| x == parts[0]).unwrap_or(top as usize) as u64;
            root * 64 + if parts.len() > 1 { (top - root.min(top)).min(62) } else { 63 }
        };
        for s in sheets {
            let sh = s.borrow();
            if sh.disabled || !sheet::media(&sh.media, env) {
                continue;
            }
            ix.fonts.extend(sh.fonts.iter().cloned());
            for k in &sh.keyframes {
                ix.keyframes.insert(k.name, Rc::new(k.frames.clone()));
            }
            ix.props.extend(sh.props.iter().cloned());
            for r in &sh.rules {
                let mut cont = false;
                if !r.conds.iter().all(|c| match c {
                    Cond::Media(q) => sheet::media(q, env),
                    Cond::Container(_) => {
                        cont = true;
                        true
                    }
                }) {
                    continue;
                }
                let base = (if ua { 0u64 } else { 1 }) << 48 | rank(&sh, r.layer) << 24;
                for (i, sel) in r.sels.iter().enumerate() {
                    ix.n += 1;
                    let e = Entry { rule: r.clone(), sel: i as u16, key: base | sel.spec.min(0xffffff) as u64, order: ix.n, cont };
                    ix.add(sel, e);
                    ix.dep_sel(sel, 0);
                    if let Some(p) = &r.scope {
                        for s in p.iter() {
                            ix.dep_sel(s, dep::DESC | dep::SELF);
                        }
                    }
                }
            }
        }
        ix
    }
    fn add(&mut self, sel: &Selector, e: Entry) {
        let c = &sel.parts[0].0;
        let k = match sel.pseudo {
            PseudoEl::None => None,
            PseudoEl::Before => Some(0),
            PseudoEl::After => Some(1),
            PseudoEl::Marker => Some(2),
            PseudoEl::Placeholder => Some(3),
            PseudoEl::Selection => Some(4),
            PseudoEl::Other => return,
        };
        if let Some(k) = k {
            self.pseudo[k].push(e);
            return;
        }
        if c.rest.iter().any(|x| matches!(x, Simple::Host(_) | Simple::HostContext(_))) {
            self.host.push(e);
        } else if c.rest.iter().any(|x| matches!(x, Simple::Slotted(_))) {
            self.slotted.push(e);
        } else if !c.id.is_empty() {
            self.id.entry(c.id).or_default().push(e);
        } else if let Some(&x) = c.classes.first() {
            self.class.entry(x).or_default().push(e);
        } else if !c.tag.is_empty() {
            self.tag.entry(Atom::lower(c.tag.s())).or_default().push(e);
        } else {
            // `:is(a, b)` / `:where(.x)` no sujeito: indexa por alternativa.
            if let [Simple::Is(l, _)] = &c.rest[..] {
                if !l.is_empty() && l.iter().all(|s| s.parts[0].0.rest.is_empty() || !s.parts[0].0.classes.is_empty() || !s.parts[0].0.tag.is_empty()) {
                    let mut seen = vec![];
                    let ok = l.iter().all(|s| {
                        let k = &s.parts[0].0;
                        !k.id.is_empty() || !k.classes.is_empty() || !k.tag.is_empty()
                    });
                    if ok {
                        for s in l {
                            let k = &s.parts[0].0;
                            let (m, a, t) = if !k.id.is_empty() {
                                (&mut self.id, k.id, 0)
                            } else if let Some(&x) = k.classes.first() {
                                (&mut self.class, x, 1)
                            } else {
                                (&mut self.tag, Atom::lower(k.tag.s()), 2)
                            };
                            if !seen.contains(&(t, a)) {
                                seen.push((t, a));
                                m.entry(a).or_default().push(e.clone());
                            }
                        }
                        return;
                    }
                }
            }
            self.any.push(e);
        }
    }
    fn dep(&mut self, k: u8, a: u32, f: u8) {
        *self.deps.entry((k, a)).or_insert(0) |= f;
    }
    fn dep_sel(&mut self, s: &Selector, outer: u8) {
        let mut f = dep::SELF | outer;
        for (c, comb) in &s.parts {
            self.dep_compound(c, f);
            match comb {
                Comb::Next | Comb::Later => {
                    f = (f & !dep::SELF) | dep::SIB;
                    self.sib = self.sib.max(1);
                }
                Comb::None => {}
                _ => f = (f & !dep::SELF) | dep::DESC,
            }
        }
    }
    fn dep_compound(&mut self, c: &select::Compound, f: u8) {
        if !c.id.is_empty() {
            self.dep(dep::ID, c.id.0, f);
        }
        for x in &c.classes {
            self.dep(dep::CLASS, x.0, f);
        }
        for r in &c.rest {
            match r {
                Simple::Attr { name, .. } => {
                    self.dep(dep::ATTR, name.0, f);
                    let l = Atom::lower(name.s());
                    if l != *name {
                        self.dep(dep::ATTR, l.0, f);
                    }
                }
                Simple::Is(l, _) | Simple::Not(l) | Simple::Host(l) | Simple::HostContext(l) | Simple::Slotted(l) => {
                    for s in l {
                        self.dep_sel(s, f & !dep::SELF);
                    }
                }
                Simple::Has(l) => {
                    for (_, s) in l {
                        self.dep_sel(s, dep::HAS | f & (dep::DESC | dep::SIB));
                    }
                }
                Simple::Nth { of, .. } => {
                    self.sib = self.sib.max(if f & dep::SELF != 0 { 1 } else { 2 });
                    for s in of {
                        self.dep_sel(s, dep::SIB);
                    }
                }
                Simple::Flag(x) => self.dep(dep::STATE, *x, f),
                Simple::Checked | Simple::PlaceholderShown | Simple::Valid | Simple::Invalid | Simple::Indeterminate => self.dep(dep::STATE, 1 << 20, f),
                Simple::Disabled | Simple::Enabled => self.dep(dep::ATTR, atom::DISABLED.0, f),
                Simple::Required | Simple::Optional => self.dep(dep::ATTR, atom::REQUIRED.0, f),
                Simple::ReadOnly | Simple::ReadWrite => self.dep(dep::ATTR, atom::READONLY.0, f),
                Simple::Link => self.dep(dep::ATTR, atom::HREF.0, f),
                Simple::Open => self.dep(dep::ATTR, atom::OPEN.0, f),
                Simple::Lang(_) => self.dep(dep::ATTR, atom::LANG.0, f | dep::DESC),
                Simple::Dir(_) => self.dep(dep::ATTR, atom::DIR.0, f | dep::DESC),
                Simple::Defined => self.dep(dep::STATE, flag::CE_DEFINED, f),
                _ => {}
            }
        }
    }
}

struct Shared {
    parent: Rc<Style>,
    out: Rc<Style>,
}
#[derive(Default)]
struct Scope {
    ix: Rc<Index>,
}
#[derive(Default)]
pub struct Stats {
    pub computed: u32,
    pub shared: u32,
}

pub struct Stylist {
    pub env: Env,
    ua: Rc<Index>,
    scopes: FxMap<NodeId, Scope>,
    cache: FxMap<u64, Shared>,
    index_cache: FxMap<Vec<usize>, Rc<Index>>,
    hints: FxMap<String, Rc<Block>>,
    bloom: Box<Bloom>,
    pub root_size: f32,
    /// Tamanhos de contêineres vistos no último layout.
    pub containers: FxMap<NodeId, (f32, f32)>,
    pub uses_containers: bool,
    pub stats: Stats,
    /// Efeito acumulado do último `restyle`.
    pub damage: u8,
    pub anim: Vec<(NodeId, Rc<style::Anim>)>,
    /// Transições iniciadas: (nó, propriedade, duração+atraso)
    pub trans: Vec<(NodeId, Atom, f32)>,
}

thread_local! {
    static UA: Rc<Index> = {
        let s = Rc::new(RefCell::new(Sheet::parse(include_str!("ua.css"), "")));
        Rc::new(Index::build(&[s], &Env { w: 1024.0, h: 768.0, dark: false, dpr: 1.0 }, true))
    };
}

pub const PAINT: u8 = 1;
pub const LAYOUT: u8 = 2;

impl Stylist {
    pub fn new(env: Env) -> Self {
        Self {
            env,
            ua: UA.with(|u| u.clone()),
            scopes: FxMap::default(),
            cache: FxMap::default(),
            index_cache: FxMap::default(),
            hints: FxMap::default(),
            bloom: Box::new(Bloom::new()),
            root_size: 16.0,
            containers: FxMap::default(),
            uses_containers: false,
            stats: Stats::default(),
            damage: 0,
            anim: vec![],
            trans: vec![],
        }
    }
    /// Refaz os índices. `lists` traz as folhas de cada árvore de escopo.
    pub fn set_sheets(&mut self, d: &mut Document, lists: Vec<(NodeId, Vec<SheetRef>)>) {
        self.scopes.clear();
        self.cache.clear();
        let mut fresh: FxMap<Vec<usize>, Rc<Index>> = FxMap::default();
        d.sib_all = 0;
        for (root, l) in lists {
            let k: Vec<usize> = l.iter().flat_map(|s| [Rc::as_ptr(s) as *const () as usize, s.borrow().rules.len()]).collect();
            let ix = match fresh.get(&k).or_else(|| if root != d.root { self.index_cache.get(&k) } else { None }) {
                Some(i) => i.clone(),
                None => Rc::new(Index::build(&l, &self.env, false)),
            };
            fresh.insert(k, ix.clone());
            d.sib_all = d.sib_all.max(ix.sib);
            self.scopes.insert(root, Scope { ix });
        }
        self.index_cache = fresh;
    }
    pub fn env_changed(&mut self) {
        self.index_cache.clear();
    }
    pub fn fonts(&self) -> Vec<FontFace> {
        self.scopes.values().flat_map(|s| s.ix.fonts.iter().cloned()).collect()
    }
    pub fn keyframes(&self, n: Atom) -> Option<Rc<Vec<(f32, Rc<Block>)>>> {
        self.scopes.values().find_map(|s| s.ix.keyframes.get(&n).cloned())
    }

    // ---- invalidação dirigida por dependências ----

    fn flags(&self, k: u8, a: u32) -> u8 {
        let mut f = self.ua.deps.get(&(k, a)).copied().unwrap_or(0);
        for s in self.scopes.values() {
            f |= s.ix.deps.get(&(k, a)).copied().unwrap_or(0);
        }
        f
    }
    fn touch(&self, d: &mut Document, id: NodeId, f: u8) {
        if f == 0 {
            return;
        }
        if f & dep::DESC != 0 {
            mark_tree(d, id)
        } else if f & dep::SELF != 0 {
            d.dirty_style(id)
        }
        if f & dep::SIB != 0 {
            let mut n = d.next_el(id);
            while n != 0 {
                if f & dep::DESC != 0 {
                    mark_tree(d, n)
                } else {
                    d.dirty_style(n)
                }
                n = d.next_el(n);
            }
        }
        if f & dep::HAS != 0 {
            let mut p = d.flat_parent(id);
            while p != 0 {
                if d.is_el(p) {
                    if f & dep::DESC != 0 && d.n(p).parent == d.root {
                        mark_tree(d, p)
                    } else {
                        d.dirty_style(p)
                    }
                }
                p = d.flat_parent(p);
            }
        }
    }
    pub fn attr_changed(&self, d: &mut Document, id: NodeId, name: Atom, old: Option<&str>) {
        if !d.connected(id) {
            return;
        }
        let mut f = self.flags(dep::ATTR, name.0);
        match name {
            atom::CLASS => {
                let old: Vec<Atom> = old.unwrap_or("").split_ascii_whitespace().map(Atom::new).collect();
                let new = d.el(id).unwrap().classes.clone();
                for c in old.iter().filter(|c| !new.contains(c)).chain(new.iter().filter(|c| !old.contains(c))) {
                    f |= self.flags(dep::CLASS, c.0);
                }
            }
            atom::ID => {
                for c in [Atom::new(old.unwrap_or("")), d.el(id).unwrap().id] {
                    if !c.is_empty() {
                        f |= self.flags(dep::ID, c.0);
                    }
                }
            }
            atom::STYLE => f |= dep::SELF,
            _ if d.n(id).ns == Ns::Html && is_hint(name) => f |= dep::SELF,
            _ => {}
        }
        self.touch(d, id, f);
    }
    pub fn state_changed(&self, d: &mut Document, id: NodeId, bit: u32) {
        let f = self.flags(dep::STATE, bit);
        self.touch(d, id, f);
    }

    // ---- recálculo ----

    /// Recalcula tudo que está marcado. Devolve o dano (PAINT/LAYOUT).
    pub fn restyle(&mut self, d: &mut Document) -> u8 {
        self.damage = 0;
        let root = d.doc_el();
        if root == 0 {
            return 0;
        }
        if self.cache.len() > 8192 {
            self.cache.clear();
        }
        self.bloom = Box::new(Bloom::new());
        let init = Style::initial();
        let r = d.root;
        d.m(r).flags &= !(flag::CHILD_RESTYLE | flag::RESTYLE);
        self.walk(d, root, &init, false, false);
        self.damage
    }
    fn walk(&mut self, d: &mut Document, id: NodeId, parent: &Rc<Style>, force: bool, tree: bool) {
        let fl = d.n(id).flags;
        d.m(id).flags &= !(flag::RESTYLE | flag::CHILD_RESTYLE | flag::RESTYLE_TREE | flag::RESTYLE_KIDS);
        let tree = tree || fl & flag::RESTYLE_TREE != 0;
        let old = d.style(id).cloned();
        let mut kids = false;
        let is_root = d.n(id).parent == d.root;
        if tree || force || old.is_none() || fl & flag::RESTYLE != 0 {
            let new = self.compute(d, id, parent);
            if is_root && new.i.size != self.root_size {
                self.root_size = new.i.size;
                self.cache.clear();
            }
            let same = old.as_ref().is_some_and(|o| Rc::ptr_eq(o, &new));
            if !same {
                let dmg = match &old {
                    None => LAYOUT,
                    Some(o) => diff(o, &new),
                };
                if let Some(o) = &old {
                    if !new.m.trans.is_empty() && dmg != 0 {
                        self.note_trans(id, o, &new);
                    }
                }
                if new.m.anim.is_some() && old.as_ref().is_none_or(|o| o.m.anim != new.m.anim) {
                    self.anim.push((id, new.m.anim.clone().unwrap()));
                }
                kids = match &old {
                    None => true,
                    Some(o) => !Rc::ptr_eq(&o.i, &new.i) && o.i != new.i || !vars_eq(&o.vars, &new.vars) || o.b.display != new.b.display,
                };
                // O grupo herdado é comparado por conteúdo; se igual, mantém o
                // Rc antigo para que os filhos sigam compartilhando.
                self.damage |= dmg;
                if dmg & LAYOUT != 0 {
                    d.layout_dirty.push(id);
                    if old.is_none() || old.as_ref().is_some_and(|o| parent_affecting(o, &new)) {
                        let p = d.flat_parent(id);
                        d.dirty_layout(p);
                    }
                }
                d.el_mut(id).unwrap().style = Some(new.clone());
                // Filhos que copiam propriedades não herdáveis com `inherit`
                // dependem do estilo inteiro do pai.
                kids |= dmg != 0 && old.is_some();
            }
            self.pseudos(d, id, &new);
        }
        let st = d.style(id).cloned().unwrap();
        if st.b.display == Display::None {
            // Subárvores escondidas não têm estilo: nada a calcular nem guardar.
            return;
        }
        let kf = fl & flag::RESTYLE_KIDS != 0;
        if !(kids || tree || kf || fl & flag::CHILD_RESTYLE != 0 || old.is_none()) {
            return;
        }
        self.bloom.node(d, id, 1);
        let ch = d.flat_children(id);
        for c in ch {
            if d.is_el(c) {
                let k = kf && d.sib_all > 0;
                if kids || tree || k || d.has(c, flag::RESTYLE | flag::CHILD_RESTYLE | flag::RESTYLE_TREE | flag::RESTYLE_KIDS) || d.style(c).is_none() {
                    self.walk(d, c, &st, kids || k, tree || k && d.sib_all > 1);
                }
            }
        }
        self.bloom.node(d, id, -1);
    }
    fn note_trans(&mut self, id: NodeId, o: &Style, n: &Style) {
        for (p, dur, delay) in &n.m.trans {
            let hit = match p.s() {
                "opacity" => o.p.opacity != n.p.opacity,
                "transform" => o.p.tf != n.p.tf,
                "height" | "max-height" => o.b.h != n.b.h || o.b.max_h != n.b.max_h,
                "all" => !Rc::ptr_eq(&o.p, &n.p) && o.p != n.p || o.b != n.b || o.i.color != n.i.color,
                "background-color" | "background" => o.p.bg != n.p.bg,
                "visibility" => o.i.vis != n.i.vis,
                _ => o.b != n.b,
            };
            if hit {
                let name = if p.s() == "all" { if o.p.opacity != n.p.opacity { Atom::new("opacity") } else { Atom::new("transform") } } else { *p };
                self.trans.push((id, name, dur + delay));
            }
        }
    }
    fn pseudos(&mut self, d: &mut Document, id: NodeId, st: &Rc<Style>) {
        if st.b.display == Display::None {
            let e = d.el_mut(id).unwrap();
            e.before = None;
            e.after = None;
            return;
        }
        let b = self.pseudo(d, id, st, PseudoEl::Before);
        let a = self.pseudo(d, id, st, PseudoEl::After);
        let e = d.el_mut(id).unwrap();
        let mut ch = false;
        for (slot, new) in [(&mut e.before, b), (&mut e.after, a)] {
            let dm = match (&*slot, &new) {
                (None, None) => 0,
                (Some(x), Some(y)) if Rc::ptr_eq(x, y) => 0,
                (Some(x), Some(y)) => diff(x, y),
                _ => LAYOUT,
            };
            self.damage |= dm;
            ch |= dm & LAYOUT != 0;
            *slot = new;
        }
        if st.b.display == Display::ListItem {
            let m = self.pseudo(d, id, st, PseudoEl::Marker);
            if m.is_some() || d.ext_ref(id).is_some_and(|x| x.marker.is_some()) {
                d.ext(id).marker = m;
            }
        }
        if d.has_attr(id, atom::PLACEHOLDER) {
            let m = self.pseudo(d, id, st, PseudoEl::Placeholder);
            d.ext(id).placeholder = m;
        }
        if ch {
            d.layout_dirty.push(id);
        }
    }
    fn scope_of(&self, d: &Document, id: NodeId) -> (NodeId, NodeId) {
        if d.shadow_roots.is_empty() {
            return (d.root, 0);
        }
        let r = d.tree_root(id);
        (r, d.host_of(r))
    }
    pub fn pseudo(&mut self, d: &Document, id: NodeId, st: &Rc<Style>, pe: PseudoEl) -> Option<Rc<Style>> {
        let k = match pe {
            PseudoEl::Before => 0,
            PseudoEl::After => 1,
            PseudoEl::Marker => 2,
            PseudoEl::Placeholder => 3,
            _ => 4,
        };
        let (root, host) = self.scope_of(d, id);
        let mut m: Vec<(u64, u32, Rc<Rule>)> = vec![];
        let ua = self.ua.clone();
        self.gather(d, id, &ua.pseudo[k], 0, &mut m);
        if let Some(ix) = self.scopes.get(&root).map(|s| s.ix.clone()) {
            self.gather(d, id, &ix.pseudo[k], host, &mut m);
        }
        let sh = d.shadow(id);
        if sh != 0 {
            if let Some(ix) = self.scopes.get(&sh).map(|s| s.ix.clone()) {
                let f: Vec<Entry> = ix.pseudo[k].iter().filter(|e| e.rule.sels[e.sel as usize].parts[0].0.rest.iter().any(|x| matches!(x, Simple::Host(_)))).cloned().collect();
                self.gather(d, id, &f, id, &mut m);
            }
        }
        if m.is_empty() {
            return None;
        }
        let s = self.resolve(d, id, st, m, None, None, k as u64 + 1);
        if k < 2 && (s.m.content.is_none() || matches!(s.m.content.as_deref(), Some([style::Content::None])) || s.b.display == Display::None) {
            return None;
        }
        Some(s)
    }
    fn gather(&mut self, d: &Document, id: NodeId, l: &[Entry], host: NodeId, out: &mut Vec<(u64, u32, Rc<Rule>)>) {
        let cx = select::Cx { d, scope: 0, host };
        for e in l {
            let s = &e.rule.sels[e.sel as usize];
            // Rejeição barata: algum ancestral exigido não existe.
            if host == 0 && s.anc.iter().any(|&h| h != 0 && !self.bloom.maybe(h)) {
                continue;
            }
            let ok = match &e.rule.scope {
                None => cx.matches(id, s),
                Some(p) => nested(&cx, id, s, p),
            };
            if !ok {
                continue;
            }
            if e.cont {
                self.uses_containers = true;
                if !self.container_ok(d, id, &e.rule) {
                    continue;
                }
            }
            out.push((e.key, e.order, e.rule.clone()));
        }
    }
    fn container_ok(&self, d: &Document, id: NodeId, r: &Rule) -> bool {
        r.conds.iter().all(|c| {
            let Cond::Container(q) = c else { return true };
            // Lista separada por vírgula não é permitida; `nome (cond)`.
            let (name, q) = sheet::container_prelude(q);
            let mut p = d.flat_parent(id);
            while p != 0 {
                if let Some(s) = d.style(p) {
                    if s.b.ctype != CType::Normal && name.is_none_or(|n| s.m.cname.iter().any(|x| x.s() == n)) {
                        let (w, h) = self.containers.get(&p).copied().unwrap_or((self.env.w, self.env.h));
                        return sheet::container(q, w, h);
                    }
                }
                p = d.flat_parent(p);
            }
            false
        })
    }
    pub fn compute(&mut self, d: &Document, id: NodeId, parent: &Rc<Style>) -> Rc<Style> {
        let (root, host) = self.scope_of(d, id);
        let mut m: Vec<(u64, u32, Rc<Rule>)> = Vec::with_capacity(16);
        let ua = self.ua.clone();
        self.from_index(d, id, &ua, 0, &mut m);
        let nua = m.len();
        let sh = d.shadow(id);
        if sh != 0 {
            if let Some(ix) = self.scopes.get(&sh).map(|s| s.ix.clone()) {
                self.gather(d, id, &ix.host, id, &mut m);
                // Regras da árvore externa vencem `:host`.
                for x in &mut m[nua..] {
                    x.0 = 1 << 47 | x.0 & 0xffffff;
                }
            }
        }
        if let Some(sl) = d.ext_ref(id).map(|e| e.slot).filter(|s| *s != 0) {
            let r = d.tree_root(sl);
            if let Some(ix) = self.scopes.get(&r).map(|s| s.ix.clone()) {
                let h = d.host_of(r);
                let a = m.len();
                self.gather(d, id, &ix.slotted, h, &mut m);
                for x in &mut m[a..] {
                    x.0 = 1 << 47 | x.0 & 0xffffff;
                }
            }
        }
        if let Some(ix) = self.scopes.get(&root).map(|s| s.ix.clone()) {
            self.from_index(d, id, &ix, host, &mut m);
        }
        let hint = if d.n(id).ns == Ns::Html { self.hint(d, id) } else { svg_hint(d, id).map(|s| self.hint_block(s)) };
        let inline = d.el(id).unwrap().inline.clone();
        self.resolve(d, id, parent, m, hint, inline, 0)
    }
    fn from_index(&mut self, d: &Document, id: NodeId, ix: &Index, host: NodeId, m: &mut Vec<(u64, u32, Rc<Rule>)>) {
        let e = d.el(id).unwrap();
        if !e.id.is_empty() {
            if let Some(l) = ix.id.get(&e.id) {
                self.gather(d, id, l, host, m);
            }
        }
        for c in &e.classes {
            if let Some(l) = ix.class.get(c) {
                self.gather(d, id, l, host, m);
            }
        }
        if let Some(l) = ix.tag.get(&Atom::lower(d.n(id).name.s())) {
            self.gather(d, id, l, host, m);
        }
        self.gather(d, id, &ix.any, host, m);
    }
    fn resolve(
        &mut self,
        d: &Document,
        id: NodeId,
        parent: &Rc<Style>,
        mut m: Vec<(u64, u32, Rc<Rule>)>,
        hint: Option<Rc<Block>>,
        inline: Option<Rc<Block>>,
        kind: u64,
    ) -> Rc<Style> {
        m.sort_by_key(|x| (x.0, x.1));
        m.dedup_by(|a, b| Rc::ptr_eq(&a.2, &b.2));
        let mut h = atom::Fx::default();
        h.add(Rc::as_ptr(parent) as usize as u64);
        h.add(kind);
        for x in &m {
            h.add(Rc::as_ptr(&x.2) as usize as u64);
        }
        h.add(hint.as_ref().map_or(1, |b| Rc::as_ptr(b) as usize as u64));
        h.add(inline.as_ref().map_or(2, |b| Rc::as_ptr(b) as usize as u64));
        let mut cq = (self.env.w, self.env.h);
        if self.uses_containers && !self.containers.is_empty() {
            let mut p = d.flat_parent(id);
            while p != 0 {
                if let Some(c) = self.containers.get(&p) {
                    cq = *c;
                    break;
                }
                p = d.flat_parent(p);
            }
            h.add((cq.0.to_bits() as u64) << 32 | cq.1.to_bits() as u64);
        }
        let k = h.finish();
        if inline.is_none() {
            if let MapEntry::Occupied(e) = self.cache.entry(k) {
                if Rc::ptr_eq(&e.get().parent, parent) {
                    self.stats.shared += 1;
                    return e.get().out.clone();
                }
            }
        }
        self.stats.computed += 1;
        let ctx = style::Cx {
            parent,
            root_size: if d.n(id).parent == d.root { 16.0 } else { self.root_size },
            vw: self.env.w,
            vh: self.env.h,
            cq,
            base: "",
            dark: self.env.dark,
            quirks: d.quirks,
        };
        let blocks: Vec<Rc<Block>> = m.iter().map(|x| x.2.block().clone()).collect();
        let nua = m.iter().take_while(|x| x.0 >> 47 == 0).count();
        let mut l: Vec<(&Block, bool)> = Vec::with_capacity(blocks.len() * 2 + 3);
        for b in &blocks[..nua] {
            l.push((b, false));
        }
        if let Some(b) = &hint {
            l.push((b, false));
        }
        for b in &blocks[nua..] {
            l.push((b, false));
        }
        if let Some(b) = &inline {
            l.push((b, false));
        }
        // `!important`: camadas em ordem inversa, UA por último.
        let has_imp = |b: &Block| b.decls.iter().any(|d| d.imp);
        let mut idx: Vec<usize> = (nua..blocks.len()).filter(|&i| has_imp(&blocks[i])).collect();
        idx.sort_by_key(|&i| {
            let key = m[i].0;
            let layer = key >> 24 & 0xffffff;
            (0xffffff - layer, key & 0xffffff, i as u64)
        });
        for i in idx {
            l.push((&blocks[i], true));
        }
        if let Some(b) = &inline {
            if has_imp(b) {
                l.push((b, true));
            }
        }
        for b in &blocks[..nua] {
            if has_imp(b) {
                l.push((b, true));
            }
        }
        let mut s = Style::inherit(parent);
        if d.n(id).parent == d.root && kind == 0 {
            let init: FxMap<Atom, Rc<str>> = self.scopes.values().flat_map(|s| s.ix.props.iter().cloned()).collect();
            if !init.is_empty() {
                s.vars = Some(Rc::new(style::Vars { parent: None, own: init }));
            }
        }
        if d.is(id, atom::TABLE) && kind == 0 && d.quirks {
            let i = s.im();
            i.size = 16.0;
            i.weight = 400;
            i.italic = false;
            i.align = style::TextAlign::Start;
            i.lh = style::LineHeight::Normal;
            i.nowrap = false;
            i.collapse = style::Collapse::Collapse;
        }
        s.cascade(&ctx, &l);
        if d.is(id, atom::TH) && kind == 0 && s.i.align == parent.i.align && !m.iter().any(|x| x.0 >> 48 > 0 && x.2.block().decls.iter().any(|d| d.prop == super::props::Prop::TextAlign)) && !d.has_attr(id, atom::ALIGN) {
            s.im().align = style::TextAlign::Center;
        }
        if let Some(a) = &s.m.anim.clone() {
            self.animate(&mut s, a, &ctx);
        }
        // Itens de flex/grid são blocificados.
        if kind == 0 || kind <= 2 {
            let pd = if kind == 0 { parent.b.display } else { parent.b.display };
            if matches!(pd, Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid) && !(d.n(id).parent == d.root) {
                let b = style::blockify(s.b.display);
                if b != s.b.display {
                    s.bm().display = b;
                }
            }
        }
        // Reaproveita os grupos do pai/inicial quando o conteúdo é igual.
        if !Rc::ptr_eq(&s.i, &parent.i) && s.i == parent.i {
            s.i = parent.i.clone();
        }
        let out = Rc::new(s);
        if inline.is_none() {
            self.cache.insert(k, Shared { parent: parent.clone(), out: out.clone() });
        }
        out
    }
    /// Animações CSS são levadas ao quadro em que repousam: sem laço de
    /// composição rodando em ócio.
    fn animate(&mut self, s: &mut Style, a: &style::Anim, cx: &style::Cx) {
        for (i, n) in a.names.iter().enumerate() {
            if n.is_empty() {
                continue;
            }
            let g = |v: &Vec<f32>, d: f32| if v.is_empty() { d } else { v[i % v.len()] };
            let fill = if a.fill.is_empty() { 0 } else { a.fill[i % a.fill.len()] };
            let inf = g(&a.count, 1.0).is_infinite();
            if fill & 1 == 0 && !inf {
                continue;
            }
            let Some(fr) = self.keyframes(*n) else { continue };
            let rev = a.rev.get(i).copied().unwrap_or(false);
            let end = if inf { rev } else { !rev };
            let pick = if end { fr.iter().filter(|f| f.0 == 1.0).collect::<Vec<_>>() } else { fr.iter().filter(|f| f.0 == 0.0).collect() };
            let bl: Vec<(&Block, bool)> = pick.iter().map(|f| (&*f.1, false)).collect();
            if inf {
                // Spinners: só aplica o quadro inicial se ele não esconder nada.
                let mut t = s.clone();
                t.cascade(cx, &bl);
                if t.p.opacity > 0.05 {
                    *s = t;
                }
            } else {
                s.cascade(cx, &bl);
            }
        }
    }
    fn hint_block(&mut self, s: String) -> Rc<Block> {
        if let Some(b) = self.hints.get(&s) {
            return b.clone();
        }
        let b = Rc::new(Block::parse(&s));
        self.hints.insert(s, b.clone());
        b
    }
    fn hint(&mut self, d: &Document, id: NodeId) -> Option<Rc<Block>> {
        let s = hints(d, id);
        (!s.is_empty()).then(|| self.hint_block(s))
    }
    /// Estilo computado sob demanda (inclui nós em `display:none`).
    pub fn style_of(&mut self, d: &Document, id: NodeId) -> Rc<Style> {
        if let Some(s) = d.style(id) {
            return s.clone();
        }
        let p = d.flat_parent(id);
        let ps = if p != 0 && d.is_el(p) { self.style_of(d, p) } else { Style::initial() };
        // O Bloom não corresponde a este caminho: preenche com os ancestrais.
        let saved = std::mem::replace(&mut self.bloom, Box::new(Bloom::new()));
        let mut a = p;
        while a != 0 {
            self.bloom.node(d, a, 1);
            a = d.flat_parent(a);
        }
        let r = self.compute(d, id, &ps);
        self.bloom = saved;
        r
    }
}
fn mark_tree(d: &mut Document, id: NodeId) {
    d.dirty_style(id);
    d.m(id).flags |= flag::RESTYLE_TREE;
}
fn vars_eq(a: &Option<Rc<style::Vars>>, b: &Option<Rc<style::Vars>>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => Rc::ptr_eq(a, b) || a.own == b.own && vars_eq(&a.parent, &b.parent),
        _ => false,
    }
}
/// Seletor aninhado: `&` (Scope) casa com a lista do pai.
fn nested(cx: &select::Cx, id: NodeId, s: &Selector, p: &Rc<[Selector]>) -> bool {
    // Tenta cada ancestral-ou-si (e irmãos) que casa com o pai como `:scope`.
    let d = cx.d;
    let mut n = id;
    while n != 0 {
        if d.is_el(n) && cx.any(n, p) && (select::Cx { scope: n, ..*cx }).matches(id, s) {
            return true;
        }
        let mut b = d.prev_el(n);
        let mut k = 0;
        while b != 0 && k < 64 && s.parts.iter().any(|x| matches!(x.1, Comb::Next | Comb::Later)) {
            if cx.any(b, p) && (select::Cx { scope: b, ..*cx }).matches(id, s) {
                return true;
            }
            b = d.prev_el(b);
            k += 1;
        }
        n = d.n(n).parent;
    }
    false
}

fn parent_affecting(o: &Style, n: &Style) -> bool {
    o.b.display != n.b.display || o.b.position != n.b.position || o.b.float != n.b.float || o.b.order != n.b.order
}
/// Dano entre dois estilos.
pub fn diff(o: &Style, n: &Style) -> u8 {
    let mut r = 0;
    if !Rc::ptr_eq(&o.i, &n.i) {
        let (a, b) = (&o.i, &n.i);
        if a.family != b.family || a.size != b.size || a.weight != b.weight || a.italic != b.italic || a.small_caps != b.small_caps
            || a.rtl != b.rtl || a.lh != b.lh || a.letter != b.letter || a.word != b.word || a.align != b.align || a.transform != b.transform
            || a.collapse != b.collapse || a.nowrap != b.nowrap || a.break_ != b.break_ || a.ovwrap != b.ovwrap || a.indent != b.indent
            || a.tab != b.tab || a.list_type != b.list_type || a.list_inside != b.list_inside || a.list_image != b.list_image
            || a.collapse_borders != b.collapse_borders || a.spacing != b.spacing || a.caption_bottom != b.caption_bottom
        {
            r |= LAYOUT;
        } else if a != b {
            r |= PAINT;
        }
    }
    if !Rc::ptr_eq(&o.b, &n.b) && o.b != n.b {
        let mut x = (*o.b).clone();
        x.z = n.b.z;
        r |= if x == *n.b { PAINT } else { LAYOUT };
    }
    match (&o.g, &n.g) {
        (None, None) => {}
        (Some(a), Some(b)) if Rc::ptr_eq(a, b) || a == b => {}
        _ => r |= LAYOUT,
    }
    if !Rc::ptr_eq(&o.m, &n.m) && (o.m.content != n.m.content || o.m.reset != n.m.reset || o.m.incr != n.m.incr || o.m.set != n.m.set) {
        r |= LAYOUT;
    }
    if !Rc::ptr_eq(&o.p, &n.p) && o.p != n.p {
        r |= PAINT;
    }
    r
}

fn is_hint(a: Atom) -> bool {
    matches!(
        a,
        atom::WIDTH | atom::HEIGHT | atom::BGCOLOR | atom::BACKGROUND | atom::COLOR | atom::ALIGN | atom::VALIGN | atom::BORDER
            | atom::CELLPADDING | atom::CELLSPACING | atom::FACE | atom::SIZE | atom::NOWRAP | atom::HSPACE | atom::VSPACE | atom::TYPE
            | atom::TEXT | atom::DIR | atom::ROWS | atom::COLS
    )
}
fn dim(v: &str) -> Option<String> {
    let v = v.trim();
    let (n, r) = super::value::number(v)?;
    if n < 0.0 {
        return None;
    }
    Some(if r.trim_start().starts_with('%') { format!("{n}%") } else { format!("{n}px") })
}
fn legacy_color(v: &str) -> String {
    let v = v.trim();
    if v.len() == 6 && v.bytes().all(|c| c.is_ascii_hexdigit()) {
        format!("#{v}")
    } else {
        v.to_string()
    }
}
fn hints(d: &Document, id: NodeId) -> String {
    let e = d.el(id).unwrap();
    if e.attrs.is_empty() && d.n(id).name != atom::TD && d.n(id).name != atom::TH {
        return String::new();
    }
    let n = d.n(id).name;
    let mut o = String::new();
    let tablish = matches!(n, atom::TABLE | atom::TD | atom::TH | atom::TR | atom::TBODY | atom::THEAD | atom::TFOOT | atom::COL | atom::COLGROUP);
    let sized = matches!(n, atom::IMG | atom::VIDEO | atom::IFRAME | atom::EMBED | atom::OBJECT | atom::TABLE | atom::TD | atom::TH | atom::HR | atom::COL | atom::MARQUEE)
        || n == atom::INPUT && d.input_type(id).eq_ignore_ascii_case("image");
    let mut put = |k: &str, v: &str| {
        o.push_str(k);
        o.push(':');
        o.push_str(v);
        o.push(';');
    };
    if matches!(n, atom::TD | atom::TH) {
        let mut t = d.n(id).parent;
        while t != 0 && !d.is(t, atom::TABLE) {
            t = d.n(t).parent;
        }
        if t != 0 {
            if let Some(p) = d.attr(t, atom::CELLPADDING).and_then(dim) {
                put("padding", &p);
            }
            if let Some(b) = d.attr(t, atom::BORDER) {
                if b.trim() != "0" {
                    put("border", "1px inset gray");
                }
            }
        }
    }
    for (k, v) in &e.attrs {
        let v = &**v;
        match *k {
            atom::WIDTH if sized || n == atom::TR => {
                if let Some(x) = dim(v) {
                    if !(matches!(n, atom::TABLE | atom::TD | atom::TH) && x == "0px") {
                        put("width", &x)
                    }
                }
            }
            atom::HEIGHT if sized || matches!(n, atom::TR | atom::TBODY) => {
                if let Some(x) = dim(v) {
                    put("height", &x)
                }
            }
            atom::BGCOLOR if tablish || n == atom::BODY => put("background-color", &legacy_color(v)),
            atom::BACKGROUND if tablish || n == atom::BODY => put("background-image", &format!("url(\"{v}\")")),
            atom::TEXT if n == atom::BODY => put("color", &legacy_color(v)),
            atom::ALIGN => {
                let l = v.to_ascii_lowercase();
                if n == atom::TABLE || n == atom::IMG || n == atom::IFRAME {
                    match l.as_str() {
                        "left" | "right" => put("float", &l),
                        "center" if n == atom::TABLE => put("margin", "0 auto"),
                        "middle" | "absmiddle" => put("vertical-align", "middle"),
                        "top" | "bottom" => put("vertical-align", &l),
                        _ => {}
                    }
                } else if n == atom::HR {
                    match l.as_str() {
                        "left" => put("margin-left", "0"),
                        "right" => put("margin-right", "0"),
                        _ => {}
                    }
                } else if !matches!(n, atom::SPAN | atom::A) {
                    match l.as_str() {
                        "center" | "middle" => put("text-align", "-webkit-center"),
                        "left" => put("text-align", "-webkit-left"),
                        "right" => put("text-align", "-webkit-right"),
                        "justify" => put("text-align", "justify"),
                        _ => {}
                    }
                }
            }
            atom::VALIGN if tablish => put("vertical-align", &v.to_ascii_lowercase()),
            atom::NOWRAP if matches!(n, atom::TD | atom::TH) => put("white-space", "nowrap"),
            atom::BORDER if n == atom::TABLE => {
                let w = if v.is_empty() { 1.0 } else { super::value::number(v).map_or(1.0, |x| x.0) };
                if w > 0.0 {
                    put("border", &format!("{w}px outset gray"));
                }
            }
            atom::BORDER if n == atom::IMG => {
                if let Some(x) = dim(v) {
                    put("border", &format!("{x} solid"));
                }
            }
            atom::CELLSPACING if n == atom::TABLE => {
                if let Some(x) = dim(v) {
                    put("border-spacing", &x)
                }
            }
            atom::COLOR if matches!(n, atom::FONT | atom::HR) => put("color", &legacy_color(v)),
            atom::FACE if n == atom::FONT => put("font-family", v),
            atom::SIZE if n == atom::FONT => {
                let r = v.trim();
                let k: i32 = r.trim_start_matches('+').parse().unwrap_or(3);
                let k = if r.starts_with(['+', '-']) { 3 + k } else { k }.clamp(1, 7);
                put("font-size", ["10px", "13px", "16px", "18px", "24px", "32px", "48px"][k as usize - 1]);
            }
            atom::SIZE if n == atom::HR => {
                if let Some(x) = dim(v) {
                    put("height", &x)
                }
            }
            atom::HSPACE if n == atom::IMG => {
                if let Some(x) = dim(v) {
                    put("margin-left", &x);
                    put("margin-right", &x)
                }
            }
            atom::VSPACE if n == atom::IMG => {
                if let Some(x) = dim(v) {
                    put("margin-top", &x);
                    put("margin-bottom", &x)
                }
            }
            atom::MARGINWIDTH | atom::LEFTMARGIN if n == atom::BODY => {
                if let Some(x) = dim(v) {
                    put("margin-left", &x);
                    put("margin-right", &x)
                }
            }
            atom::MARGINHEIGHT | atom::TOPMARGIN if n == atom::BODY => {
                if let Some(x) = dim(v) {
                    put("margin-top", &x);
                    put("margin-bottom", &x)
                }
            }
            atom::TYPE if matches!(n, atom::OL | atom::UL | atom::LI) => put(
                "list-style-type",
                match v {
                    "a" => "lower-alpha",
                    "A" => "upper-alpha",
                    "i" => "lower-roman",
                    "I" => "upper-roman",
                    "1" => "decimal",
                    v => v,
                },
            ),
            _ => {}
        }
    }
    o
}
/// Atributos de apresentação do SVG participam da cascata.
fn svg_hint(d: &Document, id: NodeId) -> Option<String> {
    if d.n(id).ns != Ns::Svg || d.n(id).kind != Kind::Element {
        return None;
    }
    let mut o = String::new();
    for (k, v) in &d.el(id).unwrap().attrs {
        match k.s() {
            "fill" | "stroke" | "color" | "opacity" | "fill-opacity" | "stroke-opacity" | "stroke-width" | "fill-rule" | "display"
            | "visibility" | "stroke-linecap" | "stroke-linejoin" | "stroke-dasharray" | "font-size" | "font-family" | "text-anchor" => {
                o.push_str(k.s());
                o.push(':');
                o.push_str(v);
                o.push(';');
            }
            "width" | "height" if d.is_svg_root(id) => {
                let v = v.trim();
                let unit = if v.ends_with(|c: char| c.is_ascii_digit()) { "px" } else { "" };
                o.push_str(&format!("{}:{}{};", k.s(), v, unit));
            }
            _ => {}
        }
    }
    (!o.is_empty()).then_some(o)
}
/// Hash estável de nomes, reexportado para testes.
pub fn name_hash(a: Atom) -> u32 {
    hash(a, 2)
}
