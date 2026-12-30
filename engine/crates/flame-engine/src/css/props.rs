//! Tabela de propriedades: nome ↔ id, herança e longhands de cada shorthand.
use crate::atom::{Atom, FxMap};

macro_rules! props {
    ($($id:ident $name:literal),* $(,)?) => {
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
        #[repr(u16)]
        pub enum Prop { Unknown, Custom, $($id),* }
        pub static ALL: &[(Prop, &str)] = &[$((Prop::$id, $name)),*];
    };
}
props! {
    // aplicadas primeiro: outras dependem delas
    Color "color", ColorScheme "color-scheme", FontSize "font-size", Font "font", LineHeight "line-height", Direction "direction",
    All "all",
    FontFamily "font-family", FontWeight "font-weight", FontStyle "font-style", FontVariant "font-variant",
    FontVariantCaps "font-variant-caps", FontStretch "font-stretch", LetterSpacing "letter-spacing", WordSpacing "word-spacing",
    TextAlign "text-align", TextAlignLast "text-align-last", TextTransform "text-transform", TextIndent "text-indent",
    WhiteSpace "white-space", WhiteSpaceCollapse "white-space-collapse", TextWrap "text-wrap", TextWrapMode "text-wrap-mode",
    WordBreak "word-break", OverflowWrap "overflow-wrap", WordWrap "word-wrap",
    LineBreak "line-break", Hyphens "hyphens", TabSize "tab-size", TextShadow "text-shadow",
    Visibility "visibility", Cursor "cursor", PointerEvents "pointer-events", UserSelect "user-select",
    ListStyle "list-style", ListStyleType "list-style-type", ListStylePosition "list-style-position", ListStyleImage "list-style-image",
    BorderCollapse "border-collapse", BorderSpacing "border-spacing", CaptionSide "caption-side", Quotes "quotes",
    Fill "fill", FillOpacity "fill-opacity", FillRule "fill-rule", Stroke "stroke", StrokeWidth "stroke-width", StrokeOpacity "stroke-opacity",
    StrokeLinecap "stroke-linecap", StrokeLinejoin "stroke-linejoin", StrokeDasharray "stroke-dasharray", StrokeDashoffset "stroke-dashoffset",
    TextAnchor "text-anchor", AccentColor "accent-color", CaretColor "caret-color",
    WebkitTextFillColor "-webkit-text-fill-color",
    // caixa
    Display "display", Position "position", Float "float", Clear "clear",
    Width "width", Height "height", MinWidth "min-width", MinHeight "min-height", MaxWidth "max-width", MaxHeight "max-height",
    Margin "margin", MarginTop "margin-top", MarginRight "margin-right", MarginBottom "margin-bottom", MarginLeft "margin-left",
    MarginInline "margin-inline", MarginBlock "margin-block", MarginInlineStart "margin-inline-start", MarginInlineEnd "margin-inline-end",
    MarginBlockStart "margin-block-start", MarginBlockEnd "margin-block-end",
    Padding "padding", PaddingTop "padding-top", PaddingRight "padding-right", PaddingBottom "padding-bottom", PaddingLeft "padding-left",
    PaddingInline "padding-inline", PaddingBlock "padding-block", PaddingInlineStart "padding-inline-start",
    PaddingInlineEnd "padding-inline-end", PaddingBlockStart "padding-block-start", PaddingBlockEnd "padding-block-end",
    Inset "inset", Top "top", Right "right", Bottom "bottom", Left "left", InsetInline "inset-inline", InsetBlock "inset-block",
    InsetInlineStart "inset-inline-start", InsetInlineEnd "inset-inline-end", InsetBlockStart "inset-block-start",
    InsetBlockEnd "inset-block-end",
    InlineSize "inline-size", BlockSize "block-size", MinInlineSize "min-inline-size", MinBlockSize "min-block-size",
    MaxInlineSize "max-inline-size", MaxBlockSize "max-block-size",
    BoxSizing "box-sizing", Overflow "overflow", OverflowX "overflow-x", OverflowY "overflow-y", ZIndex "z-index",
    Flex "flex", FlexGrow "flex-grow", FlexShrink "flex-shrink", FlexBasis "flex-basis", FlexFlow "flex-flow",
    FlexDirection "flex-direction", FlexWrap "flex-wrap", Order "order",
    AlignItems "align-items", AlignSelf "align-self", AlignContent "align-content", JustifyContent "justify-content",
    JustifyItems "justify-items", JustifySelf "justify-self", PlaceItems "place-items", PlaceContent "place-content",
    PlaceSelf "place-self", Gap "gap", RowGap "row-gap", ColumnGap "column-gap", GridGap "grid-gap", GridRowGap "grid-row-gap",
    GridColumnGap "grid-column-gap",
    Grid "grid", GridTemplate "grid-template", GridTemplateColumns "grid-template-columns", GridTemplateRows "grid-template-rows",
    GridTemplateAreas "grid-template-areas", GridAutoFlow "grid-auto-flow", GridAutoRows "grid-auto-rows",
    GridAutoColumns "grid-auto-columns", GridArea "grid-area", GridRow "grid-row", GridColumn "grid-column",
    GridRowStart "grid-row-start", GridRowEnd "grid-row-end", GridColumnStart "grid-column-start", GridColumnEnd "grid-column-end",
    VerticalAlign "vertical-align", AspectRatio "aspect-ratio", TableLayout "table-layout", ObjectFit "object-fit",
    ObjectPosition "object-position", Content "content", CounterReset "counter-reset", CounterIncrement "counter-increment",
    CounterSet "counter-set", Columns "columns", ColumnCount "column-count", ColumnWidth "column-width", ColumnRule "column-rule",
    ColumnSpan "column-span",
    WebkitLineClamp "-webkit-line-clamp", LineClamp "line-clamp", WebkitBoxOrient "-webkit-box-orient", TextOverflow "text-overflow",
    Contain "contain", ContentVisibility "content-visibility", ContainerType "container-type", ContainerName "container-name",
    Container "container", Appearance "appearance", WebkitAppearance "-webkit-appearance",
    ContainIntrinsicSize "contain-intrinsic-size", ScrollBehavior "scroll-behavior", ScrollbarWidth "scrollbar-width",
    // bordas
    Border "border", BorderTop "border-top", BorderRight "border-right", BorderBottom "border-bottom", BorderLeft "border-left",
    BorderInline "border-inline", BorderBlock "border-block", BorderInlineStart "border-inline-start", BorderInlineEnd "border-inline-end",
    BorderBlockStart "border-block-start", BorderBlockEnd "border-block-end",
    BorderWidth "border-width", BorderTopWidth "border-top-width", BorderRightWidth "border-right-width",
    BorderBottomWidth "border-bottom-width", BorderLeftWidth "border-left-width", BorderInlineWidth "border-inline-width",
    BorderBlockWidth "border-block-width", BorderInlineStartWidth "border-inline-start-width", BorderInlineEndWidth "border-inline-end-width",
    BorderBlockStartWidth "border-block-start-width", BorderBlockEndWidth "border-block-end-width",
    BorderStyle "border-style", BorderTopStyle "border-top-style", BorderRightStyle "border-right-style",
    BorderBottomStyle "border-bottom-style", BorderLeftStyle "border-left-style", BorderInlineStyle "border-inline-style",
    BorderBlockStyle "border-block-style",
    BorderColor "border-color", BorderTopColor "border-top-color", BorderRightColor "border-right-color",
    BorderBottomColor "border-bottom-color", BorderLeftColor "border-left-color", BorderInlineColor "border-inline-color",
    BorderBlockColor "border-block-color", BorderInlineStartColor "border-inline-start-color", BorderInlineEndColor "border-inline-end-color",
    BorderBlockStartColor "border-block-start-color", BorderBlockEndColor "border-block-end-color",
    BorderRadius "border-radius", BorderTopLeftRadius "border-top-left-radius", BorderTopRightRadius "border-top-right-radius",
    BorderBottomRightRadius "border-bottom-right-radius", BorderBottomLeftRadius "border-bottom-left-radius",
    BorderStartStartRadius "border-start-start-radius", BorderStartEndRadius "border-start-end-radius",
    BorderEndEndRadius "border-end-end-radius", BorderEndStartRadius "border-end-start-radius",
    BorderImage "border-image",
    // pintura
    Background "background", BackgroundColor "background-color", BackgroundImage "background-image",
    BackgroundPosition "background-position", BackgroundPositionX "background-position-x", BackgroundPositionY "background-position-y",
    BackgroundSize "background-size", BackgroundRepeat "background-repeat", BackgroundClip "background-clip",
    WebkitBackgroundClip "-webkit-background-clip", BackgroundOrigin "background-origin", BackgroundAttachment "background-attachment",
    BoxShadow "box-shadow", WebkitBoxShadow "-webkit-box-shadow", Outline "outline", OutlineWidth "outline-width", OutlineStyle "outline-style",
    OutlineColor "outline-color", OutlineOffset "outline-offset", Opacity "opacity", Transform "transform", WebkitTransform "-webkit-transform",
    Translate "translate", Rotate "rotate", Scale "scale", TransformOrigin "transform-origin", Filter "filter",
    BackdropFilter "backdrop-filter", ClipPath "clip-path", Clip "clip", MaskImage "mask-image", WebkitMaskImage "-webkit-mask-image",
    Mask "mask", WebkitMask "-webkit-mask", MaskSize "mask-size", WebkitMaskSize "-webkit-mask-size", MaskPosition "mask-position",
    WebkitMaskPosition "-webkit-mask-position", MaskRepeat "mask-repeat", WebkitMaskRepeat "-webkit-mask-repeat",
    MixBlendMode "mix-blend-mode", Isolation "isolation", WillChange "will-change",
    TextDecoration "text-decoration", TextDecorationLine "text-decoration-line", TextDecorationColor "text-decoration-color",
    TextDecorationStyle "text-decoration-style", TextDecorationThickness "text-decoration-thickness",
    TextUnderlineOffset "text-underline-offset",
    Animation "animation", AnimationName "animation-name", AnimationDuration "animation-duration", AnimationDelay "animation-delay",
    AnimationIterationCount "animation-iteration-count", AnimationFillMode "animation-fill-mode", AnimationDirection "animation-direction",
    AnimationTimingFunction "animation-timing-function", AnimationPlayState "animation-play-state",
    Transition "transition", TransitionProperty "transition-property", TransitionDuration "transition-duration",
    TransitionDelay "transition-delay", TransitionTimingFunction "transition-timing-function",
    // só lidas por scripts / Reconhecidas sem efeito
    UnicodeBidi "unicode-bidi", TouchAction "touch-action", Resize "resize", WritingMode "writing-mode", Zoom "zoom",
}

