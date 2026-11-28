//! # nido-wl
//!
//! La ventana Wayland, con `smithay-client-toolkit` 0.21 y `calloop`. Es el **único** crate que
//! toca Wayland. Traduce todo a [`UiEvent`](nido_core::input::UiEvent) y no sabe nada de
//! widgets ni de estado.
//!
//! Protocolos: `xdg-shell` (ventanas y `xdg_popup` para menús), `xdg-decoration` (pedir
//! decoración del servidor; si no hay, nido dibuja la suya), `xdg-dialog` (modo diálogo),
//! `xdg-foreign` (ponerse encima de la app que pidió el diálogo), `fractional-scale-v1` +
//! `viewporter` (nitidez a 1.25×, 1.5×…), `cursor-shape-v1`, `xdg-activation-v1`,
//! `wl_data_device` (arrastrar y soltar en los dos sentidos, portapapeles), `primary-selection`,
//! `text-input-v3` (IME, con preedición).
//!
//! Teclado: `xkbcommon` para el texto real y una tabla keycode → [`KeyName`] de distribución
//! US para los atajos (ver `nido_core::input`), incluido el teclado numérico (`kp_*`).
//!
//! Arrastrar y soltar hacia nido: en cada `DndMotion` la UI contesta con
//! `PlatformRequest::DndFeedback` y el binario llama a [`Platform::dnd_feedback`]
//! (`wl_data_offer.accept` + `set_actions`). Al soltar, este crate lee `text/uri-list` (y si no
//! hay URIs, el primer MIME de imagen ofrecido) y entrega `UiEvent::DndDrop` con `paths`,
//! `uris` y `data` ya separados.
//!
//! Cero CPU en reposo: sin timers salvo los que pide la UI con `PlatformRequest::WakeIn`;
//! la repetición de teclas usa el timer de calloop solo mientras hay una tecla apretada.
//!
//! **Ola 0:** firmas congeladas. W1-7 implementa.
//!
//! [`KeyName`]: nido_core::input::KeyName

use nido_core::geom::{Rect, Size};
use nido_core::ids::{SurfaceId, WindowId};
use nido_core::image::SharedImage;
use nido_core::input::{DndAction, UiEvent};
use std::path::PathBuf;

/// Lo que la plataforma le avisa al binario.
#[derive(Clone, Debug, PartialEq)]
pub enum WlEvent {
    /// Entrada para una superficie (la ventana o uno de sus popups).
    Input { surface: SurfaceId, ev: UiEvent },
    /// El compositor está listo para otro cuadro de esta superficie.
    Frame(SurfaceId),
    /// El usuario cerró la ventana.
    CloseRequested(WindowId),
    /// El compositor cerró un popup (clic afuera).
    PopupClosed(SurfaceId),
    /// Otra app puso o quitó archivos en el portapapeles. El binario lo convierte en
    /// `Event::ClipboardExternal` y lo aplica al estado. No llega por cambios hechos por nido.
    ClipboardFiles { paths: Vec<PathBuf>, cut: bool },
    /// Venció un `wake_in`.
    Wake(WindowId),
}

/// Cómo se abre una ventana.
#[derive(Clone, Debug, PartialEq)]
pub struct WindowOptions {
    pub title: String,
    pub app_id: String,
    pub size: Size,
    /// Para el modo diálogo: ponerse encima de esta ventana (handle de `xdg-foreign`).
    pub parent_handle: Option<String>,
    pub modal: bool,
}

/// La conexión con el compositor. Una por proceso.
pub struct Platform {
    _private: (),
}

impl Platform {
    /// Conecta y registra la fuente de Wayland en el bucle de calloop. `on_event` corre en el
    /// hilo de la UI dentro del bucle, con acceso al estado de la app (`D`).
    pub fn connect<D: 'static>(
        _handle: &calloop_handle::LoopHandle<'static, D>,
        _on_event: impl FnMut(WlEvent, &mut D) + 'static,
    ) -> Result<Platform, String> {
        todo!("W1-7")
    }

    pub fn open_window(&mut self, _id: WindowId, _opts: WindowOptions) -> Result<(), String> {
        todo!("W1-7")
    }

    pub fn close_window(&mut self, _id: WindowId) {
        todo!("W1-7")
    }

    /// Tamaño físico del buffer y escala actual de una superficie.
    pub fn buffer_size(&self, _s: SurfaceId) -> (u32, u32, f32) {
        todo!("W1-7")
    }

    /// Copia `pixels` (ARGB8888 premultiplicado) a un buffer shm libre, reporta el daño
    /// físico y hace commit. Pide el próximo `Frame` si `more` es true.
    pub fn present(&mut self, _s: SurfaceId, _pixels: &[u8], _damage: &[(i32, i32, i32, i32)], _more: bool) {
        todo!("W1-7")
    }

    /// Pide un `Frame` para cuando el compositor esté listo.
    pub fn request_frame(&mut self, _s: SurfaceId) {
        todo!("W1-7")
    }

    /// Abre un `xdg_popup` anclado a `anchor` (lógico, en la ventana) con un tamaño lógico.
    /// Devuelve `SurfaceId::Popup { window, key }`.
    pub fn open_popup(
        &mut self,
        _window: WindowId,
        _key: u32,
        _anchor: Rect,
        _size: Size,
    ) -> Result<SurfaceId, String> {
        todo!("W1-7")
    }

    pub fn close_popup(&mut self, _popup: SurfaceId) {
        todo!("W1-7")
    }

    /// `default`, `pointer`, `text`, `grab`, `grabbing`, `col-resize`, `wait`, `copy`, `move`…
    pub fn set_cursor(&mut self, _s: SurfaceId, _shape: &str) {
        todo!("W1-7")
    }

    pub fn set_title(&mut self, _id: WindowId, _title: &str) {
        todo!("W1-7")
    }

    /// Empieza un arrastre con `text/uri-list` (y `x-special/gnome-copied-files`), con el
    /// serial del último botón apretado. Al terminar llega `UiEvent::DragFinished`.
    pub fn start_drag(&mut self, _id: WindowId, _paths: Vec<PathBuf>, _icon: Option<SharedImage>) {
        todo!("W1-7")
    }

    /// Respuesta a un `DndMotion`: qué MIME se acepta (o ninguno) y con qué acción.
    pub fn dnd_feedback(&mut self, _accept: Option<String>, _action: DndAction) {
        todo!("W1-7")
    }

    /// Publica el portapapeles de nido en el sistema, compatible con Dolphin y Nautilus
    /// (`text/uri-list`, `x-special/gnome-copied-files`, `application/x-kde-cutselection`,
    /// y `text/plain` con las rutas o con `text`). El binario lo llama cuando cambia
    /// `State::clipboard.serial` y `!external`.
    pub fn set_clipboard(&mut self, _paths: Vec<PathBuf>, _cut: bool, _text: Option<String>) {
        todo!("W1-7")
    }

    /// Un token de `xdg-activation` para pasarle a la app que se va a abrir.
    pub fn activation_token(&mut self, _id: WindowId) -> Option<String> {
        todo!("W1-7")
    }

    /// Activa o desactiva el método de entrada para un campo de texto.
    pub fn text_input(&mut self, _s: SurfaceId, _active: bool, _cursor: Rect) {
        todo!("W1-7")
    }

    /// Despierta con `WlEvent::Wake` dentro de `ms`.
    pub fn wake_in(&mut self, _id: WindowId, _ms: u32) {
        todo!("W1-7")
    }
}

/// Reexporta `calloop` para que el binario y este crate usen la misma versión.
pub mod calloop_handle {
    pub use calloop::LoopHandle;
}
