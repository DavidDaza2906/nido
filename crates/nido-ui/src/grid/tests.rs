//! Tests de la cuadrícula: geometría, virtualización, miniaturas perezosas, scroll, flechas,
//! snapshots (`docs/shots/ola-2/W2-3-*.png`) y la medición de 100 000 entradas.

use super::*;
use crate::{PluginMenuEntry, PluginSource, PreviewSource, ThumbSource};
use nido_core::action::{ActionInfo, ActionQuery, Query};
use nido_core::config::{Config, Keymap, Layout, Menus};
use nido_core::entry::Mime;
use nido_core::event::PreviewContent;
use nido_core::ids::{ColumnId, WindowId};
use nido_core::image::{Rgba, SharedImage};
use nido_core::location::Location;
use nido_core::state::MenuContext;
use nido_px::{Backend, Icons, TextEngine};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

struct NoActions;
impl ActionQuery for NoActions {
    fn info(&self, _: &ActionId) -> Option<ActionInfo> {
        None
    }
    fn is_enabled(&self, _: &ActionId, _: &Query) -> bool {
        true
    }
    fn list(&self) -> Vec<ActionInfo> {
        vec![]
    }
}

#[derive(Default)]
struct FakeThumbs {
    have: HashMap<PathBuf, SharedImage>,
    wants: RefCell<Vec<PathBuf>>,
    folders: HashMap<PathBuf, Arc<[PathBuf]>>,
    folder_asks: RefCell<Vec<PathBuf>>,
}
impl ThumbSource for FakeThumbs {
    fn get(&self, path: &Path, _: u32) -> Option<SharedImage> {
        self.have.get(path).cloned()
    }
    fn want(&self, path: &Path, _: u32) {
        self.wants.borrow_mut().push(path.to_path_buf());
    }
    fn folder(&self, dir: &Path, _: Option<SystemTime>) -> Option<Arc<[PathBuf]>> {
        self.folder_asks.borrow_mut().push(dir.to_path_buf());
        self.folders.get(dir).cloned()
    }
}

struct NoPreviews;
impl PreviewSource for NoPreviews {
    fn get(&self, _: &Path) -> Option<PreviewContent> {
        None
    }
    fn want(&self, _: &Path, _: Option<&str>, _: u32, _: u32) {}
}

struct NoPlugins;
impl PluginSource for NoPlugins {
    fn columns(&self) -> Vec<crate::ColumnInfo> {
        vec![]
    }
    fn column_value(&mut self, _: &ColumnId, _: &Entry) -> Option<String> {
        None
    }
    fn menu_items(&self, _: MenuContext) -> Vec<PluginMenuEntry> {
        vec![]
    }
}

/// Todo lo que un `Cx` de prueba necesita, con dueño.
struct Env {
    theme: Theme,
    layout: Layout,
    menus: Menus,
    keymap: Keymap,
    text: TextEngine,
    icons: Icons,
    thumbs: FakeThumbs,
    plugins: NoPlugins,
    window: WindowId,
    now: u32,
}

impl Env {
    fn new() -> Self {
        let theme = Theme::default();
        Env {
            text: TextEngine::new(&theme.font),
            icons: Icons::new(""),
            theme,
            layout: Layout::default(),
            menus: Menus::default(),
            keymap: Keymap::default(),
            thumbs: FakeThumbs::default(),
            plugins: NoPlugins,
            window: WindowId(1),
            now: 0,
        }
    }

    fn cx<'a>(&'a mut self, state: &'a State) -> Cx<'a> {
        Cx {
            state,
            window: self.window,
            theme: &self.theme,
            layout: &self.layout,
            menus: &self.menus,
            keymap: &self.keymap,
            text: &mut self.text,
            icons: &mut self.icons,
            actions: &NoActions,
            thumbs: &self.thumbs,
            previews: &NoPreviews,
            plugins: &mut self.plugins,
            now_ms: self.now,
        }
    }
}

fn entry(i: usize, name: String, dir: bool) -> Entry {
    Entry {
        id: EntryId(i as u64 + 1),
        path: PathBuf::from("/prueba").join(&name),
        name: name.into(),
        kind: if dir { EntryKind::Dir } else { EntryKind::File },
        size: Some(i as u64),
        mtime: Some(SystemTime::UNIX_EPOCH),
        mode: 0o644,
        hidden: false,
        mime: None,
        trash: None,
    }
}

/// Un estado con un panel en cuadrícula de `n` entradas (cada 10.ª es una carpeta).
fn state_with(n: usize, zoom: u8) -> (State, PaneId) {
    let mut s = State::new(Location::local("/prueba"), Config::default(), Layout::default());
    let p = s.windows[0].pane_mut();
    p.view = ViewMode::Grid { zoom, icon: None };
    p.sort.folders_first = false;
    p.listing.entries = (0..n)
        .map(|i| {
            if i % 10 == 0 {
                entry(i, format!("zona-{i:06}"), true)
            } else {
                entry(i, format!("foto-{i:06}.png"), false)
            }
        })
        .collect();
    p.listing.status = ListStatus::Ready;
    p.listing.reindex();
    let id = p.id;
    (s, id)
}

fn set_scroll(s: &mut State, p: PaneId, v: f32) {
    if let Some(p) = s.pane_mut(p) {
        p.scroll = v;
    }
}

const BOUNDS: Rect = Rect::new(0.0, 0.0, 1000.0, 600.0);

fn ready(env: &mut Env, s: &State, pane: PaneId, b: Rect) -> GridView {
    let mut g = GridView::new(pane);
    let mut cx = env.cx(s);
    g.sync(s, &mut cx);
    g.layout(Constraints::tight(Size::new(b.w, b.h)), &mut cx);
    g
}

