//! Estilo computado em grupos compartilhados por `Rc` (copy-on-write). Nós com
//! o mesmo estilo apontam para o mesmo objeto; um filho que não muda nada
//! herdável reaproveita o grupo do pai.

use super::color::{self, Rgba};
use super::props::{canonical, inherited, longhands, Prop};
use super::sheet::{Block, Decl};
use super::value::*;
use crate::atom::{Atom, FxMap};
use std::rc::Rc;

macro_rules! kw {
    ($n:ident { $first:ident $fs:literal $(, $v:ident $s:literal)* $(,)? }) => {
        #[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
        #[repr(u8)]
        pub enum $n { #[default] $first $(, $v)* }
        impl $n {
            pub fn parse(s: &str) -> Option<Self> {
                match s { $fs => Some(Self::$first), $($s => Some(Self::$v),)* _ => None }
            }
            pub fn css(self) -> &'static str {
                match self { Self::$first => $fs $(, Self::$v => $s)* }
            }
        }
    };
}
kw!(Display { Inline "inline", None "none", Contents "contents", Block "block", InlineBlock "inline-block", Flex "flex", InlineFlex "inline-flex",
    Grid "grid", InlineGrid "inline-grid", Table "table", InlineTable "inline-table", TableRow "table-row", TableRowGroup "table-row-group",
    TableHeaderGroup "table-header-group", TableFooterGroup "table-footer-group", TableCell "table-cell", TableCaption "table-caption",
    TableColumn "table-column", TableColumnGroup "table-column-group", ListItem "list-item", FlowRoot "flow-root",
    WebkitBox "-webkit-box", WebkitInlineBox "-webkit-inline-box", Ruby "ruby", RubyText "ruby-text" });
kw!(Position { Static "static", Relative "relative", Absolute "absolute", Fixed "fixed", Sticky "sticky" });
kw!(Float { None "none", Left "left", Right "right" });
kw!(Clear { None "none", Left "left", Right "right", Both "both" });
kw!(Overflow { Visible "visible", Hidden "hidden", Scroll "scroll", Auto "auto", Clip "clip" });
kw!(FlexDir { Row "row", RowRev "row-reverse", Col "column", ColRev "column-reverse" });
kw!(FlexWrap { No "nowrap", Wrap "wrap", Rev "wrap-reverse" });
kw!(Align { Normal "normal", Auto "auto", Stretch "stretch", Start "start", End "end", Center "center", FlexStart "flex-start",
    FlexEnd "flex-end", SelfStart "self-start", SelfEnd "self-end", Baseline "baseline", LastBaseline "last baseline", Between "space-between",
    Around "space-around", Evenly "space-evenly", Left "left", Right "right" });
kw!(TextAlign { Start "start", Left "left", Right "right", Center "center", Justify "justify", End "end", WebkitCenter "-webkit-center",
    WebkitLeft "-webkit-left", WebkitRight "-webkit-right", MatchParent "match-parent" });
kw!(Transform { None "none", Upper "uppercase", Lower "lowercase", Cap "capitalize", FullWidth "full-width" });
kw!(Collapse { Collapse "collapse", Preserve "preserve", PreserveBreaks "preserve-breaks", BreakSpaces "break-spaces" });
kw!(WordBreak { Normal "normal", BreakAll "break-all", KeepAll "keep-all", BreakWord "break-word" });
kw!(OvWrap { Normal "normal", BreakWord "break-word", Anywhere "anywhere" });
kw!(Vis { Visible "visible", Hidden "hidden", Collapse "collapse" });
kw!(BStyle { None "none", Hidden "hidden", Solid "solid", Dashed "dashed", Dotted "dotted", Double "double", Groove "groove",
    Ridge "ridge", Inset "inset", Outset "outset" });
kw!(Fit { Fill "fill", Contain "contain", Cover "cover", None "none", ScaleDown "scale-down" });
kw!(BoxArea { Border "border-box", Padding "padding-box", Content "content-box", Text "text" });
kw!(Rep { Repeat "repeat", No "no-repeat", Space "space", Round "round" });
kw!(Blend { Normal "normal", Multiply "multiply", Screen "screen", Overlay "overlay", Darken "darken", Lighten "lighten",
    ColorDodge "color-dodge", ColorBurn "color-burn", HardLight "hard-light", SoftLight "soft-light", Difference "difference",
    Exclusion "exclusion", Hue "hue", Saturation "saturation", Color "color", Luminosity "luminosity", PlusLighter "plus-lighter" });
kw!(VAlignKw { Baseline "baseline", Sub "sub", Super "super", TextTop "text-top", TextBottom "text-bottom", Middle "middle", Top "top",
    Bottom "bottom" });
kw!(CType { Normal "normal", Inline "inline-size", Size "size" });

#[derive(Clone, PartialEq, Debug)]
pub enum Size {
    Auto,
    None,
    MinContent,
    MaxContent,
    Fit,
    Stretch,
    L(LenPct),
}
#[derive(Clone, PartialEq, Debug)]
pub enum VAlign {
    K(VAlignKw),
    L(LenPct),
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum LineHeight {
    Normal,
    Num(f32),
    Px(f32),
}
/// Lados na ordem CSS: topo, direita, baixo, esquerda.
pub type Sides<T> = [T; 4];

#[derive(Clone, PartialEq, Debug)]
pub struct Shadow {
    pub x: f32,
    pub y: f32,
    pub blur: f32,
    pub spread: f32,
    pub color: Rgba,
    pub inset: bool,
}
#[derive(Clone, PartialEq, Debug)]
pub struct Inh {
    pub color: Rgba,
    pub family: Rc<[Atom]>,
    pub size: f32,
    pub weight: u16,
    pub italic: bool,
    pub small_caps: bool,
    pub dark: bool,
    pub rtl: bool,
    pub lh: LineHeight,
    pub letter: f32,
    pub word: f32,
    pub align: TextAlign,
    pub transform: Transform,
    pub collapse: Collapse,
    pub nowrap: bool,
    pub break_: WordBreak,
    pub ovwrap: OvWrap,
    pub indent: LenPct,
    pub tab: f32,
    pub vis: Vis,
    pub cursor: Atom,
    pub no_pointer: bool,
    pub no_select: bool,
    pub list_type: Rc<str>,
    pub list_inside: bool,
    pub list_image: Option<Rc<str>>,
    pub collapse_borders: bool,
    pub spacing: (f32, f32),
    pub caption_bottom: bool,
    pub shadow: Option<Rc<[Shadow]>>,
    pub fill: Option<Rgba>,
    /// Propriedades SVG herdáveis, repassadas ao rasterizador vetorial.
    pub svg: Option<Rc<Vec<(Prop, Rc<str>)>>>,
}
#[derive(Clone, PartialEq, Debug)]
pub struct BoxS {
    pub display: Display,
    /// `display` antes da blocificação (posição estática de absolutos).
    pub orig_display: Display,
    pub position: Position,
    pub float: Float,
    pub clear: Clear,
    pub border_box: bool,
    pub w: Size,
    pub h: Size,
    pub min_w: Size,
    pub min_h: Size,
    pub max_w: Size,
    pub max_h: Size,
    pub margin: Sides<Size>,
    pub pad: Sides<LenPct>,
    pub inset: Sides<Size>,
    pub bw: Sides<f32>,
    pub bstyle: Sides<BStyle>,
    pub ox: Overflow,
    pub oy: Overflow,
    pub z: Option<i32>,
    pub fdir: FlexDir,
    pub fwrap: FlexWrap,
    pub grow: f32,
    pub shrink: f32,
    pub basis: Size,
    pub order: i32,
    pub align_items: Align,
    pub align_self: Align,
    pub align_content: Align,
    pub justify_content: Align,
    pub justify_items: Align,
    pub justify_self: Align,
    pub row_gap: LenPct,
    pub col_gap: Option<LenPct>,
    pub valign: VAlign,
    pub ratio: Option<f32>,
    pub fixed_table: bool,
    pub fit: Fit,
    pub fit_pos: (LenPct, LenPct),
    pub ellipsis: bool,
    pub clamp: u32,
    pub cols: u32,
    pub col_w: Option<f32>,
    pub span_all: bool,
    pub ctype: CType,
    pub contain: bool,
    pub no_appearance: bool,
    pub transformed: bool,
    pub cv_hidden: bool,
    pub thin_scrollbar: bool,
}
#[derive(Clone, PartialEq, Debug)]
pub enum Track {
    L(LenPct),
    Fr(f32),
    Auto,
    Min,
    Max,
    Fit(LenPct),
    MinMax(Box<Track>, Box<Track>),
}
#[derive(Clone, PartialEq, Debug)]
pub enum TrackItem {
    One(Track),
    /// `repeat(auto-fill|auto-fit, ...)`: `true` = fit.
    Auto(bool, Vec<Track>),
    Names(Vec<Atom>),
}
#[derive(Clone, PartialEq, Debug, Default)]
pub enum Line {
    #[default]
    Auto,
    N(i32),
    Span(u32),
    Name(Atom, i32),
    SpanName(Atom),
}
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Grid {
    pub cols: Vec<TrackItem>,
    pub rows: Vec<TrackItem>,
    pub auto_cols: Vec<Track>,
    pub auto_rows: Vec<Track>,
    pub areas: Vec<Vec<Atom>>,
    pub flow_col: bool,
    pub dense: bool,
    /// col-start, col-end, row-start, row-end
    pub place: [Line; 4],
}
#[derive(Clone, PartialEq, Debug)]
pub enum Image {
    None,
    Url(Rc<str>),
    Grad(Rc<Gradient>),
}
#[derive(Clone, PartialEq, Debug)]
pub enum GradKind {
    /// ângulo em graus (180 = para baixo)
    Linear(f32),
    /// para canto: (x, y) em {-1, 0, 1}
    Corner(f32, f32),
    Radial { circle: bool, size: u8, dims: Option<(LenPct, LenPct)>, pos: (LenPct, LenPct) },
    Conic { from: f32, pos: (LenPct, LenPct) },
}
#[derive(Clone, PartialEq, Debug)]
pub struct Gradient {
    pub kind: GradKind,
    pub repeat: bool,
    pub stops: Vec<(Rgba, Option<LenPct>)>,
}
#[derive(Clone, PartialEq, Debug)]
pub enum BgSize {
    Auto,
    Cover,
    Contain,
    L(Option<LenPct>, Option<LenPct>),
}
#[derive(Clone, PartialEq, Debug)]
pub struct Layer {
    pub img: Image,
    pub pos: (LenPct, LenPct),
    pub size: BgSize,
    pub rep: (Rep, Rep),
    pub clip: BoxArea,
    pub origin: BoxArea,
    pub fixed: bool,
}
impl Default for Layer {
    fn default() -> Self {
        Layer {
            img: Image::None,
            pos: (LenPct::ZERO, LenPct::ZERO),
            size: BgSize::Auto,
            rep: (Rep::Repeat, Rep::Repeat),
            clip: BoxArea::Border,
            origin: BoxArea::Padding,
            fixed: false,
        }
    }
}
#[derive(Clone, PartialEq, Debug)]
pub enum Tf {
    Translate(LenPct, LenPct),
    Matrix([f32; 6]),
}
#[derive(Clone, PartialEq, Debug)]
pub enum FilterOp {
    Blur(f32),
    /// Matriz de cor 4×5.
    Matrix(Box<[f32; 20]>),
    Shadow(Shadow),
}
#[derive(Clone, PartialEq, Debug)]
pub enum Clip {
    Inset(Sides<LenPct>, LenPct),
    Circle(Option<LenPct>, (LenPct, LenPct)),
    Ellipse(LenPct, LenPct, (LenPct, LenPct)),
    Polygon(Vec<(LenPct, LenPct)>),
    Path(Rc<str>),
    /// `clip: rect(...)` legado, já em px (NaN = auto).
    Rect([f32; 4]),
}
#[derive(Clone, PartialEq, Debug)]
pub struct Paint {
    pub bg: Rgba,
    pub layers: Vec<Layer>,
    pub bcolor: Sides<Rgba>,
    pub radius: [(LenPct, LenPct); 4],
    pub shadow: Vec<Shadow>,
    pub outline: (f32, BStyle, Rgba, f32),
    pub opacity: f32,
    pub tf: Vec<Tf>,
    pub tf_ind: [Option<Tf>; 3],
    pub origin: (LenPct, LenPct),
    pub filter: Vec<FilterOp>,
    pub clip: Option<Clip>,
    pub mask: Option<Layer>,
    pub blend: Blend,
    pub isolate: bool,
    /// 1 sublinhado, 2 sobrelinhado, 4 riscado
    pub deco: u8,
    pub deco_color: Option<Rgba>,
    pub deco_style: u8,
    pub deco_thick: Option<f32>,
    pub deco_off: f32,
    pub will_stack: bool,
}
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Misc {
    pub content: Option<Rc<[Content]>>,
    pub reset: Vec<(Atom, i32)>,
    pub incr: Vec<(Atom, i32)>,
    pub set: Vec<(Atom, i32)>,
    pub cname: Vec<Atom>,
    pub anim: Option<Rc<Anim>>,
    pub trans: Vec<(Atom, f32, f32)>,
}
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Anim {
    pub names: Vec<Atom>,
    pub dur: Vec<f32>,
    pub delay: Vec<f32>,
    pub count: Vec<f32>,
    pub fill: Vec<u8>, // 1 forwards, 2 backwards
    pub rev: Vec<bool>,
}
#[derive(Clone, PartialEq, Debug)]
pub enum Content {
    None,
    Str(Rc<str>),
    Attr(Atom),
    Url(Rc<str>),
    Counter(Atom, Rc<str>),
    Counters(Atom, Rc<str>, Rc<str>),
    Quote(bool),
}
/// Propriedades customizadas: só as próprias, com elo para o pai.
#[derive(Debug, Default)]
pub struct Vars {
    pub parent: Option<Rc<Vars>>,
    pub own: FxMap<Atom, Rc<str>>,
}
impl Vars {
    pub fn get(&self, a: Atom) -> Option<&Rc<str>> {
        let mut v = self;
        loop {
            if let Some(x) = v.own.get(&a) {
                return Some(x);
            }
            v = v.parent.as_deref()?;
        }
    }
}

#[derive(Clone, Debug)]
pub struct Style {
    pub i: Rc<Inh>,
    pub b: Rc<BoxS>,
    pub p: Rc<Paint>,
    pub m: Rc<Misc>,
    pub g: Option<Rc<Grid>>,
    pub vars: Option<Rc<Vars>>,
}

thread_local! {
    static INITIAL: Rc<Style> = Rc::new(Style::make_initial());
}

pub struct Cx<'a> {
    pub parent: &'a Style,
    pub root_size: f32,
    pub vw: f32,
    pub vh: f32,
    pub cq: (f32, f32),
    pub base: &'a str,
    pub dark: bool,
    pub quirks: bool,
}

