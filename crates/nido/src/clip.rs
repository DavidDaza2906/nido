//! Portapapeles del sistema (dueño: **W3-5**).
//!
//! Lo que dejó W3-1 (funciona; W3-5 lo afina y lo prueba contra Dolphin/Nautilus):
//! - **nido → sistema**: en [`Module::sync`], si `State::clipboard.serial` cambió y
//!   `!external`, se publica con `Plat::set_clipboard` (`nido-wl` ofrece `text/uri-list`,
//!   `x-special/gnome-copied-files`, `application/x-kde-cutselection` y texto).
//! - **sistema → nido**: `WlEvent::ClipboardFiles` se convierte en `Event::ClipboardExternal`
//!   con [`Clip::external`] y se aplica al estado.
//! - Texto de los campos: `PlatformRequest::SetClipboardText` y `RequestPaste` (RFC 0003) pasan
//!   por [`Module::request`]; el pegado vuelve como `UiEvent::Paste` a la superficie que lo pidió.

use crate::hooks::{Hx, Module};
use nido_core::event::Event;
use nido_core::state::ClipMode;
use nido_ui::{PlatformRequest, Response, Ui};
use std::path::PathBuf;

#[derive(Default)]
pub struct Clip {
    /// El último `serial` visto (publicado o recibido de afuera).
    seen: u64,
}

impl Clip {
    /// Otra app cambió el portapapeles: el evento que se aplica al estado.
    pub fn external(&mut self, paths: Vec<PathBuf>, cut: bool) -> Option<Event> {
        Some(Event::ClipboardExternal { paths, cut })
    }
}

impl Module for Clip {
    fn name(&self) -> &'static str {
        "clip"
    }

    fn sync(&mut self, _ui: &mut Ui, hx: &mut Hx) -> Response {
        let c = &hx.state.clipboard;
        if c.serial != self.seen {
            self.seen = c.serial;
            if !c.external {
                hx.plat.set_clipboard(c.paths.clone(), c.mode == ClipMode::Cut, c.text.clone());
            }
        }
        Response::default()
    }

    fn request(&mut self, req: PlatformRequest, _ui: &mut Ui, hx: &mut Hx) -> Option<PlatformRequest> {
        match req {
            PlatformRequest::SetClipboardText { text, primary } => {
                if primary {
                    hx.plat.set_primary_selection(Some(text));
                } else {
                    hx.plat.set_clipboard(vec![], false, Some(text));
                }
                None
            }
            PlatformRequest::RequestPaste { primary } => {
                hx.plat.request_paste(hx.surface, primary);
                None
            }
            other => Some(other),
        }
    }
}
