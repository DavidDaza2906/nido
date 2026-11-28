//! # nido-portal
//!
//! nido como diálogo de archivos de todas las apps y como "mostrar en carpeta":
//!
//! - `org.freedesktop.impl.portal.FileChooser` (`OpenFile`, `SaveFile`, `SaveFiles`) para
//!   `xdg-desktop-portal`: Firefox, Chromium, Telegram, apps GTK y Qt.
//! - `org.freedesktop.FileManager1` (`ShowFolders`, `ShowItems`, `ShowItemProperties`).
//!
//! Corre con `nido --portal` (activado por D-Bus). **Cada pedido abre su propia ventana** con
//! `Window::pick` lleno ([`Pick`](nido_core::state::Pick)), y se responde cuando `pick.done` se
//! llena. Dos apps pidiendo a la vez = dos ventanas. `SaveFiles` usa `PickMode::Dir` con
//! `Pick::files`.
//!
//! D-Bus va por un cliente mínimo propio sobre un socket Unix (módulo interno `dbus`), sin tokio
//! ni hilos de más: un solo hilo lector bloqueado en el socket (cero CPU en reposo). Ver
//! `rfcs/0005-W2-8-zbus-6-no-existe-con-esas-features.md` para el porqué.
//!
//! Seguridad: solo devuelve las rutas que el usuario eligió; el `parent_window` se usa con
//! `xdg-foreign` para ponerse encima de la app que pidió, nunca para leer nada de ella. Los
//! nombres de `SaveFiles` se reducen a un solo componente (`../../x` → `x`), y solo quien hizo el
//! pedido puede cerrarlo con `Request.Close`.
//!
//! ## Respuestas
//!
//! | Qué hace la UI | `response` |
//! |---|---|
//! | `reply.send(PickResult::Accepted { .. })` con rutas absolutas | 0 |
//! | `reply.send(PickResult::Cancelled)` o soltar el `Reply` | 1 |
//! | `Request.Close` del portal, rutas vacías o relativas, el bus se cayó | 2 |
//!
//! Con `SaveFiles`, la UI responde con **la carpeta** elegida (una sola ruta) y aquí se le
//! pegan los nombres de `Pick::files`; si la UI renombró para no pisar archivos, puede mandar una
//! ruta completa por archivo, en el mismo orden.

mod dbus;
mod portal;
mod uri;

use dbus::{Conn, Message, NO_REPLY, Value};
use nido_core::state::{Pick, PickResult};
use portal::{Answer, Method, PortalFilter};
use std::collections::HashMap;
use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

pub use portal::{RESPONSE_CANCELLED, RESPONSE_OK, RESPONSE_OTHER};
pub use uri::{path_to_uri, uri_to_path};

/// Nombre que toma el backend del portal (va en `nido.portal` como `DBusName`).
pub const PORTAL_BUS_NAME: &str = "org.freedesktop.impl.portal.desktop.nido";
/// Nombre de "mostrar en carpeta".
pub const FILE_MANAGER_BUS_NAME: &str = "org.freedesktop.FileManager1";
/// Objeto donde `xdg-desktop-portal` busca los backends.
pub const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
pub const FILE_MANAGER_PATH: &str = "/org/freedesktop/FileManager1";

const FILE_CHOOSER_IFACE: &str = "org.freedesktop.impl.portal.FileChooser";
const REQUEST_IFACE: &str = "org.freedesktop.impl.portal.Request";
const FILE_MANAGER_IFACE: &str = "org.freedesktop.FileManager1";
const INTROSPECTABLE: &str = "org.freedesktop.DBus.Introspectable";
const PEER: &str = "org.freedesktop.DBus.Peer";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

/// Lo que llega del portal o de FileManager1 y el binario tiene que atender en el hilo de la UI.
#[derive(Debug)]
pub enum Request {
    /// Abrir una ventana de selección. Responder con `reply.send(..)`.
    Pick {
        pick: Pick,
        folder: Option<PathBuf>,
        parent_window: Option<String>,
        reply: Reply,
    },
    /// Abrir una ventana en estas carpetas.
    ShowFolders(Vec<PathBuf>),
    /// Abrir las carpetas que contienen estos archivos y seleccionarlos.
    ShowItems(Vec<PathBuf>),
    ShowProperties(Vec<PathBuf>),
}

