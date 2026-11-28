//! Tooltips con retardo, sin timers: al quedar el puntero sobre un nodo con `props.tooltip` se
//! pide `PlatformRequest::WakeIn` y, cuando la plataforma despierta a la UI
//! ([`Ui::wake`](crate::Ui::wake)), se muestra si el puntero sigue ahí. Moverse a otro nodo,
//! apretar un botón, usar la rueda o una tecla lo esconden.
//!
//! Se pinta encima de todo en la superficie de la ventana (no es un popup: no recibe eventos).

use super::paint::text_style;
use super::tree::NodeId;
use crate::Cx;
use nido_core::geom::{Point, Rect, Size};
use nido_px::{Canvas, Weight};

/// Cuánto hay que dejar quieto el puntero (ms).
pub const TOOLTIP_DELAY_MS: u32 = 600;
const MAX_W: f32 = 360.0;
const PAD: f32 = 6.0;

#[derive(Debug, Default)]
pub(crate) struct Tooltip {
    node: Option<NodeId>,
    text: String,
    since: u32,
    pos: Point,
    /// Dónde está dibujado, si está visible.
    shown: Option<Rect>,
}

impl Tooltip {
    /// El puntero está sobre `node` (con su texto de ayuda, si tiene). Devuelve daño (si se
    /// escondió uno visible) y cuánto esperar para mostrar el nuevo.
    pub fn hover(
        &mut self,
        node: Option<NodeId>,
        text: Option<&str>,
        pos: Point,
        now: u32,
    ) -> (Option<Rect>, Option<u32>) {
        let target = node.filter(|_| text.is_some());
        if target == self.node && target.is_some() {
            // Mismo nodo: el tooltip sigue (o sigue esperando) donde estaba.
            if self.shown.is_none() {
                self.pos = pos;
            }
            return (None, None);
        }
        let dmg = self.hide();
        self.node = target;
        match (target, text) {
            (Some(_), Some(t)) => {
                self.text = t.to_string();
                self.since = now;
                self.pos = pos;
                (dmg, Some(TOOLTIP_DELAY_MS))
            }
            _ => (dmg, None),
        }
    }

    /// Esconde el tooltip y olvida el nodo (hasta que el puntero entre en otro).
    pub fn hide(&mut self) -> Option<Rect> {
        self.shown.take().map(|r| r.inset(-8.0))
    }

    /// Esconde y además no lo vuelve a mostrar sobre el mismo nodo (después de un clic).
    pub fn dismiss(&mut self) -> Option<Rect> {
        self.node = None;
        self.hide()
    }

    pub fn visible(&self) -> Option<Rect> {
        self.shown
    }

    /// Lo llama `Ui::wake`. Si ya pasó el retardo, lo muestra y devuelve su rectángulo como
    /// daño; si falta, cuánto esperar.
    pub fn wake(&mut self, now: u32, surface: Size, scale: f32, cx: &mut Cx) -> (Option<Rect>, Option<u32>) {
        if self.node.is_none() || self.shown.is_some() {
            return (None, None);
        }
        let waited = now.wrapping_sub(self.since);
        if waited < TOOLTIP_DELAY_MS {
            return (None, Some(TOOLTIP_DELAY_MS - waited));
        }
        let st = text_style(cx.theme.font.size_small, Weight::REGULAR);
        let l = cx.text.layout(&self.text, &st, Some(MAX_W), scale);
        let (w, h) = (l.size.w + 2.0 * PAD, l.size.h + 2.0 * PAD);
        let mut x = self.pos.x + 4.0;
        let mut y = self.pos.y + 20.0;
        if x + w > surface.w {
            x = (surface.w - w).max(0.0);
        }
        if y + h > surface.h {
            y = (self.pos.y - h - 6.0).max(0.0);
        }
        let r = Rect::new(x, y, w, h);
        self.shown = Some(r);
        // La sombra se sale un poco del rectángulo.
        (Some(r.inset(-8.0)), None)
    }

    pub fn paint(&self, canvas: &mut Canvas, cx: &mut Cx) {
        let Some(r) = self.shown else { return };
        let k = &cx.theme.colors;
        let rad = cx.theme.metrics.radius_small;
        canvas.shadow(r, rad, 6.0, k.shadow);
        canvas.fill_rounded(r, rad, k.surface_alt);
        canvas.stroke_rounded(r, rad, 1.0, k.border);
        let st = text_style(cx.theme.font.size_small, Weight::REGULAR);
        let l = cx.text.layout(&self.text, &st, Some(MAX_W), canvas.scale());
        canvas.text(&l, Point::new(r.x + PAD, r.y + PAD), k.fg);
    }
}