fn frame(g: &mut GridView, env: &mut Env, s: &State, cv: &mut Canvas, b: Rect) {
    let mut cx = env.cx(s);
    cv.begin(&[]);
    g.paint(cv, b, &mut cx);
    cv.finish();
}

fn sync(g: &mut GridView, env: &mut Env, s: &State) -> bool {
    let mut cx = env.cx(s);
    g.sync(s, &mut cx)
}

fn wheel(dy: f32, mods: Mods) -> UiEvent {
    UiEvent::Pointer {
        kind: PointerKind::Scroll { dx: 0.0, dy, discrete_x: 0, discrete_y: 0 },
        pos: Point::new(100.0, 100.0),
        mods,
        time_ms: 0,
    }
}

#[test]
fn geometria_columnas_y_celdas() {
    let th = Theme::default();
    let g = |w: f32, z: u8| GridGeometry::new(w, th.grid_icon(z), 16.0, &th, 1000);
    // Más ancho, más columnas; más zoom, menos.
    assert!(g(1600.0, 2).cols > g(800.0, 2).cols);
    assert!(g(1000.0, 0).cols > g(1000.0, 4).cols);
    // Nunca menos de una columna, ni con la ventana minúscula.
    assert_eq!(g(10.0, 4).cols, 1);
    // Las celdas llenan el ancho y su alto crece con el icono.
    let a = g(1000.0, 2);
    assert!((a.cell_w * a.cols as f32 + 2.0 * a.margin - 1000.0).abs() < 0.01);
    assert!(g(1000.0, 4).cell_h > g(1000.0, 0).cell_h);
    // index_at y cell son inversas, y el hueco entre filas no es una entrada.
    for i in [0, 1, a.cols - 1, a.cols, 777] {
        let c = a.cell(i);
        assert_eq!(a.index_at(Point::new(c.x + 1.0, c.y + 1.0)), Some(i));
        assert_eq!(a.index_at(Point::new(c.right() - 1.0, c.bottom() - 1.0)), Some(i));
    }
    let c = a.cell(0);
    assert_eq!(a.index_at(Point::new(c.x + 1.0, c.bottom() + a.row_gap / 2.0)), None);
    assert_eq!(a.index_at(Point::new(-5.0, 3.0)), None);
    // Después de la última entrada no hay nada.
    let ult = GridGeometry::new(1000.0, 64.0, 16.0, &th, 5);
    let c = ult.cell(5);
    assert_eq!(ult.index_at(Point::new(c.x + 1.0, c.y + 1.0)), None);
}

#[test]
fn vecinos_en_2d() {
    let th = Theme::default();
    let g = GridGeometry::new(400.0, 64.0, 16.0, &th, 10);
    assert_eq!(g.cols, 4);
    assert_eq!(g.neighbor(5, Dir::Up), Some(1));
    assert_eq!(g.neighbor(1, Dir::Up), None);
    assert_eq!(g.neighbor(1, Dir::Down), Some(5));
    // Fila corta (8 y 9): desde la 6 no hay 10, pero sí una fila debajo → la última.
    assert_eq!(g.neighbor(6, Dir::Down), Some(9));
    assert_eq!(g.neighbor(9, Dir::Down), None);
    assert_eq!(g.neighbor(0, Dir::Left), None);
    assert_eq!(g.neighbor(3, Dir::Right), Some(4)); // salta de fila
    assert_eq!(g.neighbor(9, Dir::Right), None);
}

#[test]
fn rows_in_cubre_lo_visible_y_el_margen() {
    let th = Theme::default();
    let g = GridGeometry::new(1000.0, 64.0, 16.0, &th, 100_000);
    let r = g.rows_in(0.0, 600.0, 0);
    assert_eq!(r.start, 0);
    assert!(r.end >= 4 && r.end <= 8, "{r:?}");
    let m = g.rows_in(10_000.0, 600.0, PREFETCH_ROWS);
    let n = g.rows_in(10_000.0, 600.0, 0);
    assert_eq!((m.start + PREFETCH_ROWS, m.end - PREFETCH_ROWS), (n.start, n.end));
    assert_eq!(g.rows_in(0.0, 0.0, 3), 0..0);
    // Pasado el final se recorta.
    let fin = g.rows_in(1e9, 600.0, 2);
    assert!(fin.end <= g.rows());
}

#[test]
fn want_solo_para_lo_visible_con_100k() {
    let (mut s, pid) = state_with(100_000, 2);
    let mut env = Env::new();
    let mut g = ready(&mut env, &s, pid, BOUNDS);
    let mut cv = Canvas::new(Backend::Vello, 1000, 600, 1.0);

    // Nada se pide antes de pintar.
    assert!(env.thumbs.wants.borrow().is_empty());
    frame(&mut g, &mut env, &s, &mut cv, BOUNDS);
    let geo = g.geometry().unwrap();
    let rows = geo.rows_in(0.0, 600.0, PREFETCH_ROWS);
    let max = geo.indices_of_rows(rows).len();
    let wants = env.thumbs.wants.borrow().len();
    assert!(wants > 0 && wants <= max, "{wants} pedidos, ventana de {max}");
    assert!(wants < 200, "con 100 000 entradas se pidieron {wants}");

    // Pintar otra vez lo mismo no repite los pedidos.
    frame(&mut g, &mut env, &s, &mut cv, BOUNDS);
    assert_eq!(env.thumbs.wants.borrow().len(), wants);

    // Mucho más abajo: solo lo nuevo, y todo dentro de la ventana de esa posición.
    env.thumbs.wants.borrow_mut().clear();
    set_scroll(&mut s, pid, 50_000.0);
    sync(&mut g, &mut env, &s);
    frame(&mut g, &mut env, &s, &mut cv, BOUNDS);
    let p = s.pane(pid).unwrap();
    let rows = geo.rows_in(p.scroll, 600.0, PREFETCH_ROWS);
    let ventana: HashSet<PathBuf> =
        geo.indices_of_rows(rows).filter_map(|i| g.entry(p, i)).map(|e| e.path.clone()).collect();
    let pedidos = env.thumbs.wants.borrow();
    assert!(!pedidos.is_empty());
    assert!(pedidos.iter().all(|p| ventana.contains(p)), "se pidió algo fuera de la ventana");
    // Las carpetas nunca piden miniatura.
    assert!(pedidos.iter().all(|p| !p.to_string_lossy().contains("zona-")));
    // Y `visible_paths` cubre esa ventana.
    let vp = g.visible_paths(&s, BOUNDS);
    assert!(!vp.is_empty() && vp.len() <= ventana.len());
}

