//! La app: estado, acciones, servicios, UI de cada ventana y los módulos de [`hooks`].
//!
//! No sabe nada de calloop ni de Wayland: recibe [`Msg`] (eventos de servicios, pedidos del
//! portal…) y [`WlEvent`] de afuera, y habla con la plataforma por [`Plat`]. Así la misma app
//! corre en la sesión real (`run.rs`), en `nido shot` y en los tests de integración.
//!
//! Una vuelta del bucle:
//! 1. llega algo (`on_msg`, `on_wl`): un evento se aplica con `State::apply`; una entrada va
//!    a los módulos y a la `Ui` de su ventana, y las acciones que devuelve se despachan;
//! 2. [`App::flush`]: acciones de plugins, ventanas que abrir o cerrar, `Ui::sync` + los
//!    `sync` de los módulos, `Watch`/`Unwatch`, comandos al `Router`, y al final pintar lo
//!    dañado de cada superficie que no esté esperando su `Frame`.
//!
//! Memoria (W4-3): en la sesión real el lienzo no tiene píxeles propios; anota el cuadro y lo
//! rasteriza directo en el buffer shm de `nido-wl` ([`Plat::present_with`]), así hay **una**
//! copia del cuadro. Cuando una superficie queda quieta, `nido-wl` devuelve las páginas del
//! buffer de repuesto ([`Plat::release_spare`]). Las miniaturas viven en una LRU que protege lo
//! dibujado en el último cuadro (`nido_thumbs::Memoria`).

use crate::chrome::Chrome;
use crate::clip::Clip;
use crate::dialogs::Dialogs;
use crate::dnd::Dnd;
use crate::hooks::{Hx, Module};
use crate::menus::Menus;
use crate::places::Places;
use crate::plat::{Plat, Presented, WindowOptions};
use crate::preview::{PreviewPanel, Previews};
use crate::res::{self, Res};
use crate::sources::{Plugins, Thumbs};
use crate::tabs::Tabs;
use crate::views::Views;
use crate::watch::Watches;
use nido_core::action::{ActionArgs, ActionError, ActionId, Ctx};
use nido_core::command::{Command, CommandSink};
use nido_core::event::{ConfigFile, Event, EventSink, JobResult, NoticeLevel};
use nido_core::geom::{Rect, Size};
use nido_core::i18n::{fill, tr};
use nido_core::ids::{JobId, SurfaceId, WindowId};
use nido_core::input::UiEvent;
use nido_core::location::Location;
use nido_core::state::{Pane, Panes, PickResult, Tab, WatchKey, Window};
use nido_core::{Registry, Router, State};
use nido_lua::HostEvent;
use nido_px::{Backend, Canvas};
use nido_ui::{PlatformRequest, Response, Ui};
use nido_wl::WlEvent;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Ventanas abiertas a partir de las cuales FileManager1 (que cualquier proceso del bus puede
/// llamar) ya no abre más.
pub const MAX_VENTANAS_FILEMANAGER: usize = 32;

/// Lo que llega al hilo de la UI desde otros hilos.
#[derive(Debug)]
pub enum Msg {
    Event(Box<Event>),
    /// Un hilo auxiliar de un widget (autocompletado de la barra de ruta) tiene algo listo.
    Poll,
    Portal(Box<nido_portal::Request>),
    /// El portal cerró un pedido sin respuesta: cerrar su ventana.
    PortalClosed(WindowId),
    Quit,
    /// Se instaló otro binario encima del que corre (`nido --portal`): terminar en cuanto no
    /// haya ventanas, para que D-Bus abra el nuevo con el próximo pedido.
    BinaryReplaced,
}

/// Cómo se le hace llegar un [`Msg`] al hilo de la UI (un canal de calloop en la app real,
/// un `mpsc` en `nido shot` y en los tests). Se puede llamar desde cualquier hilo.
pub type Mailbox = Arc<dyn Fn(Msg) + Send + Sync>;

/// Qué servicios se registran en el `Router`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Services {
    /// Todos (la app de verdad).
    All,
    /// Solo listar y resolver MIME (`nido shot --dir`).
    ListOnly,
    /// Ninguno (tests que solo prueban estado y UI).
    None,
}

/// Un `WakeIn` de esto o menos es un cuadro de animación (la UI pide 16 ms): se atiende con el
/// `Frame` del compositor. Los más largos (tooltip, cursor) siguen con timer.
const ANIM_FRAME_MS: u32 = 16;

pub struct Options {
    /// Carpeta de configuración; `None` = solo los valores por defecto.
    pub config_dir: Option<PathBuf>,
    pub services: Services,
    /// Cargar plugins de `config_dir/plugins` si existe.
    pub plugins: bool,
    /// Modo portal: seguir vivo sin ventanas.
    pub portal: bool,
    /// Modo `--pick`: imprimir el resultado en stdout.
    pub pick_stdout: bool,
    /// Con `pick_stdout`, separar con NUL (`--print0`).
    pub pick_print0: bool,
    /// Cuándo arrancó el proceso (para medir el primer cuadro).
    pub started: Instant,
    /// Imprimir tiempos en stderr (`NIDO_TIEMPOS=1`).
    pub timings: bool,
    /// Aplicar `general.language` al arrancar y al recargar (global del proceso: las pruebas no).
    pub language: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            config_dir: None,
            services: Services::None,
            plugins: false,
            portal: false,
            pick_stdout: false,
            pick_print0: false,
            started: Instant::now(),
            language: false,
            timings: false,
        }
    }
}

/// Todos los módulos del binario, en el orden en que se los llama.
pub struct Mods {
    pub views: Views,
    pub chrome: Chrome,
    pub places: Places,
    pub tabs: Tabs,
    pub dnd: Dnd,
    pub clip: Clip,
    pub dialogs: Dialogs,
    pub menus: Menus,
    pub preview: PreviewPanel,
}

impl Mods {
    fn list(&mut self) -> [&mut dyn Module; 9] {
        [
            &mut self.views,
            &mut self.chrome,
            &mut self.places,
            &mut self.tabs,
            &mut self.dnd,
            &mut self.clip,
            &mut self.dialogs,
            &mut self.menus,
            &mut self.preview,
        ]
    }

    fn owner(&mut self, window: WindowId, key: u32) -> Option<usize> {
        self.list().iter().position(|m| m.owns_popup(window, key))
    }
}

/// Un popup de un módulo (la `Ui` no lo conoce).
struct ModPopup {
    owner: usize,
    dirty: bool,
}

/// Una ventana abierta.
struct Win {
    id: WindowId,
    ui: Ui,
    canvases: HashMap<SurfaceId, (Canvas, (u32, u32, f32))>,
    /// Superficies que presentaron y esperan su `Frame`.
    frames: HashSet<SurfaceId>,
    mod_popups: HashMap<u32, ModPopup>,
    /// Pánicos seguidos al pintar (ver `render`).
    paint_panics: u8,
    title: String,
    /// Sin compositor: cuándo vence el próximo `WakeIn`.
    wake_at: Option<u32>,
    /// Una animación pidió el próximo cuadro: se despierta con el `Frame` del compositor (al
    /// ritmo del monitor: 60, 144, 180 Hz…) en vez de con un timer.
    wake_on_frame: bool,
    /// El compositor ya configuró la ventana (antes, `present` se ignora).
    ready: bool,
}

/// Un `Hx` armado con los campos de la app (préstamos disjuntos).
macro_rules! hx {
    ($s:ident, $w:expr, $surf:expr, $now:expr) => {
        Hx {
            state: &$s.state,
            registry: &$s.registry,
            res: &mut $s.res,
            plat: &mut *$s.plat,
            cmd: &$s.cmd,
            events: &$s.out,
            window: $w,
            surface: $surf,
            now_ms: $now,
        }
    };
}

