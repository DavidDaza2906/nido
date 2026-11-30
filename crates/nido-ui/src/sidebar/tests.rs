//! Tests de la barra lateral: acciones de cada clic, plegar, reordenar, hit-test y el
//! snapshot PNG en tema oscuro (con dispositivos falsos).

use super::*;
use crate::controls::testkit::{Kit, canvas, down, moved, ptr, up};
use nido_core::geom::Rect;
use nido_core::ids::DeviceId;
use nido_px::Icons;
use std::path::{Path, PathBuf};

const W: f32 = 220.0;

fn dev(id: u64, label: &str, kind: DeviceKind) -> Device {
    Device {
        id: DeviceId(id),
        label: label.into(),
        kind,
        mount: None,
        encrypted: false,
        locked: false,
        can_unmount: false,
        can_eject: false,
        size: None,
        free: None,
        icon: None,
        url: None,
    }
}

/// Un kit con lugares por defecto y tres dispositivos falsos: un disco montado, un USB sin
/// montar y una dirección de red.
fn kit() -> Kit {
    let mut k = Kit::at("/home/prueba");
    let mut disco = dev(1, "Datos", DeviceKind::Disk);
    disco.mount = Some(PathBuf::from("/run/media/prueba/datos"));
    disco.can_unmount = true;
    disco.size = Some(500_000_000_000);
    disco.free = Some(180_400_000_000);
    let mut usb = dev(2, "USB Kingston", DeviceKind::Usb);
    usb.can_eject = true;
    let mut red = dev(3, "servidor en casa", DeviceKind::Network);
    red.url = Some("smb://casa/datos".into());
    k.state.devices = vec![disco, usb, red];
    k
}

fn armar(k: &mut Kit) -> (Sidebar, Rect) {
    let mut sb = Sidebar::new();
    let mut cx = k.cx();
    let s = sb.layout(Constraints::loose(Size::new(W, 4000.0)), &mut cx);
    (sb, Rect::new(0.0, 0.0, W, s.h))
}

fn row_of(sb: &Sidebar, kind: Kind) -> usize {
    sb.rows.iter().position(|r| r.kind == kind).expect("la fila existe")
}

fn center(sb: &Sidebar, kind: Kind, b: Rect) -> Point {
    let r = sb.row_rect(row_of(sb, kind), b);
    Point::new(r.x + 40.0, r.y + sb.row_h / 2.0)
}

fn click(sb: &mut Sidebar, k: &mut Kit, b: Rect, p: Point) -> Response {
    let mut cx = k.cx();
    sb.event(&moved(p.x, p.y, 1), b, &mut cx);
    let a = sb.event(&down(p.x, p.y, 2), b, &mut cx);
    assert!(a.actions.is_empty(), "apretar no dispara nada");
    sb.event(&up(p.x, p.y, 30), b, &mut cx)
}

fn one(r: &Response) -> (&str, &ActionArgs) {
    assert_eq!(r.actions.len(), 1, "{:?}", r.actions);
    (r.actions[0].0.as_str(), &r.actions[0].1)
}

#[test]
fn estructura_de_filas() {
    let mut k = kit();
    let (sb, b) = armar(&mut k);
    let kinds: Vec<Kind> = sb.rows.iter().map(|r| r.kind).collect();
    let n_places = k.state.config.places.iter().filter(|p| !p.hidden).count();
    // Favoritos (título + filas sin la papelera), Ubicaciones (título + 2), Red (título + 1 +
    // conectar) y Sistema (título + papelera).
    assert_eq!(kinds.len(), 1 + n_places + 1 + 2 + 1 + 1 + 1 + 1);
    assert!(matches!(kinds[kinds.len() - 2], Kind::Header(SidebarSection::System)));
    assert!(matches!(kinds[0], Kind::Header(SidebarSection::Places)));
    assert!(kinds.contains(&Kind::Connect));
    assert!(sb.content_height() <= b.h + 0.5);
}

#[test]
fn clic_en_un_lugar_navega() {
    let mut k = kit();
    let (mut sb, b) = armar(&mut k);
    let p = center(&sb, Kind::Place(2), b);
    let r = click(&mut sb, &mut k, b, p);
    let (id, args) = one(&r);
    assert_eq!(id, "nav.place");
    assert_eq!(args.int("place"), Some(2));
}

