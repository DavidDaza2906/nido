//! Tests del núcleo: layout, scroll, separadores, foco, hit-test, despacho por keymap,
//! tooltips, popups, daño por región (con medición) y snapshots del esqueleto.

use super::layout;
use super::surface::Surface;
use super::testkit::*;
use super::tree::*;
use crate::{Constraints, PlatformRequest, Slot, Ui};
use nido_core::action::ActionArgs;
use nido_core::config::InputContext;
use nido_core::geom::{Point, Rect, Size};
use nido_core::ids::{EntryId, SurfaceId};
use nido_core::input::{Button, HitTarget, Mods, PointerKind, UiEvent};
use nido_core::state::{MenuContext, Modal, OpenMenu, Panes, ViewMode};
use std::time::Instant;

fn approx(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.01
}

fn rect_eq(a: Rect, b: Rect) -> bool {
    approx(a.x, b.x) && approx(a.y, b.y) && approx(a.w, b.w) && approx(a.h, b.h)
}

fn lay(kit: &mut Kit, t: &mut Tree, w: f32, h: f32) {
    kit.with(|_, cx| layout::layout(t, Size::new(w, h), cx));
}

fn b(t: &Tree, id: NodeId) -> Rect {
    t.get(id).map(|n| n.bounds()).unwrap_or_default()
}

// ---------------------------------------------------------------------------- layout

#[test]
fn fila_reparte_lo_que_sobra() {
    let mut kit = Kit::new();
    let mut t = Tree::new(Kind::Row, Props::named("fila").padding(10.0).gap(5.0));
    let r = t.root();
    let fijo = t.leaf(r, Probe::boxed(100.0, 20.0), Props::default());
    let uno = t.leaf(r, Probe::boxed(0.0, 20.0), Props::default().grow(1.0));
    let dos = t.leaf(r, Probe::boxed(0.0, 20.0), Props::default().grow(2.0));
    lay(&mut kit, &mut t, 430.0, 60.0);
    // 430 - 2·10 de margen - 2·5 de separación - 100 = 300 → 100 y 200.
    assert!(rect_eq(b(&t, fijo), Rect::new(10.0, 10.0, 100.0, 40.0)), "{:?}", b(&t, fijo));
    assert!(rect_eq(b(&t, uno), Rect::new(115.0, 10.0, 100.0, 40.0)), "{:?}", b(&t, uno));
    assert!(rect_eq(b(&t, dos), Rect::new(220.0, 10.0, 200.0, 40.0)), "{:?}", b(&t, dos));
}

#[test]
fn columna_con_min_max_y_alineacion() {
    let mut kit = Kit::new();
    let mut t = Tree::new(Kind::Column, Props::named("col"));
    let r = t.root();
    // Crece pero topa en 50: lo que sobra va al otro.
    let topado = t.leaf(r, Probe::boxed(0.0, 0.0), Props::default().grow(1.0).max(f32::INFINITY, 50.0));
    let libre = t.leaf(r, Probe::boxed(0.0, 0.0), Props::default().grow(1.0));
    let centrado = t.leaf(r, Probe::boxed(40.0, 30.0), Props::default().align(Align::Center));
    let alto_fijo = t.leaf(r, Probe::boxed(10.0, 10.0), Props::default().height(20.0).align(Align::End));
    lay(&mut kit, &mut t, 200.0, 400.0);
    assert!(approx(b(&t, topado).h, 50.0));
    assert!(approx(b(&t, libre).h, 400.0 - 50.0 - 30.0 - 20.0), "{:?}", b(&t, libre));
    assert!(rect_eq(b(&t, centrado), Rect::new(80.0, 350.0, 40.0, 30.0)), "{:?}", b(&t, centrado));
    assert!(rect_eq(b(&t, alto_fijo), Rect::new(190.0, 380.0, 10.0, 20.0)), "{:?}", b(&t, alto_fijo));
    // Un mínimo que no entra: el padre manda.
    let mut t2 = Tree::new(Kind::Row, Props::named("fila"));
    let r2 = t2.root();
    let a = t2.leaf(r2, Probe::boxed(0.0, 0.0), Props::default().grow(1.0).min(300.0, 0.0));
    lay(&mut kit, &mut t2, 200.0, 10.0);
    assert!(approx(b(&t2, a).w, 200.0), "{:?}", b(&t2, a));
}

#[test]
fn stack_superpone_y_alinea() {
    let mut kit = Kit::new();
    let mut t = Tree::new(Kind::Stack, Props::named("stack"));
    let r = t.root();
    let fondo = t.leaf(r, Probe::boxed(10.0, 10.0), Props::default());
    let medio = t.leaf(r, Probe::boxed(40.0, 20.0), Props::default().align(Align::Center));
    let abajo = t.leaf(r, Probe::boxed(30.0, 10.0), Props::default().align(Align::End));
    lay(&mut kit, &mut t, 200.0, 100.0);
    assert!(rect_eq(b(&t, fondo), Rect::new(0.0, 0.0, 200.0, 100.0)));
    assert!(rect_eq(b(&t, medio), Rect::new(80.0, 40.0, 40.0, 20.0)));
    assert!(rect_eq(b(&t, abajo), Rect::new(170.0, 90.0, 30.0, 10.0)));
    // El de arriba gana el hit-test.
    assert_eq!(super::hit::node_at(&t, Point::new(100.0, 50.0)), Some(medio));
    assert_eq!(super::hit::node_at(&t, Point::new(5.0, 5.0)), Some(fondo));
}

fn scroll_tree(smooth: bool) -> (Tree, NodeId, NodeId) {
    let mut t = Tree::new(Kind::Column, Props::named("raíz"));
    let r = t.root();
    let mut st = ScrollState::vertical(30.0);
    st.smooth = smooth;
    let sc = t.add(r, Kind::Scroll(st), Props::named("scroll").grow(1.0));
    let content = t.leaf(sc, Probe::boxed(50.0, 1000.0), Props::named("contenido"));
    (t, sc, content)
}

#[test]
fn scroll_con_restricciones_y_recorte() {
    let mut kit = Kit::new();
    let (mut t, sc, content) = scroll_tree(false);
    lay(&mut kit, &mut t, 300.0, 200.0);
    let Some(Kind::Scroll(s)) = t.get(sc).map(|n| &n.kind) else { panic!() };
    assert!(approx(s.content, 1000.0) && approx(s.viewport, 200.0) && approx(s.max_offset(), 800.0));
    // El contenido ocupa todo el ancho (eje cruzado tenso) y su parte visible es el viewport.
    assert!(rect_eq(b(&t, content), Rect::new(0.0, 0.0, 300.0, 1000.0)));
    assert!(rect_eq(t.get(content).unwrap().clip(), Rect::new(0.0, 0.0, 300.0, 200.0)));
    // Un contenido más chico que el viewport se estira hasta el viewport.
    let mut t2 = Tree::new(Kind::Scroll(ScrollState::vertical(10.0)), Props::named("s"));
    let r2 = t2.root();
    let chico = t2.leaf(r2, Probe::boxed(10.0, 20.0), Props::default());
    lay(&mut kit, &mut t2, 100.0, 100.0);
    assert!(approx(b(&t2, chico).h, 100.0));
}

