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
//! Lo que falta o depende del compositor (sin pánico: se registra con `log` y sigue): leer la
//! selección primaria, `delete_surrounding_text` de text-input-v3 y el texto alrededor del
//! cursor.
//!
//! [`KeyName`]: nido_core::input::KeyName

mod activation;
pub mod buffer;
mod click;
pub mod keys;
mod pipe;
mod state;
pub mod uri;

pub use click::{ClickCounter, DOUBLE_CLICK_DIST, DOUBLE_CLICK_MS};

use calloop::timer::{TimeoutAction, Timer};
use calloop_wayland_source::WaylandSource;
use nido_core::geom::{Rect, Size};
use nido_core::i18n::{fill, tr};
use nido_core::ids::{SurfaceId, WindowId};
use nido_core::image::SharedImage;
use nido_core::input::{DndAction, UiEvent};
use smithay_client_toolkit::reexports::client::Connection;
use smithay_client_toolkit::reexports::client::globals::registry_queue_init;
use state::{Internal, Loop, TimerKind, WlState};
use std::cell::{OnceCell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::time::Duration;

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
    /// Otra app copió una imagen sin archivo (bytes y extensión: `png`, `jpg`…).
    ClipboardImage { bytes: std::sync::Arc<[u8]>, ext: String },
    /// Venció un `wake_in`.
    Wake(WindowId),
}

/// Lo que pinta un cuadro directo en el buffer de [`Platform::present_with`]: recibe sus bytes y
/// devuelve el daño físico `(x, y, w, h)` que pintó, o `None` si no pudo.
pub type Paint<'a> = dyn FnMut(&mut [u8]) -> Option<Vec<(i32, i32, i32, i32)>> + 'a;

/// Qué pasó con [`Platform::present_with`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Presented {
    /// Se pintó y se hizo commit (o no había daño).
    Done,
    /// No se pintó nada: no hay buffer libre (llega un `Frame` cuando se libere), la superficie
    /// no está configurada o cambió de tamaño. El cuadro se reintenta después.
    Busy,
    /// Se presentó, pero el buffer no tenía un cuadro anterior del cual copiar y el daño no lo
    /// cubría entero: hay que repintar todo en el próximo cuadro.
    Repaint,
}

/// Hacia dónde abre un popup respecto de su ancla.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PopupPlace {
    /// Abajo a la derecha del ancla (menú contextual, autocompletado).
    #[default]
    Below,
    /// A la derecha del ancla (submenú); se voltea a la izquierda si no cabe.
    Right,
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
///
/// Al soltarla se cierran sus ventanas y se sacan sus fuentes del bucle de calloop.
pub struct Platform {
    st: Rc<RefCell<WlState>>,
    ping: calloop::ping::Ping,
    lp: Rc<dyn Loop>,
    tokens: Vec<calloop::RegistrationToken>,
}

type Sink<D> = Rc<RefCell<dyn FnMut(WlEvent, &mut D)>>;

/// Ordena un lote de eventos: los `Frame` van al final y una sola vez por superficie, para que
/// la app dibuje **después** de enterarse del `Resize`/`Scale` del mismo lote (y no dos veces).
pub(crate) fn order_batch(evs: Vec<WlEvent>) -> Vec<WlEvent> {
    let mut frames: Vec<SurfaceId> = Vec::new();
    let mut out = Vec::with_capacity(evs.len());
    for e in evs {
        match e {
            WlEvent::Frame(s) => {
                if !frames.contains(&s) {
                    frames.push(s);
                }
            }
            o => out.push(o),
        }
    }
    out.extend(frames.into_iter().map(WlEvent::Frame));
    out
}

/// Pasa a la app los eventos pendientes, sin tener prestado el estado de Wayland.
fn drain<D>(st: &Rc<RefCell<WlState>>, sink: &Sink<D>, d: &mut D) {
    loop {
        let evs = std::mem::take(&mut st.borrow_mut().out);
        if evs.is_empty() {
            return;
        }
        let mut f = sink.borrow_mut();
        for e in order_batch(evs) {
            (f)(e, d);
        }
    }
}

/// Timers en el bucle de la app (que es de tipo `D`), vistos desde el estado no genérico.
struct LoopImpl<D: 'static> {
    handle: calloop::LoopHandle<'static, D>,
    st: OnceCell<Weak<RefCell<WlState>>>,
    sink: Sink<D>,
}