pub struct App {
    pub state: State,
    pub registry: Registry,
    pub res: Res,
    pub plat: Box<dyn Plat>,
    pub mods: Mods,
    router: Router,
    out: EventSink,
    cmd: CommandSink,
    cmds: Arc<Mutex<VecDeque<Command>>>,
    events: VecDeque<Event>,
    watches: Watches,
    wins: Vec<Win>,
    opts: Options,
    config_dir: Option<PathBuf>,
    loaded: nido_config::Loaded,
    /// El orden guardado en `orden.toml` (el último que se eligió).
    saved_sort: Option<nido_core::sort::Sort>,
    /// El `State::folder_color` ya aplicado a los iconos.
    applied_folder_color: Option<String>,
    /// Renombrados y movidos que se llevan el color de una carpeta.
    colores: crate::colores::Seguimiento,
    t0: Instant,
    dirty: bool,
    /// Trabajos que avisaron `UndoPushed` (su dueño en el `Router` se recuerda para `Undo`).
    undoable: HashSet<JobId>,
    replies: HashMap<WindowId, nido_portal::Reply>,
    mailbox: Mailbox,
    host_seen: HashMap<WindowId, (Option<Location>, usize)>,
    /// Resultado de `--pick` (lo lee `main` para el código de salida).
    pub pick_result: Option<PickResult>,
    /// Cuánto tardó el primer cuadro presentado (desde `Options::started`).
    pub first_frame: Option<Duration>,
    /// Cuánto tardó el primer cuadro presentado con entradas en algún panel (el primero puede
    /// salir antes de que llegue el listado).
    pub first_listed: Option<Duration>,
    /// Algo pidió terminar (última ventana cerrada, `Msg::Quit`).
    pub exit: bool,
    /// Llegó `Msg::BinaryReplaced`.
    pub binary_replaced: bool,
    /// Copia de cada comando enrutado, si se pidió con [`App::record_routed`] (tests).
    pub routed: Vec<Command>,
    record: bool,
    /// Pasó algo que suelta mucha memoria (listados, miniaturas): conviene devolverla al
    /// sistema cuando todo se calme (ver `run.rs`).
    pub trim_hint: bool,
    had_windows: bool,
}

/// Tiempo máximo del primer cuadro en la sesión real (PLAN.md §1), solo para el aviso.
const FIRST_FRAME_BUDGET_MS: u128 = 100;

impl App {
    /// Una app sin ventanas. Después: [`App::open`] o [`App::set_state`], y [`App::flush`].
    pub fn new(opts: Options, plat: Box<dyn Plat>, mailbox: Mailbox) -> App {
        let t0 = Instant::now();
        let (mut loaded, problems) = match &opts.config_dir {
            Some(d) => nido_config::load(d),
            None => (nido_config::Loaded::default(), vec![]),
        };
        if opts.language {
            nido_core::i18n::set_language(&loaded.config.general.language);
        }
        // El último orden que se eligió (Ordenar por, ascendente/descendente) manda sobre el
        // de `config.toml`.
        let saved_sort = opts.config_dir.as_deref().and_then(crate::orden::leer);
        if let Some(s) = &saved_sort {
            loaded.config.general.sort = s.clone();
        }
        let cmds: Arc<Mutex<VecDeque<Command>>> = Arc::default();
        let q = cmds.clone();
        let cmd = CommandSink::new(move |c| {
            if let Ok(mut q) = q.lock() {
                q.push_back(c);
            }
        });
        let mb = mailbox.clone();
        let out = EventSink::new(move |e| mb(Msg::Event(Box::new(e))));

        let mut registry = Registry::new();
        nido_actions::register_builtin(&mut registry);

        let mut router = Router::new();
        match opts.services {
            Services::All => {
                let devices = nido_devices::DevicesService::new();
                devices.start(&out);
                router
                    .add(nido_trash::TrashService::new())
                    .add(nido_fs::FsService::new())
                    .add(nido_ops::OpsService::new())
                    .add(
                        nido_thumbs::ThumbsService::new()
                            .con_modo(loaded.config.thumbnails.mode, loaded.config.thumbnails.max_file_mb)
                            .con_solo_local(loaded.config.thumbnails.local_only),
                    )
                    .add(nido_open::OpenService::new().with_terminal(loaded.config.general.terminal.clone()))
                    .add(devices);
            }
            Services::ListOnly => {
                router.add(nido_fs::FsService::new()).add(nido_open::OpenService::new());
            }
            Services::None => {}
        }

        let real = opts.services != Services::None;
        let mut thumbs = Thumbs::new(real.then(|| cmd.clone()));
        thumbs.enabled = loaded.config.thumbnails.enabled && opts.services == Services::All;
        let previews = Previews::new(real.then(|| cmd.clone()), real.then(|| out.clone()));
        let mut res = Res::new(
            loaded
                .theme
                .clone()
                .with_background_opacity(loaded.config.general.background_opacity)
                .with_sidebar_opacity(loaded.config.general.sidebar_opacity)
                .with_inner_radius(crate::corners::inner_radius(loaded.config.general.inner_radius)),
            loaded.menus.clone(),
            loaded.keymap.combined(Default::default()),
            thumbs,
            previews,
        );
        res.icons.set_builtin(loaded.config.general.icon_style == nido_core::config::IconStyle::Nido);

        // Plugins: solo si existe la carpeta (LuaJIT no se carga si no hay nada que correr).
        if opts.plugins
            && let Some(dir) = opts.config_dir.as_ref().map(|d| d.join("plugins")).filter(|d| d.is_dir())
        {
            let p = &loaded.config.plugins;
            let host =
                nido_lua::Host::load(&dir, &p.disabled, p.call_timeout_ms, &mut registry, cmd.clone(), out.clone());
            res.keymap = loaded.keymap.combined(host.keybinds());
            res.plugins = Plugins { host: Some(host) };
        }

        let mb = mailbox.clone();
        let waker: nido_ui::controls::pathbar::Waker = Arc::new(move || mb(Msg::Poll));
        let mods = Mods {
            views: Views::default(),
            chrome: Chrome::new(Some(waker), opts.services == Services::All),
            places: Places::default(),
            tabs: Tabs::default(),
            dnd: Dnd::default(),
            clip: Clip::default(),
            dialogs: Dialogs::default(),
            menus: Menus::default(),
            preview: PreviewPanel::default(),
        };

        let mut state = State::new(Location::local("/"), loaded.config.clone(), effective_layout(&loaded));
        state.windows.clear();
        if let Some(d) = opts.config_dir.as_deref() {
            state.folder_colors = crate::colores::leer(d);
        }

        let mut events = VecDeque::new();
        for p in problems {
            events.push_back(Event::ConfigError { file: p.kind, line: p.line, message: p.message });
        }

        let mut app = App {
            state,
            registry,
            res,
            plat,
            mods,
            router,
            out,
            cmd,
            cmds,
            events,
            watches: Watches::new(),
            wins: vec![],
            config_dir: opts.config_dir.clone(),
            opts,
            loaded,
            saved_sort,
            applied_folder_color: None,
            colores: Default::default(),
            t0,
            dirty: true,
            undoable: HashSet::new(),
            replies: HashMap::new(),
            mailbox,
            host_seen: HashMap::new(),
            pick_result: None,
            first_frame: None,
            first_listed: None,
            exit: false,
            binary_replaced: false,
            trim_hint: false,
            routed: vec![],
            record: false,
            had_windows: false,
        };
        app.emit(HostEvent::Startup);
        app
    }

    /// Ms desde que arrancó la app.
    pub fn now(&self) -> u32 {
        self.t0.elapsed().as_millis().min(u32::MAX as u128) as u32
    }

    pub fn events(&self) -> EventSink {
        self.out.clone()
    }

