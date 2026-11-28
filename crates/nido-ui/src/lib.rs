//! # nido-ui
//!
//! Widgets retenidos sobre `nido-px`. No sabe nada de Wayland: recibe
//! [`UiEvent`](nido_core::input::UiEvent)s y devuelve [`Response`]s.
//!
//! **Regla de oro: los widgets nunca escriben el [`State`].** Lo leen para pintarse y
//! devuelven acciones (`ActionId` + `ActionArgs`) que el binario despacha por el
//! [`Registry`](nido_core::Registry). Así un clic, un atajo y un plugin hacen exactamente lo
//! mismo.
//!
//! Lo único que un widget guarda por su cuenta es estado **efímero de interacción**: hover,
//! texto a medio escribir, el rectángulo elástico, el arrastre en curso, la posición de una
//! animación.
//!
//! **Contrato congelado (ola 0).** W2-1 implementa el núcleo (árbol, layout, foco, hit-test);
//! W2-2…W2-5 los widgets concretos contra estos traits.

use nido_core::action::{ActionArgs, ActionId, ActionQuery};
use nido_core::config::{InputContext, Keymap, Layout, Menus};
use nido_core::entry::Entry;
use nido_core::event::PreviewContent;
use nido_core::geom::{Point, Rect, Size};
use nido_core::ids::{ColumnId, SurfaceId, WindowId};
use nido_core::input::DndAction;
use nido_core::input::{HitTarget, UiEvent};
use nido_core::state::MenuContext;
use nido_core::state::State;
use nido_px::{Canvas, Icons, TextEngine};
use nido_theme::Theme;
use std::path::PathBuf;

pub mod controls;

/// Restricciones de layout: el widget elige su tamaño entre `min` y `max`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Constraints {
    pub min: Size,
    pub max: Size,
}

impl Constraints {
    pub fn tight(s: Size) -> Self {
        Constraints { min: s, max: s }
    }

    pub fn loose(max: Size) -> Self {
        Constraints { min: Size::default(), max }
    }

    pub fn clamp(&self, s: Size) -> Size {
        Size::new(s.w.clamp(self.min.w, self.max.w), s.h.clamp(self.min.h, self.max.h))
    }
}

/// Lo compartido que necesitan los widgets en cada fase.
pub struct Cx<'a> {
    pub state: &'a State,
    pub window: WindowId,
    pub theme: &'a Theme,
    pub layout: &'a Layout,
    pub menus: &'a Menus,
    pub keymap: &'a Keymap,
    pub text: &'a mut TextEngine,
    pub icons: &'a mut Icons,
    /// Títulos, atenuado y lista de acciones (el `Registry`, de solo lectura).
    pub actions: &'a dyn ActionQuery,
    /// Miniaturas ya listas (las llena el binario con `Event::ThumbReady`).
    pub thumbs: &'a dyn ThumbSource,
    /// Previews del panel de vista previa.
    pub previews: &'a dyn PreviewSource,
    /// Columnas y entradas de menú de plugins (el binario lo implementa sobre `nido-lua`).
    pub plugins: &'a mut dyn PluginSource,
    /// Hora del evento o del cuadro, en ms (para doble clic y animaciones).
    pub now_ms: u32,
}

/// De dónde saca la UI las miniaturas. La implementa el binario.
pub trait ThumbSource {
    fn get(&self, path: &std::path::Path, size_px: u32) -> Option<nido_core::image::SharedImage>;
    /// Pedirla si no está (manda `Command::Thumb`). Idempotente.
    fn want(&self, path: &std::path::Path, size_px: u32);
}

/// De dónde saca la UI los previews. La implementa el binario (integrados + `nido-lua`).
pub trait PreviewSource {
    /// Lo último que llegó para esta ruta, si llegó algo (`Pending` mientras se prepara).
    fn get(&self, path: &std::path::Path) -> Option<PreviewContent>;
    /// Pedirlo si no está (manda `Command::Preview`). Idempotente.
    fn want(&self, path: &std::path::Path, mime: Option<&str>, width: u32, height: u32);
}

/// Una columna de plugin, como la ve la UI.
#[derive(Clone, Debug, PartialEq)]
pub struct ColumnInfo {
    pub id: ColumnId,
    pub title: String,
    pub width: f32,
}

/// Una entrada de menú agregada por un plugin.
#[derive(Clone, Debug, PartialEq)]
pub struct PluginMenuEntry {
    pub context: MenuContext,
    pub item: nido_core::config::MenuItem,
}

/// Lo que aportan los plugins a la UI. La implementa el binario sobre `nido_lua::Host`.
pub trait PluginSource {
    fn columns(&self) -> Vec<ColumnInfo>;
    /// El valor de una columna de plugin para una entrada (cacheado por `(columna, path, mtime)`).
    fn column_value(&mut self, col: &ColumnId, e: &Entry) -> Option<String>;
    /// Lo que va en `{ special = "plugins" }` de un menú de este contexto.
    fn menu_items(&self, ctx: MenuContext) -> Vec<PluginMenuEntry>;
}

/// Lo que devuelve un widget al recibir un evento.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Response {
    /// Acciones a despachar, en orden.
    pub actions: Vec<(ActionId, ActionArgs)>,
    /// Región lógica a redibujar.
    pub damage: Option<Rect>,
    /// Hay que rehacer el layout (cambió el tamaño de algo).
    pub relayout: bool,
    /// El evento se consumió: no sigue a otros widgets.
    pub consumed: bool,
    /// Pedidos a la plataforma que no son acciones.
    pub platform: Vec<PlatformRequest>,
}

impl Response {
    pub fn consumed() -> Self {
        Response { consumed: true, ..Default::default() }
    }

