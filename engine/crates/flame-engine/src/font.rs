//! Métricas e contornos de fonte reais via `ab_glyph` (TTF locais).
//!
//! A página alvo e o Chromium desta máquina resolvem `sans-serif`/Arial para
//! Liberation Sans; usamos LiberationSans-{Regular,Bold,Italic,BoldItalic} e
//! caímos para Noto Sans se ausentes. O tamanho CSS é em pixels por em
//! (2048 unidades no Liberation), então convertemos para a escala interna do
//! `ab_glyph` (que normaliza por ascent-descent) ao construir `PxScale`.

use std::sync::OnceLock;

use ab_glyph::{Font, FontVec, PxScale, ScaleFont};

use crate::css::LineHeight;

struct FontSet {
    regular: Option<FontVec>,
    bold: Option<FontVec>,
    italic: Option<FontVec>,
    bold_italic: Option<FontVec>,
}

static FONTS: OnceLock<FontSet> = OnceLock::new();

fn load(paths: &[&str]) -> Option<FontVec> {
    for p in paths {
        if let Ok(bytes) = std::fs::read(p) {
            if let Ok(f) = FontVec::try_from_vec(bytes) {
                return Some(f);
            }
        }
    }
    None
}

fn lib_paths(name: &str) -> Vec<String> {
    vec![
        format!("/usr/share/fonts/liberation/LiberationSans-{name}.ttf"),
        format!("/usr/share/fonts/truetype/liberation/LiberationSans-{name}.ttf"),
    ]
}

fn load_owned(owned: &[String], extra: &[&str]) -> Option<FontVec> {
    let refs: Vec<&str> = owned.iter().map(|s| s.as_str()).chain(extra.iter().copied()).collect();
    load(&refs)
}

fn regular_font() -> Option<FontVec> {
    load_owned(
        &lib_paths("Regular"),
        &[
            "/usr/share/fonts/noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        ],
    )
}

fn fonts() -> &'static FontSet {
    FONTS.get_or_init(|| {
        let regular = regular_font();
        let bold = load_owned(
            &lib_paths("Bold"),
            &[
                "/usr/share/fonts/noto/NotoSans-Bold.ttf",
                "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
            ],
        )
        .or_else(regular_font);
        let italic = load_owned(
            &lib_paths("Italic"),
            &[
                "/usr/share/fonts/noto/NotoSans-Italic.ttf",
                "/usr/share/fonts/truetype/dejavu/DejaVuSans-Oblique.ttf",
            ],
        )
        .or_else(regular_font);
        let bold_italic = load_owned(
            &lib_paths("BoldItalic"),
            &[
                "/usr/share/fonts/noto/NotoSans-BoldItalic.ttf",
                "/usr/share/fonts/truetype/dejavu/DejaVuSans-BoldOblique.ttf",
            ],
        )
        .or_else(|| load_owned(&lib_paths("Bold"), &[]))
        .or_else(|| load_owned(&lib_paths("Italic"), &[]))
        .or_else(regular_font);
        FontSet {
            regular,
            bold,
            italic,
            bold_italic,
        }
    })
}

/// Fonte real para (negrito, itálico). Sem nenhuma TTF disponível, devolve
/// um erro de configuração via `expect` — ambientes de teste têm Liberation.
pub fn font_for(bold: bool, italic: bool) -> Option<&'static FontVec> {
    let f = fonts();
    match (bold, italic) {
        (true, true) => f.bold_italic.as_ref(),
        (true, false) => f.bold.as_ref(),
        (false, true) => f.italic.as_ref(),
        (false, false) => f.regular.as_ref(),
    }
}

/// Converte tamanho CSS em px para o `PxScale` do ab_glyph.
pub fn px_scale(font: &FontVec, font_size: f32) -> PxScale {
    let upm = font.units_per_em().unwrap_or(2048.0);
    let h = font.height_unscaled();
    PxScale::from((font_size * h / upm).max(0.01))
}

/// Ascendente escalado (sem line-height) em px, medido a partir da baseline
/// para cima.
pub fn ascent(font_size: f32, bold: bool, italic: bool) -> f32 {
    let Some(f) = font_for(bold, italic) else {
        return font_size * 0.9;
    };
    let sf = f.as_scaled(px_scale(f, font_size));
    sf.ascent()
}

/// Descendente escalado (valor positivo) abaixo da baseline.
pub fn descent(font_size: f32, bold: bool, italic: bool) -> f32 {
    let Some(f) = font_for(bold, italic) else {
        return font_size * 0.25;
    };
    let sf = f.as_scaled(px_scale(f, font_size));
    -sf.descent()
}

/// Altura de linha usada pelo layout para um estilo tipográfico.
pub fn line_height(spec: LineHeight, font_size: f32) -> f32 {
    match spec {
        LineHeight::Normal => {
            // Liberation hhea: (ascent - descent + gap) / upm = 1.1504.
            (font_size * 1.1504).round().max(1.0)
        }
        LineHeight::Px(v) => v.max(1.0),
        LineHeight::Number(n) => (font_size * n).max(1.0),
        LineHeight::Percent(p) => (font_size * p / 100.0).max(1.0),
    }
}

/// Largura de avanço de um texto em px, sem quebras/quebras de linha.
pub fn text_width(
    text: &str,
    font_size: f32,
    bold: bool,
    italic: bool,
    letter_spacing: f32,
) -> f32 {
    let Some(f) = font_for(bold, italic) else {
        return text.chars().count() as f32 * font_size * 0.55;
    };
    let sf = f.as_scaled(px_scale(f, font_size));
    let mut w = 0.0f32;
    let mut prev: Option<ab_glyph::GlyphId> = None;
    let mut n = 0usize;
    for ch in text.chars() {
        let id = f.glyph_id(ch);
        if let Some(p) = prev {
            // Kerns são opcionais no ab_glyph via `kern`; Liberation quase não
            // tem kerning relevante nestes tamanhos, mas respeitamos se houver.
            let k = sf.kern(p, id);
            if k.is_finite() {
                w += k;
            }
        }
        w += sf.h_advance(id);
        prev = Some(id);
        n += 1;
    }
    if letter_spacing != 0.0 && n > 0 {
        w += letter_spacing * n as f32;
    }
    w.max(0.0)
}

/// Linha de base dentro de uma caixa de linha de altura `line_h`.
pub fn baseline_in_line(line_h: f32, font_size: f32, bold: bool, italic: bool) -> f32 {
    let a = ascent(font_size, bold, italic);
    let d = descent(font_size, bold, italic);
    let content_h = a + d;
    (line_h - content_h) / 2.0 + a
}

pub fn has_font() -> bool {
    font_for(false, false).is_some()
}
