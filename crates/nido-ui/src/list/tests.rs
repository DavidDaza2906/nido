//! Tests de la vista de lista: encabezado (ordenar, redimensionar), hit-test, scroll, caché
//! de layouts, snapshot PNG y la medición con 100 000 filas.

use super::*;
use crate::{ColumnInfo, PluginMenuEntry, PluginSource, PreviewSource, ThumbSource};
use nido_core::action::Registry;
use nido_core::config::{Config, Keymap, Layout, Menus};
use nido_core::entry::Mime;
use nido_core::event::PreviewContent;
use nido_core::location::Location;
use nido_core::state::{ClipMode, MenuContext};
use nido_px::{Backend, Icons, TextEngine};
use nido_theme::Theme;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

// --- fakes ---------------------------------------------------------------------------------

#[derive(Default)]
struct Thumbs {
    wanted: RefCell<Vec<PathBuf>>,
    have: HashMap<PathBuf, SharedImage>,
}

impl ThumbSource for Thumbs {
    fn get(&self, path: &Path, _size_px: u32) -> Option<SharedImage> {
        self.have.get(path).cloned()
    }

    fn want(&self, path: &Path, _size_px: u32) {
        self.wanted.borrow_mut().push(path.to_path_buf());
    }
}

struct Previews;

impl PreviewSource for Previews {
    fn get(&self, _path: &Path) -> Option<PreviewContent> {
        None
    }

    fn want(&self, _path: &Path, _mime: Option<&str>, _width: u32, _height: u32) {}
}

#[derive(Default)]
struct Plugins {
    calls: u32,
}

impl PluginSource for Plugins {
    fn columns(&self) -> Vec<ColumnInfo> {
        vec![ColumnInfo { id: ColumnId("plugin:git.estado".into()), title: "Git".into(), width: 60.0 }]
    }

    fn column_value(&mut self, _col: &ColumnId, e: &Entry) -> Option<String> {
        self.calls += 1;
        (!e.is_dir_like()).then(|| if e.name_lossy().len().is_multiple_of(2) { "M".into() } else { "?".into() })
    }

    fn menu_items(&self, _ctx: MenuContext) -> Vec<PluginMenuEntry> {
        vec![]
    }
}

struct Fx {
    state: State,
    window: nido_core::ids::WindowId,
    theme: Theme,
    layout: Layout,
    menus: Menus,
    keymap: Keymap,
    text: TextEngine,
    icons: Icons,
    reg: Registry,
    thumbs: Thumbs,
    previews: Previews,
    plugins: Plugins,
}

impl Fx {
    fn new(entries: Vec<Entry>) -> Fx {
        let theme = Theme::default();
        let layout = Layout::default();
        let mut state = State::new(Location::local("/tmp/nido-lista"), Config::default(), layout.clone());
        let window = state.windows[0].id;
        {
            let p = state.windows[0].pane_mut();
            p.view = ViewMode::List { columns: layout.list_columns.clone() };
            p.listing.entries = entries;
            p.listing.status = ListStatus::Ready;
            p.listing.reindex();
        }
        Fx {
            state,
            window,
            text: TextEngine::new(&theme.font),
            theme,
            layout,
            menus: Menus::default(),
            keymap: Keymap::default(),
            icons: Icons::new(""),
            reg: Registry::new(),
            thumbs: Thumbs::default(),
            previews: Previews,
            plugins: Plugins::default(),
        }
    }

    fn cx(&mut self) -> Cx<'_> {
        Cx {
            state: &self.state,
            window: self.window,
            theme: &self.theme,
            layout: &self.layout,
            menus: &self.menus,
            keymap: &self.keymap,
            text: &mut self.text,
            icons: &mut self.icons,
            actions: &self.reg,
            thumbs: &self.thumbs,
            previews: &self.previews,
            plugins: &mut self.plugins,
            now_ms: 0,
        }
    }

    fn pane_id(&self) -> PaneId {
        self.state.windows[0].pane().id
    }

    fn pane_mut(&mut self) -> &mut Pane {
        self.state.windows[0].pane_mut()
    }

    /// Crea la vista, la sincroniza y le da tamaño.
    fn view(&mut self, b: Rect) -> ListView {
        let mut v = ListView::new(self.pane_id());
        self.sync(&mut v);
        let mut cx = self.cx();
        v.layout(Constraints::tight(Size::new(b.w, b.h)), &mut cx);
        v
    }

    fn sync(&mut self, v: &mut ListView) -> bool {
        let mut cx = self.cx();
        let state = cx.state;
        v.sync(state, &mut cx)
    }

    fn ev(&mut self, v: &mut ListView, kind: PointerKind, x: f32, y: f32, b: Rect) -> Response {
        let ev = UiEvent::Pointer { kind, pos: Point::new(x, y), mods: Mods::NONE, time_ms: 0 };
        let mut cx = self.cx();
        v.event(&ev, b, &mut cx)
    }

    fn click(&mut self, v: &mut ListView, x: f32, y: f32, b: Rect) -> Response {
        let a = self.ev(v, PointerKind::Down(Button::Left), x, y, b);
        a.merge(self.ev(v, PointerKind::Up(Button::Left), x, y, b))
    }

    fn wheel(&mut self, v: &mut ListView, steps: i32, b: Rect) -> Response {
        let k = PointerKind::Scroll { dx: 0.0, dy: 0.0, discrete_x: 0, discrete_y: steps * 120 };
        let r = self.ev(v, k, b.x + 50.0, b.y + 100.0, b);
        v.settle();
        r
    }

    fn paint(&mut self, v: &mut ListView, cv: &mut Canvas, b: Rect) {
        cv.begin(&[]);
        let mut cx = self.cx();
        v.paint(cv, b, &mut cx);
        cv.finish();
    }
}

