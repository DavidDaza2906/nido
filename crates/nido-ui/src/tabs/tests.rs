//! Tests de la barra de pestañas y de la vista dividida: acciones que salen de cada gesto,
//! hit-test, desbordamiento, modos de `layout.toml` y snapshots PNG.

use super::*;
use crate::core::testkit::*;
use crate::split::{DropState, install_strips};
use crate::{Slot, Ui};
use nido_core::config::TabsMode;
use nido_core::geom::Size;
use nido_core::ids::{SurfaceId, WindowId};
use nido_core::input::{Button, HitTarget, Mods, PointerKind, UiEvent};
use nido_core::state::{Pane, Panes, Side, Tab};
use std::path::PathBuf;

fn shots() -> PathBuf {
    let d = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/shots/ola-3");
    let _ = std::fs::create_dir_all(&d);
    d
}

/// La ventana con una pestaña por nombre (la primera es la que trae `Kit`).
fn kit_with_tabs(names: &[&str]) -> Kit {
    let mut kit = Kit::new();
    for (i, n) in names.iter().enumerate() {
        let loc = Location::local(format!("/home/nido/{n}"));
        let mut p = Pane::new(loc, &kit.state.config, &kit.state.layout);
        fill(&mut p, 1);
        kit.state.windows[0].tabs.push(Tab { id: TabId(100 + i as u64), panes: Panes::Single(p) });
    }
    kit
}

struct Rig {
    kit: Kit,
    ui: Ui,
    shared: Rc<DropState>,
    win: WindowId,
}

fn rig(kit: Kit, w: f32, h: f32) -> Rig {
    let mut kit = kit;
    let win = kit.window();
    let mut ui = kit.with(|st, cx| Ui::new(st, win, cx));
    let shared = DropState::new();
    ui.plug(Slot::Tabs, Box::new(TabBar::new(shared.clone())));
    install_strips(&mut ui, &shared);
    kit.with(|_, cx| ui.event(SurfaceId::Window(win), &UiEvent::Resize(Size::new(w, h)), cx));
    kit.with(|st, cx| ui.sync(st, cx));
    let mut r = Rig { kit, ui, shared, win };
    r.locate();
    r
}

impl Rig {
    fn send(&mut self, ev: UiEvent) -> crate::Response {
        let s = SurfaceId::Window(self.win);
        self.kit.with(|_, cx| self.ui.event(s, &ev, cx))
    }

    fn resync(&mut self) {
        self.kit.with(|st, cx| self.ui.sync(st, cx));
    }

    fn rect(&mut self, name: &str) -> Rect {
        let id = self.ui.tree().find(name).unwrap_or_else(|| panic!("no hay nodo {name}"));
        self.kit.with(|_, cx| self.ui.bounds(id, cx)).unwrap_or_default()
    }

    /// Lo que hace el módulo del binario antes de un arrastre.
    fn locate(&mut self) {
        let panes = self.rect("paneles");
        self.shared.panes.set(panes);
        let split = matches!(self.kit.state.windows[0].tab().panes, Panes::Split { .. });
        let div = if split { Some(self.rect("panel-1").right()) } else { None };
        self.shared.divider.set(div);
    }

    fn bar(&mut self) -> Rect {
        self.rect("pestañas")
    }

    fn geom(&mut self) -> BarGeom {
        let b = self.bar();
        let n = self.kit.state.windows[0].tabs.len();
        // Sin desplazamiento: los tests que lo usan no desbordan.
        BarGeom::new(b, n, 0.0)
    }

    /// El centro de la pestaña de la ranura `i`.
    fn center_of(&mut self, i: usize) -> (f32, f32) {
        let g = self.geom();
        center(g.cell(i))
    }

    fn ids(&self) -> Vec<TabId> {
        self.kit.state.windows[0].tabs.iter().map(|t| t.id).collect()
    }
}

fn ptr_at(kind: PointerKind, x: f32, y: f32) -> UiEvent {
    ptr(kind, x, y, 1000)
}

fn names(r: &crate::Response) -> Vec<String> {
    r.actions.iter().map(|(a, _)| a.as_str().to_string()).collect()
}

