//! Geometría pura de la barra de pestañas (sin pintar): dónde cae cada pestaña, el botón de
//! cerrar, el `+`, y cuánto se desplaza la tira cuando no caben. Todo en unidades lógicas.

use nido_core::geom::{Point, Rect};

/// Ancho mínimo de una pestaña: por debajo la tira se desplaza en vez de apretar más.
pub const TAB_MIN_W: f32 = 96.0;
/// Ancho máximo de una pestaña.
pub const TAB_MAX_W: f32 = 200.0;
/// Ancho del botón `+`.
pub const PLUS_W: f32 = 32.0;
/// Margen a los lados de la barra.
pub const PAD: f32 = 4.0;
/// Lado del botón de cerrar.
pub const CLOSE: f32 = 18.0;
/// Cuánto hay que mover el puntero para que un clic pase a ser un arrastre.
pub const DRAG_SLOP: f32 = 5.0;

/// Dónde está cada cosa, para `n` pestañas dentro de `bounds` con la tira desplazada `offset`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BarGeom {
    pub bounds: Rect,
    pub n: usize,
    pub tab_w: f32,
    /// Desplazamiento ya acotado.
    pub offset: f32,
    /// La zona donde se ven las pestañas (recorta).
    pub strip: Rect,
}

impl BarGeom {
    pub fn new(bounds: Rect, n: usize, offset: f32) -> Self {
        let avail = (bounds.w - 2.0 * PAD - PLUS_W).max(0.0);
        let tab_w = if n == 0 { TAB_MAX_W } else { (avail / n as f32).clamp(TAB_MIN_W, TAB_MAX_W) };
        let strip = Rect::new(bounds.x + PAD, bounds.y, avail, bounds.h);
        let mut g = BarGeom { bounds, n, tab_w, offset: 0.0, strip };
        g.offset = offset.clamp(0.0, g.max_offset());
        g
    }

    /// Lo que ocupan todas las pestañas juntas.
    pub fn content_w(&self) -> f32 {
        self.n as f32 * self.tab_w
    }

    /// Hay más pestañas de las que caben.
    pub fn overflows(&self) -> bool {
        self.content_w() > self.strip.w + 0.5
    }

    pub fn max_offset(&self) -> f32 {
        (self.content_w() - self.strip.w).max(0.0)
    }

    /// El rectángulo de la ranura `slot` (puede quedar fuera de la tira si está desplazada).
    pub fn slot_rect(&self, slot: usize) -> Rect {
        Rect::new(self.strip.x + slot as f32 * self.tab_w - self.offset, self.bounds.y, self.tab_w, self.bounds.h)
    }

    /// La celda dibujada dentro de una ranura (con aire alrededor).
    pub fn cell(&self, slot: usize) -> Rect {
        let r = self.slot_rect(slot);
        Rect::new(r.x + 1.0, r.y + 5.0, (r.w - 2.0).max(0.0), (r.h - 8.0).max(0.0))
    }

    /// El botón de cerrar dentro de una celda.
    pub fn close_rect(&self, slot: usize) -> Rect {
        let c = self.cell(slot);
        Rect::new(c.right() - CLOSE - 6.0, c.y + (c.h - CLOSE) / 2.0, CLOSE, CLOSE)
    }

    /// El botón `+`: pegado a la última pestaña, o fijo al final si no caben.
    pub fn plus_rect(&self) -> Rect {
        let x = if self.overflows() { self.strip.right() } else { self.strip.x + self.content_w() + 2.0 };
        Rect::new(x, self.bounds.y + 5.0, PLUS_W, (self.bounds.h - 8.0).max(0.0))
    }

    /// La pestaña (por posición) bajo `p`.
    pub fn index_at(&self, p: Point) -> Option<usize> {
        if self.n == 0 || !self.strip.contains(p) {
            return None;
        }
        let i = ((p.x - self.strip.x + self.offset) / self.tab_w).floor();
        (i >= 0.0 && (i as usize) < self.n).then_some(i as usize)
    }

    /// La ranura a la que iría una pestaña arrastrada con el puntero en `x` (siempre válida).
    pub fn slot_for_x(&self, x: f32) -> usize {
        if self.n == 0 {
            return 0;
        }
        let i = ((x - self.strip.x + self.offset) / self.tab_w).floor();
        (i.max(0.0) as usize).min(self.n - 1)
    }

