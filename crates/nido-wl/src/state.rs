//! El estado de Wayland: implementa los handlers de SCTK y traduce todo a [`WlEvent`].
//!
//! No es genérico sobre el estado de la app: los handlers dejan los eventos en `out` y la capa
//! de `lib.rs` (la única genérica) se los pasa a `on_event` cuando ya no hay nada prestado. Así
//! `on_event` puede llamar a cualquier método de [`Platform`](crate::Platform) sin conflictos.

use crate::WlEvent;
use crate::activation::Activator;
use crate::buffer::{self, R, SCALE_ONE, Stale};
use crate::keys;
use crate::pipe;
use crate::uri::{self, Payload};
use crate::{Paint, Presented};
use nido_core::geom::{Point, Rect, Size};
use nido_core::i18n::{fill, tr};
use nido_core::ids::{SurfaceId, WindowId};
use nido_core::image::SharedImage;
use nido_core::input::{Button, DndAction, Mods, PointerKind, UiEvent};
use smithay_client_toolkit as sctk;
use std::collections::HashMap;
use std::io;
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use calloop::RegistrationToken;
use sctk::compositor::{CompositorHandler, CompositorState, FrameCallbackData};
use sctk::data_device_manager::data_device::{DataDevice, DataDeviceData, DataDeviceHandler};
use sctk::data_device_manager::data_offer::{DataOfferHandler, DragOffer};
use sctk::data_device_manager::data_source::{CopyPasteSource, DataSourceHandler, DragSource};
use sctk::data_device_manager::{DataDeviceManagerState, WritePipe};
use sctk::dispatch2::Dispatch2;
use sctk::output::{OutputHandler, OutputState};
use sctk::primary_selection::PrimarySelectionManagerState;
use sctk::primary_selection::device::{PrimarySelectionDevice, PrimarySelectionDeviceHandler};
use sctk::primary_selection::selection::{PrimarySelectionSource, PrimarySelectionSourceHandler};
use sctk::reexports::client::globals::GlobalList;
use sctk::reexports::client::protocol::wl_data_device::WlDataDevice;
use sctk::reexports::client::protocol::wl_data_device_manager::DndAction as WlDnd;
use sctk::reexports::client::protocol::wl_data_source::WlDataSource;
use sctk::reexports::client::protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface};
use sctk::reexports::client::{Connection, Proxy, QueueHandle};
use sctk::reexports::protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    wp_fractional_scale_v1::{self, WpFractionalScaleV1},
};
use sctk::reexports::protocols::wp::primary_selection::zv1::client::{
    zwp_primary_selection_device_v1::ZwpPrimarySelectionDeviceV1,
    zwp_primary_selection_source_v1::ZwpPrimarySelectionSourceV1,
};
use sctk::reexports::protocols::wp::text_input::zv3::client::{
    zwp_text_input_manager_v3::ZwpTextInputManagerV3,
    zwp_text_input_v3::{self, ZwpTextInputV3},
};
use sctk::reexports::protocols::wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter};
use sctk::reexports::protocols::xdg::dialog::v1::client::{
    xdg_dialog_v1::XdgDialogV1, xdg_wm_dialog_v1::XdgWmDialogV1,
};
use sctk::reexports::protocols::xdg::foreign::zv2::client::{
    zxdg_imported_v2::ZxdgImportedV2, zxdg_importer_v2::ZxdgImporterV2,
};
use sctk::reexports::protocols::xdg::shell::client::xdg_positioner::{Anchor, ConstraintAdjustment, Gravity};
use sctk::registry::{ProvidesRegistryState, RegistryState};
use sctk::registry_handlers;
use sctk::seat::keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers, RepeatInfo};
use sctk::seat::pointer::{
    BTN_EXTRA, BTN_LEFT, BTN_MIDDLE, BTN_RIGHT, BTN_SIDE, CursorIcon, PointerEvent, PointerEventKind, PointerHandler,
    ThemeSpec, ThemedPointer,
};
use sctk::seat::{Capability, SeatHandler, SeatState};
use sctk::shell::WaylandSurface;
use sctk::shell::xdg::popup::{Popup, PopupConfigure, PopupHandler};
use sctk::shell::xdg::window::{DecorationMode, Window, WindowConfigure, WindowDecorations, WindowHandler};
use sctk::shell::xdg::{XdgPositioner, XdgShell, XdgSurface};
use sctk::shm::slot::{Buffer, SlotPool};
use sctk::shm::{Shm, ShmHandler};

/// Lo que un hilo de lectura le devuelve al bucle.
pub(crate) enum Internal {
    /// Datos de un soltar (el MIME ya se sabe en `dropping`).
    DropData(u64, io::Result<Vec<u8>>),
    /// Contenido del portapapeles de otra app (generación, gnome, uri-list, kde).
    Selection {
        generation: u64,
        gnome: Option<Vec<u8>>,
        uris: Option<Vec<u8>>,
        kde: Option<Vec<u8>>,
        /// Una imagen sin archivos (bytes y extensión).
        image: Option<(Vec<u8>, String)>,
    },
    /// Texto del portapapeles pedido con `request_paste` (RFC 0003).
    Paste { surface: SurfaceId, primary: bool, data: Option<Vec<u8>> },
}

/// Qué timer venció.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TimerKind {
    Repeat,
    Wake(WindowId),
}

/// Acceso al bucle de calloop sin conocer el tipo de estado de la app.
pub(crate) trait Loop {
    fn timer(&self, after: Duration, kind: TimerKind) -> Option<RegistrationToken>;
    fn remove(&self, token: RegistrationToken);
}

// ---------------------------------------------------------------------------------------------
// Datos de usuario propios para los protocolos que SCTK no envuelve.

/// Objetos sin eventos que nos importen (managers, viewports, diálogos).
pub(crate) struct Ud;
/// `wp_fractional_scale_v1` de la superficie con esta clave interna.
pub(crate) struct FracUd(u64);
/// `zwp_text_input_v3` del asiento.
pub(crate) struct TextInputUd;

macro_rules! ignore_events {
    ($($i:ty),*) => {$(
        impl Dispatch2<$i, WlState> for Ud {
            fn event(&self, _: &mut WlState, _: &$i, _: <$i as Proxy>::Event, _: &Connection, _: &QueueHandle<WlState>) {}
        }
    )*};
}
ignore_events!(
    WpFractionalScaleManagerV1,
    WpViewporter,
    WpViewport,
    XdgWmDialogV1,
    XdgDialogV1,
    ZxdgImporterV2,
    ZxdgImportedV2,
    ZwpTextInputManagerV3
);

impl Dispatch2<WpFractionalScaleV1, WlState> for FracUd {
    fn event(
        &self,
        st: &mut WlState,
        _: &WpFractionalScaleV1,
        ev: wp_fractional_scale_v1::Event,
        _: &Connection,
        _: &QueueHandle<WlState>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = ev {
            st.on_scale(self.0, scale, true);
        }
    }
}

impl Dispatch2<ZwpTextInputV3, WlState> for TextInputUd {
    fn event(
        &self,
        st: &mut WlState,
        _: &ZwpTextInputV3,
        ev: zwp_text_input_v3::Event,
        _: &Connection,
        _: &QueueHandle<WlState>,
    ) {
        st.on_text_input(ev);
    }
}

// ---------------------------------------------------------------------------------------------

enum Role {
    Window { window: Window, imported: Option<ZxdgImportedV2>, dialog: Option<XdgDialogV1> },
    Popup(Popup),
}

struct Buf {
    buf: Buffer,
    stale: Stale,
    /// Sus páginas están en memoria (`false` después de [`WlState::release_spare`]).
    resident: bool,
}

/// Una superficie dibujable (ventana o popup).
struct Surf {
    id: SurfaceId,
    key: u64,
    role: Role,
    /// Tamaño lógico.
    logical: (u32, u32),
    /// Escala en 120avos (120 = 1.0).
    scale120: u32,
    viewport: Option<WpViewport>,
    frac: Option<WpFractionalScaleV1>,
    bufs: Vec<Buf>,
    /// Buffers de un tamaño anterior que el compositor todavía mostraba al cambiar de tamaño:
    /// se devuelven sus páginas cuando los suelta (si no, quedarían residentes para siempre).
    retired: Vec<Buf>,
    /// El último buffer presentado (el único al día con todos los cuadros).
    last: Option<usize>,
    /// Reintentos de [`WlState::release_spare`] desde el último cuadro presentado.
    spare_tries: u8,
    buf_size: (u32, u32),
    configured: bool,
    frame_pending: bool,
    cursor: CursorIcon,
    /// Un cuadro que no se pudo presentar porque los buffers estaban ocupados: sus píxeles y su
    /// daño (`None` = todo). Se presenta solo al llegar el próximo cuadro del compositor, para
    /// no perder el daño (la UI no vuelve a dibujar lo que ya dibujó).
    held: Option<(Vec<u8>, Option<Vec<R>>)>,
}

impl Drop for Surf {
    /// Los objetos de protocolo sin envoltorio de SCTK no se destruyen solos: se destruyen antes
    /// que la superficie (los campos se sueltan después de esto).
    fn drop(&mut self) {
        if let Some(v) = self.viewport.take() {
            v.destroy();
        }
        if let Some(f) = self.frac.take() {
            f.destroy();
        }
        if let Role::Window { imported, dialog, .. } = &mut self.role {
            if let Some(d) = dialog.take() {
                d.destroy();
            }
            if let Some(i) = imported.take() {
                i.destroy();
            }
        }
    }
}

impl Surf {
    fn wl(&self) -> &wl_surface::WlSurface {
        match &self.role {
            Role::Window { window, .. } => window.wl_surface(),
            Role::Popup(p) => p.wl_surface(),
        }
    }

    fn scale(&self) -> f32 {
        self.scale120 as f32 / SCALE_ONE as f32
    }