#[test]
fn rueda_por_pasos_suave_y_continua() {
    let mut kit = Kit::new();
    // Por pasos: salta.
    let (t, sc, content) = scroll_tree(false);
    let mut s = Surface::new(t, Size::new(300.0, 200.0), 1.0);
    kit.with(|_, cx| s.ensure_layout(cx));
    let wheel = |dy: f32, d: i32| UiEvent::Pointer {
        kind: PointerKind::Scroll { dx: 0.0, dy, discrete_x: 0, discrete_y: d },
        pos: Point::new(100.0, 100.0),
        mods: Mods::NONE,
        time_ms: 0,
    };
    let ev = wheel(15.0, 120);
    let (r, _) = kit.with(|_, cx| {
        let UiEvent::Pointer { kind, pos, mods, time_ms } = ev.clone() else { unreachable!() };
        s.pointer(kind, pos, mods, time_ms, &ev, cx)
    });
    assert!(r.consumed);
    let off = |s: &Surface| match s.tree.get(sc).map(|n| &n.kind) {
        Some(Kind::Scroll(st)) => st.offset,
        _ => -1.0,
    };
    assert!(approx(off(&s), 30.0), "un paso = step: {}", off(&s));
    assert!(approx(b(&s.tree, content).y, -30.0));
    // Continua (touchpad): mueve lo que dice dy.
    let ev = wheel(12.5, 0);
    kit.with(|_, cx| {
        let UiEvent::Pointer { kind, pos, mods, time_ms } = ev.clone() else { unreachable!() };
        s.pointer(kind, pos, mods, time_ms, &ev, cx)
    });
    assert!(approx(off(&s), 42.5));
    // No pasa del final.
    for _ in 0..100 {
        let ev = wheel(0.0, 120);
        kit.with(|_, cx| {
            let UiEvent::Pointer { kind, pos, mods, time_ms } = ev.clone() else { unreachable!() };
            s.pointer(kind, pos, mods, time_ms, &ev, cx)
        });
    }
    assert!(approx(off(&s), 800.0));

    // Suave: pide WakeIn y se acerca de a poco.
    let (t, sc2, _) = scroll_tree(true);
    let mut s = Surface::new(t, Size::new(300.0, 200.0), 1.0);
    kit.with(|_, cx| s.ensure_layout(cx));
    let ev = wheel(0.0, 240);
    let (r, _) = kit.with(|_, cx| {
        let UiEvent::Pointer { kind, pos, mods, .. } = ev.clone() else { unreachable!() };
        s.pointer(kind, pos, mods, 1000, &ev, cx)
    });
    assert!(r.platform.contains(&PlatformRequest::WakeIn { ms: super::surface::FRAME_MS }), "{:?}", r.platform);
    let off2 = |s: &Surface| match s.tree.get(sc2).map(|n| &n.kind) {
        Some(Kind::Scroll(st)) => st.offset,
        _ => -1.0,
    };
    assert!(approx(off2(&s), 0.0), "todavía no se movió");
    let mut t_ms = 1000;
    let mut frames = 0;
    let mut last = 0.0;
    while let Some(ms) = s.tick(t_ms) {
        assert!(off2(&s) > last, "avanza en cada cuadro");
        last = off2(&s);
        t_ms += ms;
        frames += 1;
        assert!(frames < 100, "la animación tiene que terminar");
    }
    s.tick(t_ms);
    assert!(approx(off2(&s), 60.0), "llega al destino: {}", off2(&s));
    assert!(frames > 3, "se animó en varios cuadros ({frames})");
    // En reposo no pide más despertares.
    assert_eq!(s.tick(t_ms + 16), None);
}

#[test]
fn barra_de_scroll_se_arrastra() {
    let mut kit = Kit::new();
    let (t, sc, _) = scroll_tree(false);
    let mut s = Surface::new(t, Size::new(300.0, 200.0), 1.0);
    kit.with(|_, cx| s.ensure_layout(cx));
    // Pulgar: 200·200/1000 = 40 de largo, arriba del todo, en x = 292..300.
    let send = |s: &mut Surface, kit: &mut Kit, ev: UiEvent| {
        kit.with(|_, cx| {
            let UiEvent::Pointer { kind, pos, mods, time_ms } = ev.clone() else { unreachable!() };
            s.pointer(kind, pos, mods, time_ms, &ev, cx)
        })
    };
    send(&mut s, &mut kit, down(296.0, 10.0, Button::Left, 0));
    send(&mut s, &mut kit, ptr(PointerKind::Move, 296.0, 90.0, 10));
    send(&mut s, &mut kit, up(296.0, 90.0, Button::Left, 20));
    let Some(Kind::Scroll(st)) = s.tree.get(sc).map(|n| &n.kind) else { panic!() };
    // 80 px de arrastre sobre 160 de recorrido = la mitad de 800.
    assert!(approx(st.offset, 400.0), "{}", st.offset);
}

// ---------------------------------------------------------------------------- Ui

fn new_ui(kit: &mut Kit, w: f32, h: f32) -> Ui {
    let win = kit.window();
    let mut ui = kit.with(|st, cx| Ui::new(st, win, cx));
    let s = SurfaceId::Window(win);
    kit.with(|_, cx| ui.event(s, &UiEvent::Resize(Size::new(w, h)), cx));
    ui
}

fn send(ui: &mut Ui, kit: &mut Kit, ev: UiEvent) -> crate::Response {
    let s = SurfaceId::Window(kit.window());
    kit.with(|_, cx| ui.event(s, &ev, cx))
}

fn node(ui: &Ui, name: &str) -> NodeId {
    ui.tree().find(name).unwrap_or_else(|| panic!("no hay nodo {name}"))
}

fn bounds(ui: &mut Ui, kit: &mut Kit, id: NodeId) -> Rect {
    kit.with(|_, cx| ui.bounds(id, cx)).unwrap_or_default()
}

fn sync(ui: &mut Ui, kit: &mut Kit) {
    kit.with(|st, cx| ui.sync(st, cx));
}