#[test]
fn clic_en_un_dispositivo_sin_montar_monta() {
    let mut k = kit();
    let (mut sb, b) = armar(&mut k);
    let p = center(&sb, Kind::Device(DeviceId(2)), b);
    let r = click(&mut sb, &mut k, b, p);
    let (id, args) = one(&r);
    assert_eq!(id, "dev.mount");
    assert_eq!(args.device(), Some(DeviceId(2)));
}

#[test]
fn clic_en_un_dispositivo_montado_lo_abre() {
    let mut k = kit();
    let (mut sb, b) = armar(&mut k);
    let p = center(&sb, Kind::Device(DeviceId(1)), b);
    let r = click(&mut sb, &mut k, b, p);
    let (id, args) = one(&r);
    assert_eq!(id, "nav.open");
    assert_eq!(args.device(), Some(DeviceId(1)));
}

#[test]
fn el_boton_desmonta_o_expulsa() {
    let mut k = kit();
    let (mut sb, b) = armar(&mut k);
    // El disco montado solo se puede desmontar.
    let i = row_of(&sb, Kind::Device(DeviceId(1)));
    let br = sb.button_rect(i, b).expect("el disco tiene botón");
    let r = click(&mut sb, &mut k, b, Point::new(br.x + 5.0, br.y + 5.0));
    let (id, args) = one(&r);
    assert_eq!((id, args.device()), ("dev.unmount", Some(DeviceId(1))));
    // El USB se expulsa (aunque no esté montado).
    let i = row_of(&sb, Kind::Device(DeviceId(2)));
    let br = sb.button_rect(i, b).expect("el USB tiene botón");
    let r = click(&mut sb, &mut k, b, Point::new(br.x + 5.0, br.y + 5.0));
    let (id, args) = one(&r);
    assert_eq!((id, args.device()), ("dev.eject", Some(DeviceId(2))));
    // La red no tiene botón.
    assert!(sb.button_rect(row_of(&sb, Kind::Device(DeviceId(3))), b).is_none());
}

#[test]
fn conectar_a_un_servidor() {
    let mut k = kit();
    let (mut sb, b) = armar(&mut k);
    let p = center(&sb, Kind::Connect, b);
    let r = click(&mut sb, &mut k, b, p);
    assert_eq!(one(&r).0, "dev.connect");
}

#[test]
fn plegar_y_desplegar_una_seccion() {
    let mut k = kit();
    let (mut sb, b) = armar(&mut k);
    let antes = sb.row_count();
    let h = sb.content_height();
    let p = center(&sb, Kind::Header(SidebarSection::Places), b);
    let r = click(&mut sb, &mut k, b, p);
    // El widget no pliega por su cuenta: pide la acción (RFC 0008).
    let (id, args) = one(&r);
    assert_eq!((id, args.str("section")), ("sidebar.toggle_section", Some("places")));
    assert!(!sb.is_collapsed(SidebarSection::Places));
    // La acción escribe el estado y el widget lo lee en el siguiente layout.
    let w = k.state.windows[0].id;
    k.state.window_mut(w).unwrap().sidebar.collapsed = vec![SidebarSection::Places];
    let mut cx = k.cx();
    sb.layout(Constraints::loose(Size::new(W, 4000.0)), &mut cx);
    assert!(sb.is_collapsed(SidebarSection::Places));
    assert!(sb.row_count() < antes && sb.content_height() < h);
    // Solo queda la papelera, que va aparte en «Sistema».
    assert_eq!(sb.rows.iter().filter(|r| matches!(r.kind, Kind::Place(_))).count(), 1);
    // De nuevo: se despliega.
    let b = Rect::new(0.0, 0.0, W, sb.content_height());
    let p = center(&sb, Kind::Header(SidebarSection::Places), b);
    let r = click(&mut sb, &mut k, b, p);
    assert_eq!(one(&r).0, "sidebar.toggle_section");
    k.state.window_mut(w).unwrap().sidebar.collapsed.clear();
    let mut cx = k.cx();
    sb.layout(Constraints::loose(Size::new(W, 4000.0)), &mut cx);
    assert_eq!(sb.row_count(), antes);
}

