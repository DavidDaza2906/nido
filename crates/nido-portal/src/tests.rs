//! Tests con un cliente `zbus` propio: lo que `gdbus` no puede hacer, como mandar `OpenFile` y
//! `Request.Close` desde la misma conexión (igual que xdg-desktop-portal).

#[path = "../tests/common/bus.rs"]
mod bus;

use super::*;
use bus::PrivateBus;
use nido_core::state::PickResult;
use std::sync::mpsc::channel;
use std::time::Duration;
use zbus::message::Type as MsgType;
use zbus::wire::Variant;
use zbus::{Message, block_on};

const ESPERA: Duration = Duration::from_secs(10);

/// Si un test se cuelga esperando al bus, aborta en vez de quedarse para siempre.
struct Perro(Arc<AtomicBool>);

impl Perro {
    fn nuevo() -> Perro {
        let fin = Arc::new(AtomicBool::new(false));
        let f = fin.clone();
        std::thread::spawn(move || {
            for _ in 0..90 {
                std::thread::sleep(Duration::from_secs(1));
                if f.load(Ordering::Relaxed) {
                    return;
                }
            }
            eprintln!("test colgado: se aborta");
            std::process::abort();
        });
        Perro(fin)
    }
}

impl Drop for Perro {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Un cliente: la conexión y el flujo de todo lo que le llega.
struct Cliente {
    conn: Connection,
    flujo: MessageStream,
}

fn cliente(bus: &PrivateBus) -> Cliente {
    let conn = block_on(async { Builder::address(bus.address.as_str()).build().await }).expect("cliente");
    let flujo = MessageStream::from(&conn);
    Cliente { conn, flujo }
}

impl Cliente {
    /// Manda una llamada sin esperar; devuelve su serial.
    fn enviar(
        &self,
        path: &str,
        iface: &str,
        member: &str,
        body: &(impl zbus::export::serde::Serialize + zbus::wire::Type),
    ) -> u32 {
        let m = Message::method_call(path, member)
            .destination(PORTAL_BUS_NAME)
            .interface(iface)
            .build(body)
            .expect("armar mensaje");
        let serial = m.primary_header().serial_num().get();
        block_on(self.conn.send(&m)).expect("enviar");
        serial
    }

    fn open_file(&self, handle: &str) -> u32 {
        let mut o = portal::Options::new();
        o.insert("multiple".into(), OwnedVariant::try_from(Variant::Bool(true)).unwrap());
        let h = ObjectPath::try_from(handle).unwrap();
        self.enviar(PORTAL_PATH, FILE_CHOOSER_IFACE, "OpenFile", &(h, "org.ejemplo.App", "", "t", o))
    }

    /// El siguiente mensaje que llegue.
    fn siguiente(&mut self) -> Message {
        block_on(next(&mut self.flujo)).expect("el bus se cerró").expect("leer mensaje")
    }