fn paint(ui: &mut Ui, kit: &mut Kit, cv: &mut nido_px::Canvas) -> Vec<(i32, i32, i32, i32)> {
    let s = SurfaceId::Window(kit.window());
    kit.with(|_, cx| ui.paint(s, cv, cx))
}

#[test]
fn esqueleto_segun_layout_y_estado() {
    let mut kit = Kit::new();
    let mut ui = new_ui(&mut kit, 1280.0, 800.0);
    let side = {
        let id = ui.slots().sidebar_scroll;
        bounds(&mut ui, &mut kit, id)
    };
    // La barra lateral va de arriba a abajo (como la maqueta).
    assert!(rect_eq(side, Rect::new(0.0, 0.0, 200.0, 800.0)), "{side:?}");
    let status = {
        let id = ui.slot(Slot::StatusBar);
        bounds(&mut ui, &mut kit, id)
    };
    assert!(rect_eq(status, Rect::new(205.0, 774.0, 1075.0, 26.0)), "{status:?}");
    // Una sola pestaña y modo auto: sin barra de pestañas. Un panel: sin el segundo.
    assert!(ui.tree().get(ui.slot(Slot::Tabs)).unwrap().props.hidden);
    assert!(ui.tree().is_hidden(ui.slot(Slot::View(PaneSlot::Second))));
    let v1 = {
        let id = ui.slot(Slot::View(PaneSlot::First));
        bounds(&mut ui, &mut kit, id)
    };
    assert!(rect_eq(v1, Rect::new(205.0, 53.0, 1075.0, 720.0)), "{v1:?}");
    // Cinco botones de layout.toml.
    let tb = ui.slots().toolbar;
    assert_eq!(ui.tree().get(tb).unwrap().children().len(), 5);

    // Dividir, ocultar la barra lateral y abrir otra pestaña.
    kit.split();
    kit.state.windows[0].sidebar.visible = false;
    let t2 = kit.state.windows[0].tabs[0].clone();
    let mut t2 = t2;
    t2.id = nido_core::ids::TabId(77);
    kit.state.windows[0].tabs.push(t2);
    sync(&mut ui, &mut kit);
    let v1 = {
        let id = ui.slot(Slot::View(PaneSlot::First));
        bounds(&mut ui, &mut kit, id)
    };
    let v2 = {
        let id = ui.slot(Slot::View(PaneSlot::Second));
        bounds(&mut ui, &mut kit, id)
    };
    let tabs = {
        let id = ui.slot(Slot::Tabs);
        bounds(&mut ui, &mut kit, id)
    };
    assert!(rect_eq(tabs, Rect::new(0.0, 53.0, 1280.0, 34.0)), "{tabs:?}");
    // 1280 - 5 del separador, mitad y mitad.
    assert!(approx(v1.x, 0.0) && approx(v1.w, 637.5) && approx(v2.x, 642.5) && approx(v2.w, 637.5), "{v1:?} {v2:?}");
    assert!(approx(v1.y, 87.0));
}

#[test]
fn redimensionar_ventana_y_separadores() {
    let mut kit = Kit::new();
    let mut ui = new_ui(&mut kit, 1000.0, 600.0);
    let r = send(&mut ui, &mut kit, UiEvent::Resize(Size::new(800.0, 500.0)));
    assert!(r.relayout);
    let status = {
        let id = ui.slot(Slot::StatusBar);
        bounds(&mut ui, &mut kit, id)
    };
    assert!(rect_eq(status, Rect::new(205.0, 474.0, 595.0, 26.0)), "{status:?}");

    // Arrastrar el separador de la barra lateral 60 px a la derecha.
    let sp = ui.slots().sidebar_splitter;
    let (x, y) = center(bounds(&mut ui, &mut kit, sp));
    let r = send(&mut ui, &mut kit, ptr(PointerKind::Move, x, y, 1));
    assert!(r.platform.contains(&PlatformRequest::Cursor("col-resize")));
    send(&mut ui, &mut kit, down(x, y, Button::Left, 2));
    send(&mut ui, &mut kit, ptr(PointerKind::Move, x + 60.0, y, 3));
    send(&mut ui, &mut kit, up(x + 60.0, y, Button::Left, 4));
    let side = {
        let id = ui.slots().sidebar_scroll;
        bounds(&mut ui, &mut kit, id)
    };
    assert!(approx(side.w, 260.0), "{side:?}");
    let v = {
        let id = ui.slot(Slot::View(PaneSlot::First));
        bounds(&mut ui, &mut kit, id)
    };
    assert!(approx(v.x, 265.0) && approx(v.w, 535.0), "{v:?}");
    // No pasa del máximo.
    let (x, y) = center(bounds(&mut ui, &mut kit, sp));
    send(&mut ui, &mut kit, down(x, y, Button::Left, 10));
    send(&mut ui, &mut kit, ptr(PointerKind::Move, x + 2000.0, y, 11));
    send(&mut ui, &mut kit, up(x + 2000.0, y, Button::Left, 12));
    assert!(approx(
        {
            let id = ui.slots().sidebar_scroll;
            bounds(&mut ui, &mut kit, id)
        }
        .w,
        super::skeleton::SIDEBAR_MAX
    ));

    // El separador de la vista dividida reparte la proporción.
    kit.split();
    sync(&mut ui, &mut kit);
    let ps = ui.slots().pane_splitter;
    let (x, y) = center(bounds(&mut ui, &mut kit, ps));
    let before = {
        let id = ui.slot(Slot::View(PaneSlot::First));
        bounds(&mut ui, &mut kit, id)
    }
    .w;
    send(&mut ui, &mut kit, down(x, y, Button::Left, 20));
    send(&mut ui, &mut kit, ptr(PointerKind::Move, x - 50.0, y, 21));
    send(&mut ui, &mut kit, up(x - 50.0, y, Button::Left, 22));
    let after = {
        let id = ui.slot(Slot::View(PaneSlot::First));
        bounds(&mut ui, &mut kit, id)
    }
    .w;
    assert!(approx(after, before - 50.0), "{before} → {after}");
}

