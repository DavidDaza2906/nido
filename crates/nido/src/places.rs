//! Barra lateral: lugares, dispositivos, red y papelera (dueño: **W3-2**).
//!
//! Hoy no enchufa nada: queda el placeholder de `Slot::Sidebar` de `nido-ui`. W3-2 crea su
//! widget en `crates/nido-ui/src/sidebar/` y lo enchufa en [`Places::setup`] con
//! `ui.plug(Slot::Sidebar, …)`. Los datos salen del estado (`hx.state.config.places`,
//! `hx.state.devices`, `Window::sidebar`); los clics devuelven acciones (`nav.place`,
//! `dev.mount`…) con los argumentos de destino (`place`, `device`). Para reaccionar a cambios
//! (un USB enchufado) alcanza con `Widget::sync`, o con [`Module::sync`] si hace falta tocar
//! la `Ui`.

use crate::hooks::{Hx, Module};
use nido_ui::Ui;

#[derive(Default)]
pub struct Places {}

impl Module for Places {
    fn name(&self) -> &'static str {
        "places"
    }

    /// W3-2: `ui.plug(Slot::Sidebar, Box::new(…))`.
    fn setup(&mut self, _ui: &mut Ui, _hx: &mut Hx) {}
}