thread_local! {
    static MAP: FxMap<Atom, Prop> = ALL.iter().map(|(p, n)| (Atom::new(n), *p)).collect();
}

pub fn lookup(name: &str) -> (Prop, Atom) {
    if name.starts_with("--") {
        return (Prop::Custom, Atom::new(name));
    }
    let a = Atom::lower(name);
    let p = MAP.with(|m| m.get(&a).copied());
    if let Some(p) = p {
        return (p, a);
    }
    // Prefixos legados que equivalem à forma padrão.
    if let Some(r) = a.s().strip_prefix("-webkit-").or_else(|| a.s().strip_prefix("-moz-")) {
        if matches!(
            r,
            "box-sizing" | "flex" | "flex-grow" | "flex-shrink" | "flex-basis" | "flex-flow" | "flex-direction" | "flex-wrap" | "order"
                | "align-items" | "align-self" | "align-content" | "justify-content" | "border-radius" | "user-select" | "transform-origin"
                | "filter" | "backdrop-filter" | "clip-path" | "animation" | "transition" | "column-count" | "column-width" | "columns"
                | "column-gap" | "hyphens" | "background-size" | "appearance" | "animation-name" | "animation-duration"
                | "animation-fill-mode" | "animation-delay" | "opacity"
        ) {
            return lookup(r);
        }
    }
    (Prop::Unknown, a)
}
pub fn name(p: Prop) -> &'static str {
    ALL.get((p as usize).wrapping_sub(2)).map_or("", |x| x.1)
}

