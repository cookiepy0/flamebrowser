//! Pintura por software em RGBA8 e conversão para cápsulas seladas.
//!
//! O rasterizador é deliberadamente simples e determinístico nesta fatia:
//! fundo branco opaco, fundos/bordas de caixa, fundo inline e glifos bitmap.
//! Toda escrita é recortada ao framebuffer; coordenadas negativas ou fora da
//! tela nunca corrompem memória. A saída em tiles 64×64 vai para cápsulas
//! seladas (`flame-core`) sem cópia intermediária compartilhável.

use crate::css::Rgba;
use crate::font;
use crate::layout::{BoxKind, LayoutBox};
use flame_core::{CapsuleError, SealedCapsule, TileRef, MAX_TILES_PER_CAPSULE, TILE, TILE_BYTES};

#[derive(Debug, Clone)]
pub struct Framebuffer {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u8>,
}

impl Framebuffer {
    pub fn new(width: i32, height: i32) -> Self {
        Self::with_background(width, height, [255, 255, 255, 255])
    }

    pub fn with_background(width: i32, height: i32, background: Rgba) -> Self {
        let w = width.max(1);
        let h = height.max(1);
        let mut pixels = Vec::with_capacity((w as usize) * (h as usize) * 4);
        for _ in 0..(w as usize) * (h as usize) {
            pixels.extend_from_slice(&background);
        }
        Self {
            width: w,
            height: h,
            pixels,
        }
    }

    #[inline]
    pub fn pixel(&self, x: i32, y: i32) -> Option<Rgba> {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return None;
        }
        let off = ((y as usize) * (self.width as usize) + x as usize) * 4;
        Some([
            self.pixels[off],
            self.pixels[off + 1],
            self.pixels[off + 2],
            self.pixels[off + 3],
        ])
    }

    #[inline]
    fn blend_pixel(&mut self, x: i32, y: i32, color: Rgba) {
        if color[3] == 0 || x < 0 || y < 0 || x >= self.width || y >= self.height {
            return;
        }
        let off = ((y as usize) * (self.width as usize) + x as usize) * 4;
        if color[3] == 255 {
            self.pixels[off] = color[0];
            self.pixels[off + 1] = color[1];
            self.pixels[off + 2] = color[2];
            self.pixels[off + 3] = 255;
            return;
        }
        let a = color[3] as u32;
        let inv = 255 - a;
        for i in 0..3 {
            let src = color[i] as u32 * a;
            let dst = self.pixels[off + i] as u32 * inv;
            self.pixels[off + i] = ((src + dst + 127) / 255) as u8;
        }
        // Canal alfa resultante (sobre fundo opaco permanece 255; fórmula geral).
        let da = self.pixels[off + 3] as u32;
        self.pixels[off + 3] = ((a * 255 + da * inv + 127) / 255).min(255) as u8;
    }

    /// Preenche um retângulo com recorte seguro.
    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: Rgba) {
        if w <= 0 || h <= 0 || color[3] == 0 {
            return;
        }
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = x.saturating_add(w).min(self.width);
        let y1 = y.saturating_add(h).min(self.height);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        if color[3] == 255 {
            for py in y0..y1 {
                let row = ((py as usize) * (self.width as usize)) * 4;
                for px in x0..x1 {
                    let off = row + (px as usize) * 4;
                    self.pixels[off..off + 4].copy_from_slice(&color);
                }
            }
        } else {
            for py in y0..y1 {
                for px in x0..x1 {
                    self.blend_pixel(px, py, color);
                }
            }
        }
    }

    pub fn to_ppm(&self) -> Vec<u8> {
        let header = format!("P6\n{} {}\n255\n", self.width, self.height);
        let mut out = Vec::with_capacity(header.len() + (self.width * self.height * 3) as usize);
        out.extend_from_slice(header.as_bytes());
        for px in self.pixels.chunks_exact(4) {
            out.push(px[0]);
            out.push(px[1]);
            out.push(px[2]);
        }
        out
    }
}

