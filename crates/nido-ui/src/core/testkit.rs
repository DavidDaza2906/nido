//! Ayudas de los tests de nido-ui: un `Cx` armado con fakes y widgets de prueba. No toca el
//! sistema de archivos (las entradas son inventadas) ni escribe fuera de `docs/shots/`.

use crate::{ColumnInfo, Constraints, Cx, PluginMenuEntry, PluginSource, PreviewSource, Response, ThumbSource, Widget};
use nido_core::action::{ActionArgs, FnAction, Registry};
use nido_core::config::{Config, InputContext, Keymap, KeymapFile, Layout, Menus};
use nido_core::entry::{Entry, EntryKind};
use nido_core::event::PreviewContent;
use nido_core::geom::{Point, Rect, Size};
use nido_core::ids::{ColumnId, EntryId, WindowId};
use nido_core::image::SharedImage;
use nido_core::input::{Button, HitTarget, KeyName, Mods, PointerKind, UiEvent};
use nido_core::location::Location;
use nido_core::state::{ListStatus, MenuContext, Pane, Panes, Side, State};
use nido_px::{Canvas, Icons, TextEngine};
use nido_theme::Theme;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub struct NoThumbs;
impl ThumbSource for NoThumbs {
    fn get(&self, _: &Path, _: u32) -> Option<SharedImage> {
        None
    }
    fn want(&self, _: &Path, _: u32) {}
}

pub struct NoPreviews;
impl PreviewSource for NoPreviews {
    fn get(&self, _: &Path) -> Option<PreviewContent> {
        None
    }
    fn want(&self, _: &Path, _: Option<&str>, _: u32, _: u32) {}
}

pub struct NoPlugins;
impl PluginSource for NoPlugins {
    fn columns(&self) -> Vec<ColumnInfo> {
        vec![]
    }
    fn column_value(&mut self, _: &ColumnId, _: &Entry) -> Option<String> {
        None
    }
    fn menu_items(&self, _: MenuContext) -> Vec<PluginMenuEntry> {
        vec![]
    }
}

/// Todo lo que necesita un `Cx`, con el keymap por defecto.
pub struct Kit {
    pub state: State,
    pub theme: Theme,
    pub menus: Menus,
    pub keymap: Keymap,
    pub text: TextEngine,
    pub icons: Icons,
    pub reg: Registry,
    pub now: u32,
    thumbs: NoThumbs,
    previews: NoPreviews,
    plugins: NoPlugins,
}

pub fn entry(id: u64, dir: &Path, name: &str, is_dir: bool) -> Entry {
    Entry {
        id: EntryId(id),
        name: name.into(),
        path: dir.join(name),
        kind: if is_dir { EntryKind::Dir } else { EntryKind::File },
        size: Some(1234 * id),
        mtime: None,
        mode: 0o644,
        hidden: false,
        mime: None,
        trash: None,
    }
}

const NAMES: &[(&str, bool)] = &[
    ("Documentos", true),
    ("Descargas", true),
    ("Imágenes", true),
    ("Música", true),
    ("proyectos", true),
    ("informe-anual-2026.pdf", false),
    ("foto de las vacaciones.jpeg", false),
    ("notas.txt", false),
    ("presupuesto.ods", false),
    ("文件 中文.txt", false),
    ("música para el viaje.mp3", false),
    ("archivo.zip", false),
];

/// Llena un panel con entradas inventadas. Ids `base + i`.
pub fn fill(p: &mut Pane, base: u64) {
    let dir = p.location.path().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("/"));
    for (i, (n, d)) in NAMES.iter().enumerate() {
        p.listing.upsert(entry(base + i as u64, &dir, n, *d));
    }
    p.listing.status = ListStatus::Ready;
}

impl Kit {
    pub fn new() -> Kit {
        let theme = Theme::default();
        // Las pruebas del esqueleto miden la disposición clásica: ruta arriba y cinco botones.
        let mut layout = Layout {
            pathbar_position: nido_core::config::PathbarPosition::Top,
            sidebar_width: 200.0,
            ..Layout::default()
        };
        layout.toolbar = ["nav.back", "nav.forward", "nav.up", "view.toggle_mode", "pane.toggle_split"]
            .into_iter()
            .map(|a| nido_core::config::ToolbarItem {
                action: nido_core::action::ActionId::owned(a),
                args: Default::default(),
                icon: None,
                label: None,
            })
            .collect();
        let mut state = State::new(Location::local("/home/nido"), Config::default(), layout);
        fill(state.windows[0].pane_mut(), 1);
        let f: KeymapFile = toml::from_str(nido_core::config::DEFAULT_KEYMAP).expect("keymap por defecto");
        let (keymap, errs) = Keymap::resolve(&f);
        assert!(errs.is_empty(), "{errs:?}");
        let mut reg = Registry::new();
        for (id, title) in [
            ("nav.back", "Atrás"),
            ("nav.forward", "Adelante"),
            ("nav.up", "Subir"),
            ("view.toggle_mode", "Cambiar vista"),
            ("pane.toggle_split", "Dividir"),
        ] {
            reg.register(FnAction::new(id, title, |_, _| Ok(()))).expect("registrar");
        }
        Kit {
            text: TextEngine::new(&theme.font),
            icons: Icons::new(""),
            state,
            theme,
            menus: Menus::default(),
            keymap,
            reg,
            now: 10_000,
            thumbs: NoThumbs,
            previews: NoPreviews,
            plugins: NoPlugins,
        }
    }