// ---------------------------------------------------------------- acciones puras

#[test]
fn activar_la_novena_de_muchas_no_cae_en_la_ultima() {
    let a = activate_actions(5, 2);
    assert_eq!(a.len(), 1);
    assert_eq!(a[0].0.as_str(), "tab.goto");
    assert_eq!(a[0].1.int("n"), Some(3));
    // `tab.goto 9` es "la última": con 12 pestañas la novena es `goto 1` y ocho `next`.
    let a = activate_actions(12, 8);
    assert_eq!(a.len(), 9);
    assert_eq!(a[0].1.int("n"), Some(1));
    assert!(a[1..].iter().all(|(id, _)| id.as_str() == "tab.next"));
    // Con exactamente 9, el 9 sí es la última.
    assert_eq!(activate_actions(9, 8)[0].1.int("n"), Some(9));
}

#[test]
fn reordenar_emite_un_paso_por_lugar() {
    let a = reorder_actions(TabId(7), 1, 4);
    assert_eq!(a.len(), 3);
    assert!(a.iter().all(|(id, args)| id.as_str() == "tab.move_right" && args.tab() == Some(TabId(7))));
    let a = reorder_actions(TabId(7), 3, 2);
    assert_eq!(a.len(), 1);
    assert_eq!(a[0].0.as_str(), "tab.move_left");
    assert!(reorder_actions(TabId(7), 2, 2).is_empty());
}

#[test]
fn el_titulo_es_el_nombre_de_la_carpeta() {
    assert_eq!(tab_title(&Location::local("/home/nido/Documentos")), "Documentos");
    assert_eq!(tab_title(&Location::local("/")), "/");
    assert_eq!(tab_title(&Location::Trash), "Papelera");
}

// ---------------------------------------------------------------- soltar en un panel

#[test]
fn soltar_otra_pestana_en_un_panel_abre_su_carpeta_y_la_cierra() {
    let kit = kit_with_tabs(&["Documentos", "Descargas"]);
    let st = &kit.state;
    let w = kit.window();
    // Un solo panel: izquierda = reemplazar lo que muestra.
    let a = drop_actions(st, w, TabId(100), Side::Left);
    assert_eq!(a.iter().map(|(i, _)| i.as_str()).collect::<Vec<_>>(), ["nav.go", "tab.close"]);
    assert_eq!(a[0].1.path("path"), Some(PathBuf::from("/home/nido/Documentos")));
    assert_eq!(a[0].1.pane(), Some(st.windows[0].pane().id));
    assert_eq!(a[1].1.tab(), Some(TabId(100)));
    // Derecha: divide, pasa al panel nuevo, navega, cierra.
    let a = drop_actions(st, w, TabId(101), Side::Right);
    assert_eq!(
        a.iter().map(|(i, _)| i.as_str()).collect::<Vec<_>>(),
        ["pane.toggle_split", "pane.focus_other", "nav.go", "tab.close"]
    );
    assert_eq!(a[2].1.path("path"), Some(PathBuf::from("/home/nido/Descargas")));
}

#[test]
fn soltar_con_vista_dividida_va_al_panel_de_esa_mitad() {
    let mut kit = kit_with_tabs(&["Documentos"]);
    kit.split();
    let (l, r) = match &kit.state.windows[0].tab().panes {
        Panes::Split { left, right, .. } => (left.id, right.id),
        _ => unreachable!(),
    };
    let st = &kit.state;
    let a = drop_actions(st, kit.window(), TabId(100), Side::Right);
    assert_eq!(a.iter().map(|(i, _)| i.as_str()).collect::<Vec<_>>(), ["nav.go", "pane.focus", "tab.close"]);
    assert_eq!(a[0].1.pane(), Some(r));
    assert_eq!(a[1].1.pane(), Some(r));
    let a = drop_actions(st, kit.window(), TabId(100), Side::Left);
    assert_eq!(a[0].1.pane(), Some(l));
}

