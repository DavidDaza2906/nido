//! Los puntos de enganche de los módulos del binario (contrato con W3-2…W3-8).
//!
//! Cada módulo (`places`, `tabs`, `dnd`, `clip`, `dialogs`, `menus`, `preview`) es un struct
//! que implementa [`Module`]. `app.rs` los llama en lugares fijos; ningún módulo necesita
//! editar otro archivo del binario para hacer su trabajo. Todos los métodos tienen una
//! implementación por defecto que no hace nada, así un módulo implementa solo lo que usa.
//!
//! Lo que un módulo recibe:
//! - [`Hx`]: el estado (solo lectura), el registro de acciones, los recursos de pintado
//!   ([`Res`]), la plataforma y el sumidero de comandos. `hx.cx()` arma el `nido_ui::Cx`.
//! - `&mut Ui` de la ventana cuando corresponde: para enchufar widgets (`Ui::plug`, los
//!   factories), abrir popups (`Ui::open_popup`), dañar, enfocar.
//!
//! Lo que un módulo devuelve: una [`Response`] de `nido-ui`. Sus `actions` se despachan por el
//! `Registry` (así el módulo **nunca** muta el `State` directamente) y sus `platform` se
//! ejecutan como cualquier otro pedido (pasando otra vez por [`Module::request`] de todos los
//! módulos).
//!
//! ## Orden de llamada (ver `App`)
//!
//! | Momento | Método |
//! |---|---|
//! | se crea la `Ui` de una ventana | [`Module::setup`] |
//! | después de cada `Ui::sync` (algo cambió) | [`Module::sync`] |
//! | entrada de la plataforma, **antes** de la `Ui` | [`Module::input`] (`Some` = consumida) |
//! | entrada de la plataforma, **después** de la `Ui` | [`Module::after_input`] |
//! | evento de un servicio, antes de `State::apply` | [`Module::event`] |
//! | comando, antes del `Router` | [`Module::command`] (`None` = lo atendió el módulo) |
//! | pedido a la plataforma | [`Module::request`] (`None` = lo atendió el módulo) |
//! | popup que la `Ui` no conoce | [`Module::owns_popup`] → `popup_event` / `popup_paint` / `popup_closed` |
//! | venció un `WakeIn` | [`Module::wake`] |
//! | se cierra una ventana | [`Module::window_closed`] |
//!
//! Claves de popup: la `Ui` usa claves chicas (desde 1). Cada módulo elige un rango propio
//! alto (ver las constantes `*_POPUP_BASE` de cada módulo) para no chocar.

use crate::plat::Plat;
use crate::res::Res;
use nido_core::command::{Command, CommandSink};
use nido_core::event::{Event, EventSink};
use nido_core::ids::{SurfaceId, WindowId};
use nido_core::input::UiEvent;
use nido_core::{Registry, State};
use nido_px::Canvas;
use nido_ui::{Cx, PlatformRequest, Response, Ui};

/// Lo que ve un módulo en cada llamada.
pub struct Hx<'a> {
    pub state: &'a State,
    pub registry: &'a Registry,
    pub res: &'a mut Res,
    pub plat: &'a mut dyn Plat,
    /// Para mandar comandos a los servicios (se enrutan al terminar la vuelta). Solo desde el
    /// hilo de la UI: un comando encolado desde otro hilo no despierta al bucle.
    pub cmd: &'a CommandSink,
    /// Para devolver resultados desde un hilo propio: un `Event` mandado aquí despierta al
    /// bucle y llega a [`Module::event`] de todos los módulos (y después a `State::apply`).
    pub events: &'a EventSink,
    /// La ventana de la llamada (la del foco si el evento no es de una ventana).
    pub window: WindowId,
    /// La superficie de la llamada (la ventana, o el popup donde ocurrió el evento).
    pub surface: SurfaceId,
    /// Hora monótona en ms desde que arrancó la app.
    pub now_ms: u32,
}

impl Hx<'_> {
    /// El contexto de la UI para esta ventana.
    pub fn cx(&mut self) -> Cx<'_> {
        crate::res::cx(self.state, self.registry, self.res, self.window, self.now_ms)
    }
}

/// Un módulo del binario. Ver la tabla de arriba.
pub trait Module {
    /// Nombre para logs.
    fn name(&self) -> &'static str;

    /// Se creó la `Ui` de una ventana: enchufar widgets, factories.
    fn setup(&mut self, _ui: &mut Ui, _hx: &mut Hx) {}

    /// El estado cambió y la `Ui` ya se sincronizó.
    fn sync(&mut self, _ui: &mut Ui, _hx: &mut Hx) -> Response {
        Response::default()
    }

    /// Entrada de la plataforma antes de que la vea la `Ui`. `Some` = el módulo la consumió (la
    /// `Ui` no la ve).
    fn input(&mut self, _surface: SurfaceId, _ev: &UiEvent, _ui: &mut Ui, _hx: &mut Hx) -> Option<Response> {
        None
    }

    /// Entrada de la plataforma después de la `Ui`, con lo que ella respondió.
    fn after_input(
        &mut self,
        _surface: SurfaceId,
        _ev: &UiEvent,
        _r: &Response,
        _ui: &mut Ui,
        _hx: &mut Hx,
    ) -> Response {
        Response::default()
    }

    /// Un evento de servicio, antes de aplicarlo al estado. Se aplica igual.
    fn event(&mut self, _ev: &Event, _hx: &mut Hx) {}

    /// Un comando antes del `Router`. Devolver `None` si el módulo lo atendió.
    fn command(&mut self, cmd: Command, _hx: &mut Hx) -> Option<Command> {
        Some(cmd)
    }

    /// Un pedido a la plataforma. Devolver `None` si el módulo lo atendió (o lo reemplazó por
    /// llamadas a `hx.plat`); `Some` para que siga (puede venir modificado).
    fn request(&mut self, req: PlatformRequest, _ui: &mut Ui, _hx: &mut Hx) -> Option<PlatformRequest> {
        Some(req)
    }

    /// Si un popup (que la `Ui` no conoce) es de este módulo.
    fn owns_popup(&self, _window: WindowId, _key: u32) -> bool {
        false
    }

    /// Un evento de un popup propio (posiciones relativas al popup).
    fn popup_event(&mut self, _key: u32, _ev: &UiEvent, _ui: &mut Ui, _hx: &mut Hx) -> Response {
        Response::default()
    }

    /// Pintar un popup propio. El lienzo ya tiene el tamaño del popup y el fondo pintado.
    fn popup_paint(&mut self, _key: u32, _canvas: &mut Canvas, _hx: &mut Hx) {}

    /// El compositor cerró un popup propio.
    fn popup_closed(&mut self, _key: u32, _ui: &mut Ui, _hx: &mut Hx) -> Response {
        Response::default()
    }

    /// Venció un `WakeIn` de la ventana.
    fn wake(&mut self, _ui: &mut Ui, _hx: &mut Hx) -> Response {
        Response::default()
    }

    /// Se cerró una ventana: soltar lo que se guardaba de ella.
    fn window_closed(&mut self, _window: WindowId) {}
}
