//! Barra de pestañas y vista dividida (dueño: **W3-3**).
//!
//! El módulo enchufa en cada `Ui`:
//! - la barra de pestañas (`nido_ui::tabs::TabBar`) en `Slot::Tabs`; `layout.tabs`
//!   (`auto`/`always`/`never`) la muestra u oculta el esqueleto;
//! - una franja de foco arriba de cada panel (`nido_ui::split::FocusStrip`) que marca el panel
//!   activo en la vista dividida y el destino de una pestaña arrastrada.
//!
//! El separador entre paneles y sus proporciones los resuelve el esqueleto de `nido-ui`.
//!
//! **Arrastrar una pestaña a la otra mitad.** La barra sigue el arrastre (recibe el puntero
//! capturado aunque salga de ella) y, al soltar fuera de la barra sobre un panel, anota el
//! soltar. Este módulo lo recoge en [`Module::after_input`] y lo convierte en acciones con
//! `nido_ui::tabs::drop_actions` (abrir su ubicación en ese panel y cerrar la pestaña), que se
//! despachan por el `Registry`. El módulo nunca toca el estado.
//!
//! **La proporción de la vista dividida.** El esqueleto mueve el separador cambiando el `grow`
//! de los dos paneles. Al soltar el botón izquierdo, si esa proporción difiere de
//! `Panes::Split::ratio` se despacha `pane.set_ratio` (RFC 0009), así queda en el estado y
//! sobrevive a recrear la `Ui` (recargar `layout.toml` o `theme.toml`).
//!
//! Antes de cada arrastre se le dice a la barra dónde están los paneles (`input`, solo en
//! `Down` del botón izquierdo) y, cuando cambia la mitad que está bajo el puntero, se dañan las
//! franjas para que muestren el destino.

use crate::hooks::{Hx, Module};
use nido_core::action::{ActionArgs, ActionId};
use nido_core::geom::Rect;
use nido_core::ids::{SurfaceId, WindowId};
use nido_core::input::{Button, PointerKind, UiEvent};
use nido_core::state::{Panes, Side};
use nido_ui::split::{DropState, install_strips, strip_rects};
use nido_ui::tabs::{TabBar, drop_actions};
use nido_ui::{Response, Slot, Ui};
use std::collections::HashMap;
use std::rc::Rc;

struct Per {
    shared: Rc<DropState>,
    last_target: Option<Side>,
}

#[derive(Default)]
pub struct Tabs {
    wins: HashMap<WindowId, Per>,
}

impl Tabs {
    /// Le dice a la barra dónde están los paneles (para saber sobre qué mitad se suelta).
    fn locate_panes(per: &Per, ui: &mut Ui, hx: &mut Hx) {
        let (panes, first, split) = {
            let s = ui.slots();
            (s.panes, s.pane[0], !ui.tree().is_hidden(ui.slots().pane[1]))
        };
        let mut cx = hx.cx();
        let area = ui.bounds(panes, &mut cx).unwrap_or_default();
        per.shared.panes.set(area);
        let div = if split { ui.bounds(first, &mut cx).map(|r| r.right()) } else { None };
        per.shared.divider.set(div);
    }
}