fn paint_text(fb: &mut Framebuffer, frag: &crate::layout::TextFragment) {
    let scale = frag.scale.max(1);
    let mut cursor_x = frag.x;
    let advance = font::advance(scale);
    for ch in frag.text.chars() {
        let rows = font::glyph(ch);
        for (row, bits) in rows.iter().enumerate() {
            for col in 0..5 {
                if (*bits & (1 << (4 - col))) == 0 {
                    continue;
                }
                let gx = cursor_x + col * scale;
                let gy = frag.y + (row as i32) * scale;
                fb.fill_rect(gx, gy, scale, scale, frag.color);
                if frag.bold {
                    let off = (scale / 2).max(1);
                    fb.fill_rect(gx + off, gy, scale, scale, frag.color);
                }
            }
        }
        cursor_x += advance;
    }
}

fn paint_lines(fb: &mut Framebuffer, lines: &[crate::layout::LineBox]) {
    for line in lines {
        for frag in &line.fragments {
            if frag.background[3] > 0 {
                fb.fill_rect(
                    frag.x,
                    line.rect.y,
                    frag.w,
                    line.rect.h,
                    frag.background,
                );
            }
        }
        for frag in &line.fragments {
            paint_text(fb, frag);
        }
    }
}

fn paint_box(fb: &mut Framebuffer, b: &LayoutBox) {
    match b.kind {
        BoxKind::Document => {}
        BoxKind::InlineGroup => {
            paint_lines(fb, &b.lines);
        }
        BoxKind::Block => {
            let r = b.border_rect;
            if b.style.background[3] > 0 {
                fb.fill_rect(r.x, r.y, r.w, r.h, b.style.background);
            }
            if b.style.border_solid && b.style.border_width >= 0.5 {
                let bw = b.style.border_width.round().max(1.0) as i32;
                let c = b.style.border_color;
                fb.fill_rect(r.x, r.y, r.w, bw, c);
                fb.fill_rect(r.x, r.bottom() - bw, r.w, bw, c);
                fb.fill_rect(r.x, r.y, bw, r.h, c);
                fb.fill_rect(r.right() - bw, r.y, bw, r.h, c);
            }
            paint_lines(fb, &b.lines);
        }
    }
    for child in &b.children {
        paint_box(fb, child);
    }
}

/// Pinta uma árvore de layout em um framebuffer novo com fundo branco.
pub fn paint_tree(root: &LayoutBox, width: i32, height: i32) -> Framebuffer {
    paint_tree_on(root, width, height, [255, 255, 255, 255])
}

/// Pinta em um framebuffer novo com a cor de fundo do canvas escolhida pelo
/// chamador (propagação do fundo de `html`/`body` para o canvas).
pub fn paint_tree_on(
    root: &LayoutBox,
    width: i32,
    height: i32,
    background: Rgba,
) -> Framebuffer {
    let mut fb = Framebuffer::with_background(width, height, background);
    paint_box(&mut fb, root);
    fb
}