/// Un combo (o una casilla, si `options` está vacío) que la app pidió agregar al diálogo
/// (`choices` del portal). La UI lo muestra y devuelve lo elegido con
/// [`Reply::send_with_choices`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub id: String,
    pub label: String,
    /// `(id, etiqueta)` de cada opción. Vacío = casilla booleana (`"true"`/`"false"`).
    pub options: Vec<(String, String)>,
    /// Opción elegida al abrir.
    pub default: String,
}

/// Para responder un pedido `Pick`. Si se suelta sin responder, se responde `Cancelled`.
pub struct Reply {
    inner: Option<Arc<Pending>>,
}

impl fmt::Debug for Reply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut d = f.debug_struct("Reply");
        if let Some(p) = &self.inner {
            d.field("handle", &p.handle).field("app_id", &p.app_id).field("method", &p.method);
        }
        d.finish_non_exhaustive()
    }
}

impl Reply {
    /// Responde con lo que eligió el usuario. Las `choices` van con su valor por defecto.
    pub fn send(mut self, r: PickResult) {
        if let Some(p) = self.inner.take() {
            p.finish(&r, None);
        }
    }

    /// Como [`send`](Self::send), con lo elegido en cada [`Choice`] (`(id, opción)`).
    pub fn send_with_choices(mut self, r: PickResult, choices: Vec<(String, String)>) {
        if let Some(p) = self.inner.take() {
            p.finish(&r, Some(choices));
        }
    }

    /// Los combos que pidió la app.
    pub fn choices(&self) -> &[Choice] {
        self.inner.as_ref().map(|p| p.choices.as_slice()).unwrap_or(&[])
    }

    /// El app id de quien pidió (puede venir vacío).
    pub fn app_id(&self) -> &str {
        self.inner.as_ref().map(|p| p.app_id.as_str()).unwrap_or("")
    }

    /// Ruta del objeto `Request` del pedido (para registros).
    pub fn handle(&self) -> &str {
        self.inner.as_ref().map(|p| p.handle.as_str()).unwrap_or("")
    }

    /// `true` si el portal cerró el pedido (`Request.Close`) o se cayó el bus: la ventana del
    /// diálogo debe cerrarse y `send` ya no hace nada.
    pub fn is_closed(&self) -> bool {
        self.inner.as_ref().is_none_or(|p| p.lock().closed)
    }

    /// Llama a `f` (desde el hilo del servidor) cuando el pedido se cierre sin respuesta de la
    /// UI: `Request.Close` o el bus se cayó. Si ya está cerrado, la llama enseguida. Pensado para
    /// mandar un mensaje al bucle principal (`calloop::channel`), no para trabajar ahí.
    pub fn on_close(&self, f: impl FnOnce() + Send + 'static) {
        let Some(p) = &self.inner else { return f() };
        let mut st = p.lock();
        if st.closed {
            drop(st);
            f();
        } else if !st.done {
            st.on_close.push(Box::new(f));
        }
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        if let Some(p) = self.inner.take() {
            p.finish(&PickResult::Cancelled, None);
        }
    }
}

#[derive(Default)]
struct PendingState {
    done: bool,
    closed: bool,
    on_close: Vec<Box<dyn FnOnce() + Send>>,
}

/// Un pedido del portal esperando a la UI. Vive en `Shared::pending` (por su `handle`) hasta
/// que se responde o se cierra.
struct Pending {
    shared: Arc<Shared>,
    caller: Option<String>,
    call_serial: u32,
    no_reply: bool,
    handle: String,
    method: Method,
    app_id: String,
    filters: Vec<PortalFilter>,
    choices: Vec<Choice>,
    files: Vec<OsString>,
    state: Mutex<PendingState>,
}