    pub fn window(&self) -> WindowId {
        self.state.windows[0].id
    }

    /// Divide la pestaña activa: el panel actual queda a la izquierda y aparece uno nuevo a la
    /// derecha con ids de entrada desde 101.
    pub fn split(&mut self) {
        let mut right = Pane::new(Location::local("/home/nido/proyectos"), &self.state.config, &self.state.layout);
        fill(&mut right, 101);
        let w = &mut self.state.windows[0];
        let t = w.tab_mut();
        let left = match std::mem::replace(&mut t.panes, Panes::Single(right.clone())) {
            Panes::Single(p) => p,
            Panes::Split { left, .. } => left,
        };
        t.panes = Panes::Split { left, right, focus: Side::Left, ratio: 0.5 };
    }

    pub fn with<R>(&mut self, f: impl FnOnce(&State, &mut Cx) -> R) -> R {
        let window = self.state.windows[0].id;
        let mut cx = Cx {
            state: &self.state,
            window,
            theme: &self.theme,
            layout: &self.state.layout,
            menus: &self.menus,
            keymap: &self.keymap,
            text: &mut self.text,
            icons: &mut self.icons,
            actions: &self.reg,
            thumbs: &self.thumbs,
            previews: &self.previews,
            plugins: &mut self.plugins,
            now_ms: self.now,
        };
        f(&self.state, &mut cx)
    }
}

pub fn canvas(w: f32, h: f32, scale: f32) -> Canvas {
    Canvas::new(nido_px::Backend::Vello, (w * scale).round() as u32, (h * scale).round() as u32, scale)
}

pub fn shots_dir() -> PathBuf {
    let d = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/shots/ola-2");
    let _ = std::fs::create_dir_all(&d);
    d
}

pub fn ptr(kind: PointerKind, x: f32, y: f32, t: u32) -> UiEvent {
    UiEvent::Pointer { kind, pos: Point::new(x, y), mods: Mods::NONE, time_ms: t }
}

pub fn down(x: f32, y: f32, b: Button, t: u32) -> UiEvent {
    ptr(PointerKind::Down(b), x, y, t)
}

pub fn up(x: f32, y: f32, b: Button, t: u32) -> UiEvent {
    ptr(PointerKind::Up(b), x, y, t)
}

pub fn key(name: &str, mods: Mods, text: Option<&str>) -> UiEvent {
    UiEvent::Key { key: KeyName(name.into()), mods, text: text.map(String::from), pressed: true, repeat: false }
}

pub fn center(r: Rect) -> (f32, f32) {
    (r.x + r.w / 2.0, r.y + r.h / 2.0)
}

/// Lo que vio un [`Probe`].
#[derive(Default, Debug)]
pub struct ProbeLog {
    pub events: Vec<UiEvent>,
    pub paints: usize,
    pub syncs: usize,
}

/// Un widget de prueba: tamaño natural fijo, anota todo lo que recibe.
pub struct Probe {
    pub natural: Size,
    pub ctx: InputContext,
    pub target: Option<HitTarget>,
    pub args: ActionArgs,
    /// Consume las teclas que escriben texto.
    pub eats_text: bool,
    pub log: Rc<RefCell<ProbeLog>>,
}

impl Probe {
    pub fn new(w: f32, h: f32) -> (Probe, Rc<RefCell<ProbeLog>>) {
        let log = Rc::new(RefCell::new(ProbeLog::default()));
        (
            Probe {
                natural: Size::new(w, h),
                ctx: InputContext::List,
                target: None,
                args: ActionArgs::new(),
                eats_text: false,
                log: log.clone(),
            },
            log,
        )
    }

    pub fn boxed(w: f32, h: f32) -> Box<dyn Widget> {
        Box::new(Probe::new(w, h).0)
    }
}

impl Widget for Probe {
    fn layout(&mut self, c: Constraints, _cx: &mut Cx) -> Size {
        c.clamp(self.natural)
    }

    fn paint(&mut self, canvas: &mut Canvas, bounds: Rect, cx: &mut Cx) {
        self.log.borrow_mut().paints += 1;
        canvas.fill_rect(bounds.inset(2.0), cx.theme.colors.accent.with_alpha(80));
    }

    fn event(&mut self, ev: &UiEvent, _bounds: Rect, _cx: &mut Cx) -> Response {
        self.log.borrow_mut().events.push(ev.clone());
        match ev {
            UiEvent::Key { text: Some(_), mods, .. } if self.eats_text && !mods.contains(Mods::CTRL) => {
                Response::consumed()
            }
            _ => Response::default(),
        }
    }

    fn hit(&self, _p: Point, _bounds: Rect) -> Option<HitTarget> {
        self.target
    }

    fn hit_args(&self, _p: Point, _bounds: Rect) -> ActionArgs {
        self.args.clone()
    }

    fn input_context(&self) -> InputContext {
        self.ctx
    }

    fn sync(&mut self, _state: &State, _cx: &mut Cx) -> bool {
        self.log.borrow_mut().syncs += 1;
        false
    }
}
