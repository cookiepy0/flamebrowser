//! CSS: parser de folhas, seletores simples e cascata/inheritância.
//!
//! Subconjunto da fase 1 (seção 8/10 do documento): seletores de tipo,
//! classe, id, universal, descendente e filho; declarações de caixa, cor,
//! fundo, borda e tipografia básica. Seletores não suportados (pseudo,
//! atributo, irmãos) são ignorados com segurança — nunca aplicam a regra
//! errada. O motor de estilo é reavaliado por nó em pré-ordem; style groups e
//! invalidação incremental entram na fase de mutação DOM.

use crate::dom::{Document, NodeData, NodeId};

pub type Rgba = [u8; 4];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Display {
    None,
    Block,
    Inline,
    InlineBlock,
    Flex,
    InlineFlex,
    Grid,
    InlineGrid,
    Contents,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Position {
    Static,
    Relative,
    Absolute,
    Fixed,
    Sticky,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    Visible,
    Hidden,
    Collapse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overflow {
    Visible,
    Hidden,
    Clip,
    Auto,
    Scroll,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlexDirection {
    Row,
    RowReverse,
    Column,
    ColumnReverse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlexWrap {
    NoWrap,
    Wrap,
    WrapReverse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JustifyContent {
    FlexStart,
    FlexEnd,
    Center,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
    Start,
    End,
}

impl JustifyContent {
    /// Mapeia para o alinhamento interno efetivo (start/end trocam em RTL,
    /// que não tratamos; aqui são equivalentes a flex-start/end).
    pub fn normalized(self) -> JustifyContent {
        match self {
            JustifyContent::Start => JustifyContent::FlexStart,
            JustifyContent::End => JustifyContent::FlexEnd,
            other => other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlignItems {
    Stretch,
    FlexStart,
    FlexEnd,
    Center,
    Baseline,
    Start,
    End,
}

impl AlignItems {
    pub fn normalized(self) -> AlignItems {
        match self {
            AlignItems::Start => AlignItems::FlexStart,
            AlignItems::End => AlignItems::FlexEnd,
            other => other,
        }
    }
    pub fn from_align_self(s: &str) -> Option<AlignItems> {
        match s {
            "auto" => None,
            "stretch" => Some(AlignItems::Stretch),
            "flex-start" | "start" => Some(AlignItems::FlexStart),
            "flex-end" | "end" => Some(AlignItems::FlexEnd),
            "center" => Some(AlignItems::Center),
            "baseline" => Some(AlignItems::Baseline),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BorderSide {
    pub width: f32,
    pub color: Rgba,
    pub solid: bool,
}

impl BorderSide {
    pub const NONE: BorderSide = BorderSide {
        width: 0.0,
        color: [0, 0, 0, 255],
        solid: false,
    };
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BorderRadius {
    pub tl: Length,
    pub tr: Length,
    pub br: Length,
    pub bl: Length,
}

impl BorderRadius {
    pub const ZERO: BorderRadius = BorderRadius {
        tl: Length::Px(0.0),
        tr: Length::Px(0.0),
        br: Length::Px(0.0),
        bl: Length::Px(0.0),
    };
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LineHeight {
    Normal,
    Px(f32),
    Number(f32),
    Percent(f32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextTransform {
    None,
    Uppercase,
    Lowercase,
    Capitalize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhiteSpace {
    Normal,
    NoWrap,
    Pre,
    PreWrap,
    PreLine,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoxSizing {
    ContentBox,
    BorderBox,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GridTrack {
    Px(f32),
    Percent(f32),
    Fr(f32),
    Auto,
    MinContent,
    MaxContent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CalcLen {
    pub percent: f32,
    pub px: f32,
    pub vw: f32,
    pub vh: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Length {
    Auto,
    Px(f32),
    Percent(f32),
    Calc(CalcLen),
    MaxContent,
    MinContent,
    FitContent,
}

impl Length {
    pub fn resolve(self, available: f32) -> Option<f32> {
        match self {
            Length::Auto | Length::MaxContent | Length::MinContent | Length::FitContent => None,
            Length::Px(v) => Some(v),
            // Percentual de altura sem altura definida vira auto (simplificação).
            Length::Percent(p) => {
                if available.is_finite() {
                    Some(available * p / 100.0)
                } else {
                    None
                }
            }
            Length::Calc(c) => {
                if available.is_finite() {
                    Some(available * c.percent / 100.0 + c.px)
                } else {
                    Some(c.px)
                }
            }
        }
    }
    pub fn is_auto_like(self) -> bool {
        matches!(
            self,
            Length::Auto | Length::MaxContent | Length::MinContent | Length::FitContent
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ComputedStyle {
    pub display: Display,
    pub color: Rgba,
    pub background: Rgba,
    pub background_image: Option<String>,
    pub width: Length,
    pub height: Length,
    pub min_width: Length,
    pub max_width: Length,
    pub min_height: Length,
    pub max_height: Length,
    pub margin_top: Length,
    pub margin_right: Length,
    pub margin_bottom: Length,
    pub margin_left: Length,
    pub padding_top: f32,
    pub padding_right: f32,
    pub padding_bottom: f32,
    pub padding_left: f32,
    pub border_width: f32,
    pub border_color: Rgba,
    pub border_solid: bool,
    pub border_top: BorderSide,
    pub border_right: BorderSide,
    pub border_bottom: BorderSide,
    pub border_left: BorderSide,
    pub border_radius: BorderRadius,
    pub box_sizing: BoxSizing,
    pub position: Position,
    pub top: Length,
    pub right: Length,
    pub bottom: Length,
    pub left: Length,
    pub z_index: Option<i32>,
    pub opacity: f32,
    pub visibility: Visibility,
    pub overflow_x: Overflow,
    pub overflow_y: Overflow,
    pub transform_tx: Length,
    pub transform_ty: Length,
    pub transform_scale_x: f32,
    pub transform_scale_y: f32,
    pub transform_rotate: f32,
    pub font_size: f32,
    pub bold: bool,
    pub font_weight: u32,
    pub font_family: String,
    pub italic: bool,
    pub line_height: LineHeight,
    pub letter_spacing: f32,
    pub text_align: TextAlign,
    pub text_transform: TextTransform,
    pub white_space: WhiteSpace,
    pub flex_direction: FlexDirection,
    pub flex_wrap: FlexWrap,
    pub flex_grow: f32,
    pub flex_shrink: f32,
    pub flex_basis: Length,
    pub order: i32,
    pub justify_content: JustifyContent,
    pub align_items: AlignItems,
    pub align_self: Option<AlignItems>,
    pub align_content: AlignItems,
    pub justify_items: AlignItems,
    pub row_gap: f32,
    pub column_gap: f32,
    pub grid_columns: Vec<GridTrack>,
    pub grid_rows: Vec<GridTrack>,
    pub grid_column_start: Option<i32>,
    pub grid_column_end: Option<i32>,
    pub grid_row_start: Option<i32>,
    pub grid_row_end: Option<i32>,
    pub fill: Option<Rgba>,
    pub fill_current: bool,
    pub stroke: Option<Rgba>,
    pub stroke_current: bool,
    pub stroke_width: f32,
    /// Propriedades customizadas (`--nome: valor`) computadas neste nó,
    /// já herdadas do pai; usadas para resolver `var(--nome, fallback)`.
    pub custom: Vec<(String, String)>,
}

impl ComputedStyle {
    pub fn initial() -> Self {
        Self {
            display: Display::Inline,
            color: [0, 0, 0, 255],
            background: [0, 0, 0, 0],
            background_image: None,
            width: Length::Auto,
            height: Length::Auto,
            min_width: Length::Auto,
            max_width: Length::Auto,
            min_height: Length::Auto,
            max_height: Length::Auto,
            margin_top: Length::Px(0.0),
            margin_right: Length::Px(0.0),
            margin_bottom: Length::Px(0.0),
            margin_left: Length::Px(0.0),
            padding_top: 0.0,
            padding_right: 0.0,
            padding_bottom: 0.0,
            padding_left: 0.0,
            border_width: 0.0,
            border_color: [0, 0, 0, 255],
            border_solid: false,
            border_top: BorderSide::NONE,
            border_right: BorderSide::NONE,
            border_bottom: BorderSide::NONE,
            border_left: BorderSide::NONE,
            border_radius: BorderRadius::ZERO,
            box_sizing: BoxSizing::ContentBox,
            position: Position::Static,
            top: Length::Auto,
            right: Length::Auto,
            bottom: Length::Auto,
            left: Length::Auto,
            z_index: None,
            opacity: 1.0,
            visibility: Visibility::Visible,
            overflow_x: Overflow::Visible,
            overflow_y: Overflow::Visible,
            transform_tx: Length::Px(0.0),
            transform_ty: Length::Px(0.0),
            transform_scale_x: 1.0,
            transform_scale_y: 1.0,
            transform_rotate: 0.0,
            font_size: 16.0,
            bold: false,
            font_weight: 400,
            font_family: "sans-serif".to_string(),
            italic: false,
            line_height: LineHeight::Normal,
            letter_spacing: 0.0,
            text_align: TextAlign::Left,
            text_transform: TextTransform::None,
            white_space: WhiteSpace::Normal,
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::NoWrap,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            flex_basis: Length::Auto,
            order: 0,
            justify_content: JustifyContent::FlexStart,
            align_items: AlignItems::Stretch,
            align_self: None,
            align_content: AlignItems::Stretch,
            justify_items: AlignItems::Stretch,
            row_gap: 0.0,
            column_gap: 0.0,
            grid_columns: Vec::new(),
            grid_rows: Vec::new(),
            grid_column_start: None,
            grid_column_end: None,
            grid_row_start: None,
            grid_row_end: None,
            fill: None,
            fill_current: false,
            stroke: None,
            stroke_current: false,
            stroke_width: 1.0,
            custom: Vec::new(),
        }
    }

    pub fn default_for_tag(tag: &str) -> Self {
        let mut s = Self::initial();
        apply_ua_defaults(tag, &mut s);
        s
    }
}

/// Aplica as declarações da folha do agente de usuário para `tag`. Roda
/// depois da herança: regras UA (como `b { font-weight: bold }`) vencem o
/// valor herdado, enquanto propriedades não declaradas continuam herdadas.
fn apply_ua_defaults(tag: &str, s: &mut ComputedStyle) {
    match tag {
        "html" | "body" | "div" | "p" | "section" | "article" | "header" | "footer"
        | "main" | "nav" | "aside" | "ul" | "ol" | "li" | "blockquote" | "pre" | "form"
        | "fieldset" | "figure" | "figcaption" | "dl" | "dt" | "dd" | "address"
        | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "table" | "hr" => {
            s.display = Display::Block;
        }
        "head" | "title" | "meta" | "link" | "style" | "script" | "template" | "noscript" => {
            s.display = Display::None;
        }
        "img" | "input" | "button" | "select" | "textarea" => {
            s.display = Display::InlineBlock;
        }
        "b" | "strong" => {
            s.bold = true;
        }
        _ => {}
    }
    match tag {
        "body" => {
            s.margin_top = Length::Px(8.0);
            s.margin_right = Length::Px(8.0);
            s.margin_bottom = Length::Px(8.0);
            s.margin_left = Length::Px(8.0);
        }
        "h1" => {
            s.font_size = 32.0;
            s.bold = true;
            s.margin_top = Length::Px(8.0);
            s.margin_bottom = Length::Px(8.0);
        }
        "h2" => {
            s.font_size = 24.0;
            s.bold = true;
            s.margin_top = Length::Px(8.0);
            s.margin_bottom = Length::Px(8.0);
        }
        "h3" => {
            s.font_size = 19.0;
            s.bold = true;
            s.margin_top = Length::Px(8.0);
            s.margin_bottom = Length::Px(8.0);
        }
        "h4" | "h5" | "h6" => {
            s.bold = true;
            s.margin_top = Length::Px(8.0);
            s.margin_bottom = Length::Px(8.0);
        }
        "p" => {
            s.margin_top = Length::Px(8.0);
            s.margin_bottom = Length::Px(8.0);
        }
        "ul" | "ol" => {
            s.margin_top = Length::Px(8.0);
            s.margin_bottom = Length::Px(8.0);
            s.padding_left = 24.0;
        }
        "blockquote" => {
            s.margin_top = Length::Px(8.0);
            s.margin_bottom = Length::Px(8.0);
            s.margin_left = Length::Px(24.0);
            s.margin_right = Length::Px(24.0);
        }
        "a" => {
            s.color = [0, 0, 238, 255];
        }
        "hr" => {
            s.border_width = 1.0;
            s.border_solid = true;
            s.margin_top = Length::Px(8.0);
            s.margin_bottom = Length::Px(8.0);
        }
        _ => {}
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Declaration {
    pub property: String,
    pub value: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Combinator {
    Descendant,
    Child,
    NextSibling,
    LaterSibling,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttrOp {
    Exists,
    Eq,
    Includes,
    DashMatch,
    Prefix,
    Suffix,
    Substring,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AttrSelector {
    pub name: String,
    pub op: AttrOp,
    pub value: String,
    pub case_insensitive: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PseudoClass {
    Root,
    Not(Vec<Selector>),
    Is(Vec<Selector>),
    Where(Vec<Selector>),
    FirstChild,
    LastChild,
    OnlyChild,
    Empty,
    Disabled,
    Checked,
    Link,
    Never,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CompoundSelector {
    pub tag: Option<String>,
    pub id: Option<String>,
    pub classes: Vec<String>,
    pub attrs: Vec<AttrSelector>,
    pub pseudos: Vec<PseudoClass>,
    pub universal: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Selector {
    /// Compostos da esquerda para a direita; `combinators[i]` liga
    /// `compounds[i]` a `compounds[i + 1]`.
    pub compounds: Vec<CompoundSelector>,
    pub combinators: Vec<Combinator>,
    pub specificity: (u32, u32, u32),
}

#[derive(Debug, Clone)]
pub struct Rule {
    pub selectors: Vec<Selector>,
    pub declarations: Vec<Declaration>,
    pub order: usize,
}

#[derive(Debug, Clone, Default)]
pub struct Stylesheet {
    pub rules: Vec<Rule>,
    next_order: usize,
}

fn parse_declarations(input: &str) -> Vec<Declaration> {
    let mut out = Vec::new();
    let bytes = input.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut depth_paren = 0i32;
    let mut quote: Option<u8> = None;
    while i <= bytes.len() {
        let at_end = i == bytes.len();
        let b = if at_end { b';' } else { bytes[i] };
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'(' => depth_paren += 1,
            b')' => depth_paren = (depth_paren - 1).max(0),
            b';' if depth_paren == 0 || at_end => {
                let part = &input[start..i];
                if let Some(colon) = part.find(':') {
                    let prop_raw = part[..colon].trim();
                    let prop = if prop_raw.starts_with("--") {
                        prop_raw.to_string()
                    } else {
                        prop_raw.to_ascii_lowercase()
                    };
                    let value = part[colon + 1..].trim().to_string();
                    if !prop.is_empty() && !value.is_empty() && !prop.contains('{') {
                        out.push(Declaration {
                            property: prop,
                            value,
                        });
                    }
                }
                start = i + 1;
            }
            _ => {}
        }
        if at_end {
            break;
        }
        i += 1;
    }
    out
}

fn split_top_level(input: &str, sep: u8) -> Vec<&str> {
    let bytes = input.as_bytes();
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut paren = 0i32;
    let mut bracket = 0i32;
    let mut quote: Option<u8> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'(' => paren += 1,
            b')' => paren = (paren - 1).max(0),
            b'[' => bracket += 1,
            b']' => bracket = (bracket - 1).max(0),
            _ if b == sep && paren == 0 && bracket == 0 => {
                out.push(&input[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    out.push(&input[start..]);
    out
}

fn find_close_paren(s: &str, open: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth = 1i32;
    let mut quote: Option<u8> = None;
    let mut i = open + 1;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn parse_attr_selector(inner: &str) -> Option<AttrSelector> {
    let t = inner.trim();
    if t.is_empty() {
        return None;
    }
    // nome
    let bytes = t.as_bytes();
    let mut i = 0usize;
    while i < bytes.len()
        && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b'_' || bytes[i] == b':')
    {
        i += 1;
    }
    if i == 0 {
        return None;
    }
    let name = t[..i].to_ascii_lowercase();
    let rest = t[i..].trim();
    if rest.is_empty() {
        return Some(AttrSelector {
            name,
            op: AttrOp::Exists,
            value: String::new(),
            case_insensitive: false,
        });
    }
    let (op, rest2) = if let Some(r) = rest.strip_prefix("~=") {
        (AttrOp::Includes, r)
    } else if let Some(r) = rest.strip_prefix("|=") {
        (AttrOp::DashMatch, r)
    } else if let Some(r) = rest.strip_prefix("^=") {
        (AttrOp::Prefix, r)
    } else if let Some(r) = rest.strip_prefix("$=") {
        (AttrOp::Suffix, r)
    } else if let Some(r) = rest.strip_prefix("*=") {
        (AttrOp::Substring, r)
    } else if let Some(r) = rest.strip_prefix('=') {
        (AttrOp::Eq, r)
    } else {
        return None;
    };
    let rest2 = rest2.trim();
    let mut case_insensitive = false;
    let mut val = rest2.to_string();
    // Remove flags finais (i/s) depois do valor entre aspas ou não.
    if val.ends_with(" i") || val.ends_with(" I") {
        case_insensitive = true;
        val.truncate(val.len() - 2);
        val = val.trim().to_string();
    } else if val.ends_with(" s") || val.ends_with(" S") {
        val.truncate(val.len() - 2);
        val = val.trim().to_string();
    }
    if (val.starts_with('"') && val.ends_with('"') && val.len() >= 2)
        || (val.starts_with('\'') && val.ends_with('\'') && val.len() >= 2)
    {
        val = val[1..val.len() - 1].to_string();
    }
    Some(AttrSelector {
        name,
        op,
        value: val,
        case_insensitive,
    })
}

fn parse_compound(s: &str) -> Option<CompoundSelector> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let mut c = CompoundSelector {
        tag: None,
        id: None,
        classes: Vec::new(),
        attrs: Vec::new(),
        pseudos: Vec::new(),
        universal: false,
    };
    let bytes = s.as_bytes();
    let mut i = 0usize;
    if bytes[0] == b'*' {
        c.universal = true;
        i = 1;
    } else if bytes[0].is_ascii_alphabetic() {
        let start = i;
        while i < bytes.len()
            && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b'_')
        {
            i += 1;
        }
        c.tag = Some(s[start..i].to_ascii_lowercase());
    }
    while i < bytes.len() {
        match bytes[i] {
            b'#' => {
                i += 1;
                let start = i;
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b'_')
                {
                    i += 1;
                }
                if i == start {
                    return None;
                }
                if c.id.is_some() {
                    return None;
                }
                c.id = Some(s[start..i].to_string());
            }
            b'.' => {
                i += 1;
                let start = i;
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b'_')
                {
                    i += 1;
                }
                if i == start {
                    return None;
                }
                c.classes.push(s[start..i].to_string());
            }
            b'[' => {
                let start = i + 1;
                let mut j = start;
                let mut quote: Option<u8> = None;
                while j < bytes.len() {
                    let b = bytes[j];
                    if let Some(q) = quote {
                        if b == q {
                            quote = None;
                        }
                        j += 1;
                        continue;
                    }
                    match b {
                        b'"' | b'\'' => quote = Some(b),
                        b']' => break,
                        _ => {}
                    }
                    j += 1;
                }
                if j >= bytes.len() {
                    return None;
                }
                let attr = parse_attr_selector(&s[start..j])?;
                c.attrs.push(attr);
                i = j + 1;
            }
            b':' => {
                if bytes.get(i + 1) == Some(&b':') {
                    // pseudo-elemento: esta regra não se aplica ao próprio nó.
                    return None;
                }
                i += 1;
                let start = i;
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b'_')
                {
                    i += 1;
                }
                if i == start {
                    return None;
                }
                let name = s[start..i].to_ascii_lowercase();
                let mut arg: Option<String> = None;
                if bytes.get(i) == Some(&b'(') {
                    let close = find_close_paren(s, i)?;
                    arg = Some(s[i + 1..close].to_string());
                    i = close + 1;
                }
                match name.as_str() {
                    "before" | "after" | "first-line" | "first-letter" | "placeholder"
                    | "selection" | "marker" | "backdrop" => return None,
                    "root" => c.pseudos.push(PseudoClass::Root),
                    "first-child" => c.pseudos.push(PseudoClass::FirstChild),
                    "last-child" => c.pseudos.push(PseudoClass::LastChild),
                    "only-child" => c.pseudos.push(PseudoClass::OnlyChild),
                    "empty" => c.pseudos.push(PseudoClass::Empty),
                    "disabled" => c.pseudos.push(PseudoClass::Disabled),
                    "checked" => c.pseudos.push(PseudoClass::Checked),
                    "link" | "any-link" => c.pseudos.push(PseudoClass::Link),
                    "not" => {
                        let inner = parse_selector_list(arg.as_deref().unwrap_or(""));
                        if inner.is_empty() {
                            return None;
                        }
                        c.pseudos.push(PseudoClass::Not(inner));
                    }
                    "is" | "matches" | "-webkit-any" => {
                        let inner = parse_selector_list(arg.as_deref().unwrap_or(""));
                        if inner.is_empty() {
                            return None;
                        }
                        c.pseudos.push(PseudoClass::Is(inner));
                    }
                    "where" => {
                        let inner = parse_selector_list(arg.as_deref().unwrap_or(""));
                        if inner.is_empty() {
                            return None;
                        }
                        c.pseudos.push(PseudoClass::Where(inner));
                    }
                    "nth-child" | "nth-last-child" | "first-of-type" | "last-of-type"
                    | "only-of-type" | "hover" | "active" | "focus" | "focus-visible"
                    | "focus-within" | "visited" | "target" | "enabled" | "required"
                    | "optional" | "read-only" | "read-write" | "scope" | "defined"
                    | "placeholder-shown" | "autofill" | "valid" | "invalid" => {
                        c.pseudos.push(PseudoClass::Never);
                    }
                    _ => c.pseudos.push(PseudoClass::Never),
                }
            }
            _ => return None,
        }
    }
    if c.tag.is_none() && !c.universal && c.id.is_none() && c.classes.is_empty() && c.attrs.is_empty()
        && c.pseudos.is_empty()
    {
        return None;
    }
    Some(c)
}

fn parse_selector_list(sel_str: &str) -> Vec<Selector> {
    let mut out = Vec::new();
    for raw in split_top_level(sel_str, b',') {
        let s = raw.trim();
        if s.is_empty() {
            continue;
        }
        let mut compounds = Vec::new();
        let mut combinators = Vec::new();
        let bytes = s.as_bytes();
        let mut i = 0usize;
        let mut pending: Option<Combinator> = None;
        let mut ok = true;
        while i < bytes.len() {
            let mut saw_ws = false;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
                saw_ws = true;
            }
            if i >= bytes.len() {
                break;
            }
            match bytes[i] {
                b'>' | b'+' | b'~' => {
                    if compounds.is_empty() || pending.is_some() || !combinators.is_empty() && combinators.len() >= compounds.len() {
                        ok = false;
                        break;
                    }
                    pending = Some(match bytes[i] {
                        b'>' => Combinator::Child,
                        b'+' => Combinator::NextSibling,
                        _ => Combinator::LaterSibling,
                    });
                    i += 1;
                    continue;
                }
                b'}' | b'{' => {
                    ok = false;
                    break;
                }
                _ => {}
            }
            // Lê um composto respeitando parênteses/colchetes/aspas.
            let start = i;
            let mut paren = 0i32;
            let mut bracket = 0i32;
            let mut quote: Option<u8> = None;
            while i < bytes.len() {
                let b = bytes[i];
                if let Some(q) = quote {
                    if b == b'\\' {
                        i += 2;
                        continue;
                    }
                    if b == q {
                        quote = None;
                    }
                    i += 1;
                    continue;
                }
                match b {
                    b'"' | b'\'' => quote = Some(b),
                    b'(' => paren += 1,
                    b')' => paren = (paren - 1).max(0),
                    b'[' => bracket += 1,
                    b']' => bracket = (bracket - 1).max(0),
                    c if paren == 0
                        && bracket == 0
                        && (c.is_ascii_whitespace() || c == b'>' || c == b'+' || c == b'~') =>
                    {
                        break;
                    }
                    _ => {}
                }
                i += 1;
            }
            let Some(comp) = parse_compound(&s[start..i]) else {
                ok = false;
                break;
            };
            if !compounds.is_empty() {
                let comb = if let Some(p) = pending.take() {
                    p
                } else if saw_ws {
                    Combinator::Descendant
                } else {
                    ok = false;
                    break;
                };
                combinators.push(comb);
            } else if pending.is_some() {
                ok = false;
                break;
            }
            compounds.push(comp);
        }
        if !ok || compounds.is_empty() || combinators.len() + 1 != compounds.len() {
            continue;
        }
        let mut spec = (0u32, 0u32, 0u32);
        for c in &compounds {
            if c.id.is_some() {
                spec.0 += 1;
            }
            spec.1 += c.classes.len() as u32;
            spec.1 += c.attrs.len() as u32;
            if c.tag.is_some() {
                spec.2 += 1;
            }
            for p in &c.pseudos {
                match p {
                    PseudoClass::Not(list) | PseudoClass::Is(list) => {
                        let best = list
                            .iter()
                            .map(|s| s.specificity)
                            .max()
                            .unwrap_or((0, 0, 0));
                        spec.0 += best.0;
                        spec.1 += best.1;
                        spec.2 += best.2;
                    }
                    PseudoClass::Where(_) => {}
                    _ => spec.1 += 1,
                }
            }
        }
        out.push(Selector {
            compounds,
            combinators,
            specificity: spec,
        });
    }
    out
}

fn find_matching_brace(css: &str, open_idx: usize) -> Option<usize> {
    // `open_idx` aponta para '{'. Retorna o índice do '}' correspondente.
    let bytes = css.as_bytes();
    let mut i = open_idx + 1;
    let mut depth = 1i32;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            if let Some(end) = css[i + 2..].find("*/") {
                i += 2 + end + 2;
                continue;
            } else {
                return None;
            }
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn parse_media_length_px(raw: &str) -> Option<f32> {
    let v = raw.trim();
    if let Some(p) = v.strip_suffix("px") {
        p.trim().parse::<f32>().ok()
    } else if let Some(p) = v.strip_suffix("em").or_else(|| v.strip_suffix("rem")) {
        p.trim().parse::<f32>().ok().map(|n| n * 16.0)
    } else {
        None
    }
}

/// Avalia uma media query simples o suficiente para o layout offline:
/// `screen`/`all`, min/max width/height, orientação e preferências comuns.
pub fn media_matches(query: &str, viewport_w: i32, viewport_h: i32) -> bool {
    let q = query.trim();
    if q.is_empty() || q.eq_ignore_ascii_case("all") || q.eq_ignore_ascii_case("screen") {
        return true;
    }
    // lista separada por vírgula: OR
    for branch in q.split(',') {
        let b = branch.trim().to_ascii_lowercase();
        if b.is_empty() {
            continue;
        }
        // Not: se começar com "not" ou "only" tratamos o básico.
        let mut negate = false;
        let mut rest = b.as_str();
        if let Some(r) = rest.strip_prefix("not ") {
            negate = true;
            rest = r.trim();
        } else if let Some(r) = rest.strip_prefix("only ") {
            rest = r.trim();
        }
        let mut ok = true;
        // Media types antes de "and".
        for part in rest.split(" and ") {
            let part = part.trim().trim_matches(|c| c == '(' || c == ')').trim();
            if part.is_empty() || part == "screen" || part == "all" {
                continue;
            }
            if part == "print" || part == "speech" {
                ok = false;
                break;
            }
            if part == "prefers-reduced-motion: reduce" || part == "prefers-reduced-motion:reduce" {
                ok = false;
                break;
            }
            if part == "hover: none" || part == "hover:none" {
                ok = false;
                break;
            }
            if part == "forced-colors: active" || part == "forced-colors:active" {
                ok = false;
                break;
            }
            let Some((name, val)) = part.split_once(':') else {
                // media type desconhecido
                if part == "dark" || part == "light" {
                    continue;
                }
                ok = false;
                break;
            };
            let name = name.trim();
            let val = val.trim();
            let val_px = parse_media_length_px(val);
            let passes = match name {
                "min-width" => val_px.map(|v| (viewport_w as f32) >= v).unwrap_or(false),
                "max-width" => val_px.map(|v| (viewport_w as f32) <= v).unwrap_or(false),
                "min-height" => val_px.map(|v| (viewport_h as f32) >= v).unwrap_or(false),
                "max-height" => val_px.map(|v| (viewport_h as f32) <= v).unwrap_or(false),
                "orientation" => {
                    if val == "landscape" {
                        viewport_w >= viewport_h
                    } else if val == "portrait" {
                        viewport_h > viewport_w
                    } else {
                        false
                    }
                }
                "prefers-color-scheme" => val == "light" || val == "dark" || val == "no-preference",
                "prefers-reduced-motion" => val == "no-preference",
                "hover" => val == "hover",
                "pointer" => val == "fine" || val == "coarse",
                "forced-colors" => val == "none",
                "min-resolution" | "max-resolution" => true,
                _ => false,
            };
            if !passes {
                ok = false;
                break;
            }
        }
        if negate {
            ok = !ok;
        }
        if ok {
            return true;
        }
    }
    false
}

fn supports_matches(prelude: &str) -> bool {
    let p = prelude.trim().to_ascii_lowercase();
    if let Some(rest) = p.strip_prefix("not ") {
        return !supports_matches(rest);
    }
    if p.contains("interpolate-size") {
        return false;
    }
    // Reconhece propriedades que implementamos; desconhecidas ficam falsas
    // para não aplicar regras experimentais por engano.
    p.contains("display:") && (p.contains("flex") || p.contains("grid"))
        || p.contains("aspect-ratio")
        || p.contains("color:")
        || p.contains("width:")
}

impl Stylesheet {
    /// Parse de folha de estilo para um viewport padrão (1024×728).
    pub fn parse(css: &str) -> Self {
        Self::parse_with_viewport(css, 1024, 728)
    }

    /// Parse de folha de estilo avaliando `@media` para o viewport dado.
    pub fn parse_with_viewport(css: &str, viewport_w: i32, viewport_h: i32) -> Self {
        let mut sheet = Stylesheet::default();
        sheet.parse_into(css, viewport_w, viewport_h);
        sheet
    }

    fn parse_into(&mut self, css: &str, viewport_w: i32, viewport_h: i32) {
        let bytes = css.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            // whitespace / comentários
            if bytes[i].is_ascii_whitespace() {
                i += 1;
                continue;
            }
            if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                if let Some(end) = css[i + 2..].find("*/") {
                    i += 2 + end + 2;
                } else {
                    break;
                }
                continue;
            }
            if bytes[i] == b'@' {
                // At-rule: nome + prelúdio até ';' ou '{'.
                let name_start = i + 1;
                let mut j = name_start;
                while j < bytes.len()
                    && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'-' || bytes[j] == b'_')
                {
                    j += 1;
                }
                let name = css[name_start..j].to_ascii_lowercase();
                let prelude_start = j;
                let mut quote = None;
                while j < bytes.len() {
                    let b = bytes[j];
                    if let Some(q) = quote {
                        if b == b'\\' {
                            j += 2;
                            continue;
                        }
                        if b == q {
                            quote = None;
                        }
                        j += 1;
                        continue;
                    }
                    match b {
                        b'"' | b'\'' => quote = Some(b),
                        b';' | b'{' => break,
                        _ => {}
                    }
                    j += 1;
                }
                if j >= bytes.len() {
                    break;
                }
                let prelude = css[prelude_start..j].trim().to_string();
                if bytes[j] == b';' {
                    i = j + 1;
                    continue;
                }
                // bloco @... { ... }
                let Some(close) = find_matching_brace(css, j) else {
                    break;
                };
                let body = &css[j + 1..close];
                i = close + 1;
                match name.as_str() {
                    "media" => {
                        if media_matches(&prelude, viewport_w, viewport_h) {
                            self.parse_into(body, viewport_w, viewport_h);
                        }
                    }
                    "supports" => {
                        if supports_matches(&prelude) {
                            self.parse_into(body, viewport_w, viewport_h);
                        }
                    }
                    "layer" => {
                        // @layer nome { ... } ou @layer { ... } (sem prelúdio de bloco)
                        self.parse_into(body, viewport_w, viewport_h);
                    }
                    _ => {
                        // @keyframes, @font-face, @container, @page etc.
                        // Ignorados com segurança nesta fatia.
                    }
                }
                continue;
            }
            // seletor até '{'
            let sel_start = i;
            let mut quote = None;
            while i < bytes.len() {
                let b = bytes[i];
                if let Some(q) = quote {
                    if b == q {
                        quote = None;
                    }
                    i += 1;
                    continue;
                }
                match b {
                    b'"' | b'\'' => {
                        quote = Some(b);
                        i += 1;
                    }
                    b'{' => break,
                    b'}' => {
                        // lixo balanceado
                        i += 1;
                        break;
                    }
                    _ => i += 1,
                }
            }
            if i >= bytes.len() {
                break;
            }
            if bytes[i] == b'}' {
                continue;
            }
            let sel_str = css[sel_start..i].trim();
            let Some(close) = find_matching_brace(css, i) else {
                break;
            };
            let body = &css[i + 1..close];
            i = close + 1;
            let selectors = parse_selector_list(sel_str);
            if selectors.is_empty() {
                continue;
            }
            let declarations = parse_declarations(body);
            if declarations.is_empty() {
                continue;
            }
            let order = self.next_order;
            self.next_order += 1;
            self.rules.push(Rule {
                selectors,
                declarations,
                order,
            });
        }
    }
}

fn match_attr_value(actual: &str, a: &AttrSelector) -> bool {
    let (actual_cmp, want_cmp);
    let (actual, want): (&str, &str) = if a.case_insensitive {
        actual_cmp = actual.to_ascii_lowercase();
        want_cmp = a.value.to_ascii_lowercase();
        (&actual_cmp, &want_cmp)
    } else {
        (actual, a.value.as_str())
    };
    match a.op {
        AttrOp::Exists => true,
        AttrOp::Eq => actual == want,
        AttrOp::Includes => actual.split_whitespace().any(|t| t == want),
        AttrOp::DashMatch => actual == want || actual.starts_with(&format!("{want}-")),
        AttrOp::Prefix => !want.is_empty() && actual.starts_with(want),
        AttrOp::Suffix => !want.is_empty() && actual.ends_with(want),
        AttrOp::Substring => !want.is_empty() && actual.contains(want),
    }
}

fn attr_of<'a>(
    attrs: &'a [(String, String)],
    name: &str,
) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn prev_element_sibling(doc: &Document, node: NodeId) -> Option<NodeId> {
    let mut cur = doc.node(node).prev_sibling;
    while let Some(id) = cur {
        if doc.node(id).data.is_element() {
            return Some(id);
        }
        cur = doc.node(id).prev_sibling;
    }
    None
}

fn next_element_sibling(doc: &Document, node: NodeId) -> Option<NodeId> {
    let mut cur = doc.node(node).next_sibling;
    while let Some(id) = cur {
        if doc.node(id).data.is_element() {
            return Some(id);
        }
        cur = doc.node(id).next_sibling;
    }
    None
}

fn match_compound(doc: &Document, id: NodeId, c: &CompoundSelector) -> bool {
    let NodeData::Element { tag, attrs } = &doc.node(id).data else {
        return false;
    };
    if let Some(t) = &c.tag {
        if !tag.eq_ignore_ascii_case(t) {
            return false;
        }
    }
    if let Some(want_id) = &c.id {
        if attr_of(attrs, "id") != Some(want_id.as_str()) {
            return false;
        }
    }
    if !c.classes.is_empty() {
        let class_attr = attr_of(attrs, "class").unwrap_or("");
        let has: Vec<&str> = class_attr.split_whitespace().collect();
        for need in &c.classes {
            if !has.iter().any(|x| x == need) {
                return false;
            }
        }
    }
    for attr in &c.attrs {
        let Some(actual) = attr_of(attrs, &attr.name) else {
            return false;
        };
        if !match_attr_value(actual, attr) {
            return false;
        }
    }
    for pseudo in &c.pseudos {
        let ok = match pseudo {
            PseudoClass::Root => tag.eq_ignore_ascii_case("html"),
            PseudoClass::FirstChild => prev_element_sibling(doc, id).is_none(),
            PseudoClass::LastChild => next_element_sibling(doc, id).is_none(),
            PseudoClass::OnlyChild => {
                prev_element_sibling(doc, id).is_none() && next_element_sibling(doc, id).is_none()
            }
            PseudoClass::Empty => doc.children(id).next().is_none(),
            PseudoClass::Disabled => attr_of(attrs, "disabled").is_some(),
            PseudoClass::Checked => attr_of(attrs, "checked").is_some(),
            PseudoClass::Link => {
                tag.eq_ignore_ascii_case("a") && attr_of(attrs, "href").is_some()
            }
            PseudoClass::Not(list) => {
                !list.iter().any(|sel| matches_selector(doc, id, sel))
            }
            PseudoClass::Is(list) | PseudoClass::Where(list) => {
                list.iter().any(|sel| matches_selector(doc, id, sel))
            }
            PseudoClass::Never => false,
        };
        if !ok {
            return false;
        }
    }
    let _ = c.universal;
    true
}

fn matches_selector(doc: &Document, node: NodeId, sel: &Selector) -> bool {
    if !doc.node(node).data.is_element() {
        return false;
    }
    let last = sel.compounds.len() - 1;
    if !match_compound(doc, node, &sel.compounds[last]) {
        return false;
    }
    match_from(doc, node, sel, last)
}

fn match_from(doc: &Document, node: NodeId, sel: &Selector, idx: usize) -> bool {
    if idx == 0 {
        return true;
    }
    let comb = sel.combinators[idx - 1];
    let want = &sel.compounds[idx - 1];
    match comb {
        Combinator::Child => {
            let Some(parent) = doc.node(node).parent else {
                return false;
            };
            if !match_compound(doc, parent, want) {
                return false;
            }
            match_from(doc, parent, sel, idx - 1)
        }
        Combinator::Descendant => {
            let mut cur = doc.node(node).parent;
            while let Some(p) = cur {
                if match_compound(doc, p, want) && match_from(doc, p, sel, idx - 1) {
                    return true;
                }
                cur = doc.node(p).parent;
            }
            false
        }
        Combinator::NextSibling => {
            let Some(sib) = prev_element_sibling(doc, node) else {
                return false;
            };
            if !match_compound(doc, sib, want) {
                return false;
            }
            match_from(doc, sib, sel, idx - 1)
        }
        Combinator::LaterSibling => {
            let mut cur = prev_element_sibling(doc, node);
            while let Some(sib) = cur {
                if match_compound(doc, sib, want) && match_from(doc, sib, sel, idx - 1) {
                    return true;
                }
                cur = prev_element_sibling(doc, sib);
            }
            false
        }
    }
}

pub fn parse_color(input: &str) -> Option<Rgba> {
    let s = input.trim().to_ascii_lowercase();
    if s == "currentcolor" {
        return None;
    }
    match s.as_str() {
        "black" => return Some([0, 0, 0, 255]),
        "white" => return Some([255, 255, 255, 255]),
        "red" => return Some([255, 0, 0, 255]),
        "green" => return Some([0, 128, 0, 255]),
        "blue" => return Some([0, 0, 255, 255]),
        "yellow" => return Some([255, 255, 0, 255]),
        "gray" | "grey" => return Some([128, 128, 128, 255]),
        "darkgray" | "darkgrey" => return Some([169, 169, 169, 255]),
        "lightgray" | "lightgrey" => return Some([211, 211, 211, 255]),
        "silver" => return Some([192, 192, 192, 255]),
        "navy" => return Some([0, 0, 128, 255]),
        "teal" => return Some([0, 128, 128, 255]),
        "purple" => return Some([128, 0, 128, 255]),
        "orange" => return Some([255, 165, 0, 255]),
        "transparent" => return Some([0, 0, 0, 0]),
        "canvas" | "window" => return Some([255, 255, 255, 255]),
        "canvastext" | "buttontext" | "linktext" => return Some([0, 0, 0, 255]),
        _ => {}
    }
    if let Some(hex) = s.strip_prefix('#') {
        let h = hex.as_bytes();
        match h.len() {
            3 | 4 => {
                let mut c = [0u8; 4];
                for i in 0..h.len() {
                    let d = (h[i] as char).to_digit(16)? as u8;
                    c[i] = d * 17;
                }
                if h.len() == 3 {
                    c[3] = 255;
                }
                return Some(c);
            }
            6 | 8 => {
                let mut c = [0u8; 4];
                for i in 0..h.len() / 2 {
                    let hi = (h[i * 2] as char).to_digit(16)? as u8;
                    let lo = (h[i * 2 + 1] as char).to_digit(16)? as u8;
                    c[i] = hi * 16 + lo;
                }
                if h.len() == 6 {
                    c[3] = 255;
                }
                return Some(c);
            }
            _ => return None,
        }
    }
    if let Some(rest) = s.strip_prefix("rgba(").and_then(|r| r.strip_suffix(')')) {
        let parts = split_top_level(rest, b',');
        if parts.len() == 4 {
            let r = parts[0].trim().parse::<u8>().ok()?;
            let g = parts[1].trim().parse::<u8>().ok()?;
            let b = parts[2].trim().parse::<u8>().ok()?;
            let a: f32 = parts[3].trim().parse().ok()?;
            return Some([r, g, b, (a.clamp(0.0, 1.0) * 255.0).round() as u8]);
        }
        // sintaxe moderna: rgb(54 56 64 / .5)
        let (rgb_part, alpha_part) = match rest.split_once('/') {
            Some((a, b)) => (a.trim(), Some(b.trim())),
            None => (rest.trim(), None),
        };
        let nums: Vec<&str> = rgb_part.split_whitespace().collect();
        if nums.len() == 3 {
            let r = nums[0].parse::<u8>().ok()?;
            let g = nums[1].parse::<u8>().ok()?;
            let b = nums[2].parse::<u8>().ok()?;
            let a = alpha_part
                .and_then(|s| s.parse::<f32>().ok())
                .unwrap_or(1.0);
            return Some([r, g, b, (a.clamp(0.0, 1.0) * 255.0).round() as u8]);
        }
    }
    if let Some(rest) = s.strip_prefix("rgb(").and_then(|r| r.strip_suffix(')')) {
        let parts = split_top_level(rest, b',');
        if parts.len() == 3 {
            let r = parts[0].trim().parse::<u8>().ok()?;
            let g = parts[1].trim().parse::<u8>().ok()?;
            let b = parts[2].trim().parse::<u8>().ok()?;
            return Some([r, g, b, 255]);
        }
        let (rgb_part, alpha_part) = match rest.split_once('/') {
            Some((a, b)) => (a.trim(), Some(b.trim())),
            None => (rest.trim(), None),
        };
        let nums: Vec<&str> = rgb_part.split_whitespace().collect();
        if nums.len() == 3 {
            let r = nums[0].parse::<u8>().ok()?;
            let g = nums[1].parse::<u8>().ok()?;
            let b = nums[2].parse::<u8>().ok()?;
            let a = alpha_part
                .and_then(|s| s.parse::<f32>().ok())
                .unwrap_or(1.0);
            return Some([r, g, b, (a.clamp(0.0, 1.0) * 255.0).round() as u8]);
        }
    }
    if let Some(rest) = s.strip_prefix("hsl(").and_then(|r| r.strip_suffix(')')) {
        let (main, alpha_part) = match rest.split_once('/') {
            Some((a, b)) => (a.trim(), Some(b.trim())),
            None => (rest.trim(), None),
        };
        let parts: Vec<&str> = main
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|x| !x.is_empty())
            .collect();
        if parts.len() == 3 {
            let h = parts[0].trim_end_matches("deg").parse::<f32>().ok()?;
            let sat = parts[1].trim_end_matches('%').parse::<f32>().ok()? / 100.0;
            let light = parts[2].trim_end_matches('%').parse::<f32>().ok()? / 100.0;
            let a = alpha_part
                .and_then(|x| x.parse::<f32>().ok())
                .unwrap_or(1.0);
            let c = (1.0 - (2.0 * light - 1.0).abs()) * sat;
            let hp = (h.rem_euclid(360.0)) / 60.0;
            let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
            let (r1, g1, b1) = match hp as i32 {
                0 => (c, x, 0.0),
                1 => (x, c, 0.0),
                2 => (0.0, c, x),
                3 => (0.0, x, c),
                4 => (x, 0.0, c),
                _ => (c, 0.0, x),
            };
            let m = light - c / 2.0;
            let to8 = |v: f32| ((v + m).clamp(0.0, 1.0) * 255.0).round() as u8;
            return Some([to8(r1), to8(g1), to8(b1), (a.clamp(0.0, 1.0) * 255.0).round() as u8]);
        }
    }
    None
}

pub fn split_css_values(value: &str) -> Vec<&str> {
    let bytes = value.as_bytes();
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    let mut depth = 0i32;
    let mut quote: Option<u8> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' | b'\'' => {
                if start.is_none() {
                    start = Some(i);
                }
                quote = Some(b);
            }
            b'(' => {
                if start.is_none() {
                    start = Some(i);
                }
                depth += 1;
            }
            b')' => {
                depth = (depth - 1).max(0);
            }
            b if b.is_ascii_whitespace() && depth == 0 => {
                if let Some(s) = start.take() {
                    out.push(&value[s..i]);
                }
            }
            _ => {
                if start.is_none() {
                    start = Some(i);
                }
            }
        }
        i += 1;
    }
    if let Some(s) = start {
        out.push(&value[s..]);
    }
    out
}

fn parse_calc_len(value: &str) -> Option<Length> {
    let inner = value
        .trim()
        .strip_prefix("calc(")?
        .strip_suffix(')')?
        .trim();
    let tokens = split_css_values(inner);
    let mut calc = CalcLen::default();
    let mut sign = 1.0f32;
    let mut any_term = false;
    for tok in tokens {
        let t = tok.trim();
        if t == "+" {
            sign = 1.0;
            continue;
        }
        if t == "-" {
            sign = -1.0;
            continue;
        }
        let (num_part, unit) = if let Some(p) = t.strip_suffix('%') {
            (p, "%")
        } else if let Some(p) = t.strip_suffix("vw") {
            (p, "vw")
        } else if let Some(p) = t.strip_suffix("vh") {
            (p, "vh")
        } else if let Some(p) = t.strip_suffix("px") {
            (p, "px")
        } else if let Some(p) = t.strip_suffix("rem") {
            (p, "rem")
        } else if let Some(p) = t.strip_suffix("em") {
            (p, "em")
        } else {
            (t, "px")
        };
        let n = num_part.trim().parse::<f32>().ok()?;
        any_term = true;
        match unit {
            "%" => calc.percent += sign * n,
            "vw" => calc.vw += sign * n,
            "vh" => calc.vh += sign * n,
            "rem" | "em" => calc.px += sign * n * 16.0,
            _ => calc.px += sign * n,
        }
        sign = 1.0;
    }
    if any_term {
        Some(Length::Calc(calc))
    } else {
        None
    }
}

fn parse_length(value: &str, allow_auto: bool) -> Option<Length> {
    let v = value.trim();
    if allow_auto && v.eq_ignore_ascii_case("auto") {
        return Some(Length::Auto);
    }
    if v.to_ascii_lowercase().starts_with("calc(") {
        if let Some(l) = parse_calc_len(v) {
            return Some(l);
        }
    }
    match v.to_ascii_lowercase().as_str() {
        "max-content" => return Some(Length::MaxContent),
        "min-content" => return Some(Length::MinContent),
        "fit-content" => return Some(Length::FitContent),
        _ => {}
    }
    if let Some(p) = v.strip_suffix('%') {
        return p.trim().parse::<f32>().ok().map(Length::Percent);
    }
    if let Some(p) = v.strip_suffix("px") {
        let n = p.trim().parse::<f32>().ok()?;
        return if n.is_finite() { Some(Length::Px(n)) } else { None };
    }
    if let Some(p) = v.strip_suffix("rem") {
        let n = p.trim().parse::<f32>().ok()?;
        return if n.is_finite() { Some(Length::Px(n * 16.0)) } else { None };
    }
    if let Some(p) = v.strip_suffix("em") {
        let n = p.trim().parse::<f32>().ok()?;
        return if n.is_finite() { Some(Length::Px(n * 16.0)) } else { None };
    }
    if let Some(p) = v.strip_suffix("pt") {
        let n = p.trim().parse::<f32>().ok()?;
        return if n.is_finite() { Some(Length::Px(n * 4.0 / 3.0)) } else { None };
    }
    // número sem unidade (0 é o caso comum; outros são tratados como px)
    if let Ok(n) = v.parse::<f32>() {
        if n.is_finite() {
            return Some(Length::Px(n));
        }
    }
    None
}

fn parse_px(value: &str) -> Option<f32> {
    let l = parse_length(value, false)?;
    match l {
        Length::Px(v) => Some(v),
        _ => None,
    }
}

fn length_px_or_zero(len: Length, base: f32) -> f32 {
    match len {
        Length::Px(v) => v,
        Length::Percent(p) => base * p / 100.0,
        Length::Calc(c) => base * c.percent / 100.0 + c.px,
        Length::Auto | Length::MaxContent | Length::MinContent | Length::FitContent => 0.0,
    }
}

fn parse_radius_len(value: &str) -> Option<Length> {
    if value.trim().ends_with('%') {
        parse_length(value, false)
    } else {
        parse_length(value, false)
    }
}

fn parse_tracks(value: &str) -> Vec<GridTrack> {
    let mut out = Vec::new();
    let v = value.trim();
    if v.is_empty() || v.eq_ignore_ascii_case("none") {
        return out;
    }
    // Expande repeat(n, ...) simples.
    let mut expanded = String::new();
    for tok in split_css_values(v) {
        if tok.starts_with("repeat(") && tok.ends_with(')') {
            let inner = &tok[7..tok.len() - 1];
            let parts = split_top_level(inner, b',');
            if parts.len() == 2 {
                let n = parts[0].trim().parse::<usize>().unwrap_or(1).min(64);
                for _ in 0..n {
                    expanded.push_str(parts[1].trim());
                    expanded.push(' ');
                }
                continue;
            }
        }
        expanded.push_str(tok);
        expanded.push(' ');
    }
    for tok in split_css_values(&expanded) {
        let t = tok.trim();
        if t.is_empty() {
            continue;
        }
        let lower = t.to_ascii_lowercase();
        if lower.starts_with("minmax(") && lower.ends_with(')') {
            let inner = &t[7..t.len() - 1];
            let parts = split_top_level(inner, b',');
            let second = parts.get(1).map(|s| s.trim()).unwrap_or("");
            let second_tracks = parse_tracks(second);
            if let Some(GridTrack::Fr(f)) = second_tracks.first() {
                out.push(GridTrack::Fr(*f));
                continue;
            }
            let first = parts.first().map(|s| s.trim()).unwrap_or("0");
            let p = parse_tracks(first);
            if let Some(tr) = p.first() {
                out.push(*tr);
            }
            continue;
        }
        if let Some(fr) = lower.strip_suffix("fr") {
            if let Ok(n) = fr.trim().parse::<f32>() {
                out.push(GridTrack::Fr(n));
                continue;
            }
        }
        if let Some(p) = lower.strip_suffix('%') {
            if let Ok(n) = p.trim().parse::<f32>() {
                out.push(GridTrack::Percent(n));
                continue;
            }
        }
        if let Some(px) = lower.strip_suffix("px") {
            if let Ok(n) = px.trim().parse::<f32>() {
                out.push(GridTrack::Px(n));
                continue;
            }
        }
        match lower.as_str() {
            "auto" => out.push(GridTrack::Auto),
            "min-content" => out.push(GridTrack::MinContent),
            "max-content" => out.push(GridTrack::MaxContent),
            _ => out.push(GridTrack::Auto),
        }
    }
    out
}

fn parse_grid_line(v: &str) -> Option<i32> {
    let v = v.trim();
    if v == "auto" || v == "span" {
        return None;
    }
    v.parse::<i32>().ok()
}

/// Resolve referências `var(--nome[, fallback])` usando as custom properties
/// do elemento (recursivamente, com limite de profundidade).
fn resolve_vars(input: &str, custom: &[(String, String)], depth: u32) -> String {
    if depth > 16 || !input.contains("var(") {
        return input.to_string();
    }
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if input[i..].starts_with("var(") {
            let start = i + 4;
            let mut j = start;
            let mut d = 1i32;
            let mut quote: Option<u8> = None;
            while j < bytes.len() && d > 0 {
                let b = bytes[j];
                if let Some(q) = quote {
                    if b == b'\\' {
                        j += 2;
                        continue;
                    }
                    if b == q {
                        quote = None;
                    }
                    j += 1;
                    continue;
                }
                match b {
                    b'"' | b'\'' => quote = Some(b),
                    b'(' => d += 1,
                    b')' => d -= 1,
                    _ => {}
                }
                if d == 0 {
                    break;
                }
                j += 1;
            }
            if d != 0 {
                out.push_str(&input[i..]);
                break;
            }
            let inner = &input[start..j];
            let mut inner_parts = inner.splitn(2, ',');
            let name = inner_parts.next().unwrap_or("").trim();
            let fallback = inner_parts.next().map(|s| s.trim());
            let found = custom
                .iter()
                .rev()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.as_str());
            let value = if let Some(v) = found {
                resolve_vars(v, custom, depth + 1)
            } else if let Some(fb) = fallback {
                resolve_vars(fb, custom, depth + 1)
            } else {
                String::new()
            };
            out.push_str(&value);
            i = j + 1;
        } else {
            let ch = input[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn parse_border_side(value: &str, current_color: Rgba) -> Option<BorderSide> {
    let mut width = 0.0f32;
    let mut solid = false;
    let mut color = current_color;
    let mut any = false;
    for tok in split_css_values(value) {
        let tl = tok.to_ascii_lowercase();
        if tl == "none" || tl == "hidden" {
            width = 0.0;
            solid = false;
            any = true;
        } else if tl == "solid" || tl == "dashed" || tl == "dotted" || tl == "double" {
            solid = true;
            any = true;
        } else if tl == "thin" {
            width = 1.0;
            any = true;
        } else if tl == "medium" {
            width = 3.0;
            any = true;
        } else if tl == "thick" {
            width = 5.0;
            any = true;
        } else if tl == "currentcolor" {
            color = current_color;
            any = true;
        } else if let Some(c) = parse_color(tok) {
            color = c;
            any = true;
        } else if let Some(w) = parse_px(tok) {
            width = w;
            any = true;
        }
    }
    if !any {
        return None;
    }
    Some(BorderSide {
        width: width.max(0.0),
        color,
        solid,
    })
}

fn parse_flex_shorthand(parts: &[&str], style: &mut ComputedStyle) {
    if parts.is_empty() {
        return;
    }
    if parts.len() == 1 {
        let p = parts[0];
        match p.to_ascii_lowercase().as_str() {
            "none" => {
                style.flex_grow = 0.0;
                style.flex_shrink = 0.0;
                style.flex_basis = Length::Auto;
                return;
            }
            "auto" => {
                style.flex_grow = 1.0;
                style.flex_shrink = 1.0;
                style.flex_basis = Length::Auto;
                return;
            }
            "initial" => {
                style.flex_grow = 0.0;
                style.flex_shrink = 1.0;
                style.flex_basis = Length::Auto;
                return;
            }
            _ => {}
        }
        if let Ok(n) = p.parse::<f32>() {
            style.flex_grow = n;
            style.flex_shrink = 1.0;
            style.flex_basis = Length::Px(0.0);
        } else if let Some(l) = parse_length(p, true) {
            style.flex_grow = 1.0;
            style.flex_shrink = 1.0;
            style.flex_basis = l;
        }
        return;
    }
    if parts.len() == 2 {
        let first_num = parts[0].parse::<f32>().ok();
        let second_num = parts[1].parse::<f32>().ok();
        if let Some(g) = first_num {
            style.flex_grow = g;
            if let Some(s) = second_num {
                style.flex_shrink = s;
                style.flex_basis = Length::Px(0.0);
            } else if let Some(l) = parse_length(parts[1], true) {
                style.flex_shrink = 1.0;
                style.flex_basis = l;
            }
        } else {
            let l = parse_length(parts[0], true).unwrap_or(Length::Auto);
            style.flex_grow = 1.0;
            style.flex_shrink = second_num.unwrap_or(1.0);
            if second_num.is_none() {
                style.flex_basis = l;
            }
        }
        return;
    }
    if parts.len() >= 3 {
        if let Ok(g) = parts[0].parse::<f32>() {
            style.flex_grow = g;
        }
        if let Ok(s) = parts[1].parse::<f32>() {
            style.flex_shrink = s;
        }
        if let Some(l) = parse_length(parts[2], true) {
            style.flex_basis = l;
        }
    }
}

fn apply_transform(style: &mut ComputedStyle, value: &str) {
    let v = value.trim();
    if v.eq_ignore_ascii_case("none") {
        style.transform_tx = Length::Px(0.0);
        style.transform_ty = Length::Px(0.0);
        style.transform_scale_x = 1.0;
        style.transform_scale_y = 1.0;
        style.transform_rotate = 0.0;
        return;
    }
    let mut rest = v;
    while let Some(open) = rest.find('(') {
        let name = rest[..open].trim().to_ascii_lowercase();
        let Some(close) = find_close_paren(rest, open) else {
            break;
        };
        let arg = &rest[open + 1..close];
        let parts: Vec<&str> = arg
            .split(|c: char| c == ',' || c.is_ascii_whitespace())
            .filter(|s| !s.trim().is_empty())
            .collect();
        match name.as_str() {
            "translatex" => {
                if let Some(l) = parts.first().and_then(|p| parse_length(p, false)) {
                    style.transform_tx = l;
                }
            }
            "translatey" => {
                if let Some(l) = parts.first().and_then(|p| parse_length(p, false)) {
                    style.transform_ty = l;
                }
            }
            "translate" => {
                if let Some(l) = parts.first().and_then(|p| parse_length(p, false)) {
                    style.transform_tx = l;
                }
                if let Some(l) = parts.get(1).and_then(|p| parse_length(p, false)) {
                    style.transform_ty = l;
                }
            }
            "translate3d" => {
                if let Some(l) = parts.first().and_then(|p| parse_length(p, false)) {
                    style.transform_tx = l;
                }
                if let Some(l) = parts.get(1).and_then(|p| parse_length(p, false)) {
                    style.transform_ty = l;
                }
            }
            "scale" => {
                if let Ok(sx) = parts.first().unwrap_or(&"1").parse::<f32>() {
                    style.transform_scale_x = sx;
                    style.transform_scale_y = parts
                        .get(1)
                        .and_then(|p| p.parse::<f32>().ok())
                        .unwrap_or(sx);
                }
            }
            "scalex" => {
                if let Some(sx) = parts.first().and_then(|p| p.parse::<f32>().ok()) {
                    style.transform_scale_x = sx;
                }
            }
            "scaley" => {
                if let Some(sy) = parts.first().and_then(|p| p.parse::<f32>().ok()) {
                    style.transform_scale_y = sy;
                }
            }
            "rotate" => {
                if let Some(p) = parts.first() {
                    let pl = p.to_ascii_lowercase();
                    if let Some(d) = pl.strip_suffix("deg") {
                        if let Ok(n) = d.parse::<f32>() {
                            style.transform_rotate = n;
                        }
                    } else if let Some(d) = pl.strip_suffix("rad") {
                        if let Ok(n) = d.parse::<f32>() {
                            style.transform_rotate = n.to_degrees();
                        }
                    } else if let Some(d) = pl.strip_suffix("turn") {
                        if let Ok(n) = d.parse::<f32>() {
                            style.transform_rotate = n * 360.0;
                        }
                    }
                }
            }
            "matrix" => {
                // matrix(a,b,c,d,tx,ty)
                if parts.len() == 6 {
                    if let (Ok(a), Ok(b), Ok(c), Ok(d), Ok(tx), Ok(ty)) = (
                        parts[0].parse::<f32>(),
                        parts[1].parse::<f32>(),
                        parts[2].parse::<f32>(),
                        parts[3].parse::<f32>(),
                        parts[4].parse::<f32>(),
                        parts[5].parse::<f32>(),
                    ) {
                        style.transform_tx = Length::Px(tx);
                        style.transform_ty = Length::Px(ty);
                        style.transform_scale_x = (a * a + b * b).sqrt();
                        style.transform_scale_y = (c * c + d * d).sqrt();
                        style.transform_rotate = b.atan2(a).to_degrees();
                    }
                }
            }
            _ => {}
        }
        rest = &rest[close + 1..];
    }
}

fn parse_font_shorthand(value: &str, style: &mut ComputedStyle) {
    let tokens = split_css_values(value);
    if tokens.is_empty() {
        return;
    }
    if tokens.len() == 1 && tokens[0].eq_ignore_ascii_case("inherit") {
        return;
    }
    let mut size_idx: Option<usize> = None;
    for (i, tok) in tokens.iter().enumerate() {
        let tl = tok.to_ascii_lowercase();
        let sizeish = tl.contains("px")
            || tl.contains("em")
            || tl.contains("rem")
            || tl.contains('%')
            || tl.contains("pt")
            || matches!(
                tl.as_str(),
                "xx-small" | "x-small" | "small" | "medium" | "large" | "x-large" | "xx-large"
            );
        if sizeish {
            size_idx = Some(i);
            break;
        }
    }
    let Some(idx) = size_idx else {
        return;
    };
    let mut weight = 400u32;
    for tok in &tokens[..idx] {
        let tl = tok.to_ascii_lowercase();
        if tl == "bold" || tl == "bolder" {
            weight = 700;
        } else if tl == "italic" || tl == "oblique" {
            style.italic = true;
        } else if let Ok(n) = tl.parse::<u32>() {
            if (100..=900).contains(&n) {
                weight = n;
            }
        }
    }
    style.font_weight = weight;
    style.bold = weight >= 600;
    let size_tok = tokens[idx];
    let (size_part, lh_part) = match size_tok.split_once('/') {
        Some((a, b)) => (a, Some(b)),
        None => (size_tok, None),
    };
    if let Some(px) = parse_px(size_part) {
        style.font_size = px.max(1.0);
    } else if let Some(l) = parse_length(size_part, false) {
        match l {
            Length::Px(v) => style.font_size = v.max(1.0),
            Length::Percent(p) => style.font_size = (style.font_size * p / 100.0).max(1.0),
            _ => {}
        }
    } else {
        match size_part.to_ascii_lowercase().as_str() {
            "xx-small" => style.font_size = 9.0,
            "x-small" => style.font_size = 10.0,
            "small" => style.font_size = 13.0,
            "medium" => style.font_size = 16.0,
            "large" => style.font_size = 18.0,
            "x-large" => style.font_size = 24.0,
            _ => {}
        }
    }
    if let Some(lh) = lh_part {
        if let Ok(n) = lh.parse::<f32>() {
            style.line_height = LineHeight::Number(n);
        } else if let Some(l) = parse_length(lh, false) {
            match l {
                Length::Px(v) => style.line_height = LineHeight::Px(v),
                Length::Percent(p) => style.line_height = LineHeight::Percent(p),
                _ => {}
            }
        }
    } else {
        style.line_height = LineHeight::Normal;
    }
    if idx + 1 < tokens.len() {
        style.font_family = tokens[idx + 1..].join(" ");
    }
}

fn parse_grid_line_pair(value: &str) -> (Option<i32>, Option<i32>) {
    let parts = split_top_level(value, b'/');
    let start = parts.first().and_then(|s| parse_grid_line(s));
    let end = parts.get(1).and_then(|s| parse_grid_line(s));
    (start, end)
}

fn apply_decl(style: &mut ComputedStyle, property: &str, value: &str) {
    let v = value.trim();
    if v.is_empty() {
        return;
    }
    let low = v.to_ascii_lowercase();
    match property {
        "display" => {
            style.display = match low.as_str() {
                "none" => Display::None,
                "block" | "list-item" | "table" | "flow-root" | "table-row" => Display::Block,
                "inline" => Display::Inline,
                "inline-block" | "table-cell" => Display::InlineBlock,
                "flex" => Display::Flex,
                "inline-flex" => Display::InlineFlex,
                "grid" => Display::Grid,
                "inline-grid" => Display::InlineGrid,
                "contents" => Display::Contents,
                _ => return,
            };
        }
        "position" => {
            style.position = match low.as_str() {
                "relative" => Position::Relative,
                "absolute" => Position::Absolute,
                "fixed" => Position::Fixed,
                "sticky" => Position::Sticky,
                _ => Position::Static,
            };
        }
        "top" | "inset-block-start" | "inset-block" => {
            if let Some(l) = parse_length(v, true) {
                style.top = l;
            }
        }
        "bottom" | "inset-block-end" => {
            if let Some(l) = parse_length(v, true) {
                style.bottom = l;
            }
        }
        "left" | "inset-inline-start" => {
            if let Some(l) = parse_length(v, true) {
                style.left = l;
            }
        }
        "right" | "inset-inline-end" => {
            if let Some(l) = parse_length(v, true) {
                style.right = l;
            }
        }
        "inset" => {
            let vals = split_css_values(v);
            let vals: Vec<Length> = vals
                .iter()
                .filter_map(|s| parse_length(s, true))
                .collect();
            if !vals.is_empty() {
                let pick = |i: usize| vals.get(i.min(vals.len() - 1)).copied().unwrap_or(Length::Auto);
                style.top = pick(0);
                style.right = if vals.len() >= 2 { pick(1) } else { pick(0) };
                style.bottom = if vals.len() >= 3 { pick(2) } else { pick(0) };
                style.left = if vals.len() >= 4 { pick(3) } else if vals.len() >= 2 { pick(1) } else { pick(0) };
            }
        }
        "z-index" => {
            if low == "auto" {
                style.z_index = None;
            } else if let Ok(z) = v.parse::<i32>() {
                style.z_index = Some(z);
            }
        }
        "opacity" => {
            if let Ok(o) = v.parse::<f32>() {
                style.opacity = o.clamp(0.0, 1.0);
            }
        }
        "visibility" => {
            style.visibility = match low.as_str() {
                "hidden" => Visibility::Hidden,
                "collapse" => Visibility::Collapse,
                _ => Visibility::Visible,
            };
        }
        "overflow" => {
            let vals = split_css_values(v);
            let parse_ov = |s: &str| match s.to_ascii_lowercase().as_str() {
                "hidden" => Overflow::Hidden,
                "clip" => Overflow::Clip,
                "auto" => Overflow::Auto,
                "scroll" => Overflow::Scroll,
                _ => Overflow::Visible,
            };
            if let Some(first) = vals.first() {
                let ox = parse_ov(first);
                let oy = if vals.len() >= 2 {
                    parse_ov(vals[1])
                } else if matches!(ox, Overflow::Auto | Overflow::Scroll) {
                    ox
                } else {
                    ox
                };
                style.overflow_x = ox;
                style.overflow_y = oy;
            }
        }
        "overflow-x" => {
            style.overflow_x = match low.as_str() {
                "hidden" => Overflow::Hidden,
                "clip" => Overflow::Clip,
                "auto" => Overflow::Auto,
                "scroll" => Overflow::Scroll,
                _ => Overflow::Visible,
            };
        }
        "overflow-y" => {
            style.overflow_y = match low.as_str() {
                "hidden" => Overflow::Hidden,
                "clip" => Overflow::Clip,
                "auto" => Overflow::Auto,
                "scroll" => Overflow::Scroll,
                _ => Overflow::Visible,
            };
        }
        "box-sizing" => {
            style.box_sizing = if low == "border-box" {
                BoxSizing::BorderBox
            } else {
                BoxSizing::ContentBox
            };
        }
        "color" => {
            if low == "currentcolor" {
                // sem mudança
            } else if low == "inherit" {
                // tratado antes da chamada
            } else if let Some(c) = parse_color(v) {
                style.color = c;
            }
        }
        "background-color" => {
            if let Some(c) = parse_color(v) {
                style.background = c;
            }
        }
        "background-image" => {
            if low == "none" {
                style.background_image = None;
            } else {
                style.background_image = Some(v.to_string());
            }
        }
        "background" => {
            if low == "inherit" {
                // tratado em compute_styles
            } else if low == "none" {
                style.background = [0, 0, 0, 0];
                style.background_image = None;
            } else {
                let tokens = split_css_values(v);
                let mut found_color = None;
                let mut found_image: Option<String> = None;
                for tok in tokens {
                    let tl = tok.to_ascii_lowercase();
                    if tl.starts_with("linear-gradient(")
                        || tl.starts_with("radial-gradient(")
                        || tl.starts_with("conic-gradient(")
                        || tl.starts_with("url(")
                        || tl.starts_with("repeating-")
                    {
                        found_image = Some(tok.to_string());
                        continue;
                    }
                    if let Some(c) = parse_color(tok) {
                        found_color = Some(c);
                    }
                }
                // shorthand reseta cor para transparente se não especificada
                style.background = found_color.unwrap_or([0, 0, 0, 0]);
                style.background_image = found_image;
            }
        }
        "background-position" | "background-repeat" | "background-size"
        | "background-clip" | "background-origin" | "background-attachment" => {}
        "width" | "inline-size" => {
            if let Some(l) = parse_length(v, true) {
                style.width = l;
            }
        }
        "height" | "block-size" => {
            if let Some(l) = parse_length(v, true) {
                style.height = l;
            }
        }
        "min-width" | "min-inline-size" => {
            if let Some(l) = parse_length(v, true) {
                style.min_width = l;
            }
        }
        "max-width" | "max-inline-size" => {
            if let Some(l) = parse_length(v, true) {
                style.max_width = l;
            }
        }
        "min-height" | "min-block-size" => {
            if let Some(l) = parse_length(v, true) {
                style.min_height = l;
            }
        }
        "max-height" | "max-block-size" => {
            if let Some(l) = parse_length(v, true) {
                style.max_height = l;
            }
        }
        "margin" => {
            let vals = split_css_values(v);
            if vals.is_empty() || vals.len() > 4 {
                return;
            }
            let parse_v = |s: &str| parse_length(s, true).unwrap_or(Length::Px(0.0));
            let (t, r, b, l) = match vals.len() {
                1 => (vals[0], vals[0], vals[0], vals[0]),
                2 => (vals[0], vals[1], vals[0], vals[1]),
                3 => (vals[0], vals[1], vals[2], vals[1]),
                _ => (vals[0], vals[1], vals[2], vals[3]),
            };
            style.margin_top = parse_v(t);
            style.margin_right = parse_v(r);
            style.margin_bottom = parse_v(b);
            style.margin_left = parse_v(l);
        }
        "margin-top" | "margin-block-start" => {
            if let Some(l) = parse_length(v, true) { style.margin_top = l; }
        }
        "margin-bottom" | "margin-block-end" => {
            if let Some(l) = parse_length(v, true) { style.margin_bottom = l; }
        }
        "margin-left" | "margin-inline-start" => {
            if let Some(l) = parse_length(v, true) {
                style.margin_left = l;
            }
        }
        "margin-right" | "margin-inline-end" => {
            if let Some(l) = parse_length(v, true) {
                style.margin_right = l;
            }
        }
        "margin-block" => {
            let vals = split_css_values(v);
            if let Some(t) = vals.first().and_then(|s| parse_length(s, true)) {
                style.margin_top = t;
                style.margin_bottom = vals.get(1).and_then(|s| parse_length(s, true)).unwrap_or(t);
            }
        }
        "margin-inline" => {
            let vals = split_css_values(v);
            if let Some(l) = vals.first().and_then(|s| parse_length(s, true)) {
                style.margin_left = l;
                style.margin_right = vals.get(1).and_then(|s| parse_length(s, true)).unwrap_or(l);
            }
        }
        "padding" => {
            let vals = split_css_values(v);
            if vals.is_empty() || vals.len() > 4 {
                return;
            }
            let vals: Vec<f32> = vals.iter().map(|s| parse_px(s).unwrap_or(0.0)).collect();
            let (t, r, b, l) = match vals.len() {
                1 => (vals[0], vals[0], vals[0], vals[0]),
                2 => (vals[0], vals[1], vals[0], vals[1]),
                3 => (vals[0], vals[1], vals[2], vals[1]),
                _ => (vals[0], vals[1], vals[2], vals[3]),
            };
            style.padding_top = t;
            style.padding_right = r;
            style.padding_bottom = b;
            style.padding_left = l;
        }
        "padding-top" | "padding-block-start" => {
            style.padding_top = parse_px(v).unwrap_or(style.padding_top);
        }
        "padding-right" | "padding-inline-end" => {
            style.padding_right = parse_px(v).unwrap_or(style.padding_right);
        }
        "padding-bottom" | "padding-block-end" => {
            style.padding_bottom = parse_px(v).unwrap_or(style.padding_bottom);
        }
        "padding-left" | "padding-inline-start" => {
            style.padding_left = parse_px(v).unwrap_or(style.padding_left);
        }
        "padding-block" => {
            let vals = split_css_values(v);
            if let Some(t) = vals.first().and_then(|s| parse_px(s)) {
                style.padding_top = t;
                style.padding_bottom = vals.get(1).and_then(|s| parse_px(s)).unwrap_or(t);
            }
        }
        "padding-inline" => {
            let vals = split_css_values(v);
            if let Some(l) = vals.first().and_then(|s| parse_px(s)) {
                style.padding_left = l;
                style.padding_right = vals.get(1).and_then(|s| parse_px(s)).unwrap_or(l);
            }
        }
        "border" => {
            if let Some(side) = parse_border_side(v, style.color) {
                style.border_top = side;
                style.border_right = side;
                style.border_bottom = side;
                style.border_left = side;
                style.border_width = side.width;
                style.border_color = side.color;
                style.border_solid = side.solid && side.width > 0.0;
            }
        }
        "border-top" => {
            if let Some(side) = parse_border_side(v, style.color) {
                style.border_top = side;
            }
        }
        "border-right" => {
            if let Some(side) = parse_border_side(v, style.color) {
                style.border_right = side;
            }
        }
        "border-bottom" => {
            if let Some(side) = parse_border_side(v, style.color) {
                style.border_bottom = side;
            }
        }
        "border-left" => {
            if let Some(side) = parse_border_side(v, style.color) {
                style.border_left = side;
            }
        }
        "border-width" => {
            if let Some(w) = parse_px(v) {
                for side in [
                    &mut style.border_top,
                    &mut style.border_right,
                    &mut style.border_bottom,
                    &mut style.border_left,
                ] {
                    side.width = w;
                    if w > 0.0 && !side.solid {
                        side.solid = true;
                    }
                }
                style.border_width = w;
                if w > 0.0 && !style.border_solid {
                    style.border_solid = true;
                }
            }
        }
        "border-color" => {
            if let Some(c) = parse_color(v) {
                style.border_top.color = c;
                style.border_right.color = c;
                style.border_bottom.color = c;
                style.border_left.color = c;
                style.border_color = c;
            }
        }
        "border-style" => {
            let solid = v.eq_ignore_ascii_case("solid") && style.border_width > 0.0;
            for side in [
                &mut style.border_top,
                &mut style.border_right,
                &mut style.border_bottom,
                &mut style.border_left,
            ] {
                side.solid = v != "none" && v != "hidden";
            }
            style.border_solid = solid;
        }
        "border-bottom-width" => {
            if let Some(w) = parse_px(v) {
                style.border_bottom.width = w;
            }
        }
        "border-bottom-color" => {
            if let Some(c) = parse_color(v) {
                style.border_bottom.color = c;
            }
        }
        "border-radius" => {
            // descarta parte elíptica após '/'
            let main = v.split('/').next().unwrap_or(v);
            let vals = split_css_values(main);
            let vals: Vec<Length> = vals
                .iter()
                .filter_map(|s| parse_radius_len(s))
                .collect();
            if !vals.is_empty() {
                let pick = |i: usize| vals.get(i.min(vals.len() - 1)).copied().unwrap_or(Length::Px(0.0));
                let (tl, tr, br, bl) = match vals.len() {
                    1 => (vals[0], vals[0], vals[0], vals[0]),
                    2 => (vals[0], vals[1], vals[0], vals[1]),
                    3 => (vals[0], vals[1], vals[2], vals[1]),
                    _ => (vals[0], vals[1], vals[2], vals[3]),
                };
                let _ = pick;
                style.border_radius = BorderRadius { tl, tr, br, bl };
            }
        }
        "font-size" => {
            if let Some(l) = parse_length(v, false) {
                match l {
                    Length::Px(px) => style.font_size = px.max(1.0),
                    Length::Percent(p) => {
                        style.font_size = (style.font_size * p / 100.0).max(1.0)
                    }
                    _ => {}
                }
            } else if let Some(p) = v.strip_suffix("em") {
                if let Ok(n) = p.trim().parse::<f32>() {
                    style.font_size = (style.font_size * n).max(1.0);
                }
            } else {
                match low.as_str() {
                    "xx-small" => style.font_size = 9.0,
                    "x-small" => style.font_size = 10.0,
                    "small" => style.font_size = 13.0,
                    "medium" => style.font_size = 16.0,
                    "large" => style.font_size = 18.0,
                    "x-large" => style.font_size = 24.0,
                    "xx-large" => style.font_size = 32.0,
                    _ => {}
                }
            }
        }
        "font-weight" => {
            let w = match low.as_str() {
                "bold" | "bolder" => Some(700),
                "normal" | "lighter" => Some(400),
                _ => v.parse::<u32>().ok(),
            };
            if let Some(w) = w {
                style.font_weight = w;
                style.bold = w >= 600;
            }
        }
        "font-style" => {
            style.italic = low.starts_with("italic") || low.starts_with("oblique");
        }
        "font-family" => {
            style.font_family = v.to_string();
        }
        "font" => {
            parse_font_shorthand(v, style);
        }
        "line-height" => {
            if low == "normal" {
                style.line_height = LineHeight::Normal;
            } else if let Some(p) = v.strip_suffix('%') {
                if let Ok(n) = p.trim().parse::<f32>() {
                    style.line_height = LineHeight::Percent(n);
                }
            } else if let Some(p) = v.strip_suffix("px") {
                if let Ok(n) = p.trim().parse::<f32>() {
                    style.line_height = LineHeight::Px(n);
                }
            } else if let Some(p) = v.strip_suffix("em") {
                if let Ok(n) = p.trim().parse::<f32>() {
                    style.line_height = LineHeight::Px(style.font_size * n);
                }
            } else if let Ok(n) = v.parse::<f32>() {
                style.line_height = LineHeight::Number(n);
            }
        }
        "letter-spacing" => {
            if low != "normal" {
                if let Some(px) = parse_px(v) {
                    style.letter_spacing = px;
                }
            }
        }
        "text-align" => {
            style.text_align = match low.as_str() {
                "center" => TextAlign::Center,
                "right" | "end" => TextAlign::Right,
                _ => TextAlign::Left,
            };
        }
        "text-transform" => {
            style.text_transform = match low.as_str() {
                "uppercase" => TextTransform::Uppercase,
                "lowercase" => TextTransform::Lowercase,
                "capitalize" => TextTransform::Capitalize,
                _ => TextTransform::None,
            };
        }
        "white-space" => {
            style.white_space = match low.as_str() {
                "nowrap" => WhiteSpace::NoWrap,
                "pre" => WhiteSpace::Pre,
                "pre-wrap" => WhiteSpace::PreWrap,
                "pre-line" => WhiteSpace::PreLine,
                _ => WhiteSpace::Normal,
            };
        }
        "flex" => {
            let parts = split_css_values(v);
            parse_flex_shorthand(&parts, style);
        }
        "flex-grow" => {
            if let Ok(n) = v.parse::<f32>() {
                style.flex_grow = n.max(0.0);
            }
        }
        "flex-shrink" => {
            if let Ok(n) = v.parse::<f32>() {
                style.flex_shrink = n.max(0.0);
            }
        }
        "flex-basis" => {
            if let Some(l) = parse_length(v, true) {
                style.flex_basis = l;
            }
        }
        "flex-direction" => {
            style.flex_direction = match low.as_str() {
                "row-reverse" => FlexDirection::RowReverse,
                "column" => FlexDirection::Column,
                "column-reverse" => FlexDirection::ColumnReverse,
                _ => FlexDirection::Row,
            };
        }
        "flex-wrap" => {
            style.flex_wrap = match low.as_str() {
                "wrap" => FlexWrap::Wrap,
                "wrap-reverse" => FlexWrap::WrapReverse,
                _ => FlexWrap::NoWrap,
            };
        }
        "flex-flow" => {
            for tok in split_css_values(v) {
                match tok.to_ascii_lowercase().as_str() {
                    "row" => style.flex_direction = FlexDirection::Row,
                    "row-reverse" => style.flex_direction = FlexDirection::RowReverse,
                    "column" => style.flex_direction = FlexDirection::Column,
                    "column-reverse" => style.flex_direction = FlexDirection::ColumnReverse,
                    "wrap" => style.flex_wrap = FlexWrap::Wrap,
                    "wrap-reverse" => style.flex_wrap = FlexWrap::WrapReverse,
                    "nowrap" => style.flex_wrap = FlexWrap::NoWrap,
                    _ => {}
                }
            }
        }
        "order" => {
            if let Ok(n) = v.parse::<i32>() {
                style.order = n;
            }
        }
        "justify-content" => {
            style.justify_content = match low.as_str() {
                "center" => JustifyContent::Center,
                "flex-end" | "end" | "flow-end" => JustifyContent::FlexEnd,
                "space-between" => JustifyContent::SpaceBetween,
                "space-around" => JustifyContent::SpaceAround,
                "space-evenly" => JustifyContent::SpaceEvenly,
                "start" | "flex-start" | "left" => JustifyContent::FlexStart,
                _ => JustifyContent::FlexStart,
            };
        }
        "align-items" => {
            if let Some(a) = AlignItems::from_align_self(v) {
                style.align_items = a;
            }
        }
        "align-self" => {
            style.align_self = AlignItems::from_align_self(&low);
        }
        "align-content" => {
            if let Some(a) = AlignItems::from_align_self(v) {
                style.align_content = a;
            }
        }
        "justify-items" => {
            if let Some(a) = AlignItems::from_align_self(v) {
                style.justify_items = a;
            }
        }
        "place-items" => {
            let vals = split_css_values(v);
            if let Some(a) = vals.first().and_then(|s| AlignItems::from_align_self(s.to_ascii_lowercase().as_str())) {
                style.align_items = a;
            }
            if let Some(j) = vals.get(1).or(vals.first()).and_then(|s| AlignItems::from_align_self(s.to_ascii_lowercase().as_str())) {
                style.justify_items = j;
            }
        }
        "place-content" => {
            let vals = split_css_values(v);
            if let Some(a) = vals.first().and_then(|s| AlignItems::from_align_self(s.to_ascii_lowercase().as_str())) {
                style.align_content = a;
            }
            if let Some(first) = vals.first() {
                let s = first.to_ascii_lowercase();
                style.justify_content = match s.as_str() {
                    "center" => JustifyContent::Center,
                    "space-between" => JustifyContent::SpaceBetween,
                    "space-around" => JustifyContent::SpaceAround,
                    "space-evenly" => JustifyContent::SpaceEvenly,
                    "flex-end" | "end" => JustifyContent::FlexEnd,
                    _ => JustifyContent::FlexStart,
                };
            }
        }
        "gap" | "grid-gap" => {
            let vals = split_css_values(v);
            let g0 = vals.first().and_then(|s| parse_px(s)).unwrap_or(0.0);
            let g1 = vals.get(1).and_then(|s| parse_px(s)).unwrap_or(g0);
            if vals.len() == 1 {
                style.row_gap = g0;
                style.column_gap = g0;
            } else {
                style.row_gap = g0;
                style.column_gap = g1;
            }
        }
        "row-gap" | "grid-row-gap" => {
            style.row_gap = parse_px(v).unwrap_or(0.0);
        }
        "column-gap" | "grid-column-gap" => {
            style.column_gap = parse_px(v).unwrap_or(0.0);
        }
        "grid-template-columns" => {
            style.grid_columns = parse_tracks(v);
        }
        "grid-template-rows" => {
            style.grid_rows = parse_tracks(v);
        }
        "grid-column" => {
            let (s, e) = parse_grid_line_pair(v);
            style.grid_column_start = s;
            style.grid_column_end = e;
        }
        "grid-row" => {
            let (s, e) = parse_grid_line_pair(v);
            style.grid_row_start = s;
            style.grid_row_end = e;
        }
        "grid-column-start" => {
            style.grid_column_start = parse_grid_line(v);
        }
        "grid-column-end" => {
            style.grid_column_end = parse_grid_line(v);
        }
        "grid-row-start" => {
            style.grid_row_start = parse_grid_line(v);
        }
        "grid-row-end" => {
            style.grid_row_end = parse_grid_line(v);
        }
        "grid-area" => {
            let parts = split_top_level(v, b'/');
            let row_s = parts.first().and_then(|s| parse_grid_line(s));
            let col_s = parts.get(1).and_then(|s| parse_grid_line(s));
            let row_e = parts.get(2).and_then(|s| parse_grid_line(s));
            let col_e = parts.get(3).and_then(|s| parse_grid_line(s));
            style.grid_row_start = row_s;
            style.grid_column_start = col_s;
            style.grid_row_end = row_e;
            style.grid_column_end = col_e;
        }
        "transform" => {
            apply_transform(style, v);
        }
        "fill" => {
            if low == "currentcolor" {
                style.fill_current = true;
                style.fill = None;
            } else if low == "none" {
                style.fill_current = false;
                style.fill = Some([0, 0, 0, 0]);
            } else if let Some(c) = parse_color(v) {
                style.fill_current = false;
                style.fill = Some(c);
            }
        }
        "stroke" => {
            if low == "currentcolor" {
                style.stroke_current = true;
                style.stroke = None;
            } else if low == "none" {
                style.stroke_current = false;
                style.stroke = Some([0, 0, 0, 0]);
            } else if let Some(c) = parse_color(v) {
                style.stroke_current = false;
                style.stroke = Some(c);
            }
        }
        "stroke-width" => {
            if let Some(px) = parse_px(v) {
                style.stroke_width = px;
            }
        }
        "box-shadow" | "text-shadow" | "cursor" | "pointer-events" | "user-select"
        | "outline" | "outline-offset" | "clip-path" | "filter" | "content" | "list-style"
        | "text-decoration" | "text-overflow" | "resize" | "appearance" | "transition"
        | "animation" | "stroke-linecap"
        | "stroke-linejoin" | "object-fit" | "object-position" | "vertical-align"
        | "isolation" | "mix-blend-mode" | "will-change" | "contain" | "touch-action"
        | "scrollbar-width" | "aspect-ratio" | "grid-template-areas" | "grid-auto-flow"
        | "grid-auto-columns" | "grid-auto-rows" | "justify-self" | "place-self" => {}
        _ => {}
    }
}

/// Remove `!important` (não suportado nesta fatia) e normaliza.
fn clean_value(v: &str) -> &str {
    let t = v.trim();
    if let Some(pos) = t.to_ascii_lowercase().rfind("!important") {
        t[..pos].trim()
    } else {
        t
    }
}

fn parse_inline_style(style_attr: &str) -> Vec<Declaration> {
    parse_declarations(style_attr)
        .into_iter()
        .map(|mut d| {
            d.value = clean_value(&d.value).to_string();
            d
        })
        .collect()
}

/// Extrai e combina todas as folhas `<style>` do documento (viewport
/// padrão 1024×728 e sem diretório base para `<link>` locais).
pub fn collect_stylesheets(doc: &Document) -> Stylesheet {
    collect_stylesheets_for(doc, None, 1024, 728)
}

/// Combina `<style>` e `<link rel=stylesheet>` locais (resolvidos relativos
/// a `base_dir`) avaliando `@media` para o viewport dado.
pub fn collect_stylesheets_for(
    doc: &Document,
    base_dir: Option<&std::path::Path>,
    viewport_w: i32,
    viewport_h: i32,
) -> Stylesheet {
    let mut sheet = Stylesheet::default();
    let append = |parsed: Stylesheet, sheet: &mut Stylesheet| {
        for mut rule in parsed.rules {
            rule.order = sheet.next_order;
            sheet.next_order += 1;
            sheet.rules.push(rule);
        }
    };
    for id in doc.preorder() {
        let tag = doc.tag_name(id);
        if tag == Some("style") {
            let css = doc.text_content(id);
            let parsed = Stylesheet::parse_with_viewport(&css, viewport_w, viewport_h);
            append(parsed, &mut sheet);
        } else if tag == Some("link") {
            let rel = doc.attr(id, "rel").unwrap_or("");
            if !rel
                .split_whitespace()
                .any(|r| r.eq_ignore_ascii_case("stylesheet"))
            {
                continue;
            }
            let Some(href) = doc.attr(id, "href") else {
                continue;
            };
            if href.starts_with("http://") || href.starts_with("https://") || href.starts_with("//")
            {
                continue;
            }
            let Some(base) = base_dir else { continue };
            let path = base.join(href.trim());
            if let Ok(css) = std::fs::read_to_string(&path) {
                let parsed = Stylesheet::parse_with_viewport(&css, viewport_w, viewport_h);
                append(parsed, &mut sheet);
            }
        }
    }
    sheet
}

fn inherit_property(style: &mut ComputedStyle, parent: &ComputedStyle, property: &str) {
    match property {
        "color" => style.color = parent.color,
        "background" | "background-color" => {
            style.background = parent.background;
            style.background_image = parent.background_image.clone();
        }
        "background-image" => style.background_image = parent.background_image.clone(),
        "font" => {
            style.font_size = parent.font_size;
            style.font_weight = parent.font_weight;
            style.bold = parent.bold;
            style.font_family = parent.font_family.clone();
            style.italic = parent.italic;
            style.line_height = parent.line_height;
        }
        "font-size" => style.font_size = parent.font_size,
        "font-weight" => {
            style.font_weight = parent.font_weight;
            style.bold = parent.bold;
        }
        "font-family" => style.font_family = parent.font_family.clone(),
        "font-style" => style.italic = parent.italic,
        "line-height" => style.line_height = parent.line_height,
        "letter-spacing" => style.letter_spacing = parent.letter_spacing,
        "text-align" => style.text_align = parent.text_align,
        "text-transform" => style.text_transform = parent.text_transform,
        "white-space" => style.white_space = parent.white_space,
        "visibility" => style.visibility = parent.visibility,
        "border" => {
            style.border_top = parent.border_top;
            style.border_right = parent.border_right;
            style.border_bottom = parent.border_bottom;
            style.border_left = parent.border_left;
            style.border_width = parent.border_width;
            style.border_color = parent.border_color;
            style.border_solid = parent.border_solid;
        }
        "border-radius" => style.border_radius = parent.border_radius,
        "width" => style.width = parent.width,
        "height" => style.height = parent.height,
        _ => {}
    }
}

/// Calcula o estilo computado de todos os nós (indexado por NodeId).
pub fn compute_styles(doc: &Document, sheet: &Stylesheet) -> Vec<ComputedStyle> {
    let mut styles = vec![ComputedStyle::initial(); doc.len()];
    for id in doc.preorder() {
        let idx = id as usize;
        // 1) valores iniciais + display default; 2) herança do pai;
        // 3) padrões UA do elemento (vencem herança); 4) cascata autoral.
        let mut style = ComputedStyle::initial();
        match &doc.node(id).data {
            NodeData::Document => style.display = Display::Block,
            NodeData::Text(_) => style.display = Display::Inline,
            NodeData::Element { tag, .. } => apply_ua_defaults(tag, &mut style),
        }
        if let Some(parent) = doc.node(id).parent {
            let p = &styles[parent as usize];
            style.color = p.color;
            style.font_size = p.font_size;
            style.bold = p.bold;
            style.font_weight = p.font_weight;
            style.font_family = p.font_family.clone();
            style.italic = p.italic;
            style.line_height = p.line_height;
            style.letter_spacing = p.letter_spacing;
            style.text_align = p.text_align;
            style.text_transform = p.text_transform;
            style.white_space = p.white_space;
            style.visibility = p.visibility;
            style.fill = p.fill;
            style.fill_current = p.fill_current;
            style.stroke = p.stroke;
            style.stroke_current = p.stroke_current;
            style.stroke_width = p.stroke_width;
            style.custom = p.custom.clone();
            // display não herda e já foi definido acima.
            if let NodeData::Element { tag, .. } = &doc.node(id).data {
                apply_ua_defaults(tag, &mut style);
            }
        }

        if let NodeData::Element { attrs, .. } = &doc.node(id).data {
            let mut matched: Vec<(u8, (u32, u32, u32), usize, Declaration)> = Vec::new();
            for rule in &sheet.rules {
                let mut best_spec: Option<(u32, u32, u32)> = None;
                for sel in &rule.selectors {
                    if matches_selector(doc, id, sel) {
                        let sp = sel.specificity;
                        if best_spec.map(|b| sp > b).unwrap_or(true) {
                            best_spec = Some(sp);
                        }
                    }
                }
                if let Some(sp) = best_spec {
                    for d in &rule.declarations {
                        matched.push((1, sp, rule.order, d.clone()));
                    }
                }
            }
            // inline style vence regras autorais e é aplicado na ordem.
            for (k, v) in attrs {
                if k.eq_ignore_ascii_case("style") {
                    for (i, mut d) in parse_inline_style(v).into_iter().enumerate() {
                        d.value = clean_value(&d.value).to_string();
                        matched.push((2, (0, 0, 0), i, d));
                    }
                }
            }
            matched.sort_by_key(|(origin, spec, order, _)| (*origin, *spec, *order));
            // 1) custom properties (cascata própria, herdadas do pai).
            for (_, _, _, d) in &matched {
                if let Some(name) = d.property.strip_prefix("--") {
                    let name = format!("--{name}");
                    let raw = clean_value(&d.value).to_string();
                    if let Some(slot) = style.custom.iter_mut().find(|(k, _)| *k == name) {
                        slot.1 = raw;
                    } else {
                        style.custom.push((name, raw));
                    }
                }
            }
            // 2) declarações normais com var() resolvido.
            let parent_style = doc.node(id).parent.map(|p| &styles[p as usize]);
            for (_, _, _, d) in &matched {
                if d.property.starts_with("--") {
                    continue;
                }
                let val = resolve_vars(clean_value(&d.value), &style.custom, 0);
                if val.trim().eq_ignore_ascii_case("inherit") {
                    if let Some(parent) = parent_style {
                        inherit_property(&mut style, parent, &d.property);
                    }
                    continue;
                }
                if val.trim().eq_ignore_ascii_case("initial") || val.trim().eq_ignore_ascii_case("unset") {
                    if val.trim().eq_ignore_ascii_case("unset") {
                        if let Some(parent) = parent_style {
                            inherit_property(&mut style, parent, &d.property);
                        }
                    }
                    continue;
                }
                apply_decl(&mut style, &d.property, &val);
            }
        }
        if style.fill_current {
            style.fill = Some(style.color);
        }
        if style.stroke_current {
            style.stroke = Some(style.color);
        }
        styles[idx] = style;
    }
    styles
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html::parse_html;

    #[test]
    fn parses_colors_and_lengths() {
        assert_eq!(parse_color("#fff"), Some([255, 255, 255, 255]));
        assert_eq!(parse_color("#112233"), Some([0x11, 0x22, 0x33, 255]));
        assert_eq!(parse_color("rgba(1, 2, 3, 0.5)"), Some([1, 2, 3, 128]));
        assert_eq!(parse_px("12px"), Some(12.0));
        assert!(parse_length("auto", true).is_some());
        assert!(parse_length("auto", false).is_none());
    }

    #[test]
    fn cascade_specificity_and_inheritance() {
        let doc = parse_html(
            "<html><head><style>\
             div { color: black; font-size: 20px; }\
             .a { color: red; }\
             #x { color: blue; }\
             div > span { font-weight: bold; }\
             body { color: green; }\
             </style></head><body>\
             <div id=x class=a><span>oi</span><b>!</b></div>\
             <p style='color: #123456'>p</p></body></html>",
        );
        let sheet = collect_stylesheets(&doc);
        let styles = compute_styles(&doc, &sheet);
        let find = |tag: &str| {
            doc.preorder()
                .find(|&id| doc.tag_name(id) == Some(tag))
                .unwrap()
        };
        let div = find("div");
        assert_eq!(styles[div as usize].color, [0, 0, 255, 255]);
        assert_eq!(styles[div as usize].font_size, 20.0);
        let span = find("span");
        assert_eq!(styles[span as usize].color, [0, 0, 255, 255]);
        assert!(styles[span as usize].bold);
        let b = find("b");
        assert!(styles[b as usize].bold);
        let p = find("p");
        assert_eq!(styles[p as usize].color, [0x12, 0x34, 0x56, 255]);
        // body é verde, mas div sobrescreve para azul via #id
        let body = find("body");
        assert_eq!(styles[body as usize].color, [0, 128, 0, 255]);
    }

    #[test]
    fn ignores_unsupported_selectors_and_malformed_css() {
        let sheet = Stylesheet::parse(
            "@media screen { .x { color: red } } \
             .a:hover { color: red } [data-x] { color: red } \
             .ok { color: green; } \
             .broken { color: blue",
        );
        // O seletor .ok é a única regra aplicável; pseudo/atributo/@media
        // foram ignorados (o bloco truncado pode fechar no EOF).
        assert!(!sheet.rules.is_empty());
        assert!(sheet.rules.iter().all(|r| r.selectors.iter().all(|s| {
            s.compounds
                .iter()
                .all(|c| c.classes.iter().all(|k| k == "ok" || k == "broken"))
        })));
    }

    #[test]
    fn shorthand_margin_padding_border() {
        let doc = parse_html("<div style='margin: 1px 2px 3px 4px; padding: 5px 6px; border: 2px solid red; width: 50%'>x</div>");
        let sheet = collect_stylesheets(&doc);
        let styles = compute_styles(&doc, &sheet);
        let div = doc.children(doc.root).next().unwrap();
        let s = &styles[div as usize];
        assert_eq!(s.margin_top, Length::Px(1.0));
        assert_eq!(s.margin_right, Length::Px(2.0));
        assert_eq!(s.margin_bottom, Length::Px(3.0));
        assert_eq!(s.margin_left, Length::Px(4.0));
        assert_eq!(s.padding_top, 5.0);
        assert_eq!(s.padding_right, 6.0);
        assert_eq!(s.border_width, 2.0);
        assert_eq!(s.border_color, [255, 0, 0, 255]);
        assert_eq!(s.width, Length::Percent(50.0));
    }
}