#[test]
fn soltar_la_pestana_activa_solo_divide() {
    let kit = kit_with_tabs(&["Documentos"]);
    let active = kit.state.windows[0].tab().id;
    let w = kit.window();
    let a = drop_actions(&kit.state, w, active, Side::Right);
    assert_eq!(a.iter().map(|(i, _)| i.as_str()).collect::<Vec<_>>(), ["pane.toggle_split"]);
    assert!(drop_actions(&kit.state, w, active, Side::Left).is_empty());
    // Pestaña inexistente o ubicación a la que no se puede ir: nada.
    assert!(drop_actions(&kit.state, w, TabId(9999), Side::Left).is_empty());
    let mut kit = kit;
    kit.state.windows[0].tabs[1].panes = Panes::Single(Pane::new(
        Location::Search { root: "/home/nido".into(), query: "x".into() },
        &kit.state.config,
        &kit.state.layout,
    ));
    assert!(drop_actions(&kit.state, w, TabId(100), Side::Left).is_empty());
}

// ---------------------------------------------------------------- la barra con la Ui

#[test]
fn clic_en_una_pestana_la_activa() {
    let mut r = rig(kit_with_tabs(&["Documentos", "Descargas"]), 1000.0, 680.0);
    let (x, y) = r.center_of(2);
    let d = r.send(down(x, y, Button::Left, 100));
    assert!(d.actions.is_empty(), "activa al soltar, para poder arrastrar una inactiva");
    let u = r.send(up(x, y, Button::Left, 120));
    assert_eq!(names(&u), ["tab.goto"]);
    assert_eq!(u.actions[0].1.int("n"), Some(3));
    // Sobre la activa no hace nada.
    let (x, y) = r.center_of(0);
    r.send(down(x, y, Button::Left, 300));
    let u = r.send(up(x, y, Button::Left, 320));
    assert!(u.actions.is_empty());
}

#[test]
fn boton_de_cerrar_clic_medio_y_mas() {
    let mut r = rig(kit_with_tabs(&["Documentos", "Descargas"]), 1000.0, 680.0);
    let ids = r.ids();
    // El botón de cerrar de la pestaña activa.
    let g = r.geom();
    let (x, y) = center(g.close_rect(0));
    let d = r.send(down(x, y, Button::Left, 100));
    assert!(d.actions.is_empty(), "cerrar actúa al soltar");
    let u = r.send(up(x, y, Button::Left, 130));
    assert_eq!(names(&u), ["tab.close"]);
    assert_eq!(u.actions[0].1.tab(), Some(ids[0]));
    // Presionar el botón y soltar en otro lado no cierra.
    r.send(down(x, y, Button::Left, 400));
    let (ox, oy) = r.center_of(1);
    r.send(ptr_at(PointerKind::Move, ox, oy));
    let u = r.send(up(ox, oy, Button::Left, 430));
    assert!(u.actions.iter().all(|(a, _)| a.as_str() != "tab.close"), "{:?}", names(&u));
    // Clic medio: el keymap manda `tab.close` con la pestaña bajo el puntero (no la activa).
    let (x, y) = r.center_of(2);
    let d = r.send(down(x, y, Button::Middle, 600));
    assert_eq!(names(&d), ["tab.close"]);
    assert_eq!(d.actions[0].1.tab(), Some(ids[2]));
    r.send(up(x, y, Button::Middle, 620));
    // El `+` abre una pestaña nueva.
    let g = r.geom();
    let (x, y) = center(g.plus_rect());
    r.send(down(x, y, Button::Left, 800));
    let u = r.send(up(x, y, Button::Left, 820));
    assert_eq!(names(&u), ["tab.new"]);
    // El clic medio sobre el `+` o el espacio libre no cierra la activa.
    let d = r.send(down(x, y, Button::Middle, 900));
    assert!(d.actions.iter().all(|(a, _)| a.as_str() != "tab.close"), "{:?}", names(&d));
}