impl Pending {
    fn lock(&self) -> std::sync::MutexGuard<'_, PendingState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn respond(&self, code: u32, results: Value) {
        if self.no_reply {
            return;
        }
        let m = Message {
            kind: dbus::METHOD_RETURN,
            flags: NO_REPLY,
            reply_serial: Some(self.call_serial),
            destination: self.caller.clone(),
            body: vec![Value::U32(code), results],
            ..Default::default()
        };
        if let Err(e) = self.shared.conn.send(&m) {
            log::warn!("nido-portal: no se pudo responder {}: {e}", self.handle);
        }
    }

    fn forget(&self) {
        self.shared.pending().remove(&self.handle);
    }

    fn finish(&self, r: &PickResult, choices: Option<Vec<(String, String)>>) {
        {
            let mut st = self.lock();
            if st.done {
                return;
            }
            st.done = true;
            st.on_close.clear();
        }
        self.forget();
        let choices =
            choices.unwrap_or_else(|| self.choices.iter().map(|c| (c.id.clone(), c.default.clone())).collect());
        let a = Answer { method: self.method, filters: &self.filters, choices: &choices, files: &self.files };
        let (code, results) = portal::encode(&a, r);
        self.respond(code, results);
    }

    /// `Request.Close` (con `respond`) o el bus se cayó (sin).
    fn close(&self, respond: bool) {
        let cbs = {
            let mut st = self.lock();
            if st.done {
                return;
            }
            st.done = true;
            st.closed = true;
            std::mem::take(&mut st.on_close)
        };
        self.forget();
        if respond {
            self.respond(RESPONSE_OTHER, Value::dict(vec![]));
        }
        for f in cbs {
            f();
        }
    }
}

struct Shared {
    conn: Conn,
    pending: Mutex<HashMap<String, Arc<Pending>>>,
    stopping: AtomicBool,
}

impl Shared {
    fn pending(&self) -> std::sync::MutexGuard<'_, HashMap<String, Arc<Pending>>> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// El servidor D-Bus. Corre en su hilo y entrega `Request`s por `on_request` (que debe
/// despertar al bucle principal, p. ej. con un `calloop::channel`).
pub struct Server {
    shared: Arc<Shared>,
    names: Vec<String>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    /// Se conecta al bus de sesión y toma [`PORTAL_BUS_NAME`] y [`FILE_MANAGER_BUS_NAME`].
    /// Falla solo si no consigue ninguno de los dos.
    pub fn start(on_request: impl Fn(Request) + Send + Sync + 'static) -> Result<Server, String> {
        Self::start_on(&dbus::session_address()?, on_request)
    }

