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
        Fill::Toolbar | Fill::Seam => t.colors.toolbar.unwrap_or(t.colors.bg),
        Fill::Backdrop => Color::rgba(0, 0, 0, 0),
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

/// El brillo del vidrio sobre la barra lateral translúcida: una luz que baja desde arriba,
/// como el material de macOS.
fn glass_sheen(canvas: &mut Canvas, b: Rect, base: Color) {
    // Sobre vidrio oscuro la luz es mucho más tenue: si no, se ve un velo gris.
    let max = if base.r as u32 + base.g as u32 + base.b as u32 > 3 * 128 { 46.0 } else { 12.0 };
    // Filas enteras de 2 px, sin solaparse (si se pisan, el borde suavizado deja rayas).
    let (x, y0) = (b.x.round(), b.y.round());
    let h = (b.h * 0.45).min(360.0).round() as i32;
    let mut y = 0;
    while y < h {
        let t = y as f32 / h as f32;
        let a = (max * (1.0 - t) * (1.0 - t)).round() as u8;
        if a > 0 {
            canvas.fill_rect(Rect::new(x, y0 + y as f32, b.w.round(), 2.0), Color::rgba(255, 255, 255, a));
        }
        y += 2;
    }
}

/// Pinta `id` y sus hijos. Devuelve cuántas hojas se pintaron (para medir y para tests).
pub(crate) fn paint_node(tree: &mut Tree, id: NodeId, canvas: &mut Canvas, cx: &mut Cx, damage: &[Rect]) -> usize {
    let Some(n) = tree.get(id) else { return 0 };
    if n.props.hidden || !touches(&n.clip, damage) {
        return 0;
    }
    let (bounds, clip) = (n.bounds, n.clip);
    let (fill, panel) = (n.props.fill, n.props.panel);
    let name = n.props.name;
    // El radio del panel flotante (Finder de Tahoe usa ~16).
    let panel_r = cx.theme.metrics.radius + 4.0;
    if panel {
        let k = &cx.theme.colors;
        canvas.shadow(bounds, panel_r, 10.0, k.shadow.with_alpha(k.shadow.a / 6));
        if let Some(f) = fill {
            // Vidrio: el color de la barra lateral (translúcido con `sidebar_opacity`, así el
            // compositor desenfoca lo de atrás), un velo blanco que lo separa del marco y un
            // borde fino.
            let fx = &cx.theme.effects;
            let tex = matches!(f, Fill::Toolbar | Fill::Sidebar)
                && super::effects::texture(canvas, f == Fill::Toolbar, bounds, bounds, panel_r, cx.theme);
            match (f, fx.toolbar_gradient, fx.sidebar_gradient) {
                _ if tex => {}
                (Fill::Toolbar, Some([a, b]), _) | (Fill::Sidebar, _, Some([a, b])) => {
                    super::effects::vgradient(canvas, bounds, bounds, panel_r, a, b);
                }
                _ => canvas.fill_rounded(bounds, panel_r, fill_color(f, cx.theme)),
            }
            if f == Fill::Sidebar {
                // Sobre un panel oscuro el velo es casi nada: si no, se ve gris lavado.
                let c = fill_color(f, cx.theme);
                let veil = if c.r as u32 + c.g as u32 + c.b as u32 > 3 * 128 { 70 } else { 8 };
                canvas.fill_rounded(bounds, panel_r, Color::rgba(255, 255, 255, veil));
            }
            if f == Fill::Toolbar {
                super::effects::gloss(canvas, bounds, panel_r, cx.theme);
            }
        }
    } else if fill == Some(Fill::Seam) {
        let h = crate::core::skeleton::HEADER_H;
        canvas.fill_rect(clip, cx.theme.colors.bg);
        canvas.clip_push(clip, 0.0);
        canvas.fill_rect(Rect::new(bounds.x, bounds.y, bounds.w, h), fill_color(Fill::Seam, cx.theme));
        canvas.clip_pop();
    } else if fill == Some(Fill::Backdrop) {
        super::effects::backdrop(canvas, bounds, clip, cx.theme);
    } else if let Some(f) = fill {
        let fx = &cx.theme.effects;
        let tex = matches!(f, Fill::Toolbar | Fill::Sidebar)
            && super::effects::texture(canvas, f == Fill::Toolbar, bounds, clip, 0.0, cx.theme);
        match (f, fx.toolbar_gradient, fx.sidebar_gradient) {
            _ if tex => {}
            (Fill::Toolbar, Some([a, b]), _) | (Fill::Sidebar, _, Some([a, b])) => {
                super::effects::vgradient(canvas, bounds, clip, 0.0, a, b);
            }
            _ => canvas.fill_rect(clip, fill_color(f, cx.theme)),
        }
        // Con marco, un filete del mismo oro separa la barra superior y la de abajo.
        if f == Fill::Toolbar
            && let Some(c) = cx.theme.effects.frame
        {
            let y = if bounds.h > 30.0 { bounds.bottom() - 1.0 } else { bounds.y };
            canvas.fill_rect(Rect::new(bounds.x, y, bounds.w, 1.0).intersection(&clip), c);
        }
        // La barra de arriba (alta y ancha) lleva el brillo de vidrio.
        if f == Fill::Toolbar && bounds.h > 30.0 && bounds.w > 200.0 {
            canvas.clip_push(clip, 0.0);
            super::effects::gloss(canvas, bounds, 0.0, cx.theme);
            canvas.clip_pop();
        }
        if f == Fill::Sidebar && cx.theme.sidebar_opacity < 1.0 && bounds.w > 40.0 {
            glass_sheen(canvas, bounds, fill_color(f, cx.theme));
        }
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
        // Entre tarjetas flotantes el separador es solo espacio, salvo al tomarlo.
        Some(Kind::Splitter(sp))
            if sp.drag.is_none()
                && !sp.hover
                && cx.layout.sidebar_style == nido_core::config::SidebarStyle::Floating
                && name == "separador-lateral" => {}
        // Quieto no se dibuja (el borde entre la barra lateral y los archivos lo da el cambio de
        // color); con el puntero encima o arrastrando se ve la línea del acento. El de dos
        // paneles sí lleva su raya: los dos lados son del mismo color.
        Some(Kind::Splitter(sp))
            if sp.drag.is_none() && !sp.hover && !matches!(sp.mode, super::tree::SplitMode::Ratio { .. }) =>
        {
            // Del color de la barra lateral: sin franja ni raya entre ella y lo demás. Si el
            // nodo tiene fondo propio (barra lateral flotante), ya quedó pintado.
            if fill.is_none() {
                canvas.fill_rect(bounds, sidebar_color(cx.theme));
            }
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
            canvas.clip_push(clip, if panel { panel_r } else { 0.0 });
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
            if panel {
                let k = &cx.theme.colors;
                canvas.stroke_rounded(bounds, panel_r, 1.0, k.border.with_alpha(k.border.a / 2));
                super::effects::frame(canvas, bounds, panel_r, cx.theme);
            }
        }
        Some(_) => {
            // Lo de adentro de una tarjeta no se sale de sus esquinas.
            if panel {
                canvas.clip_push(bounds, panel_r);
            }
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
            if panel {
                canvas.clip_pop();
                let k = &cx.theme.colors;
                canvas.stroke_rounded(bounds, panel_r, 1.0, k.border.with_alpha(k.border.a / 2));
                super::effects::frame(canvas, bounds, panel_r, cx.theme);
            }
        }
        None => {}
    }
    painted
}