fn secs(s: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(s)
}

fn file(id: u64, name: &str, size: u64, mime: &str) -> Entry {
    Entry {
        id: EntryId(id),
        name: name.into(),
        path: PathBuf::from("/tmp/nido-lista").join(name),
        kind: EntryKind::File,
        size: Some(size),
        mtime: Some(secs(1_795_860_300 - (id % 20_000) * 3_600 * 7)),
        mode: 0o100644,
        hidden: name.starts_with('.'),
        mime: Some(Mime(mime.into())),
        trash: None,
    }
}

fn dir(id: u64, name: &str) -> Entry {
    Entry {
        kind: EntryKind::Dir,
        size: None,
        mode: 0o040755,
        mime: Some(Mime("inode/directory".into())),
        ..file(id, name, 0, "")
    }
}

fn many(n: u64) -> Vec<Entry> {
    (0..n)
        .map(|i| {
            let name = match i % 4 {
                0 => format!("informe-{i:06}-final.pdf"),
                1 => format!("Foto vacaciones {i} año Ñandú.jpeg"),
                2 => format!("文件夹 测试 {i}.txt"),
                _ => format!("datos_{i}.csv"),
            };
            let mime = ["application/pdf", "image/jpeg", "text/plain", "text/csv"][(i % 4) as usize];
            file(i + 1, &name, i * 977 % 5_000_000, mime)
        })
        .collect()
}

const B: Rect = Rect::new(0.0, 0.0, 800.0, 400.0);

fn action_names(r: &Response) -> Vec<&str> {
    r.actions.iter().map(|(a, _)| a.as_str()).collect()
}

fn shots() -> PathBuf {
    let d = nido_core::test_shots_dir("ola-2");
    std::fs::create_dir_all(&d).expect("crear docs/shots/ola-2");
    d
}

// --- tests ---------------------------------------------------------------------------------

#[test]
fn columnas_de_layout_toml() {
    let mut fx = Fx::new(many(3));
    let v = fx.view(B);
    let w = v.column_widths();
    let ids: Vec<&str> = w.iter().map(|(c, _)| c.0.as_str()).collect();
    assert_eq!(ids, ["name", "size", "mtime", "kind"]);
    // name es flexible: lo que sobra de 800 - 90 - 150 - 140.
    assert_eq!(w[0].1, 420.0);
    assert_eq!(w[1].1, 90.0);
}

#[test]
fn columna_de_plugin_con_titulo_y_valor() {
    let mut fx = Fx::new(many(5));
    fx.pane_mut().view = ViewMode::List {
        columns: vec![
            nido_core::config::ColumnSpec { id: ColumnId("name".into()), width: 0.0 },
            nido_core::config::ColumnSpec { id: ColumnId("plugin:git.estado".into()), width: 0.0 },
        ],
    };
    let mut v = fx.view(B);
    assert_eq!(v.specs[1].title, "Git");
    assert_eq!(v.column_widths()[1].1, 60.0);
    let mut cv = Canvas::new(Backend::Vello, 800, 400, 1.0);
    fx.paint(&mut v, &mut cv, B);
    assert_eq!(fx.plugins.calls, 5, "un valor por fila visible, una sola vez");
    fx.paint(&mut v, &mut cv, B);
    assert_eq!(fx.plugins.calls, 5, "pintar otra vez no vuelve a preguntar");
}

#[test]
fn clic_en_encabezado_ordena() {
    let mut fx = Fx::new(many(3));
    let pane = fx.pane_id();
    let mut v = fx.view(B);
    // «Tamaño» va de 420 a 510.
    let r = fx.click(&mut v, 460.0, 10.0, B);
    assert!(r.consumed);
    assert_eq!(action_names(&r), ["view.sort"]);
    let args = &r.actions[0].1;
    assert_eq!(args.str("key"), Some("size"));
    assert_eq!(args.pane(), Some(pane));

    // Si ya estaba ordenado por tamaño, invierte.
    fx.pane_mut().sort.key = SortKey::Size;
    fx.sync(&mut v);
    let r = fx.click(&mut v, 460.0, 10.0, B);
    assert_eq!(action_names(&r), ["view.sort_desc"]);
    assert_eq!(r.actions[0].1.bool("desc"), Some(true));
    assert_eq!(r.actions[0].1.pane(), Some(pane));

    // Apretar en una columna y soltar en otra no hace nada.
    fx.ev(&mut v, PointerKind::Down(Button::Left), 460.0, 10.0, B);
    let r = fx.ev(&mut v, PointerKind::Up(Button::Left), 600.0, 10.0, B);
    assert!(r.actions.is_empty());

    // «Permisos» no se puede ordenar.
    fx.pane_mut().view =
        ViewMode::List { columns: vec![nido_core::config::ColumnSpec { id: ColumnId("perms".into()), width: 100.0 }] };
    fx.sync(&mut v);
    assert!(fx.click(&mut v, 50.0, 10.0, B).actions.is_empty());
}