impl<D: 'static> Loop for LoopImpl<D> {
    fn timer(&self, after: Duration, kind: TimerKind) -> Option<calloop::RegistrationToken> {
        let st = self.st.get()?.clone();
        let sink = self.sink.clone();
        let r = self.handle.insert_source(Timer::from_duration(after), move |_, _, d| {
            let Some(st) = st.upgrade() else { return TimeoutAction::Drop };
            let next = st.borrow_mut().on_timer(kind);
            drain(&st, &sink, d);
            match next {
                Some(gap) => TimeoutAction::ToDuration(gap),
                None => TimeoutAction::Drop,
            }
        });
        match r {
            Ok(t) => Some(t),
            Err(e) => {
                log::warn!("no se pudo crear un timer: {}", e.error);
                None
            }
        }
    }

    fn remove(&self, token: calloop::RegistrationToken) {
        self.handle.remove(token);
    }
}

impl Platform {
    /// Conecta y registra la fuente de Wayland en el bucle de calloop. `on_event` corre en el
    /// hilo de la UI dentro del bucle, con acceso al estado de la app (`D`).
    pub fn connect<D: 'static>(
        handle: &calloop_handle::LoopHandle<'static, D>,
        on_event: impl FnMut(WlEvent, &mut D) + 'static,
    ) -> Result<Platform, String> {
        let conn = Connection::connect_to_env()
            .map_err(|e| fill(tr("no Wayland compositor: {e}"), &[("e", &e.to_string())]))?;
        let (globals, mut queue) = registry_queue_init::<WlState>(&conn)
            .map_err(|e| fill(tr("couldn't read the Wayland registry: {e}"), &[("e", &e.to_string())]))?;
        let qh = queue.handle();
        let (tx, rx) = calloop::channel::channel::<Internal>();
        let mut state = WlState::new(conn.clone(), globals, qh, tx)?;
        // Una ida y vuelta para conocer el asiento (teclado, puntero) antes de abrir ventanas.
        queue.roundtrip(&mut state).map_err(|e| format!("Wayland: {e}"))?;
        let sink: Sink<D> = Rc::new(RefCell::new(on_event));
        let lp = Rc::new(LoopImpl { handle: handle.clone(), st: OnceCell::new(), sink: sink.clone() });
        let lp_dyn: Rc<dyn Loop> = lp.clone();
        state.lp = Some(lp_dyn.clone());
        let st = Rc::new(RefCell::new(state));
        let _ = lp.st.set(Rc::downgrade(&st));
        let mut tokens = Vec::new();

        let (st1, sink1, h1) = (st.clone(), sink.clone(), handle.clone());
        let source_token = Rc::new(std::cell::Cell::new(None::<calloop::RegistrationToken>));
        let source_token1 = source_token.clone();
        let t = handle
            .insert_source(WaylandSource::new(conn, queue), move |_, queue, d| {
                let r = queue.dispatch_pending(&mut *st1.borrow_mut());
                if let Err(e) = &r {
                    st1.borrow_mut().connection_lost(&e.to_string());
                    // Sin conexión el fd queda siempre listo: se saca la fuente para no girar.
                    if let Some(t) = source_token1.take() {
                        h1.remove(t);
                    }
                }
                drain(&st1, &sink1, d);
                Ok(r.unwrap_or(0))
            })
            .map_err(|e| {
                fill(tr("couldn't register Wayland in the event loop: {e}"), &[("e", &e.error.to_string())])
            })?;
        source_token.set(Some(t));
        tokens.push(t);

        let (st2, sink2) = (st.clone(), sink.clone());
        let t = handle
            .insert_source(rx, move |ev, _, d| {
                if let calloop::channel::Event::Msg(m) = ev {
                    st2.borrow_mut().on_internal(m);
                    drain(&st2, &sink2, d);
                }
            })
            .map_err(|e| fill(tr("couldn't register the internal channel: {e}"), &[("e", &e.error.to_string())]))?;
        tokens.push(t);

        let (ping, ping_src) = calloop::ping::make_ping().map_err(|e| format!("calloop ping: {e}"))?;
        let (st3, sink3) = (st.clone(), sink);
        let t = handle
            .insert_source(ping_src, move |_, _, d| drain(&st3, &sink3, d))
            .map_err(|e| fill(tr("couldn't register the internal wakeup: {e}"), &[("e", &e.error.to_string())]))?;
        tokens.push(t);

        Ok(Platform { st, ping, lp: lp_dyn, tokens })
    }

    /// Si un método dejó eventos (por ejemplo un error), que lleguen en la próxima vuelta.
    fn kick(&self) {
        if !self.st.borrow().out.is_empty() {
            self.ping.ping();
        }
    }

    pub fn open_window(&mut self, id: WindowId, opts: WindowOptions) -> Result<(), String> {
        let r = self.st.borrow_mut().open_window(id, opts);
        self.flush();
        r
    }

    pub fn close_window(&mut self, id: WindowId) {
        self.st.borrow_mut().close_window(id);
        self.flush();
    }

    /// Tamaño físico del buffer y escala actual de una superficie.
    pub fn buffer_size(&self, s: SurfaceId) -> (u32, u32, f32) {
        self.st.borrow().buffer_size(s)
    }

    /// Copia `pixels` (ARGB8888 premultiplicado) a un buffer shm libre, reporta el daño
    /// físico y hace commit. Pide el próximo `Frame` si `more` es true.
    pub fn present(&mut self, s: SurfaceId, pixels: &[u8], damage: &[(i32, i32, i32, i32)], more: bool) {
        self.st.borrow_mut().present(s, pixels, damage, more);
        self.flush();
        self.kick();
    }

    /// Presenta pintando **directo** en un buffer shm libre, sin copia privada del cuadro (W4-3).
    ///
    /// `paint` recibe los bytes del buffer (ARGB8888 premultiplicado, `ancho × alto × 4` del
    /// [`Platform::buffer_size`] actual, sin relleno) ya al día con el cuadro anterior, pinta
    /// encima solo lo dañado y devuelve ese daño físico `(x, y, w, h)`; `None` si no pudo (por
    /// ejemplo, el tamaño cambió: llega otro `Frame`). Pide el próximo `Frame` si `more`.
    pub fn present_with(&mut self, s: SurfaceId, more: bool, paint: &mut Paint<'_>) -> Presented {
        let r = self.st.borrow_mut().present_with(s, more, paint);
        self.flush();
        self.kick();
        r
    }

    /// La superficie quedó quieta (no espera `Frame` y no hay nada que pintar): los buffers
    /// que no son el último presentado devuelven su memoria. Barato si ya estaban sueltos.
    pub fn release_spare(&mut self, s: SurfaceId) {
        self.st.borrow_mut().release_spare(s);
    }

    /// Pide un `Frame` para cuando el compositor esté listo.
    pub fn request_frame(&mut self, s: SurfaceId) {
        self.st.borrow_mut().request_frame(s);
        self.flush();
    }

    /// Abre un `xdg_popup` anclado a `anchor` (lógico, en la ventana) con un tamaño lógico.
    /// Devuelve `SurfaceId::Popup { window, key }`.
    pub fn open_popup(&mut self, window: WindowId, key: u32, anchor: Rect, size: Size) -> Result<SurfaceId, String> {
        self.open_popup_in(window, key, None, anchor, size, PopupPlace::Below)
    }

    /// Como [`Platform::open_popup`], con padre y colocación (RFC 0003). Con `parent = Some(k)`
    /// el popup es hijo del popup `k` de la misma ventana (submenú: así el compositor no cierra
    /// el primero al abrir el segundo con grab) y `anchor` es relativo a ese popup.
    pub fn open_popup_in(
        &mut self,
        window: WindowId,
        key: u32,
        parent: Option<u32>,
        anchor: Rect,
        size: Size,
        place: PopupPlace,
    ) -> Result<SurfaceId, String> {
        let r = self.st.borrow_mut().open_popup(window, key, parent, anchor, size, place);
        self.flush();
        r
    }

    /// Pide el texto del portapapeles (`primary`: la selección primaria). Llega como
    /// `WlEvent::Input { surface, ev: UiEvent::Paste { .. } }`, sin bloquear (RFC 0003).
    pub fn request_paste(&mut self, surface: SurfaceId, primary: bool) {
        self.st.borrow_mut().request_paste(surface, primary);
        self.flush();
        self.kick();
    }

    pub fn close_popup(&mut self, popup: SurfaceId) {
        self.st.borrow_mut().close_popup(popup);
        self.flush();
    }

    /// `default`, `pointer`, `text`, `grab`, `grabbing`, `col-resize`, `wait`, `copy`, `move`…
    pub fn set_cursor(&mut self, s: SurfaceId, shape: &str) {
        self.st.borrow_mut().set_cursor(s, shape);
        self.flush();
    }

    pub fn set_title(&mut self, id: WindowId, title: &str) {
        self.st.borrow_mut().set_title(id, title);
        self.flush();
    }

    /// Empieza un arrastre con `text/uri-list` (y `x-special/gnome-copied-files`), con el
    /// serial del último botón apretado. Al terminar llega `UiEvent::DragFinished`.
    pub fn start_drag(&mut self, id: WindowId, paths: Vec<PathBuf>, icon: Option<SharedImage>) {
        self.st.borrow_mut().start_drag(id, paths, icon);
        self.flush();
        self.kick();
    }

    /// Respuesta a un `DndMotion`: qué MIME se acepta (o ninguno) y con qué acción.
    pub fn dnd_feedback(&mut self, accept: Option<String>, action: DndAction) {
        self.st.borrow_mut().dnd_feedback(accept, action);
        self.flush();
    }

    /// Publica el portapapeles de nido en el sistema, compatible con Dolphin y Nautilus
    /// (`text/uri-list`, `x-special/gnome-copied-files`, `application/x-kde-cutselection`,
    /// y `text/plain` con las rutas o con `text`). El binario lo llama cuando cambia
    /// `State::clipboard.serial` y `!external`.
    pub fn set_clipboard(&mut self, paths: Vec<PathBuf>, cut: bool, text: Option<String>) {
        self.st.borrow_mut().set_clipboard(paths, cut, text);
        self.flush();
    }

    /// Publica `text` en la selección primaria (lo que pega el botón del medio), o la quita
    /// con `None`. No hace nada si el compositor no tiene `primary-selection`.
    pub fn set_primary_selection(&mut self, text: Option<String>) {
        self.st.borrow_mut().set_primary(text);
        self.flush();
    }

    /// Un token de `xdg-activation` para pasarle a la app que se va a abrir.
    pub fn activation_token(&mut self, id: WindowId) -> Option<String> {
        self.st.borrow_mut().activation_token(id)
    }

    /// Activa o desactiva el método de entrada para un campo de texto.
    pub fn text_input(&mut self, s: SurfaceId, active: bool, cursor: Rect) {
        self.st.borrow_mut().text_input(s, active, cursor);
        self.flush();
    }

    /// Despierta con `WlEvent::Wake` dentro de `ms`.
    pub fn wake_in(&mut self, id: WindowId, ms: u32) {
        self.st.borrow_mut().wake_in(id, ms);
    }

    fn flush(&self) {
        if let Err(e) = self.st.borrow().conn.flush() {
            log::debug!("flush de Wayland: {e}");
        }
    }
}