#[test]
fn no_pide_lo_que_ya_llego_y_pide_de_nuevo_al_volver() {
    let (mut s, pid) = state_with(5_000, 2);
    let mut env = Env::new();
    let mut g = ready(&mut env, &s, pid, BOUNDS);
    let mut cv = Canvas::new(Backend::Vello, 1000, 600, 1.0);
    // Llegó la miniatura de la entrada 1 (foto-000001.png).
    let img: SharedImage = Arc::new(Rgba::new(2, 2, vec![200; 16]).unwrap());
    env.thumbs.have.insert(PathBuf::from("/prueba/foto-000001.png"), img);
    frame(&mut g, &mut env, &s, &mut cv, BOUNDS);
    assert!(!env.thumbs.wants.borrow().contains(&PathBuf::from("/prueba/foto-000001.png")));
    assert!(cv.images_len() >= 1, "la miniatura se dibujó");
    // Se va lejos y vuelve: lo que no llegó se pide otra vez.
    let antes = env.thumbs.wants.borrow().len();
    set_scroll(&mut s, pid, 20_000.0);
    frame(&mut g, &mut env, &s, &mut cv, BOUNDS);
    set_scroll(&mut s, pid, 0.0);
    frame(&mut g, &mut env, &s, &mut cv, BOUNDS);
    assert!(env.thumbs.wants.borrow().len() > antes + 10);
}

#[test]
fn rueda_devuelve_view_scroll_recortado() {
    let (mut s, pid) = state_with(2_000, 2);
    let mut env = Env::new();
    let mut g = ready(&mut env, &s, pid, BOUNDS);
    let r = g.event(&wheel(80.0, Mods::NONE), BOUNDS, &mut env.cx(&s));
    assert!(r.consumed);
    let (id, args) = &r.actions[0];
    assert_eq!(id.as_str(), "view.scroll");
    // El touchpad avanza 1,6 veces lo que mueve el dedo.
    assert_eq!(args.float("dy"), Some(128.0));
    assert_eq!(args.pane(), Some(pid));

    // Arriba del todo no hay nada que hacer.
    let r = g.event(&wheel(-80.0, Mods::NONE), BOUNDS, &mut env.cx(&s));
    assert!(r.actions.is_empty());

    // Un tirón enorme se recorta al final del contenido.
    let max = g.geometry().unwrap().max_scroll(BOUNDS.h);
    let r = g.event(&wheel(1e9, Mods::NONE), BOUNDS, &mut env.cx(&s));
    assert_eq!(r.actions[0].1.float("dy").map(|v| v as f32), Some(max));
    set_scroll(&mut s, pid, max);
    let r = g.event(&wheel(500.0, Mods::NONE), BOUNDS, &mut env.cx(&s));
    assert!(r.actions.is_empty(), "ya está en el final");

    // ctrl+rueda es zoom continuo: hacia abajo achica (desde 64, el nivel 2 del tema).
    let r = g.event(&wheel(80.0, Mods::CTRL), BOUNDS, &mut env.cx(&s));
    assert!(r.consumed);
    let (id, args) = &r.actions[0];
    assert_eq!(id.as_str(), "view.set_icon_size");
    let size = args.float("size").unwrap() as f32;
    assert!(size < 48.0 && size > 32.0, "{size}");
    // El nivel más grande que no lo pasa (32 ≤ size < 48).
    assert_eq!(args.int("zoom"), Some(0));
}

#[test]
fn zoom_suave_anima_sin_pedir_miniaturas_intermedias() {
    let (mut s, pid) = state_with(200, 2);
    let mut env = Env::new();
    let mut g = ready(&mut env, &s, pid, BOUNDS);
    let mut cv = Canvas::new(Backend::Vello, 1000, 600, 1.0);
    frame(&mut g, &mut env, &s, &mut cv, BOUNDS);
    assert_eq!(g.geometry().unwrap().icon, 64.0);
    assert!(!g.animating());
    // Una muesca de la rueda hacia arriba agranda un 25 %.
    let ev = UiEvent::Pointer {
        kind: PointerKind::Scroll { dx: 0.0, dy: 0.0, discrete_x: 0, discrete_y: -120 },
        pos: Point::new(100.0, 100.0),
        mods: Mods::CTRL,
        time_ms: 0,
    };
    let r = g.event(&ev, BOUNDS, &mut env.cx(&s));
    let size = r.actions[0].1.float("size").unwrap() as f32;
    assert!((size - 80.0).abs() < 0.01, "{size}");
    // El estado cambia: empieza la animación desde 64.
    s.pane_mut(pid).unwrap().view = ViewMode::Grid { zoom: 2, icon: Some(size) };
    env.now = 1_000;
    assert!(sync(&mut g, &mut env, &s));
    assert!(g.animating());
    let wants = env.thumbs.wants.borrow().len();
    // A mitad de camino: un tamaño intermedio, y no se piden miniaturas por él.
    assert!(g.tick(1_000 + ZOOM_ANIM_MS / 2));
    frame(&mut g, &mut env, &s, &mut cv, BOUNDS);
    let mid = g.geometry().unwrap().icon;
    assert!(mid > 64.0 && mid < 80.0, "{mid}");
    assert_eq!(env.thumbs.wants.borrow().len(), wants);
    // Al terminar, el tamaño final.
    assert!(!g.tick(1_000 + ZOOM_ANIM_MS));
    assert!(!g.animating());
    frame(&mut g, &mut env, &s, &mut cv, BOUNDS);
    assert_eq!(g.geometry().unwrap().icon, 80.0);
}