#[test]
fn arrastrar_borde_redimensiona() {
    let mut fx = Fx::new(many(3));
    let mut v = fx.view(B);
    // Pasar por encima del borde de «Nombre» (x = 420) pide el cursor de redimensionar.
    let r = fx.ev(&mut v, PointerKind::Move, 421.0, 12.0, B);
    assert_eq!(r.platform, vec![PlatformRequest::Cursor("col-resize")]);
    let r = fx.ev(&mut v, PointerKind::Down(Button::Left), 421.0, 12.0, B);
    assert!(r.consumed && r.actions.is_empty());
    let r = fx.ev(&mut v, PointerKind::Move, 371.0, 200.0, B);
    assert!(r.damage.is_some());
    assert_eq!(v.column_widths()[0].1, 370.0);
    // Más chico que el mínimo, no.
    fx.ev(&mut v, PointerKind::Move, -500.0, 200.0, B);
    assert_eq!(v.column_widths()[0].1, MIN_COLUMN_WIDTH);
    fx.ev(&mut v, PointerKind::Move, 301.0, 200.0, B);
    let r = fx.ev(&mut v, PointerKind::Up(Button::Left), 301.0, 200.0, B);
    // No hay acción integrada para persistir el ancho (RFC 0001-W2-2): no se inventa una.
    assert!(r.actions.is_empty());
    assert!(r.relayout);
    assert_eq!(v.column_widths()[0].1, 300.0);
    // Soltar no ordena (el arrastre empezó en el borde).
    assert!(!r.actions.iter().any(|(a, _)| a.as_str() == "view.sort"));
    // Las demás columnas se corren.
    assert_eq!(v.place(B.w)[1].x, 300.0);
    // El ancho sobrevive a un sync (es estado efímero de la vista).
    fx.sync(&mut v);
    assert_eq!(v.column_widths()[0].1, 300.0);
}

#[test]
fn hit_args_del_encabezado_trae_la_columna() {
    let mut fx = Fx::new(many(3));
    let b = Rect::new(100.0, 50.0, 800.0, 400.0);
    let v = fx.view(b);
    let placed = v.place(b.w);
    // La primera columna es el nombre; la segunda, la que sigue en `layout.list_columns`.
    let x0 = b.x + placed[0].x + placed[0].w / 2.0;
    let x1 = b.x + placed[1].x + placed[1].w / 2.0;
    assert_eq!(v.hit_args(Point::new(x0, 60.0), b).str("column"), Some("name"));
    assert_eq!(v.hit_args(Point::new(x1, 60.0), b).str("column"), Some(v.specs[1].id.0.as_str()));
    // Fuera del encabezado no hay `column`.
    assert_eq!(v.hit_args(Point::new(x1, 50.0 + 28.0 + 5.0), b).str("column"), None);
}

#[test]
fn hit_test() {
    let mut fx = Fx::new(many(3));
    let b = Rect::new(100.0, 50.0, 800.0, 400.0);
    let v = fx.view(b);
    assert_eq!(v.hit(Point::new(150.0, 60.0), b), Some(HitTarget::Header), "el encabezado tiene su zona");
    assert_eq!(v.hit(Point::new(150.0, 50.0 + 28.0 + 5.0), b), Some(HitTarget::Entry));
    assert_eq!(v.hit(Point::new(150.0, 50.0 + 28.0 * 3.0 + 27.0), b), Some(HitTarget::Entry));
    assert_eq!(v.hit(Point::new(150.0, 50.0 + 28.0 * 4.0 + 1.0), b), Some(HitTarget::Empty));
    assert_eq!(v.hit(Point::new(50.0, 100.0), b), None);
    let first = v.order()[0];
    assert_eq!(v.entry_at(Point::new(150.0, 50.0 + 28.0 + 5.0), b), Some(first));
    assert_eq!(v.entry_at(Point::new(150.0, 300.0), b), None);
    assert_eq!(v.row_rect(first, b), Some(Rect::new(100.0, 78.0, 800.0, 28.0)));
    let all = v.entries_in_rect(Rect::new(120.0, 80.0, 50.0, 60.0), b);
    assert_eq!(all, v.order()[..3].to_vec());
}

#[test]
fn los_clics_en_filas_son_de_la_seleccion() {
    let mut fx = Fx::new(many(3));
    let mut v = fx.view(B);
    let r = fx.click(&mut v, 100.0, 40.0, B);
    assert!(!r.consumed && r.actions.is_empty(), "W2-4 decide qué hacer con el clic");
}

#[test]
fn rueda_desplaza_y_avisa_al_estado() {
    let mut fx = Fx::new(many(1000));
    let pane = fx.pane_id();
    let mut v = fx.view(B);
    let r = fx.wheel(&mut v, 1, B);
    assert_eq!(action_names(&r), ["view.scroll"]);
    assert_eq!(r.actions[0].1.float("dy"), Some(112.0));
    assert_eq!(r.actions[0].1.pane(), Some(pane));
    assert_eq!(v.scroll(), 112.0);
    // Dos pasos más antes de que el estado se entere: cada dy es relativo a lo ya pedido.
    let r = fx.wheel(&mut v, 2, B);
    assert_eq!(r.actions[0].1.float("dy"), Some(224.0));
    assert_eq!(v.scroll(), 336.0);
    // Llega el estado con lo pedido: no salta.
    fx.pane_mut().scroll = 112.0;
    fx.sync(&mut v);
    assert_eq!(v.scroll(), 336.0, "valor intermedio propio: se ignora");
    fx.pane_mut().scroll = 336.0;
    fx.sync(&mut v);
    assert_eq!(v.scroll(), 336.0);
    assert_eq!(v.scroll_action(), None);
    // Un cambio ajeno (otra acción view.scroll) sí se adopta.
    fx.pane_mut().scroll = 1000.0;
    fx.sync(&mut v);
    assert_eq!(v.scroll(), 1000.0);
    // Arriba de todo no se pasa de 0, y no avisa si no se movió.
    let r = fx.wheel(&mut v, -100, B);
    assert_eq!(v.scroll(), 0.0);
    assert_eq!(r.actions[0].1.float("dy"), Some(-1000.0));
    let r = fx.wheel(&mut v, -1, B);
    assert!(r.consumed && r.actions.is_empty());
    // Abajo de todo: 1000 filas × 28 − (400 − 28).
    fx.wheel(&mut v, 10_000, B);
    assert_eq!(v.scroll(), 28_000.0 - 372.0);
    // Ctrl+rueda es zoom (keymap): no la toca.
    let ev = UiEvent::Pointer {
        kind: PointerKind::Scroll { dx: 0.0, dy: 30.0, discrete_x: 0, discrete_y: 0 },
        pos: Point::new(50.0, 100.0),
        mods: Mods::CTRL,
        time_ms: 0,
    };
    let mut cx = fx.cx();
    assert_eq!(v.event(&ev, B, &mut cx), Response::default());
}