impl Module for Tabs {
    fn name(&self) -> &'static str {
        "tabs"
    }

    fn setup(&mut self, ui: &mut Ui, hx: &mut Hx) {
        let shared = DropState::new();
        ui.plug(Slot::Tabs, Box::new(TabBar::new(shared.clone())));
        install_strips(ui, &shared);
        self.wins.insert(hx.window, Per { shared, last_target: None });
    }

    fn input(&mut self, surface: SurfaceId, ev: &UiEvent, ui: &mut Ui, hx: &mut Hx) -> Option<Response> {
        if let (SurfaceId::Window(w), UiEvent::Pointer { kind: PointerKind::Down(Button::Left), .. }) = (surface, ev)
            && let Some(per) = self.wins.get(&w)
        {
            Self::locate_panes(per, ui, hx);
        }
        None
    }

    fn after_input(&mut self, surface: SurfaceId, ev: &UiEvent, _r: &Response, ui: &mut Ui, hx: &mut Hx) -> Response {
        let SurfaceId::Window(w) = surface else { return Response::default() };
        if !matches!(ev, UiEvent::Pointer { .. }) {
            return Response::default();
        }
        let Some(per) = self.wins.get_mut(&w) else { return Response::default() };
        // El destino cambió: las franjas se redibujan.
        let target = per.shared.target.get();
        if target != per.last_target {
            per.last_target = target;
            for r in strip_rects(ui) {
                ui.damage(r);
            }
        }
        // ¿Se soltó una pestaña sobre un panel?
        if let Some((tab, side)) = per.shared.take_drop() {
            let actions = drop_actions(hx.state, w, tab, side);
            return Response { actions, consumed: true, damage: Some(whole(ui)), ..Default::default() };
        }
        // ¿Se soltó el separador de los paneles en otra proporción?
        if matches!(ev, UiEvent::Pointer { kind: PointerKind::Up(Button::Left), .. })
            && let Some(Panes::Split { ratio, .. }) = hx.state.window(w).map(|x| &x.tab().panes)
            && let Some(now) = tree_ratio(ui)
            && (now - ratio).abs() > RATIO_EPS
        {
            let args = ActionArgs::new().with("ratio", now as f64);
            return Response { actions: vec![(ActionId::new("pane.set_ratio"), args)], ..Default::default() };
        }
        Response::default()
    }

    fn window_closed(&mut self, window: WindowId) {
        self.wins.remove(&window);
    }
}

/// Diferencia mínima entre la proporción del árbol y la del estado para avisar (evita ruido por
/// el redondeo de píxeles).
const RATIO_EPS: f32 = 0.004;

/// La proporción que muestra el árbol (el `grow` del primer panel sobre la suma), si la vista
/// está dividida.
fn tree_ratio(ui: &mut Ui) -> Option<f32> {
    let [a, b] = ui.slots().pane;
    if ui.tree().is_hidden(b) {
        return None;
    }
    let ga = ui.tree_mut().props_mut(a)?.grow;
    let gb = ui.tree_mut().props_mut(b)?.grow;
    (ga + gb > 0.0).then(|| ga / (ga + gb))
}