impl Drop for Platform {
    fn drop(&mut self) {
        if let Ok(mut st) = self.st.try_borrow_mut() {
            st.close_all();
            let wakes: Vec<_> = st.take_timers();
            drop(st);
            for t in wakes {
                self.lp.remove(t);
            }
        }
        self.flush();
        for t in self.tokens.drain(..) {
            self.lp.remove(t);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nido_core::geom::Size;

    #[test]
    fn los_cuadros_van_al_final_y_sin_repetir() {
        let w = SurfaceId::Window(WindowId(1));
        let p = SurfaceId::Popup { window: WindowId(1), key: 2 };
        let resize = WlEvent::Input { surface: w, ev: UiEvent::Resize(Size::new(10.0, 10.0)) };
        let scale = WlEvent::Input { surface: w, ev: UiEvent::Scale(1.25) };
        let got =
            order_batch(vec![scale.clone(), WlEvent::Frame(w), WlEvent::Frame(p), resize.clone(), WlEvent::Frame(w)]);
        assert_eq!(got, vec![scale, resize, WlEvent::Frame(w), WlEvent::Frame(p)]);
    }
}

/// Reexporta `calloop` para que el binario y este crate usen la misma versión.
pub mod calloop_handle {
    pub use calloop::LoopHandle;
}
