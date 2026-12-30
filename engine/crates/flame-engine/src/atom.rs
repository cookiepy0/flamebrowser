//! Strings internadas: um `u32` por nome. Comparar tag, classe, id ou atributo
//! é comparar inteiros, e cada nome distinto existe uma única vez na memória.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Atom(pub u32);

/// Hash multiplicativo rápido (estilo FxHash) para chaves curtas e confiáveis.
#[derive(Default, Clone, Copy)]
pub struct Fx(u64);
const K: u64 = 0x517c_c1b7_2722_0a95;
impl Fx {
    #[inline]
    pub fn add(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(K);
    }
}
impl Hasher for Fx {
    #[inline]
    fn write(&mut self, b: &[u8]) {
        let mut c = b.chunks_exact(8);
        for x in &mut c {
            self.add(u64::from_le_bytes(x.try_into().unwrap()));
        }
        let mut t = 0u64;
        for &x in c.remainder() {
            t = t << 8 | x as u64;
        }
        self.add(t ^ (b.len() as u64) << 56);
    }
    #[inline]
    fn write_u8(&mut self, v: u8) {
        self.add(v as u64)
    }
    #[inline]
    fn write_u16(&mut self, v: u16) {
        self.add(v as u64)
    }
    #[inline]
    fn write_u32(&mut self, v: u32) {
        self.add(v as u64)
    }
    #[inline]
    fn write_u64(&mut self, v: u64) {
        self.add(v)
    }
    #[inline]
    fn write_usize(&mut self, v: usize) {
        self.add(v as u64)
    }
    #[inline]
    fn finish(&self) -> u64 {
        self.0 ^ self.0 >> 29
    }
}
pub type FxMap<K, V> = HashMap<K, V, BuildHasherDefault<Fx>>;
pub type FxSet<K> = std::collections::HashSet<K, BuildHasherDefault<Fx>>;

struct Interner {
    map: FxMap<&'static str, u32>,
    names: Vec<&'static str>,
    /// Bloco corrente: nomes são copiados para blocos de 16 KiB em vez de uma
    /// alocação por nome. Vivem até o processo da aba morrer.
    chunk: &'static mut [u8],
}

thread_local! {
    static I: RefCell<Interner> = RefCell::new(Interner::new());
}

impl Interner {
    fn new() -> Self {
        let mut map = FxMap::default();
        map.reserve(STATIC.len() * 2);
        let mut names = Vec::with_capacity(STATIC.len() * 2);
        for (i, s) in STATIC.iter().enumerate() {
            map.entry(*s).or_insert(i as u32);
            names.push(*s);
        }
        Self { map, names, chunk: &mut [] }
    }
    fn intern(&mut self, s: &str) -> Atom {
        if let Some(&i) = self.map.get(s) {
            return Atom(i);
        }
        if self.chunk.len() < s.len() {
            self.chunk = Box::leak(vec![0u8; s.len().max(16384)].into_boxed_slice());
        }
        let (a, b) = std::mem::take(&mut self.chunk).split_at_mut(s.len());
        a.copy_from_slice(s.as_bytes());
        self.chunk = b;
        let st: &'static str = unsafe { std::str::from_utf8_unchecked(a) };
        let i = self.names.len() as u32;
        self.names.push(st);
        self.map.insert(st, i);
        Atom(i)
    }
}

impl Atom {
    pub fn new(s: &str) -> Atom {
        I.with(|i| i.borrow_mut().intern(s))
    }
    /// Interna em minúsculas ASCII, sem alocar quando já é minúsculo.
    pub fn lower(s: &str) -> Atom {
        if s.bytes().any(|b| b.is_ascii_uppercase()) {
            Atom::new(&s.to_ascii_lowercase())
        } else {
            Atom::new(s)
        }
    }
    /// Consulta sem criar: `None` se o nome nunca apareceu.
    pub fn get(s: &str) -> Option<Atom> {
        I.with(|i| i.borrow().map.get(s).map(|&x| Atom(x)))
    }
    pub fn s(self) -> &'static str {
        I.with(|i| i.borrow().names[self.0 as usize])
    }
    #[inline]
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
}
impl std::fmt::Debug for Atom {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.s())
    }
}
impl std::fmt::Display for Atom {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.s())
    }
}

macro_rules! atoms {
    ($($id:ident = $s:literal),* $(,)?) => {
        #[allow(non_camel_case_types, dead_code, clippy::upper_case_acronyms)]
        #[repr(u32)]
        enum Ix { $($id),* }
        $(pub const $id: Atom = Atom(Ix::$id as u32);)*
        static STATIC: &[&str] = &[$($s),*];
    };
}

