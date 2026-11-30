//! La plataforma vista desde la app: un trait con lo que el binario le pide a `nido-wl`.
//!
//! Existe para poder correr la app entera **sin compositor** (tests, `nido shot`): [`WlPlat`]
//! envuelve [`nido_wl::Platform`] y [`NullPlat`] solo anota lo que se pidió.

use nido_core::geom::{Rect, Size};
use nido_core::ids::{SurfaceId, WindowId};
use nido_core::image::SharedImage;
use nido_core::input::DndAction;
use nido_ui::PopupPlacement;
use std::collections::HashMap;
use std::path::PathBuf;

pub use nido_wl::{Paint, Presented, WindowOptions};

/// Lo que la app necesita de la plataforma. Ningún método bloquea.
pub trait Plat {
    /// `false` si no hay compositor (tests, `shot`): la app pinta igual pero no presenta.
    fn is_real(&self) -> bool;
    fn open_window(&mut self, id: WindowId, opts: WindowOptions) -> Result<(), String>;
    fn close_window(&mut self, id: WindowId);
    /// Tamaño físico del buffer y escala de una superficie. `(0, 0, _)` si todavía no se
    /// configuró.
    fn buffer_size(&self, s: SurfaceId) -> (u32, u32, f32);
    /// Presenta un cuadro (ARGB8888 premultiplicado) y pide el próximo `Frame` si `more`.
    fn present(&mut self, s: SurfaceId, pixels: &[u8], damage: &[(i32, i32, i32, i32)], more: bool);
    /// Presenta pintando **directo** en el buffer de la plataforma (W4-3: una sola copia del
    /// cuadro). `paint` recibe sus bytes (ARGB8888 premultiplicado, del tamaño de
    /// [`Plat::buffer_size`], ya con el cuadro anterior), pinta lo dañado y devuelve ese daño;
    /// `None` si no pudo. Sin compositor no hay buffer: [`Presented::Busy`].
    fn present_with(&mut self, _s: SurfaceId, _more: bool, _paint: &mut Paint<'_>) -> Presented {
        Presented::Busy
    }
    /// La superficie quedó quieta: la plataforma puede soltar los buffers de repuesto.
    fn release_spare(&mut self, _s: SurfaceId) {}
    fn request_frame(&mut self, s: SurfaceId);
    /// Abre un popup. Con `parent`, `anchor` es relativo a ese popup (RFC 0003).
    fn open_popup(
        &mut self,
        window: WindowId,
        key: u32,
        parent: Option<u32>,
        anchor: Rect,
        size: Size,
        placement: PopupPlacement,
    ) -> Result<SurfaceId, String>;
    fn close_popup(&mut self, s: SurfaceId);
    fn set_cursor(&mut self, s: SurfaceId, shape: &str);
    fn set_title(&mut self, id: WindowId, title: &str);
    fn start_drag(&mut self, id: WindowId, paths: Vec<PathBuf>, icon: Option<SharedImage>);
    fn dnd_feedback(&mut self, accept: Option<String>, action: DndAction);
    /// Portapapeles del sistema: archivos (`cut` = cortar) y/o texto.
    fn set_clipboard(&mut self, paths: Vec<PathBuf>, cut: bool, text: Option<String>);
    fn set_primary_selection(&mut self, text: Option<String>);
    /// Pide el texto del portapapeles; llega después como `UiEvent::Paste` a `s`.
    fn request_paste(&mut self, s: SurfaceId, primary: bool);
    fn activation_token(&mut self, id: WindowId) -> Option<String>;
    fn text_input(&mut self, s: SurfaceId, active: bool, cursor: Rect);
    /// Despertar a la ventana dentro de `ms` (llega `WlEvent::Wake`).
    fn wake_in(&mut self, id: WindowId, ms: u32);
    /// Lo que se le pidió hasta ahora (solo [`NullPlat`] lo anota; para tests).
    fn calls(&self) -> &[Call] {
        &[]
    }
}

