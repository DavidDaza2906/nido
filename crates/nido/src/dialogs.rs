//! Diálogos (`Window::modals`) y panel de trabajos (dueño: **W3-6**).
//!
//! Hoy no se pinta ningún diálogo: la pila `Window::modals` existe en el estado (las acciones
//! la llenan y `win.escape` la vacía) y la `Ui` ya manda el teclado en contexto `dialog` cuando
//! hay uno abierto. W3-6 tiene estas vías, todas desde este archivo:
//! - [`Module::sync`]: mirar `hx.state.window(hx.window).modals` y abrir/cerrar un popup con
//!   `ui.open_popup(…)` (la `Ui` lo pinta y le manda los eventos), o un popup propio con
//!   `PlatformRequest::OpenPopup` y una clave de [`DIALOG_POPUP_BASE`] en adelante
//!   ([`Module::owns_popup`], `popup_event`, `popup_paint`).
//! - [`Module::input`]: interceptar el teclado antes de la `Ui` mientras hay un diálogo.
//! - Los diálogos responden con acciones (`ops.rename { name }`, `ops.answer_conflict`, …).
//! - El panel de trabajos: `hx.state.jobs` (lo muestra hoy el placeholder de la barra de estado).

use crate::hooks::{Hx, Module};
use nido_ui::{Response, Ui};

/// Primera clave de popup reservada para diálogos.
pub const DIALOG_POPUP_BASE: u32 = 0x4449_0000;

#[derive(Default)]
pub struct Dialogs {}

impl Module for Dialogs {
    fn name(&self) -> &'static str {
        "dialogs"
    }

    /// W3-6: mostrar el diálogo de arriba de `Window::modals`.
    fn sync(&mut self, _ui: &mut Ui, _hx: &mut Hx) -> Response {
        Response::default()
    }
}