atoms! {
    EMPTY = "",
    HTML = "html", HEAD = "head", BODY = "body", TITLE = "title", BASE = "base", LINK = "link", META = "meta",
    STYLE = "style", SCRIPT = "script", NOSCRIPT = "noscript", TEMPLATE = "template", SLOT = "slot",
    DIV = "div", SPAN = "span", P = "p", A = "a", B = "b", I_ = "i", U = "u", S = "s", EM = "em", STRONG = "strong",
    SMALL = "small", BIG = "big", TT = "tt", CODE = "code", FONT = "font", STRIKE = "strike", NOBR = "nobr",
    H1 = "h1", H2 = "h2", H3 = "h3", H4 = "h4", H5 = "h5", H6 = "h6",
    UL = "ul", OL = "ol", LI = "li", DL = "dl", DT = "dt", DD = "dd", DIR = "dir", MENU = "menu",
    TABLE = "table", TBODY = "tbody", THEAD = "thead", TFOOT = "tfoot", TR = "tr", TD = "td", TH = "th",
    CAPTION = "caption", COLGROUP = "colgroup", COL = "col",
    FORM = "form", INPUT = "input", TEXTAREA = "textarea", BUTTON = "button", SELECT = "select", OPTION = "option",
    OPTGROUP = "optgroup", LABEL = "label", FIELDSET = "fieldset", LEGEND = "legend", OUTPUT = "output",
    PROGRESS = "progress", METER = "meter", DATALIST = "datalist",
    IMG = "img", IMAGE = "image", PICTURE = "picture", SOURCE = "source", VIDEO = "video", AUDIO = "audio", TRACK = "track",
    CANVAS = "canvas", IFRAME = "iframe", EMBED = "embed", OBJECT = "object", PARAM = "param", APPLET = "applet",
    MARQUEE = "marquee", MAP = "map", AREA = "area", BR = "br", HR = "hr", WBR = "wbr", PRE = "pre", LISTING = "listing",
    XMP = "xmp", PLAINTEXT = "plaintext", NOEMBED = "noembed", NOFRAMES = "noframes", FRAME = "frame", FRAMESET = "frameset",
    ADDRESS = "address", ARTICLE = "article", ASIDE = "aside", BLOCKQUOTE = "blockquote", CENTER = "center",
    DETAILS = "details", DIALOG = "dialog", FIGCAPTION = "figcaption", FIGURE = "figure", FOOTER = "footer",
    HEADER = "header", HGROUP = "hgroup", MAIN = "main", NAV = "nav", SEARCH = "search", SECTION = "section",
    SUMMARY = "summary", RUBY = "ruby", RB = "rb", RT = "rt", RTC = "rtc", RP = "rp", BASEFONT = "basefont",
    BGSOUND = "bgsound", KEYGEN = "keygen", SUB = "sub", SUP = "sup", VAR = "var", ISINDEX = "isindex",
    SVG = "svg", MATH = "math", G = "g", PATH = "path", DEFS = "defs", USE = "use", SYMBOL = "symbol", RECT = "rect",
    CIRCLE = "circle", FOREIGNOBJECT = "foreignObject", DESC = "desc", MI = "mi", MO = "mo", MN = "mn", MS = "ms",
    MTEXT = "mtext", ANNOTATION_XML = "annotation-xml", MGLYPH = "mglyph", MALIGNMARK = "malignmark",
    ID = "id", CLASS = "class", HREF = "href", SRC = "src", SRCSET = "srcset", SIZES = "sizes", TYPE = "type",
    NAME = "name", VALUE = "value", REL = "rel", MEDIA = "media", ALT = "alt", WIDTH = "width", HEIGHT = "height",
    CHECKED = "checked", SELECTED = "selected", DISABLED = "disabled", READONLY = "readonly", REQUIRED = "required",
    PLACEHOLDER = "placeholder", HIDDEN = "hidden", OPEN = "open", TABINDEX = "tabindex", TARGET = "target",
    ACTION = "action", METHOD = "method", ENCTYPE = "enctype", ASYNC = "async", DEFER = "defer", CROSSORIGIN = "crossorigin",
    CHARSET = "charset", CONTENT = "content", HTTP_EQUIV = "http-equiv", LANG = "lang", COLSPAN = "colspan",
    ROWSPAN = "rowspan", SPAN_ATTR = "span#", BORDER = "border", CELLPADDING = "cellpadding", CELLSPACING = "cellspacing",
    BGCOLOR = "bgcolor", COLOR = "color", ALIGN = "align", VALIGN = "valign", BACKGROUND = "background", FACE = "face",
    SIZE = "size", ROWS = "rows", COLS = "cols", START = "start", REVERSED = "reversed", MAXLENGTH = "maxlength",
    FOR = "for", MULTIPLE = "multiple", NOMODULE = "nomodule", INTEGRITY = "integrity", LOADING = "loading",
    POSTER = "poster", CONTENTEDITABLE = "contenteditable", AUTOFOCUS = "autofocus", NOWRAP = "nowrap",
    SHADOWROOTMODE = "shadowrootmode", PART = "part", IS = "is", TEXT = "text", VSPACE = "vspace", HSPACE = "hspace",
    ENCODING = "encoding", IMAGESRCSET = "imagesrcset", AS = "as", DOWNLOAD = "download", REFERRERPOLICY = "referrerpolicy",
    LINK_ATTR = "link#", VIEWBOX = "viewBox", MIN = "min", MAX = "max", STEP = "step", LOW = "low", HIGH = "high",
    DATA = "data", CONTROLS = "controls", ROLE = "role", POPOVER = "popover", INERT = "inert", SRCDOC = "srcdoc",
    MARGINWIDTH = "marginwidth", MARGINHEIGHT = "marginheight", LEFTMARGIN = "leftmargin", TOPMARGIN = "topmargin",
    XLINK_HREF = "xlink:href", FORMACTION = "formaction", FORMMETHOD = "formmethod", FORMENCTYPE = "formenctype",
    FORMTARGET = "formtarget", FORMNOVALIDATE = "formnovalidate", NOVALIDATE = "novalidate", AUTO = "auto",
}
