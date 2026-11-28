//! Tests con el cliente D-Bus propio: lo que `gdbus` no puede hacer, como mandar `OpenFile` y
//! `Request.Close` desde la misma conexión (igual que xdg-desktop-portal).

#[path = "../tests/common/bus.rs"]
mod bus;

use super::*;
use bus::PrivateBus;
use nido_core::state::PickResult;
use std::io::BufReader;
use std::os::unix::net::UnixStream;
use std::sync::mpsc::channel;
use std::time::Duration;

const ESPERA: Duration = Duration::from_secs(10);

fn cliente(bus: &PrivateBus) -> (Conn, BufReader<UnixStream>) {
    let (c, r) = Conn::connect(&bus.address, &mut vec![]).expect("cliente");
    r.get_ref().set_read_timeout(Some(ESPERA)).unwrap();
    (c, r)
}

fn open_file(handle: &str) -> Message {
    Message::call(
        PORTAL_BUS_NAME,
        PORTAL_PATH,
        FILE_CHOOSER_IFACE,
        "OpenFile",
        vec![
            Value::Path(handle.into()),
            Value::Str("org.ejemplo.App".into()),
            Value::Str(String::new()),
            Value::Str("t".into()),
            Value::dict(vec![("multiple".into(), Value::Bool(true))]),
        ],
    )
}

/// Lee hasta la respuesta a `serial`.
fn respuesta(r: &mut BufReader<UnixStream>, serial: u32) -> Message {
    loop {
        let m = Message::read_from(r).expect("leer respuesta");
        if m.reply_serial == Some(serial) {
            return m;
        }
    }
}

#[test]
fn close_del_mismo_cliente_responde_2_y_avisa() {
    let bus = PrivateBus::new();
    let (tx, rx) = channel();
    let _s = Server::start_on(&bus.address, move |r| {
        let _ = tx.send(r);
    })
    .unwrap();
    let (c, mut r) = cliente(&bus);
    let handle = "/org/freedesktop/portal/desktop/request/1_9/cerrar";
    let s_open = c.send(&open_file(handle)).unwrap();
    let Ok(Request::Pick { pick, parent_window, reply, .. }) = rx.recv_timeout(ESPERA) else { panic!() };
    assert!(pick.multiple);
    assert_eq!(parent_window, None);
    let (ctx, cerrado) = channel();
    reply.on_close(move || {
        let _ = ctx.send(());
    });

    // Mientras está abierto, el objeto Request existe.
    let s_intro = c.send(&Message::call(PORTAL_BUS_NAME, handle, INTROSPECTABLE, "Introspect", vec![])).unwrap();
    let intro = respuesta(&mut r, s_intro);
    assert!(intro.body[0].as_str().unwrap().contains(REQUEST_IFACE));

    let s_close = c.send(&Message::call(PORTAL_BUS_NAME, handle, REQUEST_IFACE, "Close", vec![])).unwrap();
    let mut vistas = (None, None);
    while vistas.0.is_none() || vistas.1.is_none() {
        let m = Message::read_from(&mut r).unwrap();
        if m.reply_serial == Some(s_open) {
            vistas.0 = Some(m);
        } else if m.reply_serial == Some(s_close) {
            vistas.1 = Some(m);
        }
    }
    let open = vistas.0.unwrap();
    assert_eq!(open.kind, dbus::METHOD_RETURN);
    assert_eq!(open.body[0], Value::U32(RESPONSE_OTHER));
    assert_eq!(vistas.1.unwrap().kind, dbus::METHOD_RETURN);
    cerrado.recv_timeout(ESPERA).expect("on_close");
    assert!(reply.is_closed());
    // Ya cerrado: on_close llama enseguida y send no hace nada.
    let (t2, r2) = channel();
    reply.on_close(move || {
        let _ = t2.send(());
    });
    assert!(r2.try_recv().is_ok());
    reply.send(PickResult::Accepted { paths: vec!["/x".into()], filter: 0 });

    // El objeto ya no existe: un segundo Close da error.
    let s2 = c.send(&Message::call(PORTAL_BUS_NAME, handle, REQUEST_IFACE, "Close", vec![])).unwrap();
    let e = respuesta(&mut r, s2);
    assert_eq!(e.kind, dbus::ERROR);
    assert_eq!(e.error_name.as_deref(), Some("org.freedesktop.DBus.Error.UnknownObject"));
}

#[test]
fn mismo_handle_dos_veces_es_error() {
    let bus = PrivateBus::new();
    let (tx, rx) = channel();
    let _s = Server::start_on(&bus.address, move |r| {
        let _ = tx.send(r);
    })
    .unwrap();
    let (c, mut r) = cliente(&bus);
    let h = "/org/freedesktop/portal/desktop/request/1_9/dup";
    let s1 = c.send(&open_file(h)).unwrap();
    let Ok(Request::Pick { reply, .. }) = rx.recv_timeout(ESPERA) else { panic!() };
    let s2 = c.send(&open_file(h)).unwrap();
    let e = respuesta(&mut r, s2);
    assert_eq!(e.kind, dbus::ERROR);
    // El primero sigue vivo y responde normal.
    reply.send(PickResult::Accepted { paths: vec!["/tmp/x".into()], filter: 0 });
    let ok = respuesta(&mut r, s1);
    assert_eq!(ok.body[0], Value::U32(RESPONSE_OK));
    let uris: Vec<_> = ok.body[1].dict_entries().into_iter().filter(|(k, _)| *k == "uris").collect();
    assert_eq!(uris[0].1.items().unwrap()[0].as_str(), Some("file:///tmp/x"));
}

#[test]
fn panico_en_on_request_no_deja_sordo_al_servidor() {
    let bus = PrivateBus::new();
    let (tx, rx) = channel();
    let primero = std::sync::atomic::AtomicBool::new(true);
    let _s = Server::start_on(&bus.address, move |r| {
        if primero.swap(false, Ordering::Relaxed) {
            panic!("a propósito");
        }
        let _ = tx.send(r);
    })
    .unwrap();
    let (c, mut r) = cliente(&bus);
    // El Reply del primero se suelta en el pánico: responde 1.
    let s1 = c.send(&open_file("/org/freedesktop/portal/desktop/request/1_9/p1")).unwrap();
    assert_eq!(respuesta(&mut r, s1).body[0], Value::U32(RESPONSE_CANCELLED));
    let _s2 = c.send(&open_file("/org/freedesktop/portal/desktop/request/1_9/p2")).unwrap();
    assert!(matches!(rx.recv_timeout(ESPERA), Ok(Request::Pick { .. })));
}

#[test]
fn si_quien_pidio_se_va_el_dialogo_se_cierra() {
    let bus = PrivateBus::new();
    let (tx, rx) = channel();
    let _s = Server::start_on(&bus.address, move |r| {
        let _ = tx.send(r);
    })
    .unwrap();
    let (c, r) = cliente(&bus);
    c.send(&open_file("/org/freedesktop/portal/desktop/request/1_9/huerfano")).unwrap();
    let Ok(Request::Pick { reply, .. }) = rx.recv_timeout(ESPERA) else { panic!() };
    let (ctx, cerrado) = channel();
    reply.on_close(move || {
        let _ = ctx.send(());
    });
    assert!(!reply.is_closed());
    // xdg-desktop-portal se cae: nadie va a mandar Close.
    c.shutdown();
    drop(r);
    cerrado.recv_timeout(ESPERA).expect("on_close al irse quien pidió");
    assert!(reply.is_closed());
}