impl Style {
    pub fn initial() -> Rc<Style> {
        INITIAL.with(|s| s.clone())
    }
    fn make_initial() -> Style {
        let z = || LenPct::ZERO;
        Style {
            i: Rc::new(Inh {
                color: Rgba::BLACK,
                family: Rc::new([Atom::new("serif")]),
                size: 16.0,
                weight: 400,
                italic: false,
                small_caps: false,
                dark: false,
                rtl: false,
                lh: LineHeight::Normal,
                letter: 0.0,
                word: 0.0,
                align: TextAlign::Start,
                transform: Transform::None,
                collapse: Collapse::Collapse,
                nowrap: false,
                break_: WordBreak::Normal,
                ovwrap: OvWrap::Normal,
                indent: z(),
                tab: 8.0,
                vis: Vis::Visible,
                cursor: Atom::new("auto"),
                no_pointer: false,
                no_select: false,
                list_type: "disc".into(),
                list_inside: false,
                list_image: None,
                collapse_borders: false,
                spacing: (0.0, 0.0),
                caption_bottom: false,
                shadow: None,
                fill: None,
                svg: None,
            }),
            b: Rc::new(BoxS {
                display: Display::Inline,
                orig_display: Display::Inline,
                position: Position::Static,
                float: Float::None,
                clear: Clear::None,
                border_box: false,
                w: Size::Auto,
                h: Size::Auto,
                min_w: Size::Auto,
                min_h: Size::Auto,
                max_w: Size::None,
                max_h: Size::None,
                margin: [(); 4].map(|_| Size::L(z())),
                pad: [(); 4].map(|_| z()),
                inset: [(); 4].map(|_| Size::Auto),
                bw: [3.0; 4],
                bstyle: [BStyle::None; 4],
                ox: Overflow::Visible,
                oy: Overflow::Visible,
                z: None,
                fdir: FlexDir::Row,
                fwrap: FlexWrap::No,
                grow: 0.0,
                shrink: 1.0,
                basis: Size::Auto,
                order: 0,
                align_items: Align::Normal,
                align_self: Align::Auto,
                align_content: Align::Normal,
                justify_content: Align::Normal,
                justify_items: Align::Normal,
                justify_self: Align::Auto,
                row_gap: z(),
                col_gap: None,
                valign: VAlign::K(VAlignKw::Baseline),
                ratio: None,
                fixed_table: false,
                fit: Fit::Fill,
                fit_pos: (LenPct::Pct(50.0), LenPct::Pct(50.0)),
                ellipsis: false,
                clamp: 0,
                cols: 0,
                col_w: None,
                span_all: false,
                ctype: CType::Normal,
                contain: false,
                no_appearance: false,
                transformed: false,
                cv_hidden: false,
                thin_scrollbar: false,
            }),
            p: Rc::new(Paint {
                bg: Rgba::TRANSPARENT,
                layers: vec![],
                bcolor: [Rgba::BLACK; 4],
                radius: [(); 4].map(|_| (z(), z())),
                shadow: vec![],
                outline: (3.0, BStyle::None, Rgba::BLACK, 0.0),
                opacity: 1.0,
                tf: vec![],
                tf_ind: [None, None, None],
                origin: (LenPct::Pct(50.0), LenPct::Pct(50.0)),
                filter: vec![],
                clip: None,
                mask: None,
                blend: Blend::Normal,
                isolate: false,
                deco: 0,
                deco_color: None,
                deco_style: 0,
                deco_thick: None,
                deco_off: 0.0,
                will_stack: false,
            }),
            m: Rc::new(Misc::default()),
            g: None,
            vars: None,
        }
    }
    /// Ponto de partida de um filho: herda `i`/`vars`, resto inicial.
    pub fn inherit(parent: &Style) -> Style {
        let init = Style::initial();
        let mut s = Style { i: parent.i.clone(), b: init.b.clone(), p: init.p.clone(), m: init.m.clone(), g: None, vars: parent.vars.clone() };
        if s.i.color != Rgba::BLACK {
            // currentColor é o valor inicial das bordas.
            let c = s.i.color;
            s.pm().bcolor = [c; 4];
        }
        s
    }
    pub fn im(&mut self) -> &mut Inh {
        Rc::make_mut(&mut self.i)
    }
    pub fn bm(&mut self) -> &mut BoxS {
        Rc::make_mut(&mut self.b)
    }
    pub fn pm(&mut self) -> &mut Paint {
        Rc::make_mut(&mut self.p)
    }
    pub fn mm(&mut self) -> &mut Misc {
        Rc::make_mut(&mut self.m)
    }
    pub fn gm(&mut self) -> &mut Grid {
        Rc::make_mut(self.g.get_or_insert_with(Default::default))
    }
    pub fn display(&self) -> Display {
        self.b.display
    }
    /// Largura de borda usada (0 quando o estilo é `none`).
    pub fn border(&self) -> Sides<f32> {
        let mut o = [0.0; 4];
        for (k, x) in o.iter_mut().enumerate() {
            if !matches!(self.b.bstyle[k], BStyle::None | BStyle::Hidden) {
                *x = self.b.bw[k];
            }
        }
        o
    }
    pub fn out_of_flow(&self) -> bool {
        matches!(self.b.position, Position::Absolute | Position::Fixed)
    }
    pub fn positioned(&self) -> bool {
        self.b.position != Position::Static
    }
    pub fn has_tf(&self) -> bool {
        !self.p.tf.is_empty() || self.p.tf_ind.iter().any(|x| x.is_some())
    }
    pub fn stacking(&self) -> bool {
        self.p.opacity < 1.0
            || self.has_tf()
            || !self.p.filter.is_empty()
            || self.p.isolate
            || self.p.will_stack
            || self.p.blend != Blend::Normal
            || self.p.mask.is_some()
            || self.p.clip.is_some() && !matches!(self.p.clip, Some(Clip::Rect(_)))
            || self.b.position == Position::Fixed
            || self.b.position == Position::Sticky
            || self.b.z.is_some() && self.positioned()
    }
    pub fn clips(&self) -> bool {
        self.b.ox != Overflow::Visible || self.b.oy != Overflow::Visible
    }
    pub fn scrolls_y(&self) -> bool {
        matches!(self.b.oy, Overflow::Auto | Overflow::Scroll)
    }
    pub fn units(&self, cx: &Cx) -> Units {
        Units {
            em: self.i.size,
            rem: cx.root_size,
            vw: cx.vw,
            vh: cx.vh,
            lh: self.line_height(),
            cqw: cx.cq.0,
            cqh: cx.cq.1,
        }
    }
    pub fn line_height(&self) -> f32 {
        match self.i.lh {
            LineHeight::Normal => self.i.size * 1.15,
            LineHeight::Num(n) => n * self.i.size,
            LineHeight::Px(v) => v,
        }
    }