    pub fn mailbox(&self) -> Mailbox {
        self.mailbox.clone()
    }

    /// Una ventana nueva con una pestaña por ubicación. Devuelve su id.
    pub fn open(&mut self, locs: Vec<Location>, pick: Option<nido_core::state::Pick>) -> WindowId {
        let mut locs = locs.into_iter();
        let first = locs.next().unwrap_or_else(|| Location::Local(home()));
        let (cfg, lay) = (&self.state.config, &self.state.layout);
        let mut w = Window::new(first, cfg, lay);
        for l in locs {
            w.tabs.push(Tab { id: nido_core::ids::TabId::fresh(), panes: Panes::Single(Pane::new(l, cfg, lay)) });
        }
        // `start_split`: la primera pestaña, dividida en dos paneles en la misma carpeta (no en
        // un diálogo de archivos).
        if cfg.general.start_split && pick.is_none() {
            let t = &mut w.tabs[0];
            if let Panes::Single(p) = &t.panes {
                let right = Pane::new(p.location.clone(), cfg, lay);
                let old = std::mem::replace(&mut t.panes, Panes::Single(Pane::new(Location::Trash, cfg, lay)));
                if let Panes::Single(left) = old {
                    t.panes = Panes::Split { left, right, focus: nido_core::state::Side::Left, ratio: 0.5 };
                }
            }
        }
        w.pick = pick;
        let id = w.id;
        let lists: Vec<Command> = w.tabs.iter().flat_map(|t| t.panes.iter()).filter_map(|p| p.list_command()).collect();
        self.state.windows.push(w);
        // Los `Watch` (en `flush`) van antes que estos `List`.
        for c in lists {
            self.cmd.send(c);
        }
        self.dirty = true;
        id
    }

    /// Reemplaza el estado entero (fixture de `nido shot --state`).
    pub fn set_state(&mut self, mut s: State) {
        s.reindex();
        for w in &self.wins {
            self.plat.close_window(w.id);
        }
        self.wins.clear();
        self.state = s;
        self.dirty = true;
    }

    /// La `Ui` de una ventana (tests y `shot`).
    pub fn ui(&self, w: WindowId) -> Option<&Ui> {
        self.wins.iter().find(|x| x.id == w).map(|x| &x.ui)
    }

    pub fn ui_mut(&mut self, w: WindowId) -> Option<&mut Ui> {
        self.wins.iter_mut().find(|x| x.id == w).map(|x| &mut x.ui)
    }

    /// El lienzo de una superficie (lo último pintado).
    pub fn canvas(&self, s: SurfaceId) -> Option<&Canvas> {
        self.wins.iter().find(|x| x.id == s.window())?.canvases.get(&s).map(|(c, _)| c)
    }

    pub fn canvas_mut(&mut self, s: SurfaceId) -> Option<&mut Canvas> {
        self.wins.iter_mut().find(|x| x.id == s.window())?.canvases.get_mut(&s).map(|(c, _)| c)
    }

    /// Las superficies de popup abiertas de una ventana: `(key, ancla en la ventana o en el
    /// padre, tamaño)`; los de la `Ui` primero.
    pub fn popups(&self, w: WindowId) -> Vec<(u32, Rect, Size)> {
        let Some(win) = self.wins.iter().find(|x| x.id == w) else { return vec![] };
        let mut v: Vec<(u32, Rect, Size)> =
            win.ui.popups().into_iter().filter(|p| p.3).map(|(k, a, s, _)| (k, a, s)).collect();
        let mut m: Vec<u32> = win.mod_popups.keys().copied().collect();
        m.sort();
        for k in m {
            let (pw, ph, sc) = self.plat.buffer_size(SurfaceId::Popup { window: w, key: k });
            v.push((k, Rect::default(), Size::new(pw as f32 / sc, ph as f32 / sc)));
        }
        v
    }

    fn win_idx(&self, w: WindowId) -> Option<usize> {
        self.wins.iter().position(|x| x.id == w)
    }

    /// Si cambió el orden del panel con foco, lo recuerda para las próximas veces (y para las
    /// pestañas nuevas).
    fn save_sort(&mut self) {
        let Some(dir) = self.config_dir.clone() else { return };
        let Some(s) = self.focused_window().and_then(|w| self.state.window(w)).map(|w| w.pane().sort.clone()) else {
            return;
        };
        let current = self.saved_sort.as_ref().unwrap_or(&self.loaded.config.general.sort);
        if *current == s {
            return;
        }
        self.saved_sort = Some(s.clone());
        self.state.config.general.sort = s.clone();
        crate::orden::guardar(dir, s);
    }

    /// Guarda `State::folder_colors` en `colores.toml`.
    fn save_folder_colors(&mut self) {
        if let Some(dir) = self.config_dir.clone() {
            crate::colores::guardar(dir, self.state.folder_colors.clone());
        }
    }

    fn focused_window(&self) -> Option<WindowId> {
        self.state.windows.iter().find(|w| w.focused).or(self.state.windows.first()).map(|w| w.id)
    }

    // ------------------------------------------------------------------ entrada de afuera

    /// Un mensaje de otro hilo.
    pub fn on_msg(&mut self, m: Msg) {
        log::trace!("msg {} ms: {m:?}", self.now());
        match m {
            Msg::Event(e) => self.on_event(*e),
            Msg::Poll => {
                let now = self.now();
                for i in 0..self.wins.len() {
                    let id = self.wins[i].id;
                    let r = {
                        let win = &mut self.wins[i];
                        let mut hx = hx!(self, id, SurfaceId::Window(id), now);
                        self.mods.chrome.poll(&mut win.ui, &mut hx)
                    };
                    self.respond(id, SurfaceId::Window(id), r);
                }
            }
            Msg::Portal(r) => self.portal(*r),
            Msg::PortalClosed(w) => {
                self.replies.remove(&w);
                self.state.windows.retain(|x| x.id != w);
                self.dirty = true;
            }
            Msg::Quit => self.exit = true,
            Msg::BinaryReplaced => {
                log::info!("se instaló otro binario de nido: este termina al quedar sin ventanas");
                self.binary_replaced = true;
            }
        }
    }

    /// Un evento de `nido-wl`.
    pub fn on_wl(&mut self, ev: WlEvent) {
        log::trace!("wl {} ms: {ev:?}", self.now());
        match ev {
            WlEvent::Input { surface, ev } => self.input(surface, ev),
            WlEvent::Frame(s) => {
                if let Some(i) = self.win_idx(s.window()) {
                    self.wins[i].ready = true;
                    self.wins[i].frames.remove(&s);
                    if matches!(s, SurfaceId::Window(_)) && std::mem::take(&mut self.wins[i].wake_on_frame) {
                        self.wake(s.window());
                    }
                }
            }
            WlEvent::CloseRequested(w) => self.dispatch(w, ActionId::new("win.close"), ActionArgs::new()),
            WlEvent::PopupClosed(s) => self.popup_closed(s),
            WlEvent::ClipboardFiles { paths, cut } => {
                if let Some(e) = self.mods.clip.external(paths, cut) {
                    self.on_event(e);
                }
            }
            WlEvent::ClipboardImage { bytes, ext } => {
                let e = self.mods.clip.external_image(bytes, ext);
                self.on_event(e);
            }
            WlEvent::Wake(w) => self.wake(w),
        }
    }