#[test]
fn iconos_a_escalones_fijos() {
    assert_eq!(icon_bucket(10.0), 16);
    assert_eq!(icon_bucket(64.0), 64);
    assert_eq!(icon_bucket(64.2), 96);
    assert_eq!(icon_bucket(200.0), 256);
    assert_eq!(icon_bucket(512.0), 512);
    assert_eq!(icon_bucket(1000.0), 1000);
}

#[test]
fn rueda_discreta_sin_dy() {
    let (s, pid) = state_with(2_000, 2);
    let mut env = Env::new();
    let mut g = ready(&mut env, &s, pid, BOUNDS);
    let ev = UiEvent::Pointer {
        kind: PointerKind::Scroll { dx: 0.0, dy: 0.0, discrete_x: 0, discrete_y: 120 },
        pos: Point::new(100.0, 100.0),
        mods: Mods::NONE,
        time_ms: 0,
    };
    let r = g.event(&ev, BOUNDS, &mut env.cx(&s));
    assert_eq!(r.actions[0].1.float("dy"), Some(WHEEL_STEP as f64));
}

#[test]
fn el_scroll_sigue_al_cursor() {
    let (mut s, pid) = state_with(3_000, 2);
    let mut env = Env::new();
    let mut g = ready(&mut env, &s, pid, BOUNDS);
    assert!(g.follow_action(&s).is_none());
    // El cursor salta a una entrada lejana.
    s.pane_mut(pid).unwrap().cursor = Some(EntryId(2_501));
    sync(&mut g, &mut env, &s);
    let (id, args) = g.follow_action(&s).expect("debe proponer scroll");
    assert_eq!(id.as_str(), "view.scroll");
    let dy = args.float("dy").unwrap() as f32;
    // Se aplica la acción y la celda del cursor queda a la vista.
    set_scroll(&mut s, pid, dy);
    sync(&mut g, &mut env, &s);
    let geo = g.geometry().unwrap();
    let p = s.pane(pid).unwrap();
    let c = geo.cell(g.cursor_index(p).unwrap());
    assert!(c.y >= p.scroll && c.bottom() <= p.scroll + BOUNDS.h, "{c:?} scroll {}", p.scroll);
    assert!(g.follow_action(&s).is_none(), "ya está alineado");
    // Una fila arriba, sin salir de la vista: no hace falta mover nada.
    let up = g.move_cursor(&s, Dir::Up, false).unwrap();
    let e = up.actions[0].1.entry("entry").unwrap();
    s.pane_mut(pid).unwrap().cursor = Some(e);
    sync(&mut g, &mut env, &s);
    let p = s.pane(pid).unwrap();
    let c = geo.cell(g.cursor_index(p).unwrap());
    assert!(c.y >= p.scroll - 0.5 || g.follow_action(&s).is_some());
}

#[test]
fn flechas_en_2d_devuelven_sel_set() {
    let (mut s, pid) = state_with(500, 2);
    let mut env = Env::new();
    let mut g = ready(&mut env, &s, pid, BOUNDS);
    let cols = g.columns();
    assert!(cols >= 8, "{cols}");
    // Sin cursor, cualquier flecha empieza en la primera.
    let r = g.move_cursor(&s, Dir::Down, false).unwrap();
    let primera = g.entry(s.pane(pid).unwrap(), 0).unwrap().id;
    assert_eq!(r.actions[0].1.entry("entry"), Some(primera));
    // Cursor en la tercera: abajo = +cols.
    let en = g.entry(s.pane(pid).unwrap(), 2).unwrap().id;
    s.pane_mut(pid).unwrap().cursor = Some(en);
    sync(&mut g, &mut env, &s);
    let r = g.move_cursor(&s, Dir::Down, false).unwrap();
    assert_eq!(r.actions[0].0.as_str(), "sel.set");
    let esperado = g.entry(s.pane(pid).unwrap(), 2 + cols).unwrap().id;
    assert_eq!(r.actions[0].1.entry("entry"), Some(esperado));
    assert_eq!(r.actions[0].1.pane(), Some(pid));
    let r = g.move_cursor(&s, Dir::Down, true).unwrap();
    assert_eq!(r.actions[0].0.as_str(), "sel.range");
    assert!(g.move_cursor(&s, Dir::Up, false).is_none(), "ya está en la primera fila");
    let r = g.move_page(&s, true, false).unwrap();
    let pag = g.rows_per_page() * cols;
    assert_eq!(r.actions[0].1.entry("entry"), g.entry(s.pane(pid).unwrap(), 2 + pag).map(|e| e.id));
}