#[test]
fn foco_clic_tab_y_sigue_al_estado() {
    let mut kit = Kit::new();
    kit.split();
    let mut ui = new_ui(&mut kit, 1200.0, 700.0);
    let v1 = ui.slot(Slot::View(PaneSlot::First));
    let v2 = ui.slot(Slot::View(PaneSlot::Second));
    assert_eq!(ui.focused(), Some(v1), "el foco empieza en el panel con foco del estado");
    let right_id = match &kit.state.windows[0].tab().panes {
        Panes::Split { right, .. } => right.id,
        _ => unreachable!(),
    };
    // Clic en el espacio vacío del panel derecho: foco de la UI y acción pane.focus.
    let r2 = bounds(&mut ui, &mut kit, v2);
    let r = send(&mut ui, &mut kit, down(r2.x + 100.0, r2.bottom() - 20.0, Button::Left, 100));
    assert_eq!(ui.focused(), Some(v2));
    assert_eq!(r.actions[0].0.as_str(), "pane.focus");
    assert_eq!(r.actions[0].1.pane(), Some(right_id));
    send(&mut ui, &mut kit, up(r2.x + 100.0, r2.bottom() - 20.0, Button::Left, 110));

    // El estado mueve el foco (pane.focus_other): la UI lo sigue.
    if let Panes::Split { focus, .. } = &mut kit.state.windows[0].tab_mut().panes {
        *focus = nido_core::state::Side::Left;
    }
    sync(&mut ui, &mut kit);
    assert_eq!(ui.focused(), Some(v1));

    // Con un diálogo abierto, tab no es pane.focus_other: navega el foco.
    let (probe, _) = Probe::new(100.0, 20.0);
    let mut probe = probe;
    probe.ctx = InputContext::Text;
    ui.plug(Slot::PathBar, Box::new(probe));
    let pb = ui.slot(Slot::PathBar);
    ui.tree_mut().props_mut(pb).unwrap().focusable = true;
    kit.state.windows[0].modals.push(Modal::NewFolder { pane: right_id });
    let order = super::focus::focusables(ui.tree());
    assert_eq!(order, vec![pb, v1, v2]);
    let r = send(&mut ui, &mut kit, key("tab", Mods::NONE, Some("\t")));
    assert!(r.actions.is_empty() && r.consumed);
    assert_eq!(ui.focused(), Some(v2));
    send(&mut ui, &mut kit, key("tab", Mods::NONE, Some("\t")));
    assert_eq!(ui.focused(), Some(pb), "da la vuelta");
    send(&mut ui, &mut kit, key("tab", Mods::SHIFT, None));
    assert_eq!(ui.focused(), Some(v2));
    kit.state.windows[0].modals.clear();
    // Sin diálogo, tab es el atajo del keymap.
    let r = send(&mut ui, &mut kit, key("tab", Mods::NONE, Some("\t")));
    assert_eq!(r.actions[0].0.as_str(), "pane.focus_other");
    // Ocultar lo que tiene el foco lo suelta.
    kit.state.windows[0].tab_mut().panes = Panes::Single(kit.state.windows[0].pane().clone());
    sync(&mut ui, &mut kit);
    assert_ne!(ui.focused(), Some(v2));
}

#[test]
fn hit_test_por_zona() {
    let mut kit = Kit::new();
    let t2 = kit.state.windows[0].tabs[0].clone();
    kit.state.windows[0].tabs.push(nido_core::state::Tab { id: nido_core::ids::TabId(55), ..t2 });
    let mut ui = new_ui(&mut kit, 1280.0, 800.0);
    fn at(ui: &mut Ui, kit: &mut Kit, x: f32, y: f32) -> super::Hit {
        kit.with(|_, cx| ui.hit(Point::new(x, y), cx)).unwrap()
    }
    assert_eq!(at(&mut ui, &mut kit, 50.0, 300.0).target, Some(HitTarget::Sidebar));
    assert_eq!(at(&mut ui, &mut kit, 600.0, 22.0).target, Some(HitTarget::PathBar));
    let tab = at(&mut ui, &mut kit, 300.0, 70.0);
    assert_eq!(tab.target, Some(HitTarget::Tab));
    assert_eq!(tab.args.tab().map(|t| t.0), Some(kit.state.windows[0].tabs[0].id.0));
    assert_eq!(at(&mut ui, &mut kit, 210.0 + 220.0 + 10.0, 70.0).args.tab().map(|t| t.0), Some(55));
    // Primera fila del panel: entrada; muy abajo: vacío.
    let pane = kit.state.windows[0].pane();
    let first = pane.listing.entries[pane.visible_order()[0]].id;
    let pid = pane.id;
    let e = at(&mut ui, &mut kit, 400.0, 87.0 + 30.0 + 5.0);
    assert_eq!(e.target, Some(HitTarget::Entry));
    assert_eq!(e.args.entry("entry"), Some(first));
    assert_eq!(e.pane, Some(pid));
    let v = at(&mut ui, &mut kit, 400.0, 760.0);
    assert_eq!(v.target, Some(HitTarget::Empty));
    assert_eq!(v.pane, Some(pid));
    // La barra de herramientas no tiene zona (solo valen los @any).
    assert_eq!(at(&mut ui, &mut kit, 230.0, 26.0).target, None);
}