    /// Una entrada para una superficie.
    pub fn input(&mut self, surface: SurfaceId, ev: UiEvent) {
        let window = surface.window();
        if let SurfaceId::Window(_) = surface
            && let Some(w) = self.state.window_mut(window)
        {
            match &ev {
                UiEvent::Resize(s) => w.size = *s,
                UiEvent::Scale(s) => w.scale = *s,
                UiEvent::Focus(f) if w.focused != *f => {
                    w.focused = *f;
                    self.dirty = true;
                }
                _ => {}
            }
        }
        if self.dirty {
            self.sync();
        }
        let Some(i) = self.win_idx(window) else { return };
        if let (UiEvent::Resize(_), SurfaceId::Window(_)) = (&ev, surface) {
            self.wins[i].ready = true;
        }
        let now = self.now();
        let r = match surface {
            SurfaceId::Popup { key, .. } if !self.wins[i].ui.popups().iter().any(|p| p.0 == key) => {
                let Some(owner) = self.wins[i].mod_popups.get(&key).map(|p| p.owner) else { return };
                let win = &mut self.wins[i];
                let mut hx = hx!(self, window, surface, now);
                let r = self.mods.list()[owner].popup_event(key, &ev, &mut win.ui, &mut hx);
                if let Some(p) = win.mod_popups.get_mut(&key) {
                    p.dirty = true;
                }
                r
            }
            _ => {
                let win = &mut self.wins[i];
                let mut taken = None;
                for m in self.mods.list() {
                    let mut hx = hx!(self, window, surface, now);
                    if let Some(r) = m.input(surface, &ev, &mut win.ui, &mut hx) {
                        taken = Some(r);
                        break;
                    }
                }
                let r = match taken {
                    Some(r) => r,
                    None => {
                        let mut cx = res::cx(&self.state, &self.registry, &mut self.res, window, now);
                        win.ui.event(surface, &ev, &mut cx)
                    }
                };
                let mut more = Response::default();
                for m in self.mods.list() {
                    let mut hx = hx!(self, window, surface, now);
                    more = more.merge(m.after_input(surface, &ev, &r, &mut win.ui, &mut hx));
                }
                // Cualquier entrada puede cambiar lo que pinta un popup propio (hover…).
                for p in win.mod_popups.values_mut() {
                    p.dirty = true;
                }
                r.merge(more)
            }
        };
        self.respond(window, surface, r);
    }

    /// Venció un `WakeIn` de la ventana.
    pub fn wake(&mut self, w: WindowId) {
        let Some(i) = self.win_idx(w) else { return };
        self.wins[i].wake_at = None;
        let now = self.now();
        let r = {
            let win = &mut self.wins[i];
            let mut cx = res::cx(&self.state, &self.registry, &mut self.res, w, now);
            let mut r = win.ui.wake(&mut cx);
            for m in self.mods.list() {
                let mut hx = hx!(self, w, SurfaceId::Window(w), now);
                r = r.merge(m.wake(&mut win.ui, &mut hx));
            }
            r
        };
        self.respond(w, SurfaceId::Window(w), r);
    }

    /// Sin compositor: dispara los `WakeIn` vencidos. Devuelve si había alguno pendiente.
    pub fn fire_wakes(&mut self, now: u32) -> bool {
        let due: Vec<WindowId> =
            self.wins.iter().filter(|w| w.wake_at.is_some_and(|t| t <= now)).map(|w| w.id).collect();
        for w in &due {
            self.wake(*w);
        }
        self.wins.iter().any(|w| w.wake_at.is_some())
    }

    fn popup_closed(&mut self, s: SurfaceId) {
        let SurfaceId::Popup { window, key } = s else { return };
        let Some(i) = self.win_idx(window) else { return };
        self.wins[i].canvases.remove(&s);
        self.wins[i].frames.remove(&s);
        let now = self.now();
        let r = if let Some(p) = self.wins[i].mod_popups.remove(&key) {
            let win = &mut self.wins[i];
            let mut hx = hx!(self, window, s, now);
            self.mods.list()[p.owner].popup_closed(key, &mut win.ui, &mut hx)
        } else {
            let win = &mut self.wins[i];
            win.ui.popup_closed(key);
            win.ui.take_pending()
        };
        self.respond(window, SurfaceId::Window(window), r);
    }

    // ------------------------------------------------------------------ respuestas y acciones

    /// Ejecuta una respuesta: daño, layout, acciones y pedidos a la plataforma.
    pub fn respond(&mut self, window: WindowId, surface: SurfaceId, r: Response) {
        let mut queue = VecDeque::from([r]);
        let mut guard = 0;
        while let Some(r) = queue.pop_front() {
            guard += 1;
            if guard > 64 {
                log::warn!("demasiadas respuestas encadenadas; se cortan");
                break;
            }
            if let Some(i) = self.win_idx(window) {
                if let Some(d) = r.damage
                    && surface == SurfaceId::Window(window)
                {
                    self.wins[i].ui.damage(d);
                }
                if r.relayout {
                    self.wins[i].ui.relayout();
                }
            }
            for (id, args) in r.actions {
                self.dispatch(window, id, args);
            }
            for req in r.platform {
                if let Some(more) = self.request(window, surface, req) {
                    queue.push_back(more);
                }
            }
        }
    }

    /// Despacha una acción. Los errores (menos `Disabled`) quedan como aviso.
    pub fn dispatch(&mut self, window: WindowId, id: ActionId, args: ActionArgs) {
        let focused = self.state.window(window).map(|w| w.pane().id);
        let args = self.mods.views.complete(&id, args, focused);
        let mut ctx = Ctx { state: &mut self.state, cmd: &self.cmd, window };
        match self.registry.dispatch(&id, &mut ctx, &args) {
            Ok(()) => {}
            Err(ActionError::Disabled(_)) => log::debug!("acción no disponible ahora: {}", id.as_str()),
            Err(e) => {
                log::warn!("{e}");
                self.state.notice(NoticeLevel::Error, e.to_string());
            }
        }
        self.dirty = true;
    }

    /// Un pedido a la plataforma, después de pasar por los módulos.
    fn request(&mut self, window: WindowId, surface: SurfaceId, req: PlatformRequest) -> Option<Response> {
        let i = self.win_idx(window)?;
        let now = self.now();
        let mut req = Some(req);
        {
            let win = &mut self.wins[i];
            for m in self.mods.list() {
                let Some(r) = req.take() else { break };
                let mut hx = hx!(self, window, surface, now);
                req = m.request(r, &mut win.ui, &mut hx);
            }
        }
        let req = req?;
        let win = &mut self.wins[i];
        match req {
            PlatformRequest::Cursor(shape) => self.plat.set_cursor(surface, shape),
            PlatformRequest::OpenPopup { key, parent, anchor, size, placement } => {
                let of_ui = win.ui.popups().iter().any(|p| p.0 == key);
                let owner = if of_ui { None } else { self.mods.owner(window, key) };
                match self.plat.open_popup(window, key, parent, anchor, size, placement) {
                    Ok(_) if of_ui => win.ui.popup_opened(key),
                    Ok(_) => {
                        win.mod_popups.insert(key, ModPopup { owner: owner.unwrap_or(0), dirty: true });
                    }
                    Err(e) => {
                        log::warn!("no se pudo abrir el popup {key:#x}: {e}");
                        if of_ui {
                            win.ui.popup_closed(key);
                            return Some(win.ui.take_pending());
                        }
                    }
                }
            }
            PlatformRequest::ClosePopup { key } => {
                let s = SurfaceId::Popup { window, key };
                self.plat.close_popup(s);
                win.canvases.remove(&s);
                win.frames.remove(&s);
                win.mod_popups.remove(&key);
            }
            PlatformRequest::TextInput { active, cursor } => self.plat.text_input(surface, active, cursor),
            PlatformRequest::WakeIn { ms } => {
                if self.plat.is_real() && ms <= ANIM_FRAME_MS {
                    // Un cuadro de animación: al ritmo del compositor, no de un timer de 16 ms.
                    if !win.wake_on_frame {
                        win.wake_on_frame = true;
                        self.plat.request_frame(SurfaceId::Window(window));
                    }
                } else if self.plat.is_real() {
                    self.plat.wake_in(window, ms);
                } else {
                    let at = now.saturating_add(ms);
                    win.wake_at = Some(win.wake_at.map_or(at, |t| t.min(at)));
                }
            }
            // Si ningún módulo los atendió, directo a la plataforma.
            PlatformRequest::StartDrag { paths, icon } => self.plat.start_drag(window, paths, icon),
            PlatformRequest::DndFeedback { accept, action } => self.plat.dnd_feedback(accept, action),
            PlatformRequest::SetClipboardText { text, primary } => {
                if primary {
                    self.plat.set_primary_selection(Some(text))
                } else {
                    self.plat.set_clipboard(vec![], false, Some(text))
                }
            }
            PlatformRequest::RequestPaste { primary } => self.plat.request_paste(surface, primary),
        }
        None
    }