    fn physical(&self) -> (u32, u32) {
        (buffer::physical(self.logical.0, self.scale120), buffer::physical(self.logical.1, self.scale120))
    }
}

struct SeatObjs {
    seat: wl_seat::WlSeat,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<ThemedPointer>,
    data_device: Option<DataDevice>,
    primary_device: Option<PrimarySelectionDevice>,
    text_input: Option<ZwpTextInputV3>,
}

struct Repeat {
    code: u32,
    surface: SurfaceId,
    ev: UiEvent,
    gap: Duration,
    token: Option<RegistrationToken>,
}

struct Dropping {
    serial: u64,
    offer: DragOffer,
    surface: SurfaceId,
    pos: Point,
    mime: String,
    action: DndAction,
}

struct OutDrag {
    window: WindowId,
    source: DragSource,
    payload: Arc<Payload>,
    action: Option<DndAction>,
    icon: Option<(wl_surface::WlSurface, Buffer)>,
}

impl Drop for OutDrag {
    /// La superficie del icono no la destruye nadie más.
    fn drop(&mut self) {
        if let Some((surf, _)) = &self.icon {
            surf.destroy();
        }
    }
}

#[derive(Default)]
struct Ime {
    /// La superficie y el rectángulo del cursor del campo activo.
    want: Option<(SurfaceId, Rect)>,
    entered: Option<wl_surface::WlSurface>,
    enabled: bool,
    pending_preedit: Option<(String, i32)>,
    pending_commit: Option<String>,
    had_preedit: bool,
}

pub(crate) struct WlState {
    pub conn: Connection,
    pub qh: QueueHandle<WlState>,
    registry: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    compositor: CompositorState,
    xdg: XdgShell,
    shm: Shm,
    pool: Option<SlotPool>,
    frac_mgr: Option<WpFractionalScaleManagerV1>,
    viewporter: Option<WpViewporter>,
    dialog_mgr: Option<XdgWmDialogV1>,
    importer: Option<ZxdgImporterV2>,
    ddm: Option<DataDeviceManagerState>,
    psm: Option<PrimarySelectionManagerState>,
    ti_mgr: Option<ZwpTextInputManagerV3>,
    activator: Option<Activator>,
    seat: Option<SeatObjs>,
    surfaces: Vec<Surf>,
    next_key: u64,
    /// Eventos listos para la app.
    pub out: Vec<WlEvent>,
    pub lp: Option<std::rc::Rc<dyn Loop>>,
    tx: calloop::channel::Sender<Internal>,
    pub dead: bool,

    mods: Mods,
    kb_focus: Option<wl_surface::WlSurface>,
    ptr_focus: Option<wl_surface::WlSurface>,
    last_time: u32,
    /// Serial de la última entrada (tecla, botón o foco) para portapapeles y popups.
    last_serial: u32,
    /// Serial del último botón o tecla apretados (`xdg_popup.grab` no acepta el de un foco).
    press_serial: u32,
    /// Serial del último botón apretado (para empezar un arrastre).
    button_serial: u32,
    repeat_info: RepeatInfo,
    repeat: Option<Repeat>,
    /// Texto de la última tecla apretada, para las repeticiones del compositor (wl_keyboard v10).
    last_press: Option<(u32, Option<String>)>,
    wakes: HashMap<WindowId, (Instant, RegistrationToken)>,

    dnd_surface: Option<SurfaceId>,
    dnd_wanted: DndAction,
    dnd_accepted: Option<String>,
    dropping: Option<Dropping>,
    drop_serial: u64,
    drag: Option<OutDrag>,
    clip: Option<(CopyPasteSource, Arc<Payload>)>,
    primary: Option<(PrimarySelectionSource, Arc<Payload>)>,
    selection_gen: u64,
    /// Lo último que se avisó de otra app; `None` después de una selección propia.
    last_external: Option<(Vec<PathBuf>, bool)>,
    marker_mime: String,
    host: Option<String>,
    ime: Ime,
}

/// Escala en 120avos de una superficie nueva antes de que el compositor diga la suya.
const DEFAULT_SCALE: u32 = SCALE_ONE;

fn map_button(b: u32) -> Button {
    match b {
        BTN_LEFT => Button::Left,
        BTN_RIGHT => Button::Right,
        BTN_MIDDLE => Button::Middle,
        BTN_SIDE => Button::Back,
        BTN_EXTRA => Button::Forward,
        o => Button::Other(o),
    }
}

fn wl_to_action(a: WlDnd, wanted: DndAction) -> Option<DndAction> {
    if a.contains(WlDnd::Ask) {
        Some(DndAction::Ask)
    } else if a.contains(WlDnd::Move) {
        Some(DndAction::Move)
    } else if a.contains(WlDnd::Copy) {
        Some(if wanted == DndAction::Link { DndAction::Link } else { DndAction::Copy })
    } else {
        None
    }
}

/// Las acciones que se ofrecen y la preferida, para lo que pide la UI.
pub(crate) fn action_to_wl(a: DndAction) -> (WlDnd, WlDnd) {
    match a {
        DndAction::Copy | DndAction::Link => (WlDnd::Copy, WlDnd::Copy),
        DndAction::Move => (WlDnd::Move | WlDnd::Copy, WlDnd::Move),
        DndAction::Ask => (WlDnd::Ask | WlDnd::Copy | WlDnd::Move, WlDnd::Ask),
    }
}

/// RGBA sin premultiplicar → ARGB8888 de wl_shm (BGRA en memoria, premultiplicado).
pub(crate) fn rgba_to_shm(src: &[u8], dst: &mut [u8]) {
    for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
        let a = s[3] as u16;
        let pm = |c: u8| ((c as u16 * a + 127) / 255) as u8;
        d[0] = pm(s[2]);
        d[1] = pm(s[1]);
        d[2] = pm(s[0]);
        d[3] = s[3];
    }
}

impl WlState {
    pub fn new(
        conn: Connection,
        globals: GlobalList,
        qh: QueueHandle<WlState>,
        tx: calloop::channel::Sender<Internal>,
    ) -> Result<Self, String> {
        let compositor = CompositorState::bind(&globals, &qh).map_err(|e| {
            fill(tr("the compositor lacks {what}: {e}"), &[("what", "wl_compositor"), ("e", &e.to_string())])
        })?;
        let xdg = XdgShell::bind(&globals, &qh).map_err(|e| {
            fill(tr("the compositor lacks {what}: {e}"), &[("what", "xdg_wm_base"), ("e", &e.to_string())])
        })?;
        let shm = Shm::bind(&globals, &qh)
            .map_err(|e| fill(tr("the compositor lacks {what}: {e}"), &[("what", "wl_shm"), ("e", &e.to_string())]))?;
        let viewporter = globals.bind::<WpViewporter, _, _>(&qh, 1..=1, Ud).ok();
        // Sin viewporter la escala fraccional no sirve (no hay cómo decir el tamaño lógico).
        let frac_mgr =
            viewporter.as_ref().and_then(|_| globals.bind::<WpFractionalScaleManagerV1, _, _>(&qh, 1..=1, Ud).ok());
        let dialog_mgr = globals.bind::<XdgWmDialogV1, _, _>(&qh, 1..=1, Ud).ok();
        let importer = globals.bind::<ZxdgImporterV2, _, _>(&qh, 1..=1, Ud).ok();
        let ti_mgr = globals.bind::<ZwpTextInputManagerV3, _, _>(&qh, 1..=1, Ud).ok();
        let ddm = DataDeviceManagerState::bind(&globals, &qh).ok();
        let psm = PrimarySelectionManagerState::bind(&globals, &qh).ok();
        let activator = Activator::new(&conn, &globals);
        log::debug!(
            "nido-wl: viewporter={} fractional={} dialog={} foreign={} text-input={} data-device={} primary={} activation={}",
            viewporter.is_some(),
            frac_mgr.is_some(),
            dialog_mgr.is_some(),
            importer.is_some(),
            ti_mgr.is_some(),
            ddm.is_some(),
            psm.is_some(),
            activator.is_some()
        );
        Ok(WlState {
            registry: RegistryState::new(&globals),
            seat_state: SeatState::new(&globals, &qh),
            output_state: OutputState::new(&globals, &qh),
            conn,
            qh,
            compositor,
            xdg,
            shm,
            pool: None,
            frac_mgr,
            viewporter,
            dialog_mgr,
            importer,
            ddm,
            psm,
            ti_mgr,
            activator,
            seat: None,
            surfaces: Vec::new(),
            next_key: 1,
            out: Vec::new(),
            lp: None,
            tx,
            dead: false,
            mods: Mods::NONE,
            kb_focus: None,
            ptr_focus: None,
            last_time: 0,
            last_serial: 0,
            press_serial: 0,
            button_serial: 0,
            repeat_info: RepeatInfo::Repeat { rate: std::num::NonZeroU32::MIN.saturating_add(24), delay: 600 },
            repeat: None,
            last_press: None,
            wakes: HashMap::new(),
            dnd_surface: None,
            dnd_wanted: DndAction::Copy,
            dnd_accepted: None,
            dropping: None,
            drop_serial: 0,
            drag: None,
            clip: None,
            primary: None,
            selection_gen: 0,
            last_external: None,
            marker_mime: format!("application/x-nido-propio-{}", std::process::id()),
            host: uri::hostname(),
            ime: Ime::default(),
        })
    }

    // -- búsquedas ------------------------------------------------------------------------

    fn idx(&self, s: SurfaceId) -> Option<usize> {
        self.surfaces.iter().position(|x| x.id == s)
    }

    fn idx_wl(&self, wl: &wl_surface::WlSurface) -> Option<usize> {
        self.surfaces.iter().position(|x| x.wl() == wl)
    }

