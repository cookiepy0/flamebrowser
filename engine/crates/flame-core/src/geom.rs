//! Geometria inteira. Nada de ponto flutuante no contrato de composição.

/// Retângulo em pixels inteiros. `x`/`y` são relativos ao viewport/backing store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl Rect {
    pub const fn new(x: u32, y: u32, w: u32, h: u32) -> Self {
        Self { x, y, w, h }
    }

    pub const fn is_empty(&self) -> bool {
        self.w == 0 || self.h == 0
    }

    pub fn right(&self) -> u64 {
        self.x as u64 + self.w as u64
    }

    pub fn bottom(&self) -> u64 {
        self.y as u64 + self.h as u64
    }

    /// Interseção de dois retângulos; `None` se não houver área comum.
    pub fn intersect(&self, other: &Rect) -> Option<Rect> {
        if self.is_empty() || other.is_empty() {
            return None;
        }
        let x0 = self.x.max(other.x) as u64;
        let y0 = self.y.max(other.y) as u64;
        let x1 = self.right().min(other.right());
        let y1 = self.bottom().min(other.bottom());
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        Some(Rect {
            x: x0 as u32,
            y: y0 as u32,
            w: (x1 - x0) as u32,
            h: (y1 - y0) as u32,
        })
    }

    /// `true` se `self` está inteiramente contido em `outer`.
    pub fn contained_in(&self, outer: &Rect) -> bool {
        if self.is_empty() {
            return true;
        }
        if outer.is_empty() {
            return false;
        }
        let sx = self.x as u64;
        let sy = self.y as u64;
        let ox = outer.x as u64;
        let oy = outer.y as u64;
        sx >= ox && sy >= oy && self.right() <= outer.right() && self.bottom() <= outer.bottom()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intersection_and_containment() {
        let a = Rect::new(0, 40, 1024, 728);
        let b = Rect::new(100, 100, 50, 50);
        assert!(b.contained_in(&a));
        assert_eq!(b.intersect(&a), Some(b));
        assert_eq!(Rect::new(0, 0, 1024, 40).intersect(&a), None);
        assert!(!Rect::new(0, 0, 1024, 40).contained_in(&a));
        assert_eq!(
            Rect::new(900, 100, 200, 50).intersect(&a),
            Some(Rect::new(900, 100, 124, 50))
        );
    }

    #[test]
    fn overflow_safe_right_bottom() {
        let r = Rect::new(u32::MAX - 1, u32::MAX - 2, 10, 10);
        assert_eq!(r.right(), u32::MAX as u64 + 9);
        assert_eq!(r.bottom(), u32::MAX as u64 + 8);
    }
}