    // ------------------------------------------------------------------ eventos

    /// Un evento de un servicio (o generado aquí).
    pub fn on_event(&mut self, ev: Event) {
        if let Some(h) = self.res.plugins.host.as_mut()
            && h.on_event(&ev)
        {
            return;
        }
        // Los módulos ven todos los eventos (también los que no pasan por `State::apply`:
        // miniaturas, previews, recarga de configuración), antes de aplicarlos.
        let now = self.now();
        let w = self.focused_window().unwrap_or(WindowId(0));
        for m in self.mods.list() {
            let mut hx = hx!(self, w, SurfaceId::Window(w), now);
            m.event(&ev, &mut hx);
        }
        match &ev {
            Event::ThumbReady { path, size, image } => {
                self.trim_hint = true;
                self.res.thumbs.store(path.clone(), *size, image.clone());
                self.damage_all_panes();
                return;
            }
            Event::ThumbFailed { path } => {
                self.res.thumbs.failed(path.clone());
                return;
            }
            Event::FolderImages { dir, images } => {
                self.res.thumbs.store_carpeta(dir.clone(), images.clone());
                self.damage_all_panes();
                return;
            }
            Event::Preview { .. } => {
                if self.res.previews.on_event(&ev) {
                    self.dirty = true;
                    for w in &mut self.wins {
                        let id = w.ui.slot(nido_ui::Slot::Preview);
                        if let Some(b) = w.ui.tree().bounds(id) {
                            w.ui.damage(b);
                        }
                    }
                }
                return;
            }
            Event::ConfigReloaded { file } => {
                self.reload_config(*file);
                return;
            }
            Event::ListChunk { entries, done, .. } => {
                self.trim_hint |= *done;
                let paths: Vec<PathBuf> =
                    entries.iter().filter(|e| e.mime.is_none() && !e.is_dir_like()).map(|e| e.path.clone()).collect();
                if !paths.is_empty() {
                    self.cmd.send(Command::ResolveMime { paths, deep: false });
                }
            }
            Event::WatchLost { loc: Location::Local(p), .. } => {
                // El kernel ya la soltó: olvidarla para que la reconciliación pida otro `Watch`.
                self.watches.forget(&WatchKey::Local(p.clone()));
            }
            Event::UndoPushed { job, .. } => {
                self.undoable.insert(*job);
            }
            Event::UndoDropped { job } => {
                self.undoable.remove(job);
                self.router.forget(*job);
            }
            Event::JobDone { job, kind, result } => {
                if self.colores.done(*job, result, &mut self.state) {
                    self.save_folder_colors();
                    self.dirty = true;
                }
                if !self.undoable.contains(job) {
                    self.router.forget(*job);
                }
                let (ok, created) = match result {
                    JobResult::Done { created } => (true, created.clone()),
                    JobResult::Partial { .. } => (true, vec![]),
                    _ => (false, vec![]),
                };
                self.emit(HostEvent::JobDone { job: *job, kind: *kind, ok, created });
            }
            // No pasan por el estado, pero los diálogos (propiedades, abrir con) los muestran.
            Event::DirSize { .. } | Event::Apps { .. } => self.dirty = true,
            _ => {}
        }
        let applied = self.state.apply(&ev);
        for p in &applied.relist {
            if let Some(c) = self.state.pane(*p).and_then(|p| p.list_command()) {
                self.cmd.send(c);
            }
        }
        for p in &applied.panes {
            for w in &mut self.wins {
                w.ui.damage_pane(*p);
            }
        }
        // `Changed`/tandas sin efecto (de otra generación) no hacen falta sincronizar.
        if !applied.panes.is_empty() || !applied.relist.is_empty() || applied.chrome || applied.locations {
            self.dirty = true;
        }
    }

    fn damage_all_panes(&mut self) {
        for w in &mut self.wins {
            if let Some(win) = self.state.window(w.id) {
                for p in win.tab().panes.iter() {
                    w.ui.damage_pane(p.id);
                }
            }
        }
    }

    fn emit(&mut self, ev: HostEvent) {
        if let Some(h) = self.res.plugins.host.as_mut() {
            h.emit(&ev, &self.state);
        }
    }

    // ------------------------------------------------------------------ configuración

    /// Recarga un archivo; si falla, un solo `ConfigError`.
    pub fn reload_config(&mut self, file: ConfigFile) {
        let Some(dir) = self.config_dir.clone() else { return };
        if file == ConfigFile::Plugin {
            // Qué plugin cambió no viaja en el evento: se recargan todos.
            if let Some(h) = self.res.plugins.host.as_mut() {
                for p in h.plugins() {
                    h.reload(&p.id, &mut self.registry);
                }
                self.res.keymap = self.loaded.keymap.combined(h.keybinds());
            }
            return;
        }
        match nido_config::reload(&dir, file, &mut self.loaded) {
            Ok(()) => {
                self.apply_loaded();
                self.emit(HostEvent::ConfigReloaded { file: format!("{file:?}").to_lowercase() });
            }
            Err(p) => self.events.push_back(Event::ConfigError { file: p.kind, line: p.line, message: p.message }),
        }
    }

    /// `Command::ReloadConfig` o `win.reload_config`: todo.
    pub fn reload_all(&mut self) {
        for f in [ConfigFile::Config, ConfigFile::Keymap, ConfigFile::Menus, ConfigFile::Layout, ConfigFile::Theme] {
            self.reload_config(f);
        }
    }

    fn apply_loaded(&mut self) {
        if let Some(s) = &self.saved_sort {
            self.loaded.config.general.sort = s.clone();
        }
        let l = &self.loaded;
        if self.opts.language {
            let antes = nido_core::i18n::lang();
            nido_core::i18n::set_language(&l.config.general.language);
            if nido_core::i18n::lang() != antes {
                // Los títulos de las acciones se traducen al registrarlas.
                nido_actions::register_builtin(&mut self.registry);
            }
        }
        let theme = l
            .theme
            .clone()
            .with_background_opacity(l.config.general.background_opacity)
            .with_sidebar_opacity(l.config.general.sidebar_opacity)
            .with_inner_radius(crate::corners::inner_radius(l.config.general.inner_radius));
        let layout = effective_layout(l);
        let layout_changed = self.state.layout != layout || self.res.theme != theme;
        self.state.config = l.config.clone();
        self.state.layout = layout;
        self.res.theme = theme;
        self.res.icons.set_folder_tint(folder_tint(self.state.folder_color.as_deref(), &l.theme));
        self.res.icons.set_builtin(l.config.general.icon_style == nido_core::config::IconStyle::Nido);
        self.res.menus = l.menus.clone();
        let plugins = self.res.plugins.host.as_ref().map(|h| h.keybinds()).unwrap_or_default();
        self.res.keymap = l.keymap.combined(plugins);
        self.res.thumbs.enabled = l.config.thumbnails.enabled && self.opts.services == Services::All;
        if layout_changed {
            self.res.text = nido_px::TextEngine::new(&self.res.theme.font);
            // El esqueleto sale de `layout.toml`: se rehace la UI de cada ventana.
            let ids: Vec<WindowId> = self.wins.iter().map(|w| w.id).collect();
            for id in ids {
                self.rebuild_ui(id);
            }
        }
        for w in &mut self.wins {
            w.ui.damage_all();
        }
        self.dirty = true;
    }