#[test]
fn despacho_por_keymap_con_destino() {
    let mut kit = Kit::new();
    kit.split();
    let mut ui = new_ui(&mut kit, 1280.0, 800.0);
    let (left_id, right_id) = match &kit.state.windows[0].tab().panes {
        Panes::Split { left, right, .. } => (left.id, right.id),
        _ => unreachable!(),
    };
    // Un atajo: ctrl+c → ops.copy en el panel con foco.
    let r = send(&mut ui, &mut kit, key("c", Mods::CTRL, Some("c")));
    assert_eq!(r.actions.len(), 1);
    assert_eq!(r.actions[0].0.as_str(), "ops.copy");
    assert_eq!(r.actions[0].1.pane(), Some(left_id));
    assert!(r.consumed);

    // Enchufar una vista de prueba en el panel derecho que dice "entrada 142".
    let (mut probe, log) = Probe::new(10.0, 10.0);
    probe.target = Some(HitTarget::Entry);
    probe.args = ActionArgs::new().with("entry", ActionArgs::id_value(142));
    ui.plug(Slot::View(PaneSlot::Second), Box::new(probe));
    let v2 = {
        let id = ui.slot(Slot::View(PaneSlot::Second));
        bounds(&mut ui, &mut kit, id)
    };
    let (x, y) = center(v2);
    // mouse:middle@entry → nav.open_new_tab con pane y entry correctos (y antes, pane.focus).
    let r = send(&mut ui, &mut kit, down(x, y, Button::Middle, 1000));
    let names: Vec<&str> = r.actions.iter().map(|(a, _)| a.as_str()).collect();
    assert_eq!(names, vec!["pane.focus", "nav.open_new_tab"]);
    let args = &r.actions[1].1;
    assert_eq!(args.pane(), Some(right_id));
    assert_eq!(args.entry("entry"), Some(EntryId(142)));
    // El keymap se lo quedó: la vista no ve ni el Down ni el Up.
    send(&mut ui, &mut kit, up(x, y, Button::Middle, 1010));
    assert!(
        !log.borrow()
            .events
            .iter()
            .any(|e| matches!(e, UiEvent::Pointer { kind: PointerKind::Down(_) | PointerKind::Up(_), .. })),
        "{:?}",
        log.borrow().events
    );
    // Un clic izquierdo simple no está en el keymap: va a la vista.
    send(&mut ui, &mut kit, down(x, y, Button::Left, 3000));
    send(&mut ui, &mut kit, up(x, y, Button::Left, 3010));
    assert!(
        log.borrow().events.iter().any(|e| matches!(e, UiEvent::Pointer { kind: PointerKind::Down(Button::Left), .. }))
    );
    // Doble clic sobre la entrada → nav.open (mouse:leftx2@entry).
    let r = send(&mut ui, &mut kit, down(x, y, Button::Left, 3100));
    let open = r.actions.iter().find(|(a, _)| a.as_str() == "nav.open").expect("nav.open");
    assert_eq!(open.1.entry("entry"), Some(EntryId(142)));
    send(&mut ui, &mut kit, up(x, y, Button::Left, 3110));
    // ctrl+rueda ya no es un atajo: pasa a la vista (la cuadrícula hace el zoom continuo).
    let r = send(
        &mut ui,
        &mut kit,
        UiEvent::Pointer {
            kind: PointerKind::Scroll { dx: 0.0, dy: -10.0, discrete_x: 0, discrete_y: -120 },
            pos: Point::new(x, y),
            mods: Mods::CTRL,
            time_ms: 4000,
        },
    );
    assert!(r.actions.iter().all(|(a, _)| a.as_str() != "view.zoom_in"));
    // Botón "atrás" del mouse: @any, en cualquier lado.
    let r = send(&mut ui, &mut kit, down(10.0, 300.0, Button::Back, 5000));
    assert_eq!(r.actions.last().map(|a| a.0.as_str()), Some("nav.back"));
    // El clic del medio sobre el espacio vacío del panel izquierdo (placeholder): no hay
    // atajo @empty para el medio, así que no sale ninguna acción del keymap.
    let v1 = {
        let id = ui.slot(Slot::View(PaneSlot::First));
        bounds(&mut ui, &mut kit, id)
    };
    let r = send(&mut ui, &mut kit, down(v1.x + 50.0, v1.bottom() - 10.0, Button::Middle, 6000));
    assert!(r.actions.iter().all(|(a, _)| a.as_str() != "nav.open_new_tab"), "{:?}", r.actions);
}

#[test]
fn el_placeholder_de_panel_despacha_entry_real() {
    let mut kit = Kit::new();
    let mut ui = new_ui(&mut kit, 1280.0, 800.0);
    let pane = kit.state.windows[0].pane();
    let third = pane.listing.entries[pane.visible_order()[2]].id;
    let pid = pane.id;
    let v = {
        let id = ui.slot(Slot::View(PaneSlot::First));
        bounds(&mut ui, &mut kit, id)
    };
    let y = v.y + 30.0 + 28.0 * 2.0 + 14.0;
    let r = send(&mut ui, &mut kit, down(v.x + 100.0, y, Button::Middle, 100));
    assert_eq!(r.actions.len(), 1, "{:?}", r.actions);
    assert_eq!(r.actions[0].0.as_str(), "nav.open_new_tab");
    assert_eq!(r.actions[0].1.entry("entry"), Some(third));
    assert_eq!(r.actions[0].1.pane(), Some(pid));
}

#[test]
fn texto_primero_despues_keymap() {
    let mut kit = Kit::new();
    let mut ui = new_ui(&mut kit, 1000.0, 600.0);
    let (mut probe, log) = Probe::new(100.0, 20.0);
    probe.ctx = InputContext::Text;
    probe.eats_text = true;
    ui.plug(Slot::PathBar, Box::new(probe));
    let pb = ui.slot(Slot::PathBar);
    ui.tree_mut().props_mut(pb).unwrap().focusable = true;
    assert!(ui.focus(pb));
    // Escribir "a": lo come el campo, no hay acción (sin campo, "a" podría ser type-ahead).
    let r = send(&mut ui, &mut kit, key("a", Mods::NONE, Some("a")));
    assert!(r.consumed && r.actions.is_empty());
    // Backspace: el campo no lo come en el probe, y en contexto text no hay atajo: nada.
    let r = send(&mut ui, &mut kit, key("backspace", Mods::NONE, None));
    assert!(r.actions.is_empty());
    // Escape en texto: el atajo when = "text".
    let r = send(&mut ui, &mut kit, key("escape", Mods::NONE, None));
    assert_eq!(r.actions[0].0.as_str(), "win.escape");
    // ctrl+c en texto no es ops.copy (no hay atajo con when = text para eso).
    let r = send(&mut ui, &mut kit, key("c", Mods::CTRL, Some("c")));
    assert!(r.actions.is_empty());
    assert!(log.borrow().events.len() >= 4);
}

#[test]
fn tooltip_con_retardo_sin_polling() {
    let mut kit = Kit::new();
    let mut ui = new_ui(&mut kit, 1000.0, 600.0);
    let mut cv = canvas(1000.0, 600.0, 1.0);
    paint(&mut ui, &mut kit, &mut cv);
    let btn = node(&ui, "herramienta-0");
    let (x, y) = center(bounds(&mut ui, &mut kit, btn));
    let r = send(&mut ui, &mut kit, ptr(PointerKind::Move, x, y, 1000));
    assert!(r.platform.contains(&PlatformRequest::WakeIn { ms: super::TOOLTIP_DELAY_MS }), "{:?}", r.platform);
    // Moverse dentro del mismo botón no vuelve a pedir.
    let r = send(&mut ui, &mut kit, ptr(PointerKind::Move, x + 1.0, y, 1100));
    assert!(!r.platform.iter().any(|p| matches!(p, PlatformRequest::WakeIn { .. })));
    // Despertar antes de tiempo: pide lo que falta, no muestra nada.
    kit.now = 1300;
    let r = kit.with(|_, cx| ui.wake(cx));
    assert_eq!(r.platform, vec![PlatformRequest::WakeIn { ms: 300 }]);
    assert!(ui.tooltip().is_none());
    kit.now = 1600;
    let r = kit.with(|_, cx| ui.wake(cx));
    assert!(r.platform.is_empty(), "visible y en reposo: sin más despertares");
    let tip = ui.tooltip().expect("tooltip visible");
    assert!(ui.needs_paint(SurfaceId::Window(kit.window())));
    let dmg = ui.pending_damage();
    assert!(dmg.iter().any(|d| d.intersects(&tip)));
    paint(&mut ui, &mut kit, &mut cv);
    let _ = cv.save_png(&shots_dir().join("W2-1-tooltip.png"));
    // Un clic lo esconde.
    send(&mut ui, &mut kit, down(x, y, Button::Left, 1700));
    assert!(ui.tooltip().is_none());
}