    /// Como [`start`](Self::start), en el bus de `address` (formato D-Bus: `unix:path=…`).
    /// Los tests lo usan con un `dbus-daemon` privado.
    pub fn start_on(address: &str, on_request: impl Fn(Request) + Send + Sync + 'static) -> Result<Server, String> {
        let mut backlog = vec![];
        let (conn, mut reader) = Conn::connect(address, &mut backlog)
            .map_err(|e| format!("nido-portal: no se pudo conectar a D-Bus: {e}"))?;
        let mut names = vec![];
        for name in [PORTAL_BUS_NAME, FILE_MANAGER_BUS_NAME] {
            let req = Message::call(
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "RequestName",
                vec![Value::Str(name.into()), Value::U32(4)], // DO_NOT_QUEUE
            );
            match conn.call_sync(&mut reader, req, &mut backlog) {
                Ok(r) => match r.body.first().and_then(Value::as_u32) {
                    Some(1) | Some(4) => names.push(name.to_string()),
                    _ => log::warn!("nido-portal: {name} ya tiene dueño; no se atiende"),
                },
                Err(e) => log::warn!("nido-portal: no se pudo pedir {name}: {e}"),
            }
        }
        if names.is_empty() {
            conn.shutdown();
            return Err("nido-portal: los nombres del portal y de FileManager1 ya tienen dueño".into());
        }
        // Avisos de conexiones que se van (`new_owner` vacío), para cerrar los diálogos de quien
        // pidió y ya no está (p. ej. xdg-desktop-portal reiniciado). Solo llegan al desconectarse
        // alguien, así que el hilo sigue quieto en reposo.
        let watch = Message::call(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "AddMatch",
            vec![Value::Str(
                "type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',\
                 member='NameOwnerChanged',arg2=''"
                    .into(),
            )],
        );
        if let Err(e) = conn.call_sync(&mut reader, watch, &mut backlog) {
            log::warn!("nido-portal: no se pudo vigilar las desconexiones: {e}");
        }

        let shared = Arc::new(Shared { conn, pending: Mutex::new(HashMap::new()), stopping: AtomicBool::new(false) });
        let on_request: Box<dyn Fn(Request) + Send + Sync> = Box::new(on_request);
        let sh = shared.clone();
        let thread = std::thread::Builder::new()
            .name("nido-portal".into())
            .spawn(move || {
                for m in backlog {
                    dispatch_guarded(&sh, &*on_request, m);
                }
                loop {
                    match Message::read_from(&mut reader) {
                        Ok(m) => dispatch_guarded(&sh, &*on_request, m),
                        Err(e) => {
                            if !sh.stopping.load(Ordering::Relaxed) {
                                log::warn!("nido-portal: se cortó la conexión con D-Bus: {e}");
                            }
                            break;
                        }
                    }
                }
                // Sin bus no hay a quién responder: los diálogos abiertos se cierran.
                let left: Vec<_> = sh.pending().drain().map(|(_, p)| p).collect();
                for p in left {
                    p.close(false);
                }
            })
            .map_err(|e| format!("nido-portal: no se pudo crear el hilo: {e}"))?;
        Ok(Server { shared, names, thread: Some(thread) })
    }

    /// Los nombres de bus que se consiguieron.
    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// El nombre único de la conexión (`:1.42`).
    pub fn unique_name(&self) -> String {
        self.shared.conn.unique_name()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shared.stopping.store(true, Ordering::Relaxed);
        self.shared.conn.shutdown();
        if let Some(t) = self.thread.take()
            && t.thread().id() != std::thread::current().id()
        {
            let _ = t.join();
        }
    }
}

/// Un pánico en `on_request` no debe dejar al portal sordo.
fn dispatch_guarded(sh: &Arc<Shared>, on_request: &(dyn Fn(Request) + Send + Sync), m: Message) {
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| dispatch(sh, on_request, m)));
    if r.is_err() {
        log::error!("nido-portal: pánico atendiendo un mensaje; se sigue");
    }
}