#[test]
fn las_secciones_plegadas_del_estado_se_respetan() {
    let mut k = kit();
    let w = k.state.windows[0].id;
    k.state.window_mut(w).unwrap().sidebar.collapsed = vec![SidebarSection::Devices];
    let (sb, _) = armar(&mut k);
    assert!(sb.is_collapsed(SidebarSection::Devices));
    assert!(!sb.rows.iter().any(|r| matches!(r.kind, Kind::Device(DeviceId(1)))));
}

#[test]
fn el_orden_del_estado_manda_y_uno_invalido_se_ignora() {
    let mut k = kit();
    let w = k.state.windows[0].id;
    let n = k.state.config.places.len();
    let mut o: Vec<usize> = (0..n).collect();
    o.swap(0, 2);
    k.state.window_mut(w).unwrap().sidebar.place_order = o;
    let (sb, _) = armar(&mut k);
    let places: Vec<usize> =
        sb.rows.iter().filter_map(|r| if let Kind::Place(i) = r.kind { Some(i) } else { None }).take(3).collect();
    assert_eq!(places, [2, 1, 0]);
    // Un orden que no es permutación (cambió `config.places`) se ignora.
    k.state.window_mut(w).unwrap().sidebar.place_order = vec![1, 0];
    let (sb, _) = armar(&mut k);
    assert_eq!(&sb.place_order()[..3], &[0, 1, 2]);
}

#[test]
fn los_lugares_ocultos_no_se_ven() {
    let mut k = kit();
    k.state.config.places[1].hidden = true;
    let (mut sb, _) = armar(&mut k);
    assert!(!sb.rows.iter().any(|r| r.kind == Kind::Place(1)));
    sb.set_place_hidden(0, true);
    let mut cx = k.cx();
    sb.layout(Constraints::loose(Size::new(W, 4000.0)), &mut cx);
    assert!(!sb.rows.iter().any(|r| r.kind == Kind::Place(0)));
    sb.set_place_hidden(0, false);
    sb.layout(Constraints::loose(Size::new(W, 4000.0)), &mut cx);
    assert!(sb.rows.iter().any(|r| r.kind == Kind::Place(0)));
}

#[test]
fn arrastrar_reordena_sin_disparar_acciones() {
    let mut k = kit();
    let (mut sb, b) = armar(&mut k);
    assert_eq!(&sb.place_order()[..3], &[0, 1, 2]);
    let from = center(&sb, Kind::Place(0), b);
    // Hasta la mitad de abajo de la fila del lugar 2: queda entre el 2 y el 3.
    let r2 = sb.row_rect(row_of(&sb, Kind::Place(2)), b);
    let to = Point::new(from.x, r2.bottom() - 2.0);
    let mut cx = k.cx();
    sb.event(&down(from.x, from.y, 1), b, &mut cx);
    let m = sb.event(&moved(to.x, to.y, 2), b, &mut cx);
    assert!(sb.press.is_some_and(|p| p.dragging));
    assert!(m.platform.contains(&PlatformRequest::Cursor("grabbing")));
    let r = sb.event(&up(to.x, to.y, 3), b, &mut cx);
    assert!(r.relayout);
    // No navega: pide `sidebar.move_place` y el orden lo guarda el estado (RFC 0008).
    let (id, args) = one(&r);
    assert_eq!((id, args.int("place"), args.int("before")), ("sidebar.move_place", Some(0), Some(3)));
    assert_eq!(&sb.place_order()[..4], &[0, 1, 2, 3], "el widget no reordena solo");
    let w = k.state.windows[0].id;
    let n = k.state.config.places.len();
    let mut order: Vec<usize> = (0..n).collect();
    order.remove(0);
    order.insert(2, 0);
    k.state.window_mut(w).unwrap().sidebar.place_order = order;
    let mut cx = k.cx();
    sb.layout(Constraints::loose(Size::new(W, 4000.0)), &mut cx);
    assert_eq!(&sb.place_order()[..4], &[1, 2, 0, 3]);
    let places: Vec<usize> =
        sb.rows.iter().filter_map(|r| if let Kind::Place(i) = r.kind { Some(i) } else { None }).take(4).collect();
    assert_eq!(places, [1, 2, 0, 3]);
}

#[test]
fn soltar_en_el_mismo_lugar_no_cambia_nada() {
    let mut k = kit();
    let (mut sb, b) = armar(&mut k);
    let from = center(&sb, Kind::Place(1), b);
    let mut cx = k.cx();
    sb.event(&down(from.x, from.y, 1), b, &mut cx);
    sb.event(&moved(from.x, from.y + 6.0, 2), b, &mut cx);
    let r = sb.event(&up(from.x, from.y + 6.0, 3), b, &mut cx);
    assert!(r.actions.is_empty(), "soltar en el mismo sitio no pide nada");
    assert_eq!(&sb.place_order()[..3], &[0, 1, 2]);
}

