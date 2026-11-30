//! Ayudas para enchufar widgets que el binario necesita seguir tocando después de entregarlos
//! a la `Ui` (la barra de ruta, un menú con submenús, la vista de un panel).

use nido_core::action::ActionArgs;
use nido_core::config::InputContext;
use nido_core::geom::{Point, Rect, Size};
use nido_core::input::{HitTarget, UiEvent};
use nido_core::state::State;
use nido_px::Canvas;
use nido_ui::{Constraints, Cx, Response, Widget};
use std::cell::RefCell;
use std::rc::Rc;

/// Un widget compartido: la `Ui` tiene una copia (`Box<Shared<W>>`) y el binario otra
/// (`Rc<RefCell<W>>`). El binario solo lo toma prestado fuera de las llamadas a la `Ui`.
pub struct Shared<W>(pub Rc<RefCell<W>>);

impl<W> Clone for Shared<W> {
    fn clone(&self) -> Self {
        Shared(self.0.clone())
    }
}

impl<W: Widget> Shared<W> {
    pub fn new(w: W) -> Self {
        Shared(Rc::new(RefCell::new(w)))
    }

    /// Una copia para enchufar en la `Ui`.
    pub fn boxed(&self) -> Box<dyn Widget>
    where
        W: 'static,
    {
        Box::new(self.clone())
    }
}

impl<W: Widget> Widget for Shared<W> {
    fn layout(&mut self, c: Constraints, cx: &mut Cx) -> Size {
        self.0.borrow_mut().layout(c, cx)
    }
    fn paint(&mut self, canvas: &mut Canvas, bounds: Rect, cx: &mut Cx) {
        self.0.borrow_mut().paint(canvas, bounds, cx)
    }
    fn event(&mut self, ev: &UiEvent, bounds: Rect, cx: &mut Cx) -> Response {
        self.0.borrow_mut().event(ev, bounds, cx)
    }
    fn hit(&self, p: Point, bounds: Rect) -> Option<HitTarget> {
        self.0.borrow().hit(p, bounds)
    }
    fn hit_args(&self, p: Point, bounds: Rect) -> ActionArgs {
        self.0.borrow().hit_args(p, bounds)
    }
    fn input_context(&self) -> InputContext {
        self.0.borrow().input_context()
    }
    fn sync(&mut self, state: &State, cx: &mut Cx) -> bool {
        self.0.borrow_mut().sync(state, cx)
    }
    fn animating(&self) -> bool {
        self.0.borrow().animating()
    }
    fn tick(&mut self, now: u32) -> bool {
        self.0.borrow_mut().tick(now)
    }
}