    fn rebuild_ui(&mut self, id: WindowId) {
        let Some(i) = self.win_idx(id) else { return };
        let now = self.now();
        let mut ui = {
            let mut cx = res::cx(&self.state, &self.registry, &mut self.res, id, now);
            Ui::new(&self.state, id, &mut cx)
        };
        for m in self.mods.list() {
            m.window_closed(id);
            let mut hx = hx!(self, id, SurfaceId::Window(id), now);
            m.setup(&mut ui, &mut hx);
        }
        if !self.plat.is_real() {
            self.prime_headless(&mut ui, id);
        }
        let win = &mut self.wins[i];
        for s in win.canvases.keys() {
            if let SurfaceId::Popup { .. } = s {
                self.plat.close_popup(*s);
            }
        }
        win.canvases.clear();
        win.frames.clear();
        win.mod_popups.clear();
        win.ui = ui;
    }

    /// Sin compositor nadie manda `Resize`/`Scale`: se los da la app.
    fn prime_headless(&mut self, ui: &mut Ui, id: WindowId) {
        let Some(w) = self.state.window(id) else { return };
        let (size, _) = (w.size, w.scale);
        let (_, _, scale) = self.plat.buffer_size(SurfaceId::Window(id));
        let now = self.now();
        let mut cx = res::cx(&self.state, &self.registry, &mut self.res, id, now);
        let _ = ui.event(SurfaceId::Window(id), &UiEvent::Scale(scale), &mut cx);
        let _ = ui.event(SurfaceId::Window(id), &UiEvent::Resize(size), &mut cx);
    }

    // ------------------------------------------------------------------ portal

    fn portal(&mut self, r: nido_portal::Request) {
        // FileManager1 lo puede llamar cualquiera: con tantas ventanas abiertas, no abre más.
        let de_filemanager = !matches!(r, nido_portal::Request::Pick { .. });
        if de_filemanager && self.state.windows.len() >= MAX_VENTANAS_FILEMANAGER {
            log::warn!("FileManager1: ya hay {} ventanas; no se abre otra", self.state.windows.len());
            return;
        }
        match r {
            nido_portal::Request::Pick { pick, folder, parent_window: _, reply } => {
                let loc = Location::Local(folder.unwrap_or_else(home));
                let id = self.open(vec![loc], Some(pick));
                let mb = self.mailbox.clone();
                reply.on_close(move || mb(Msg::PortalClosed(id)));
                self.replies.insert(id, reply);
            }
            nido_portal::Request::ShowFolders(dirs) => {
                self.open(dirs.into_iter().map(Location::Local).collect(), None);
            }
            nido_portal::Request::ShowItems(items) | nido_portal::Request::ShowProperties(items) => {
                let Some(first) = items.first() else { return };
                let dir = first.parent().map(PathBuf::from).unwrap_or_else(home);
                let id = self.open(vec![Location::Local(dir)], None);
                if let Some(w) = self.state.window_mut(id) {
                    w.pane_mut().pending_select = items;
                }
            }
        }
    }

    // ------------------------------------------------------------------ la vuelta

    /// Lleva todo a un estado estable y pinta.
    pub fn flush(&mut self) {
        for _ in 0..16 {
            let mut busy = false;
            while let Some(e) = self.events.pop_front() {
                self.on_event(e);
                busy = true;
            }
            if let Some(h) = self.res.plugins.host.as_mut() {
                let queued = h.drain_actions();
                busy |= !queued.is_empty();
                for (w, id, args) in queued {
                    self.dispatch(w, id, args);
                }
            }
            busy |= self.reconcile_windows();
            if self.dirty {
                self.sync();
                busy = true;
            }
            busy |= self.route_commands();
            if !busy {
                break;
            }
        }
        self.save_sort();
        if self.state.folder_color != self.applied_folder_color {
            self.applied_folder_color = self.state.folder_color.clone();
            let t = folder_tint(self.state.folder_color.as_deref(), &self.res.theme);
            self.res.icons.set_folder_tint(t);
            self.damage_all_panes();
        }
        self.render();
        // Lo que se pidió al pintar (miniaturas, MIME de lo visible, previews).
        self.route_commands();
        if self.had_windows && self.state.windows.is_empty() && !self.opts.portal {
            self.exit = true;
        }
    }

    /// Abre y cierra ventanas de la plataforma para que coincidan con el estado; resuelve los
    /// diálogos terminados.
    fn reconcile_windows(&mut self) -> bool {
        let mut changed = false;
        // Diálogos de archivos con respuesta.
        let done: Vec<(WindowId, PickResult)> = self
            .state
            .windows
            .iter()
            .filter_map(|w| w.pick.as_ref().and_then(|p| p.done.clone()).map(|d| (w.id, d)))
            .collect();
        for (id, r) in done {
            if let Some(reply) = self.replies.remove(&id) {
                reply.send(r);
            } else if self.opts.pick_stdout {
                if let PickResult::Accepted { paths, .. } = &r {
                    // Los bytes tal cual (un nombre no UTF-8 no se cambia por otro) y, con
                    // `--print0`, separados por NUL.
                    use std::io::Write;
                    use std::os::unix::ffi::OsStrExt;
                    let sep: &[u8] = if self.opts.pick_print0 { b"\0" } else { b"\n" };
                    let mut out = std::io::stdout().lock();
                    for p in paths {
                        let _ = out.write_all(p.as_os_str().as_bytes()).and_then(|()| out.write_all(sep));
                    }
                    let _ = out.flush();
                }
                self.pick_result = Some(r);
            }
            self.state.windows.retain(|w| w.id != id);
            changed = true;
        }
        // Cerradas.
        let gone: Vec<WindowId> =
            self.wins.iter().map(|w| w.id).filter(|id| self.state.window(*id).is_none()).collect();
        for id in gone {
            self.plat.close_window(id);
            for m in self.mods.list() {
                m.window_closed(id);
            }
            self.wins.retain(|w| w.id != id);
            self.host_seen.remove(&id);
            self.replies.remove(&id);
            changed = true;
        }
        // Nuevas.
        let new: Vec<WindowId> =
            self.state.windows.iter().map(|w| w.id).filter(|id| self.win_idx(*id).is_none()).collect();
        for id in new {
            let Some(w) = self.state.window(id) else { continue };
            let opts = WindowOptions {
                title: title_of(w),
                app_id: "nido".into(),
                size: w.size,
                parent_handle: None,
                modal: w.pick.is_some(),
            };
            let title = opts.title.clone();
            if let Err(e) = self.plat.open_window(id, opts) {
                log::error!("no se pudo abrir la ventana: {e}");
                self.state.windows.retain(|w| w.id != id);
                self.state
                    .notice(NoticeLevel::Error, fill(tr("Could not open the window: {e}"), &[("e", &e.to_string())]));
                continue;
            }
            let now = self.now();
            let mut ui = {
                let mut cx = res::cx(&self.state, &self.registry, &mut self.res, id, now);
                Ui::new(&self.state, id, &mut cx)
            };
            for m in self.mods.list() {
                let mut hx = hx!(self, id, SurfaceId::Window(id), now);
                m.setup(&mut ui, &mut hx);
            }
            if !self.plat.is_real() {
                self.prime_headless(&mut ui, id);
            }
            self.wins.push(Win {
                id,
                ui,
                canvases: HashMap::new(),
                frames: HashSet::new(),
                mod_popups: HashMap::new(),
                paint_panics: 0,
                title,
                wake_at: None,
                wake_on_frame: false,
                ready: !self.plat.is_real(),
            });
            self.had_windows = true;
            self.dirty = true;
            changed = true;
        }
        changed
    }