#[test]
fn popups_con_su_arbol_y_su_lienzo() {
    let mut kit = Kit::new();
    let mut ui = new_ui(&mut kit, 1000.0, 600.0);
    let win = kit.window();
    let (probe, log) = Probe::new(180.0, 120.0);
    let key = kit.with(|_, cx| {
        ui.open_popup(
            Rect::new(300.0, 200.0, 1.0, 1.0),
            Box::new(probe),
            Some((nido_core::action::ActionId::new("win.escape"), ActionArgs::new())),
            cx,
        )
    });
    let r = ui.take_pending();
    assert_eq!(
        r.platform,
        vec![PlatformRequest::OpenPopup {
            key,
            parent: None,
            anchor: Rect::new(300.0, 200.0, 1.0, 1.0),
            size: Size::new(180.0, 120.0),
            placement: crate::PopupPlacement::Below,
        }]
    );
    let ps = SurfaceId::Popup { window: win, key };
    // No se pinta hasta que la plataforma lo muestra.
    assert!(!ui.needs_paint(ps));
    let mut pc = canvas(180.0, 120.0, 1.0);
    assert!(kit.with(|_, cx| ui.paint(ps, &mut pc, cx)).is_empty());
    ui.popup_opened(key);
    assert!(ui.needs_paint(ps));
    let d = kit.with(|_, cx| ui.paint(ps, &mut pc, cx));
    assert_eq!(d, vec![(0, 0, 180, 120)]);
    assert!(!ui.needs_paint(ps));
    assert_eq!(log.borrow().paints, 1);
    // Los eventos de su superficie van a su árbol, con contexto de menú.
    let r = kit.with(|_, cx| ui.event(ps, &key_ev("escape"), cx));
    assert_eq!(r.actions[0].0.as_str(), "win.escape");
    kit.with(|_, cx| ui.event(ps, &ptr(PointerKind::Move, 20.0, 20.0, 5), cx));
    assert!(log.borrow().events.iter().any(|e| matches!(e, UiEvent::Pointer { kind: PointerKind::Move, .. })));
    // El compositor lo cierra: se suelta y queda la acción de cierre.
    ui.popup_closed(key);
    assert!(ui.popups().is_empty());
    let r = send(&mut ui, &mut kit, ptr(PointerKind::Move, 1.0, 1.0, 10));
    assert_eq!(r.actions[0].0.as_str(), "win.escape");

    // Menú contextual: lo abre y lo cierra el estado.
    ui.set_menu_factory(Box::new(|m: &OpenMenu, _cx: &mut crate::Cx| {
        assert_eq!(m.context, MenuContext::Empty);
        Some(Probe::boxed(150.0, 200.0))
    }));
    kit.state.windows[0].menu = Some(OpenMenu {
        context: MenuContext::Empty,
        pane: None,
        entry: None,
        target: None,
        pos: Point::new(50.0, 60.0),
        reply: None,
    });
    sync(&mut ui, &mut kit);
    let r = ui.take_pending();
    let PlatformRequest::OpenPopup { key: mk, anchor, size, .. } = r.platform[0] else { panic!("{:?}", r.platform) };
    assert_eq!((anchor.x, anchor.y, size), (50.0, 60.0, Size::new(150.0, 200.0)));
    kit.state.windows[0].menu = None;
    sync(&mut ui, &mut kit);
    assert_eq!(ui.take_pending().platform, vec![PlatformRequest::ClosePopup { key: mk }]);
}

fn key_ev(name: &str) -> UiEvent {
    key(name, Mods::NONE, None)
}

#[test]
fn fabrica_de_vistas_segun_view_mode() {
    let mut kit = Kit::new();
    let mut ui = new_ui(&mut kit, 1000.0, 600.0);
    let made = std::rc::Rc::new(std::cell::RefCell::new(vec![]));
    let m2 = made.clone();
    ui.set_pane_factory(Box::new(move |p, slot, _cx| {
        m2.borrow_mut().push((matches!(p.view, ViewMode::List { .. }), slot));
        Probe::boxed(10.0, 10.0)
    }));
    sync(&mut ui, &mut kit);
    assert_eq!(*made.borrow(), vec![(false, PaneSlot::First)]);
    sync(&mut ui, &mut kit);
    assert_eq!(made.borrow().len(), 1, "sin cambios no se rearma");
    kit.state.windows[0].pane_mut().view = ViewMode::List { columns: vec![] };
    sync(&mut ui, &mut kit);
    assert_eq!(made.borrow().last(), Some(&(true, PaneSlot::First)));
}