#[test]
fn hit_y_hit_args_apuntan_a_la_pestana() {
    let mut r = rig(kit_with_tabs(&["Documentos", "Descargas"]), 1000.0, 680.0);
    let ids = r.ids();
    let (x, y) = r.center_of(1);
    let h = r.kit.with(|_, cx| r.ui.hit(Point::new(x, y), cx)).expect("hit");
    assert_eq!(h.target, Some(HitTarget::Tab));
    assert_eq!(h.args.tab(), Some(ids[1]));
    // Al final de la barra ya no es una pestaña.
    let b = r.bar();
    let h = r.kit.with(|_, cx| r.ui.hit(Point::new(b.right() - 10.0, b.y + 10.0), cx)).expect("hit");
    assert_ne!(h.target, Some(HitTarget::Tab));
    assert_eq!(h.args.tab(), None);
}

#[test]
fn arrastrar_dentro_de_la_barra_reordena() {
    let mut r = rig(kit_with_tabs(&["a", "b", "c"]), 1000.0, 680.0);
    let ids = r.ids();
    let (x0, y) = r.center_of(0);
    let (x2, _) = r.center_of(2);
    r.send(down(x0, y, Button::Left, 100));
    // Antes del umbral no es un arrastre.
    let m = r.send(ptr_at(PointerKind::Move, x0 + 2.0, y));
    assert!(m.platform.is_empty());
    let m = r.send(ptr_at(PointerKind::Move, x0 + 60.0, y));
    assert!(m.platform.contains(&PlatformRequest::Cursor("grabbing")), "{:?}", m.platform);
    r.send(ptr_at(PointerKind::Move, x2, y));
    let u = r.send(up(x2, y, Button::Left, 400));
    assert_eq!(names(&u), ["tab.move_right", "tab.move_right"]);
    assert!(u.actions.iter().all(|(_, a)| a.tab() == Some(ids[0])));
    assert!(u.platform.contains(&PlatformRequest::Cursor("default")));
    assert!(r.shared.take_drop().is_none(), "dentro de la barra no hay soltar en panel");
    // Hacia la izquierda.
    let (x2, y) = r.center_of(2);
    let (x1, _) = r.center_of(1);
    r.send(down(x2, y, Button::Left, 600));
    r.send(ptr_at(PointerKind::Move, x2 - 40.0, y));
    r.send(ptr_at(PointerKind::Move, x1, y));
    let u = r.send(up(x1, y, Button::Left, 700));
    assert!(u.actions.iter().any(|(a, _)| a.as_str() == "tab.move_left"), "{:?}", names(&u));
}

#[test]
fn arrastrar_fuera_de_la_barra_anota_la_mitad() {
    let mut kit = kit_with_tabs(&["a", "b"]);
    kit.split();
    let mut r = rig(kit, 1000.0, 680.0);
    let ids = r.ids();
    let (x, y) = r.center_of(1);
    r.send(down(x, y, Button::Left, 100));
    // Hacia abajo, sobre el panel derecho.
    let panes = r.rect("paneles");
    let right = Point::new(panes.right() - 100.0, panes.y + 150.0);
    r.send(ptr_at(PointerKind::Move, x, y + 30.0));
    r.send(ptr_at(PointerKind::Move, right.x, right.y));
    assert_eq!(r.shared.target.get(), Some(Side::Right));
    let left = Point::new(panes.x + 60.0, panes.y + 150.0);
    r.send(ptr_at(PointerKind::Move, left.x, left.y));
    assert_eq!(r.shared.target.get(), Some(Side::Left));
    r.send(ptr_at(PointerKind::Move, right.x, right.y));
    let u = r.send(up(right.x, right.y, Button::Left, 400));
    assert!(u.actions.iter().all(|(a, _)| !a.as_str().starts_with("tab.move")), "{:?}", names(&u));
    assert_eq!(r.shared.take_drop(), Some((ids[1], Side::Right)));
    assert_eq!(r.shared.target.get(), None, "el destino se apaga al soltar");
    // Soltar fuera de los paneles (sobre la barra lateral) no anota nada.
    r.send(down(x, y, Button::Left, 600));
    r.send(ptr_at(PointerKind::Move, 10.0, 300.0));
    r.send(up(10.0, 300.0, Button::Left, 700));
    assert!(r.shared.take_drop().is_none());
}