#[test]
fn el_scroll_sigue_al_cursor() {
    let mut fx = Fx::new(many(1000));
    let mut v = fx.view(B);
    let id = v.order()[500];
    fx.pane_mut().cursor = Some(id);
    assert!(fx.sync(&mut v));
    // Fila 500: arriba en 14 000; el cuerpo mide 372.
    assert_eq!(v.scroll(), 14_000.0 + 28.0 - 372.0);
    let (a, args) = v.scroll_action().expect("hay que avisar al estado");
    assert_eq!(a.as_str(), "view.scroll");
    assert_eq!(args.float("dy"), Some(14_000.0 + 28.0 - 372.0));
    // Moverse dentro de lo visible no desplaza.
    fx.pane_mut().cursor = Some(v.order()[495]);
    assert!(!fx.sync(&mut v));
    assert_eq!(v.scroll(), 14_000.0 + 28.0 - 372.0);
    // Volver al principio.
    fx.pane_mut().cursor = Some(v.order()[0]);
    fx.sync(&mut v);
    assert_eq!(v.scroll(), 0.0);
}

#[test]
fn orden_filtro_y_carpetas_primero() {
    let mut fx = Fx::new(vec![
        file(1, "b.txt", 300, "text/plain"),
        file(2, "a.txt", 100, "text/plain"),
        dir(3, "zeta"),
        file(4, ".oculto", 50, "text/plain"),
        file(5, "c10.txt", 200, "text/plain"),
        file(6, "c2.txt", 200, "text/plain"),
    ]);
    let mut v = fx.view(B);
    assert_eq!(v.order(), [EntryId(3), EntryId(2), EntryId(1), EntryId(6), EntryId(5)]);
    fx.pane_mut().sort.key = SortKey::Size;
    fx.pane_mut().sort.desc = true;
    fx.sync(&mut v);
    // Las carpetas siguen primero también al invertir, y el desempate por nombre se invierte
    // con el resto (así lo hace `nido_core::sort`).
    assert_eq!(v.order()[1..], [EntryId(1), EntryId(5), EntryId(6), EntryId(2)]);
    fx.pane_mut().filter.show_hidden = true;
    fx.sync(&mut v);
    assert!(v.order().contains(&EntryId(4)));
    // Un cambio que no toca el orden no lo recalcula (mismo resultado, sin trabajo).
    let before = v.order_key.clone();
    fx.pane_mut().cursor = Some(EntryId(1));
    fx.sync(&mut v);
    assert_eq!(v.order_key, before);
}

/// Simula el listado progresivo: tandas al final del listado, `sync` después de cada una.
/// Devuelve el tiempo de cada `sync`.
fn load_in_chunks(fx: &mut Fx, v: &mut ListView, all: &[Entry], chunk: usize) -> Vec<Duration> {
    let mut times = vec![];
    for c in all.chunks(chunk) {
        for e in c {
            fx.pane_mut().listing.upsert(e.clone());
        }
        let t = Instant::now();
        fx.sync(v);
        times.push(t.elapsed());
    }
    times
}

#[test]
fn orden_incremental_igual_al_completo() {
    let mut all = many(3000);
    // Mezclar un poco: carpetas, ocultos y tamaños repetidos en el medio de las tandas.
    for (i, e) in all.iter_mut().enumerate() {
        if i % 37 == 0 {
            e.kind = EntryKind::Dir;
            e.size = None;
        }
        if i % 53 == 0 {
            e.name = format!(".oculto-{i}").into();
            e.hidden = true;
        }
    }
    for sort in [SortKey::Name, SortKey::Size, SortKey::Mtime, SortKey::Kind] {
        for desc in [false, true] {
            let mut fx = Fx::new(vec![]);
            fx.pane_mut().sort.key = sort.clone();
            fx.pane_mut().sort.desc = desc;
            let mut v = fx.view(B);
            load_in_chunks(&mut fx, &mut v, &all, 512);
            let full: Vec<EntryId> = fx.state.windows[0]
                .pane()
                .visible_order()
                .iter()
                .map(|&i| fx.state.windows[0].pane().listing.entries[i].id)
                .collect();
            assert_eq!(v.order(), full, "{sort:?} desc={desc}");

            // Cambios del watcher (borrar, renombrar, cambiar tamaño): mismo resultado que
            // ordenar de cero.
            let p = fx.pane_mut();
            let gone: Vec<PathBuf> = p.listing.entries.iter().step_by(7).map(|e| e.path.clone()).collect();
            p.listing.remove_paths(&gone);
            let e = p.listing.entries[10].clone();
            p.listing.rename(
                &e.path,
                Entry {
                    name: "000-primero.txt".into(),
                    path: "/tmp/nido-lista/000-primero.txt".into(),
                    size: Some(1),
                    ..e
                },
            );
            p.listing.entries[20].size = Some(9_999_999_999);
            fx.sync(&mut v);
            let pane = fx.state.windows[0].pane();
            let full: Vec<EntryId> = pane.visible_order().iter().map(|&i| pane.listing.entries[i].id).collect();
            assert_eq!(v.order(), full, "watcher {sort:?} desc={desc}");
        }
    }
}

