//! Vista dividida (W3-3): lo que `nido-ui` pone encima del esqueleto para que se note cuál panel
//! tiene el foco y adónde caería una pestaña arrastrada.
//!
//! El separador arrastrable y las proporciones (`Panes::Split::ratio` → ancho de cada panel) ya
//! los resuelve el esqueleto (`core::skeleton`, `SplitMode::Ratio`). Aquí:
//!
//! - [`FocusStrip`]: una franja fina arriba de cada panel. En vista dividida el panel con foco
//!   lleva una franja sólida de color de acento; si una pestaña se arrastra hacia un panel, su
//!   franja pasa a rayas (el "soltar aquí"). Con un solo panel, la mitad derecha (o izquierda)
//!   de la franja muestra a dónde iría la pestaña.
//! - [`DropState`]: lo que la barra de pestañas y las franjas comparten durante un arrastre
//!   (dónde están los paneles, sobre qué mitad está el puntero, qué se soltó).
//! - [`install_strips`]: las agrega al árbol de una `Ui` (el binario lo llama desde su módulo).

use crate::core::skeleton::pane_in_slot;
use crate::core::tree::{PaneSlot, Props, Watch};
use crate::{Constraints, Cx, Response, Ui, Widget};
use nido_core::geom::{Point, Rect, Size};
use nido_core::ids::TabId;
use nido_core::input::UiEvent;
use nido_core::state::{Panes, Side};
use nido_px::Canvas;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// Alto de la franja de foco.
pub const STRIP_H: f32 = 4.0;

/// Lo que se comparte durante el arrastre de una pestaña (un `Rc` entre la barra y las franjas).
#[derive(Default)]
pub struct DropState {
    /// El área de los paneles en la ventana (la pone el binario antes de cada arrastre).
    pub panes: Cell<Rect>,
    /// La `x` del separador con vista dividida; `None` = un solo panel (vale la mitad).
    pub divider: Cell<Option<f32>>,
    /// La mitad bajo el puntero mientras se arrastra una pestaña fuera de la barra.
    pub target: Cell<Option<Side>>,
    pending: RefCell<Option<(TabId, Side)>>,
}

impl DropState {
    pub fn new() -> Rc<Self> {
        Rc::new(DropState::default())
    }

    /// Qué mitad de los paneles queda bajo `p`. `None` si cae fuera de ellos.
    pub fn side_at(&self, p: Point) -> Option<Side> {
        let r = self.panes.get();
        if r.is_empty() || !r.contains(p) {
            return None;
        }
        let mid = self.divider.get().unwrap_or(r.x + r.w / 2.0);
        Some(if p.x < mid { Side::Left } else { Side::Right })
    }

    /// La barra anota que se soltó la pestaña `tab` sobre la mitad `side`.
    pub fn set_drop(&self, tab: TabId, side: Side) {
        *self.pending.borrow_mut() = Some((tab, side));
    }

    /// El binario recoge el soltar (una sola vez).
    pub fn take_drop(&self) -> Option<(TabId, Side)> {
        self.pending.borrow_mut().take()
    }
}

/// La franja que marca el foco y el destino de un arrastre. Ver el comentario del módulo.
pub struct FocusStrip {
    slot: PaneSlot,
    shared: Rc<DropState>,
}

impl FocusStrip {
    pub fn new(slot: PaneSlot, shared: Rc<DropState>) -> Self {
        FocusStrip { slot, shared }
    }
}

/// Rayas de `on` px con huecos de `off` px dentro de `r`.
fn dashed(canvas: &mut Canvas, r: Rect, on: f32, off: f32, c: nido_px::Color) {
    let mut x = r.x;
    while x < r.right() {
        let w = on.min(r.right() - x);
        canvas.fill_rect(Rect::new(x, r.y, w, r.h), c);
        x += on + off;
    }
}

impl Widget for FocusStrip {
    fn layout(&mut self, c: Constraints, _cx: &mut Cx) -> Size {
        c.clamp(Size::new(c.max.w.min(1e6), STRIP_H))
    }