#[test]
fn danio_por_region_y_medicion() {
    let mut kit = Kit::new();
    // Un panel con muchas filas para que el cuadro completo cueste algo.
    {
        let p = kit.state.windows[0].pane_mut();
        for i in 0..200u64 {
            p.listing.upsert(entry(
                1000 + i,
                std::path::Path::new("/home/nido"),
                &format!("archivo número {i:03}.txt"),
                false,
            ));
        }
    }
    let mut ui = new_ui(&mut kit, 1280.0, 800.0);
    sync(&mut ui, &mut kit);
    let mut cv = canvas(1280.0, 800.0, 1.0);
    let d = paint(&mut ui, &mut kit, &mut cv);
    assert_eq!(d, vec![(0, 0, 1280, 800)], "el primer cuadro es completo");
    assert!(!ui.needs_paint(SurfaceId::Window(kit.window())), "en reposo no hay nada que pintar");
    assert!(paint(&mut ui, &mut kit, &mut cv).is_empty());

    // Cambia solo la selección: se dañan la vista y la barra de estado, nada más.
    let id = kit.state.windows[0].pane().listing.entries[0].id;
    kit.state.windows[0].pane_mut().selection.ids.insert(id);
    sync(&mut ui, &mut kit);
    let view = {
        let id = ui.slot(Slot::View(PaneSlot::First));
        bounds(&mut ui, &mut kit, id)
    };
    let status = {
        let id = ui.slot(Slot::StatusBar);
        bounds(&mut ui, &mut kit, id)
    };
    let dmg = ui.pending_damage();
    assert!(!dmg.is_empty());
    for r in &dmg {
        assert!(rect_eq(*r, view) || rect_eq(*r, status) || r.w * r.h <= 32.0 * 32.0, "daño de más: {r:?}");
    }
    let side = {
        let id = ui.slots().sidebar_scroll;
        bounds(&mut ui, &mut kit, id)
    };
    assert!(!dmg.iter().any(|r| r.intersects(&side)), "la barra lateral no se toca");
    paint(&mut ui, &mut kit, &mut cv);

    // Medición: cuadro completo vs. solo la barra de estado (con todo ya en caché).
    let n = 20;
    let mut full = std::time::Duration::ZERO;
    let mut part = std::time::Duration::ZERO;
    for _ in 0..n {
        ui.damage_all();
        let t = Instant::now();
        paint(&mut ui, &mut kit, &mut cv);
        full += t.elapsed();
        ui.damage(status);
        let t = Instant::now();
        let d = paint(&mut ui, &mut kit, &mut cv);
        part += t.elapsed();
        assert_eq!(d, vec![(205, 774, 1075, 26)]);
    }
    let (f, p) = (full / n, part / n);
    eprintln!(
        "paint completo 1280×800: {:?} · solo barra de estado (1280×26): {:?} · {:.1}×",
        f,
        p,
        f.as_secs_f64() / p.as_secs_f64()
    );
    assert!(p < f, "repintar una región tiene que costar menos que todo");

    // Y la región dañada se repinta igual que en un cuadro completo (mismos píxeles).
    let mut a = canvas(1280.0, 800.0, 1.0);
    ui.damage_all();
    paint(&mut ui, &mut kit, &mut a);
    kit.state.windows[0].pane_mut().selection.ids.clear();
    sync(&mut ui, &mut kit);
    paint(&mut ui, &mut kit, &mut a);
    let mut b2 = canvas(1280.0, 800.0, 1.0);
    ui.damage_all();
    paint(&mut ui, &mut kit, &mut b2);
    // Tolerancia de 1–2 niveles: el remuestreo de iconos de nido-px redondea distinto según
    // la región que se rasteriza (medido: máximo 1 nivel en ~350 píxeles de iconos).
    let (pa, pb) = (a.pixels(), b2.pixels());
    let mut worst = 0;
    let mut count = 0usize;
    for (x, y) in pa.chunks_exact(4).zip(pb.chunks_exact(4)) {
        let m = x.iter().zip(y).map(|(a, b)| (*a as i32 - *b as i32).abs()).max().unwrap_or(0);
        if m > 0 {
            count += 1;
            worst = worst.max(m);
        }
    }
    eprintln!("parcial vs completo: {count} píxeles distintos, diferencia máxima {worst}");
    assert!(worst <= 2, "el repintado parcial deja lo mismo que uno completo (dif. máx. {worst} en {count} px)");
}

#[test]
fn snapshot_del_esqueleto() {
    for (scale, file) in [(1.0, "W2-1-esqueleto.png"), (1.5, "W2-1-esqueleto-1.5.png")] {
        let mut kit = Kit::new();
        kit.split();
        let t2 = kit.state.windows[0].tabs[0].clone();
        kit.state.windows[0].tabs.push(nido_core::state::Tab { id: nido_core::ids::TabId(55), ..t2 });
        if let Panes::Split { left, .. } = &mut kit.state.windows[0].tab_mut().panes {
            let id = left.listing.entries[6].id;
            left.selection.ids.insert(id);
        }
        kit.state.windows[0].scale = scale;
        let mut ui = new_ui(&mut kit, 1280.0, 800.0);
        let mut cv = canvas(1280.0, 800.0, scale);
        let d = paint(&mut ui, &mut kit, &mut cv);
        let full = ((1280.0 * scale) as i32, (800.0 * scale) as i32);
        assert_eq!(d, vec![(0, 0, full.0, full.1)]);
        cv.save_png(&shots_dir().join(file)).expect("guardar el snapshot");
        // Algo se pintó de verdad: hay más de un color.
        let px = cv.pixels();
        let first = &px[0..4];
        assert!(px.chunks_exact(4).any(|p| p != first));
    }
}

#[test]
fn constraints_respeta_tight() {
    let c = Constraints::tight(Size::new(10.0, 20.0));
    assert_eq!(c.clamp(Size::new(100.0, 0.0)), Size::new(10.0, 20.0));
}

#[test]
fn la_previa_sigue_al_panel_con_foco() {
    // Vista dividida con la previa visible y el foco en el panel derecho: mover el cursor del
    // panel derecho tiene que dañar la previa (antes miraba solo el primer panel).
    let mut kit = Kit::new();
    kit.split();
    kit.state.layout.preview_panel = true;
    if let Panes::Split { focus, .. } = &mut kit.state.windows[0].tab_mut().panes {
        *focus = nido_core::state::Side::Right;
    }
    let mut ui = new_ui(&mut kit, 1280.0, 800.0);
    let mut cv = canvas(1280.0, 800.0, 1.0);
    paint(&mut ui, &mut kit, &mut cv);
    assert!(!ui.needs_paint(SurfaceId::Window(kit.window())));
    let preview = {
        let id = ui.slot(Slot::Preview);
        bounds(&mut ui, &mut kit, id)
    };
    assert!(preview.w > 0.0);
    let right = kit.state.windows[0].pane_mut();
    right.cursor = right.listing.entries.get(3).map(|e| e.id);
    sync(&mut ui, &mut kit);
    let dmg = ui.pending_damage();
    assert!(dmg.iter().any(|r| r.intersects(&preview)), "la previa no se dañó: {dmg:?}");
}

#[test]
fn ruta_abajo_con_el_estado_y_se_mueve_en_vivo() {
    use nido_core::config::PathbarPosition;
    let mut kit = Kit::new();
    kit.state.layout.pathbar_position = PathbarPosition::Bottom;
    let mut ui = new_ui(&mut kit, 1280.0, 800.0);
    sync(&mut ui, &mut kit);
    let path = ui.slot(Slot::PathBar);
    let status = ui.slot(Slot::StatusBar);
    let row = ui.slots().status_row;
    assert_eq!(ui.tree().get(path).unwrap().parent(), Some(row));
    let (p, s) = (bounds(&mut ui, &mut kit, path), bounds(&mut ui, &mut kit, status));
    // La ruta a la izquierda ocupa lo que sobra; el estado, a la derecha, con alto de verdad.
    assert!(p.y > 700.0 && p.h > 20.0 && p.w > 700.0, "{p:?}");
    assert!(s.h > 20.0 && (s.right() - 1280.0).abs() < 4.0 && s.x > p.right(), "{s:?}");

    // Arriba otra vez, sin reiniciar.
    kit.state.layout.pathbar_position = PathbarPosition::Top;
    sync(&mut ui, &mut kit);
    assert_eq!(ui.tree().get(path).unwrap().parent(), Some(ui.slots().header));
    let (p, s) = (bounds(&mut ui, &mut kit, path), bounds(&mut ui, &mut kit, status));
    assert!(p.y < 45.0, "{p:?}");
    assert!(rect_eq(s, Rect::new(205.0, 774.0, 1075.0, 26.0)), "{s:?}");
}