    pub fn action(id: ActionId, args: ActionArgs) -> Self {
        Response { actions: vec![(id, args)], consumed: true, ..Default::default() }
    }

    pub fn repaint(r: Rect) -> Self {
        Response { damage: Some(r), consumed: true, ..Default::default() }
    }

    /// Junta dos respuestas.
    pub fn merge(mut self, o: Response) -> Self {
        self.actions.extend(o.actions);
        self.damage = match (self.damage, o.damage) {
            (Some(a), Some(b)) => Some(a.union(&b)),
            (a, b) => a.or(b),
        };
        self.relayout |= o.relayout;
        self.consumed |= o.consumed;
        self.platform.extend(o.platform);
        self
    }
}

/// Cosas que solo puede hacer la plataforma (`nido-wl`). El binario las ejecuta.
#[derive(Clone, Debug, PartialEq)]
pub enum PlatformRequest {
    /// Empezar a arrastrar estos archivos hacia afuera o dentro de nido.
    StartDrag {
        paths: Vec<PathBuf>,
        icon: Option<nido_core::image::SharedImage>,
    },
    /// Forma del cursor (nombres de `cursor-shape-v1`: `default`, `pointer`, `text`,
    /// `col-resize`, `grabbing`, `wait`…).
    Cursor(&'static str),
    /// Abrir un popup (menú contextual, autocompletado) anclado a `anchor` (lógico, en la
    /// ventana), de tamaño `size`. `key` lo elige la UI y vuelve en `SurfaceId::Popup`.
    OpenPopup {
        key: u32,
        anchor: Rect,
        size: Size,
    },
    ClosePopup {
        key: u32,
    },
    /// Mientras llega un arrastre desde afuera: qué se aceptaría bajo el puntero.
    /// `accept = None` = aquí no se puede soltar.
    DndFeedback {
        accept: Option<String>,
        action: DndAction,
    },
    /// Pedir el foco del teclado para un campo de texto (activa el IME).
    TextInput {
        active: bool,
        cursor: Rect,
    },
    /// Despertar en `ms` para una animación o el parpadeo del cursor. Sin esto no hay timers.
    WakeIn {
        ms: u32,
    },
}

/// Un widget.
pub trait Widget {
    /// Calcula el tamaño y la posición de los hijos. Se llama solo si algo pidió `relayout`.
    fn layout(&mut self, c: Constraints, cx: &mut Cx) -> Size;

    /// Dibuja dentro de `bounds` (ya posicionado por el padre). Solo se llama si `bounds`
    /// toca el daño del cuadro.
    fn paint(&mut self, canvas: &mut Canvas, bounds: Rect, cx: &mut Cx);

    /// Procesa un evento. Las posiciones de `ev` son relativas a la ventana; `bounds` dice
    /// dónde está el widget.
    fn event(&mut self, ev: &UiEvent, bounds: Rect, cx: &mut Cx) -> Response;

    /// Qué hay en `p`, para `keymap.toml` (`mouse:middle@entry`) y para elegir el menú.
    fn hit(&self, _p: Point, _bounds: Rect) -> Option<HitTarget> {
        None
    }

    /// En qué contexto de teclado está este widget si tiene el foco.
    fn input_context(&self) -> InputContext {
        InputContext::List
    }

    /// El estado cambió (por un evento o una acción). Devuelve si hace falta rehacer layout.
    /// Aquí se invalidan cachés (orden visible, layouts de texto de entradas que cambiaron).
    fn sync(&mut self, _state: &State, _cx: &mut Cx) -> bool {
        false
    }
}

/// La ventana completa como árbol de widgets, con sus popups. W2-1 la implementa; W3-1 la usa.
///
/// Cada superficie (la ventana y cada popup abierto) tiene su propio árbol de widgets y su
/// propio `Canvas`; el binario llama a `event`/`paint` con la superficie correspondiente.
pub struct Ui {
    _private: (),
}

impl Ui {
    /// Arma el árbol a partir del estado y de `layout.toml`.
    pub fn new(_state: &State, _window: WindowId, _cx: &mut Cx) -> Self {
        todo!("W2-1")
    }

    /// Procesa un evento: primero el keymap (atajos y botones del mouse según la zona del
    /// hit-test), después los widgets.
    ///
    /// Orden: primero los widgets que capturan texto (campo con foco, type-ahead con algo
    /// escrito: ahí backspace borra), después el keymap (la UI agrega `pane`/`entry` a los args
    /// según el hit-test), después el resto de los widgets.
    pub fn event(&mut self, _surface: SurfaceId, _ev: &UiEvent, _cx: &mut Cx) -> Response {
        todo!("W2-1")
    }

    /// La plataforma abrió el popup pedido con `PlatformRequest::OpenPopup { key }`.
    pub fn popup_opened(&mut self, _key: u32) {
        todo!("W2-1")
    }

    /// El compositor cerró el popup (clic afuera, escape).
    pub fn popup_closed(&mut self, _key: u32) {
        todo!("W2-1")
    }

    /// Avisar que el estado cambió.
    pub fn sync(&mut self, _state: &State, _cx: &mut Cx) {
        todo!("W2-1")
    }

    /// Dibuja lo dañado. Devuelve el daño físico para la superficie.
    pub fn paint(&mut self, _surface: SurfaceId, _canvas: &mut Canvas, _cx: &mut Cx) -> Vec<(i32, i32, i32, i32)> {
        todo!("W2-1")
    }

    /// Hay algo pendiente de dibujar.
    pub fn needs_paint(&self, _surface: SurfaceId) -> bool {
        todo!("W2-1")
    }
}