#[test]
fn con_muchas_pestanas_la_tira_se_desplaza() {
    let names_: Vec<String> = (0..11).map(|i| format!("carpeta-{i}")).collect();
    let refs: Vec<&str> = names_.iter().map(String::as_str).collect();
    let mut r = rig(kit_with_tabs(&refs), 600.0, 400.0);
    let b = r.bar();
    // La rueda sin teclas no está en el keymap: llega a la barra y la desplaza.
    let p = Point::new(b.x + 100.0, b.y + 15.0);
    let ev = ptr_at(PointerKind::Scroll { dx: 0.0, dy: 120.0, discrete_x: 0, discrete_y: 120 }, p.x, p.y);
    let d = r.send(ev);
    assert!(d.consumed);
    // La activa (la última) se muestra sola al cambiar.
    r.kit.state.windows[0].active_tab = 11;
    r.resync();
    let mut cv = canvas(600.0, 400.0, 1.0);
    let s = SurfaceId::Window(r.win);
    r.kit.with(|_, cx| r.ui.paint(s, &mut cv, cx));
    cv.save_png(&shots().join("W3-3-tabs-desborde.png")).expect("guardar");
    let g = BarGeom::new(b, 12, 0.0);
    assert!(g.overflows());
    // Los clics siguen acertando con la tira desplazada: la última pestaña es la activa.
    r.kit.state.windows[0].active_tab = 0;
    r.resync();
    r.kit.with(|_, cx| r.ui.paint(s, &mut cv, cx));
    let h = r.kit.with(|_, cx| r.ui.hit(Point::new(b.x + 20.0, b.y + 15.0), cx)).expect("hit");
    assert_eq!(h.args.tab(), Some(r.ids()[0]));
}

#[test]
fn el_modo_de_layout_muestra_u_oculta_la_barra() {
    for (mode, tabs, hidden) in [
        (TabsMode::Auto, 1usize, true),
        (TabsMode::Auto, 2, false),
        (TabsMode::Always, 1, false),
        (TabsMode::Never, 3, true),
    ] {
        let names_: Vec<String> = (1..tabs).map(|i| format!("t{i}")).collect();
        let refs: Vec<&str> = names_.iter().map(String::as_str).collect();
        let mut kit = kit_with_tabs(&refs);
        kit.state.layout.tabs = mode;
        let r = rig(kit, 800.0, 500.0);
        let id = r.ui.slots().tabs;
        assert_eq!(r.ui.tree().is_hidden(id), hidden, "{mode:?} con {tabs} pestañas");
    }
}

// ---------------------------------------------------------------- vista dividida

#[test]
fn el_ratio_del_estado_reparte_los_paneles_y_el_separador_se_arrastra() {
    let mut kit = kit_with_tabs(&["x"]);
    kit.split();
    if let Panes::Split { ratio, .. } = &mut kit.state.windows[0].tab_mut().panes {
        *ratio = 0.7;
    }
    let mut r = rig(kit, 1000.0, 680.0);
    let (a, b) = (r.rect("panel-1"), r.rect("panel-2"));
    let ratio = a.w / (a.w + b.w);
    assert!((ratio - 0.7).abs() < 0.02, "{ratio}");
    // El separador se arrastra con el mouse y mueve la proporción.
    let sep = r.rect("separador-paneles");
    let (sx, sy) = center(sep);
    r.send(down(sx, sy, Button::Left, 100));
    r.send(ptr_at(PointerKind::Move, sx - 150.0, sy));
    r.send(up(sx - 150.0, sy, Button::Left, 300));
    let (a2, b2) = (r.rect("panel-1"), r.rect("panel-2"));
    assert!(a2.w < a.w - 100.0 && b2.w > b.w + 100.0, "{a:?} {a2:?}");
}