    /// El estado cambió: `Ui::sync`, módulos, títulos, vigilancia y eventos de plugins.
    fn sync(&mut self) {
        for _ in 0..8 {
            if !self.dirty {
                break;
            }
            self.dirty = false;
            let now = self.now();
            for i in 0..self.wins.len() {
                let id = self.wins[i].id;
                if self.state.window(id).is_none() {
                    continue;
                }
                let r = {
                    let win = &mut self.wins[i];
                    let mut cx = res::cx(&self.state, &self.registry, &mut self.res, id, now);
                    win.ui.sync(&self.state, &mut cx);
                    let mut r = Response::default();
                    for m in self.mods.list() {
                        let mut hx = hx!(self, id, SurfaceId::Window(id), now);
                        r = r.merge(m.sync(&mut win.ui, &mut hx));
                    }
                    for p in win.mod_popups.values_mut() {
                        p.dirty = true;
                    }
                    r.merge(win.ui.take_pending())
                };
                self.respond(id, SurfaceId::Window(id), r);
                // Título.
                if let (Some(w), Some(i)) = (self.state.window(id), self.win_idx(id)) {
                    let t = title_of(w);
                    if t != self.wins[i].title {
                        self.plat.set_title(id, &t);
                        self.wins[i].title = t;
                    }
                }
            }
        }
        // Vigilancia: los `Watch` antes de los `List` ya encolados.
        let w = self.watches.reconcile(&self.state);
        if !w.is_empty()
            && let Ok(mut q) = self.cmds.lock()
        {
            for c in w.into_iter().rev() {
                q.push_front(c);
            }
        }
        self.host_diff();
    }

    /// `DirChanged` y `SelectionChanged` comparando con lo último visto.
    fn host_diff(&mut self) {
        if self.res.plugins.host.is_none() {
            return;
        }
        let now: Vec<(WindowId, Option<Location>, usize)> = self
            .state
            .windows
            .iter()
            .map(|w| (w.id, Some(w.pane().location.clone()), w.pane().selection.ids.len()))
            .collect();
        let mut out = vec![];
        for (id, loc, n) in now {
            let prev = self.host_seen.insert(id, (loc.clone(), n));
            let (ploc, pn) = prev.unwrap_or((None, 0));
            if ploc != loc
                && let Some(l) = loc
            {
                out.push(HostEvent::DirChanged { window: id, location: l });
            }
            if pn != n {
                out.push(HostEvent::SelectionChanged { window: id, count: n });
            }
        }
        for e in out {
            self.emit(e);
        }
    }

    /// Manda los comandos encolados a quien corresponda. Devuelve si había alguno.
    fn route_commands(&mut self) -> bool {
        let mut any = false;
        loop {
            let c = match self.cmds.lock() {
                Ok(mut q) => q.pop_front(),
                Err(_) => None,
            };
            let Some(c) = c else { break };
            any = true;
            self.route(c);
        }
        any
    }

    /// Guardar en [`App::routed`] cada comando que se enruta (tests).
    pub fn record_routed(&mut self, on: bool) {
        self.record = on;
    }

    fn route(&mut self, c: Command) {
        if self.record {
            self.routed.push(c.clone());
        }
        let w = self.focused_window();
        let c = match c {
            Command::Open { paths, with, activation_token: None } => {
                let activation_token = w.and_then(|w| self.plat.activation_token(w));
                Command::Open { paths, with, activation_token }
            }
            Command::OpenTerminal { dir, activation_token: None } => {
                let activation_token = w.and_then(|w| self.plat.activation_token(w));
                Command::OpenTerminal { dir, activation_token }
            }
            c => c,
        };
        let Some(c) = self.res.previews.handle(c, &mut self.res.plugins) else { return };
        let now = self.now();
        let w = w.unwrap_or(WindowId(0));
        let mut c = Some(c);
        for m in self.mods.list() {
            let Some(x) = c.take() else { break };
            let mut hx = hx!(self, w, SurfaceId::Window(w), now);
            c = m.command(x, &mut hx);
        }
        let Some(c) = c else { return };
        if let Command::Job { id, spec, .. } = &c {
            self.colores.job(*id, spec, &self.state.folder_colors);
        }
        match c {
            Command::ReloadConfig => self.reload_all(),
            // Sin servicios (`nido shot --state`, tests): nada que avisar.
            c if self.opts.services == Services::None => log::debug!("sin servicios: {c:?}"),
            Command::Plugin { plugin, name, .. } if plugin.0 == "nido" && name == "reload_config" => self.reload_all(),
            Command::Plugin { plugin, name, .. } if plugin.0 == "nido" && name == "save_places" => {
                if let Some(dir) = self.config_dir.clone() {
                    crate::places::guardar_lugares(
                        dir,
                        self.state.config.places.clone(),
                        self.state.config.server_names.clone(),
                        self.out.clone(),
                    );
                }
            }
            Command::Plugin { plugin, name, .. } if plugin.0 == "nido" && name == "save_folder_colors" => {
                self.save_folder_colors();
            }
            Command::Plugin { plugin, name, payload } => self.on_event(Event::Plugin { plugin, name, payload }),
            c => {
                if let Some(c) = self.router.route(c, &self.out) {
                    log::debug!("comando sin servicio: {c:?}");
                }
            }
        }
    }

    // ------------------------------------------------------------------ pintar

