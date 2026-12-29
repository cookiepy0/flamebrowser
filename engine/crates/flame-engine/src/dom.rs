//! DOM compacto em arena: handles de 32 bits, sem ponteiros.
//!
//! O layout desta fatia é `Vec<Node>` com índices; strings ainda são `String`
//! alocadas por nó. A troca por strings internas/arenas de bytes é uma
//! otimização local que não muda a API de handles.

pub type NodeId = u32;

#[derive(Debug, Clone)]
pub enum NodeData {
    Document,
    Element {
        tag: String,
        attrs: Vec<(String, String)>,
    },
    Text(String),
}

impl NodeData {
    pub fn is_element(&self) -> bool {
        matches!(self, NodeData::Element { .. })
    }
    pub fn is_text(&self) -> bool {
        matches!(self, NodeData::Text(_))
    }
}

#[derive(Debug, Clone)]
pub struct Node {
    pub parent: Option<NodeId>,
    pub first_child: Option<NodeId>,
    pub last_child: Option<NodeId>,
    pub prev_sibling: Option<NodeId>,
    pub next_sibling: Option<NodeId>,
    pub data: NodeData,
}

#[derive(Debug, Clone)]
pub struct Document {
    nodes: Vec<Node>,
    pub root: NodeId,
    pub title: Option<String>,
}

impl Document {
    pub fn new() -> Self {
        let root = 0;
        Self {
            nodes: vec![Node {
                parent: None,
                first_child: None,
                last_child: None,
                prev_sibling: None,
                next_sibling: None,
                data: NodeData::Document,
            }],
            root,
            title: None,
        }
    }

    pub fn alloc(&mut self, data: NodeData) -> NodeId {
        let id = self.nodes.len() as NodeId;
        self.nodes.push(Node {
            parent: None,
            first_child: None,
            last_child: None,
            prev_sibling: None,
            next_sibling: None,
            data,
        });
        id
    }

    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id as usize]
    }

    pub fn node_mut(&mut self, id: NodeId) -> &mut Node {
        &mut self.nodes[id as usize]
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn tag_name(&self, id: NodeId) -> Option<&str> {
        match &self.node(id).data {
            NodeData::Element { tag, .. } => Some(tag),
            _ => None,
        }
    }

    pub fn attr(&self, id: NodeId, name: &str) -> Option<&str> {
        match &self.node(id).data {
            NodeData::Element { attrs, .. } => attrs
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.as_str()),
            _ => None,
        }
    }

    pub fn append_child(&mut self, parent: NodeId, child: NodeId) {
        debug_assert_ne!(parent, child);
        let old_parent = self.node(child).parent;
        if let Some(op) = old_parent {
            self.detach(child, op);
        }
        let last = self.node(parent).last_child;
        self.node_mut(child).parent = Some(parent);
        self.node_mut(child).prev_sibling = last;
        self.node_mut(child).next_sibling = None;
        match last {
            Some(l) => self.node_mut(l).next_sibling = Some(child),
            None => self.node_mut(parent).first_child = Some(child),
        }
        self.node_mut(parent).last_child = Some(child);
    }

    fn detach(&mut self, child: NodeId, parent: NodeId) {
        let prev = self.node(child).prev_sibling;
        let next = self.node(child).next_sibling;
        match prev {
            Some(p) => self.node_mut(p).next_sibling = next,
            None => self.node_mut(parent).first_child = next,
        }
        match next {
            Some(n) => self.node_mut(n).prev_sibling = prev,
            None => self.node_mut(parent).last_child = prev,
        }
        self.node_mut(child).parent = None;
        self.node_mut(child).prev_sibling = None;
        self.node_mut(child).next_sibling = None;
    }

    pub fn children(&self, id: NodeId) -> Children<'_> {
        Children {
            doc: self,
            cur: self.node(id).first_child,
        }
    }

    /// Percorre em pré-ordem (nó, depois filhos na ordem do documento).
    pub fn preorder(&self) -> Preorder<'_> {
        Preorder {
            doc: self,
            stack: vec![self.root],
        }
    }

    pub fn text_content(&self, id: NodeId) -> String {
        let mut out = String::new();
        self.collect_text(id, &mut out);
        out
    }

    fn collect_text(&self, id: NodeId, out: &mut String) {
        if let NodeData::Text(t) = &self.node(id).data {
            out.push_str(t);
        }
        for c in self.children(id) {
            self.collect_text(c, out);
        }
    }
}

impl Default for Document {
    fn default() -> Self {
        Self::new()
    }
}

pub struct Children<'a> {
    doc: &'a Document,
    cur: Option<NodeId>,
}

impl<'a> Iterator for Children<'a> {
    type Item = NodeId;
    fn next(&mut self) -> Option<NodeId> {
        let id = self.cur?;
        self.cur = self.doc.node(id).next_sibling;
        Some(id)
    }
}

pub struct Preorder<'a> {
    doc: &'a Document,
    stack: Vec<NodeId>,
}

impl<'a> Iterator for Preorder<'a> {
    type Item = NodeId;
    fn next(&mut self) -> Option<NodeId> {
        let id = self.stack.pop()?;
        // Empilha filhos ao contrário para visitar na ordem do documento.
        let mut kids: Vec<NodeId> = self.doc.children(id).collect();
        kids.reverse();
        self.stack.extend(kids);
        Some(id)
    }
}