    /// Aplica as declarações casadas, da menos para a mais específica.
    pub fn cascade(&mut self, cx: &Cx, blocks: &[(&Block, bool)]) {
        // 0: propriedades customizadas
        let mut own: FxMap<Atom, Rc<str>> = FxMap::default();
        for imp in [false, true] {
            for (b, only_imp) in blocks {
                if *only_imp != imp {
                    continue;
                }
                for d in b.decls.iter().filter(|d| d.prop == Prop::Custom && d.imp == imp) {
                    own.insert(d.name, b.val(d).into());
                }
            }
        }
        if !own.is_empty() {
            let par = self.vars.clone();
            own.retain(|k, v| match &**v {
                "inherit" | "unset" => false,
                v => !(v.starts_with("var(") && v == format!("var({})", k.s())),
            });
            let mut v = Vars { parent: par, own };
            let needs: Vec<Atom> = v.own.iter().filter(|x| x.1.contains("var(")).map(|x| *x.0).collect();
            let mut done = vec![];
            for k in needs {
                let raw = v.own[&k].clone();
                done.push((k, subst(&raw, Some(&v), &mut vec![k])));
            }
            for (k, r) in done {
                match r {
                    Some(s) => {
                        v.own.insert(k, s.into());
                    }
                    // Inválido em tempo de cálculo: valor garantidamente inválido.
                    None => {
                        v.own.insert(k, "\u{0}".into());
                    }
                }
            }
            self.vars = Some(Rc::new(v));
        }
        for early in [true, false] {
            for imp in [false, true] {
                for (b, only_imp) in blocks {
                    if *only_imp != imp {
                        continue;
                    }
                    for d in &b.decls {
                        if d.imp != imp || (d.prop as u16) < Prop::Color as u16 {
                            continue;
                        }
                        let is_early = (d.prop as u16) < Prop::All as u16;
                        if d.prop != Prop::All && is_early != early {
                            continue;
                        }
                        self.decl(cx, b, d, early);
                    }
                }
            }
        }
        self.finish(cx);
    }
    fn decl(&mut self, cx: &Cx, b: &Block, d: &Decl, early: bool) {
        let v = b.val(d);
        let cx = &Cx { base: &b.src.base, ..*cx };
        if d.prop == Prop::All {
            let init = Style::initial();
            let par = match v {
                "initial" => &*init,
                _ => cx.parent,
            };
            if early {
                let i = self.im();
                (i.color, i.size, i.lh, i.rtl) = (par.i.color, par.i.size, par.i.lh, par.i.rtl);
            } else {
                let keep = self.i.clone();
                self.i = par.i.clone();
                let i = self.im();
                (i.color, i.size, i.lh, i.rtl) = (keep.color, keep.size, keep.lh, keep.rtl);
                self.b = init.b.clone();
                self.p = init.p.clone();
                self.m = init.m.clone();
                self.g = None;
            }
            return;
        }
        if v.contains("var(") {
            match subst(v, self.vars.as_deref(), &mut vec![]) {
                Some(s) => {
                    let s = s.trim();
                    if s.is_empty() || !self.set(cx, d.prop, s) {
                        self.wide(cx, d.prop, "unset");
                    }
                }
                None => self.wide(cx, d.prop, "unset"),
            }
        } else {
            self.set(cx, d.prop, v);
        }
    }
    /// Palavras-chave globais.
    fn wide(&mut self, cx: &Cx, p: Prop, k: &str) {
        let p = canonical(p, self.i.rtl);
        let l = longhands(p);
        if !l.is_empty() {
            for x in l {
                self.wide(cx, *x, k);
            }
            return;
        }
        let init = Style::initial();
        let from: &Style = match k {
            "inherit" => cx.parent,
            "initial" => &init,
            _ if inherited(p) => cx.parent,
            _ => &init,
        };
        self.copy(from, p);
    }
    pub fn set(&mut self, cx: &Cx, p: Prop, v: &str) -> bool {
        if matches!(v.len(), 5 | 6 | 7 | 12) {
            let l = v.to_ascii_lowercase();
            if matches!(l.as_str(), "inherit" | "initial" | "unset" | "revert" | "revert-layer") {
                self.wide(cx, p, &l);
                return true;
            }
        }
        self.apply(cx, canonical(p, self.i.rtl), v).is_some()
    }
    fn color(&self, cx: &Cx, v: &str) -> Option<Rgba> {
        color::parse(v, self.i.color, self.i.dark || cx.dark && self.i.dark)
    }
    fn apply(&mut self, cx: &Cx, p: Prop, v: &str) -> Option<()> {
        use Prop as P;
        let u = self.units(cx);
        let low;
        let lv: &str = if v.bytes().any(|c| c.is_ascii_uppercase()) {
            low = v.to_ascii_lowercase();
            &low
        } else {
            v
        };
        macro_rules! four {
            ($f:expr, $slot:expr) => {{
                let q = parts(v);
                let mut o = Vec::with_capacity(4);
                for x in &q {
                    o.push($f(x)?);
                }
                if o.is_empty() || o.len() > 4 {
                    return None;
                }
                for k in 0..4 {
                    let i = [[0, 0, 0, 0], [0, 1, 0, 1], [0, 1, 2, 1], [0, 1, 2, 3]][o.len() - 1][k];
                    $slot[k] = o[i].clone();
                }
            }};
        }
        macro_rules! two {
            ($f:expr, $slot:expr, $a:expr, $b:expr) => {{
                let q = parts(v);
                let x = $f(q.first()?)?;
                let y = match q.get(1) {
                    Some(y) => $f(y)?,
                    None => x.clone(),
                };
                $slot[$a] = x;
                $slot[$b] = y;
            }};
        }
        let len = |s: &str| length_q(s, &u, cx.quirks && false);
        let size = |s: &str| -> Option<Size> {
            Some(match s {
                "auto" => Size::Auto,
                "none" => Size::None,
                "min-content" | "-moz-min-content" | "-webkit-min-content" => Size::MinContent,
                "max-content" | "intrinsic" | "-moz-max-content" | "-webkit-max-content" => Size::MaxContent,
                "fit-content" | "-moz-fit-content" | "-webkit-fit-content" => Size::Fit,
                "-webkit-fill-available" | "-moz-available" | "stretch" | "fill-available" => Size::Stretch,
                s if s.starts_with("fit-content(") => Size::Fit,
                s => Size::L(length_q(s, &u, cx.quirks)?),
            })
        };
        let pad = |s: &str| length_q(s, &u, cx.quirks).filter(|l| !matches!(l, LenPct::Px(v) | LenPct::Pct(v) if *v < 0.0));
        let margin = |s: &str| -> Option<Size> { if s == "auto" { Some(Size::Auto) } else { Some(Size::L(length_q(s, &u, cx.quirks)?)) } };
        let bw = |s: &str| -> Option<f32> {
            Some(match s {
                "thin" => 1.0,
                "medium" => 3.0,
                "thick" => 5.0,
                s => {
                    let v = length(s, &u)?.resolve(0.0);
                    if v > 0.0 && v < 1.0 {
                        1.0
                    } else {
                        v.max(0.0).floor()
                    }
                }
            })
        };
        let align = |s: &str| -> Option<Align> {
            let s = s.trim_start_matches("safe ").trim_start_matches("unsafe ").trim_start_matches("first ").trim_start_matches("legacy ");
            Align::parse(s)
        };
        match p {
            P::Color => {
                let c = color::parse(v, cx.parent.i.color, self.i.dark)?;
                let old = self.i.color;
                self.im().color = c;
                if self.p.bcolor == [old; 4] {
                    self.pm().bcolor = [c; 4];
                }
            }
            P::WebkitTextFillColor => {
                let c = self.color(cx, v)?;
                self.im().fill = Some(c)
            }
            P::ColorScheme => {
                let d = lv.contains("dark") && (cx.dark || !lv.contains("light"));
                if self.i.dark != d {
                    self.im().dark = d;
                }
            }
            P::FontSize => {
                let ps = cx.parent.i.size;
                let s = font_size(lv, ps, &Units { em: ps, ..u })?;
                self.im().size = s;
            }
            P::LineHeight => {
                let l = line_height(lv, self.i.size, &u)?;
                self.im().lh = l;
            }
            P::Direction => self.im().rtl = lv == "rtl",
            P::Font => {
                if matches!(lv, "caption" | "icon" | "menu" | "message-box" | "small-caption" | "status-bar") {
                    let i = self.im();
                    i.size = 13.333;
                    i.family = Rc::new([Atom::new("system-ui")]);
                    return Some(());
                }
                let q = parts(v);
                let ps = cx.parent.i.size;
                let (mut it, mut wt, mut sc) = (false, 400, false);
                let mut k = 0;
                let mut sz = None;
                while k < q.len() {
                    let l = q[k].to_ascii_lowercase();
                    match l.as_str() {
                        "normal" => {}
                        "italic" | "oblique" => it = true,
                        "small-caps" => sc = true,
                        "bold" => wt = 700,
                        "bolder" => wt = bolder(cx.parent.i.weight),
                        "lighter" => wt = lighter(cx.parent.i.weight),
                        "condensed" | "expanded" | "semi-condensed" | "semi-expanded" | "extra-condensed" => {}
                        l => {
                            if let Some((n, "")) = number(l) {
                                if (1.0..=1000.0).contains(&n) && n != 0.0 {
                                    wt = n as u16;
                                    k += 1;
                                    continue;
                                }
                            }
                            sz = Some(font_size(l, ps, &Units { em: ps, ..u })?);
                            k += 1;
                            break;
                        }
                    }
                    k += 1;
                }
                let sz = sz?;
                let mut lh = LineHeight::Normal;
                if q.get(k) == Some(&"/") {
                    lh = line_height(&q.get(k + 1)?.to_ascii_lowercase(), sz, &Units { em: sz, ..u })?;
                    k += 2;
                }
                let rest = q.get(k)?;
                let off = rest.as_ptr() as usize - v.as_ptr() as usize;
                let fam = families(&v[off..]);
                let i = self.im();
                i.size = sz;
                i.lh = lh;
                i.italic = it;
                i.weight = wt;
                i.small_caps = sc;
                i.family = fam;
            }
            P::FontFamily => self.im().family = families(v),
            P::FontWeight => {
                let w = match lv {
                    "normal" => 400,
                    "bold" => 700,
                    "bolder" => bolder(cx.parent.i.weight),
                    "lighter" => lighter(cx.parent.i.weight),
                    s => num(s).filter(|n| (1.0..=1000.0).contains(n))? as u16,
                };
                self.im().weight = w
            }
            P::FontStyle => self.im().italic = lv.starts_with("italic") || lv.starts_with("oblique"),
            P::FontVariant | P::FontVariantCaps => self.im().small_caps = lv.contains("small-caps"),
            P::LetterSpacing => {
                let l = if lv == "normal" { 0.0 } else { len(lv)?.resolve(self.i.size) };
                self.im().letter = l
            }
            P::WordSpacing => {
                let l = if lv == "normal" { 0.0 } else { len(lv)?.resolve(self.i.size) };
                self.im().word = l
            }
            P::TextAlign => {
                let mut a = TextAlign::parse(lv)?;
                if a == TextAlign::MatchParent {
                    a = cx.parent.i.align;
                }
                self.im().align = a
            }
            P::TextTransform => {
                let t = lv.split(' ').find_map(Transform::parse)?;
                self.im().transform = t
            }
            P::TextIndent => {
                let l = len(parts(lv).first()?)?;
                self.im().indent = l
            }
            P::WhiteSpace => {
                let (c, n) = match lv {
                    "normal" => (Collapse::Collapse, false),
                    "nowrap" => (Collapse::Collapse, true),
                    "pre" => (Collapse::Preserve, true),
                    "pre-wrap" | "-moz-pre-wrap" => (Collapse::Preserve, false),
                    "pre-line" => (Collapse::PreserveBreaks, false),
                    "break-spaces" => (Collapse::BreakSpaces, false),
                    s => {
                        let mut c = Collapse::Collapse;
                        let mut n = false;
                        for x in s.split(' ') {
                            match (x, Collapse::parse(x)) {
                                ("nowrap", _) => n = true,
                                ("wrap", _) => n = false,
                                (_, Some(k)) => c = k,
                                _ => return None,
                            }
                        }
                        (c, n)
                    }
                };
                let i = self.im();
                i.collapse = c;
                i.nowrap = n;
            }
            P::WhiteSpaceCollapse => self.im().collapse = Collapse::parse(lv)?,
            P::TextWrap | P::TextWrapMode => self.im().nowrap = lv.split(' ').any(|x| x == "nowrap"),
            P::WordBreak => self.im().break_ = WordBreak::parse(lv)?,
            P::OverflowWrap => self.im().ovwrap = OvWrap::parse(lv)?,
            P::TabSize => {
                let t = number(lv)?.0;
                self.im().tab = t
            }
            P::TextShadow => {
                let s = self.shadows(cx, v, &u)?;
                self.im().shadow = if s.is_empty() { None } else { Some(s.into()) }
            }
            P::Visibility => self.im().vis = Vis::parse(lv)?,
            P::Cursor => {
                let c = split(lv, b',').last().copied()?;
                self.im().cursor = Atom::new(c)
            }
            P::PointerEvents => self.im().no_pointer = lv == "none",
            P::UserSelect => self.im().no_select = lv == "none",
            P::ListStyleType => {
                let t = if v.starts_with(['"', '\'']) { format!("\"{}", unquote(v)) } else { lv.to_string() };
                self.im().list_type = t.into()
            }
            P::ListStylePosition => self.im().list_inside = lv == "inside",
            P::ListStyleImage => {
                let i = url(v).map(|x| join(cx.base, &x));
                self.im().list_image = i
            }
            P::ListStyle => {
                let (mut ty, mut ins, mut img): (Rc<str>, _, _) = ("disc".into(), false, None);
                for x in parts(v) {
                    if let Some(x) = url(x) {
                        img = Some(join(cx.base, &x));
                    } else {
                        match x.to_ascii_lowercase().as_str() {
                            "inside" => ins = true,
                            "outside" => ins = false,
                            l => ty = if x.starts_with(['"', '\'']) { format!("\"{}", unquote(x)).into() } else { l.into() },
                        }
                    }
                }
                let i = self.im();
                (i.list_type, i.list_inside, i.list_image) = (ty, ins, img);
            }
            P::BorderCollapse => self.im().collapse_borders = lv == "collapse",
            P::BorderSpacing => {
                let q = parts(lv);
                let a = len(q.first()?)?.resolve(0.0);
                let b = q.get(1).and_then(|x| len(x)).map_or(a, |x| x.resolve(0.0));
                self.im().spacing = (a, b)
            }
            P::CaptionSide => self.im().caption_bottom = lv == "bottom",
            P::Fill | P::FillOpacity | P::FillRule | P::Stroke | P::StrokeWidth | P::StrokeOpacity | P::StrokeLinecap | P::StrokeLinejoin
            | P::StrokeDasharray | P::StrokeDashoffset | P::TextAnchor => {
                let val: Rc<str> = if matches!(p, P::Fill | P::Stroke) && lv != "none" && !lv.starts_with("url(") {
                    if lv.starts_with("context-") {
                        return None;
                    }
                    self.color(cx, v)?.css().into()
                } else {
                    v.into()
                };
                let mut l = self.i.svg.as_deref().cloned().unwrap_or_default();
                match l.iter_mut().find(|x| x.0 == p) {
                    Some(x) => x.1 = val,
                    None => l.push((p, val)),
                }
                self.im().svg = Some(Rc::new(l));
            }

            P::Display => {
                let d = Display::parse(lv).or(match lv {
                    "-webkit-flex" | "-ms-flexbox" | "block flex" => Some(Display::Flex),
                    "-webkit-inline-flex" | "inline flex" => Some(Display::InlineFlex),
                    "block grid" => Some(Display::Grid),
                    "inline grid" => Some(Display::InlineGrid),
                    "block flow" => Some(Display::Block),
                    "block flow-root" => Some(Display::FlowRoot),
                    "inline flow-root" => Some(Display::InlineBlock),
                    "math" => Some(Display::Inline),
                    _ => None,
                })?;
                let b = self.bm();
                b.display = d;
                b.orig_display = d;
            }
            P::Position => {
                self.bm().position = if lv == "-webkit-sticky" { Position::Sticky } else { Position::parse(lv)? }
            }
            P::Float => {
                self.bm().float = match lv {
                    "inline-start" => Float::Left,
                    "inline-end" => Float::Right,
                    s => Float::parse(s)?,
                }
            }
            P::Clear => self.bm().clear = Clear::parse(lv)?,
            P::Width => self.bm().w = size(lv)?,
            P::Height => self.bm().h = size(lv)?,
            P::MinWidth => self.bm().min_w = size(lv)?,
            P::MinHeight => self.bm().min_h = size(lv)?,
            P::MaxWidth => self.bm().max_w = size(lv)?,
            P::MaxHeight => self.bm().max_h = size(lv)?,
            P::Margin => {
                let mut m = self.b.margin.clone();
                four!(margin, m);
                self.bm().margin = m
            }
            P::MarginTop => self.bm().margin[0] = margin(lv)?,
            P::MarginRight => self.bm().margin[1] = margin(lv)?,
            P::MarginBottom => self.bm().margin[2] = margin(lv)?,
            P::MarginLeft => self.bm().margin[3] = margin(lv)?,
            P::MarginInline => two!(margin, self.bm().margin, 3, 1),
            P::MarginBlock => two!(margin, self.bm().margin, 0, 2),
            P::Padding => {
                let mut m = self.b.pad.clone();
                four!(pad, m);
                self.bm().pad = m
            }
            P::PaddingTop => self.bm().pad[0] = pad(lv)?,
            P::PaddingRight => self.bm().pad[1] = pad(lv)?,
            P::PaddingBottom => self.bm().pad[2] = pad(lv)?,
            P::PaddingLeft => self.bm().pad[3] = pad(lv)?,
            P::PaddingInline => two!(pad, self.bm().pad, 3, 1),
            P::PaddingBlock => two!(pad, self.bm().pad, 0, 2),
            P::Inset => {
                let mut m = self.b.inset.clone();
                four!(margin, m);
                self.bm().inset = m
            }
            P::Top => self.bm().inset[0] = margin(lv)?,
            P::Right => self.bm().inset[1] = margin(lv)?,
            P::Bottom => self.bm().inset[2] = margin(lv)?,
            P::Left => self.bm().inset[3] = margin(lv)?,
            P::InsetInline => two!(margin, self.bm().inset, 3, 1),
            P::InsetBlock => two!(margin, self.bm().inset, 0, 2),
            P::BoxSizing => self.bm().border_box = lv == "border-box",
            P::Overflow => {
                let q = parts(lv);
                let f = |s: &str| if s == "overlay" { Some(Overflow::Auto) } else { Overflow::parse(s) };
                let a = f(q.first()?)?;
                let b = q.get(1).map_or(Some(a), |x| f(x))?;
                let m = self.bm();
                m.ox = a;
                m.oy = b
            }
            P::OverflowX => self.bm().ox = if lv == "overlay" { Overflow::Auto } else { Overflow::parse(lv)? },
            P::OverflowY => self.bm().oy = if lv == "overlay" { Overflow::Auto } else { Overflow::parse(lv)? },
            P::ZIndex => self.bm().z = if lv == "auto" { None } else { Some(num(lv)? as i32) },
            P::Flex => {
                let q = parts(lv);
                let (mut g, mut s, mut b) = (1.0, 1.0, Size::L(LenPct::ZERO));
                match lv {
                    "none" => (g, s, b) = (0.0, 0.0, Size::Auto),
                    "auto" => b = Size::Auto,
                    _ => {
                        let mut n = 0;
                        for x in q {
                            if let (Some(v), true) = (num(x), n < 2) {
                                if n == 0 {
                                    g = v
                                } else {
                                    s = v
                                }
                                n += 1;
                            } else if x == "content" {
                                b = Size::MaxContent
                            } else {
                                b = size(x)?
                            }
                        }
                    }
                }
                let m = self.bm();
                (m.grow, m.shrink, m.basis) = (g.max(0.0), s.max(0.0), b)
            }
            P::FlexGrow => self.bm().grow = num(lv)?.max(0.0),
            P::FlexShrink => self.bm().shrink = num(lv)?.max(0.0),
            P::FlexBasis => self.bm().basis = if lv == "content" { Size::MaxContent } else { size(lv)? },
            P::FlexFlow => {
                let m = self.bm();
                for x in parts(lv) {
                    if let Some(d) = FlexDir::parse(x) {
                        m.fdir = d
                    } else {
                        m.fwrap = FlexWrap::parse(x)?
                    }
                }
            }
            P::FlexDirection => self.bm().fdir = FlexDir::parse(lv)?,
            P::FlexWrap => self.bm().fwrap = FlexWrap::parse(lv)?,
            P::Order => self.bm().order = num(lv)? as i32,
            P::AlignItems => self.bm().align_items = align(lv)?,
            P::AlignSelf => self.bm().align_self = align(lv)?,
            P::AlignContent => self.bm().align_content = align(lv)?,
            P::JustifyContent => self.bm().justify_content = align(lv)?,
            P::JustifyItems => self.bm().justify_items = if lv == "legacy" { Align::Normal } else { align(lv)? },
            P::JustifySelf => self.bm().justify_self = align(lv)?,
            P::PlaceItems | P::PlaceContent | P::PlaceSelf => {
                let q = parts(lv);
                let a = align(q.first()?)?;
                let b = q.get(1).map_or(Some(a), |x| align(x))?;
                let m = self.bm();
                match p {
                    P::PlaceItems => (m.align_items, m.justify_items) = (a, b),
                    P::PlaceContent => (m.align_content, m.justify_content) = (a, b),
                    _ => (m.align_self, m.justify_self) = (a, b),
                }
            }
            P::Gap | P::GridGap => {
                let q = parts(lv);
                let f = |x: &str| if x == "normal" { Some(LenPct::ZERO) } else { pad(x) };
                let a = f(q.first()?)?;
                let b = q.get(1).map_or(Some(a.clone()), |x| f(x))?;
                let m = self.bm();
                m.row_gap = a;
                m.col_gap = Some(b)
            }
            P::RowGap => self.bm().row_gap = if lv == "normal" { LenPct::ZERO } else { pad(lv)? },
            P::ColumnGap => self.bm().col_gap = if lv == "normal" { None } else { Some(pad(lv)?) },
            P::GridTemplateColumns => {
                let t = tracks(v, &u)?;
                self.gm().cols = t
            }
            P::GridTemplateRows => {
                let t = tracks(v, &u)?;
                self.gm().rows = t
            }
            P::GridTemplateAreas => {
                let a = areas(v);
                self.gm().areas = a
            }
            P::GridAutoRows => {
                let t = tracks(v, &u)?;
                self.gm().auto_rows = flat(t)
            }
            P::GridAutoColumns => {
                let t = tracks(v, &u)?;
                self.gm().auto_cols = flat(t)
            }
            P::GridAutoFlow => {
                let g = self.gm();
                g.flow_col = lv.contains("column");
                g.dense = lv.contains("dense")
            }
            P::GridTemplate | P::Grid => {
                if lv == "none" {
                    let g = self.gm();
                    g.cols.clear();
                    g.rows.clear();
                    g.areas.clear();
                    return Some(());
                }
                let sl = split(v, b'/');
                if v.contains(['"', '\'']) {
                    // linhas com áreas: "a b" 40px "c d" auto / 1fr 2fr
                    let mut rows = vec![];
                    let mut ar = vec![];
                    let mut pend = false;
                    for x in parts(sl[0]) {
                        if x.starts_with(['"', '\'']) {
                            if pend {
                                rows.push(TrackItem::One(Track::Auto));
                            }
                            ar.extend(areas(x));
                            pend = true;
                        } else if x.starts_with('[') {
                            if pend {
                                rows.push(TrackItem::One(Track::Auto));
                                pend = false;
                            }
                            rows.extend(tracks(x, &u)?);
                        } else {
                            rows.extend(tracks(x, &u)?);
                            pend = false;
                        }
                    }
                    if pend {
                        rows.push(TrackItem::One(Track::Auto));
                    }
                    let cols = sl.get(1).map_or(Some(vec![]), |c| tracks(c, &u))?;
                    let g = self.gm();
                    (g.rows, g.cols, g.areas) = (rows, cols, ar);
                } else {
                    let c = sl.get(1)?;
                    if sl[0].contains("auto-flow") {
                        let cols = tracks(c, &u)?;
                        let r = sl[0].replace("auto-flow", "").replace("dense", "");
                        let ar = if r.trim().is_empty() { vec![] } else { flat(tracks(&r, &u)?) };
                        let g = self.gm();
                        (g.cols, g.auto_rows, g.flow_col) = (cols, ar, false);
                    } else if c.contains("auto-flow") {
                        let rows = tracks(sl[0], &u)?;
                        let r = c.replace("auto-flow", "").replace("dense", "");
                        let ac = if r.trim().is_empty() { vec![] } else { flat(tracks(&r, &u)?) };
                        let g = self.gm();
                        (g.rows, g.auto_cols, g.flow_col) = (rows, ac, true);
                    } else {
                        let (r, c) = (tracks(sl[0], &u)?, tracks(c, &u)?);
                        let g = self.gm();
                        (g.rows, g.cols) = (r, c);
                        g.areas.clear();
                    }
                }
            }
            P::GridColumnStart => {
                let l = line(v)?;
                self.gm().place[0] = l
            }
            P::GridColumnEnd => {
                let l = line(v)?;
                self.gm().place[1] = l
            }
            P::GridRowStart => {
                let l = line(v)?;
                self.gm().place[2] = l
            }
            P::GridRowEnd => {
                let l = line(v)?;
                self.gm().place[3] = l
            }
            P::GridColumn | P::GridRow => {
                let q = split(v, b'/');
                let a = line(q[0])?;
                let b = match q.get(1) {
                    Some(x) => line(x)?,
                    None => end_default(&a),
                };
                let o = if p == P::GridColumn { 0 } else { 2 };
                let g = self.gm();
                g.place[o] = a;
                g.place[o + 1] = b;
            }
            P::GridArea => {
                let q: Vec<Line> = split(v, b'/').into_iter().map(line).collect::<Option<_>>()?;
                let rs = q[0].clone();
                let cs = q.get(1).cloned().unwrap_or_else(|| end_default(&rs));
                let re = q.get(2).cloned().unwrap_or_else(|| end_default(&rs));
                let ce = q.get(3).cloned().unwrap_or_else(|| end_default(&cs));
                self.gm().place = [cs, ce, rs, re];
            }
            P::VerticalAlign => {
                self.bm().valign = match VAlignKw::parse(lv) {
                    Some(k) => VAlign::K(k),
                    None => VAlign::L(match len(lv)? {
                        LenPct::Pct(p) => LenPct::Px(p / 100.0 * self.line_height()),
                        l => l,
                    }),
                }
            }
            P::AspectRatio => {
                let q: Vec<&str> = parts(lv).into_iter().filter(|x| *x != "auto").collect();
                self.bm().ratio = if q.is_empty() {
                    None
                } else {
                    let a = num(q[0])?;
                    let b = q.get(2).map_or(Some(1.0), |x| num(x))?;
                    (a > 0.0 && b > 0.0).then_some(a / b)
                }
            }
            P::TableLayout => self.bm().fixed_table = lv == "fixed",
            P::ObjectFit => self.bm().fit = Fit::parse(lv)?,
            P::ObjectPosition => self.bm().fit_pos = position(lv, &u)?,
            P::Columns | P::ColumnCount | P::ColumnWidth => {
                for x in parts(lv) {
                    if x == "auto" {
                        if p == P::ColumnCount {
                            self.bm().cols = 0;
                        } else if p == P::ColumnWidth {
                            self.bm().col_w = None;
                        }
                    } else if let Some((n, "")) = number(x) {
                        self.bm().cols = n as u32
                    } else {
                        let w = len(x)?.resolve(0.0);
                        self.bm().col_w = Some(w)
                    }
                }
            }
            P::ColumnSpan => self.bm().span_all = lv == "all",
            P::WebkitLineClamp => self.bm().clamp = if lv == "none" { 0 } else { num(lv)? as u32 },
            P::TextOverflow => self.bm().ellipsis = lv.contains("ellipsis"),
            P::Contain => self.bm().contain = lv.contains("layout") || lv.contains("paint") || lv.contains("strict") || lv.contains("content"),
            P::ContentVisibility => self.bm().cv_hidden = lv == "hidden",
            P::ScrollbarWidth => self.bm().thin_scrollbar = lv != "auto",
            P::ContainerType => self.bm().ctype = lv.split(' ').find_map(CType::parse)?,
            P::ContainerName => {
                self.mm().cname = if lv == "none" { vec![] } else { v.split_whitespace().map(Atom::new).collect() }
            }
            P::Container => {
                let q = split(v, b'/');
                self.mm().cname = if q[0] == "none" { vec![] } else { q[0].split_whitespace().map(Atom::new).collect() };
                self.bm().ctype = q.get(1).and_then(|x| CType::parse(x)).unwrap_or_default();
            }
            P::Appearance => self.bm().no_appearance = lv == "none",
            P::Content => {
                if matches!(lv, "normal") {
                    self.mm().content = None;
                } else if lv == "none" {
                    self.mm().content = Some(Rc::new([Content::None]));
                } else {
                    let mut o = vec![];
                    for x in parts(v) {
                        if x == "/" {
                            break;
                        }
                        if x.starts_with(['"', '\'']) {
                            o.push(Content::Str(unquote(x).into()));
                        } else if let Some(x) = url(x) {
                            o.push(Content::Url(join(cx.base, &x)));
                        } else if let Some((n, a)) = func(x) {
                            let q = split(a, b',');
                            match n {
                                "attr" => o.push(Content::Attr(Atom::new(q[0].split(' ').next().unwrap_or("")))),
                                "counter" => o.push(Content::Counter(Atom::new(q[0]), q.get(1).copied().unwrap_or("decimal").into())),
                                "counters" => o.push(Content::Counters(
                                    Atom::new(q[0]),
                                    unquote(q.get(1)?).into(),
                                    q.get(2).copied().unwrap_or("decimal").into(),
                                )),
                                _ => return None,
                            }
                        } else {
                            match x {
                                "open-quote" => o.push(Content::Quote(true)),
                                "close-quote" => o.push(Content::Quote(false)),
                                "no-open-quote" | "no-close-quote" => {}
                                _ => return None,
                            }
                        }
                    }
                    self.mm().content = Some(o.into());
                }
            }
            P::CounterReset | P::CounterIncrement | P::CounterSet => {
                let d = if p == P::CounterIncrement { 1 } else { 0 };
                let mut l: Vec<(Atom, i32)> = vec![];
                if lv != "none" {
                    for x in parts(v) {
                        match num(x) {
                            Some(n) => l.last_mut()?.1 = n as i32,
                            None => l.push((Atom::new(x), d)),
                        }
                    }
                }
                let m = self.mm();
                match p {
                    P::CounterReset => m.reset = l,
                    P::CounterIncrement => m.incr = l,
                    _ => m.set = l,
                }
            }

            P::Border | P::BorderTop | P::BorderRight | P::BorderBottom | P::BorderLeft | P::BorderInline | P::BorderBlock | P::Outline => {
                let (mut w, mut s, mut c) = (3.0, BStyle::None, self.i.color);
                for x in parts(v) {
                    let l = x.to_ascii_lowercase();
                    if let Some(k) = BStyle::parse(&l) {
                        s = k
                    } else if let Some(k) = bw(&l) {
                        w = k
                    } else if l == "auto" && p == P::Outline {
                        s = BStyle::Solid
                    } else {
                        c = self.color(cx, x)?
                    }
                }
                if p == P::Outline {
                    let o = &mut self.pm().outline;
                    (o.0, o.1, o.2) = (w, s, c);
                    return Some(());
                }
                let sides: &[usize] = match p {
                    P::Border => &[0, 1, 2, 3],
                    P::BorderTop => &[0],
                    P::BorderRight => &[1],
                    P::BorderBottom => &[2],
                    P::BorderLeft => &[3],
                    P::BorderInline => &[1, 3],
                    _ => &[0, 2],
                };
                for &k in sides {
                    let b = self.bm();
                    b.bw[k] = w;
                    b.bstyle[k] = s;
                    if self.p.bcolor[k] != c {
                        self.pm().bcolor[k] = c;
                    }
                }
            }
            P::BorderWidth => {
                let mut m = self.b.bw;
                four!(bw, m);
                self.bm().bw = m
            }
            P::BorderTopWidth => self.bm().bw[0] = bw(lv)?,
            P::BorderRightWidth => self.bm().bw[1] = bw(lv)?,
            P::BorderBottomWidth => self.bm().bw[2] = bw(lv)?,
            P::BorderLeftWidth => self.bm().bw[3] = bw(lv)?,
            P::BorderInlineWidth => two!(bw, self.bm().bw, 3, 1),
            P::BorderBlockWidth => two!(bw, self.bm().bw, 0, 2),
            P::BorderStyle => {
                let mut m = self.b.bstyle;
                four!(|x: &str| BStyle::parse(x), m);
                self.bm().bstyle = m
            }
            P::BorderTopStyle => self.bm().bstyle[0] = BStyle::parse(lv)?,
            P::BorderRightStyle => self.bm().bstyle[1] = BStyle::parse(lv)?,
            P::BorderBottomStyle => self.bm().bstyle[2] = BStyle::parse(lv)?,
            P::BorderLeftStyle => self.bm().bstyle[3] = BStyle::parse(lv)?,
            P::BorderInlineStyle => two!(BStyle::parse, self.bm().bstyle, 3, 1),
            P::BorderBlockStyle => two!(BStyle::parse, self.bm().bstyle, 0, 2),
            P::BorderColor => {
                let mut m = self.p.bcolor;
                four!(|x: &str| self.color(cx, x), m);
                self.pm().bcolor = m
            }
            P::BorderTopColor => {
                let c = self.color(cx, v)?;
                self.pm().bcolor[0] = c
            }
            P::BorderRightColor => {
                let c = self.color(cx, v)?;
                self.pm().bcolor[1] = c
            }
            P::BorderBottomColor => {
                let c = self.color(cx, v)?;
                self.pm().bcolor[2] = c
            }
            P::BorderLeftColor => {
                let c = self.color(cx, v)?;
                self.pm().bcolor[3] = c
            }
            P::BorderInlineColor | P::BorderBlockColor => {
                let q = parts(v);
                let a = self.color(cx, q.first()?)?;
                let b = q.get(1).map_or(Some(a), |x| self.color(cx, x))?;
                let m = self.pm();
                if p == P::BorderInlineColor {
                    (m.bcolor[3], m.bcolor[1]) = (a, b)
                } else {
                    (m.bcolor[0], m.bcolor[2]) = (a, b)
                }
            }
            P::BorderRadius => {
                let sl = split(lv, b'/');
                let f = |s: &str| -> Option<[LenPct; 4]> {
                    let q: Vec<LenPct> = parts(s).into_iter().map(|x| length(x, &u)).collect::<Option<_>>()?;
                    if q.is_empty() || q.len() > 4 {
                        return None;
                    }
                    let g = |i: usize| q.get(i).or_else(|| if i == 3 { q.get(1) } else { None }).unwrap_or(&q[0]).clone();
                    Some([g(0), g(1), g(2), g(3)])
                };
                let h = f(sl[0])?;
                let w = sl.get(1).map_or(Some(h.clone()), |x| f(x))?;
                let [a, b, c, d] = h;
                let [e, g, i, j] = w;
                self.pm().radius = [(a, e), (b, g), (c, i), (d, j)];
            }
            P::BorderTopLeftRadius | P::BorderTopRightRadius | P::BorderBottomRightRadius | P::BorderBottomLeftRadius => {
                let q = parts(lv);
                let a = len(q.first()?)?;
                let b = q.get(1).map_or(Some(a.clone()), |x| len(x))?;
                let k = match p {
                    P::BorderTopLeftRadius => 0,
                    P::BorderTopRightRadius => 1,
                    P::BorderBottomRightRadius => 2,
                    _ => 3,
                };
                self.pm().radius[k] = (a, b)
            }

            P::BackgroundColor => {
                let c = self.color(cx, v)?;
                self.pm().bg = c
            }
            P::Background => {
                let mut ls = vec![];
                let mut bg = Rgba::TRANSPARENT;
                let sp = split(v, b',');
                for x in &sp {
                    let (l, c) = self.layer(cx, x, &u)?;
                    if let Some(c) = c {
                        bg = c;
                    }
                    ls.push(l);
                }
                if ls.iter().all(|l| l.img == Image::None && l.clip == BoxArea::Border) {
                    ls.clear();
                }
                let m = self.pm();
                m.bg = bg;
                m.layers = ls;
            }
            P::BackgroundImage => {
                let im: Vec<Image> = split(v, b',').into_iter().map(|x| self.image(cx, x, &u)).collect::<Option<_>>()?;
                let old = &self.p.layers;
                let ls = im
                    .into_iter()
                    .enumerate()
                    .map(|(k, i)| Layer { img: i, ..old.get(k % old.len().max(1)).cloned().unwrap_or_default() })
                    .collect::<Vec<_>>();
                self.pm().layers = ls
            }
            P::BackgroundPosition | P::BackgroundPositionX | P::BackgroundPositionY | P::BackgroundSize | P::BackgroundRepeat
            | P::BackgroundClip | P::BackgroundOrigin | P::BackgroundAttachment => {
                let q = split(lv, b',');
                let mut ls = self.p.layers.clone();
                if ls.is_empty() {
                    ls.push(Layer::default());
                }
                for (k, l) in ls.iter_mut().enumerate() {
                    let x = q[k % q.len()];
                    match p {
                        P::BackgroundPosition => l.pos = position(x, &u)?,
                        P::BackgroundPositionX => l.pos.0 = axis(x, &u)?,
                        P::BackgroundPositionY => l.pos.1 = axis(x, &u)?,
                        P::BackgroundSize => l.size = bg_size(x, &u)?,
                        P::BackgroundRepeat => l.rep = repeat(x)?,
                        P::BackgroundClip => l.clip = BoxArea::parse(x)?,
                        P::BackgroundOrigin => l.origin = BoxArea::parse(x)?,
                        _ => l.fixed = x == "fixed",
                    }
                }
                self.pm().layers = ls
            }
            P::MaskImage | P::Mask => {
                if lv == "none" {
                    self.pm().mask = None;
                } else {
                    let first = split(v, b',')[0];
                    let l = if p == P::Mask {
                        self.layer(cx, first, &u)?.0
                    } else {
                        Layer { img: self.image(cx, first, &u)?, ..self.p.mask.clone().unwrap_or_default() }
                    };
                    self.pm().mask = Some(l)
                }
            }
            P::MaskSize | P::MaskPosition | P::MaskRepeat => {
                let x = split(lv, b',')[0];
                let mut l = self.p.mask.clone().unwrap_or_default();
                match p {
                    P::MaskSize => l.size = bg_size(x, &u)?,
                    P::MaskPosition => l.pos = position(x, &u)?,
                    _ => l.rep = repeat(x)?,
                }
                self.pm().mask = Some(l)
            }
            P::BoxShadow => {
                let s = self.shadows(cx, v, &u)?;
                self.pm().shadow = s
            }
            P::OutlineWidth => self.pm().outline.0 = bw(lv)?,
            P::OutlineStyle => self.pm().outline.1 = if lv == "auto" { BStyle::Solid } else { BStyle::parse(lv)? },
            P::OutlineColor => {
                let c = if lv == "auto" || lv == "invert" { self.i.color } else { self.color(cx, v)? };
                self.pm().outline.2 = c
            }
            P::OutlineOffset => self.pm().outline.3 = len(lv)?.resolve(0.0),
            P::Opacity => self.pm().opacity = num_pct(lv)?.clamp(0.0, 1.0),
            P::Transform => {
                let t = transforms(lv, &u)?;
                self.pm().tf = t
            }
            P::Translate => {
                let q = parts(lv);
                let t = if lv == "none" {
                    None
                } else {
                    Some(Tf::Translate(len(q.first()?)?, q.get(1).map_or(Some(LenPct::ZERO), |x| len(x))?))
                };
                self.pm().tf_ind[0] = t
            }
            P::Rotate => {
                let t = if lv == "none" { None } else { Some(rot(angle(parts(lv).last()?)?)) };
                self.pm().tf_ind[1] = t
            }
            P::Scale => {
                let q = parts(lv);
                let t = if lv == "none" {
                    None
                } else {
                    let a = num_pct(q.first()?)?;
                    Some(Tf::Matrix([a, 0.0, 0.0, q.get(1).map_or(Some(a), |x| num_pct(x))?, 0.0, 0.0]))
                };
                self.pm().tf_ind[2] = t
            }
            P::TransformOrigin => {
                let q = parts(lv);
                self.pm().origin = position(&q[..q.len().min(2)].join(" "), &u)?
            }
            P::Filter => {
                let f = self.filters(cx, v, &u)?;
                self.pm().filter = f
            }
            P::ClipPath => {
                let c = if lv == "none" { None } else { clip_path(v, &u) };
                self.pm().clip = c
            }
            P::Clip => {
                let c = match func(lv) {
                    Some(("rect", a)) => {
                        let a = a.replace(',', " ");
                        let q = parts(&a);
                        let mut o = [f32::NAN; 4];
                        for (k, x) in q.iter().take(4).enumerate() {
                            if *x != "auto" {
                                o[k] = len(x)?.resolve(0.0);
                            }
                        }
                        Some(Clip::Rect(o))
                    }
                    _ => None,
                };
                self.pm().clip = c
            }
            P::MixBlendMode => self.pm().blend = Blend::parse(lv)?,
            P::Isolation => self.pm().isolate = lv == "isolate",
            P::WillChange => self.pm().will_stack = ["transform", "opacity", "filter", "perspective"].iter().any(|k| lv.contains(k)),
            P::TextDecoration | P::TextDecorationLine => {
                let (mut d, mut c, mut s, mut t) = (0, None, 0, None);
                for x in parts(v) {
                    match x.to_ascii_lowercase().as_str() {
                        "none" | "blink" | "from-font" | "auto" => {}
                        "underline" => d |= 1,
                        "overline" => d |= 2,
                        "line-through" => d |= 4,
                        "solid" => s = 0,
                        "double" => s = 1,
                        "dotted" => s = 2,
                        "dashed" => s = 3,
                        "wavy" => s = 4,
                        l => match length(l, &u) {
                            Some(l) => t = Some(l.resolve(self.i.size)),
                            None => c = Some(self.color(cx, x)?),
                        },
                    }
                }
                let m = self.pm();
                m.deco = d;
                if p == P::TextDecoration {
                    (m.deco_color, m.deco_style, m.deco_thick) = (c, s, t)
                }
            }
            P::TextDecorationColor => {
                let c = self.color(cx, v)?;
                self.pm().deco_color = Some(c)
            }
            P::TextDecorationStyle => {
                self.pm().deco_style = ["solid", "double", "dotted", "dashed", "wavy"].iter().position(|x| *x == lv)? as u8
            }
            P::TextDecorationThickness => {
                let t = len(lv).map(|l| l.resolve(self.i.size));
                self.pm().deco_thick = t
            }
            P::TextUnderlineOffset => {
                let t = len(lv).map_or(0.0, |l| l.resolve(self.i.size));
                self.pm().deco_off = t
            }
            P::Animation => {
                let mut a = Anim::default();
                if lv != "none" {
                    for one in split(v, b',') {
                        let (mut n, mut d, mut dl, mut c, mut f, mut r, mut td) = (Atom::default(), 0.0, 0.0, 1.0, 0u8, false, false);
                        for x in parts(one) {
                            if let Some(t) = time_ms(x) {
                                if td {
                                    dl = t
                                } else {
                                    d = t;
                                    td = true
                                }
                            } else if let Some(k) = num(x) {
                                c = k
                            } else {
                                match x {
                                    "infinite" => c = f32::INFINITY,
                                    "forwards" => f = 1,
                                    "backwards" => f = 2,
                                    "both" => f = 3,
                                    "reverse" => r = true,
                                    "linear" | "ease" | "ease-in" | "ease-out" | "ease-in-out" | "step-start" | "step-end" | "normal"
                                    | "alternate" | "alternate-reverse" | "none" | "running" | "paused" => {}
                                    x if x.contains('(') => {}
                                    x => n = Atom::new(&unquote(x)),
                                }
                            }
                        }
                        a.names.push(n);
                        a.dur.push(d);
                        a.delay.push(dl);
                        a.count.push(c);
                        a.fill.push(f);
                        a.rev.push(r);
                    }
                }
                self.mm().anim = (!a.names.is_empty()).then(|| Rc::new(a));
            }
            P::AnimationName | P::AnimationDuration | P::AnimationDelay | P::AnimationIterationCount | P::AnimationFillMode
            | P::AnimationDirection => {
                let mut a = self.m.anim.as_deref().cloned().unwrap_or_default();
                let q = split(v, b',');
                match p {
                    P::AnimationName => a.names = q.iter().map(|x| if *x == "none" { Atom::default() } else { Atom::new(&unquote(x)) }).collect(),
                    P::AnimationDuration => a.dur = q.iter().map(|x| time_ms(x).unwrap_or(0.0)).collect(),
                    P::AnimationDelay => a.delay = q.iter().map(|x| time_ms(x).unwrap_or(0.0)).collect(),
                    P::AnimationIterationCount => a.count = q.iter().map(|x| num(x).unwrap_or(f32::INFINITY)).collect(),
                    P::AnimationFillMode => {
                        a.fill = q.iter().map(|x| match *x { "forwards" => 1, "backwards" => 2, "both" => 3, _ => 0 }).collect()
                    }
                    _ => a.rev = q.iter().map(|x| *x == "reverse").collect(),
                }
                self.mm().anim = Some(Rc::new(a));
            }
            P::Transition => {
                let mut l = vec![];
                if lv != "none" {
                    for one in split(lv, b',') {
                        let (mut n, mut d, mut dl, mut td) = (Atom::new("all"), 0.0, 0.0, false);
                        for x in parts(one) {
                            if let Some(t) = time_ms(x) {
                                if td {
                                    dl = t
                                } else {
                                    d = t;
                                    td = true
                                }
                            } else if !x.contains('(') && !x.starts_with("ease") && !matches!(x, "linear" | "allow-discrete" | "normal") {
                                n = Atom::new(x)
                            }
                        }
                        if d + dl > 0.0 {
                            l.push((n, d, dl));
                        }
                    }
                }
                self.mm().trans = l
            }
            P::TransitionDuration | P::TransitionProperty | P::TransitionDelay => {
                let mut l = self.m.trans.clone();
                for (k, x) in split(lv, b',').into_iter().enumerate() {
                    if l.len() <= k {
                        let b = l.last().copied().unwrap_or((Atom::new("all"), 0.0, 0.0));
                        l.push(b);
                    }
                    match p {
                        P::TransitionDuration => l[k].1 = time_ms(x)?,
                        P::TransitionDelay => l[k].2 = time_ms(x)?,
                        _ => l[k].0 = Atom::new(x),
                    }
                }
                self.mm().trans = l
            }
            // Reconhecidas, sem efeito neste perfil.
            P::Quotes | P::Hyphens | P::LineBreak | P::FontStretch | P::TextAlignLast | P::BorderImage | P::ColumnRule | P::UnicodeBidi
            | P::TouchAction | P::Resize | P::WebkitBoxOrient | P::ContainIntrinsicSize | P::ScrollBehavior | P::BackdropFilter
            | P::AnimationTimingFunction | P::AnimationPlayState | P::TransitionTimingFunction | P::AccentColor | P::CaretColor
            | P::WritingMode | P::Zoom => {}
            P::Unknown | P::Custom | P::All => return None,
            // Lógicas já foram traduzidas por `canonical`.
            _ => return None,
        }
        Some(())
    }
    fn shadows(&self, cx: &Cx, v: &str, u: &Units) -> Option<Vec<Shadow>> {
        if v.eq_ignore_ascii_case("none") {
            return Some(vec![]);
        }
        split(v, b',').into_iter().map(|x| self.shadow(cx, x, u)).collect()
    }
    fn shadow(&self, cx: &Cx, x: &str, u: &Units) -> Option<Shadow> {
        let mut n = vec![];
        let mut c = self.i.color;
        let mut inset = false;
        for p in parts(x) {
            if p.eq_ignore_ascii_case("inset") {
                inset = true
            } else if let Some(l) = length(p, u) {
                n.push(l.resolve(0.0))
            } else {
                c = self.color(cx, p)?
            }
        }
        if n.len() < 2 {
            return None;
        }
        Some(Shadow { x: n[0], y: n[1], blur: n.get(2).copied().unwrap_or(0.0), spread: n.get(3).copied().unwrap_or(0.0), color: c, inset })
    }
    fn image(&self, cx: &Cx, v: &str, u: &Units) -> Option<Image> {
        if v.eq_ignore_ascii_case("none") {
            return Some(Image::None);
        }
        if let Some(x) = url(v) {
            return Some(if x.is_empty() { Image::None } else { Image::Url(join(cx.base, &x)) });
        }
        let (n, a) = func(v)?;
        let n = n.to_ascii_lowercase();
        if n.ends_with("image-set") {
            let first = split(a, b',')[0];
            let p = parts(first);
            let f = p.first()?;
            return if f.starts_with(['"', '\'']) { Some(Image::Url(join(cx.base, &unquote(f)))) } else { self.image(cx, f, u) };
        }
        let rep = n.contains("repeating-");
        let base = n.trim_start_matches("-webkit-").trim_start_matches("-moz-").trim_start_matches("repeating-");
        let mut q = split(a, b',');
        let legacy = n.starts_with('-');
        let kind = match base {
            "linear-gradient" => {
                let h = q[0].to_ascii_lowercase();
                if let Some(t) = h.strip_prefix("to ").or(if legacy && matches!(h.as_str(), "left" | "right" | "top" | "bottom") { Some(&h) } else { None }) {
                    q.remove(0);
                    let k = if h.starts_with("to ") { 1.0 } else { -1.0 };
                    let x = if t.contains("left") { -k } else if t.contains("right") { k } else { 0.0 };
                    let y = if t.contains("top") { -k } else if t.contains("bottom") { k } else { 0.0 };
                    if x == 0.0 {
                        GradKind::Linear(if y < 0.0 { 0.0 } else { 180.0 })
                    } else if y == 0.0 {
                        GradKind::Linear(if x < 0.0 { 270.0 } else { 90.0 })
                    } else {
                        GradKind::Corner(x, y)
                    }
                } else if let Some(d) = angle(h.split(" in ").next().unwrap_or("")) {
                    q.remove(0);
                    GradKind::Linear(if legacy { 90.0 - d } else { d })
                } else {
                    if h.starts_with("in ") {
                        q.remove(0);
                    }
                    GradKind::Linear(180.0)
                }
            }
            "radial-gradient" => {
                let h = q[0].to_ascii_lowercase();
                let (mut circle, mut size, mut dims, mut pos) = (false, 3u8, None, (LenPct::Pct(50.0), LenPct::Pct(50.0)));
                let (shape, at) = match h.split_once("at ") {
                    Some((s, p)) => (s, Some(p)),
                    None => (h.as_str(), None),
                };
                let mut is = at.is_some();
                let mut ls = vec![];
                for p in parts(shape) {
                    match p {
                        "circle" => (circle, is) = (true, true),
                        "ellipse" => is = true,
                        "closest-side" => (size, is) = (0, true),
                        "closest-corner" => (size, is) = (1, true),
                        "farthest-side" => (size, is) = (2, true),
                        "farthest-corner" => (size, is) = (3, true),
                        p => {
                            if let Some(l) = length(p, u) {
                                ls.push(l);
                                is = true
                            }
                        }
                    }
                }
                if self.color(cx, parts(q[0]).first().unwrap_or(&"")).is_some() {
                    is = false;
                }
                if is {
                    if let Some(p) = at {
                        pos = position(p, u)?;
                    }
                    if ls.len() == 1 {
                        circle = true;
                        dims = Some((ls[0].clone(), ls[0].clone()))
                    } else if ls.len() == 2 {
                        dims = Some((ls[0].clone(), ls[1].clone()))
                    }
                    q.remove(0);
                }
                GradKind::Radial { circle, size, dims, pos }
            }
            "conic-gradient" => {
                let h = q[0].to_ascii_lowercase();
                let (mut from, mut pos) = (0.0, (LenPct::Pct(50.0), LenPct::Pct(50.0)));
                if h.starts_with("from ") || h.starts_with("at ") {
                    q.remove(0);
                    let (f, p) = match h.split_once("at ") {
                        Some((f, p)) => (f, Some(p)),
                        None => (h.as_str(), None),
                    };
                    if let Some(a) = f.trim().strip_prefix("from ") {
                        from = angle(a.trim())?
                    }
                    if let Some(p) = p {
                        pos = position(p, u)?
                    }
                }
                GradKind::Conic { from, pos }
            }
            _ => return None,
        };
        let conic = matches!(kind, GradKind::Conic { .. });
        let mut stops = vec![];
        for x in q {
            let p = parts(x);
            let l = |s: &str| {
                if conic {
                    angle(s).map(|a| LenPct::Pct(a / 3.6)).or_else(|| length(s, u))
                } else {
                    length(s, u)
                }
            };
            if p.len() == 1 {
                if let Some(h) = l(p[0]) {
                    // dica de interpolação: aproxima por parada média
                    let _ = h;
                    continue;
                }
            }
            let ci = p.iter().position(|s| l(s).is_none())?;
            let c = self.color(cx, p[ci])?;
            let ls: Vec<LenPct> = p.iter().enumerate().filter(|(i, _)| *i != ci).filter_map(|(_, s)| l(s)).collect();
            if ls.is_empty() {
                stops.push((c, None));
            }
            for x in ls {
                stops.push((c, Some(x)));
            }
        }
        if stops.is_empty() {
            return None;
        }
        Some(Image::Grad(Rc::new(Gradient { kind, repeat: rep, stops })))
    }
    fn layer(&self, cx: &Cx, v: &str, u: &Units) -> Option<(Layer, Option<Rgba>)> {
        let mut l = Layer::default();
        let mut c = None;
        let mut pos: Vec<&str> = vec![];
        let mut size: Vec<&str> = vec![];
        let mut in_size = false;
        let mut boxes = 0;
        let mut reps = vec![];
        for x in parts(v) {
            if x == "/" {
                in_size = true;
                continue;
            }
            let lo = x.to_ascii_lowercase();
            if in_size && size.len() < 2 && (matches!(lo.as_str(), "auto" | "cover" | "contain") || length(&lo, u).is_some()) {
                size.push(x);
                continue;
            }
            match lo.as_str() {
                "none" => {}
                "repeat" | "no-repeat" | "space" | "round" | "repeat-x" | "repeat-y" => reps.push(lo.clone()),
                "fixed" => l.fixed = true,
                "scroll" | "local" => {}
                "left" | "right" | "top" | "bottom" | "center" => pos.push(x),
                "border-box" | "padding-box" | "content-box" | "text" => {
                    let b = BoxArea::parse(&lo)?;
                    if boxes == 0 {
                        l.origin = b;
                    }
                    l.clip = b;
                    boxes += 1;
                }
                s if length(s, u).is_some() => pos.push(x),
                _ => match self.image(cx, x, u) {
                    Some(i) => l.img = i,
                    None => c = Some(self.color(cx, x)?),
                },
            }
        }
        if !pos.is_empty() {
            l.pos = position(&pos.join(" ").to_ascii_lowercase(), u)?;
        }
        if !size.is_empty() {
            l.size = bg_size(&size.join(" ").to_ascii_lowercase(), u)?;
        }
        if !reps.is_empty() {
            l.rep = repeat(&reps.join(" "))?;
        }
        Some((l, c))
    }
    fn filters(&self, cx: &Cx, v: &str, u: &Units) -> Option<Vec<FilterOp>> {
        if v == "none" {
            return Some(vec![]);
        }
        let mut o = vec![];
        for f in parts(v) {
            let (n, a) = func(f)?;
            let amt = || if a.is_empty() { Some(1.0) } else { num_pct(a) };
            let gray = |k: f32| {
                let (r, g, b) = (0.2126, 0.7152, 0.0722);
                let i = 1.0 - k;
                [r + (1.0 - r) * i, g - g * i, b - b * i, 0., 0., r - r * i, g + (1.0 - g) * i, b - b * i, 0., 0., r - r * i, g - g * i,
                    b + (1.0 - b) * i, 0., 0., 0., 0., 0., 1., 0.]
            };
            let diag = |k: f32, off: f32| [k, 0., 0., 0., off, 0., k, 0., 0., off, 0., 0., k, 0., off, 0., 0., 0., 1., 0.];
            let m = match n.to_ascii_lowercase().as_str() {
                "blur" => {
                    let r = if a.is_empty() { 0.0 } else { length(a, u)?.resolve(0.0) };
                    if r > 0.0 {
                        o.push(FilterOp::Blur(r));
                    }
                    continue;
                }
                "drop-shadow" => {
                    o.push(FilterOp::Shadow(self.shadow(cx, a, u)?));
                    continue;
                }
                "brightness" => diag(amt()?, 0.0),
                "contrast" => {
                    let k = amt()?;
                    diag(k, 0.5 - 0.5 * k)
                }
                "invert" => {
                    let k = amt()?.min(1.0);
                    diag(1.0 - 2.0 * k, k)
                }
                "opacity" => {
                    let k = amt()?.min(1.0);
                    let mut m = diag(1.0, 0.0);
                    m[18] = k;
                    m
                }
                "grayscale" => gray(amt()?.min(1.0)),
                "saturate" => gray(1.0 - amt()?),
                "sepia" => {
                    let i = 1.0 - amt()?.min(1.0);
                    [0.393 + 0.607 * i, 0.769 - 0.769 * i, 0.189 - 0.189 * i, 0., 0., 0.349 - 0.349 * i, 0.686 + 0.314 * i, 0.168 - 0.168 * i,
                        0., 0., 0.272 - 0.272 * i, 0.534 - 0.534 * i, 0.131 + 0.869 * i, 0., 0., 0., 0., 0., 1., 0.]
                }
                "hue-rotate" => {
                    let (s, c) = angle(a)?.to_radians().sin_cos();
                    [
                        0.213 + c * 0.787 - s * 0.213, 0.715 - c * 0.715 - s * 0.715, 0.072 - c * 0.072 + s * 0.928, 0., 0.,
                        0.213 - c * 0.213 + s * 0.143, 0.715 + c * 0.285 + s * 0.140, 0.072 - c * 0.072 - s * 0.283, 0., 0.,
                        0.213 - c * 0.213 - s * 0.787, 0.715 - c * 0.715 + s * 0.715, 0.072 + c * 0.928 + s * 0.072, 0., 0.,
                        0., 0., 0., 1., 0.,
                    ]
                }
                "url" => continue,
                _ => return None,
            };
            o.push(FilterOp::Matrix(Box::new(m)));
        }
        Some(o)
    }
    /// Ajustes finais: blocificação, overflow misto, transform.
    pub fn finish(&mut self, _cx: &Cx) {
        let b = &self.b;
        if b.float != Float::None || matches!(b.position, Position::Absolute | Position::Fixed) {
            let d = blockify(b.display);
            if d != b.display {
                self.bm().display = d;
            }
        }
        let b = &self.b;
        let (x, y) = (b.ox, b.oy);
        let soft = |o: Overflow| matches!(o, Overflow::Visible | Overflow::Clip);
        if soft(x) != soft(y) {
            let f = |o: Overflow| match o {
                Overflow::Visible => Overflow::Auto,
                Overflow::Clip => Overflow::Hidden,
                o => o,
            };
            let b = self.bm();
            b.ox = f(x);
            b.oy = f(y);
        }
        if self.has_tf() || !self.p.filter.is_empty() {
            self.bm().transformed = true;
        }
    }
    /// Copia uma longhand de `s` (inherit/initial).
    fn copy(&mut self, s: &Style, p: Prop) {
        use Prop as P;
        macro_rules! c {
            ($g:ident, $m:ident, $($f:ident),+) => {{ $( if self.$g.$f != s.$g.$f { self.$m().$f = s.$g.$f.clone(); } )+ }};
        }
        macro_rules! side {
            ($g:ident, $m:ident, $f:ident, $k:expr) => {{ self.$m().$f[$k] = s.$g.$f[$k].clone(); }};
        }
        match p {
            P::Color => c!(i, im, color),
            P::ColorScheme => c!(i, im, dark),
            P::FontSize => c!(i, im, size),
            P::LineHeight => c!(i, im, lh),
            P::Direction => c!(i, im, rtl),
            P::FontFamily => c!(i, im, family),
            P::FontWeight => c!(i, im, weight),
            P::FontStyle => c!(i, im, italic),
            P::FontVariant | P::FontVariantCaps => c!(i, im, small_caps),
            P::LetterSpacing => c!(i, im, letter),
            P::WordSpacing => c!(i, im, word),
            P::TextAlign => c!(i, im, align),
            P::TextTransform => c!(i, im, transform),
            P::TextIndent => c!(i, im, indent),
            P::WhiteSpace => c!(i, im, collapse, nowrap),
            P::WhiteSpaceCollapse => c!(i, im, collapse),
            P::TextWrap | P::TextWrapMode => c!(i, im, nowrap),
            P::WordBreak => c!(i, im, break_),
            P::OverflowWrap => c!(i, im, ovwrap),
            P::TabSize => c!(i, im, tab),
            P::TextShadow => c!(i, im, shadow),
            P::Visibility => c!(i, im, vis),
            P::Cursor => c!(i, im, cursor),
            P::PointerEvents => c!(i, im, no_pointer),
            P::UserSelect => c!(i, im, no_select),
            P::ListStyleType => c!(i, im, list_type),
            P::ListStylePosition => c!(i, im, list_inside),
            P::ListStyleImage => c!(i, im, list_image),
            P::BorderCollapse => c!(i, im, collapse_borders),
            P::BorderSpacing => c!(i, im, spacing),
            P::CaptionSide => c!(i, im, caption_bottom),
            P::WebkitTextFillColor => c!(i, im, fill),
            P::Fill | P::FillOpacity | P::FillRule | P::Stroke | P::StrokeWidth | P::StrokeOpacity | P::StrokeLinecap | P::StrokeLinejoin
            | P::StrokeDasharray | P::StrokeDashoffset | P::TextAnchor => {
                let mut l = self.i.svg.as_deref().cloned().unwrap_or_default();
                l.retain(|x| x.0 != p);
                if let Some(x) = s.i.svg.as_ref().and_then(|v| v.iter().find(|x| x.0 == p)) {
                    l.push(x.clone());
                }
                self.im().svg = Some(Rc::new(l));
            }
            P::Display => c!(b, bm, display, orig_display),
            P::Position => c!(b, bm, position),
            P::Float => c!(b, bm, float),
            P::Clear => c!(b, bm, clear),
            P::Width => c!(b, bm, w),
            P::Height => c!(b, bm, h),
            P::MinWidth => c!(b, bm, min_w),
            P::MinHeight => c!(b, bm, min_h),
            P::MaxWidth => c!(b, bm, max_w),
            P::MaxHeight => c!(b, bm, max_h),
            P::MarginTop => side!(b, bm, margin, 0),
            P::MarginRight => side!(b, bm, margin, 1),
            P::MarginBottom => side!(b, bm, margin, 2),
            P::MarginLeft => side!(b, bm, margin, 3),
            P::PaddingTop => side!(b, bm, pad, 0),
            P::PaddingRight => side!(b, bm, pad, 1),
            P::PaddingBottom => side!(b, bm, pad, 2),
            P::PaddingLeft => side!(b, bm, pad, 3),
            P::Top => side!(b, bm, inset, 0),
            P::Right => side!(b, bm, inset, 1),
            P::Bottom => side!(b, bm, inset, 2),
            P::Left => side!(b, bm, inset, 3),
            P::BoxSizing => c!(b, bm, border_box),
            P::OverflowX => c!(b, bm, ox),
            P::OverflowY => c!(b, bm, oy),
            P::ZIndex => c!(b, bm, z),
            P::FlexGrow => c!(b, bm, grow),
            P::FlexShrink => c!(b, bm, shrink),
            P::FlexBasis => c!(b, bm, basis),
            P::FlexDirection => c!(b, bm, fdir),
            P::FlexWrap => c!(b, bm, fwrap),
            P::Order => c!(b, bm, order),
            P::AlignItems => c!(b, bm, align_items),
            P::AlignSelf => c!(b, bm, align_self),
            P::AlignContent => c!(b, bm, align_content),
            P::JustifyContent => c!(b, bm, justify_content),
            P::JustifyItems => c!(b, bm, justify_items),
            P::JustifySelf => c!(b, bm, justify_self),
            P::RowGap => c!(b, bm, row_gap),
            P::ColumnGap => c!(b, bm, col_gap),
            P::VerticalAlign => c!(b, bm, valign),
            P::AspectRatio => c!(b, bm, ratio),
            P::TableLayout => c!(b, bm, fixed_table),
            P::ObjectFit => c!(b, bm, fit),
            P::ObjectPosition => c!(b, bm, fit_pos),
            P::ColumnCount => c!(b, bm, cols),
            P::ColumnWidth => c!(b, bm, col_w),
            P::ColumnSpan => c!(b, bm, span_all),
            P::WebkitLineClamp => c!(b, bm, clamp),
            P::TextOverflow => c!(b, bm, ellipsis),
            P::Contain => c!(b, bm, contain),
            P::ContentVisibility => c!(b, bm, cv_hidden),
            P::ContainerType => c!(b, bm, ctype),
            P::ContainerName => c!(m, mm, cname),
            P::Appearance => c!(b, bm, no_appearance),
            P::Content => c!(m, mm, content),
            P::CounterReset => c!(m, mm, reset),
            P::CounterIncrement => c!(m, mm, incr),
            P::CounterSet => c!(m, mm, set),
            P::BorderTopWidth => side!(b, bm, bw, 0),
            P::BorderRightWidth => side!(b, bm, bw, 1),
            P::BorderBottomWidth => side!(b, bm, bw, 2),
            P::BorderLeftWidth => side!(b, bm, bw, 3),
            P::BorderTopStyle => side!(b, bm, bstyle, 0),
            P::BorderRightStyle => side!(b, bm, bstyle, 1),
            P::BorderBottomStyle => side!(b, bm, bstyle, 2),
            P::BorderLeftStyle => side!(b, bm, bstyle, 3),
            P::BorderTopColor | P::BorderRightColor | P::BorderBottomColor | P::BorderLeftColor => {
                let k = p as usize - P::BorderTopColor as usize;
                let init = Style::initial();
                let c = if std::ptr::eq(s, &*init) { self.i.color } else { s.p.bcolor[k] };
                self.pm().bcolor[k] = c
            }
            P::BorderTopLeftRadius => side!(p, pm, radius, 0),
            P::BorderTopRightRadius => side!(p, pm, radius, 1),
            P::BorderBottomRightRadius => side!(p, pm, radius, 2),
            P::BorderBottomLeftRadius => side!(p, pm, radius, 3),
            P::BackgroundColor => c!(p, pm, bg),
            P::BackgroundImage => c!(p, pm, layers),
            P::BoxShadow => c!(p, pm, shadow),
            P::OutlineWidth => self.pm().outline.0 = s.p.outline.0,
            P::OutlineStyle => self.pm().outline.1 = s.p.outline.1,
            P::OutlineColor => self.pm().outline.2 = s.p.outline.2,
            P::OutlineOffset => self.pm().outline.3 = s.p.outline.3,
            P::Opacity => c!(p, pm, opacity),
            P::Transform => c!(p, pm, tf),
            P::Translate => self.pm().tf_ind[0] = s.p.tf_ind[0].clone(),
            P::Rotate => self.pm().tf_ind[1] = s.p.tf_ind[1].clone(),
            P::Scale => self.pm().tf_ind[2] = s.p.tf_ind[2].clone(),
            P::TransformOrigin => c!(p, pm, origin),
            P::Filter => c!(p, pm, filter),
            P::ClipPath | P::Clip => c!(p, pm, clip),
            P::MaskImage => c!(p, pm, mask),
            P::MixBlendMode => c!(p, pm, blend),
            P::Isolation => c!(p, pm, isolate),
            P::WillChange => c!(p, pm, will_stack),
            P::TextDecorationLine => c!(p, pm, deco),
            P::TextDecorationColor => c!(p, pm, deco_color),
            P::TextDecorationStyle => c!(p, pm, deco_style),
            P::TextDecorationThickness => c!(p, pm, deco_thick),
            P::TextUnderlineOffset => c!(p, pm, deco_off),
            P::AnimationName => c!(m, mm, anim),
            P::TransitionProperty | P::TransitionDuration => c!(m, mm, trans),
            P::GridTemplateColumns | P::GridTemplateRows | P::GridTemplateAreas | P::GridAutoFlow | P::GridAutoRows | P::GridAutoColumns
            | P::GridColumnStart | P::GridColumnEnd | P::GridRowStart | P::GridRowEnd => {
                let d = Grid::default();
                let o = s.g.as_deref().unwrap_or(&d);
                let g = self.gm();
                match p {
                    P::GridTemplateColumns => g.cols = o.cols.clone(),
                    P::GridTemplateRows => g.rows = o.rows.clone(),
                    P::GridTemplateAreas => g.areas = o.areas.clone(),
                    P::GridAutoFlow => (g.flow_col, g.dense) = (o.flow_col, o.dense),
                    P::GridAutoRows => g.auto_rows = o.auto_rows.clone(),
                    P::GridAutoColumns => g.auto_cols = o.auto_cols.clone(),
                    P::GridColumnStart => g.place[0] = o.place[0].clone(),
                    P::GridColumnEnd => g.place[1] = o.place[1].clone(),
                    P::GridRowStart => g.place[2] = o.place[2].clone(),
                    _ => g.place[3] = o.place[3].clone(),
                }
            }
            _ => {}
        }
    }
}

