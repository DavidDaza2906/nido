//! Pintar el árbol: solo los nodos que tocan el daño del cuadro.
//!
//! El núcleo pinta los fondos (`props.fill`), los separadores y las barras de scroll; cada hoja
//! se pinta recortada a su parte visible.

use super::hit::scrollbar;
use super::tree::{Axis, Fill, Kind, NodeId, Tree};
use crate::Cx;
use nido_core::geom::{Point, Rect};
use nido_px::{Align as TextAlign, Canvas, Color, Overflow, TextStyle, Weight};
use nido_theme::Theme;
use std::sync::Arc;

/// Un estilo de texto de una línea con la fuente del tema.
pub fn text_style(size: f32, weight: Weight) -> TextStyle {
    TextStyle {
        family: Arc::from(""),
        size,
        weight,
        italic: false,
        align: TextAlign::Start,
        overflow: Overflow::EllipsisEnd,
        max_lines: 1,
    }
}

pub(crate) fn fill_color(f: Fill, t: &Theme) -> Color {
    match f {
        Fill::Bg => t.colors.bg,
        Fill::Surface => t.colors.surface,
        Fill::SurfaceAlt => t.colors.surface_alt,
        Fill::Header => header_color(t),
        Fill::Sidebar => sidebar_color(t),
    }
}

/// `surface` llevado hacia el texto en `k` (más claro en tema oscuro), con su misma opacidad.
fn lift(t: &Theme, k: f32) -> nido_px::Color {
    let s = t.colors.surface;
    s.mix(t.colors.fg, k).with_alpha(s.a)
}

/// La cabecera y la fila de abajo llevan el mismo tono que la barra lateral (también
/// translúcidas si ella lo es), para que el marco alrededor de los archivos sea uno solo.
pub(crate) fn header_color(t: &Theme) -> nido_px::Color {
    sidebar_color(t)
}

pub(crate) fn sidebar_color(t: &Theme) -> nido_px::Color {
    let o = t.sidebar_opacity;
    let o = if o.is_finite() { o.clamp(0.3, 1.0) } else { 1.0 };
    // Translúcida, lo de atrás ya la aclara: se parte de un tono más oscuro.
    let c = lift(t, if o < 1.0 { 0.015 } else { 0.045 });
    c.with_alpha((c.a as f32 * o).round() as u8)
}

fn touches(clip: &Rect, damage: &[Rect]) -> bool {
    !clip.is_empty() && damage.iter().any(|d| d.intersects(clip))
}

/// Pinta `id` y sus hijos. Devuelve cuántas hojas se pintaron (para medir y para tests).
pub(crate) fn paint_node(tree: &mut Tree, id: NodeId, canvas: &mut Canvas, cx: &mut Cx, damage: &[Rect]) -> usize {
    let Some(n) = tree.get(id) else { return 0 };
    if n.props.hidden || !touches(&n.clip, damage) {
        return 0;
    }
    let (bounds, clip) = (n.bounds, n.clip);
    if let Some(f) = n.props.fill {
        canvas.fill_rect(clip, fill_color(f, cx.theme));
    }
    let kids = n.children.clone();
    let mut painted = 0;
    match tree.get_mut(id).map(|n| &mut n.kind) {
        Some(Kind::Leaf(w)) => {
            canvas.clip_push(clip, 0.0);
            w.paint(canvas, bounds, cx);
            canvas.clip_pop();
            painted += 1;
        }
        // Quieto no se dibuja (el borde entre la barra lateral y los archivos lo da el cambio de
        // color); con el puntero encima o arrastrando se ve la línea del acento. El de dos
        // paneles sí lleva su raya: los dos lados son del mismo color.
        Some(Kind::Splitter(sp))
            if sp.drag.is_none() && !sp.hover && !matches!(sp.mode, super::tree::SplitMode::Ratio { .. }) =>
        {
            // Del color de la barra lateral: sin franja ni raya entre ella y lo demás.
            canvas.fill_rect(bounds, sidebar_color(cx.theme));
        }
        Some(Kind::Splitter(sp)) => {
            let c = if sp.drag.is_some() || sp.hover { cx.theme.colors.accent } else { cx.theme.colors.border };
            let w = if sp.drag.is_some() || sp.hover { 2.0 } else { 1.0 };
            match sp.axis {
                Axis::Horizontal => {
                    let x = bounds.x + bounds.w / 2.0;
                    canvas.line(Point::new(x, bounds.y), Point::new(x, bounds.bottom()), w, c);
                }
                Axis::Vertical => {
                    let y = bounds.y + bounds.h / 2.0;
                    canvas.line(Point::new(bounds.x, y), Point::new(bounds.right(), y), w, c);
                }
            }
        }
        Some(Kind::Scroll(_)) => {
            canvas.clip_push(clip, 0.0);
            for k in &kids {
                painted += paint_node(tree, *k, canvas, cx, damage);
            }
            canvas.clip_pop();
            if let Some(Kind::Scroll(s)) = tree.get(id).map(|n| &n.kind)
                && let Some((_, thumb)) = scrollbar(bounds, s)
            {
                let c = cx.theme.colors.fg_dim.with_alpha(if s.drag.is_some() { 200 } else { 110 });
                canvas.fill_rounded(thumb, thumb.w.min(thumb.h) / 2.0, c);
            }
        }
        Some(_) => {
            let round = tree.get(id).and_then(|n| n.props.round);
            if let Some((top, bottom)) = round {
                let r = cx.theme.inner_radius;
                // Lo que asoma en las esquinas: arriba el color de la cabecera, abajo el del
                // estado; lo de adentro se recorta redondeado.
                let (half_t, half_b) =
                    (Rect::new(bounds.x, bounds.y, bounds.w, r), Rect::new(bounds.x, bounds.bottom() - r, bounds.w, r));
                canvas.fill_rect(half_t, fill_color(top, cx.theme));
                canvas.fill_rect(half_b, fill_color(bottom, cx.theme));
                canvas.clip_push(bounds, r);
                canvas.fill_rect(bounds, cx.theme.colors.bg);
            }
            for k in &kids {
                painted += paint_node(tree, *k, canvas, cx, damage);
            }
            if round.is_some() {
                canvas.clip_pop();
            }
        }
        None => {}
    }
    painted
}