    /// El desplazamiento mínimo que deja entera la ranura `slot`, partiendo de `offset`.
    pub fn reveal(&self, slot: usize) -> f32 {
        let left = slot as f32 * self.tab_w;
        let right = left + self.tab_w;
        let o = self.offset;
        let o = if left < o {
            left
        } else if right > o + self.strip.w {
            right - self.strip.w
        } else {
            o
        };
        o.clamp(0.0, self.max_offset())
    }
}

/// El orden en que se pintan las pestañas mientras se arrastra la de `from` hacia `to`:
/// `order[ranura] = índice de pestaña`.
pub fn dragged_order(n: usize, from: usize, to: usize) -> Vec<usize> {
    let mut v: Vec<usize> = (0..n).collect();
    if from < n {
        let t = v.remove(from);
        v.insert(to.min(v.len()), t);
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(w: f32) -> Rect {
        Rect::new(100.0, 10.0, w, 34.0)
    }

    #[test]
    fn el_ancho_se_reparte_con_tope() {
        let g = BarGeom::new(bar(1000.0), 3, 0.0);
        assert_eq!(g.tab_w, TAB_MAX_W);
        assert!(!g.overflows());
        let g = BarGeom::new(bar(500.0), 3, 0.0);
        assert!(g.tab_w > TAB_MIN_W && g.tab_w < TAB_MAX_W, "{}", g.tab_w);
        assert!(!g.overflows());
    }

    #[test]
    fn desborda_con_muchas_y_acota_el_desplazamiento() {
        let g = BarGeom::new(bar(500.0), 12, 10_000.0);
        assert_eq!(g.tab_w, TAB_MIN_W);
        assert!(g.overflows());
        assert_eq!(g.offset, g.max_offset());
        let g = BarGeom::new(bar(500.0), 12, -5.0);
        assert_eq!(g.offset, 0.0);
        let g = BarGeom::new(bar(1000.0), 2, 50.0);
        assert_eq!(g.offset, 0.0, "sin desborde no hay desplazamiento");
    }

    #[test]
    fn index_at_y_slot_for_x_siguen_el_desplazamiento() {
        let g = BarGeom::new(bar(500.0), 12, 200.0);
        let r = g.slot_rect(3);
        assert_eq!(g.index_at(Point::new(r.x + 5.0, r.y + 5.0)), Some(3));
        assert_eq!(g.slot_for_x(r.x + 5.0), 3);
        assert_eq!(g.slot_for_x(-1000.0), 0);
        assert_eq!(g.slot_for_x(5000.0), 11);
        // Fuera de la tira (sobre el +) no hay pestaña.
        let p = g.plus_rect();
        assert_eq!(g.index_at(Point::new(p.x + 3.0, p.y + 3.0)), None);
    }

    #[test]
    fn el_plus_sigue_a_la_ultima_o_se_fija() {
        let g = BarGeom::new(bar(1000.0), 2, 0.0);
        assert!((g.plus_rect().x - (g.strip.x + 2.0 * TAB_MAX_W + 2.0)).abs() < 0.01);
        let g = BarGeom::new(bar(400.0), 10, 0.0);
        assert_eq!(g.plus_rect().x, g.strip.right());
        assert!(g.plus_rect().right() <= g.bounds.right());
    }

    #[test]
    fn reveal_deja_entera_la_ranura() {
        let g = BarGeom::new(bar(500.0), 12, 0.0);
        let o = g.reveal(11);
        let g2 = BarGeom::new(bar(500.0), 12, o);
        let r = g2.slot_rect(11);
        assert!(r.right() <= g2.strip.right() + 0.01 && r.x >= g2.strip.x - 0.01);
        assert_eq!(g.reveal(0), 0.0);
    }

    #[test]
    fn orden_de_arrastre() {
        assert_eq!(dragged_order(4, 0, 2), vec![1, 2, 0, 3]);
        assert_eq!(dragged_order(4, 3, 1), vec![0, 3, 1, 2]);
        assert_eq!(dragged_order(4, 2, 2), vec![0, 1, 2, 3]);
    }
}
