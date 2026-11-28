//! # nido-portal
//!
//! nido como diálogo de archivos de todas las apps y como "mostrar en carpeta":
//!
//! - `org.freedesktop.impl.portal.FileChooser` (`OpenFile`, `SaveFile`, `SaveFiles`) para
//!   `xdg-desktop-portal`: Firefox, Chromium, Telegram, apps GTK y Qt.
//! - `org.freedesktop.FileManager1` (`ShowFolders`, `ShowItems`, `ShowItemProperties`).
//!
//! Corre con `nido --portal` (activado por D-Bus). **Cada pedido abre su propia ventana** con
//! `Window::pick` lleno ([`Pick`](nido_core::state::Pick)), y se responde cuando `pick.done` se
//! llena. Dos apps pidiendo a la vez = dos ventanas. `SaveFiles` usa `PickMode::Dir` con
//! `Pick::files`. Usa `zbus` sin tokio.
//!
//! Seguridad: solo devuelve las rutas que el usuario eligió; el `parent_window` se usa con
//! `xdg-foreign` para ponerse encima de la app que pidió, nunca para leer nada de ella.
//!
//! **Ola 0:** firmas congeladas. W2-8 implementa.

use nido_core::state::{Pick, PickResult};
use std::path::PathBuf;

/// Lo que llega del portal o de FileManager1 y el binario tiene que atender en el hilo de la UI.
#[derive(Debug)]
pub enum Request {
    /// Abrir una ventana de selección. Responder con `reply.send(..)`.
    Pick {
        pick: Pick,
        folder: Option<PathBuf>,
        parent_window: Option<String>,
        reply: Reply,
    },
    /// Abrir una ventana en estas carpetas.
    ShowFolders(Vec<PathBuf>),
    /// Abrir las carpetas que contienen estos archivos y seleccionarlos.
    ShowItems(Vec<PathBuf>),
    ShowProperties(Vec<PathBuf>),
}

/// Para responder un pedido `Pick`. Si se suelta sin responder, se responde `Cancelled`.
#[derive(Debug)]
pub struct Reply {
    _private: (),
}

impl Reply {
    pub fn send(self, _r: PickResult) {
        todo!("W2-8")
    }
}

/// El servidor D-Bus. Corre en su hilo y entrega `Request`s por `on_request` (que debe
/// despertar al bucle principal, p. ej. con un `calloop::channel`).
pub struct Server {
    _private: (),
}

impl Server {
    pub fn start(_on_request: impl Fn(Request) + Send + Sync + 'static) -> Result<Server, String> {
        todo!("W2-8")
    }
}