    /// Lee hasta la respuesta (retorno o error) a `serial`.
    fn respuesta(&mut self, serial: u32) -> Message {
        loop {
            let m = self.siguiente();
            if m.header().reply_serial().map(|n| n.get()) == Some(serial) {
                return m;
            }
        }
    }
}

use zbus::wire::OwnedVariant;

fn es_error(m: &Message, nombre: &str) -> bool {
    m.header().message_type() == MsgType::Error && m.header().error_name().map(|n| n.as_str()) == Some(nombre)
}

fn codigo(m: &Message) -> (u32, portal::Options) {
    assert_eq!(m.header().message_type(), MsgType::MethodReturn, "{m:?}");
    m.body().deserialize::<(u32, portal::Options)>().expect("cuerpo (u, a{sv})")
}

#[test]
fn close_del_mismo_cliente_responde_2_y_avisa() {
    let _p = Perro::nuevo();
    let bus = PrivateBus::new();
    let (tx, rx) = channel();
    let _s = Server::start_on(&bus.address, move |r| {
        let _ = tx.send(r);
    })
    .unwrap();
    let mut c = cliente(&bus);
    let handle = "/org/freedesktop/portal/desktop/request/1_9/cerrar";
    let s_open = c.open_file(handle);
    let Ok(Request::Pick { pick, parent_window, reply, .. }) = rx.recv_timeout(ESPERA) else { panic!() };
    assert!(pick.multiple);
    assert_eq!(parent_window, None);
    let (ctx, cerrado) = channel();
    reply.on_close(move || {
        let _ = ctx.send(());
    });

    // Mientras está abierto, el objeto Request existe.
    let s_intro = c.enviar(handle, "org.freedesktop.DBus.Introspectable", "Introspect", &());
    let intro = c.respuesta(s_intro);
    let xml: String = intro.body().deserialize().unwrap();
    assert!(xml.contains(REQUEST_IFACE), "{xml}");

    let s_close = c.enviar(handle, REQUEST_IFACE, "Close", &());
    let mut vistas = (None, None);
    while vistas.0.is_none() || vistas.1.is_none() {
        let m = c.siguiente();
        match m.header().reply_serial().map(|n| n.get()) {
            Some(n) if n == s_open => vistas.0 = Some(m),
            Some(n) if n == s_close => vistas.1 = Some(m),
            _ => {}
        }
    }
    assert_eq!(codigo(&vistas.0.unwrap()).0, RESPONSE_OTHER);
    assert_eq!(vistas.1.unwrap().header().message_type(), MsgType::MethodReturn);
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
    let s2 = c.enviar(handle, REQUEST_IFACE, "Close", &());
    let e = c.respuesta(s2);
    assert!(es_error(&e, "org.freedesktop.DBus.Error.UnknownObject"), "{e:?}");
}

#[test]
fn mismo_handle_dos_veces_es_error() {
    let _p = Perro::nuevo();
    let bus = PrivateBus::new();
    let (tx, rx) = channel();
    let _s = Server::start_on(&bus.address, move |r| {
        let _ = tx.send(r);
    })
    .unwrap();
    let mut c = cliente(&bus);
    let h = "/org/freedesktop/portal/desktop/request/1_9/dup";
    let s1 = c.open_file(h);
    let Ok(Request::Pick { reply, .. }) = rx.recv_timeout(ESPERA) else { panic!() };
    let s2 = c.open_file(h);
    let e = c.respuesta(s2);
    assert_eq!(e.header().message_type(), MsgType::Error);
    // El primero sigue vivo y responde normal.
    reply.send(PickResult::Accepted { paths: vec!["/tmp/x".into()], filter: 0 });
    let (code, res) = codigo(&c.respuesta(s1));
    assert_eq!(code, RESPONSE_OK);
    let uris: Vec<String> = Vec::try_from(res.get("uris").expect("uris").try_clone().unwrap()).expect("uris");
    assert_eq!(uris, vec!["file:///tmp/x".to_string()]);
}

#[test]
fn panico_en_on_request_no_deja_sordo_al_servidor() {
    let _p = Perro::nuevo();
    let bus = PrivateBus::new();
    let (tx, rx) = channel();
    let primero = AtomicBool::new(true);
    let _s = Server::start_on(&bus.address, move |r| {
        if primero.swap(false, Ordering::Relaxed) {
            panic!("a propósito");
        }
        let _ = tx.send(r);
    })
    .unwrap();
    let mut c = cliente(&bus);
    // El Reply del primero se suelta en el pánico: responde 1.
    let s1 = c.open_file("/org/freedesktop/portal/desktop/request/1_9/p1");
    assert_eq!(codigo(&c.respuesta(s1)).0, RESPONSE_CANCELLED);
    let _s2 = c.open_file("/org/freedesktop/portal/desktop/request/1_9/p2");
    assert!(matches!(rx.recv_timeout(ESPERA), Ok(Request::Pick { .. })));
}

#[test]
fn si_quien_pidio_se_va_el_dialogo_se_cierra() {
    let _p = Perro::nuevo();
    let bus = PrivateBus::new();
    let (tx, rx) = channel();
    let _s = Server::start_on(&bus.address, move |r| {
        let _ = tx.send(r);
    })
    .unwrap();
    let c = cliente(&bus);
    c.open_file("/org/freedesktop/portal/desktop/request/1_9/huerfano");
    let Ok(Request::Pick { reply, .. }) = rx.recv_timeout(ESPERA) else { panic!() };
    let (ctx, cerrado) = channel();
    reply.on_close(move || {
        let _ = ctx.send(());
    });
    assert!(!reply.is_closed());
    // xdg-desktop-portal se cae: nadie va a mandar Close.
    let _ = block_on(c.conn.clone().close());
    drop(c);
    cerrado.recv_timeout(ESPERA).expect("on_close al irse quien pidió");
    assert!(reply.is_closed());
}

#[test]
fn soltar_el_servidor_cierra_los_dialogos() {
    let _p = Perro::nuevo();
    let bus = PrivateBus::new();
    let (tx, rx) = channel();
    let s = Server::start_on(&bus.address, move |r| {
        let _ = tx.send(r);
    })
    .unwrap();
    let c = cliente(&bus);
    c.open_file("/org/freedesktop/portal/desktop/request/1_9/sinbus");
    let Ok(Request::Pick { reply, .. }) = rx.recv_timeout(ESPERA) else { panic!() };
    let (ctx, cerrado) = channel();
    reply.on_close(move || {
        let _ = ctx.send(());
    });
    // Soltar el servidor cierra la conexión: lo pendiente se cierra y el hilo termina.
    drop(s);
    cerrado.recv_timeout(ESPERA).expect("on_close al cerrar el servidor");
    assert!(reply.is_closed());
    drop(c);
}

#[test]
fn si_el_bus_se_cae_los_dialogos_se_cierran() {
    let _p = Perro::nuevo();
    let mut bus = PrivateBus::new();
    let (tx, rx) = channel();
    let s = Server::start_on(&bus.address, move |r| {
        let _ = tx.send(r);
    })
    .unwrap();
    let c = cliente(&bus);
    c.open_file("/org/freedesktop/portal/desktop/request/1_9/muerto");
    let Ok(Request::Pick { reply, .. }) = rx.recv_timeout(ESPERA) else { panic!() };
    let (ctx, cerrado) = channel();
    reply.on_close(move || {
        let _ = ctx.send(());
    });
    assert!(!reply.is_closed());
    // El dbus-daemon muere con el diálogo abierto: nadie va a mandar Close ni NameOwnerChanged.
    bus.matar();
    cerrado.recv_timeout(ESPERA).expect("on_close al caerse el bus");
    assert!(reply.is_closed());
    // Soltar el servidor con el bus ya muerto no se cuelga.
    drop(s);
    drop(c);
}

#[test]
fn otro_cliente_no_cierra_ni_responde_ni_roba_el_pedido() {
    let _p = Perro::nuevo();
    let bus = PrivateBus::new();
    let (tx, rx) = channel();
    let _s = Server::start_on(&bus.address, move |r| {
        let _ = tx.send(r);
    })
    .unwrap();
    let mut a = cliente(&bus);
    let mut b = cliente(&bus);
    let h = "/org/freedesktop/portal/desktop/request/1_9/ajeno";
    let s_open = a.open_file(h);
    let Ok(Request::Pick { reply, .. }) = rx.recv_timeout(ESPERA) else { panic!() };
    // B intenta cerrarlo: acceso denegado, y el pedido sigue abierto.
    let s_close = b.enviar(h, REQUEST_IFACE, "Close", &());
    let e = b.respuesta(s_close);
    assert!(es_error(&e, "org.freedesktop.DBus.Error.AccessDenied"), "{e:?}");
    assert!(!reply.is_closed());
    // B pide con el mismo handle (para quedarse con la respuesta): error, sin pedido nuevo.
    let s_dup = b.open_file(h);
    assert_eq!(b.respuesta(s_dup).header().message_type(), MsgType::Error);
    assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
    // La respuesta le llega a A, y solo a A.
    reply.send(PickResult::Accepted { paths: vec!["/tmp/elegido".into()], filter: 0 });
    let (code, res) = codigo(&a.respuesta(s_open));
    assert_eq!(code, RESPONSE_OK);
    let uris: Vec<String> = Vec::try_from(res.get("uris").expect("uris").try_clone().unwrap()).expect("uris");
    assert_eq!(uris, vec!["file:///tmp/elegido".to_string()]);
    // B no recibe nada más que sus propias respuestas: una llamada cualquiera y su retorno es lo
    // siguiente que ve.
    let s_ping = b.enviar(PORTAL_PATH, "org.freedesktop.DBus.Peer", "Ping", &());
    let m = b.siguiente();
    assert_eq!(m.header().reply_serial().map(|n| n.get()), Some(s_ping), "{m:?}");
}

#[test]
fn limitador_deja_la_rafaga_legitima_y_frena_la_inundacion() {
    let t0 = std::time::Instant::now();
    let mut l = Limitador::default();
    let r = |n: usize| vec![PathBuf::from(format!("/tmp/c{n}"))];
    // Un SUPER+E y un xdg-open pasan al instante.
    assert!(l.admite(t0, "ShowFolders", &r(0)));
    assert!(l.admite(t0, "ShowItems", &r(1)));
    // El mismo pedido repetido enseguida se junta con el anterior.
    assert!(!l.admite(t0, "ShowFolders", &r(0)));
    // 300 pedidos distintos en el mismo instante: solo pasa lo que queda de la ráfaga.
    let pasan = (2..302).filter(|&n| l.admite(t0, "ShowFolders", &r(n))).count();
    assert_eq!(pasan, 2);
    // Con el tiempo se recupera, a razón de uno por segundo.
    let t1 = t0 + Duration::from_secs(3);
    let pasan = (400..410).filter(|&n| l.admite(t1, "ShowFolders", &r(n))).count();
    assert_eq!(pasan, 3);
    // Pasada la ventana, el mismo pedido vuelve a valer.
    assert!(l.admite(t0 + Duration::from_secs(10), "ShowFolders", &r(0)));
}

#[test]
fn show_folders_en_rafaga_no_abre_una_ventana_por_llamada() {
    let _p = Perro::nuevo();
    let bus = PrivateBus::new();
    let (tx, rx) = channel();
    let _s = Server::start_on(&bus.address, move |r| {
        let _ = tx.send(r);
    })
    .unwrap();
    let mut c = cliente(&bus);
    let mut seriales = vec![];
    for n in 0..50 {
        let uris = vec![format!("file:///tmp/inundacion{n}")];
        seriales.push(c.enviar(FILE_MANAGER_PATH, "org.freedesktop.FileManager1", "ShowFolders", &(uris, "")));
    }
    for s in seriales {
        c.respuesta(s);
    }
    let mut llegaron = 0;
    while rx.recv_timeout(Duration::from_millis(300)).is_ok() {
        llegaron += 1;
    }
    assert!((1..=6).contains(&llegaron), "llegaron {llegaron}");
}