pub fn blockify(d: Display) -> Display {
    use Display::*;
    match d {
        Inline | InlineBlock | Ruby | RubyText | TableRow | TableRowGroup | TableHeaderGroup | TableFooterGroup | TableCell | TableCaption
        | TableColumn | TableColumnGroup => Block,
        InlineFlex => Flex,
        InlineGrid => Grid,
        InlineTable => Table,
        WebkitInlineBox => WebkitBox,
        d => d,
    }
}
fn bolder(w: u16) -> u16 {
    match w {
        0..=349 => 400,
        350..=549 => 700,
        _ => w.max(900),
    }
}
fn lighter(w: u16) -> u16 {
    match w {
        0..=549 => w.min(100),
        550..=749 => 400,
        _ => 700,
    }
}
fn font_size(s: &str, parent: f32, u: &Units) -> Option<f32> {
    Some(match s {
        "xx-small" => 9.0,
        "x-small" => 10.0,
        "small" => 13.0,
        "medium" => 16.0,
        "large" => 18.0,
        "x-large" => 24.0,
        "xx-large" => 32.0,
        "xxx-large" => 48.0,
        "smaller" => parent / 1.2,
        "larger" => parent * 1.2,
        s => length(s, u)?.resolve(parent).max(0.0),
    })
}
fn line_height(s: &str, fs: f32, u: &Units) -> Option<LineHeight> {
    if s == "normal" {
        return Some(LineHeight::Normal);
    }
    if let Some(n) = num(s) {
        return Some(LineHeight::Num(n.max(0.0)));
    }
    Some(LineHeight::Px(length(s, &Units { em: fs, ..*u })?.resolve(fs)))
}
fn families(v: &str) -> Rc<[Atom]> {
    split(v, b',').into_iter().map(|x| Atom::new(&unquote(x).to_ascii_lowercase())).collect()
}
fn axis(s: &str, u: &Units) -> Option<LenPct> {
    Some(match s {
        "left" | "top" => LenPct::Pct(0.0),
        "center" => LenPct::Pct(50.0),
        "right" | "bottom" => LenPct::Pct(100.0),
        s => length(s, u)?,
    })
}
pub fn position(s: &str, u: &Units) -> Option<(LenPct, LenPct)> {
    let q = parts(s);
    let vert = |s: &str| s == "top" || s == "bottom";
    match q.len() {
        1 => {
            if vert(q[0]) {
                Some((LenPct::Pct(50.0), axis(q[0], u)?))
            } else {
                Some((axis(q[0], u)?, LenPct::Pct(50.0)))
            }
        }
        2 => {
            if vert(q[0]) || matches!(q[1], "left" | "right") {
                Some((axis(q[1], u)?, axis(q[0], u)?))
            } else {
                Some((axis(q[0], u)?, axis(q[1], u)?))
            }
        }
        3 | 4 => {
            // `right 10px bottom 5px`
            let (mut x, mut y) = (LenPct::Pct(50.0), LenPct::Pct(50.0));
            let mut i = 0;
            while i < q.len() {
                let k = q[i];
                let off = q.get(i + 1).and_then(|o| length(o, u));
                i += if off.is_some() { 2 } else { 1 };
                let v = match (k, off) {
                    ("right" | "bottom", Some(LenPct::Px(p))) => length(&format!("calc(100% - {p}px)"), u)?,
                    ("right" | "bottom", Some(LenPct::Pct(p))) => LenPct::Pct(100.0 - p),
                    ("left" | "top", Some(o)) => o,
                    (k, None) => axis(k, u)?,
                    _ => return None,
                };
                if vert(k) {
                    y = v
                } else if k != "center" {
                    x = v
                }
            }
            Some((x, y))
        }
        _ => None,
    }
}
fn bg_size(s: &str, u: &Units) -> Option<BgSize> {
    match s {
        "cover" => return Some(BgSize::Cover),
        "contain" => return Some(BgSize::Contain),
        "auto" => return Some(BgSize::Auto),
        _ => {}
    }
    let q = parts(s);
    let f = |x: Option<&&str>| match x {
        None | Some(&"auto") => Some(None),
        Some(x) => length(x, u).map(Some),
    };
    Some(BgSize::L(f(q.first())?, f(q.get(1))?))
}
fn repeat(s: &str) -> Option<(Rep, Rep)> {
    match s {
        "repeat-x" => return Some((Rep::Repeat, Rep::No)),
        "repeat-y" => return Some((Rep::No, Rep::Repeat)),
        _ => {}
    }
    let q = parts(s);
    let a = Rep::parse(q.first()?)?;
    Some((a, q.get(1).map_or(Some(a), |x| Rep::parse(x))?))
}
fn rot(d: f32) -> Tf {
    let (s, c) = d.to_radians().sin_cos();
    Tf::Matrix([c, s, -s, c, 0.0, 0.0])
}
fn transforms(v: &str, u: &Units) -> Option<Vec<Tf>> {
    if v == "none" {
        return Some(vec![]);
    }
    let mut o = vec![];
    let v = v.replace(")", ") ");
    for f in parts(&v) {
        let (n, a) = func(f)?;
        let q = split(a, b',');
        let l = |i: usize| -> Option<LenPct> { q.get(i).map_or(Some(LenPct::ZERO), |x| length(x, u)) };
        let k = |i: usize| -> Option<f32> { num_pct(q.get(i)?) };
        o.push(match n {
            "translate" | "translate3d" => Tf::Translate(l(0)?, l(1)?),
            "translatex" => Tf::Translate(l(0)?, LenPct::ZERO),
            "translatey" => Tf::Translate(LenPct::ZERO, l(0)?),
            "translatez" | "perspective" => continue,
            "scale" | "scale3d" => {
                let a = k(0)?;
                Tf::Matrix([a, 0.0, 0.0, if q.len() > 1 { k(1)? } else { a }, 0.0, 0.0])
            }
            "scalex" => Tf::Matrix([k(0)?, 0.0, 0.0, 1.0, 0.0, 0.0]),
            "scaley" => Tf::Matrix([1.0, 0.0, 0.0, k(0)?, 0.0, 0.0]),
            "scalez" => continue,
            "rotate" | "rotatez" => rot(angle(q[0])?),
            "rotate3d" => {
                if k(2)? != 0.0 {
                    rot(angle(q.get(3)?)?)
                } else {
                    continue;
                }
            }
            "rotatex" => Tf::Matrix([1.0, 0.0, 0.0, angle(q[0])?.to_radians().cos(), 0.0, 0.0]),
            "rotatey" => Tf::Matrix([angle(q[0])?.to_radians().cos(), 0.0, 0.0, 1.0, 0.0, 0.0]),
            "skew" | "skewx" => Tf::Matrix([
                1.0,
                if n == "skew" && q.len() > 1 { angle(q[1])?.to_radians().tan() } else { 0.0 },
                angle(q[0])?.to_radians().tan(),
                1.0,
                0.0,
                0.0,
            ]),
            "skewy" => Tf::Matrix([1.0, angle(q[0])?.to_radians().tan(), 0.0, 1.0, 0.0, 0.0]),
            "matrix" => Tf::Matrix([k(0)?, k(1)?, k(2)?, k(3)?, k(4)?, k(5)?]),
            "matrix3d" => Tf::Matrix([k(0)?, k(1)?, k(4)?, k(5)?, k(12)?, k(13)?]),
            _ => return None,
        });
    }
    Some(o)
}
fn clip_path(v: &str, u: &Units) -> Option<Clip> {
    let first = parts(v).into_iter().find(|x| x.contains('('))?;
    let (n, a) = func(first)?;
    let at = |s: &str| -> Option<(LenPct, LenPct)> { position(s, u) };
    Some(match n.to_ascii_lowercase().as_str() {
        "inset" => {
            let (i, r) = match a.split_once("round") {
                Some((i, r)) => (i, length(parts(r).first()?, u)?),
                None => (a, LenPct::ZERO),
            };
            let q: Vec<LenPct> = parts(i).into_iter().map(|x| length(x, u)).collect::<Option<_>>()?;
            let g = |k: usize| q.get(k).or_else(|| if k == 3 { q.get(1) } else { None }).or(q.first()).cloned().unwrap_or(LenPct::ZERO);
            Clip::Inset([g(0), g(1), g(2), g(3)], r)
        }
        "circle" => {
            let (r, p) = match a.split_once("at ") {
                Some((r, p)) => (r.trim(), at(p)?),
                None => (a, (LenPct::Pct(50.0), LenPct::Pct(50.0))),
            };
            Clip::Circle(length(r, u), p)
        }
        "ellipse" => {
            let (r, p) = match a.split_once("at ") {
                Some((r, p)) => (r.trim(), at(p)?),
                None => (a, (LenPct::Pct(50.0), LenPct::Pct(50.0))),
            };
            let q = parts(r);
            let g = |k: usize| q.get(k).and_then(|x| length(x, u)).unwrap_or(LenPct::Pct(50.0));
            Clip::Ellipse(g(0), g(1), p)
        }
        "polygon" => {
            let mut o = vec![];
            for p in split(a, b',') {
                let q = parts(p);
                if q.len() < 2 {
                    continue;
                }
                o.push((length(q[0], u)?, length(q[1], u)?));
            }
            Clip::Polygon(o)
        }
        "path" => Clip::Path(unquote(split(a, b',').last()?).into()),
        _ => return None,
    })
}