#[test]
fn hit_y_entradas_en_rectangulo() {
    let (s, pid) = state_with(500, 2);
    let mut env = Env::new();
    let mut g = ready(&mut env, &s, pid, BOUNDS);
    let mut cv = Canvas::new(Backend::Vello, 1000, 600, 1.0);
    frame(&mut g, &mut env, &s, &mut cv, BOUNDS);
    let geo = g.geometry().unwrap();
    let c = geo.cell(3);
    let en = Point::new(c.x + 10.0, c.y + 10.0);
    assert_eq!(g.hit(en, BOUNDS), Some(HitTarget::Entry));
    assert_eq!(g.hit(Point::new(c.x + 10.0, c.bottom() + 1.0), BOUNDS), Some(HitTarget::Empty));
    assert_eq!(g.hit(Point::new(-1.0, 0.0), BOUNDS), None);
    assert_eq!(g.entry_at(en, BOUNDS, &s), g.entry(s.pane(pid).unwrap(), 3).map(|e| e.id));
    // Un rectángulo sobre las dos primeras celdas.
    let (a, b) = (geo.cell(0), geo.cell(1));
    let r = Rect::new(a.x + 5.0, a.y + 5.0, b.right() - a.x - 10.0, 10.0);
    assert_eq!(g.entries_in(r, BOUNDS, &s).len(), 2);
}

#[test]
fn cache_de_texto_por_entrada() {
    let (s, pid) = state_with(2_000, 2);
    let mut env = Env::new();
    let mut g = ready(&mut env, &s, pid, BOUNDS);
    let mut cv = Canvas::new(Backend::Vello, 1000, 600, 1.0);
    frame(&mut g, &mut env, &s, &mut cv, BOUNDS);
    let n = g.text_cache_len();
    let motor = env.text.cache_len();
    assert!(n > 0 && n < 120, "{n}");
    // Repintar no da forma a nada otra vez.
    frame(&mut g, &mut env, &s, &mut cv, BOUNDS);
    assert_eq!(g.text_cache_len(), n);
    assert_eq!(env.text.cache_len(), motor);
}

#[test]
fn cambio_de_filtro_y_de_zoom_actualizan_el_orden() {
    let (mut s, pid) = state_with(1_000, 2);
    let mut env = Env::new();
    let mut g = ready(&mut env, &s, pid, BOUNDS);
    assert_eq!(g.len(), 1_000);
    s.pane_mut(pid).unwrap().filter.pattern = "-000999".into();
    assert!(sync(&mut g, &mut env, &s), "cambió el contenido: hay que rehacer layout");
    assert_eq!(g.len(), 1);
    s.pane_mut(pid).unwrap().view = ViewMode::Grid { zoom: 4, icon: None };
    assert!(sync(&mut g, &mut env, &s));
    // Sin cambios, sync no pide nada.
    assert!(!sync(&mut g, &mut env, &s));
    // Una entrada renombrada con la misma longitud también se nota.
    s.pane_mut(pid).unwrap().filter.pattern.clear();
    sync(&mut g, &mut env, &s);
    let p = s.pane_mut(pid).unwrap();
    p.listing.entries[5].name = "zzzzzzzzzzzz.png".into();
    p.listing.reindex();
    sync(&mut g, &mut env, &s);
    let ultimo = g.visible_ids(&s).last().unwrap();
    assert_eq!(ultimo.name_lossy(), "zzzzzzzzzzzz.png");
}

/// Cada tecla del filtro filtra el orden sin texto que ya estaba (no vuelve a ordenar) y da lo
/// mismo que ordenar de cero; un renombre invalida esa base.
#[test]
fn filtro_por_tecla_filtra_la_base_igual_que_ordenar() {
    let (mut s, pid) = state_with(3_000, 2);
    let mut env = Env::new();
    let mut g = ready(&mut env, &s, pid, BOUNDS);
    let igual = |g: &GridView, s: &State, what: &str| {
        let p = s.pane(pid).unwrap();
        let full: Vec<String> =
            p.visible_order().iter().map(|&i| p.listing.entries[i].name_lossy().into_owned()).collect();
        let vista: Vec<String> = g.visible_ids(s).map(|e| e.name_lossy().into_owned()).collect();
        assert_eq!(vista, full, "{what}");
    };
    for t in ["1", "12", "zona-0012", "12", "", "9"] {
        s.pane_mut(pid).unwrap().filter.pattern = t.into();
        sync(&mut g, &mut env, &s);
        igual(&g, &s, t);
    }
    let p = s.pane_mut(pid).unwrap();
    let e = p.listing.entries[1].clone();
    p.listing.rename(&e.path, Entry { name: "a-99999.png".into(), path: "/prueba/a-99999.png".into(), ..e });
    sync(&mut g, &mut env, &s);
    igual(&g, &s, "renombre con texto");
    s.pane_mut(pid).unwrap().filter.pattern = "99".into();
    sync(&mut g, &mut env, &s);
    igual(&g, &s, "tecla tras el renombre");
}

#[test]
fn mientras_carga_no_reordena_a_cada_tanda() {
    let (mut s, pid) = state_with(2_000, 2);
    s.pane_mut(pid).unwrap().listing.status = ListStatus::Loading;
    let mut env = Env::new();
    let mut g = GridView::new(pid);
    sync(&mut g, &mut env, &s);
    assert_eq!(g.len(), 2_000);
    // Llega otra tanda 10 ms después: se difiere.
    let p = s.pane_mut(pid).unwrap();
    p.listing.entries.push(entry(5_000, "nuevo.png".into(), false));
    p.listing.reindex();
    let mut cx = env.cx(&s);
    cx.now_ms = 10;
    g.sync(&s, &mut cx);
    assert_eq!(g.len(), 2_000);
    // Al terminar de cargar se refleja todo.
    s.pane_mut(pid).unwrap().listing.status = ListStatus::Ready;
    sync(&mut g, &mut env, &s);
    assert_eq!(g.len(), 2_001);
}