    fn sid_of(&self, wl: &wl_surface::WlSurface) -> Option<SurfaceId> {
        self.idx_wl(wl).map(|i| self.surfaces[i].id)
    }

    fn input(&mut self, surface: SurfaceId, ev: UiEvent) {
        self.out.push(WlEvent::Input { surface, ev });
    }

    fn new_key(&mut self) -> u64 {
        self.next_key += 1;
        self.next_key
    }

    /// Crea viewport y escala fraccional para una superficie, si el compositor los tiene.
    fn scale_objects(&self, wl: &wl_surface::WlSurface, key: u64) -> (Option<WpViewport>, Option<WpFractionalScaleV1>) {
        let vp = self.viewporter.as_ref().map(|v| v.get_viewport(wl, &self.qh, Ud));
        let fr = self.frac_mgr.as_ref().map(|m| m.get_fractional_scale(wl, &self.qh, FracUd(key)));
        (vp, fr)
    }

    // -- ventanas -------------------------------------------------------------------------

    pub fn open_window(&mut self, id: WindowId, opts: crate::WindowOptions) -> Result<(), String> {
        if self.idx(SurfaceId::Window(id)).is_some() {
            return Err(format!("la ventana {id:?} ya está abierta"));
        }
        let surface = self.compositor.create_surface(&self.qh);
        let key = self.new_key();
        let (viewport, frac) = self.scale_objects(&surface, key);
        let window = self.xdg.create_window(surface, WindowDecorations::RequestServer, &self.qh);
        window.set_title(opts.title.clone());
        window.set_app_id(opts.app_id.clone());
        let imported = match (&opts.parent_handle, &self.importer) {
            (Some(h), Some(imp)) => {
                let i = imp.import_toplevel(h.clone(), &self.qh, Ud);
                i.set_parent_of(window.wl_surface());
                Some(i)
            }
            (Some(_), None) => {
                log::warn!("el compositor no tiene xdg-foreign: la ventana no queda encima de su padre");
                None
            }
            _ => None,
        };
        let dialog = match (opts.modal, &self.dialog_mgr) {
            (true, Some(m)) => {
                let d = m.get_xdg_dialog(window.xdg_toplevel(), &self.qh, Ud);
                d.set_modal();
                Some(d)
            }
            (true, None) => {
                log::warn!("el compositor no tiene xdg-dialog: la ventana no es modal");
                None
            }
            _ => None,
        };
        window.commit();
        let logical = (opts.size.w.round().max(1.0) as u32, opts.size.h.round().max(1.0) as u32);
        self.surfaces.push(Surf {
            id: SurfaceId::Window(id),
            key,
            role: Role::Window { window, imported, dialog },
            logical,
            scale120: DEFAULT_SCALE,
            viewport,
            frac,
            bufs: Vec::new(),
            last: None,
            spare_tries: 0,
            retired: Vec::new(),
            buf_size: (0, 0),
            configured: false,
            frame_pending: false,
            cursor: CursorIcon::Default,
            held: None,
        });
        Ok(())
    }

    pub fn close_window(&mut self, id: WindowId) {
        // Primero los popups, después la ventana: un popup no puede sobrevivir a su padre.
        self.drop_surfaces(&|s| matches!(s, SurfaceId::Popup { window, .. } if *window == id));
        self.drop_surfaces(&|s| *s == SurfaceId::Window(id));
        if let Some((_, t)) = self.wakes.remove(&id)
            && let Some(lp) = &self.lp
        {
            lp.remove(t);
        }
        if self.repeat.as_ref().is_some_and(|r| r.surface.window() == id) {
            self.stop_repeat();
        }
    }

    pub fn close_all(&mut self) {
        let ids: Vec<WindowId> =
            self.surfaces.iter().filter(|s| matches!(s.id, SurfaceId::Window(_))).map(|s| s.id.window()).collect();
        for id in ids {
            self.close_window(id);
        }
        self.drag = None;
        self.clip = None;
        self.primary = None;
    }

    /// Saca todos los timers vivos (para quitarlos del bucle al cerrar).
    pub fn take_timers(&mut self) -> Vec<RegistrationToken> {
        let mut v: Vec<RegistrationToken> = self.wakes.drain().map(|(_, (_, t))| t).collect();
        if let Some(t) = self.repeat.take().and_then(|r| r.token) {
            v.push(t);
        }
        v
    }

    pub fn connection_lost(&mut self, why: &str) {
        if self.dead {
            return;
        }
        log::error!("se perdió la conexión con el compositor: {why}");
        self.dead = true;
        for s in &self.surfaces {
            if let SurfaceId::Window(w) = s.id {
                self.out.push(WlEvent::CloseRequested(w));
            }
        }
    }

    pub fn buffer_size(&self, s: SurfaceId) -> (u32, u32, f32) {
        match self.idx(s) {
            Some(i) => {
                let (w, h) = self.surfaces[i].physical();
                (w, h, self.surfaces[i].scale())
            }
            None => (0, 0, 1.0),
        }
    }

    pub fn set_title(&mut self, id: WindowId, title: &str) {
        if let Some(i) = self.idx(SurfaceId::Window(id))
            && let Role::Window { window, .. } = &self.surfaces[i].role
        {
            window.set_title(title.to_string());
        }
    }

    // -- cuadros --------------------------------------------------------------------------

    fn ask_frame(&mut self, i: usize) {
        let s = &mut self.surfaces[i];
        if !s.frame_pending {
            let wl = s.wl().clone();
            wl.frame(&self.qh, FrameCallbackData(wl.clone()));
            s.frame_pending = true;
        }
    }

    pub fn request_frame(&mut self, sid: SurfaceId) {
        let Some(i) = self.idx(sid) else { return };
        if !self.surfaces[i].configured {
            // El primer `Frame` llega solo con el primer configure.
            return;
        }
        if !self.surfaces[i].frame_pending {
            self.ask_frame(i);
            self.surfaces[i].wl().commit();
        }
    }

    /// Presenta un cuadro ya pintado en `pixels` (todo el buffer): copia solo el daño a un
    /// buffer libre. Si no hay ninguno libre, lo guarda y lo presenta en el próximo cuadro.
    pub fn present(&mut self, sid: SurfaceId, pixels: &[u8], damage: &[R], more: bool) {
        let Some(i) = self.idx(sid) else { return };
        let (w, h) = self.surfaces[i].physical();
        if pixels.len() != w as usize * h as usize * 4 {
            // Cambió el tamaño o la escala entre `buffer_size` y `present`: que la UI redibuje.
            log::debug!("present con {} bytes ({w}×{h}): se pide otro cuadro", pixels.len());
            self.out.push(WlEvent::Frame(sid));
            return;
        }
        // Si quedó guardado un cuadro sin presentar, este lo reemplaza pero hereda su daño.
        let damage: Option<Vec<R>> = match self.surfaces[i].held.take() {
            Some((_, None)) => None,
            _ if damage.is_empty() => None,
            Some((_, Some(old))) => Some(old.into_iter().chain(damage.iter().copied()).collect()),
            None => Some(damage.to_vec()),
        };
        let r = self.present_with(sid, more, &mut |buf| {
            buffer::copy_rects(buf, pixels, w, h, damage.as_deref());
            Some(damage.clone().unwrap_or_else(|| vec![(0, 0, w as i32, h as i32)]))
        });
        if r == Presented::Busy
            && let Some(i) = self.idx(sid)
        {
            self.surfaces[i].held = Some((pixels.to_vec(), damage));
        }
    }