/// Copia o framebuffer para tiles 64×64 e monta cápsulas seladas em lotes de
/// até `MAX_TILES_PER_CAPSULE` tiles. Cada lote tem `frame_seq` crescente a
/// partir de `first_seq`, então o apresentador aceita a sequência inteira.
pub fn framebuffer_to_capsules(
    fb: &Framebuffer,
    layer_id: u32,
    first_seq: u64,
) -> Result<Vec<SealedCapsule>, CapsuleError> {
    if fb.width <= 0 || fb.height <= 0 {
        return Err(CapsuleError::BadGeometry);
    }
    let w = fb.width as u32;
    let h = fb.height as u32;
    if w > flame_core::MAX_LAYER_DIM || h > flame_core::MAX_LAYER_DIM {
        return Err(CapsuleError::BadGeometry);
    }
    let tiles_x = (w + TILE - 1) / TILE;
    let tiles_y = (h + TILE - 1) / TILE;
    let total_tiles = (tiles_x as usize) * (tiles_y as usize);
    if total_tiles == 0 {
        return Err(CapsuleError::BadGeometry);
    }
    // Materializa os tiles uma vez (16 KiB cada; 192 tiles ≈ 3 MiB num
    // 1024×768) e agrupa em lotes aceitos pelo protocolo.
    let mut tile_data: Vec<Vec<u8>> = Vec::with_capacity(total_tiles);
    let mut entries: Vec<(u16, u16, u16, u16)> = Vec::with_capacity(total_tiles);
    for ty in 0..tiles_y {
        for tx in 0..tiles_x {
            let px0 = tx * TILE;
            let py0 = ty * TILE;
            let valid_w = (w - px0).min(TILE);
            let valid_h = (h - py0).min(TILE);
            let mut buf = vec![0u8; TILE_BYTES];
            for row in 0..valid_h as usize {
                let src_row = ((py0 as usize + row) * (w as usize) + px0 as usize) * 4;
                let src_len = valid_w as usize * 4;
                let dst_row = row * (TILE as usize) * 4;
                buf[dst_row..dst_row + src_len]
                    .copy_from_slice(&fb.pixels[src_row..src_row + src_len]);
            }
            tile_data.push(buf);
            entries.push((tx as u16, ty as u16, valid_w as u16, valid_h as u16));
        }
    }
    let mut capsules = Vec::new();
    let mut seq = first_seq;
    let mut start = 0usize;
    while start < total_tiles {
        let end = (start + MAX_TILES_PER_CAPSULE).min(total_tiles);
        let refs: Vec<TileRef<'_>> = (start..end)
            .map(|i| TileRef {
                tx: entries[i].0,
                ty: entries[i].1,
                valid_w: entries[i].2,
                valid_h: entries[i].3,
                pixels: &tile_data[i],
            })
            .collect();
        let cap = SealedCapsule::build(layer_id, seq, w, h, &refs)?;
        capsules.push(cap);
        seq += 1;
        start = end;
    }
    Ok(capsules)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::{collect_stylesheets, compute_styles};
    use crate::html::parse_html;
    use crate::layout::layout_document;

    fn render(html: &str, w: i32, h: i32) -> Framebuffer {
        let doc = parse_html(html);
        let sheet = collect_stylesheets(&doc);
        let styles = compute_styles(&doc, &sheet);
        let root = layout_document(&doc, &styles, w, h);
        paint_tree(&root, w, h)
    }

    #[test]
    fn paints_background_border_and_clips() {
        let fb = render(
            "<div style='width: 100px; height: 50px; margin: 10px; background: #ff0000; border: 2px solid #0000ff'></div>",
            80,
            60,
        );
        // (0,0) fora do div -> branco
        assert_eq!(fb.pixel(0, 0), Some([255, 255, 255, 255]));
        // canto superior esquerdo do div em (10,10) é borda azul
        assert_eq!(fb.pixel(10, 10), Some([0, 0, 255, 255]));
        assert_eq!(fb.pixel(11, 11), Some([0, 0, 255, 255]));
        // interior vermelho
        assert_eq!(fb.pixel(12, 12), Some([255, 0, 0, 255]));
        // recorte à direita: (79, 20) ainda vermelho; nada fora do fb
        assert_eq!(fb.pixel(79, 20), Some([255, 0, 0, 255]));
        assert_eq!(fb.pixel(80, 20), None);
        assert_eq!(fb.pixel(-1, 20), None);
    }

    #[test]
    fn paints_text_pixels_and_background() {
        let fb = render(
            "<div style='background: #000000; color: #ffffff; font-size: 16px'>AB</div>",
            120,
            40,
        );
        // fundo preto em (60,8), fora dos glifos
        assert_eq!(fb.pixel(60, 8), Some([0, 0, 0, 255]));
        // deve haver pixels brancos do texto
        let white = fb
            .pixels
            .chunks_exact(4)
            .filter(|p| p[0] == 255 && p[1] == 255 && p[2] == 255)
            .count();
        assert!(white > 20, "texto não desenhado (pixels brancos={white})");
    }

    #[test]
    fn ppm_header_is_valid() {
        let fb = render("<p>oi</p>", 16, 12);
        let ppm = fb.to_ppm();
        assert!(ppm.starts_with(b"P6\n16 12\n255\n"));
        assert_eq!(ppm.len(), b"P6\n16 12\n255\n".len() + 16 * 12 * 3);
    }
}
