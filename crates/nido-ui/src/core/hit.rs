//! Hit-test: qué nodo y qué zona (`HitTarget`) hay bajo un punto.
//!
//! La zona sale primero de la hoja ([`Widget::hit`](crate::Widget::hit)) y, si la hoja no dice
//! nada, de la `props.zone` más cercana hacia arriba. Si tampoco hay zona pero el punto está
//! dentro de un panel, la zona es `Empty` (espacio vacío del listado). Con eso el keymap
//! resuelve `mouse:middle@entry` o `mouse:right@sidebar`.

use super::tree::{Axis, Kind, NodeId, ScrollState, Tree};
use nido_core::action::ActionArgs;
use nido_core::geom::{Point, Rect};
use nido_core::ids::PaneId;
use nido_core::input::HitTarget;

/// Ancho de la barra de scroll (lógico).
pub const SCROLLBAR_W: f32 = 8.0;
/// Largo mínimo del pulgar de la barra.
pub const SCROLLBAR_MIN_THUMB: f32 = 24.0;

/// Lo que hay bajo un punto.
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    /// El nodo más profundo bajo el punto (una hoja, o un contenedor si cae en su borde o en
    /// su barra de scroll).
    pub node: NodeId,
    /// La zona para el keymap. `None` = ninguna en particular (solo valen los `@any`).
    pub target: Option<HitTarget>,
    /// El panel donde cayó, si cayó en uno.
    pub pane: Option<PaneId>,
    /// Argumentos de destino que aporta la hoja (`entry`, `tab`, `device`…), ver
    /// [`Widget::hit_args`](crate::Widget::hit_args).
    pub args: ActionArgs,
}

/// El nodo más profundo y visible que contiene `p`.
pub fn node_at(tree: &Tree, p: Point) -> Option<NodeId> {
    deepest(tree, tree.root(), p)
}

fn deepest(tree: &Tree, id: NodeId, p: Point) -> Option<NodeId> {
    let n = tree.get(id)?;
    if n.props.hidden || !n.clip.contains(p) {
        return None;
    }
    if let Kind::Scroll(s) = &n.kind
        && scrollbar(n.bounds, s).is_some_and(|(track, _)| track.contains(p))
    {
        return Some(id);
    }
    // El último hijo queda arriba (stack).
    for k in n.children.iter().rev() {
        if let Some(h) = deepest(tree, *k, p) {
            return Some(h);
        }
    }
    Some(id)
}

/// La barra y el pulgar de un scroll, si el contenido no entra.
pub fn scrollbar(bounds: Rect, s: &ScrollState) -> Option<(Rect, Rect)> {
    if s.content <= s.viewport + 0.5 || s.viewport <= 0.0 {
        return None;
    }
    let vp = s.viewport;
    let len = (vp * vp / s.content).clamp(SCROLLBAR_MIN_THUMB.min(vp), vp);
    let m = s.max_offset();
    let pos = if m > 0.0 { s.offset / m * (vp - len) } else { 0.0 };
    Some(match s.axis {
        Axis::Vertical => {
            let x = bounds.right() - SCROLLBAR_W;
            (Rect::new(x, bounds.y, SCROLLBAR_W, bounds.h), Rect::new(x + 1.5, bounds.y + pos, SCROLLBAR_W - 3.0, len))
        }
        Axis::Horizontal => {
            let y = bounds.bottom() - SCROLLBAR_W;
            (Rect::new(bounds.x, y, bounds.w, SCROLLBAR_W), Rect::new(bounds.x + pos, y + 1.5, len, SCROLLBAR_W - 3.0))
        }
    })
}

/// Hit-test completo: nodo, zona, panel y argumentos de la hoja.
pub fn hit(tree: &Tree, p: Point) -> Option<Hit> {
    let node = node_at(tree, p)?;
    let n = tree.get(node)?;
    let (leaf_target, args) = match n.widget() {
        Some(w) => (w.hit(p, n.bounds), w.hit_args(p, n.bounds)),
        None => (None, ActionArgs::new()),
    };
    let pane = tree.pane_of(node);
    let target = leaf_target.or_else(|| tree.zone_of(node)).or(pane.map(|_| HitTarget::Empty));
    Some(Hit { node, target, pane, args })
}