    /// Presenta pintando **directo** en un buffer shm libre: `paint` recibe sus bytes (ARGB8888,
    /// `ancho × alto × 4`, ya al día con el cuadro anterior) y devuelve el daño que pintó, o
    /// `None` si no pudo (tamaño distinto: se pide otro cuadro). Lo que el buffer tenía viejo se
    /// copia antes del último buffer presentado, así nunca hay una copia privada del cuadro.
    // Se llama desde varios lugares: una sola copia en el binario (PLAN §1, presupuesto).
    #[inline(never)]
    pub fn present_with(&mut self, sid: SurfaceId, more: bool, paint: &mut Paint<'_>) -> Presented {
        let Some(i) = self.idx(sid) else { return Presented::Busy };
        if !self.surfaces[i].configured {
            log::debug!("present antes del primer configure: se ignora");
            return Presented::Busy;
        }
        let (w, h) = self.surfaces[i].physical();
        let len = w as usize * h as usize * 4;
        if self.pool.is_none() {
            match SlotPool::new(len * 2, &self.shm) {
                Ok(p) => self.pool = Some(p),
                Err(e) => {
                    log::error!("no se pudo crear la memoria compartida: {e}");
                    return Presented::Busy;
                }
            }
        }
        let Some(pool) = self.pool.as_mut() else { return Presented::Busy };
        let s = &mut self.surfaces[i];
        sweep_retired(pool, &mut s.retired);
        if s.buf_size != (w, h) {
            retire_bufs(pool, &mut s.bufs, &mut s.retired);
            s.last = None;
            s.buf_size = (w, h);
        }
        // Un buffer que el compositor ya soltó; si no hay, uno nuevo (hasta tres).
        let mut pick = s.bufs.iter().position(|b| b.buf.canvas(pool).is_some());
        if pick.is_none() {
            if s.bufs.len() >= 3 {
                log::debug!("los tres buffers están ocupados: se presenta en el próximo cuadro");
                if !s.frame_pending {
                    self.ask_frame(i);
                    self.surfaces[i].wl().commit();
                }
                return Presented::Busy;
            }
            match pool.create_buffer(w as i32, h as i32, w as i32 * 4, wl_shm::Format::Argb8888) {
                Ok((buf, _)) => {
                    s.bufs.push(Buf { buf, stale: Stale::full(), resident: true });
                    pick = Some(s.bufs.len() - 1);
                }
                Err(e) => {
                    log::error!("no se pudo crear un buffer de {w}×{h}: {e}");
                    return Presented::Busy;
                }
            }
        }
        let Some(b) = pick else { return Presented::Busy };
        // Ponerlo al día: lo que se pintó en los otros desde la última vez que se usó este.
        let mut complete = true;
        match (s.bufs[b].stale.take(), s.last) {
            (Some(v), _) if v.is_empty() => {}
            (need, Some(src)) if src != b && src < s.bufs.len() => {
                let from = pool.raw_data_mut(&s.bufs[src].buf.slot());
                let (fp, fl) = (from.as_ptr(), from.len());
                let to = pool.raw_data_mut(&s.bufs[b].buf.slot());
                if fl >= len && to.len() >= len {
                    // SAFETY: `fp` apunta a `fl` bytes del mmap del pool, que sigue vivo; son los
                    // de otro slot (`src != b`), así que no se solapan con `to`.
                    let from = unsafe { std::slice::from_raw_parts(fp, len) };
                    buffer::copy_rects(&mut to[..len], from, w, h, need.as_deref());
                }
            }
            _ => complete = false,
        }
        s.bufs[b].resident = true;
        let Some(canvas) = s.bufs[b].buf.canvas(pool) else { return Presented::Busy };
        let Some(damage) = paint(canvas) else {
            if !complete {
                s.bufs[b].stale = Stale::full();
            }
            self.out.push(WlEvent::Frame(sid));
            return Presented::Busy;
        };
        // Un daño que cubre todo el buffer lo deja al día aunque no tuviera cuadro anterior.
        complete |= damage.iter().any(|&(x, y, rw, rh)| x <= 0 && y <= 0 && x + rw >= w as i32 && y + rh >= h as i32);
        if !complete {
            log::debug!("buffer nuevo sin cuadro anterior y daño parcial: se pide repintar todo");
        }
        if damage.is_empty() {
            if !complete {
                s.bufs[b].stale = Stale::full();
            }
            return Presented::Done;
        }
        for (j, other) in s.bufs.iter_mut().enumerate() {
            if j != b {
                other.stale.add(&damage);
            }
        }
        s.last = Some(b);
        s.spare_tries = 0;
        let wl = s.wl().clone();
        if let Err(e) = s.bufs[b].buf.attach_to(&wl) {
            log::error!("no se pudo adjuntar el buffer: {e:?}");
            return Presented::Busy;
        }
        if let Some(vp) = &s.viewport {
            wl.set_buffer_scale(1);
            vp.set_destination(s.logical.0 as i32, s.logical.1 as i32);
        } else {
            wl.set_buffer_scale((s.scale120 / SCALE_ONE).max(1) as i32);
        }
        for r in &damage {
            if let Some((x, y, rw, rh)) = buffer::clip(*r, w, h) {
                wl.damage_buffer(x, y, rw, rh);
            }
        }
        if more {
            self.ask_frame(i);
        }
        wl.commit();
        if complete { Presented::Done } else { Presented::Repaint }
    }

    /// Cierra las superficies que cumplen `f`, devolviendo antes las páginas de sus buffers.
    fn drop_surfaces(&mut self, f: &dyn Fn(&SurfaceId) -> bool) {
        for s in self.surfaces.iter_mut().filter(|s| f(&s.id)) {
            if let Some(pool) = self.pool.as_mut() {
                free_bufs(pool, &mut s.bufs);
            }
        }
        self.surfaces.retain(|s| !f(&s.id));
    }

    /// La superficie está quieta: devuelve al sistema las páginas de los buffers que no son el
    /// último presentado y que el compositor ya soltó. En reposo queda **un** buffer con el
    /// cuadro; el próximo cuadro rehace el otro copiando del último (unos ms, una vez).
    pub fn release_spare(&mut self, sid: SurfaceId) {
        let (Some(i), Some(pool)) = (self.idx(sid), self.pool.as_mut()) else { return };
        let s = &mut self.surfaces[i];
        sweep_retired(pool, &mut s.retired);
        if s.frame_pending {
            return;
        }
        let mut busy = !s.retired.is_empty();
        for (j, b) in s.bufs.iter_mut().enumerate() {
            if Some(j) == s.last || !b.resident {
                continue;
            }
            if b.buf.canvas(pool).is_none() {
                busy = true;
                continue;
            }
            let slot = b.buf.slot();
            buffer::release_pages(pool.raw_data_mut(&slot));
            b.resident = false;
            b.stale = Stale::full();
        }
        // El compositor todavía no soltó alguno (lo suelta al mostrar el último): se reintenta
        // en el próximo `Frame`, a lo sumo dos veces por reposo (no es un timer).
        if busy && s.spare_tries < 2 {
            s.spare_tries += 1;
            self.ask_frame(i);
            self.surfaces[i].wl().commit();
        }
    }
}

/// Suelta `bufs` devolviendo antes sus páginas (las que el compositor no está leyendo): el pool
/// reutiliza el espacio de un buffer suelto, pero sus páginas quedarían residentes.
/// Como [`free_bufs`], pero los que el compositor todavía lee pasan a `retired` en vez de
/// soltarse con las páginas puestas.
fn retire_bufs(pool: &mut SlotPool, bufs: &mut Vec<Buf>, retired: &mut Vec<Buf>) {
    for mut b in bufs.drain(..) {
        if !b.resident {
            continue;
        }
        if b.buf.canvas(pool).is_some() {
            let slot = b.buf.slot();
            buffer::release_pages(pool.raw_data_mut(&slot));
        } else {
            b.stale = Stale::full();
            retired.push(b);
        }
    }
}

/// Devuelve las páginas de los buffers retirados que el compositor ya soltó.
fn sweep_retired(pool: &mut SlotPool, retired: &mut Vec<Buf>) {
    retired.retain_mut(|b| {
        if b.buf.canvas(pool).is_none() {
            return true;
        }
        let slot = b.buf.slot();
        buffer::release_pages(pool.raw_data_mut(&slot));
        false
    });
}

fn free_bufs(pool: &mut SlotPool, bufs: &mut Vec<Buf>) {
    for b in bufs.iter_mut() {
        if b.resident && b.buf.canvas(pool).is_some() {
            let slot = b.buf.slot();
            buffer::release_pages(pool.raw_data_mut(&slot));
        }
    }
    bufs.clear();
}

impl WlState {
    fn on_configure(&mut self, i: usize, size: (u32, u32)) {
        let s = &mut self.surfaces[i];
        let first = !s.configured;
        s.configured = true;
        let changed = s.logical != size;
        s.logical = size;
        let (id, scale) = (s.id, s.scale());
        if first || changed {
            self.input(id, UiEvent::Resize(Size::new(size.0 as f32, size.1 as f32)));
        }
        if first {
            self.input(id, UiEvent::Scale(scale));
        }
        if first || changed {
            self.out.push(WlEvent::Frame(id));
        }
    }

    /// Escala nueva: `scale` en 120avos si `fractional`, entera si no.
    pub fn on_scale(&mut self, key: u64, scale: u32, fractional: bool) {
        let Some(i) = self.surfaces.iter().position(|s| s.key == key) else { return };
        let s = &mut self.surfaces[i];
        let new = if fractional { scale.max(1) } else { scale.max(1) * SCALE_ONE };
        if s.scale120 == new {
            return;
        }
        s.scale120 = new;
        let (id, sc, configured) = (s.id, s.scale(), s.configured);
        if configured {
            self.input(id, UiEvent::Scale(sc));
            self.out.push(WlEvent::Frame(id));
        }
    }

    // -- popups ---------------------------------------------------------------------------

    /// Abre un popup. Sin `parent` se ancla a la ventana; con `parent` (la clave de otro popup
    /// de la misma ventana) se ancla a ese popup y `anchor` es relativo a él (submenús, RFC 0003).
    pub fn open_popup(
        &mut self,
        window: WindowId,
        key: u32,
        parent_key: Option<u32>,
        anchor: Rect,
        size: Size,
        place: crate::PopupPlace,
    ) -> Result<SurfaceId, String> {
        let sid = SurfaceId::Popup { window, key };
        if self.idx(sid).is_some() {
            self.close_popup(sid);
        }
        let parent_sid = match parent_key {
            Some(k) => SurfaceId::Popup { window, key: k },
            None => SurfaceId::Window(window),
        };
        let pi = self.idx(parent_sid).ok_or_else(|| format!("no existe la superficie padre {parent_sid:?}"))?;
        let parent: sctk::reexports::protocols::xdg::shell::client::xdg_surface::XdgSurface =
            match &self.surfaces[pi].role {
                Role::Window { window: w, .. } => w.xdg_surface().clone(),
                Role::Popup(p) => p.xdg_surface().clone(),
            };
        let parent_scale = self.surfaces[pi].scale120;
        let pos = XdgPositioner::new(&self.xdg).map_err(|e| format!("xdg_positioner: {e}"))?;
        let (w, h) = (size.w.round().max(1.0) as i32, size.h.round().max(1.0) as i32);
        pos.set_size(w, h);
        pos.set_anchor_rect(
            anchor.x.round() as i32,
            anchor.y.round() as i32,
            anchor.w.round().max(1.0) as i32,
            anchor.h.round().max(1.0) as i32,
        );
        match place {
            crate::PopupPlace::Below => {
                pos.set_anchor(Anchor::BottomLeft);
                pos.set_gravity(Gravity::BottomRight);
                pos.set_constraint_adjustment(
                    ConstraintAdjustment::FlipX
                        | ConstraintAdjustment::FlipY
                        | ConstraintAdjustment::SlideX
                        | ConstraintAdjustment::SlideY,
                );
            }
            crate::PopupPlace::Right => {
                // Submenú: a la derecha de la fila; si no cabe, a la izquierda.
                pos.set_anchor(Anchor::TopRight);
                pos.set_gravity(Gravity::BottomRight);
                pos.set_constraint_adjustment(
                    ConstraintAdjustment::FlipX | ConstraintAdjustment::SlideY | ConstraintAdjustment::FlipY,
                );
            }
        }
        let popup = Popup::new(&parent, &pos, &self.qh, &self.compositor, &self.xdg)
            .map_err(|e| format!("no se pudo crear el popup: {e}"))?;
        pos.destroy();
        if let Some(seat) = &self.seat
            && self.press_serial != 0
        {
            popup.xdg_popup().grab(&seat.seat, self.press_serial);
        }
        log::debug!("nido-wl: popup {sid:?} abierto (grab con serial {})", self.press_serial);
        let k = self.new_key();
        let (viewport, frac) = self.scale_objects(popup.wl_surface(), k);
        popup.wl_surface().commit();
        self.surfaces.push(Surf {
            id: sid,
            key: k,
            role: Role::Popup(popup),
            logical: (w as u32, h as u32),
            scale120: parent_scale,
            viewport,
            frac,
            bufs: Vec::new(),
            last: None,
            spare_tries: 0,
            retired: Vec::new(),
            buf_size: (0, 0),
            configured: false,
            frame_pending: false,
            cursor: CursorIcon::Default,
            held: None,
        });
        Ok(sid)
    }