/// La plataforma de verdad.
pub struct WlPlat(pub nido_wl::Platform);

impl Plat for WlPlat {
    fn is_real(&self) -> bool {
        true
    }
    fn open_window(&mut self, id: WindowId, opts: WindowOptions) -> Result<(), String> {
        self.0.open_window(id, opts)
    }
    fn close_window(&mut self, id: WindowId) {
        self.0.close_window(id)
    }
    fn buffer_size(&self, s: SurfaceId) -> (u32, u32, f32) {
        self.0.buffer_size(s)
    }
    fn present(&mut self, s: SurfaceId, pixels: &[u8], damage: &[(i32, i32, i32, i32)], more: bool) {
        self.0.present(s, pixels, damage, more)
    }
    fn present_with(&mut self, s: SurfaceId, more: bool, paint: &mut Paint<'_>) -> Presented {
        self.0.present_with(s, more, paint)
    }
    fn release_spare(&mut self, s: SurfaceId) {
        self.0.release_spare(s)
    }
    fn request_frame(&mut self, s: SurfaceId) {
        self.0.request_frame(s)
    }
    fn open_popup(
        &mut self,
        window: WindowId,
        key: u32,
        parent: Option<u32>,
        anchor: Rect,
        size: Size,
        placement: PopupPlacement,
    ) -> Result<SurfaceId, String> {
        let place = match placement {
            PopupPlacement::Below => nido_wl::PopupPlace::Below,
            PopupPlacement::Right => nido_wl::PopupPlace::Right,
        };
        self.0.open_popup_in(window, key, parent, anchor, size, place)
    }
    fn close_popup(&mut self, s: SurfaceId) {
        self.0.close_popup(s)
    }
    fn set_cursor(&mut self, s: SurfaceId, shape: &str) {
        self.0.set_cursor(s, shape)
    }
    fn set_title(&mut self, id: WindowId, title: &str) {
        self.0.set_title(id, title)
    }
    fn start_drag(&mut self, id: WindowId, paths: Vec<PathBuf>, icon: Option<SharedImage>) {
        self.0.start_drag(id, paths, icon)
    }
    fn dnd_feedback(&mut self, accept: Option<String>, action: DndAction) {
        self.0.dnd_feedback(accept, action)
    }
    fn set_clipboard(&mut self, paths: Vec<PathBuf>, cut: bool, text: Option<String>) {
        self.0.set_clipboard(paths, cut, text)
    }
    fn set_primary_selection(&mut self, text: Option<String>) {
        self.0.set_primary_selection(text)
    }
    fn request_paste(&mut self, s: SurfaceId, primary: bool) {
        self.0.request_paste(s, primary)
    }
    fn activation_token(&mut self, id: WindowId) -> Option<String> {
        self.0.activation_token(id)
    }
    fn text_input(&mut self, s: SurfaceId, active: bool, cursor: Rect) {
        self.0.text_input(s, active, cursor)
    }
    fn wake_in(&mut self, id: WindowId, ms: u32) {
        self.0.wake_in(id, ms)
    }
}

/// Una llamada a la plataforma, tal como la anota [`NullPlat`].
#[derive(Clone, Debug, PartialEq)]
pub enum Call {
    OpenWindow(WindowId),
    CloseWindow(WindowId),
    Present(SurfaceId),
    OpenPopup { window: WindowId, key: u32, parent: Option<u32>, anchor: Rect, size: Size },
    ClosePopup(SurfaceId),
    Cursor(String),
    Title(String),
    StartDrag(Vec<PathBuf>),
    DndFeedback(Option<String>, DndAction),
    Clipboard { paths: Vec<PathBuf>, cut: bool, text: Option<String> },
    Primary(Option<String>),
    RequestPaste(SurfaceId, bool),
    TextInput(bool),
    WakeIn(WindowId, u32),
    RequestFrame(SurfaceId),
}