#[test]
fn modo_lista_no_pinta_ni_responde() {
    let (mut s, pid) = state_with(100, 2);
    s.pane_mut(pid).unwrap().view = ViewMode::List { columns: vec![] };
    let mut env = Env::new();
    let mut g = GridView::new(pid);
    assert!(!sync(&mut g, &mut env, &s));
    assert_eq!(g.event(&wheel(50.0, Mods::NONE), BOUNDS, &mut env.cx(&s)), Response::default());
}

/// Una miniatura falsa: degradé con borde.
fn miniatura(w: u32, h: u32, tono: u8) -> SharedImage {
    let mut d = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let borde = x < 2 || y < 2 || x + 2 >= w || y + 2 >= h;
            d.extend_from_slice(&[
                (x * 255 / w) as u8 ^ tono,
                (y * 255 / h) as u8,
                tono.wrapping_mul(3),
                if borde { 255 } else { 235 },
            ]);
        }
    }
    Arc::new(Rgba::new(w, h, d).unwrap())
}

fn shots_dir() -> PathBuf {
    let d = nido_core::test_shots_dir("ola-2");
    let _ = std::fs::create_dir_all(&d);
    d
}

#[test]
fn snapshots_en_tres_niveles_de_zoom() {
    for (zoom, nombre) in [(0u8, "chico"), (2, "medio"), (4, "grande")] {
        let (mut s, pid) = state_with(300, zoom);
        // Nombres variados: largos (elipsis), cortos y con acentos.
        let nombres = [
            "Informe anual de actividades de la cooperativa 2026 versión final.pdf",
            "vacaciones.jpg",
            "música para el viaje.mp3",
            "README.md",
            "captura-de-pantalla-2026-11-28-153012.png",
            "Documentos",
        ];
        let p = s.pane_mut(pid).unwrap();
        for (i, n) in nombres.iter().enumerate() {
            let e = &mut p.listing.entries[i + 1];
            e.name = (*n).into();
            e.path = PathBuf::from("/prueba").join(n);
            e.kind = if i == 5 { EntryKind::Dir } else { EntryKind::File };
            e.mime = Some(Mime(
                match i {
                    0 => "application/pdf",
                    1 | 4 => "image/jpeg",
                    2 => "audio/mpeg",
                    3 => "text/plain",
                    _ => "inode/directory",
                }
                .into(),
            ));
        }
        p.listing.reindex();
        // Selección de dos entradas y el cursor en una de ellas.
        p.selection.ids.insert(EntryId(4));
        p.selection.ids.insert(EntryId(5));
        p.cursor = Some(EntryId(5));
        let mut env = Env::new();
        for (i, id) in [1usize, 2, 5, 7, 8].iter().enumerate() {
            let path = s.pane(pid).unwrap().entry(EntryId(*id as u64 + 1)).unwrap().path.clone();
            env.thumbs.have.insert(path, miniatura(160, 120 + 8 * i as u32, 30 * i as u8));
        }
        let b = Rect::new(0.0, 0.0, 720.0, 420.0);
        let mut g = ready(&mut env, &s, pid, b);
        let mut cv = Canvas::new(Backend::Vello, 720, 420, 1.0);
        frame(&mut g, &mut env, &s, &mut cv, b);
        // Pasa el mouse sobre el centro de la primera celda para ver el hover (en la esquina depende
        // de las fuentes instaladas).
        let c = g.geometry().unwrap().cell(0);
        let ev = UiEvent::Pointer {
            kind: PointerKind::Move,
            pos: Point::new(c.x + c.w / 2.0, c.y + c.h / 2.0),
            mods: Mods::NONE,
            time_ms: 0,
        };
        let r = g.event(&ev, b, &mut env.cx(&s));
        assert!(r.damage.is_some());
        frame(&mut g, &mut env, &s, &mut cv, b);
        let f = shots_dir().join(format!("W2-3-grid-zoom{zoom}-{nombre}.png"));
        cv.save_png(&f).expect("guardar png");
        assert!(f.metadata().map(|m| m.len() > 2_000).unwrap_or(false));
    }
}

/// 100 000 entradas, 1280×800 por software: tiempo por cuadro de scroll. En debug solo se
/// ejecuta; el umbral (< 16 ms) se exige en release:
/// `cargo test -p nido-ui --release rendimiento -- --nocapture`.
#[test]
fn rendimiento_scroll_100k() {
    let (mut s, pid) = state_with(100_000, 2);
    let mut env = Env::new();
    let b = Rect::new(0.0, 0.0, 1280.0, 800.0);
    let mut g = GridView::new(pid);
    let t0 = Instant::now();
    sync(&mut g, &mut env, &s);
    let t_orden = t0.elapsed();
    g.layout(Constraints::tight(Size::new(b.w, b.h)), &mut env.cx(&s));
    let mut cv = Canvas::new(Backend::Vello, 1280, 800, 1.0);
    let t0 = Instant::now();
    frame(&mut g, &mut env, &s, &mut cv, b);
    let t_frio = t0.elapsed();

    let n = 240;
    let (mut peor, mut total, mut t_sync) = (0.0f64, 0.0f64, 0.0f64);
    for k in 0..n {
        set_scroll(&mut s, pid, 37.0 * (k + 1) as f32);
        let t = Instant::now();
        sync(&mut g, &mut env, &s);
        t_sync += t.elapsed().as_secs_f64() * 1e3;
        let t = Instant::now();
        frame(&mut g, &mut env, &s, &mut cv, b);
        let ms = t.elapsed().as_secs_f64() * 1e3;
        total += ms;
        peor = peor.max(ms);
    }
    let media = total / n as f64;
    println!(
        "grid 100k: orden {:.1} ms, primer cuadro {:.1} ms, scroll {n} cuadros: media {media:.2} ms, peor {peor:.2} ms, sync medio {:.3} ms, textos en caché {}, wants {}",
        t_orden.as_secs_f64() * 1e3,
        t_frio.as_secs_f64() * 1e3,
        t_sync / n as f64,
        g.text_cache_len(),
        g.thumb_requests(),
    );
    if !cfg!(debug_assertions) {
        assert!(media < 16.0, "media {media:.2} ms");
    }
    assert!(g.thumb_requests() < 10_000, "no se pidieron miniaturas de todo el listado");
}