    pub fn close_popup(&mut self, sid: SurfaceId) {
        if matches!(sid, SurfaceId::Popup { .. }) {
            self.drop_surfaces(&|s| *s == sid);
        }
    }

    // -- cursor ---------------------------------------------------------------------------

    pub fn set_cursor(&mut self, sid: SurfaceId, shape: &str) {
        let icon = CursorIcon::from_str(shape).unwrap_or_else(|_| {
            log::debug!("cursor desconocido «{shape}»: se usa default");
            CursorIcon::Default
        });
        let Some(i) = self.idx(sid) else { return };
        self.surfaces[i].cursor = icon;
        if self.ptr_focus.as_ref() == Some(self.surfaces[i].wl()) {
            self.apply_cursor(icon);
        }
    }

    fn apply_cursor(&self, icon: CursorIcon) {
        if let Some(p) = self.seat.as_ref().and_then(|s| s.pointer.as_ref())
            && let Err(e) = p.set_cursor(&self.conn, icon)
        {
            log::debug!("no se pudo poner el cursor {icon:?}: {e}");
        }
    }

    // -- timers ---------------------------------------------------------------------------

    pub fn wake_in(&mut self, id: WindowId, ms: u32) {
        let Some(lp) = self.lp.clone() else { return };
        let when = Instant::now() + Duration::from_millis(ms as u64);
        if let Some((t, tok)) = self.wakes.get(&id) {
            if *t <= when {
                return;
            }
            lp.remove(*tok);
        }
        match lp.timer(Duration::from_millis(ms as u64), TimerKind::Wake(id)) {
            Some(tok) => {
                self.wakes.insert(id, (when, tok));
            }
            None => {
                self.wakes.remove(&id);
                log::warn!("no se pudo programar el despertador");
            }
        }
    }

    /// Venció un timer. Devuelve cuándo repetirlo (`None` = se termina).
    pub fn on_timer(&mut self, kind: TimerKind) -> Option<Duration> {
        match kind {
            TimerKind::Wake(id) => {
                self.wakes.remove(&id);
                self.out.push(WlEvent::Wake(id));
                None
            }
            TimerKind::Repeat => {
                let focused = self.kb_focus.is_some();
                let Some(r) = &self.repeat else { return None };
                if !focused {
                    self.repeat = None;
                    return None;
                }
                let (surface, ev, gap) = (r.surface, r.ev.clone(), r.gap);
                self.input(surface, ev);
                Some(gap)
            }
        }
    }

    fn stop_repeat(&mut self) {
        if let Some(r) = self.repeat.take()
            && let (Some(t), Some(lp)) = (r.token, &self.lp)
        {
            lp.remove(t);
        }
    }

    fn start_repeat(&mut self, code: u32, surface: SurfaceId, ev: UiEvent, kb: &wl_keyboard::WlKeyboard) {
        self.stop_repeat();
        // Desde wl_keyboard v10 repite el compositor.
        if kb.version() >= 10 || keys::is_modifier(code) {
            return;
        }
        let RepeatInfo::Repeat { rate, delay } = self.repeat_info else { return };
        let Some(lp) = self.lp.clone() else { return };
        let gap = Duration::from_micros(1_000_000 / rate.get() as u64);
        let ev = match ev {
            UiEvent::Key { key, mods, text, pressed, .. } => UiEvent::Key { key, mods, text, pressed, repeat: true },
            o => o,
        };
        let token = lp.timer(Duration::from_millis(delay as u64), TimerKind::Repeat);
        self.repeat = Some(Repeat { code, surface, ev, gap, token });
    }

    // -- portapapeles ---------------------------------------------------------------------

    pub fn set_clipboard(&mut self, paths: Vec<PathBuf>, cut: bool, text: Option<String>) {
        let payload = Payload { paths, cut, text };
        let (Some(ddm), Some(dev)) = (&self.ddm, self.seat.as_ref().and_then(|s| s.data_device.as_ref())) else {
            log::warn!("el compositor no tiene wl_data_device: no se puede copiar al portapapeles");
            return;
        };
        let mut mimes: Vec<String> = payload.mimes().into_iter().map(String::from).collect();
        if mimes.is_empty() {
            dev.unset_selection(self.last_serial);
            self.clip = None;
            return;
        }
        mimes.push(self.marker_mime.clone());
        self.last_external = None;
        let src = ddm.create_copy_paste_source(&self.qh, mimes);
        src.set_selection(dev, self.last_serial);
        self.clip = Some((src, Arc::new(payload)));
    }

    pub fn set_primary(&mut self, text: Option<String>) {
        let (Some(psm), Some(dev)) = (&self.psm, self.seat.as_ref().and_then(|s| s.primary_device.as_ref())) else {
            log::debug!("el compositor no tiene primary-selection");
            return;
        };
        let payload = Payload { paths: vec![], cut: false, text };
        let mimes = payload.mimes();
        if mimes.is_empty() {
            dev.unset_selection(self.last_serial);
            self.primary = None;
            return;
        }
        let src = psm.create_selection_source(&self.qh, mimes);
        src.set_selection(dev, self.last_serial);
        self.primary = Some((src, Arc::new(payload)));
    }

    fn on_external_selection(&mut self, paths: Vec<PathBuf>, cut: bool) {
        if self.last_external.as_ref().is_some_and(|(p, c)| *p == paths && *c == cut) {
            return;
        }
        self.last_external = Some((paths.clone(), cut));
        self.out.push(WlEvent::ClipboardFiles { paths, cut });
    }

    // -- arrastrar y soltar ---------------------------------------------------------------

    pub fn start_drag(&mut self, id: WindowId, paths: Vec<PathBuf>, icon: Option<SharedImage>) {
        let fail = |st: &mut WlState, why: &str| {
            log::warn!("no se pudo empezar el arrastre: {why}");
            st.input(SurfaceId::Window(id), UiEvent::DragFinished { action: None });
        };
        let Some(wi) = self.idx(SurfaceId::Window(id)) else { return fail(self, "la ventana no existe") };
        let Some(ddm) = &self.ddm else { return fail(self, "el compositor no tiene wl_data_device") };
        let Some(dev) = self.seat.as_ref().and_then(|s| s.data_device.as_ref()) else {
            return fail(self, "no hay asiento con puntero");
        };
        if paths.is_empty() {
            return fail(self, "no hay archivos");
        }
        if self.button_serial == 0 {
            return fail(self, "no hay un botón apretado");
        }
        let payload = Payload { paths, cut: false, text: None };
        let mut mimes: Vec<String> =
            [uri::URI_LIST, uri::GNOME_COPIED, uri::TEXT_UTF8, uri::TEXT].into_iter().map(String::from).collect();
        mimes.push(self.marker_mime.clone());
        let source = ddm.create_drag_and_drop_source(&self.qh, mimes, WlDnd::Copy | WlDnd::Move | WlDnd::Ask);
        // El icono: una superficie con la imagen, a escala 1.
        let mut icon_obj = None;
        if let Some(img) = icon.filter(|i| i.width > 0 && i.height > 0) {
            let (w, h) = (img.width, img.height);
            let len = w as usize * h as usize * 4;
            if self.pool.is_none() {
                self.pool = SlotPool::new(len.max(4096), &self.shm).ok();
            }
            if let Some(pool) = self.pool.as_mut() {
                match pool.create_buffer(w as i32, h as i32, w as i32 * 4, wl_shm::Format::Argb8888) {
                    Ok((buf, canvas)) => {
                        rgba_to_shm(&img.data, canvas);
                        let surf = self.compositor.create_surface(&self.qh);
                        icon_obj = Some((surf, buf));
                    }
                    Err(e) => log::warn!("icono de arrastre: {e}"),
                }
            }
        }
        let origin = self.surfaces[wi].wl().clone();
        source.start_drag(dev, &origin, icon_obj.as_ref().map(|(s, _)| s), self.button_serial);
        if let Some((surf, buf)) = &icon_obj {
            if buf.attach_to(surf).is_ok() {
                surf.damage_buffer(0, 0, buf.stride() / 4, buf.height());
            }
            surf.commit();
        }
        self.drag = Some(OutDrag { window: id, source, payload: Arc::new(payload), action: None, icon: icon_obj });
    }

    fn current_offer(&self) -> Option<DragOffer> {
        self.seat.as_ref()?.data_device.as_ref()?.data().drag_offer()
    }

    pub fn dnd_feedback(&mut self, accept: Option<String>, action: DndAction) {
        let Some(offer) = self.current_offer() else { return };
        offer.accept_mime_type(offer.serial, accept.clone());
        let (actions, pref) = if accept.is_some() { action_to_wl(action) } else { (WlDnd::empty(), WlDnd::empty()) };
        offer.set_actions(actions, pref);
        self.dnd_accepted = accept;
        self.dnd_wanted = action;
    }