    fn paint(&mut self, canvas: &mut Canvas, b: Rect, cx: &mut Cx) {
        let k = &cx.theme.colors;
        // Con la barra lateral flotante nadie pinta el fondo debajo: la franja lleva el de
        // los archivos, para que no quede un hueco entre la barra superior y la vista.
        if cx.layout.sidebar_style == nido_core::config::SidebarStyle::Floating {
            canvas.fill_rect(b, k.bg);
        }
        let Some(win) = cx.state.window(cx.window) else { return };
        let split = matches!(win.tab().panes, Panes::Split { .. });
        let side = match self.slot {
            PaneSlot::First => Side::Left,
            PaneSlot::Second => Side::Right,
        };
        let target = self.shared.target.get();
        if split {
            let Some(pane) = pane_in_slot(win, self.slot) else { return };
            if target == Some(side) {
                dashed(canvas, b, 14.0, 6.0, k.accent);
            } else if win.pane().id == pane.id {
                canvas.fill_rect(Rect::new(b.x, b.y, b.w, STRIP_H - 1.0), k.accent);
            } else {
                canvas.fill_rect(Rect::new(b.x, b.y, b.w, 1.0), k.border);
            }
        } else if self.slot == PaneSlot::First
            && let Some(t) = target
        {
            // Un solo panel: la mitad elegida muestra dónde quedaría la pestaña.
            let half = b.w / 2.0;
            let r = match t {
                Side::Left => Rect::new(b.x, b.y, half, b.h),
                Side::Right => Rect::new(b.x + half, b.y, b.w - half, b.h),
            };
            dashed(canvas, r, 14.0, 6.0, k.accent);
        }
    }

    fn event(&mut self, _ev: &UiEvent, _bounds: Rect, _cx: &mut Cx) -> Response {
        Response::default()
    }
}

/// Pone una [`FocusStrip`] arriba de cada panel de `ui` (antes de la vista). Llamar una vez por
/// `Ui` nueva.
pub fn install_strips(ui: &mut Ui, shared: &Rc<DropState>) {
    for (i, slot) in [PaneSlot::First, PaneSlot::Second].into_iter().enumerate() {
        let parent = ui.slots().pane[i];
        let name = ["foco-1", "foco-2"][i];
        let tree = ui.tree_mut();
        let id = tree.leaf(
            parent,
            Box::new(FocusStrip::new(slot, shared.clone())),
            Props::named(name).height(STRIP_H).watch(Watch::Pane(slot)),
        );
        // Que quede primero, antes de la vista.
        if let Some(p) = tree.get_mut(parent) {
            p.children.retain(|c| *c != id);
            p.children.insert(0, id);
        }
    }
    ui.relayout();
}

/// El rectángulo (en la ventana) de la franja de cada panel, para dañarlo desde el binario.
pub fn strip_rects(ui: &Ui) -> Vec<Rect> {
    let t = ui.tree();
    (0..2)
        .filter_map(|i| {
            let parent = ui.slots().pane[i];
            let strip = *t.get(parent)?.children().first()?;
            (!t.is_hidden(strip)).then(|| t.bounds(strip)).flatten()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn la_mitad_depende_del_separador() {
        let d = DropState::default();
        d.panes.set(Rect::new(200.0, 80.0, 800.0, 500.0));
        assert_eq!(d.side_at(Point::new(300.0, 200.0)), Some(Side::Left));
        assert_eq!(d.side_at(Point::new(700.0, 200.0)), Some(Side::Right));
        assert_eq!(d.side_at(Point::new(100.0, 200.0)), None, "fuera de los paneles");
        assert_eq!(d.side_at(Point::new(300.0, 20.0)), None, "sobre la barra");
        d.divider.set(Some(800.0));
        assert_eq!(d.side_at(Point::new(700.0, 200.0)), Some(Side::Left));
        assert_eq!(d.side_at(Point::new(900.0, 200.0)), Some(Side::Right));
    }

    #[test]
    fn el_soltar_se_recoge_una_vez() {
        let d = DropState::default();
        assert!(d.take_drop().is_none());
        d.set_drop(TabId(7), Side::Right);
        assert_eq!(d.take_drop(), Some((TabId(7), Side::Right)));
        assert!(d.take_drop().is_none());
    }
}
