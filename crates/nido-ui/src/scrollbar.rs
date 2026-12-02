//! La barra de desplazamiento de las vistas de archivos (cuadrícula y lista): delgada, se
//! ensancha al pasar por encima, y se agarra y arrastra, o un clic en el recorrido salta ahí.

use nido_core::geom::{Point, Rect};
use nido_px::Canvas;
use nido_theme::Theme;

/// Ancho de la zona de la barra que se puede agarrar (a la derecha del área).
pub const ZONE: f32 = 18.0;

/// Dónde está la barra: `top`/`track` el recorrido, `h`/`y` la barra.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bar {
    pub top: f32,
    pub track: f32,
    pub h: f32,
    pub y: f32,
}

/// La barra para un área de alto `area.h` que muestra `content` de alto desde `scroll`.
/// `None` si todo cabe.
pub fn geo(area: Rect, content: f32, scroll: f32) -> Option<Bar> {
    if content <= area.h || area.h < 24.0 {
        return None;
    }
    let track = area.h - 8.0;
    let h = (track * area.h / content).max(24.0).min(track);
    let y = area.y + 4.0 + (track - h) * (scroll / (content - area.h)).clamp(0.0, 1.0);
    Some(Bar { top: area.y + 4.0, track, h, y })
}

/// Si `p` está sobre la zona de la barra (y hay barra).
pub fn in_zone(area: Rect, p: Point, bar: Option<Bar>) -> bool {
    bar.is_some() && area.contains(p) && p.x >= area.right() - ZONE
}

/// Dónde agarrar la barra con un clic en `y`: sobre la barra, donde se tocó; en el recorrido,
/// por el medio (salta ahí).
pub fn grab(bar: Bar, y: f32) -> f32 {
    if y >= bar.y && y <= bar.y + bar.h { y - bar.y } else { bar.h / 2.0 }
}

/// El desplazamiento que corresponde a tener la barra agarrada en `grab` con el puntero en `y`.
pub fn scroll_at(bar: Bar, grab: f32, y: f32, max_scroll: f32) -> f32 {
    ((y - grab - bar.top) / (bar.track - bar.h).max(1.0)).clamp(0.0, 1.0) * max_scroll
}

/// La franja que se redibuja al ensanchar o angostar la barra.
pub fn strip(area: Rect) -> Rect {
    Rect::new(area.right() - ZONE, area.y, ZONE, area.h)
}

pub fn paint(canvas: &mut Canvas, area: Rect, content: f32, scroll: f32, theme: &Theme, wide: bool) {
    let Some(b) = geo(area, content, scroll) else { return };
    let (w, a) = if wide { (12.0, 180) } else { (7.0, 130) };
    let r = Rect::new(area.right() - 3.0 - w, b.y, w, b.h);
    if !crate::core::effects::gilt_bar(canvas, r, theme) {
        canvas.fill_rounded(r, w / 2.0, theme.colors.fg_dim.with_alpha(a));
    }
}