fn dispatch(sh: &Arc<Shared>, on_request: &(dyn Fn(Request) + Send + Sync), m: Message) {
    if m.kind == dbus::SIGNAL {
        return vanished(sh, &m);
    }
    if m.kind != dbus::METHOD_CALL {
        return;
    }
    let wants_reply = m.flags & NO_REPLY == 0;
    let send = |r: Message| {
        if wants_reply && let Err(e) = sh.conn.send(&r) {
            log::warn!("nido-portal: no se pudo responder: {e}");
        }
    };
    let error = |name: &str, text: &str| send(Message::error_to(&m, name, text));
    let path = m.path.as_deref().unwrap_or("");
    let member = m.member.as_deref().unwrap_or("");
    let iface = m.interface.as_deref();
    let is = |want: &str| iface.is_none_or(|i| i == want);

    match member {
        "Introspect" if is(INTROSPECTABLE) => send(Message::reply_to(&m, vec![Value::Str(introspect(sh, path))])),
        "Ping" if is(PEER) => send(Message::reply_to(&m, vec![])),
        "GetMachineId" if is(PEER) => {
            let id = std::fs::read_to_string("/etc/machine-id").unwrap_or_default();
            send(Message::reply_to(&m, vec![Value::Str(id.trim().to_string())]))
        }
        "GetAll" if iface == Some(PROPERTIES) && known_path(sh, path) => {
            send(Message::reply_to(&m, vec![Value::dict(vec![])]))
        }
        "Get" | "Set" if iface == Some(PROPERTIES) => {
            error("org.freedesktop.DBus.Error.UnknownProperty", "nido-portal no tiene propiedades")
        }
        "OpenFile" | "SaveFile" | "SaveFiles" if path == PORTAL_PATH && is(FILE_CHOOSER_IFACE) => {
            let method = match member {
                "OpenFile" => Method::OpenFile,
                "SaveFile" => Method::SaveFile,
                _ => Method::SaveFiles,
            };
            pick(sh, on_request, &m, method, &error);
        }
        "ShowFolders" | "ShowItems" | "ShowItemProperties" if path == FILE_MANAGER_PATH && is(FILE_MANAGER_IFACE) => {
            if m.signature != "ass" {
                return error("org.freedesktop.DBus.Error.InvalidArgs", "se esperaba (as, s)");
            }
            let paths: Vec<PathBuf> = m.body[0]
                .items()
                .unwrap_or(&[])
                .iter()
                .filter_map(|u| {
                    let u = u.as_str()?;
                    let p = uri_to_path(u);
                    if p.is_none() {
                        log::warn!("nido-portal: {member}: URI no local, se ignora: {u}");
                    }
                    p
                })
                .collect();
            send(Message::reply_to(&m, vec![]));
            if !paths.is_empty() {
                on_request(match member {
                    "ShowFolders" => Request::ShowFolders(paths),
                    "ShowItems" => Request::ShowItems(paths),
                    _ => Request::ShowProperties(paths),
                });
            }
        }
        "SortOrderForUrl" if path == FILE_MANAGER_PATH && is(FILE_MANAGER_IFACE) => {
            send(Message::reply_to(&m, vec![Value::Str("name".into()), Value::Str("ascending".into())]))
        }
        "Close" if is(REQUEST_IFACE) => {
            let p = sh.pending().get(path).cloned();
            match p {
                // Solo quien hizo el pedido (xdg-desktop-portal) puede cerrarlo.
                Some(p) if p.caller == m.sender => {
                    send(Message::reply_to(&m, vec![]));
                    p.close(true);
                }
                Some(_) => error("org.freedesktop.DBus.Error.AccessDenied", "solo quien pidió puede cerrar"),
                None => error("org.freedesktop.DBus.Error.UnknownObject", "no hay pedido en esa ruta"),
            }
        }
        _ => error("org.freedesktop.DBus.Error.UnknownMethod", &format!("método desconocido: {member} en {path}")),
    }
}

/// `NameOwnerChanged(name, old, "")` del bus: si `name` tenía pedidos abiertos, se cierran (sin
/// responder: ya no hay a quién).
fn vanished(sh: &Arc<Shared>, m: &Message) {
    if m.sender.as_deref() != Some("org.freedesktop.DBus")
        || m.member.as_deref() != Some("NameOwnerChanged")
        || m.signature != "sss"
        || m.body[2].as_str() != Some("")
    {
        return;
    }
    let Some(name) = m.body[0].as_str() else { return };
    let gone: Vec<Arc<Pending>> =
        sh.pending().values().filter(|p| p.caller.as_deref() == Some(name)).cloned().collect();
    for p in gone {
        log::info!("nido-portal: {name} se desconectó; se cierra {}", p.handle);
        p.close(false);
    }
}

