//! Un `Cx` de prueba para los tests de los controles: estado nuevo, tema por defecto, motor de
//! texto e iconos de `nido-px` (sin buscar iconos en el sistema) y fakes de las fuentes.

use crate::{ColumnInfo, Cx, PluginMenuEntry, PluginSource, PreviewSource, ThumbSource};
use nido_core::action::{ActionArgs, ActionId, ActionInfo, ActionQuery, Query};
use nido_core::config::{Binding, InputContext, Keymap, Layout, Menus};
use nido_core::entry::Entry;
use nido_core::event::PreviewContent;
use nido_core::geom::Point;
use nido_core::input::{Button, KeyChord, KeyName, Mods, PointerKind, UiEvent};
use nido_core::location::Location;
use nido_core::state::{MenuContext, State};
use nido_px::{Backend, Canvas, Icons, TextEngine};
use nido_theme::Theme;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Acciones falsas: todas existen, con título = id salvo las que se nombren; atenuadas las de
/// `disabled`.
#[derive(Default)]
pub struct FakeActions {
    pub titles: HashMap<String, String>,
    pub disabled: HashSet<String>,
}

impl ActionQuery for FakeActions {
    fn info(&self, id: &ActionId) -> Option<ActionInfo> {
        Some(ActionInfo {
            id: id.clone(),
            title: self.titles.get(id.as_str()).cloned().unwrap_or_else(|| id.as_str().to_string()),
            icon: None,
            in_palette: true,
        })
    }

    fn is_enabled(&self, id: &ActionId, _q: &Query) -> bool {
        !self.disabled.contains(id.as_str())
    }

    fn list(&self) -> Vec<ActionInfo> {
        vec![]
    }
}

pub struct NoThumbs;

impl ThumbSource for NoThumbs {
    fn get(&self, _: &Path, _: u32) -> Option<nido_core::image::SharedImage> {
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

#[derive(Default)]
pub struct FakePlugins {
    pub items: Vec<PluginMenuEntry>,
}

impl PluginSource for FakePlugins {
    fn columns(&self) -> Vec<ColumnInfo> {
        vec![]
    }
    fn column_value(&mut self, _: &nido_core::ids::ColumnId, _: &Entry) -> Option<String> {
        None
    }
    fn menu_items(&self, ctx: MenuContext) -> Vec<PluginMenuEntry> {
        self.items.iter().filter(|i| i.context == ctx).cloned().collect()
    }
}

pub struct Kit {
    pub state: State,
    pub theme: Theme,
    pub layout: Layout,
    pub menus: Menus,
    pub keymap: Keymap,
    pub text: TextEngine,
    pub icons: Icons,
    pub actions: FakeActions,
    pub plugins: FakePlugins,
    pub now: u32,
}

impl Kit {
    pub fn new() -> Self {
        Self::at("/")
    }

    pub fn at(dir: impl Into<PathBuf>) -> Self {
        let theme = Theme::default();
        let text = TextEngine::new(&theme.font);
        Kit {
            state: State::new(Location::local(dir.into()), Default::default(), Layout::default()),
            text,
            layout: Layout::default(),
            menus: Menus::default(),
            keymap: Keymap::default(),
            icons: Icons::with_search_paths("hicolor", vec![]),
            actions: FakeActions::default(),
            plugins: FakePlugins::default(),
            theme,
            now: 1000,
        }
    }

    pub fn bind(&mut self, chord: &str, action: &'static str) {
        let c = KeyChord::parse(chord).expect("atajo válido");
        self.keymap
            .keys
            .push((c, Binding { action: ActionId::new(action), args: ActionArgs::new(), when: InputContext::List }));
    }

    pub fn cx(&mut self) -> Cx<'_> {
        Cx {
            state: &self.state,
            window: self.state.windows[0].id,
            theme: &self.theme,
            layout: &self.layout,
            menus: &self.menus,
            keymap: &self.keymap,
            text: &mut self.text,
            icons: &mut self.icons,
            actions: &self.actions,
            thumbs: &NoThumbs,
            previews: &NoPreviews,
            plugins: &mut self.plugins,
            now_ms: self.now,
        }
    }

    pub fn pane_id(&self) -> nido_core::ids::PaneId {
        self.state.windows[0].pane().id
    }
}

pub fn key(name: &str, mods: Mods, text: Option<&str>) -> UiEvent {
    UiEvent::Key { key: KeyName(name.into()), mods, text: text.map(String::from), pressed: true, repeat: false }
}

pub fn plain(name: &str) -> UiEvent {
    key(name, Mods::NONE, None)
}

pub fn typed(s: &str) -> UiEvent {
    key("a", Mods::NONE, Some(s))
}

pub fn ptr(kind: PointerKind, x: f32, y: f32, time_ms: u32) -> UiEvent {
    UiEvent::Pointer { kind, pos: Point::new(x, y), mods: Mods::NONE, time_ms }
}

pub fn down(x: f32, y: f32, t: u32) -> UiEvent {
    ptr(PointerKind::Down(Button::Left), x, y, t)
}

pub fn up(x: f32, y: f32, t: u32) -> UiEvent {
    ptr(PointerKind::Up(Button::Left), x, y, t)
}

pub fn moved(x: f32, y: f32, t: u32) -> UiEvent {
    ptr(PointerKind::Move, x, y, t)
}

/// Lienzo lógico `w`×`h` a escala `scale`, pintado de fondo con el color del tema.
pub fn canvas(kit: &Kit, w: f32, h: f32, scale: f32) -> Canvas {
    let mut c = Canvas::new(Backend::Vello, (w * scale).round() as u32, (h * scale).round() as u32, scale);
    c.begin(&[]);
    c.fill_rect(nido_core::geom::Rect::new(0.0, 0.0, w, h), kit.theme.colors.bg);
    c
}

/// Carpeta de los PNG de esta ola.
pub fn shots_dir() -> PathBuf {
    let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/shots/ola-2");
    let _ = std::fs::create_dir_all(&d);
    d
}

/// Una carpeta temporal propia del test (se borra al soltarla).
pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!("nido-ui-w2-5-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).expect("crear carpeta temporal");
        TempDir(p)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
