//! Barra de pestañas y vista dividida (dueño: **W3-3**).
//!
//! Hoy no enchufa nada: queda el placeholder de `Slot::Tabs` (se ve según `layout.tabs`) y la
//! vista dividida la maneja el esqueleto de `nido-ui` (`Panes::Split`, el separador y
//! `pane.focus` al hacer clic). W3-3 crea `crates/nido-ui/src/tabs/` y `split.rs`, y los enchufa
//! en [`Tabs::setup`] con `ui.plug(Slot::Tabs, …)`. Arrastrar una pestaña a la otra mitad puede
//! resolverse con `Module::input` (ver `hooks.rs`) o en el widget.

use crate::hooks::{Hx, Module};
use nido_ui::Ui;

#[derive(Default)]
pub struct Tabs {}

impl Module for Tabs {
    fn name(&self) -> &'static str {
        "tabs"
    }

    /// W3-3: `ui.plug(Slot::Tabs, Box::new(…))`.
    fn setup(&mut self, _ui: &mut Ui, _hx: &mut Hx) {}
}
