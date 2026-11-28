//! Tests de integración: un `dbus-daemon` privado, el `Server` de nido-portal y `gdbus` como
//! cliente (una implementación de D-Bus independiente de la nuestra, la de GLib, que es la que
//! usan xdg-desktop-portal, Firefox y GTK).

mod common;

use common::bus::{Kid, PrivateBus};
use nido_core::state::{PickMode, PickResult};
use nido_portal::{Request, Server};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

const ESPERA: Duration = Duration::from_secs(10);

fn servidor(bus: &PrivateBus) -> (Server, Receiver<Request>) {
    let (tx, rx) = channel();
    let s = Server::start_on(&bus.address, move |r| {
        let _ = tx.send(r);
    })
    .expect("arrancar el servidor");
    (s, rx)
}

/// `b'texto'` → `[byte 0x74, …, 0x00]`. El `gdbus` de GLib (2.8x) manda basura cuando un
/// bytestring `b'…'` va dentro de una variante (lo vimos con `dbus-monitor`), así que los tests
/// escriben `b'…'` por legibilidad y aquí se pasan a arreglos explícitos, con el NUL final que
/// manda xdg-desktop-portal.
fn bytestrings(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find("b'") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        let end = after.find('\'').expect("b'…' sin cerrar");
        let bytes: Vec<String> = after[..end].bytes().chain([0]).map(|b| format!("0x{b:02x}")).collect();
        out.push_str(&format!("[byte {}]", bytes.join(", ")));
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// `gdbus call` a un método del FileChooser, sin esperar.
fn llamar(bus: &PrivateBus, metodo: &str, handle: &str, titulo: &str, opciones: &str) -> Kid {
    let opciones = bytestrings(opciones);
    let opciones = opciones.as_str();
    let c = bus
        .gdbus()
        .args(["call", "--session", "--timeout", "30", "--dest", nido_portal::PORTAL_BUS_NAME])
        .args(["--object-path", nido_portal::PORTAL_PATH])
        .arg("--method")
        .arg(format!("org.freedesktop.impl.portal.FileChooser.{metodo}"))
        .args([handle, "org.ejemplo.App", "wayland:abc123", titulo, opciones])
        .spawn()
        .expect("lanzar gdbus");
    Kid(Some(c))
}

fn pick(rx: &Receiver<Request>) -> (nido_core::state::Pick, Option<PathBuf>, Option<String>, nido_portal::Reply) {
    match rx.recv_timeout(ESPERA).expect("no llegó el pedido") {
        Request::Pick { pick, folder, parent_window, reply } => (pick, folder, parent_window, reply),
        otro => panic!("se esperaba Pick, llegó {otro:?}"),
    }
}

#[test]
fn open_file_con_todas_las_opciones() {
    let bus = PrivateBus::new();
    let (_s, rx) = servidor(&bus);
    let kid = llamar(
        &bus,
        "OpenFile",
        "/org/freedesktop/portal/desktop/request/1_7/t1",
        "Subir foto",
        "{'accept_label': <'_Subir'>, 'modal': <true>, 'multiple': <true>, \
          'filters': <[('Imágenes', [(uint32 0, '*.png'), (uint32 1, 'image/jpeg')]), ('Todo', [(uint32 0, '*')])]>, \
          'current_filter': <('Todo', [(uint32 0, '*')])>, \
          'choices': <[('enc', 'Codificación', [('utf8', 'UTF-8'), ('latin1', 'Latin-1')], 'utf8'), ('ro', 'Solo lectura', @a(ss) [], 'false')]>, \
          'current_folder': <b'/tmp/carpeta con espacio'>}",
    );
    let (p, folder, parent, reply) = pick(&rx);
    assert_eq!(p.mode, PickMode::Open);
    assert!(p.multiple);
    assert_eq!(p.title, "Subir foto");
    assert_eq!(p.accept, "Subir");
    assert_eq!(
        p.filters,
        vec![
            ("Imágenes".to_string(), vec!["*.png".to_string(), "image/jpeg".to_string()]),
            ("Todo".to_string(), vec!["*".to_string()]),
        ]
    );
    assert_eq!(p.current_filter, 1);
    assert_eq!(folder, Some(PathBuf::from("/tmp/carpeta con espacio")));
    assert_eq!(parent.as_deref(), Some("wayland:abc123"));
    assert_eq!(reply.app_id(), "org.ejemplo.App");
    assert_eq!(reply.handle(), "/org/freedesktop/portal/desktop/request/1_7/t1");
    let ch = reply.choices();
    assert_eq!(ch.len(), 2);
    assert_eq!(ch[0].id, "enc");
    assert_eq!(ch[0].label, "Codificación");
    assert_eq!(ch[0].options, vec![("utf8".into(), "UTF-8".into()), ("latin1".into(), "Latin-1".into())]);
    assert_eq!(ch[0].default, "utf8");
    assert!(ch[1].options.is_empty());
    assert_eq!(ch[1].default, "false");
    assert!(!reply.is_closed());

    reply.send_with_choices(
        PickResult::Accepted { paths: vec!["/tmp/a b.png".into(), "/tmp/ñandú.jpg".into()], filter: 0 },
        vec![("enc".into(), "latin1".into()), ("ro".into(), "true".into())],
    );
    let (ok, out, err) = kid.output();
    assert!(ok, "{err}");
    println!("{out}");
    assert!(out.starts_with("(uint32 0,"), "{out}");
    assert!(out.contains("'uris': <['file:///tmp/a%20b.png', 'file:///tmp/%C3%B1and%C3%BA.jpg']>"), "{out}");
    assert!(out.contains("'choices': <[('enc', 'latin1'), ('ro', 'true')]>"), "{out}");
    assert!(out.contains("'current_filter': <('Imágenes', [(uint32 0, '*.png'), (1, 'image/jpeg')])>"), "{out}");
    assert!(out.contains("'writable': <true>"), "{out}");
}

#[test]
fn open_file_carpeta_y_cancelar() {
    let bus = PrivateBus::new();
    let (_s, rx) = servidor(&bus);
    let kid = llamar(&bus, "OpenFile", "/org/freedesktop/portal/desktop/request/1_7/t2", "", "{'directory': <true>}");
    let (p, folder, _, reply) = pick(&rx);
    assert_eq!(p.mode, PickMode::Dir);
    assert!(!p.multiple);
    assert_eq!(p.accept, "Seleccionar");
    assert_eq!(p.title, "Elegir carpeta");
    assert!(p.filters.is_empty());
    assert_eq!(folder, None);
    reply.send(PickResult::Cancelled);
    let (ok, out, err) = kid.output();
    assert!(ok, "{err}");
    assert_eq!(out.trim(), "(uint32 1, @a{sv} {})");
}

#[test]
fn soltar_el_reply_cancela() {
    let bus = PrivateBus::new();
    let (_s, rx) = servidor(&bus);
    let kid = llamar(&bus, "OpenFile", "/org/freedesktop/portal/desktop/request/1_7/t3", "x", "@a{sv} {}");
    let (_, _, _, reply) = pick(&rx);
    drop(reply);
    let (ok, out, err) = kid.output();
    assert!(ok, "{err}");
    assert!(out.starts_with("(uint32 1,"), "{out}");
}

#[test]
fn save_file_nombre_carpeta_y_filtro_suelto() {
    let bus = PrivateBus::new();
    let (_s, rx) = servidor(&bus);
    let kid = llamar(
        &bus,
        "SaveFile",
        "/org/freedesktop/portal/desktop/request/1_7/t4",
        "Guardar nota",
        "{'current_name': <'nueva nota.txt'>, 'current_folder': <b'/tmp/notas'>, \
          'current_filter': <('Texto', [(uint32 1, 'text/plain')])>}",
    );
    let (p, folder, _, reply) = pick(&rx);
    assert_eq!(p.mode, PickMode::Save);
    assert_eq!(p.name, "nueva nota.txt");
    assert_eq!(p.accept, "Guardar");
    assert_eq!(folder, Some(PathBuf::from("/tmp/notas")));
    // La lista estaba vacía: el filtro actual se aplica solo.
    assert_eq!(p.filters, vec![("Texto".to_string(), vec!["text/plain".to_string()])]);
    assert_eq!(p.current_filter, 0);
    reply.send(PickResult::Accepted { paths: vec!["/tmp/notas/nueva nota.txt".into()], filter: 0 });
    let (ok, out, err) = kid.output();
    assert!(ok, "{err}");
    assert!(out.starts_with("(uint32 0,"), "{out}");
    assert!(out.contains("'uris': <['file:///tmp/notas/nueva%20nota.txt']>"), "{out}");
    assert!(out.contains("'current_filter': <('Texto', [(uint32 1, 'text/plain')])>"), "{out}");
    assert!(!out.contains("writable"), "{out}");
}

#[test]
fn save_file_current_file_y_ruta_relativa() {
    let bus = PrivateBus::new();
    let (_s, rx) = servidor(&bus);
    let kid = llamar(
        &bus,
        "SaveFile",
        "/org/freedesktop/portal/desktop/request/1_7/t5",
        "",
        "{'current_name': <'ignorado'>, 'current_file': <b'/tmp/docs/informe.odt'>}",
    );
    let (p, folder, _, reply) = pick(&rx);
    assert_eq!(p.name, "informe.odt");
    assert_eq!(p.title, "Guardar archivo");
    assert_eq!(folder, Some(PathBuf::from("/tmp/docs")));
    // Una ruta relativa no dice dónde quedó el archivo: respuesta 2, sin URIs.
    reply.send(PickResult::Accepted { paths: vec!["informe.odt".into()], filter: 0 });
    let (ok, out, err) = kid.output();
    assert!(ok, "{err}");
    assert!(out.starts_with("(uint32 2,"), "{out}");
    assert!(!out.contains("uris"), "{out}");
}

#[test]
fn save_files_une_carpeta_y_nombres_seguros() {
    let bus = PrivateBus::new();
    let (_s, rx) = servidor(&bus);
    let kid = llamar(
        &bus,
        "SaveFiles",
        "/org/freedesktop/portal/desktop/request/1_7/t6",
        "Guardar adjuntos",
        "{'current_folder': <b'/tmp/descargas'>, 'files': <[b'foto 1.jpg', b'../../.bashrc']>, \
          'choices': <[('zip', 'Comprimir', @a(ss) [], 'false')]>}",
    );
    let (p, folder, _, reply) = pick(&rx);
    assert_eq!(p.mode, PickMode::Dir);
    assert_eq!(p.files, vec!["foto 1.jpg".to_string(), ".bashrc".to_string()]);
    assert_eq!(folder, Some(PathBuf::from("/tmp/descargas")));
    reply.send(PickResult::Accepted { paths: vec!["/tmp/elegida".into()], filter: 0 });
    let (ok, out, err) = kid.output();
    assert!(ok, "{err}");
    assert!(out.starts_with("(uint32 0,"), "{out}");
    assert!(out.contains("'uris': <['file:///tmp/elegida/foto%201.jpg', 'file:///tmp/elegida/.bashrc']>"), "{out}");
    // Sin respuesta explícita, cada choice vuelve con su valor por defecto.
    assert!(out.contains("'choices': <[('zip', 'false')]>"), "{out}");
    assert!(!out.contains("current_filter"), "{out}");
}

#[test]
fn dos_pedidos_a_la_vez() {
    let bus = PrivateBus::new();
    let (_s, rx) = servidor(&bus);
    let a = llamar(&bus, "OpenFile", "/org/freedesktop/portal/desktop/request/1_7/a", "A", "@a{sv} {}");
    let (pa, _, _, ra) = pick(&rx);
    let b = llamar(&bus, "OpenFile", "/org/freedesktop/portal/desktop/request/1_7/b", "B", "@a{sv} {}");
    let (pb, _, _, rb) = pick(&rx);
    assert_eq!((pa.title.as_str(), pb.title.as_str()), ("A", "B"));
    // Se responde en orden inverso: cada uno recibe lo suyo.
    rb.send(PickResult::Accepted { paths: vec!["/b".into()], filter: 0 });
    ra.send(PickResult::Accepted { paths: vec!["/a".into()], filter: 0 });
    let (_, oa, _) = a.output();
    let (_, ob, _) = b.output();
    assert!(oa.contains("'file:///a'"), "{oa}");
    assert!(ob.contains("'file:///b'"), "{ob}");
}

#[test]
fn close_de_otro_cliente_se_rechaza() {
    let bus = PrivateBus::new();
    let (_s, rx) = servidor(&bus);
    let handle = "/org/freedesktop/portal/desktop/request/1_7/t8";
    let kid = llamar(&bus, "OpenFile", handle, "x", "@a{sv} {}");
    let (_, _, _, reply) = pick(&rx);
    // gdbus es otra conexión, no la que pidió: no puede cerrar el diálogo ajeno.
    let close = bus
        .gdbus()
        .args(["call", "--session", "--dest", nido_portal::PORTAL_BUS_NAME, "--object-path", handle])
        .args(["--method", "org.freedesktop.impl.portal.Request.Close"])
        .output()
        .expect("gdbus Close");
    assert!(!close.status.success());
    assert!(String::from_utf8_lossy(&close.stderr).contains("AccessDenied"));
    assert!(!reply.is_closed());
    reply.send(PickResult::Cancelled);
    assert!(kid.output().1.starts_with("(uint32 1,"));
}

#[test]
fn file_manager1() {
    let bus = PrivateBus::new();
    let (_s, rx) = servidor(&bus);
    let fm = |metodo: &str, uris: &str| {
        let o = bus
            .gdbus()
            .args(["call", "--session", "--dest", nido_portal::FILE_MANAGER_BUS_NAME])
            .args(["--object-path", nido_portal::FILE_MANAGER_PATH, "--method"])
            .arg(format!("org.freedesktop.FileManager1.{metodo}"))
            .args([uris, "token-de-arranque"])
            .output()
            .expect("gdbus FileManager1");
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "()");
    };
    fm("ShowItems", "['file:///tmp/a%20b.txt', 'https://ejemplo.org/x', 'file:///tmp/%C3%B1']");
    match rx.recv_timeout(ESPERA).unwrap() {
        Request::ShowItems(p) => assert_eq!(p, vec![PathBuf::from("/tmp/a b.txt"), PathBuf::from("/tmp/ñ")]),
        otro => panic!("{otro:?}"),
    }
    fm("ShowFolders", "['file:///tmp', 'file://localhost/home']");
    match rx.recv_timeout(ESPERA).unwrap() {
        Request::ShowFolders(p) => assert_eq!(p, vec![PathBuf::from("/tmp"), PathBuf::from("/home")]),
        otro => panic!("{otro:?}"),
    }
    fm("ShowItemProperties", "['file:///etc/hosts']");
    match rx.recv_timeout(ESPERA).unwrap() {
        Request::ShowProperties(p) => assert_eq!(p, vec![PathBuf::from("/etc/hosts")]),
        otro => panic!("{otro:?}"),
    }
    // Nada local: se responde pero no se molesta a la UI.
    fm("ShowItems", "['smb://servidor/x']");
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
}