/// Todo el cuerpo de la ventana (para dañarlo tras un soltar que cambia los paneles).
fn whole(ui: &Ui) -> Rect {
    ui.tree().bounds(ui.tree().root()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use crate::app::{App, Msg, Services};
    use crate::shot::{headless, settle};
    use nido_core::action::{ActionArgs, ActionId};
    use nido_core::geom::Point;
    use nido_core::ids::{SurfaceId, WindowId};
    use nido_core::input::{Button, Mods, PointerKind, UiEvent};
    use nido_core::location::Location;
    use nido_core::state::{Panes, Side};
    use std::path::{Path, PathBuf};
    use std::sync::mpsc::Receiver;
    use std::time::Duration;

    const LARGA: &str = "una-carpeta-con-un-nombre-realmente-largo-para-las-pestanas";

    /// Una carpeta temporal propia con subcarpetas `uno`, `dos` y una de nombre largo.
    struct Dir(PathBuf);

    impl Dir {
        fn new() -> Dir {
            // Una por prueba: las pruebas corren en paralelo dentro del mismo proceso.
            static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let p = std::env::temp_dir().join(format!("nido-w33-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            for d in ["uno", "dos", LARGA] {
                std::fs::create_dir_all(p.join(d)).expect("crear carpeta de prueba");
                std::fs::write(p.join(d).join("archivo.txt"), "x").expect("crear archivo de prueba");
            }
            Dir(p)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn shots() -> PathBuf {
        let d = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/shots/ola-3");
        let _ = std::fs::create_dir_all(&d);
        d
    }

    fn abrir(dir: &Path) -> (App, Receiver<Msg>, WindowId) {
        let (mut app, rx) = headless(Services::ListOnly, None, 1.0);
        let w = app.open(vec![Location::Local(dir.to_path_buf())], None);
        settle(&mut app, &rx, Duration::from_millis(60), Duration::from_secs(10));
        (app, rx, w)
    }

    fn accion(app: &mut App, rx: &Receiver<Msg>, w: WindowId, id: &'static str, args: ActionArgs) {
        app.dispatch(w, ActionId::new(id), args);
        settle(app, rx, Duration::from_millis(120), Duration::from_secs(10));
    }

    fn nueva(app: &mut App, rx: &Receiver<Msg>, w: WindowId, p: &Path) {
        accion(app, rx, w, "tab.new", ActionArgs::new().set_path("path", p));
    }

    fn evento(app: &mut App, w: WindowId, kind: PointerKind, p: Point, t: u32) {
        app.input(SurfaceId::Window(w), UiEvent::Pointer { kind, pos: p, mods: Mods::NONE, time_ms: t });
        app.flush();
    }

    /// El centro de la pestaña `i` (pestañas de 200 px: el ancho máximo).
    fn centro_pestana(app: &mut App, w: WindowId, i: usize) -> Point {
        let ui = app.ui(w).expect("ui");
        let b = ui.tree().bounds(ui.slots().tabs).expect("barra");
        Point::new(b.x + 4.0 + 200.0 * i as f32 + 100.0, b.y + b.h / 2.0)
    }

    fn paneles(app: &App, w: WindowId) -> nido_core::geom::Rect {
        let ui = app.ui(w).expect("ui");
        ui.tree().bounds(ui.slots().panes).expect("paneles")
    }

    fn guardar(app: &mut App, w: WindowId, name: &str) {
        let c = app.canvas(SurfaceId::Window(w)).expect("lienzo");
        c.save_png(&shots().join(name)).expect("guardar el PNG");
    }

    fn tabs_de(app: &App, w: WindowId) -> Vec<String> {
        let win = app.state.window(w).expect("ventana");
        win.tabs
            .iter()
            .map(|t| {
                let l = &t.panes.focused().location;
                l.path().and_then(|p| p.file_name()).unwrap_or_default().to_string_lossy().into_owned()
            })
            .collect()
    }

    /// Arrastra la pestaña `i` hasta `to`, pasando por debajo de la barra.
    fn arrastrar_a(app: &mut App, w: WindowId, i: usize, to: Point, shot: Option<&str>) {
        let from = centro_pestana(app, w, i);
        evento(app, w, PointerKind::Move, from, 10);
        evento(app, w, PointerKind::Down(Button::Left), from, 20);
        evento(app, w, PointerKind::Move, Point::new(from.x, from.y + 40.0), 30);
        evento(app, w, PointerKind::Move, to, 40);
        if let Some(n) = shot {
            guardar(app, w, n);
        }
        evento(app, w, PointerKind::Up(Button::Left), to, 50);
    }

    #[test]
    fn la_barra_aparece_con_dos_pestanas_y_responde_al_mouse() {
        let d = Dir::new();
        let (mut app, rx, w) = abrir(&d.0);
        // Una sola pestaña y `tabs = auto`: la barra está oculta.
        assert!(app.ui(w).is_some_and(|u| u.tree().is_hidden(u.slots().tabs)));
        nueva(&mut app, &rx, w, &d.0.join("uno"));
        nueva(&mut app, &rx, w, &d.0.join("dos"));
        nueva(&mut app, &rx, w, &d.0.join(LARGA));
        assert_eq!(app.state.window(w).unwrap().tabs.len(), 4);
        assert!(app.ui(w).is_some_and(|u| !u.tree().is_hidden(u.slots().tabs)));
        // Clic en la segunda pestaña la activa.
        let p = centro_pestana(&mut app, w, 1);
        evento(&mut app, w, PointerKind::Move, p, 10);
        evento(&mut app, w, PointerKind::Down(Button::Left), p, 20);
        evento(&mut app, w, PointerKind::Up(Button::Left), p, 40);
        assert_eq!(app.state.window(w).unwrap().active_tab, 1);
        // Clic medio sobre la tercera ("dos") la cierra.
        let p = centro_pestana(&mut app, w, 2);
        evento(&mut app, w, PointerKind::Move, p, 100);
        evento(&mut app, w, PointerKind::Down(Button::Middle), p, 110);
        evento(&mut app, w, PointerKind::Up(Button::Middle), p, 130);
        settle(&mut app, &rx, Duration::from_millis(40), Duration::from_secs(10));
        let t = tabs_de(&app, w);
        assert_eq!(t.len(), 3);
        assert_eq!(&t[1..], ["uno", LARGA]);
        // Con `tab.close` desde la acción y la ventana de una sola pestaña, la barra se oculta.
        accion(&mut app, &rx, w, "tab.close", ActionArgs::new());
        accion(&mut app, &rx, w, "tab.close", ActionArgs::new());
        assert_eq!(app.state.window(w).unwrap().tabs.len(), 1);
        assert!(app.ui(w).is_some_and(|u| u.tree().is_hidden(u.slots().tabs)));
    }

    #[test]
    fn arrastrar_una_pestana_dentro_de_la_barra_la_reordena() {
        let d = Dir::new();
        let (mut app, rx, w) = abrir(&d.0);
        nueva(&mut app, &rx, w, &d.0.join("uno"));
        nueva(&mut app, &rx, w, &d.0.join("dos"));
        let antes = tabs_de(&app, w);
        let a = centro_pestana(&mut app, w, 0);
        let c = centro_pestana(&mut app, w, 2);
        evento(&mut app, w, PointerKind::Move, a, 10);
        evento(&mut app, w, PointerKind::Down(Button::Left), a, 20);
        evento(&mut app, w, PointerKind::Move, Point::new(a.x + 80.0, a.y), 30);
        evento(&mut app, w, PointerKind::Move, c, 40);
        evento(&mut app, w, PointerKind::Up(Button::Left), c, 50);
        let despues = tabs_de(&app, w);
        assert_eq!(despues, [antes[1].clone(), antes[2].clone(), antes[0].clone()]);
    }

    #[test]
    fn arrastrar_una_pestana_a_la_otra_mitad_abre_su_carpeta_en_ese_panel() {
        let d = Dir::new();
        let (mut app, rx, w) = abrir(&d.0);
        nueva(&mut app, &rx, w, &d.0.join("uno"));
        nueva(&mut app, &rx, w, &d.0.join("dos"));
        // Activa la primera y divide con F3.
        accion(&mut app, &rx, w, "tab.goto", ActionArgs::new().with("n", 1));
        accion(&mut app, &rx, w, "pane.toggle_split", ActionArgs::new());
        assert!(matches!(app.state.window(w).unwrap().tab().panes, Panes::Split { .. }));
        // Arrastra la tercera pestaña ("dos") sobre la mitad derecha.
        let p = paneles(&app, w);
        let to = Point::new(p.right() - 80.0, p.y + p.h / 2.0);
        arrastrar_a(&mut app, w, 2, to, Some("W3-3-app-arrastrar-a-la-derecha.png"));
        settle(&mut app, &rx, Duration::from_millis(60), Duration::from_secs(10));
        let win = app.state.window(w).unwrap();
        assert_eq!(win.tabs.len(), 2, "la pestaña arrastrada se cerró");
        let Panes::Split { right, focus, .. } = &win.tab().panes else { panic!("sigue dividida") };
        assert_eq!(right.location, Location::Local(d.0.join("dos")));
        assert_eq!(*focus, Side::Right, "el foco pasa al panel donde se soltó");
    }

    #[test]
    fn arrastrar_otra_pestana_a_la_derecha_con_un_solo_panel_divide_y_abre_ahi() {
        let d = Dir::new();
        let (mut app, rx, w) = abrir(&d.0);
        nueva(&mut app, &rx, w, &d.0.join("uno"));
        nueva(&mut app, &rx, w, &d.0.join("dos"));
        accion(&mut app, &rx, w, "tab.goto", ActionArgs::new().with("n", 1));
        let p = paneles(&app, w);
        let to = Point::new(p.right() - 80.0, p.y + 100.0);
        arrastrar_a(&mut app, w, 1, to, None);
        settle(&mut app, &rx, Duration::from_millis(60), Duration::from_secs(10));
        let win = app.state.window(w).unwrap();
        assert_eq!(win.tabs.len(), 2);
        let Panes::Split { left, right, .. } = &win.tab().panes else { panic!("debía dividirse") };
        assert_eq!(left.location, Location::Local(d.0.clone()));
        assert_eq!(right.location, Location::Local(d.0.join("uno")));
    }

    fn ratio_del_estado(app: &App, w: WindowId) -> f32 {
        match &app.state.window(w).expect("ventana").tab().panes {
            Panes::Split { ratio, .. } => *ratio,
            otro => panic!("no está dividida: {otro:?}"),
        }
    }

    /// Soltar el separador manda `pane.set_ratio`: la proporción queda en el estado y sobrevive a
    /// recrear la `Ui` (RFC 0009).
    #[test]
    fn arrastrar_el_separador_guarda_la_proporcion_en_el_estado() {
        let d = Dir::new();
        // Una carpeta de configuración propia (vacía = defaults): sin ella `reload_all` no hace
        // nada y la `Ui` no se recrea.
        let cfg = d.0.join("cfg");
        std::fs::create_dir_all(&cfg).expect("carpeta de configuración");
        let (mut app, rx) = headless(Services::ListOnly, Some(cfg.clone()), 1.0);
        let w = app.open(vec![Location::Local(d.0.clone())], None);
        settle(&mut app, &rx, Duration::from_millis(60), Duration::from_secs(10));
        accion(&mut app, &rx, w, "pane.toggle_split", ActionArgs::new());
        assert_eq!(ratio_del_estado(&app, w), 0.5);
        let area = paneles(&app, w);
        let primero = {
            let ui = app.ui(w).expect("ui");
            ui.tree().bounds(ui.slots().pane[0]).expect("panel izquierdo")
        };
        let sep = Point::new(primero.right() + 2.0, area.y + area.h / 2.0);
        let destino = Point::new(area.x + area.w * 0.7, sep.y);
        evento(&mut app, w, PointerKind::Move, sep, 10);
        evento(&mut app, w, PointerKind::Down(Button::Left), sep, 20);
        evento(&mut app, w, PointerKind::Move, Point::new(sep.x + 30.0, sep.y), 30);
        evento(&mut app, w, PointerKind::Move, destino, 40);
        // Mientras se arrastra el estado no cambia: solo al soltar.
        assert_eq!(ratio_del_estado(&app, w), 0.5);
        evento(&mut app, w, PointerKind::Up(Button::Left), destino, 50);
        let r = ratio_del_estado(&app, w);
        assert!((0.62..0.78).contains(&r), "la proporción siguió al separador: {r}");
        // Un clic sin arrastrar en otro lado no la toca.
        let c = Point::new(area.x + 40.0, area.y + 60.0);
        evento(&mut app, w, PointerKind::Down(Button::Left), c, 60);
        evento(&mut app, w, PointerKind::Up(Button::Left), c, 70);
        assert_eq!(ratio_del_estado(&app, w), r);
        // Al recrear la `Ui` (un `layout.toml` distinto obliga a rehacer el esqueleto) el panel
        // izquierdo conserva su ancho.
        std::fs::write(cfg.join("layout.toml"), "sidebar_width = 230.0\n").expect("layout.toml");
        app.reload_all();
        assert_eq!(app.state.layout.sidebar_width, 230.0, "se recargó el layout (y se recreó la Ui)");
        settle(&mut app, &rx, Duration::from_millis(60), Duration::from_secs(10));
        assert_eq!(ratio_del_estado(&app, w), r);
        let area = paneles(&app, w);
        let primero = {
            let ui = app.ui(w).expect("ui");
            ui.tree().bounds(ui.slots().pane[0]).expect("panel izquierdo")
        };
        let visto = primero.w / (area.w - 5.0);
        assert!((visto - r).abs() < 0.02, "la `Ui` nueva usa la proporción del estado: {visto} vs {r}");
    }

    #[test]
    fn snapshots_de_la_app() {
        let d = Dir::new();
        let (mut app, rx, w) = abrir(&d.0);
        for n in ["uno", "dos", LARGA] {
            nueva(&mut app, &rx, w, &d.0.join(n));
        }
        accion(&mut app, &rx, w, "tab.goto", ActionArgs::new().with("n", 2));
        guardar(&mut app, w, "W3-3-app-pestanas.png");
        // F3: vista dividida, y el foco a la derecha.
        accion(&mut app, &rx, w, "pane.toggle_split", ActionArgs::new());
        accion(&mut app, &rx, w, "pane.focus_other", ActionArgs::new());
        guardar(&mut app, w, "W3-3-app-split-foco-derecha.png");
        let win = app.state.window(w).unwrap();
        assert!(matches!(win.tab().panes, Panes::Split { focus: Side::Right, .. }));
    }
}
