//! Arrastrar y soltar (dueño: **W3-4**).
//!
//! Lo que dejó W3-1:
//! - Los `UiEvent::DndEnter/DndMotion/DndLeave/DndDrop/DragFinished` que manda `nido-wl` llegan
//!   primero a [`Module::input`] de este módulo (hoy no los toca) y después a la `Ui`, que los
//!   reparte a la hoja bajo el puntero.
//! - `PlatformRequest::StartDrag` (la selección con mouse lo pide al arrastrar entradas
//!   seleccionadas) y `PlatformRequest::DndFeedback` pasan por [`Module::request`]: hoy van tal
//!   cual a `nido-wl` (`Plat::start_drag`, `Plat::dnd_feedback`).
//! - Soltar dentro de nido: el widget (o este módulo) responde con la acción `ops.drop`
//!   (`paths`, `uris`, `dest`, `action`); `data` va como `JobSpec::WriteData`.

use crate::hooks::{Hx, Module};
use nido_ui::{PlatformRequest, Ui};

#[derive(Default)]
pub struct Dnd {}

impl Module for Dnd {
    fn name(&self) -> &'static str {
        "dnd"
    }

    fn request(&mut self, req: PlatformRequest, _ui: &mut Ui, hx: &mut Hx) -> Option<PlatformRequest> {
        match req {
            PlatformRequest::StartDrag { paths, icon } => {
                hx.plat.start_drag(hx.window, paths, icon);
                None
            }
            PlatformRequest::DndFeedback { accept, action } => {
                hx.plat.dnd_feedback(accept, action);
                None
            }
            other => Some(other),
        }
    }
}