#[test]
fn las_franjas_marcan_el_foco_sin_mover_el_resto() {
    let mut kit = kit_with_tabs(&[]);
    kit.split();
    let r = rig(kit, 1000.0, 680.0);
    let f1 = r.ui.tree().find("foco-1").expect("franja 1");
    let f2 = r.ui.tree().find("foco-2").expect("franja 2");
    let p1 = r.ui.slots().pane[0];
    assert_eq!(r.ui.tree().get(p1).map(|n| n.children()[0]), Some(f1), "va antes de la vista");
    assert!(!r.ui.tree().is_hidden(f2));
    assert_eq!(crate::split::strip_rects(&r.ui).len(), 2);
}

#[test]
fn snapshots() {
    // Varias pestañas: una activa, una con nombre largo.
    let mut kit = kit_with_tabs(&[
        "Documentos",
        "Descargas",
        "informe-trimestral-de-ventas-regionales-y-proyecciones-2027",
        "proyectos",
    ]);
    kit.state.windows[0].active_tab = 1;
    for scale in [1.0f32, 1.5] {
        kit.state.windows[0].scale = scale;
        let mut r = rig(kit.clone_state(), 1000.0, 680.0);
        // Pasa el puntero por encima de la tercera para ver el botón de cerrar.
        let (x, y) = r.center_of(2);
        r.send(ptr_at(PointerKind::Move, x, y));
        let mut cv = canvas(1000.0, 680.0, scale);
        let s = SurfaceId::Window(r.win);
        r.kit.with(|_, cx| r.ui.paint(s, &mut cv, cx));
        let name = if scale == 1.0 { "W3-3-tabs.png" } else { "W3-3-tabs-1.5.png" };
        cv.save_png(&shots().join(name)).expect("guardar");
    }
    // Un arrastre en curso.
    let mut r = rig(kit.clone_state(), 1000.0, 680.0);
    let (x, y) = r.center_of(1);
    r.send(down(x, y, Button::Left, 10));
    r.send(ptr_at(PointerKind::Move, x + 40.0, y));
    r.send(ptr_at(PointerKind::Move, x + 260.0, y));
    let mut cv = canvas(1000.0, 680.0, 1.0);
    let s = SurfaceId::Window(r.win);
    r.kit.with(|_, cx| r.ui.paint(s, &mut cv, cx));
    cv.save_png(&shots().join("W3-3-tabs-arrastrando.png")).expect("guardar");
    // Vista dividida con el foco en la derecha.
    let mut kit = kit_with_tabs(&["Documentos"]);
    kit.split();
    if let Panes::Split { focus, ratio, .. } = &mut kit.state.windows[0].tab_mut().panes {
        *focus = Side::Right;
        *ratio = 0.45;
    }
    let mut r = rig(kit, 1000.0, 680.0);
    let mut cv = canvas(1000.0, 680.0, 1.0);
    let s = SurfaceId::Window(r.win);
    r.kit.with(|_, cx| r.ui.paint(s, &mut cv, cx));
    cv.save_png(&shots().join("W3-3-split-foco-derecha.png")).expect("guardar");
    // Arrastrando una pestaña sobre la mitad izquierda: sus rayas.
    let (x, y) = r.center_of(1);
    r.send(down(x, y, Button::Left, 10));
    r.send(ptr_at(PointerKind::Move, x, y + 40.0));
    r.send(ptr_at(PointerKind::Move, 400.0, 300.0));
    assert_eq!(r.shared.target.get(), Some(Side::Left));
    for rc in crate::split::strip_rects(&r.ui) {
        r.ui.damage(rc);
    }
    r.kit.with(|_, cx| r.ui.paint(s, &mut cv, cx));
    cv.save_png(&shots().join("W3-3-split-soltar.png")).expect("guardar");
    // El estado sigue en pie: un `Panes::Split` con foco derecho.
    assert!(matches!(r.kit.state.windows[0].tab().panes, Panes::Split { focus: Side::Right, .. }));
    let _ = Mods::NONE;
}

/// `Kit` no es `Clone`: lo rearmamos con el mismo estado para pintar a varias escalas.
trait CloneState {
    fn clone_state(&self) -> Kit;
}

impl CloneState for Kit {
    fn clone_state(&self) -> Kit {
        let mut k = Kit::new();
        k.state = self.state.clone();
        k
    }
}