fn pick(
    sh: &Arc<Shared>,
    on_request: &(dyn Fn(Request) + Send + Sync),
    m: &Message,
    method: Method,
    error: &dyn Fn(&str, &str),
) {
    if m.signature != "osssa{sv}" {
        return error("org.freedesktop.DBus.Error.InvalidArgs", "se esperaba (o, s, s, s, a{sv})");
    }
    let s = |i: usize| m.body[i].as_str().unwrap_or("");
    let handle = s(0).to_string();
    let d = portal::decode(method, s(2), s(3), &m.body[4]);
    let p = Arc::new(Pending {
        shared: sh.clone(),
        caller: m.sender.clone(),
        call_serial: m.serial,
        no_reply: m.flags & NO_REPLY != 0,
        handle: handle.clone(),
        method,
        app_id: s(1).to_string(),
        filters: d.filters,
        choices: d.choices,
        files: d.files,
        state: Mutex::new(PendingState::default()),
    });
    {
        let mut map = sh.pending();
        if map.contains_key(&handle) || handle == PORTAL_PATH || handle == FILE_MANAGER_PATH {
            drop(map);
            // `done` para que soltar `p` no intente responder.
            p.lock().done = true;
            return error("org.freedesktop.DBus.Error.InvalidArgs", "ya hay un pedido en esa ruta");
        }
        map.insert(handle, p.clone());
    }
    on_request(Request::Pick {
        pick: d.pick,
        folder: d.folder,
        parent_window: d.parent_window,
        reply: Reply { inner: Some(p) },
    });
}

fn known_path(sh: &Shared, path: &str) -> bool {
    path == PORTAL_PATH || path == FILE_MANAGER_PATH || sh.pending().contains_key(path)
}

const XML_HEAD: &str = r#"<!DOCTYPE node PUBLIC "-//freedesktop//DTD D-BUS Object Introspection 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd">"#;

const XML_STD: &str = r#"<interface name="org.freedesktop.DBus.Introspectable"><method name="Introspect"><arg type="s" direction="out"/></method></interface><interface name="org.freedesktop.DBus.Peer"><method name="Ping"/><method name="GetMachineId"><arg type="s" direction="out"/></method></interface>"#;

fn xml_pick(name: &str) -> String {
    format!(
        r#"<method name="{name}"><arg type="o" name="handle" direction="in"/><arg type="s" name="app_id" direction="in"/><arg type="s" name="parent_window" direction="in"/><arg type="s" name="title" direction="in"/><arg type="a{{sv}}" name="options" direction="in"/><arg type="u" name="response" direction="out"/><arg type="a{{sv}}" name="results" direction="out"/></method>"#
    )
}

fn xml_show(name: &str) -> String {
    format!(
        r#"<method name="{name}"><arg type="as" name="uriList" direction="in"/><arg type="s" name="startUpId" direction="in"/></method>"#
    )
}

/// XML de introspección: interfaces del objeto en `path` y sus hijos inmediatos.
fn introspect(sh: &Shared, path: &str) -> String {
    let mut objects = vec![PORTAL_PATH.to_string(), FILE_MANAGER_PATH.to_string()];
    objects.extend(sh.pending().keys().cloned());
    let mut out = format!("{XML_HEAD}<node>{XML_STD}");
    if path == PORTAL_PATH {
        out += &format!(
            r#"<interface name="{FILE_CHOOSER_IFACE}">{}{}{}</interface>"#,
            xml_pick("OpenFile"),
            xml_pick("SaveFile"),
            xml_pick("SaveFiles")
        );
    } else if path == FILE_MANAGER_PATH {
        out += &format!(
            r#"<interface name="{FILE_MANAGER_IFACE}">{}{}{}<method name="SortOrderForUrl"><arg type="s" name="url" direction="in"/><arg type="s" name="role" direction="out"/><arg type="s" name="order" direction="out"/></method></interface>"#,
            xml_show("ShowFolders"),
            xml_show("ShowItems"),
            xml_show("ShowItemProperties")
        );
    } else if sh.pending().contains_key(path) {
        out += &format!(r#"<interface name="{REQUEST_IFACE}"><method name="Close"/></interface>"#);
    }
    let prefix = if path == "/" { "/".to_string() } else { format!("{path}/") };
    let mut children: Vec<&str> = objects
        .iter()
        .filter_map(|o| o.strip_prefix(&prefix))
        .filter_map(|rest| rest.split('/').next())
        .filter(|c| !c.is_empty())
        .collect();
    children.sort_unstable();
    children.dedup();
    for c in children {
        out += &format!(r#"<node name="{c}"/>"#);
    }
    out += "</node>";
    out
}

#[cfg(test)]
mod tests;