    fn finish_drop(&mut self, serial: u64, data: io::Result<Vec<u8>>) {
        let Some(d) = self.dropping.take_if(|d| d.serial == serial) else { return };
        let ok = data.is_ok();
        match data {
            Ok(bytes) => {
                let (mut paths, mut uris, mut payload) = (Vec::new(), Vec::new(), None);
                if d.mime == uri::URI_LIST {
                    (paths, uris) = uri::parse_uri_list(&bytes, self.host.as_deref());
                } else if d.mime == uri::GNOME_COPIED {
                    paths = uri::parse_gnome_copied(&bytes, self.host.as_deref()).0;
                } else {
                    payload = Some((d.mime.clone(), Arc::<[u8]>::from(bytes)));
                }
                self.input(d.surface, UiEvent::DndDrop { pos: d.pos, paths, uris, data: payload, action: d.action });
            }
            Err(e) => {
                log::warn!("no se pudieron leer los datos soltados ({}): {e}", d.mime);
                self.input(d.surface, UiEvent::DndLeave);
            }
        }
        // `finish` solo es válido si se aceptó un MIME y hay una acción elegida. Si no se
        // pudieron leer los datos no se termina: con `Move` la otra app borraría los originales.
        if ok && self.dnd_accepted.is_some() && !d.offer.selected_action.is_empty() {
            if d.offer.selected_action.contains(WlDnd::Ask) {
                d.offer.set_actions(WlDnd::Copy, WlDnd::Copy);
            }
            d.offer.finish();
        }
        d.offer.destroy();
        self.dnd_accepted = None;
    }

    pub fn on_internal(&mut self, m: Internal) {
        match m {
            Internal::DropData(serial, data) => self.finish_drop(serial, data),
            Internal::Selection { generation, gnome, uris, kde, image } => {
                if generation != self.selection_gen {
                    return;
                }
                if let Some((bytes, ext)) = image.filter(|(b, _)| !b.is_empty()) {
                    // Lo próximo sin archivos tiene que vaciarla aunque se repita.
                    self.last_external = None;
                    self.out.push(WlEvent::ClipboardImage { bytes: bytes.into(), ext });
                    return;
                }
                let host = self.host.clone();
                let (paths, cut) = if let Some(g) = gnome {
                    uri::parse_gnome_copied(&g, host.as_deref())
                } else if let Some(u) = uris {
                    let cut = kde.as_deref().is_some_and(uri::parse_kde_cut);
                    (uri::parse_uri_list(&u, host.as_deref()).0, cut)
                } else {
                    (Vec::new(), false)
                };
                self.on_external_selection(paths, cut);
            }
            Internal::Paste { surface, primary, data } => {
                let text = data.map(|d| String::from_utf8_lossy(&d).into_owned()).unwrap_or_default();
                self.input(surface, UiEvent::Paste { text, primary });
            }
        }
    }

    /// Pide el texto del portapapeles (o de la selección primaria). Llega como `UiEvent::Paste`
    /// a `sid`, leído en un hilo aparte. Si la selección es de nido, se responde sin leer.
    pub fn request_paste(&mut self, sid: SurfaceId, primary: bool) {
        let own =
            if primary { self.primary.as_ref().map(|p| p.1.clone()) } else { self.clip.as_ref().map(|c| c.1.clone()) };
        if let Some(p) = own {
            let text =
                p.bytes_for(uri::TEXT_UTF8).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
            self.input(sid, UiEvent::Paste { text, primary });
            return;
        }
        const TEXT_MIMES: [&str; 3] = [uri::TEXT_UTF8, uri::UTF8_STRING, uri::TEXT];
        let pipe: Option<OwnedFd> = if primary {
            let offer =
                self.seat.as_ref().and_then(|s| s.primary_device.as_ref()).and_then(|d| d.data().selection_offer());
            offer.and_then(|o| {
                let m = o.with_mime_types(|ms| {
                    TEXT_MIMES.iter().find(|t| ms.iter().any(|m| m == *t)).map(|t| t.to_string())
                })?;
                o.receive(m).map_err(|e| log::debug!("selección primaria: {e}")).ok().map(OwnedFd::from)
            })
        } else {
            let offer =
                self.seat.as_ref().and_then(|s| s.data_device.as_ref()).and_then(|d| d.data().selection_offer());
            offer.and_then(|o| {
                let m = o.with_mime_types(|ms| {
                    TEXT_MIMES.iter().find(|t| ms.iter().any(|m| m == *t)).map(|t| t.to_string())
                })?;
                o.receive(m).map_err(|e| log::debug!("portapapeles: {e}")).ok().map(OwnedFd::from)
            })
        };
        let Some(fd) = pipe else {
            // Nada que pegar: se contesta vacío para que el campo no espere.
            self.input(sid, UiEvent::Paste { text: String::new(), primary });
            return;
        };
        let _ = self.conn.flush();
        let tx = self.tx.clone();
        pipe::read_in_thread(fd, move |r| {
            let _ = tx.send(Internal::Paste { surface: sid, primary, data: r.ok() });
        });
    }

    // -- activación -----------------------------------------------------------------------

    pub fn activation_token(&mut self, id: WindowId) -> Option<String> {
        let surface = self.idx(SurfaceId::Window(id)).map(|i| self.surfaces[i].wl().clone());
        let seat = self.seat.as_ref().map(|s| s.seat.clone());
        let serial = self.last_serial;
        let app_id = String::new();
        let act = self.activator.as_mut()?;
        let s = seat.as_ref().filter(|_| serial != 0).map(|s| (serial, s));
        act.token(s, surface.as_ref(), &app_id)
    }

    // -- método de entrada ----------------------------------------------------------------

    pub fn text_input(&mut self, sid: SurfaceId, active: bool, cursor: Rect) {
        if active {
            self.ime.want = Some((sid, cursor));
        } else if self.ime.want.is_some_and(|(s, _)| s == sid) {
            self.ime.want = None;
        }
        if self.ti_mgr.is_none() && active {
            log::debug!("el compositor no tiene text-input-v3: sin método de entrada");
        }
        self.apply_ime();
    }

    fn apply_ime(&mut self) {
        let Some(ti) = self.seat.as_ref().and_then(|s| s.text_input.clone()) else { return };
        let entered = self.ime.entered.as_ref().and_then(|w| self.sid_of(w));
        match self.ime.want {
            Some((sid, r)) if entered.map(|e| e.window()) == Some(sid.window()) => {
                if !self.ime.enabled {
                    ti.enable();
                    ti.set_content_type(
                        zwp_text_input_v3::ContentHint::None,
                        zwp_text_input_v3::ContentPurpose::Normal,
                    );
                    self.ime.enabled = true;
                }
                ti.set_cursor_rectangle(r.x.round() as i32, r.y.round() as i32, r.w.round() as i32, r.h.round() as i32);
                ti.commit();
            }
            _ => {
                if self.ime.enabled {
                    ti.disable();
                    ti.commit();
                    self.ime.enabled = false;
                }
            }
        }
    }

    fn on_text_input(&mut self, ev: zwp_text_input_v3::Event) {
        use zwp_text_input_v3::Event as E;
        match ev {
            E::Enter { surface } => {
                self.ime.entered = Some(surface);
                self.ime.enabled = false;
                self.apply_ime();
            }
            E::Leave { .. } => {
                if self.ime.enabled
                    && let Some(ti) = self.seat.as_ref().and_then(|s| s.text_input.clone())
                {
                    ti.disable();
                    ti.commit();
                }
                self.ime.entered = None;
                self.ime.enabled = false;
            }
            E::PreeditString { text, cursor_begin, .. } => {
                self.ime.pending_preedit = Some((text.unwrap_or_default(), cursor_begin));
            }
            E::CommitString { text } => self.ime.pending_commit = text,
            E::DeleteSurroundingText { .. } => {}
            E::Done { .. } => {
                let Some(sid) = self.ime.want.map(|(s, _)| s) else {
                    self.ime.pending_commit = None;
                    self.ime.pending_preedit = None;
                    return;
                };
                let (pre, cursor) = self.ime.pending_preedit.take().unwrap_or_default();
                if let Some(c) = self.ime.pending_commit.take() {
                    if self.ime.had_preedit {
                        self.input(sid, UiEvent::ImePreedit { text: String::new(), cursor: None });
                        self.ime.had_preedit = false;
                    }
                    self.input(sid, UiEvent::ImeCommit(c));
                }
                if !pre.is_empty() || self.ime.had_preedit {
                    let cursor = (cursor >= 0).then_some(cursor as usize).filter(|&c| pre.is_char_boundary(c));
                    self.ime.had_preedit = !pre.is_empty();
                    self.input(sid, UiEvent::ImePreedit { text: pre, cursor });
                }
            }
            _ => {}
        }
    }
}

// =============================================================================================
// Handlers de SCTK