/// Cada tecla del filtro filtra el orden ya armado (sin volver a ordenar) y da lo mismo que
/// ordenar de cero, también al borrar letras, cambiar el orden o al llegar cambios.
#[test]
fn filtro_por_tecla_igual_que_ordenar_de_cero() {
    let mut fx = Fx::new(many(3000));
    let mut v = fx.view(B);
    fx.sync(&mut v);
    let check = |fx: &mut Fx, v: &mut ListView, what: &str| {
        fx.sync(v);
        let pane = fx.state.windows[0].pane();
        let full: Vec<EntryId> = pane.visible_order().iter().map(|&i| pane.listing.entries[i].id).collect();
        assert_eq!(v.order(), full, "{what}");
    };
    for t in ["1", "12", "123", "12", "", "9", "99"] {
        fx.pane_mut().filter.pattern = t.into();
        check(&mut fx, &mut v, t);
    }
    fx.pane_mut().sort.desc = true;
    check(&mut fx, &mut v, "desc con texto");
    fx.pane_mut().filter.pattern = "9".into();
    check(&mut fx, &mut v, "borrar una letra tras cambiar el orden");
    let e = fx.pane_mut().listing.entries[0].clone();
    fx.pane_mut()
        .listing
        .rename(&e.path, Entry { name: "999-nuevo".into(), path: "/tmp/nido-lista/999-nuevo".into(), ..e });
    check(&mut fx, &mut v, "renombre");
    fx.pane_mut().filter.pattern = "99".into();
    check(&mut fx, &mut v, "tecla tras el renombre");
}

#[test]
fn cache_de_layouts_por_entrada() {
    let mut fx = Fx::new(many(2000));
    let mut v = fx.view(B);
    let mut cv = Canvas::new(Backend::Vello, 800, 400, 1.0);
    fx.paint(&mut v, &mut cv, B);
    let rows = v.visible_rows() + 1;
    let first = v.shaped;
    assert!(first >= (rows * 4 - 4) as u64 && first <= ((rows + 1) * 4) as u64, "{first} formas para {rows} filas");
    // Volver a pintar y desplazarse por lo ya visto no da forma a nada.
    fx.paint(&mut v, &mut cv, B);
    fx.wheel(&mut v, 1, B);
    fx.paint(&mut v, &mut cv, B);
    let after_scroll = v.shaped;
    assert!(after_scroll > first, "las 3 filas nuevas sí");
    fx.wheel(&mut v, -1, B);
    fx.paint(&mut v, &mut cv, B);
    fx.wheel(&mut v, 1, B);
    fx.paint(&mut v, &mut cv, B);
    assert_eq!(v.shaped, after_scroll, "filas ya vistas: cero shaping");

    // Renombrar una entrada visible invalida solo esa fila.
    let id = v.order()[5];
    let p = fx.pane_mut();
    let i = p.listing.entries.iter().position(|e| e.id == id).unwrap();
    p.listing.entries[i].name = "renombrado.pdf".into();
    fx.sync(&mut v);
    fx.paint(&mut v, &mut cv, B);
    assert!(v.shaped - after_scroll <= 4, "solo la fila renombrada");
    assert!(v.shaped > after_scroll);

    // Ensanchar la columna del nombre: solo se rehacen los nombres que estaban cortados.
    let s0 = v.shaped;
    fx.ev(&mut v, PointerKind::Down(Button::Left), 420.0, 10.0, B);
    fx.ev(&mut v, PointerKind::Move, 520.0, 10.0, B);
    fx.ev(&mut v, PointerKind::Up(Button::Left), 520.0, 10.0, B);
    fx.paint(&mut v, &mut cv, B);
    assert!(v.shaped - s0 < rows as u64, "los nombres que entraban no se rehacen");

    // Listado nuevo (otra generación): la caché se vacía.
    fx.pane_mut().listing.generation += 1;
    fx.sync(&mut v);
    assert!(v.rows.is_empty());
}

#[test]
fn miniaturas_si_las_hay() {
    let mut fx = Fx::new(vec![file(1, "foto.png", 10, "image/png"), file(2, "b.txt", 10, "text/plain")]);
    let mut v = fx.view(B);
    let mut cv = Canvas::new(Backend::Vello, 800, 400, 1.0);
    fx.paint(&mut v, &mut cv, B);
    let wanted = fx.thumbs.wanted.borrow().clone();
    assert_eq!(wanted, vec![PathBuf::from("/tmp/nido-lista/foto.png")], "solo imágenes y vídeos");
    fx.paint(&mut v, &mut cv, B);
    assert_eq!(fx.thumbs.wanted.borrow().len(), 1, "se pide una vez por entrada");
}