use Prop::*;
pub fn longhands(p: Prop) -> &'static [Prop] {
    match p {
        Margin => &[MarginTop, MarginRight, MarginBottom, MarginLeft],
        MarginInline => &[MarginLeft, MarginRight],
        MarginBlock => &[MarginTop, MarginBottom],
        Padding => &[PaddingTop, PaddingRight, PaddingBottom, PaddingLeft],
        PaddingInline => &[PaddingLeft, PaddingRight],
        PaddingBlock => &[PaddingTop, PaddingBottom],
        Inset => &[Top, Right, Bottom, Left],
        InsetInline => &[Left, Right],
        InsetBlock => &[Top, Bottom],
        Overflow => &[OverflowX, OverflowY],
        Border => &[
            BorderTopWidth, BorderRightWidth, BorderBottomWidth, BorderLeftWidth, BorderTopStyle, BorderRightStyle, BorderBottomStyle,
            BorderLeftStyle, BorderTopColor, BorderRightColor, BorderBottomColor, BorderLeftColor,
        ],
        BorderTop | BorderBlockStart => &[BorderTopWidth, BorderTopStyle, BorderTopColor],
        BorderRight => &[BorderRightWidth, BorderRightStyle, BorderRightColor],
        BorderBottom | BorderBlockEnd => &[BorderBottomWidth, BorderBottomStyle, BorderBottomColor],
        BorderLeft => &[BorderLeftWidth, BorderLeftStyle, BorderLeftColor],
        BorderInlineStart => &[BorderLeftWidth, BorderLeftStyle, BorderLeftColor],
        BorderInlineEnd => &[BorderRightWidth, BorderRightStyle, BorderRightColor],
        BorderInline => &[BorderLeftWidth, BorderRightWidth, BorderLeftStyle, BorderRightStyle, BorderLeftColor, BorderRightColor],
        BorderBlock => &[BorderTopWidth, BorderBottomWidth, BorderTopStyle, BorderBottomStyle, BorderTopColor, BorderBottomColor],
        BorderWidth => &[BorderTopWidth, BorderRightWidth, BorderBottomWidth, BorderLeftWidth],
        BorderStyle => &[BorderTopStyle, BorderRightStyle, BorderBottomStyle, BorderLeftStyle],
        BorderColor => &[BorderTopColor, BorderRightColor, BorderBottomColor, BorderLeftColor],
        BorderInlineWidth => &[BorderLeftWidth, BorderRightWidth],
        BorderBlockWidth => &[BorderTopWidth, BorderBottomWidth],
        BorderInlineStyle => &[BorderLeftStyle, BorderRightStyle],
        BorderBlockStyle => &[BorderTopStyle, BorderBottomStyle],
        BorderInlineColor => &[BorderLeftColor, BorderRightColor],
        BorderBlockColor => &[BorderTopColor, BorderBottomColor],
        BorderRadius => &[BorderTopLeftRadius, BorderTopRightRadius, BorderBottomRightRadius, BorderBottomLeftRadius],
        Flex => &[FlexGrow, FlexShrink, FlexBasis],
        FlexFlow => &[FlexDirection, FlexWrap],
        PlaceItems => &[AlignItems, JustifyItems],
        PlaceContent => &[AlignContent, JustifyContent],
        PlaceSelf => &[AlignSelf, JustifySelf],
        Gap | GridGap => &[RowGap, ColumnGap],
        GridTemplate => &[GridTemplateColumns, GridTemplateRows, GridTemplateAreas],
        Grid => &[GridTemplateColumns, GridTemplateRows, GridTemplateAreas, GridAutoFlow, GridAutoRows, GridAutoColumns],
        GridArea => &[GridRowStart, GridColumnStart, GridRowEnd, GridColumnEnd],
        GridRow => &[GridRowStart, GridRowEnd],
        GridColumn => &[GridColumnStart, GridColumnEnd],
        Background => &[
            BackgroundColor, BackgroundImage, BackgroundPosition, BackgroundSize, BackgroundRepeat, BackgroundClip, BackgroundOrigin,
            BackgroundAttachment,
        ],
        ListStyle => &[ListStyleType, ListStylePosition, ListStyleImage],
        Outline => &[OutlineWidth, OutlineStyle, OutlineColor],
        TextDecoration => &[TextDecorationLine, TextDecorationColor, TextDecorationStyle, TextDecorationThickness],
        Font => &[FontStyle, FontVariantCaps, FontWeight, FontStretch, FontSize, LineHeight, FontFamily],
        Columns => &[ColumnCount, ColumnWidth],
        Container => &[ContainerName, ContainerType],
        Animation => &[
            AnimationName, AnimationDuration, AnimationDelay, AnimationIterationCount, AnimationFillMode, AnimationDirection,
            AnimationTimingFunction, AnimationPlayState,
        ],
        Transition => &[TransitionProperty, TransitionDuration, TransitionDelay, TransitionTimingFunction],
        Mask | WebkitMask => &[MaskImage, MaskPosition, MaskSize, MaskRepeat],
        _ => &[],
    }
}
/// Nomes lógicos e apelidos → físico (escrita horizontal, LTR).
pub fn canonical(p: Prop, rtl: bool) -> Prop {
    match p {
        MarginInlineStart => if rtl { MarginRight } else { MarginLeft },
        MarginInlineEnd => if rtl { MarginLeft } else { MarginRight },
        MarginBlockStart => MarginTop,
        MarginBlockEnd => MarginBottom,
        PaddingInlineStart => if rtl { PaddingRight } else { PaddingLeft },
        PaddingInlineEnd => if rtl { PaddingLeft } else { PaddingRight },
        PaddingBlockStart => PaddingTop,
        PaddingBlockEnd => PaddingBottom,
        InsetInlineStart => if rtl { Right } else { Left },
        InsetInlineEnd => if rtl { Left } else { Right },
        InsetBlockStart => Top,
        InsetBlockEnd => Bottom,
        InlineSize => Width,
        BlockSize => Height,
        MinInlineSize => MinWidth,
        MinBlockSize => MinHeight,
        MaxInlineSize => MaxWidth,
        MaxBlockSize => MaxHeight,
        BorderInlineStart => if rtl { BorderRight } else { BorderLeft },
        BorderInlineEnd => if rtl { BorderLeft } else { BorderRight },
        BorderBlockStart => BorderTop,
        BorderBlockEnd => BorderBottom,
        BorderInlineStartWidth => if rtl { BorderRightWidth } else { BorderLeftWidth },
        BorderInlineEndWidth => if rtl { BorderLeftWidth } else { BorderRightWidth },
        BorderBlockStartWidth => BorderTopWidth,
        BorderBlockEndWidth => BorderBottomWidth,
        BorderInlineStartColor => if rtl { BorderRightColor } else { BorderLeftColor },
        BorderInlineEndColor => if rtl { BorderLeftColor } else { BorderRightColor },
        BorderBlockStartColor => BorderTopColor,
        BorderBlockEndColor => BorderBottomColor,
        BorderStartStartRadius => BorderTopLeftRadius,
        BorderStartEndRadius => BorderTopRightRadius,
        BorderEndEndRadius => BorderBottomRightRadius,
        BorderEndStartRadius => BorderBottomLeftRadius,
        GridRowGap => RowGap,
        GridColumnGap => ColumnGap,
        WordWrap => OverflowWrap,
        WebkitAppearance => Appearance,
        WebkitTransform => Transform,
        WebkitBoxShadow => BoxShadow,
        WebkitBackgroundClip => BackgroundClip,
        WebkitMaskImage => MaskImage,
        WebkitMaskSize => MaskSize,
        WebkitMaskPosition => MaskPosition,
        WebkitMaskRepeat => MaskRepeat,
        WebkitMask => Mask,
        LineClamp => WebkitLineClamp,
        p => p,
    }
}
pub fn inherited(p: Prop) -> bool {
    (p as u16) < Display as u16 && !matches!(p, All)
}