impl CompositorHandler for WlState {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &wl_surface::WlSurface, f: i32) {
        // Con escala fraccional manda `wp_fractional_scale_v1`; esto es solo el respaldo.
        if let Some(i) = self.idx_wl(surface)
            && self.surfaces[i].frac.is_none()
        {
            let key = self.surfaces[i].key;
            self.on_scale(key, f.max(1) as u32, false);
        }
    }

    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }

    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &wl_surface::WlSurface, _: u32) {
        if let Some(i) = self.idx_wl(surface) {
            self.surfaces[i].frame_pending = false;
            let sid = self.surfaces[i].id;
            if let Some((px, dmg)) = self.surfaces[i].held.take() {
                self.present(sid, &px, dmg.as_deref().unwrap_or(&[]), false);
            }
            self.out.push(WlEvent::Frame(sid));
        }
    }

    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for WlState {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl WindowHandler for WlState {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, window: &Window) {
        if let Some(sid) = self.sid_of(window.wl_surface()) {
            self.out.push(WlEvent::CloseRequested(sid.window()));
        }
    }

    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, window: &Window, cfg: WindowConfigure, _: u32) {
        let Some(i) = self.idx_wl(window.wl_surface()) else { return };
        if cfg.decoration_mode == DecorationMode::Client && !self.surfaces[i].configured {
            log::debug!("el compositor pide decoración del cliente: la dibuja nido-ui");
        }
        let cur = self.surfaces[i].logical;
        let w = cfg.new_size.0.map_or(cur.0, |v| v.get());
        let h = cfg.new_size.1.map_or(cur.1, |v| v.get());
        self.on_configure(i, (w, h));
    }
}

impl PopupHandler for WlState {
    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, popup: &Popup, cfg: PopupConfigure) {
        let Some(i) = self.idx_wl(popup.wl_surface()) else { return };
        self.on_configure(i, (cfg.width.max(1) as u32, cfg.height.max(1) as u32));
    }

    fn done(&mut self, _: &Connection, _: &QueueHandle<Self>, popup: &Popup) {
        if let Some(sid) = self.sid_of(popup.wl_surface()) {
            log::debug!("nido-wl: el compositor cerró el popup {sid:?}");
            self.drop_surfaces(&|s| *s == sid);
            self.out.push(WlEvent::PopupClosed(sid));
        }
    }
}

impl SeatHandler for WlState {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        if self.seat.is_some() {
            return; // Un solo asiento: el primero.
        }
        let data_device = self.ddm.as_ref().map(|m| m.get_data_device(qh, &seat));
        let primary_device = self.psm.as_ref().map(|m| m.get_selection_device(qh, &seat));
        let text_input = self.ti_mgr.as_ref().map(|m| m.get_text_input(&seat, qh, TextInputUd));
        self.seat = Some(SeatObjs { seat, keyboard: None, pointer: None, data_device, primary_device, text_input });
    }

    fn new_capability(&mut self, conn: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat, cap: Capability) {
        // SCTK solo llama a `new_seat` con los asientos que aparecen *después* de arrancar; el que
        // ya estaba (el de siempre) se enlaza en `SeatState::new` y lo primero que se oye de él son
        // sus capacidades. Sin esto no había ni puntero ni teclado ni portapapeles.
        if self.seat.is_none() {
            self.new_seat(conn, qh, seat.clone());
        }
        let Some(objs) = self.seat.as_mut().filter(|s| s.seat == seat) else { return };
        match cap {
            Capability::Keyboard if objs.keyboard.is_none() => match self.seat_state.get_keyboard(qh, &seat, None) {
                Ok(k) => objs.keyboard = Some(k),
                Err(e) => log::warn!("no se pudo usar el teclado: {e}"),
            },
            Capability::Pointer if objs.pointer.is_none() => {
                let surface = self.compositor.create_surface(qh);
                match self.seat_state.get_pointer_with_theme::<WlState, ()>(
                    qh,
                    &seat,
                    self.shm.wl_shm(),
                    surface,
                    ThemeSpec::System,
                ) {
                    Ok(p) => objs.pointer = Some(p),
                    Err(e) => log::warn!("no se pudo usar el puntero: {e}"),
                }
            }
            _ => {}
        }
    }

    fn remove_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, seat: wl_seat::WlSeat, cap: Capability) {
        let Some(objs) = self.seat.as_mut().filter(|s| s.seat == seat) else { return };
        match cap {
            Capability::Keyboard => {
                if let Some(k) = objs.keyboard.take() {
                    k.release();
                }
                self.stop_repeat();
            }
            Capability::Pointer => {
                if let Some(p) = objs.pointer.take() {
                    p.pointer().release();
                }
            }
            _ => {}
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        if self.seat.as_ref().is_some_and(|s| s.seat == seat) {
            self.stop_repeat();
            self.seat = None;
        }
    }
}

impl KeyboardHandler for WlState {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        surface: &wl_surface::WlSurface,
        serial: u32,
        _: &[u32],
        _: &[Keysym],
    ) {
        self.last_serial = serial;
        self.kb_focus = Some(surface.clone());
        if let Some(sid) = self.sid_of(surface) {
            self.input(sid, UiEvent::Focus(true));
        }
    }

    fn leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        surface: &wl_surface::WlSurface,
        _: u32,
    ) {
        self.stop_repeat();
        if self.kb_focus.as_ref() == Some(surface) {
            self.kb_focus = None;
        }
        if let Some(sid) = self.sid_of(surface) {
            self.input(sid, UiEvent::Focus(false));
        }
    }

    fn press_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        kb: &wl_keyboard::WlKeyboard,
        serial: u32,
        e: KeyEvent,
    ) {
        self.last_serial = serial;
        self.press_serial = serial;
        self.last_time = e.time;
        let Some(sid) = self.kb_focus.as_ref().and_then(|w| self.sid_of(w)) else { return };
        let Some(key) = keys::key_for_sym(e.raw_code, e.keysym.raw()) else { return };
        let text = keys::clean_text(e.utf8);
        self.last_press = Some((e.raw_code, text.clone()));
        let ev = UiEvent::Key { key, mods: self.mods, text, pressed: true, repeat: false };
        self.input(sid, ev.clone());
        self.start_repeat(e.raw_code, sid, ev, kb);
    }

    fn repeat_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, e: KeyEvent) {
        // Repetición que manda el compositor (wl_keyboard v10).
        let Some(sid) = self.kb_focus.as_ref().and_then(|w| self.sid_of(w)) else { return };
        let Some(key) = keys::key_for_sym(e.raw_code, e.keysym.raw()) else { return };
        let text = match &self.last_press {
            Some((c, t)) if *c == e.raw_code => t.clone(),
            _ => keys::clean_text(e.utf8),
        };
        self.input(sid, UiEvent::Key { key, mods: self.mods, text, pressed: true, repeat: true });
    }

    fn release_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, e: KeyEvent) {
        self.last_time = e.time;
        if self.repeat.as_ref().is_some_and(|r| r.code == e.raw_code) {
            self.stop_repeat();
        }
        let Some(sid) = self.kb_focus.as_ref().and_then(|w| self.sid_of(w)) else { return };
        let Some(key) = keys::key_for_sym(e.raw_code, e.keysym.raw()) else { return };
        self.input(sid, UiEvent::Key { key, mods: self.mods, text: None, pressed: false, repeat: false });
    }

    fn update_modifiers(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        m: Modifiers,
        _: RawModifiers,
        _: u32,
    ) {
        self.mods = keys::mods(m.ctrl, m.shift, m.alt, m.logo);
        if let Some(Repeat { ev: UiEvent::Key { mods, .. }, .. }) = &mut self.repeat {
            *mods = self.mods;
        }
    }

    fn update_repeat_info(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        info: RepeatInfo,
    ) {
        self.repeat_info = info;
    }
}

impl PointerHandler for WlState {
    fn pointer_frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        for e in events {
            if matches!(e.kind, PointerEventKind::Leave { .. }) && self.ptr_focus.as_ref() == Some(&e.surface) {
                self.ptr_focus = None;
            }
            let Some(i) = self.idx_wl(&e.surface) else { continue };
            let sid = self.surfaces[i].id;
            let pos = Point::new(e.position.0 as f32, e.position.1 as f32);
            let kind = match e.kind {
                PointerEventKind::Enter { .. } => {
                    self.ptr_focus = Some(e.surface.clone());
                    self.apply_cursor(self.surfaces[i].cursor);
                    PointerKind::Enter
                }
                PointerEventKind::Leave { .. } => {
                    if self.ptr_focus.as_ref() == Some(&e.surface) {
                        self.ptr_focus = None;
                    }
                    PointerKind::Leave
                }
                PointerEventKind::Motion { time } => {
                    self.last_time = time;
                    PointerKind::Move
                }
                PointerEventKind::Press { time, button, serial } => {
                    self.last_time = time;
                    self.last_serial = serial;
                    self.press_serial = serial;
                    self.button_serial = serial;
                    PointerKind::Down(map_button(button))
                }
                PointerEventKind::Release { time, button, .. } => {
                    self.last_time = time;
                    PointerKind::Up(map_button(button))
                }
                PointerEventKind::Axis { time, horizontal, vertical, .. } => {
                    if time != 0 {
                        self.last_time = time;
                    }
                    let step = |a: &sctk::seat::pointer::AxisScroll| {
                        if a.value120 != 0 { a.value120 } else { a.discrete.saturating_mul(120) }
                    };
                    let (dx, dy) = (horizontal.absolute as f32, vertical.absolute as f32);
                    let (sx, sy) = (step(&horizontal), step(&vertical));
                    if dx == 0.0 && dy == 0.0 && sx == 0 && sy == 0 {
                        continue; // Solo `axis_stop` o `axis_source`.
                    }
                    PointerKind::Scroll { dx, dy, discrete_x: sx, discrete_y: sy }
                }
            };
            let ev = UiEvent::Pointer { kind, pos, mods: self.mods, time_ms: self.last_time };
            self.input(sid, ev);
        }
    }
}