fn track(s: &str, u: &Units) -> Option<Track> {
    let l = s.to_ascii_lowercase();
    Some(match l.as_str() {
        "auto" => Track::Auto,
        "min-content" => Track::Min,
        "max-content" => Track::Max,
        l => {
            if let Some((n, "fr")) = number(l) {
                return Some(Track::Fr(n));
            }
            if let Some((f, a)) = func(l) {
                if f == "minmax" {
                    let q = split(a, b',');
                    return Some(Track::MinMax(Box::new(track(q[0], u)?), Box::new(track(q.get(1)?, u)?)));
                }
                if f == "fit-content" {
                    return Some(Track::Fit(length(a, u)?));
                }
            }
            Track::L(length(l, u)?)
        }
    })
}
fn tracks(v: &str, u: &Units) -> Option<Vec<TrackItem>> {
    let mut o = vec![];
    if v.trim().eq_ignore_ascii_case("none") {
        return Some(o);
    }
    for x in parts(v) {
        if x.starts_with('[') {
            o.push(TrackItem::Names(x.trim_matches(['[', ']']).split_whitespace().map(Atom::new).collect()));
        } else if x.eq_ignore_ascii_case("subgrid") || x.eq_ignore_ascii_case("masonry") {
            return Some(vec![]);
        } else if x.len() > 7 && x[..7].eq_ignore_ascii_case("repeat(") {
            let a = func(x)?.1;
            let c = a.find(',')?;
            let (n, body) = (a[..c].trim(), &a[c + 1..]);
            let inner = tracks(body, u)?;
            match n {
                "auto-fill" | "auto-fit" => o.push(TrackItem::Auto(n == "auto-fit", flat(inner))),
                n => {
                    for _ in 0..(num(n)? as usize).min(1000) {
                        o.extend(inner.iter().cloned())
                    }
                }
            }
        } else {
            o.push(TrackItem::One(track(x, u)?))
        }
    }
    Some(o)
}
fn flat(v: Vec<TrackItem>) -> Vec<Track> {
    v.into_iter().filter_map(|t| if let TrackItem::One(t) = t { Some(t) } else { None }).collect()
}
fn areas(v: &str) -> Vec<Vec<Atom>> {
    parts(v)
        .into_iter()
        .filter(|x| x.starts_with(['"', '\'']))
        .map(|x| unquote(x).split_whitespace().map(|n| if n.starts_with('.') { Atom::default() } else { Atom::new(n) }).collect())
        .collect()
}
fn line(v: &str) -> Option<Line> {
    let mut span = false;
    let mut n = None;
    let mut name = None;
    for x in parts(v) {
        if x.eq_ignore_ascii_case("span") {
            span = true
        } else if x.eq_ignore_ascii_case("auto") {
            return Some(Line::Auto);
        } else if let Some(k) = num(x) {
            n = Some(k as i32)
        } else {
            name = Some(Atom::new(x))
        }
    }
    Some(match (span, n, name) {
        (true, _, Some(a)) => Line::SpanName(a),
        (true, n, None) => Line::Span(n.unwrap_or(1).max(1) as u32),
        (false, n, Some(a)) => Line::Name(a, n.unwrap_or(1)),
        (false, Some(n), None) => {
            if n == 0 {
                return None;
            }
            Line::N(n)
        }
        _ => return None,
    })
}
fn end_default(a: &Line) -> Line {
    match a {
        Line::Name(n, 1) => Line::Name(*n, 1),
        _ => Line::Auto,
    }
}