#[test]
fn hover_dana_solo_las_filas() {
    let mut fx = Fx::new(many(20));
    let mut v = fx.view(B);
    let r = fx.ev(&mut v, PointerKind::Move, 100.0, 28.0 + 10.0, B);
    assert_eq!(r.damage, Some(Rect::new(0.0, 28.0, 800.0, 28.0)));
    assert!(!r.consumed);
    let r = fx.ev(&mut v, PointerKind::Move, 100.0, 28.0 * 2.0 + 10.0, B);
    assert_eq!(r.damage, Some(Rect::new(0.0, 28.0, 800.0, 56.0)));
    let r = fx.ev(&mut v, PointerKind::Move, 120.0, 28.0 * 2.0 + 12.0, B);
    assert_eq!(r.damage, None);
    let r = fx.ev(&mut v, PointerKind::Leave, 0.0, 0.0, B);
    assert!(r.damage.is_some());
}

#[test]
fn panel_vacio_cargando_y_sin_panel() {
    let mut fx = Fx::new(vec![]);
    fx.pane_mut().listing.status = ListStatus::Loading;
    let mut v = fx.view(B);
    let mut cv = Canvas::new(Backend::Vello, 800, 400, 1.0);
    fx.paint(&mut v, &mut cv, B);
    assert_eq!(v.hit(Point::new(10.0, 100.0), B), Some(HitTarget::Empty));
    // Un panel que ya no existe no rompe nada.
    let mut v = ListView::new(PaneId(424_242));
    fx.sync(&mut v);
    fx.paint(&mut v, &mut cv, B);
    assert!(fx.wheel(&mut v, 1, B).actions.is_empty());
}

/// 30 entradas variadas: nombres largos, CJK, árabe, emoji, ocultas, cortadas, seleccionadas,
/// cursor y hover; ordenado por tamaño (descendente).
fn snapshot_fixture() -> Fx {
    let mut es = vec![
        dir(1, "Documentos"),
        dir(2, "文件夹 中文名字"),
        dir(3, "Proyectos con un nombre de carpeta bastante largo para la columna"),
        file(
            4,
            "informe-anual-de-actividades-de-la-cooperativa-2026-version-final-revisada.pdf",
            4_812_331,
            "application/pdf",
        ),
        file(5, "Fotografía de las vacaciones en la playa.jpeg", 3_204_112, "image/jpeg"),
        file(6, "文件夹 中文名字很长的文件 测试文档.txt", 12_400, "text/plain"),
        file(
            7,
            "تقرير المبيعات السنوي.xlsx",
            88_210,
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        ),
        file(8, "📁 música para el viaje ✈️.mp3", 7_340_032, "audio/mpeg"),
        file(9, "archivo.zip", 120_000_000, "application/zip"),
        file(10, ".bashrc", 3_771, "application/x-shellscript"),
        file(11, "main.rs", 21_904, "text/x-rust"),
        file(12, "README.md", 4_096, "text/markdown"),
        file(13, "video-de-la-boda.mkv", 2_147_483_648, "video/x-matroska"),
        file(14, "notas.txt", 512, "text/plain"),
        file(15, "日本語のファイル名.png", 245_760, "image/png"),
        file(16, "한국어 파일.odt", 33_000, "application/vnd.oasis.opendocument.text"),
        file(
            17,
            "presupuesto 2027 (borrador) v3 FINAL de verdad.ods",
            51_200,
            "application/vnd.oasis.opendocument.spreadsheet",
        ),
        file(18, "vacío", 0, "application/octet-stream"),
        file(19, "script.sh", 1_024, "application/x-shellscript"),
        file(20, "Ñandú y pingüino.svg", 9_876, "image/svg+xml"),
        file(21, "datos.json", 777_777, "application/json"),
        file(22, "copia-de-seguridad.tar.gz", 987_654_321, "application/gzip"),
        file(23, "index.html", 15_000, "text/html"),
        file(24, "fuente.ttf", 401_408, "font/ttf"),
        file(25, "Ελληνικά αρχεία.pdf", 64_000, "application/pdf"),
        file(
            26,
            "Кириллица файл.docx",
            128_000,
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        ),
        file(27, "a2.txt", 20, "text/plain"),
        file(28, "a10.txt", 20, "text/plain"),
        file(29, "imagen-cortada-para-mover.webp", 55_555, "image/webp"),
    ];
    let mut roto = file(30, "enlace-roto", 0, "inode/symlink");
    roto.kind = EntryKind::Symlink { target: "/no/existe".into(), target_kind: None, broken: true };
    roto.size = None;
    es.push(roto);
    let mut fx = Fx::new(es);
    let p = fx.pane_mut();
    p.sort.key = SortKey::Size;
    p.sort.desc = true;
    p.filter.show_hidden = true;
    p.selection.ids.extend([EntryId(4), EntryId(9), EntryId(15)]);
    p.cursor = Some(EntryId(9));
    fx.state.clipboard.set_files(vec![PathBuf::from("/tmp/nido-lista/imagen-cortada-para-mover.webp")], ClipMode::Cut);
    fx
}