impl ShmHandler for WlState {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl DataDeviceHandler for WlState {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        dd: &WlDataDevice,
        x: f64,
        y: f64,
        surface: &wl_surface::WlSurface,
    ) {
        let Some(sid) = self.sid_of(surface) else { return };
        let mimes = dd
            .data::<DataDeviceData>()
            .and_then(|d| d.drag_offer())
            .map(|o| o.with_mime_types(|m| m.to_vec()))
            .unwrap_or_default();
        let mimes: Vec<String> = mimes.into_iter().filter(|m| !m.starts_with("application/x-nido-propio-")).collect();
        self.dnd_surface = Some(sid);
        self.dnd_accepted = None;
        self.input(sid, UiEvent::DndEnter { pos: Point::new(x as f32, y as f32), mimes });
    }

    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {
        if let Some(sid) = self.dnd_surface.take()
            && self.dropping.is_none()
        {
            self.input(sid, UiEvent::DndLeave);
        }
    }

    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice, x: f64, y: f64) {
        if let Some(sid) = self.dnd_surface {
            self.input(sid, UiEvent::DndMotion { pos: Point::new(x as f32, y as f32), mods: self.mods });
        }
    }

    fn selection(&mut self, _: &Connection, _: &QueueHandle<Self>, dd: &WlDataDevice) {
        self.selection_gen += 1;
        let generation = self.selection_gen;
        let Some(offer) = dd.data::<DataDeviceData>().and_then(|d| d.selection_offer()) else {
            self.on_external_selection(Vec::new(), false);
            return;
        };
        let mimes = offer.with_mime_types(|m| m.to_vec());
        if mimes.contains(&self.marker_mime) {
            // Es nuestra propia selección: lo próximo de otra app se avisa aunque se repita.
            self.last_external = None;
            return;
        }
        let has = |m: &str| mimes.iter().any(|x| x == m);
        let open = |m: &str| -> Option<OwnedFd> {
            match offer.receive(m.to_string()) {
                Ok(p) => Some(OwnedFd::from(p)),
                Err(e) => {
                    log::debug!("portapapeles ({m}): {e}");
                    None
                }
            }
        };
        let gnome = if has(uri::GNOME_COPIED) { open(uri::GNOME_COPIED) } else { None };
        let uris = if gnome.is_none() && has(uri::URI_LIST) { open(uri::URI_LIST) } else { None };
        let kde = if uris.is_some() && has(uri::KDE_CUT) { open(uri::KDE_CUT) } else { None };
        // Sin archivos, una imagen (PNG si la ofrecen: la convierten las apps sin perder nada).
        let image_mime = if gnome.is_none() && uris.is_none() {
            if has("image/png") {
                Some("image/png".to_string())
            } else {
                mimes.iter().find(|m| m.starts_with("image/")).cloned()
            }
        } else {
            None
        };
        let image = image_mime.as_deref().and_then(|m| open(m).map(|fd| (fd, image_ext(m))));
        if gnome.is_none() && uris.is_none() && image.is_none() {
            self.on_external_selection(Vec::new(), false);
            return;
        }
        let tx = self.tx.clone();
        let spawned = std::thread::Builder::new().name("nido-wl-portapapeles".into()).spawn(move || {
            let read = |fd: Option<OwnedFd>| fd.and_then(|f| pipe::read_all(f, pipe::TIMEOUT, pipe::MAX_BYTES).ok());
            let (gnome, uris, kde) = (read(gnome), read(uris), read(kde));
            let image = image.and_then(|(fd, ext)| read(Some(fd)).map(|b| (b, ext)));
            let _ = tx.send(Internal::Selection { generation, gnome, uris, kde, image });
        });
        if let Err(e) = spawned {
            log::warn!("no se pudo leer el portapapeles: {e}");
        }
    }

    fn drop_performed(&mut self, _: &Connection, _: &QueueHandle<Self>, dd: &WlDataDevice) {
        let Some(offer) = dd.data::<DataDeviceData>().and_then(|d| d.drag_offer()) else { return };
        let Some(sid) = self.dnd_surface.or_else(|| self.sid_of(&offer.surface)) else { return };
        let pos = Point::new(offer.x as f32, offer.y as f32);
        let action = wl_to_action(offer.selected_action, self.dnd_wanted).unwrap_or(self.dnd_wanted);
        let mimes = offer.with_mime_types(|m| m.to_vec());
        let Some(mime) = uri::pick_drop_mime(&mimes) else {
            log::debug!("soltaron algo sin URIs ni imagen: {mimes:?}");
            self.input(sid, UiEvent::DndLeave);
            offer.destroy();
            return;
        };
        let pipe_r = match offer.receive(mime.clone()) {
            Ok(p) => p,
            Err(e) => {
                log::warn!("no se pudo pedir {mime}: {e}");
                self.input(sid, UiEvent::DndLeave);
                offer.destroy();
                return;
            }
        };
        self.drop_serial += 1;
        let serial = self.drop_serial;
        self.dropping = Some(Dropping { serial, offer, surface: sid, pos, mime, action });
        let tx = self.tx.clone();
        pipe::read_in_thread(OwnedFd::from(pipe_r), move |r| {
            let _ = tx.send(Internal::DropData(serial, r));
        });
    }
}

impl DataOfferHandler for WlState {
    fn source_actions(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &mut DragOffer, _: WlDnd) {}
    fn selected_action(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &mut DragOffer, _: WlDnd) {}
}

impl DataSourceHandler for WlState {
    fn accept_mime(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource, _: Option<String>) {}

    fn send_request(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        source: &WlDataSource,
        mime: String,
        fd: WritePipe,
    ) {
        let payload = match (&self.drag, &self.clip) {
            (Some(d), _) if d.source.inner() == source => d.payload.clone(),
            (_, Some((c, p))) if c.inner() == source => p.clone(),
            _ => return,
        };
        if let Some(bytes) = payload.bytes_for(&mime) {
            pipe::write_in_thread(OwnedFd::from(fd), bytes);
        }
    }

    fn cancelled(&mut self, _: &Connection, _: &QueueHandle<Self>, source: &WlDataSource) {
        if self.drag.as_ref().is_some_and(|d| d.source.inner() == source) {
            if let Some(d) = self.drag.take() {
                self.input(SurfaceId::Window(d.window), UiEvent::DragFinished { action: None });
            }
        } else if self.clip.as_ref().is_some_and(|(c, _)| c.inner() == source) {
            self.clip = None;
        }
    }

    fn dnd_dropped(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource) {}

    fn dnd_finished(&mut self, _: &Connection, _: &QueueHandle<Self>, source: &WlDataSource) {
        if self.drag.as_ref().is_some_and(|d| d.source.inner() == source)
            && let Some(d) = self.drag.take()
        {
            self.input(SurfaceId::Window(d.window), UiEvent::DragFinished { action: d.action });
        }
    }

    fn action(&mut self, _: &Connection, _: &QueueHandle<Self>, source: &WlDataSource, action: WlDnd) {
        if let Some(d) = self.drag.as_mut().filter(|d| d.source.inner() == source) {
            d.action = wl_to_action(action, DndAction::Copy);
        }
    }
}

impl PrimarySelectionDeviceHandler for WlState {
    fn selection(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &ZwpPrimarySelectionDeviceV1) {}
}

impl PrimarySelectionSourceHandler for WlState {
    fn send_request(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        source: &ZwpPrimarySelectionSourceV1,
        mime: String,
        fd: WritePipe,
    ) {
        if let Some((s, p)) = &self.primary
            && s.inner() == source
            && let Some(bytes) = p.bytes_for(&mime)
        {
            pipe::write_in_thread(OwnedFd::from(fd), bytes);
        }
    }

    fn cancelled(&mut self, _: &Connection, _: &QueueHandle<Self>, source: &ZwpPrimarySelectionSourceV1) {
        if self.primary.as_ref().is_some_and(|(s, _)| s.inner() == source) {
            self.primary = None;
        }
    }
}

impl ProvidesRegistryState for WlState {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

sctk::delegate_registry!(WlState);
sctk::delegate_dispatch2!(WlState);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn botones() {
        assert_eq!(map_button(BTN_LEFT), Button::Left);
        assert_eq!(map_button(BTN_SIDE), Button::Back);
        assert_eq!(map_button(BTN_EXTRA), Button::Forward);
        assert_eq!(map_button(0x120), Button::Other(0x120));
    }

    #[test]
    fn acciones_dnd() {
        assert_eq!(wl_to_action(WlDnd::Move, DndAction::Copy), Some(DndAction::Move));
        assert_eq!(wl_to_action(WlDnd::Copy, DndAction::Link), Some(DndAction::Link));
        assert_eq!(wl_to_action(WlDnd::Ask, DndAction::Copy), Some(DndAction::Ask));
        assert_eq!(wl_to_action(WlDnd::empty(), DndAction::Copy), None);
        assert_eq!(action_to_wl(DndAction::Move).1, WlDnd::Move);
        assert!(action_to_wl(DndAction::Ask).0.contains(WlDnd::Ask));
    }

    #[test]
    fn rgba_a_shm_premultiplica() {
        let src = [255u8, 0, 0, 128, 10, 20, 30, 255];
        let mut dst = [0u8; 8];
        rgba_to_shm(&src, &mut dst);
        assert_eq!(&dst[..4], &[0, 0, 128, 128]);
        assert_eq!(&dst[4..], &[30, 20, 10, 255]);
    }
}

/// La extensión de archivo para una imagen `image/<tipo>`.
fn image_ext(mime: &str) -> String {
    let sub = mime.strip_prefix("image/").unwrap_or("png");
    let sub = sub.split(';').next().unwrap_or("png").trim();
    match sub {
        "jpeg" | "pjpeg" => "jpg".into(),
        "svg+xml" => "svg".into(),
        "x-icon" | "vnd.microsoft.icon" => "ico".into(),
        s if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric()) => s.to_ascii_lowercase(),
        _ => "png".into(),
    }
}

#[cfg(test)]
mod imagen {
    #[test]
    fn extension_de_la_imagen() {
        assert_eq!(super::image_ext("image/png"), "png");
        assert_eq!(super::image_ext("image/jpeg"), "jpg");
        assert_eq!(super::image_ext("image/webp"), "webp");
        assert_eq!(super::image_ext("image/svg+xml"), "svg");
        assert_eq!(super::image_ext("image/../x"), "png");
    }
}