/// Substitui `var()`; `None` se inválido.
pub fn subst(v: &str, vars: Option<&Vars>, stack: &mut Vec<Atom>) -> Option<String> {
    let Some(i) = v.find("var(") else { return Some(v.to_string()) };
    let mut out = String::with_capacity(v.len() + 16);
    let mut rest = v;
    let mut i = i;
    loop {
        out.push_str(&rest[..i]);
        let r = &rest[i + 3..];
        // fecha o parêntese correspondente
        let mut d = 0;
        let mut q = 0u8;
        let mut e = r.len();
        for (k, c) in r.bytes().enumerate() {
            if q != 0 {
                if c == q {
                    q = 0
                }
                continue;
            }
            match c {
                b'"' | b'\'' => q = c,
                b'(' => d += 1,
                b')' => {
                    d -= 1;
                    if d == 0 {
                        e = k;
                        break;
                    }
                }
                _ => {}
            }
        }
        let inner = &r[1..e.max(1)];
        let (name, fb) = match inner.find(',') {
            Some(c) => (inner[..c].trim(), Some(inner[c + 1..].trim())),
            None => (inner.trim(), None),
        };
        let a = Atom::new(name);
        let got = if stack.contains(&a) {
            None
        } else {
            match vars.and_then(|x| x.get(a)) {
                Some(x) if &**x == "\0" => None,
                Some(x) if x.contains("var(") => {
                    stack.push(a);
                    let r = subst(x, vars, stack);
                    stack.pop();
                    r
                }
                Some(x) => Some(x.to_string()),
                None => None,
            }
        };
        let val = match (got, fb) {
            (Some(x), _) => x,
            (None, Some(f)) => {
                if stack.len() > 32 {
                    return None;
                }
                subst(f, vars, stack)?
            }
            _ => return None,
        };
        if out.len() + val.len() > 1 << 20 {
            return None;
        }
        out.push_str(&val);
        rest = r.get(e + 1..).unwrap_or("");
        match rest.find("var(") {
            Some(k) => i = k,
            None => break,
        }
    }
    out.push_str(rest);
    Some(out)
}

pub fn join(base: &str, u: &str) -> Rc<str> {
    crate::url::join(base, u).into()
}

fn probe<R>(f: impl FnOnce(&mut Style, &Cx) -> R) -> R {
    let init = Style::initial();
    let mut s = (*init).clone();
    let cx = Cx { parent: &init, root_size: 16.0, vw: 1000.0, vh: 800.0, cq: (1000.0, 800.0), base: "", dark: false, quirks: false };
    f(&mut s, &cx)
}
pub fn supports_decl(n: &str, v: &str) -> bool {
    let (p, _) = super::props::lookup(n);
    match p {
        Prop::Custom => true,
        Prop::Unknown => false,
        Prop::BackdropFilter | Prop::WritingMode | Prop::Zoom => false,
        p if v.contains("var(") => p != Prop::Unknown,
        p => probe(|s, cx| s.set(cx, p, v)),
    }
}