/// Plataforma sin compositor: las superficies tienen el tamaño que dice la app y cada llamada
/// queda anotada en `calls`.
#[derive(Default)]
pub struct NullPlat {
    pub calls: Vec<Call>,
    /// Tamaño lógico y escala de cada superficie abierta.
    pub sizes: HashMap<SurfaceId, (Size, f32)>,
    /// Escala para lo que se abra (por defecto 1).
    pub scale: f32,
    /// Hacerse pasar por un compositor (`is_real`): los `WakeIn` y los cuadros pedidos quedan
    /// anotados en vez de simularse con `App::fire_wakes`.
    pub real: bool,
}

impl NullPlat {
    pub fn new(scale: f32) -> Self {
        NullPlat { calls: vec![], sizes: HashMap::new(), scale: if scale > 0.0 { scale } else { 1.0 }, real: false }
    }
}

impl Plat for NullPlat {
    fn is_real(&self) -> bool {
        self.real
    }
    fn open_window(&mut self, id: WindowId, opts: WindowOptions) -> Result<(), String> {
        self.sizes.insert(SurfaceId::Window(id), (opts.size, self.scale));
        self.calls.push(Call::OpenWindow(id));
        Ok(())
    }
    fn close_window(&mut self, id: WindowId) {
        self.sizes.retain(|s, _| s.window() != id);
        self.calls.push(Call::CloseWindow(id));
    }
    fn buffer_size(&self, s: SurfaceId) -> (u32, u32, f32) {
        match self.sizes.get(&s) {
            Some((sz, sc)) => ((sz.w * sc).round() as u32, (sz.h * sc).round() as u32, *sc),
            None => (0, 0, self.scale),
        }
    }
    fn present(&mut self, s: SurfaceId, _: &[u8], _: &[(i32, i32, i32, i32)], _: bool) {
        self.calls.push(Call::Present(s));
    }
    fn request_frame(&mut self, s: SurfaceId) {
        self.calls.push(Call::RequestFrame(s));
    }
    fn open_popup(
        &mut self,
        window: WindowId,
        key: u32,
        parent: Option<u32>,
        anchor: Rect,
        size: Size,
        _: PopupPlacement,
    ) -> Result<SurfaceId, String> {
        let sid = SurfaceId::Popup { window, key };
        self.sizes.insert(sid, (size, self.scale));
        self.calls.push(Call::OpenPopup { window, key, parent, anchor, size });
        Ok(sid)
    }
    fn close_popup(&mut self, s: SurfaceId) {
        self.sizes.remove(&s);
        self.calls.push(Call::ClosePopup(s));
    }
    fn set_cursor(&mut self, _: SurfaceId, shape: &str) {
        self.calls.push(Call::Cursor(shape.into()));
    }
    fn set_title(&mut self, _: WindowId, title: &str) {
        self.calls.push(Call::Title(title.into()));
    }
    fn start_drag(&mut self, _: WindowId, paths: Vec<PathBuf>, _: Option<SharedImage>) {
        self.calls.push(Call::StartDrag(paths));
    }
    fn dnd_feedback(&mut self, accept: Option<String>, action: DndAction) {
        self.calls.push(Call::DndFeedback(accept, action));
    }
    fn set_clipboard(&mut self, paths: Vec<PathBuf>, cut: bool, text: Option<String>) {
        self.calls.push(Call::Clipboard { paths, cut, text });
    }
    fn set_primary_selection(&mut self, text: Option<String>) {
        self.calls.push(Call::Primary(text));
    }
    fn request_paste(&mut self, s: SurfaceId, primary: bool) {
        self.calls.push(Call::RequestPaste(s, primary));
    }
    fn activation_token(&mut self, _: WindowId) -> Option<String> {
        None
    }
    fn text_input(&mut self, _: SurfaceId, active: bool, _: Rect) {
        self.calls.push(Call::TextInput(active));
    }
    fn wake_in(&mut self, id: WindowId, ms: u32) {
        self.calls.push(Call::WakeIn(id, ms));
    }
    fn calls(&self) -> &[Call] {
        &self.calls
    }
}