#[test]
fn la_rueda_puede_alejar_el_cursor_de_la_vista() {
    let (mut s, pid) = state_with(3_000, 2);
    let mut env = Env::new();
    let mut g = ready(&mut env, &s, pid, BOUNDS);
    let mut cv = Canvas::new(Backend::Vello, 1000, 600, 1.0);
    // Cursor en la primera entrada (ya a la vista).
    let id = g.entry(s.pane(pid).unwrap(), 0).unwrap().id;
    s.pane_mut(pid).unwrap().cursor = Some(id);
    sync(&mut g, &mut env, &s);
    assert!(g.follow_action(&s).is_none(), "ya está a la vista");
    frame(&mut g, &mut env, &s, &mut cv, BOUNDS);
    // La rueda baja mucho: el cursor queda fuera y eso está bien.
    let r = g.event(&wheel(2_000.0, Mods::NONE), BOUNDS, &mut env.cx(&s));
    let dy = r.actions[0].1.float("dy").unwrap() as f32;
    set_scroll(&mut s, pid, dy);
    sync(&mut g, &mut env, &s);
    assert!(g.follow_action(&s).is_none(), "no debe devolver el scroll al cursor");
    frame(&mut g, &mut env, &s, &mut cv, BOUNDS);
    assert_eq!(g.last_scroll, dy, "se dibuja con el scroll del estado");
}

#[test]
fn carpetas_con_fotos_apiladas() {
    let (mut s, pid) = state_with(12, 3);
    let p = s.pane_mut(pid).unwrap();
    p.listing.entries[0].name = "Wallpapers".into();
    p.listing.entries[0].path = PathBuf::from("/prueba/Wallpapers");
    p.listing.reindex();
    p.sort.folders_first = true;
    let fotos: Vec<PathBuf> = (0..3).map(|i| PathBuf::from(format!("/prueba/Wallpapers/{i}.png"))).collect();
    let mut env = Env::new();
    env.thumbs.folders.insert(PathBuf::from("/prueba/Wallpapers"), fotos.clone().into());
    let b = Rect::new(0.0, 0.0, 720.0, 300.0);
    let mut g = ready(&mut env, &s, pid, b);
    let mut cv = Canvas::new(Backend::Vello, 720, 300, 1.0);
    frame(&mut g, &mut env, &s, &mut cv, b);
    // Pregunta por las carpetas (la de las fotos y la vacía) y pide las miniaturas de las fotos.
    let asks = env.thumbs.folder_asks.borrow().clone();
    assert!(asks.contains(&PathBuf::from("/prueba/Wallpapers")), "{asks:?}");
    assert!(asks.contains(&PathBuf::from("/prueba/zona-000010")), "{asks:?}");
    for f in &fotos {
        assert!(env.thumbs.wants.borrow().contains(f), "pide {f:?}");
    }
    // Las fotos cuentan como visibles (el servicio no las descarta) y la carpeta también.
    let vis = g.visible_paths(&s, b);
    assert!(fotos.iter().all(|f| vis.contains(f)), "{vis:?}");
    assert!(vis.contains(&PathBuf::from("/prueba/Wallpapers")));

    // Llegan: se apilan sobre el icono (hay marco blanco donde antes no había nada).
    let celda = g.geometry().unwrap().cell(0);
    let antes = cv.pixels().to_vec();
    for (i, f) in fotos.iter().enumerate() {
        env.thumbs.have.insert(f.clone(), miniatura(160, 100 + 20 * i as u32, 60 * i as u8));
    }
    frame(&mut g, &mut env, &s, &mut cv, b);
    let w = 720usize;
    let distinto = (celda.y as usize..(celda.y + celda.h) as usize)
        .flat_map(|y| (celda.x as usize..(celda.x + celda.w) as usize).map(move |x| (y * w + x) * 4))
        .filter(|&i| antes[i..i + 4] != cv.pixels()[i..i + 4])
        .count();
    assert!(distinto > 500, "solo cambiaron {distinto} píxeles");
    let f = shots_dir().join("W2-3-grid-carpeta-con-fotos.png");
    cv.save_png(&f).expect("guardar png");

    // Apagado en la configuración: ni se pregunta.
    s.config.thumbnails.folders = false;
    env.thumbs.folder_asks.borrow_mut().clear();
    frame(&mut g, &mut env, &s, &mut cv, b);
    assert!(env.thumbs.folder_asks.borrow().is_empty());
}