fn barra_finder(kit: &mut Kit) {
    use nido_core::action::ActionId;
    use nido_core::config::ToolbarItem;
    kit.state.layout.pathbar_position = nido_core::config::PathbarPosition::Bottom;
    kit.state.layout.toolbar = ["nav.back", "ui.title", "ui.view", "ui.search"]
        .into_iter()
        .map(|a| ToolbarItem { action: ActionId::owned(a), args: ActionArgs::new(), icon: None, label: None })
        .collect();
}

#[test]
fn el_campo_de_busqueda_busca_al_escribir_y_escape_vuelve() {
    use nido_core::location::Location;
    let mut kit = Kit::new();
    barra_finder(&mut kit);
    let mut ui = new_ui(&mut kit, 1100.0, 700.0);
    sync(&mut ui, &mut kit);
    let id = node(&ui, "buscar");
    let b = bounds(&mut ui, &mut kit, id);
    assert!(b.w > 150.0 && b.right() > 1000.0, "a la derecha de la cabecera: {b:?}");
    let (x, y) = center(b);
    send(&mut ui, &mut kit, down(x, y, Button::Left, 1));
    send(&mut ui, &mut kit, up(x, y, Button::Left, 2));
    assert_eq!(ui.focused(), Some(id));
    let r = send(&mut ui, &mut kit, key("n", Mods::default(), Some("n")));
    let busca: Vec<_> = r.actions.iter().filter(|(a, _)| a.as_str() == "nav.search").collect();
    assert_eq!(busca.len(), 1, "{:?}", r.actions);
    assert_eq!(busca[0].1.str("query"), Some("n"));

    // Ya buscando: escape vuelve a la carpeta y vacía el campo.
    kit.state.windows[0].pane_mut().location = Location::Search { root: "/home/nido".into(), query: "n".into() };
    sync(&mut ui, &mut kit);
    let r = send(&mut ui, &mut kit, key("escape", Mods::default(), None));
    assert!(r.actions.iter().any(|(a, _)| a.as_str() == "nav.back"), "{:?}", r.actions);
}

#[test]
fn ctrl_f_da_el_foco_al_campo_y_el_selector_cambia_la_vista() {
    use nido_core::location::Location;
    let mut kit = Kit::new();
    barra_finder(&mut kit);
    let mut ui = new_ui(&mut kit, 1100.0, 700.0);
    sync(&mut ui, &mut kit);
    // nav.search sin texto (ctrl+f) deja una búsqueda vacía: el campo toma el foco.
    kit.state.windows[0].pane_mut().location = Location::Search { root: "/home/nido".into(), query: String::new() };
    sync(&mut ui, &mut kit);
    assert_eq!(ui.focused(), Some(node(&ui, "buscar")));

    let vista = node(&ui, "vista");
    let v = bounds(&mut ui, &mut kit, vista);
    let (x, y) = (v.x + v.w * 0.75, v.y + v.h / 2.0);
    send(&mut ui, &mut kit, down(x, y, Button::Left, 1));
    let r = send(&mut ui, &mut kit, up(x, y, Button::Left, 2));
    assert!(r.actions.iter().any(|(a, _)| a.as_str() == "view.list"), "{:?}", r.actions);
}

#[test]
fn barra_lateral_flotante_como_finder_de_tahoe() {
    use nido_core::config::SidebarStyle;
    let mut kit = Kit::new();
    kit.state.layout.sidebar_style = SidebarStyle::Floating;
    let mut ui = new_ui(&mut kit, 1000.0, 620.0);
    sync(&mut ui, &mut kit);
    let s = ui.slots().clone();
    // El panel queda a 8 px de los bordes y del contenido, con el ancho del layout.
    let side = bounds(&mut ui, &mut kit, s.sidebar_scroll);
    assert!(rect_eq(side, Rect::new(8.0, 8.0, 200.0, 604.0)), "{side:?}");
    let body = bounds(&mut ui, &mut kit, s.body);
    assert!(body.x >= side.right() + 8.0, "{body:?}");
    // Sin tarjeta redondeada alrededor de los archivos.
    assert!(ui.tree().get(s.body).unwrap().props.round.is_none());

    let mut cv = canvas(1000.0, 620.0, 1.0);
    paint(&mut ui, &mut kit, &mut cv);
    cv.save_png(&shots_dir().join("barra-lateral-flotante.png")).expect("guardar el snapshot");
    let px = cv.pixels();
    let at = |x: usize, y: usize| {
        let i = (y * 1000 + x) * 4;
        [px[i + 2], px[i + 1], px[i]]
    };
    let bg = kit.theme.colors.bg;
    let near = |p: [u8; 3], c: [u8; 3]| p.iter().zip(c).all(|(a, b)| (*a as i32 - b as i32).abs() <= 3);
    // Todo son tarjetas: el margen alrededor deja ver lo de atrás (la imagen de fondo del tema
    // o el escritorio), y el panel lleva un velo que lo distingue.
    let alpha = |x: usize, y: usize| px[(y * 1000 + x) * 4 + 3];
    assert_eq!(alpha(1, 1), 0, "esquina: {:?}", at(1, 1));
    assert_ne!(at(1, 300), at(100, 300), "el panel se distingue del margen");
    assert!(near(at(600, 20), [bg.r, bg.g, bg.b]), "cabecera: {:?}", at(600, 20));
    assert!(!near(at(100, 300), [bg.r, bg.g, bg.b]), "panel: {:?}", at(100, 300));

    // Ocultar la barra lateral deja solo el margen de la ventana.
    kit.state.windows[0].sidebar.visible = false;
    sync(&mut ui, &mut kit);
    let body = bounds(&mut ui, &mut kit, s.body);
    assert!((body.x - 8.0).abs() < 0.5, "sin barra lateral, la tarjeta queda al margen: {body:?}");

    // El separador sigue cambiando el ancho del panel.
    kit.state.windows[0].sidebar.visible = true;
    sync(&mut ui, &mut kit);
    let sp = bounds(&mut ui, &mut kit, s.sidebar_splitter);
    let (x, y) = center(sp);
    send(&mut ui, &mut kit, ptr(PointerKind::Move, x, y, 1));
    send(&mut ui, &mut kit, down(x, y, Button::Left, 2));
    send(&mut ui, &mut kit, ptr(PointerKind::Move, x + 60.0, y, 3));
    send(&mut ui, &mut kit, up(x + 60.0, y, Button::Left, 4));
    let side = bounds(&mut ui, &mut kit, s.sidebar_scroll);
    assert!(approx(side.w, 260.0), "{side:?}");
}