#[test]
fn introspeccion_y_errores() {
    let bus = PrivateBus::new();
    let (_s, _rx) = servidor(&bus);
    let intro = |path: &str| {
        let o = bus
            .gdbus()
            .args(["introspect", "--session", "--dest", nido_portal::PORTAL_BUS_NAME, "--object-path", path])
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    let x = intro(nido_portal::PORTAL_PATH);
    assert!(x.contains("org.freedesktop.impl.portal.FileChooser"), "{x}");
    assert!(x.contains("SaveFiles("), "{x}");
    assert!(intro("/org/freedesktop").contains("node FileManager1"));
    let o = bus
        .gdbus()
        .args(["call", "--session", "--dest", nido_portal::PORTAL_BUS_NAME, "--object-path", nido_portal::PORTAL_PATH])
        .args(["--method", "org.freedesktop.impl.portal.FileChooser.OpenFile", "/x"])
        .output()
        .unwrap();
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("InvalidArgs"));
}

#[test]
fn segundo_servidor_no_arranca_y_soltar_cierra() {
    let bus = PrivateBus::new();
    let (s, rx) = servidor(&bus);
    assert_eq!(s.names(), [nido_portal::PORTAL_BUS_NAME, nido_portal::FILE_MANAGER_BUS_NAME]);
    assert!(s.unique_name().starts_with(':'));
    assert!(Server::start_on(&bus.address, |_| {}).is_err());

    let kid = llamar(&bus, "OpenFile", "/org/freedesktop/portal/desktop/request/1_7/t9", "x", "@a{sv} {}");
    let (_, _, _, reply) = pick(&rx);
    let (tx, cerrado) = channel();
    reply.on_close(move || {
        let _ = tx.send(());
    });
    drop(s);
    cerrado.recv_timeout(ESPERA).expect("on_close al soltar el servidor");
    assert!(reply.is_closed());
    reply.send(PickResult::Cancelled); // no hace nada ni se cae
    drop(kid);
}

#[test]
fn bus_inexistente() {
    let dir = std::env::temp_dir().join(format!("nido-portal-nada-{}", std::process::id()));
    let r = Server::start_on(&format!("unix:path={}/no-existe", dir.display()), |_| {});
    assert!(r.is_err());
}