    /// Pinta lo dañado de cada superficie lista.
    pub fn render(&mut self) {
        let real = self.plat.is_real();
        let now = self.now();
        let mut painted = false;
        for i in 0..self.wins.len() {
            let id = self.wins[i].id;
            let mut surfaces = vec![SurfaceId::Window(id)];
            surfaces.extend(
                self.wins[i].ui.popups().into_iter().filter(|p| p.3).map(|p| SurfaceId::Popup { window: id, key: p.0 }),
            );
            let mut mp: Vec<u32> = self.wins[i].mod_popups.keys().copied().collect();
            mp.sort();
            surfaces.extend(mp.into_iter().map(|key| SurfaceId::Popup { window: id, key }));
            for s in surfaces {
                if real && (!self.wins[i].ready || self.wins[i].frames.contains(&s)) {
                    continue;
                }
                let (pw, ph, scale) = self.plat.buffer_size(s);
                if pw == 0 || ph == 0 {
                    continue;
                }
                let win = &mut self.wins[i];
                // En la sesión real el lienzo no tiene píxeles propios: anota el cuadro y lo
                // rasteriza directo en el buffer shm de `nido-wl` (una sola copia del cuadro).
                // Sin compositor (`shot`, tests) pinta en memoria propia.
                let entry = win.canvases.entry(s).or_insert_with(|| {
                    let mut c = Canvas::new(Backend::Vello, 0, 0, scale);
                    c.set_deferred(real);
                    (c, (0, 0, 0.0))
                });
                let fresh = entry.1 != (pw, ph, scale);
                if fresh {
                    entry.0.resize(pw, ph, scale);
                    entry.1 = (pw, ph, scale);
                    if s == SurfaceId::Window(id) {
                        win.ui.damage_all();
                    }
                }
                let canvas = &mut entry.0;
                let t = Instant::now();
                let needs = match s {
                    SurfaceId::Popup { key, .. } if win.mod_popups.contains_key(&key) => {
                        win.mod_popups.get(&key).is_some_and(|p| p.dirty) || fresh
                    }
                    _ => win.ui.needs_paint(s) || fresh,
                };
                let mut damage = Vec::new();
                if needs {
                    // Las miniaturas que se dibujen desde ahora cuentan como visibles.
                    if !painted {
                        painted = true;
                        self.res.thumbs.nuevo_cuadro();
                    }
                    damage = match s {
                        SurfaceId::Popup { key, .. } if win.mod_popups.contains_key(&key) => {
                            let Some(p) = win.mod_popups.get_mut(&key) else { continue };
                            p.dirty = false;
                            let owner = p.owner;
                            let full = Rect::new(0.0, 0.0, pw as f32 / scale, ph as f32 / scale);
                            canvas.begin(&[]);
                            canvas.fill_rect(full, self.res.theme.colors.surface);
                            let mut hx = hx!(self, id, s, now);
                            self.mods.list()[owner].popup_paint(key, canvas, &mut hx);
                            canvas.finish()
                        }
                        _ => {
                            let mut cx = res::cx(&self.state, &self.registry, &mut self.res, id, now);
                            // Un pánico al pintar (un nombre o una imagen que un widget no
                            // esperaba) no tumba la app: se descarta el cuadro y el siguiente se
                            // pinta entero. Tres seguidos sí, para no quedar pintando en vano.
                            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                win.ui.paint(s, canvas, &mut cx)
                            })) {
                                Ok(d) => {
                                    win.paint_panics = 0;
                                    d
                                }
                                Err(p) => {
                                    win.paint_panics += 1;
                                    if win.paint_panics >= 3 {
                                        std::panic::resume_unwind(p);
                                    }
                                    log::error!("nido: a frame panicked while painting; repainting");
                                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| canvas.finish()));
                                    entry.1 = (0, 0, 0.0);
                                    win.ui.damage_all();
                                    Vec::new()
                                }
                            }
                        }
                    };
                }
                if real {
                    // Lo pintado (o lo que quedó esperando un buffer libre) va directo al shm.
                    if !canvas.has_pending() {
                        if !needs {
                            self.plat.release_spare(s);
                        }
                        continue;
                    }
                    let r = self.plat.present_with(s, true, &mut |buf| canvas.render_into(buf));
                    win.frames.insert(s);
                    if r == Presented::Repaint {
                        // El buffer no tenía el cuadro anterior: el próximo se pinta entero.
                        entry.1 = (0, 0, 0.0);
                    }
                    if r == Presented::Busy || damage.is_empty() {
                        continue;
                    }
                } else if damage.is_empty() {
                    continue;
                } else {
                    self.plat.present(s, &[], &damage, false);
                }
                if self.opts.timings && self.first_frame.is_none() {
                    eprintln!("nido: painting the first frame {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
                }
                if self.first_listed.is_none()
                    && s == SurfaceId::Window(id)
                    && self.state.window(id).is_some_and(|w| !w.pane().listing.entries.is_empty())
                {
                    let t = self.opts.started.elapsed();
                    self.first_listed = Some(t);
                    if self.opts.timings {
                        eprintln!("nido: first frame with entries in {:.1} ms", t.as_secs_f64() * 1000.0);
                    }
                }
                if self.first_frame.is_none() {
                    let t = self.opts.started.elapsed();
                    self.first_frame = Some(t);
                    if self.opts.timings {
                        eprintln!("nido: first frame in {:.1} ms", t.as_secs_f64() * 1000.0);
                    }
                    if real && t.as_millis() > FIRST_FRAME_BUDGET_MS {
                        log::info!("primer cuadro en {} ms (presupuesto {FIRST_FRAME_BUDGET_MS} ms)", t.as_millis());
                    }
                }
            }
        }
        if painted {
            // Lo visible de paneles cerrados ya no protege nada.
            let vivos: std::collections::HashSet<u64> = self.state.panes().map(|p| p.id.0).collect();
            self.res.thumbs.retener_vistas(|o| vivos.contains(&o));
            // Si las miniaturas pasan del tope, sale lo que no se dibujó en este cuadro.
            self.res.thumbs.fin_cuadro();
        }
    }

    /// Al salir: avisar a los servicios.
    pub fn shutdown(&mut self) {
        for (_, r) in self.replies.drain() {
            r.send(PickResult::Cancelled);
        }
        // Soltar el host mata los procesos que lanzaron los plugins (`nido.cmd.run`).
        self.res.plugins.host = None;
        self.router.shutdown();
    }
}

/// `nido — carpeta`.
fn title_of(w: &Window) -> String {
    let loc = &w.pane().location;
    let name = match loc {
        Location::Local(p) => {
            p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string())
        }
        Location::Trash => "Papelera".into(),
        Location::Search { query, .. } => fill(tr("Search “{query}”"), &[("query", query)]),
        other => format!("{other:?}"),
    };
    match &w.pick {
        Some(p) if !p.title.is_empty() => p.title.clone(),
        _ => format!("{name} — nido"),
    }
}

/// `$HOME`, o `/` si no está.
pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| PathBuf::from("/"))
}

/// El color de las carpetas que pidió `view.folder_color`: `"accent"` es el del tema.
fn folder_tint(spec: Option<&str>, t: &nido_theme::Theme) -> Option<[u8; 3]> {
    let c = match spec? {
        "accent" => t.colors.accent,
        hex => nido_theme::Color::parse(hex)?,
    };
    Some([c.r, c.g, c.b])
}

/// El `layout.toml` cargado con lo que `config.toml` pisa: `pathbar` manda sobre
/// `pathbar_position`.
fn effective_layout(l: &nido_config::Loaded) -> nido_core::config::Layout {
    let mut layout = l.layout.clone();
    if let Some(p) = l.config.general.pathbar {
        layout.pathbar_position = p;
    }
    layout
}

#[cfg(test)]
mod frames {
    use super::*;
    use crate::plat::{Call, NullPlat};

    /// Los cuadros de una animación van al ritmo del compositor (`Frame`), no de un timer de
    /// 16 ms: en un monitor de 180 Hz son 180 por segundo, no 60.
    #[test]
    fn la_animacion_sigue_los_cuadros_del_compositor() {
        let mut plat = NullPlat::new(1.0);
        plat.real = true;
        let opts = Options { services: Services::None, plugins: false, ..Options::default() };
        let mb: Mailbox = Arc::new(|_| {});
        let mut app = App::new(opts, Box::new(plat), mb);
        let w = app.open(vec![Location::local("/")], None);
        app.flush();
        app.on_wl(WlEvent::Frame(SurfaceId::Window(w)));
        app.flush();
        let calls = |app: &App| app.plat.calls().to_vec();
        let n0 = calls(&app).len();
        app.dispatch(w, ActionId::new("view.set_icon_size"), ActionArgs::new().with("size", 200.0).with("zoom", 4));
        app.flush();
        let after: Vec<Call> = calls(&app)[n0..].to_vec();
        assert!(after.contains(&Call::RequestFrame(SurfaceId::Window(w))), "{after:?}");
        assert!(!after.iter().any(|c| matches!(c, Call::WakeIn(_, ms) if *ms <= ANIM_FRAME_MS)), "{after:?}");
        // Cada `Frame` avanza la animación y pide el siguiente, hasta que termina.
        let mut frames = 0;
        let t0 = std::time::Instant::now();
        loop {
            let n = calls(&app).len();
            std::thread::sleep(std::time::Duration::from_millis(5));
            app.on_wl(WlEvent::Frame(SurfaceId::Window(w)));
            app.flush();
            frames += 1;
            let asked = calls(&app)[n..].contains(&Call::RequestFrame(SurfaceId::Window(w)));
            if !asked {
                break;
            }
            assert!(t0.elapsed() < std::time::Duration::from_secs(5), "la animación no termina");
        }
        // 140 ms a ~5 ms por cuadro: muchos más que los 9 de 60 Hz.
        assert!(frames > 15, "solo {frames} cuadros");
    }
}