#[test]
fn soltar_al_final_manda_move_place_sin_before() {
    let mut k = kit();
    let (mut sb, b) = armar(&mut k);
    let from = center(&sb, Kind::Place(0), b);
    // Debajo del último lugar visible (todavía dentro de la sección).
    let n = k.state.config.places.len();
    let last = sb.rows.iter().rposition(|r| matches!(r.kind, Kind::Place(_))).expect("hay lugares");
    let r_last = sb.row_rect(last, b);
    let to = Point::new(from.x, r_last.bottom() - 1.0);
    assert!(n > 2);
    let mut cx = k.cx();
    sb.event(&down(from.x, from.y, 1), b, &mut cx);
    sb.event(&moved(to.x, to.y, 2), b, &mut cx);
    let r = sb.event(&up(to.x, to.y, 3), b, &mut cx);
    let (id, args) = one(&r);
    assert_eq!((id, args.int("place"), args.int("before")), ("sidebar.move_place", Some(0), None));
}

#[test]
fn mover_un_lugar_por_api() {
    let mut k = kit();
    let (mut sb, _) = armar(&mut k);
    sb.move_place(3, Some(0));
    assert_eq!(&sb.place_order()[..4], &[3, 0, 1, 2]);
    sb.move_place(3, None);
    assert_eq!(*sb.place_order().last().unwrap(), 3);
}

#[test]
fn hit_y_argumentos_de_destino() {
    let mut k = kit();
    let (sb, b) = armar(&mut k);
    let p = center(&sb, Kind::Place(3), b);
    assert_eq!(sb.hit(p, b), Some(HitTarget::Sidebar));
    assert_eq!(sb.hit_args(p, b).int("place"), Some(3));
    let p = center(&sb, Kind::Device(DeviceId(2)), b);
    assert_eq!(sb.hit(p, b), Some(HitTarget::Sidebar));
    assert_eq!(sb.hit_args(p, b).device(), Some(DeviceId(2)));
    // Los títulos, "Conectar" y el botón no son zona de keymap.
    assert_eq!(sb.hit(center(&sb, Kind::Header(SidebarSection::Devices), b), b), None);
    assert_eq!(sb.hit(center(&sb, Kind::Connect, b), b), None);
    let br = sb.button_rect(row_of(&sb, Kind::Device(DeviceId(2))), b).unwrap();
    assert_eq!(sb.hit(Point::new(br.x + 3.0, br.y + 3.0), b), None);
    assert_eq!(sb.hit(Point::new(-5.0, -5.0), b), None);
}

#[test]
fn el_clic_se_cancela_si_se_suelta_en_otra_fila() {
    let mut k = kit();
    let (mut sb, b) = armar(&mut k);
    let a = center(&sb, Kind::Place(0), b);
    let z = center(&sb, Kind::Device(DeviceId(2)), b);
    let mut cx = k.cx();
    sb.event(&down(a.x, a.y, 1), b, &mut cx);
    // Pasa de lejos sin arrastrar un lugar... (sí arrastra: de un lugar a otra zona reordena)
    let r = sb.event(&up(z.x, z.y, 3), b, &mut cx);
    assert!(r.actions.is_empty());
}

#[test]
fn otros_botones_no_pasan_por_el_widget() {
    let mut k = kit();
    let (mut sb, b) = armar(&mut k);
    let p = center(&sb, Kind::Place(0), b);
    let mut cx = k.cx();
    for kind in [PointerKind::Down(Button::Middle), PointerKind::Up(Button::Middle), PointerKind::Down(Button::Right)] {
        let r = sb.event(&ptr(kind, p.x, p.y, 5), b, &mut cx);
        assert!(r.actions.is_empty() && !r.consumed);
    }
}

