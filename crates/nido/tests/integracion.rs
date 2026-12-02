//! La app entera sin Wayland: estado + acciones + servicios de listado + `Ui` + módulos, con
//! [`NullPlat`](nido::plat::NullPlat) en lugar de `nido-wl`. Solo escribe en carpetas propias
//! bajo `std::env::temp_dir()`.

use nido::app::{App, Msg, Services};
use nido::plat::Call;
use nido::shot::{headless, settle};
use nido_core::action::{ActionArgs, ActionId};
use nido_core::command::Command;
use nido_core::geom::Point;
use nido_core::ids::{SurfaceId, WindowId};
use nido_core::input::{Button, KeyName, Mods, PointerKind, UiEvent};
use nido_core::location::Location;
use nido_core::state::{ListStatus, ViewMode};
use nido_ui::{PaneSlot, Slot};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::Duration;

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let p = std::env::temp_dir().join(format!("nido-w31-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Dir(p)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn arbol(name: &str) -> Dir {
    let d = Dir::new(name);
    std::fs::create_dir(d.0.join("alfa")).unwrap();
    std::fs::create_dir(d.0.join("beta")).unwrap();
    std::fs::write(d.0.join("alfa/dentro.txt"), "x").unwrap();
    std::fs::write(d.0.join("gamma.txt"), "hola").unwrap();
    std::fs::write(d.0.join("delta.md"), "# d").unwrap();
    d
}

fn abrir(dir: &Path) -> (App, Receiver<Msg>, WindowId) {
    let (mut app, rx) = headless(Services::ListOnly, None, 1.0);
    let w = app.open(vec![Location::Local(dir.to_path_buf())], None);
    settle(&mut app, &rx, Duration::from_millis(60), Duration::from_secs(10));
    (app, rx, w)
}

fn tecla(app: &mut App, w: WindowId, k: &str) {
    for pressed in [true, false] {
        app.input(
            SurfaceId::Window(w),
            UiEvent::Key { key: KeyName(k.into()), mods: Mods::NONE, text: None, pressed, repeat: false },
        );
    }
    app.flush();
}

fn clic(app: &mut App, w: WindowId, p: Point, t: u32) {
    let s = SurfaceId::Window(w);
    app.input(s, UiEvent::Pointer { kind: PointerKind::Move, pos: p, mods: Mods::NONE, time_ms: t });
    app.input(s, UiEvent::Pointer { kind: PointerKind::Down(Button::Left), pos: p, mods: Mods::NONE, time_ms: t });
    app.input(s, UiEvent::Pointer { kind: PointerKind::Up(Button::Left), pos: p, mods: Mods::NONE, time_ms: t + 20 });
    app.flush();
}

fn nombres(app: &App, w: WindowId) -> Vec<String> {
    let p = app.state.window(w).unwrap().pane();
    p.visible_order().into_iter().map(|i| p.listing.entries[i].name.to_string_lossy().into_owned()).collect()
}

fn cursor(app: &App, w: WindowId) -> Option<String> {
    let p = app.state.window(w).unwrap().pane();
    p.cursor.and_then(|c| p.entry(c)).map(|e| e.name.to_string_lossy().into_owned())
}

fn ubicacion(app: &App, w: WindowId) -> Location {
    app.state.window(w).unwrap().pane().location.clone()
}

#[test]
fn lista_una_carpeta_real_y_pinta() {
    let d = arbol("lista");
    let (app, _rx, w) = abrir(&d.0);
    let pane = app.state.window(w).unwrap().pane();
    assert_eq!(pane.listing.status, ListStatus::Ready);
    let mut n = nombres(&app, w);
    n.sort();
    assert_eq!(n, ["alfa", "beta", "delta.md", "gamma.txt"]);
    // El MIME por nombre llegó (ResolveMime por cada tanda).
    let md = pane.listing.entries.iter().find(|e| e.name == "delta.md").unwrap();
    assert!(md.mime.is_some(), "falta el MIME de delta.md");
    let c = app.canvas(SurfaceId::Window(w)).expect("se pintó la ventana");
    assert!(c.pixels().iter().any(|b| *b != 0));
    // Vigila lo que muestra.
    assert!(app.plat.calls().contains(&Call::OpenWindow(w)));
}

#[test]
fn navega_con_el_teclado() {
    let d = arbol("teclado");
    let (mut app, rx, w) = abrir(&d.0);
    // Carpetas primero, por nombre: alfa, beta, delta.md, gamma.txt.
    tecla(&mut app, w, "down");
    let primero = cursor(&app, w).expect("hay cursor tras flecha abajo");
    tecla(&mut app, w, "down");
    let segundo = cursor(&app, w).unwrap();
    assert_ne!(primero, segundo, "la flecha mueve el cursor");
    tecla(&mut app, w, "home");
    assert_eq!(cursor(&app, w).as_deref(), Some("alfa"));
    tecla(&mut app, w, "return");
    settle(&mut app, &rx, Duration::from_millis(60), Duration::from_secs(10));
    assert_eq!(ubicacion(&app, w), Location::Local(d.0.join("alfa")));
    assert_eq!(nombres(&app, w), ["dentro.txt"]);
    // Atrás con alt+izquierda (o backspace según el keymap): `nav.back` directo.
    app.dispatch(w, ActionId::new("nav.back"), ActionArgs::new());
    settle(&mut app, &rx, Duration::from_millis(60), Duration::from_secs(10));
    assert_eq!(ubicacion(&app, w), Location::Local(d.0.clone()));
}

#[test]
fn clic_selecciona_y_doble_clic_entra() {
    let d = arbol("mouse");
    for vista in ["view.list", "view.grid"] {
        let (mut app, rx, w) = abrir(&d.0);
        app.dispatch(w, ActionId::new(vista), ActionArgs::new());
        app.flush();
        let grid = matches!(app.state.window(w).unwrap().pane().view, ViewMode::Grid { .. });
        assert_eq!(grid, vista == "view.grid");
        let b = {
            let ui = app.ui_mut(w).unwrap();
            let id = ui.slot(Slot::View(PaneSlot::First));
            ui.tree().bounds(id).expect("la vista tiene lugar")
        };
        // Primera entrada: en la lista, la primera fila (debajo del encabezado); en la
        // cuadrícula, el primer icono.
        let p = if grid { Point::new(b.x + 50.0, b.y + 40.0) } else { Point::new(b.x + 60.0, b.y + 40.0) };
        clic(&mut app, w, p, 1000);
        let sel = app.state.window(w).unwrap().pane().selection.ids.len();
        assert_eq!(sel, 1, "{vista}: el clic selecciona una entrada");
        let elegido = cursor(&app, w).unwrap();
        assert_eq!(elegido, "alfa", "{vista}");
        // Doble clic: abre la carpeta.
        clic(&mut app, w, p, 1100);
        settle(&mut app, &rx, Duration::from_millis(60), Duration::from_secs(10));
        assert_eq!(ubicacion(&app, w), Location::Local(d.0.join("alfa")), "{vista}: doble clic entra");
        // Clic en el vacío limpia la selección.
        clic(&mut app, w, Point::new(b.x + b.w - 20.0, b.y + b.h - 20.0), 3000);
        assert!(app.state.window(w).unwrap().pane().selection.ids.is_empty(), "{vista}");
    }
}

#[test]
fn watch_antes_que_list_y_se_reconcilia() {
    let d = arbol("watch");
    let (mut app, _rx) = headless(Services::None, None, 1.0);
    app.record_routed(true);
    let w = app.open(vec![Location::Local(d.0.clone())], None);
    app.flush();
    let r = std::mem::take(&mut app.routed);
    assert!(
        matches!(&r[..], [Command::Watch { loc }, Command::List { .. }, ..] if *loc == Location::Local(d.0.clone())),
        "{r:?}"
    );
    // Navegar: Unwatch de la vieja, Watch de la nueva, antes del List.
    app.dispatch(w, ActionId::new("nav.go"), ActionArgs::new().set_path("path", &d.0.join("beta")));
    app.flush();
    let r = std::mem::take(&mut app.routed);
    assert!(
        matches!(&r[..], [Command::Unwatch { .. }, Command::Watch { loc }, Command::List { .. }, ..] if *loc == Location::Local(d.0.join("beta"))),
        "{r:?}"
    );
    // Nada cambió: nada que mandar.
    app.flush();
    assert!(app.routed.iter().all(|c| !matches!(c, Command::Watch { .. } | Command::Unwatch { .. })));
}

#[test]
fn copiar_publica_el_portapapeles_del_sistema() {
    let d = arbol("clip");
    let (mut app, _rx, w) = abrir(&d.0);
    tecla(&mut app, w, "home");
    app.dispatch(w, ActionId::new("ops.copy"), ActionArgs::new());
    app.flush();
    let publicado = app
        .plat
        .calls()
        .iter()
        .any(|c| matches!(c, Call::Clipboard { paths, cut: false, .. } if paths == &[d.0.join("alfa")]));
    assert!(publicado, "{:?}", app.plat.calls());
    // Un cambio externo no se vuelve a publicar.
    let n = app.plat.calls().len();
    app.on_wl(nido_wl::WlEvent::ClipboardFiles { paths: vec![d.0.join("gamma.txt")], cut: true });
    app.flush();
    assert!(app.state.clipboard.external);
    assert!(!app.plat.calls()[n..].iter().any(|c| matches!(c, Call::Clipboard { .. })));
}

#[test]
fn menu_contextual_abre_un_popup_y_escape_lo_cierra() {
    let d = arbol("menu");
    let (mut app, _rx, w) = abrir(&d.0);
    app.dispatch(w, ActionId::new("win.context_menu"), ActionArgs::new().with("x", 200.0).with("y", 200.0));
    app.flush();
    let abierto = app.plat.calls().iter().find_map(|c| match c {
        Call::OpenPopup { key, parent: None, .. } => Some(*key),
        _ => None,
    });
    let key = abierto.expect("se abrió el popup del menú");
    assert!(app.canvas(SurfaceId::Popup { window: w, key }).is_some(), "el menú se pintó");
    tecla(&mut app, w, "escape");
    assert!(app.state.window(w).unwrap().menu.is_none());
    assert!(app.plat.calls().contains(&Call::ClosePopup(SurfaceId::Popup { window: w, key })));
}

#[test]
fn barra_de_ruta_sigue_a_editing_path() {
    let d = arbol("ruta");
    let (mut app, _rx, w) = abrir(&d.0);
    app.dispatch(w, ActionId::new("nav.edit_path"), ActionArgs::new().with("on", true));
    app.flush();
    assert!(app.state.window(w).unwrap().editing_path);
    let ui = app.ui(w).unwrap();
    assert_eq!(ui.focused(), Some(ui.slot(Slot::PathBar)), "la barra tiene el foco");
    tecla(&mut app, w, "escape");
    assert!(!app.state.window(w).unwrap().editing_path, "escape sale del modo texto");
    let ui = app.ui(w).unwrap();
    assert_ne!(ui.focused(), Some(ui.slot(Slot::PathBar)));
}

#[test]
fn cerrar_la_ultima_ventana_termina() {
    let d = arbol("cerrar");
    let (mut app, _rx, w) = abrir(&d.0);
    assert!(!app.exit);
    app.on_wl(nido_wl::WlEvent::CloseRequested(w));
    app.flush();
    assert!(app.exit);
    assert!(app.plat.calls().contains(&Call::CloseWindow(w)));
}

#[test]
fn fixture_de_estado_ida_y_vuelta() {
    let d = arbol("fixture");
    let (app, _rx, _w) = abrir(&d.0);
    let text = nido::shot::save_state(&app.state).unwrap();
    let s = nido::shot::load_state(&text).unwrap();
    assert_eq!(s.windows.len(), 1);
    assert_eq!(s.windows[0].pane().listing.entries.len(), 4);
}

#[test]
fn filemanager1_no_abre_ventanas_sin_tope() {
    let d = arbol("fm1");
    let (mut app, _rx) = headless(Services::None, None, 1.0);
    for _ in 0..(nido::app::MAX_VENTANAS_FILEMANAGER + 10) {
        app.on_msg(Msg::Portal(Box::new(nido_portal::Request::ShowFolders(vec![d.0.clone()]))));
    }
    app.flush();
    assert_eq!(app.state.windows.len(), nido::app::MAX_VENTANAS_FILEMANAGER);
}