#[test]
fn snapshot_30_entradas() {
    for (scale, png) in [(1.0f32, "W2-2-lista.png"), (1.5, "W2-2-lista-x1.5.png")] {
        let mut fx = snapshot_fixture();
        let b = Rect::new(0.0, 0.0, 860.0, 28.0 * 31.0);
        let mut v = fx.view(b);
        // Hover en la fila 6.
        fx.ev(&mut v, PointerKind::Move, 300.0, 28.0 * 7.0 + 5.0, b);
        let mut cv = Canvas::new(Backend::Vello, (b.w * scale) as u32, (b.h * scale) as u32, scale);
        fx.paint(&mut v, &mut cv, b);
        assert_eq!(v.order().len(), 30);
        // Carpetas primero; después del más grande al más chico.
        assert_eq!(v.order()[3], EntryId(13));
        cv.save_png(&shots().join(png)).expect("guardar el PNG");
    }

    // Columna del nombre angosta (arrastrada) y una columna de plugin: más elipsis.
    let mut fx = snapshot_fixture();
    let mut cols = fx.layout.list_columns.clone();
    cols.push(nido_core::config::ColumnSpec { id: ColumnId("plugin:git.estado".into()), width: 0.0 });
    cols.push(nido_core::config::ColumnSpec { id: ColumnId("perms".into()), width: 96.0 });
    fx.pane_mut().view = ViewMode::List { columns: cols };
    let b = Rect::new(0.0, 0.0, 860.0, 28.0 * 16.0);
    let mut v = fx.view(b);
    let name_w = v.column_widths()[0].1;
    fx.ev(&mut v, PointerKind::Down(Button::Left), name_w, 10.0, b);
    fx.ev(&mut v, PointerKind::Move, 230.0, 10.0, b);
    let mut cv = Canvas::new(Backend::Vello, b.w as u32, b.h as u32, 1.0);
    fx.paint(&mut v, &mut cv, b);
    cv.save_png(&shots().join("W2-2-lista-angosta.png")).expect("guardar el PNG");
}

// --- rendimiento ---------------------------------------------------------------------------

struct Stats {
    median: Duration,
    p95: Duration,
    max: Duration,
}