#[test]
fn el_hover_daña_solo_las_filas() {
    let mut k = kit();
    let (mut sb, b) = armar(&mut k);
    let p = center(&sb, Kind::Place(0), b);
    let mut cx = k.cx();
    let r = sb.event(&moved(p.x, p.y, 1), b, &mut cx);
    let d = r.damage.expect("el hover daña la fila");
    assert!(d.h < 40.0 && d.w <= b.w);
    // Quieto dentro de la misma fila: nada.
    assert_eq!(sb.event(&moved(p.x + 3.0, p.y, 2), b, &mut cx).damage, None);
}

#[test]
fn tamanos_legibles() {
    assert_eq!(human_size(120), "120 B");
    assert_eq!(human_size(850_000), "850 kB");
    assert_eq!(human_size(1_500_000_000), "1,5 GB");
    assert_eq!(human_size(180_400_000_000), "180 GB");
}

#[test]
fn el_lugar_actual_se_reconoce() {
    assert!(place_is_here("trash:", &Location::Trash));
    assert!(!place_is_here("trash:", &Location::local("/tmp")));
    assert!(place_is_here("/tmp", &Location::local("/tmp")));
    assert!(!place_is_here("/tmp", &Location::local("/tmp/x")));
}

#[test]
fn snapshot_oscuro() {
    let mut k = kit();
    // Los iconos del sistema (solo lectura) para que la captura se vea de verdad.
    k.icons = Icons::new("");
    // Un disco casi lleno, para ver la barra en rojo, y uno cifrado sin montar.
    let mut lleno = dev(4, "Respaldo", DeviceKind::Disk);
    lleno.mount = Some(PathBuf::from("/run/media/prueba/respaldo"));
    lleno.can_unmount = true;
    lleno.can_eject = true;
    lleno.size = Some(2_000_000_000_000);
    lleno.free = Some(120_000_000_000);
    let mut cifrado = dev(5, "Disco cifrado", DeviceKind::Disk);
    cifrado.encrypted = true;
    cifrado.locked = true;
    k.state.devices.push(lleno);
    k.state.devices.push(cifrado);
    // Una carpeta de lugar actual, para ver el resaltado.
    k.state.windows[0].pane_mut().location = Location::local(nido_core::config::expand_home("~/Descargas"));
    let (mut sb, b) = armar(&mut k);
    sb.trash_flag().store(true, Ordering::Relaxed);
    // Con el puntero sobre el botón del disco.
    let i = row_of(&sb, Kind::Device(DeviceId(1)));
    let br = sb.button_rect(i, b).unwrap();
    {
        let mut cx = k.cx();
        sb.event(&moved(br.x + 4.0, br.y + 4.0, 1), b, &mut cx);
    }
    let h = b.h + 8.0;
    let mut c = canvas(&k, W, h, 1.0);
    c.fill_rect(Rect::new(0.0, 0.0, W, h), k.theme.colors.surface);
    {
        let mut cx = k.cx();
        sb.paint(&mut c, b, &mut cx);
    }
    c.finish();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/shots/ola-3");
    std::fs::create_dir_all(&dir).expect("crear docs/shots/ola-3");
    c.save_png(&dir.join("W3-2-barra-lateral-oscuro.png")).expect("guardar el PNG");
    // Algo se pintó: no todo es del color del fondo.
    let surf = k.theme.colors.surface;
    let px = c.pixels();
    let distinct = px.chunks(4).filter(|p| (p[0], p[1], p[2]) != (surf.r, surf.g, surf.b)).count();
    assert!(distinct > 2000, "se pintaron {distinct} píxeles distintos del fondo");
}

#[test]
fn snapshot_arrastrando() {
    let mut k = kit();
    k.icons = Icons::new("");
    let (mut sb, b) = armar(&mut k);
    let from = center(&sb, Kind::Place(0), b);
    let to = center(&sb, Kind::Place(3), b);
    {
        let mut cx = k.cx();
        sb.event(&down(from.x, from.y, 1), b, &mut cx);
        sb.event(&moved(to.x, to.y, 2), b, &mut cx);
    }
    let mut c = canvas(&k, W, b.h + 8.0, 1.0);
    c.fill_rect(Rect::new(0.0, 0.0, W, b.h + 8.0), k.theme.colors.surface);
    {
        let mut cx = k.cx();
        sb.paint(&mut c, b, &mut cx);
    }
    c.finish();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/shots/ola-3");
    std::fs::create_dir_all(&dir).expect("crear docs/shots/ola-3");
    c.save_png(&dir.join("W3-2-barra-lateral-arrastre.png")).expect("guardar el PNG");
}