#[test]
fn lo_cortado_se_ve_atenuado() {
    let (mut s, pid) = state_with(12, 2);
    let mut env = Env::new();
    let b = Rect::new(0.0, 0.0, 720.0, 300.0);
    let mut g = ready(&mut env, &s, pid, b);
    let mut cv = Canvas::new(Backend::Vello, 720, 300, 1.0);
    frame(&mut g, &mut env, &s, &mut cv, b);
    let antes = cv.pixels().to_vec();
    let i = g.order[1];
    let path = s.pane(pid).unwrap().listing.entries[i as usize].path.clone();
    s.clipboard.set_files(vec![path], nido_core::state::ClipMode::Cut);
    frame(&mut g, &mut env, &s, &mut cv, b);
    let celda = g.geometry().unwrap().cell(1);
    let w = 720usize;
    let cambio = |y0: f32, y1: f32, x0: f32, x1: f32| {
        (y0 as usize..y1 as usize)
            .flat_map(|y| (x0 as usize..x1 as usize).map(move |x| (y * w + x) * 4))
            .filter(|&k| antes[k..k + 4] != cv.pixels()[k..k + 4])
            .count()
    };
    assert!(cambio(celda.y, celda.bottom(), celda.x, celda.right()) > 200, "la celda cortada cambia");
    let otra = g.geometry().unwrap().cell(3);
    assert_eq!(cambio(otra.y, otra.bottom(), otra.x, otra.right()), 0, "las demás no");
}

#[test]
fn arrastrar_la_barra_desplaza() {
    let (s, pid) = state_with(2000, 2);
    let mut env = Env::new();
    let mut g = ready(&mut env, &s, pid, BOUNDS);
    let mut cv = Canvas::new(Backend::Vello, 1000, 600, 1.0);
    frame(&mut g, &mut env, &s, &mut cv, BOUNDS);
    let ev = |kind, y: f32| UiEvent::Pointer { kind, pos: Point::new(995.0, y), mods: Mods::NONE, time_ms: 0 };
    let dy = |r: &Response| r.actions.first().and_then(|a| a.1.float("dy")).unwrap_or(0.0);
    // Agarrar la barra (arriba) no salta; arrastrarla hasta abajo lleva al final.
    let r = g.event(&ev(PointerKind::Down(nido_core::input::Button::Left), 10.0), BOUNDS, &mut env.cx(&s));
    assert!(r.consumed && dy(&r).abs() < 1.0, "{r:?}");
    let r = g.event(&ev(PointerKind::Move, 2000.0), BOUNDS, &mut env.cx(&s));
    let max = g.geometry().unwrap().max_scroll(BOUNDS.h) as f64;
    assert!((dy(&r) - max).abs() < 1.0, "{} vs {max}", dy(&r));
    let r = g.event(&ev(PointerKind::Up(nido_core::input::Button::Left), 2000.0), BOUNDS, &mut env.cx(&s));
    assert!(r.consumed && r.actions.is_empty());
    // Un clic a mitad del recorrido salta hacia ahí.
    let r = g.event(&ev(PointerKind::Down(nido_core::input::Button::Left), 300.0), BOUNDS, &mut env.cx(&s));
    assert!((dy(&r) - max / 2.0).abs() < max * 0.05, "{} de {max}", dy(&r));
    // Lejos de la barra, los clics siguen siendo de la selección.
    let lejos = UiEvent::Pointer {
        kind: PointerKind::Down(nido_core::input::Button::Left),
        pos: Point::new(300.0, 300.0),
        mods: Mods::NONE,
        time_ms: 0,
    };
    g.event(&ev(PointerKind::Up(nido_core::input::Button::Left), 300.0), BOUNDS, &mut env.cx(&s));
    assert!(!g.event(&lejos, BOUNDS, &mut env.cx(&s)).consumed);
}

/// Carpetas con su color propio (`ops.folder_color`): cada una se pinta del suyo y las demás
/// quedan neutras.
#[test]
fn carpetas_de_colores() {
    let (mut s, pid) = state_with(10, 2);
    let colores = ["#e5484d", "#f76b15", "#f5c400", "#30a46c", "#12a594", "#0090ff", "#8e4ec6", "#d6409f", "#8b8d98"];
    let p = s.pane_mut(pid).unwrap();
    for (i, e) in p.listing.entries.iter_mut().enumerate() {
        e.kind = EntryKind::Dir;
        e.name = format!("carpeta {i}").into();
        e.path = PathBuf::from("/prueba").join(format!("carpeta {i}"));
    }
    p.listing.reindex();
    for (i, c) in colores.iter().enumerate() {
        s.folder_colors.insert(format!("/prueba/carpeta {i}"), (*c).into());
    }
    let mut env = Env::new();
    let b = Rect::new(0.0, 0.0, 720.0, 300.0);
    let mut g = ready(&mut env, &s, pid, b);
    let mut cv = Canvas::new(Backend::Vello, 720, 300, 1.0);
    frame(&mut g, &mut env, &s, &mut cv, b);
    let f = shots_dir().join("carpetas-de-colores.png");
    cv.save_png(&f).expect("guardar png");
    // La celda de la primera carpeta tiene color fuerte; la de la última (sin color), no.
    let geo = g.geometry().unwrap();
    let px = cv.pixels();
    let saturacion = |i: usize| {
        let c = geo.cell(i);
        let mut best = 0i32;
        for y in c.y as usize..(c.bottom() as usize).min(300) {
            for x in c.x as usize..(c.right() as usize).min(720) {
                let k = (y * 720 + x) * 4;
                let (a, b, c) = (px[k] as i32, px[k + 1] as i32, px[k + 2] as i32);
                best = best.max(a.max(b).max(c) - a.min(b).min(c));
            }
        }
        best
    };
    assert!(saturacion(0) > 100, "la carpeta roja: {}", saturacion(0));
    assert!(saturacion(9) < 40, "la carpeta sin color: {}", saturacion(9));
}