fn stats(mut v: Vec<Duration>) -> Stats {
    v.sort();
    let p95 = v[(v.len() * 95 / 100).min(v.len() - 1)];
    Stats { median: v[v.len() / 2], p95, max: v[v.len() - 1] }
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// Mide cuadros de `frames` pasos de `dy` cada uno. Devuelve el tiempo de `begin` + `paint` +
/// `finish` de cada cuadro (lo que cuesta dibujar el cuadro por software).
fn scroll_frames(fx: &mut Fx, v: &mut ListView, cv: &mut Canvas, b: Rect, dy: f32, frames: usize) -> Vec<Duration> {
    let mut out = Vec::with_capacity(frames);
    for _ in 0..frames {
        let k = PointerKind::Scroll { dx: 0.0, dy, discrete_x: 0, discrete_y: 0 };
        fx.ev(v, k, b.x + 10.0, b.y + 100.0, b);
        let t = Instant::now();
        fx.paint(v, cv, b);
        out.push(t.elapsed());
    }
    out
}

#[test]
fn cien_mil_filas_a_60_fps() {
    let release = !cfg!(debug_assertions);
    let n = 100_000;
    let frames = if release { 240 } else { 20 };
    let t = Instant::now();
    let mut fx = Fx::new(many(n));
    let build = t.elapsed();
    // Una ventana grande: 1400 × 1000 lógicos a escala 1 (unas 34 filas visibles).
    let b = Rect::new(0.0, 0.0, 1400.0, 1000.0);
    let t = Instant::now();
    let mut v = fx.view(b);
    let sync = t.elapsed();
    assert_eq!(v.order().len(), n as usize);
    let t = Instant::now();
    fx.pane_mut().cursor = Some(EntryId(7));
    fx.sync(&mut v);
    let resync = t.elapsed();
    // Lo que cuesta solo el orden de `nido_core` (para separar lo propio de lo ajeno).
    let t = Instant::now();
    let core_sort = fx.state.windows[0].pane().visible_order().len();
    let core_sort_t = t.elapsed();
    assert_eq!(core_sort, n as usize);
    let mut cv = Canvas::new(Backend::Vello, b.w as u32, b.h as u32, 1.0);
    let t = Instant::now();
    fx.paint(&mut v, &mut cv, b);
    let first = t.elapsed();

    // Filas nuevas, como con la rueda: 3 filas (84 px) por cuadro.
    let nuevas = stats(scroll_frames(&mut fx, &mut v, &mut cv, b, 84.0, frames));
    // Filas ya vistas: volver por el mismo camino.
    let vistas = stats(scroll_frames(&mut fx, &mut v, &mut cv, b, -84.0, frames));
    // Scroll suave de touchpad sobre filas vistas (pasos de 7 px).
    let suaves = stats(scroll_frames(&mut fx, &mut v, &mut cv, b, 7.0, frames));
    // Lo peor: una página entera de filas nuevas por cuadro (arrastrar la barra, Re Pág).
    fx.wheel(&mut v, 1000, b);
    let page = v.body_h();
    let pagina = stats(scroll_frames(&mut fx, &mut v, &mut cv, b, page, frames.min(60)));

    eprintln!(
        "W2-2 100k filas ({}): armar {:.1} ms, sync inicial (ordenar) {:.1} ms (de eso Pane::visible_order {:.1} ms), \
         sync sin cambios de orden {:.2} ms, primer cuadro {:.2} ms",
        if release { "release" } else { "debug" },
        ms(build),
        ms(sync),
        ms(core_sort_t),
        ms(resync),
        ms(first)
    );
    for (what, s) in [
        ("filas nuevas, 3 por cuadro", &nuevas),
        ("filas ya vistas, 3 por cuadro", &vistas),
        ("filas ya vistas, 7 px por cuadro", &suaves),
        ("página entera nueva por cuadro", &pagina),
    ] {
        eprintln!("  {what}: mediana {:.2} ms, p95 {:.2} ms, máx {:.2} ms", ms(s.median), ms(s.p95), ms(s.max));
    }
    eprintln!("  filas en caché: {}, formas dadas: {}", v.rows.len(), v.shaped);

    // Listado progresivo de 100k en tandas de 512 (como nido-fs), sync tras cada tanda.
    let all = many(n);
    let mut fx = Fx::new(vec![]);
    let mut v = fx.view(b);
    let t = Instant::now();
    let chunks = stats(load_in_chunks(&mut fx, &mut v, &all, 512));
    let total = t.elapsed();
    assert_eq!(v.order().len(), n as usize);
    eprintln!(
        "  listado progresivo (tandas de 512): sync por tanda mediana {:.2} ms, p95 {:.2} ms, máx {:.2} ms; \
         total {:.0} ms (incluye armar el listado)",
        ms(chunks.median),
        ms(chunks.p95),
        ms(chunks.max),
        ms(total)
    );
    // Un cambio del watcher (borrar 1 de cada 100) sobre 100k: reordena desde el orden previo.
    let gone: Vec<PathBuf> = all.iter().step_by(100).map(|e| e.path.clone()).collect();
    fx.pane_mut().listing.remove_paths(&gone);
    let t = Instant::now();
    fx.sync(&mut v);
    eprintln!("  watcher (borrar 1000 de 100k): sync {:.1} ms", ms(t.elapsed()));
    if release {
        let meta = Duration::from_millis(16);
        assert!(vistas.p95 < meta, "filas vistas: p95 {:?}", vistas.p95);
        assert!(nuevas.p95 < meta, "filas nuevas: p95 {:?}", nuevas.p95);
        assert!(suaves.p95 < meta, "scroll suave: p95 {:?}", suaves.p95);
    }
}

#[test]
fn pintar_con_el_listado_achicado_sin_sync_no_entra_en_panico() {
    let mut fx = Fx::new(many(1000));
    let mut v = fx.view(B);
    fx.wheel(&mut v, 300, B);
    let mut cv = Canvas::new(Backend::Vello, 800, 400, 1.0);
    fx.paint(&mut v, &mut cv, B);
    // El watcher borra casi todo y alguien pinta antes de llamar a `sync`.
    fx.pane_mut().listing.entries.truncate(10);
    fx.pane_mut().listing.reindex();
    fx.paint(&mut v, &mut cv, B);
    assert_eq!(v.order().len(), 10);
}

#[test]
fn el_cursor_que_llega_antes_que_su_entrada_se_sigue_igual() {
    let all = many(1000);
    let mut fx = Fx::new(all[..100].to_vec());
    let mut v = fx.view(B);
    // El cursor apunta a una entrada que todavía no llegó (listado progresivo).
    let target = all[900].id;
    fx.pane_mut().cursor = Some(target);
    fx.sync(&mut v);
    load_in_chunks(&mut fx, &mut v, &all[100..], 512);
    let i = v.order().iter().position(|&x| x == target).expect("ya está");
    let top = i as f32 * 28.0;
    assert!(top >= v.scroll() && top + 28.0 <= v.scroll() + 372.0, "fila {i} fuera de la vista");
}

#[test]
fn cambiar_la_letra_del_tema_vacia_la_cache() {
    let mut fx = Fx::new(many(50));
    let mut v = fx.view(B);
    let mut cv = Canvas::new(Backend::Vello, 800, 400, 1.0);
    fx.paint(&mut v, &mut cv, B);
    let s0 = v.shaped;
    fx.theme.font.size += 2.0;
    fx.paint(&mut v, &mut cv, B);
    assert!(v.shaped >= 2 * s0 - 4, "se vuelve a dar forma con la letra nueva");
}

#[test]
fn arrastrar_la_barra_desplaza_la_lista() {
    let mut fx = Fx::new(many(1000));
    let mut v = fx.view(B);
    let x = B.right() - 5.0;
    let max = v.max_scroll();
    assert!(max > 0.0);
    let body = v.body(B);
    // Agarrar la barra (arriba) no salta; arrastrarla hasta abajo lleva al final.
    let r = fx.ev(&mut v, PointerKind::Down(nido_core::input::Button::Left), x, body.y + 6.0, B);
    assert!(r.consumed && r.actions.is_empty(), "{r:?}");
    fx.ev(&mut v, PointerKind::Move, x, B.bottom() + 500.0, B);
    assert_eq!(v.scroll(), max);
    let r = fx.ev(&mut v, PointerKind::Up(nido_core::input::Button::Left), x, B.bottom(), B);
    assert!(r.consumed && r.actions.is_empty());
    // Un clic a mitad del recorrido salta hacia ahí.
    let r = fx.ev(&mut v, PointerKind::Down(nido_core::input::Button::Left), x, body.y + body.h / 2.0, B);
    assert_eq!(action_names(&r), ["view.scroll"]);
    assert!((v.scroll() - max / 2.0).abs() < max * 0.05, "{} de {max}", v.scroll());
    fx.ev(&mut v, PointerKind::Up(nido_core::input::Button::Left), x, body.y, B);
    // Lejos de la barra, un clic sigue siendo sobre las filas.
    let r = fx.click(&mut v, B.x + 50.0, body.y + 40.0, B);
    assert!(!action_names(&r).contains(&"view.scroll"), "{:?}", action_names(&r));
}
