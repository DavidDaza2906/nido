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
//! D-Bus va por `zbus` 6 (sin tokio): un solo hilo `nido-portal` ejecuta la conexión con
//! `zbus::block_on` y atiende los métodos del `ObjectServer`; en reposo está bloqueado en el
//! socket (cero CPU). Cada `Request` del portal es un objeto D-Bus propio mientras el diálogo
//! está abierto.
//!
//! Seguridad: solo devuelve las rutas que el usuario eligió; el `parent_window` se usa con
//! `xdg-foreign` para ponerse encima de la app que pidió, nunca para leer nada de ella. Lo que
//! manda la app es solo una sugerencia: `current_folder`/`current_file` valen si son absolutas
//! (con `..` resuelto a mano; las relativas se ignoran), `current_name` y los nombres de
//! `SaveFiles` se reducen a un solo componente (`../../x` → `x`, `/etc/passwd` → `passwd`), y
//! filtros, combos y opciones se cortan en 256. Solo quien hizo el pedido puede cerrarlo con
//! `Request.Close`, y un handle ya en uso no se puede volver a pedir.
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

mod portal;
pub mod uri;

use nido_core::i18n::{fill, tr};
use nido_core::state::{Pick, PickResult};
use portal::{Answer, Method, Options, PortalFilter};
use std::collections::HashMap;
use std::ffi::OsString;
use std::fmt;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use zbus::connection::Builder;
use zbus::fdo::{self, RequestNameFlags, RequestNameReply};
use zbus::wire::ObjectPath;
use zbus::{Connection, MatchRule, MessageStream, ObjectServer, interface};

pub use portal::{RESPONSE_CANCELLED, RESPONSE_OK, RESPONSE_OTHER};
pub use uri::{path_to_uri, uri_to_path};

/// Nombre que toma el backend del portal (va en `nido.portal` como `DBusName`).
pub const PORTAL_BUS_NAME: &str = "org.freedesktop.impl.portal.desktop.nido";
/// Nombre de "mostrar en carpeta".
pub const FILE_MANAGER_BUS_NAME: &str = "org.freedesktop.FileManager1";
/// Objeto donde `xdg-desktop-portal` busca los backends.
pub const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
pub const FILE_MANAGER_PATH: &str = "/org/freedesktop/FileManager1";

#[cfg(test)]
const FILE_CHOOSER_IFACE: &str = "org.freedesktop.impl.portal.FileChooser";
#[cfg(test)]
const REQUEST_IFACE: &str = "org.freedesktop.impl.portal.Request";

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
    /// Lo que se le va a contestar al portal; lo recoge el método D-Bus que está esperando.
    outcome: Option<(u32, Options)>,
    waker: Option<Waker>,
}

/// Un pedido del portal esperando a la UI. Vive en `Shared::pending` (por su `handle`) hasta
/// que se responde o se cierra.
struct Pending {
    shared: Arc<Shared>,
    caller: Option<String>,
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

    /// Deja la respuesta para el método D-Bus que espera (corre en el hilo del portal) y lo
    /// despierta. Nunca bloquea: se llama desde el hilo de la UI.
    fn respond(&self, code: u32, results: Options) {
        let waker = {
            let mut st = self.lock();
            st.outcome = Some((code, results));
            st.waker.take()
        };
        if let Some(w) = waker {
            w.wake();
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

    /// `Request.Close` o el bus se cayó o quien pidió se fue. Siempre termina el método D-Bus
    /// que espera (para que quite el objeto `Request`); si nadie escucha, la respuesta se pierde.
    fn close(&self) {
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
        self.respond(RESPONSE_OTHER, Options::new());
        for f in cbs {
            f();
        }
    }
}

/// Espera la respuesta de un [`Pending`].
struct Outcome(Arc<Pending>);

impl Future for Outcome {
    type Output = (u32, Options);

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut st = self.0.lock();
        match st.outcome.take() {
            Some(o) => Poll::Ready(o),
            None => {
                st.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }
}

struct Shared {
    pending: Mutex<HashMap<String, Arc<Pending>>>,
    stopping: AtomicBool,
    /// En el bus de la sesión solo atiende a xdg-desktop-portal (el dueño de
    /// `org.freedesktop.portal.Desktop`): otro proceso no puede abrir diálogos con títulos
    /// y botones inventados. En un bus privado (tests) atiende a cualquiera.
    only_frontend: bool,
}

impl Shared {
    fn pending(&self) -> std::sync::MutexGuard<'_, HashMap<String, Arc<Pending>>> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Cierra todos los pedidos abiertos (sin bus no hay a quién responder).
    fn close_all(&self) {
        let left: Vec<_> = self.pending().drain().map(|(_, p)| p).collect();
        for p in left {
            p.close();
        }
    }
}

type OnRequest = Arc<dyn Fn(Request) + Send + Sync>;

/// Un pánico en `on_request` no debe dejar al portal sordo. El `Reply` que iba dentro se suelta
/// al desenrollar y responde "cancelado".
fn deliver(on_request: &OnRequest, r: Request) {
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| on_request(r))).is_err() {
        log::error!("nido-portal: pánico atendiendo un pedido; se sigue");
    }
}

/// `org.freedesktop.impl.portal.FileChooser`.
struct FileChooser {
    shared: Arc<Shared>,
    on_request: OnRequest,
}

#[interface(name = "org.freedesktop.impl.portal.FileChooser")]
impl FileChooser {
    #[allow(clippy::too_many_arguments)]
    async fn open_file(
        &self,
        handle: ObjectPath<'_>,
        app_id: String,
        parent_window: String,
        title: String,
        options: Options,
        #[zbus(header)] hdr: zbus::message::Header<'_>,
        #[zbus(object_server)] server: &ObjectServer,
        #[zbus(connection)] conn: &Connection,
    ) -> fdo::Result<(u32, Options)> {
        let a = Args { handle, app_id, parent_window, title, options };
        pick(self, conn, Method::OpenFile, a, &hdr, server).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn save_file(
        &self,
        handle: ObjectPath<'_>,
        app_id: String,
        parent_window: String,
        title: String,
        options: Options,
        #[zbus(header)] hdr: zbus::message::Header<'_>,
        #[zbus(object_server)] server: &ObjectServer,
        #[zbus(connection)] conn: &Connection,
    ) -> fdo::Result<(u32, Options)> {
        let a = Args { handle, app_id, parent_window, title, options };
        pick(self, conn, Method::SaveFile, a, &hdr, server).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn save_files(
        &self,
        handle: ObjectPath<'_>,
        app_id: String,
        parent_window: String,
        title: String,
        options: Options,
        #[zbus(header)] hdr: zbus::message::Header<'_>,
        #[zbus(object_server)] server: &ObjectServer,
        #[zbus(connection)] conn: &Connection,
    ) -> fdo::Result<(u32, Options)> {
        let a = Args { handle, app_id, parent_window, title, options };
        pick(self, conn, Method::SaveFiles, a, &hdr, server).await
    }
}

struct Args<'a> {
    handle: ObjectPath<'a>,
    app_id: String,
    parent_window: String,
    title: String,
    options: Options,
}

/// Si el pedido viene de xdg-desktop-portal: el remitente es el dueño de
/// `org.freedesktop.portal.Desktop` y el `handle` está en su espacio de pedidos.
async fn from_frontend(conn: &Connection, hdr: &zbus::message::Header<'_>, handle: &str) -> bool {
    let Some(sender) = hdr.sender() else { return false };
    if !handle.starts_with("/org/freedesktop/portal/desktop/request/") {
        return false;
    }
    let Ok(dbus) = fdo::DBusProxy::new(conn).await else { return false };
    let Ok(name) = zbus::names::BusName::try_from("org.freedesktop.portal.Desktop") else { return false };
    dbus.get_name_owner(name).await.is_ok_and(|owner| owner.as_str() == sender.as_str())
}

/// Atiende un `OpenFile`/`SaveFile`/`SaveFiles`: registra el objeto `Request`, avisa a la UI y
/// espera su respuesta (el método D-Bus queda abierto hasta entonces, sin bloquear ningún hilo).
async fn pick(
    fc: &FileChooser,
    conn: &Connection,
    method: Method,
    a: Args<'_>,
    hdr: &zbus::message::Header<'_>,
    server: &ObjectServer,
) -> fdo::Result<(u32, Options)> {
    let handle = a.handle.to_string();
    if fc.shared.only_frontend && !from_frontend(conn, hdr, &handle).await {
        return Err(fdo::Error::AccessDenied(tr("only xdg-desktop-portal can ask for a file chooser").into()));
    }
    let d = portal::decode(method, &a.parent_window, &a.title, &a.options);
    let p = Arc::new(Pending {
        shared: fc.shared.clone(),
        caller: hdr.sender().map(|s| s.to_string()),
        handle: handle.clone(),
        method,
        app_id: a.app_id,
        filters: d.filters,
        choices: d.choices,
        files: d.files,
        state: Mutex::new(PendingState::default()),
    });
    let invalid = |p: &Pending, why: &str| {
        // `done` para que soltar `p` no intente responder.
        p.lock().done = true;
        Err(fdo::Error::InvalidArgs(why.into()))
    };
    {
        let mut map = fc.shared.pending();
        if map.contains_key(&handle) || handle == PORTAL_PATH || handle == FILE_MANAGER_PATH {
            drop(map);
            return invalid(&p, tr("there is already a request at that path"));
        }
        map.insert(handle.clone(), p.clone());
    }
    match server.at(a.handle.clone(), RequestObject { pending: p.clone() }).await {
        Ok(None) => {}
        Ok(Some(_)) | Err(_) => {
            p.forget();
            return invalid(&p, tr("could not create the request object"));
        }
    }
    deliver(
        &fc.on_request,
        Request::Pick {
            pick: d.pick,
            folder: d.folder,
            parent_window: d.parent_window,
            reply: Reply { inner: Some(p.clone()) },
        },
    );
    let out = Outcome(p).await;
    if let Err(e) = server.remove::<RequestObject, _>(a.handle).await {
        log::warn!("nido-portal: no se pudo quitar {handle}: {e}");
    }
    Ok(out)
}

/// `org.freedesktop.impl.portal.Request`: el objeto de cada pedido abierto.
struct RequestObject {
    pending: Arc<Pending>,
}

#[interface(name = "org.freedesktop.impl.portal.Request")]
impl RequestObject {
    async fn close(&self, #[zbus(header)] hdr: zbus::message::Header<'_>) -> fdo::Result<()> {
        // Solo quien hizo el pedido (xdg-desktop-portal) puede cerrarlo.
        let sender = hdr.sender().map(|s| s.to_string());
        if self.pending.caller != sender {
            return Err(fdo::Error::AccessDenied(tr("only the requester can close it").into()));
        }
        self.pending.close();
        Ok(())
    }
}

/// Rutas que se atienden por llamada a FileManager1; el resto se ignora.
pub const MAX_RUTAS_POR_PEDIDO: usize = 8;
/// Pedidos seguidos que pasan sin esperar (una ráfaga legítima: SUPER+E, xdg-open…).
const RAFAGA: f64 = 4.0;
/// Pedidos por segundo que se recuperan después de la ráfaga.
const POR_SEGUNDO: f64 = 1.0;
/// Un pedido idéntico (mismo método y mismas rutas) dentro de esta ventana se junta con el anterior.
const VENTANA_DUPLICADOS: Duration = Duration::from_secs(2);

/// Tope de pedidos de FileManager1: cualquier proceso del bus puede llamarlo, y cada pedido abre
/// una ventana. Cubeta de fichas (ráfaga de [`RAFAGA`], luego [`POR_SEGUNDO`]) y los repetidos
/// recientes se juntan. Va aparte del bus para probarlo con un reloj de mentira.
#[derive(Debug)]
pub struct Limitador {
    fichas: f64,
    ultimo: Option<Instant>,
    recientes: Vec<(Instant, String, Vec<PathBuf>)>,
}

impl Default for Limitador {
    fn default() -> Self {
        Limitador { fichas: RAFAGA, ultimo: None, recientes: vec![] }
    }
}

impl Limitador {
    /// `true` si el pedido pasa (y lo cuenta); `false` si es repetido o se pasó del tope.
    pub fn admite(&mut self, ahora: Instant, metodo: &str, rutas: &[PathBuf]) -> bool {
        if let Some(u) = self.ultimo {
            let dt = ahora.saturating_duration_since(u).as_secs_f64();
            self.fichas = (self.fichas + dt * POR_SEGUNDO).min(RAFAGA);
        }
        self.ultimo = Some(ahora);
        self.recientes.retain(|(t, _, _)| ahora.saturating_duration_since(*t) < VENTANA_DUPLICADOS);
        if self.recientes.iter().any(|(_, m, r)| m == metodo && r == rutas) {
            return false;
        }
        if self.fichas < 1.0 {
            return false;
        }
        self.fichas -= 1.0;
        self.recientes.push((ahora, metodo.to_string(), rutas.to_vec()));
        true
    }
}

/// `org.freedesktop.FileManager1`.
struct FileManager {
    on_request: OnRequest,
    limite: Mutex<Limitador>,
}

impl FileManager {
    fn show(&self, member: &str, uris: Vec<String>, make: fn(Vec<PathBuf>) -> Request) {
        if uris.len() > MAX_RUTAS_POR_PEDIDO {
            log::warn!("nido-portal: {member}: {} URIs; se atienden {MAX_RUTAS_POR_PEDIDO}", uris.len());
        }
        let paths: Vec<PathBuf> = uris
            .iter()
            .take(MAX_RUTAS_POR_PEDIDO)
            .filter_map(|u| {
                let p = uri_to_path(u);
                if p.is_none() {
                    log::warn!("nido-portal: {member}: URI no local, se ignora: {u}");
                }
                p
            })
            .collect();
        if paths.is_empty() {
            return;
        }
        let pasa = self.limite.lock().map(|mut l| l.admite(Instant::now(), member, &paths)).unwrap_or(false);
        if !pasa {
            log::warn!("nido-portal: {member}: pedido repetido o demasiados seguidos; se ignora");
            return;
        }
        deliver(&self.on_request, make(paths));
    }
}

#[interface(name = "org.freedesktop.FileManager1")]
impl FileManager {
    async fn show_folders(&self, uri_list: Vec<String>, _start_up_id: String) {
        self.show("ShowFolders", uri_list, Request::ShowFolders);
    }

    async fn show_items(&self, uri_list: Vec<String>, _start_up_id: String) {
        self.show("ShowItems", uri_list, Request::ShowItems);
    }

    async fn show_item_properties(&self, uri_list: Vec<String>, _start_up_id: String) {
        self.show("ShowItemProperties", uri_list, Request::ShowProperties);
    }

    async fn sort_order_for_url(&self, _url: String) -> (String, String) {
        ("name".into(), "ascending".into())
    }
}

/// El servidor D-Bus. Corre en su hilo y entrega `Request`s por `on_request` (que debe
/// despertar al bucle principal, p. ej. con un `calloop::channel`).
pub struct Server {
    shared: Arc<Shared>,
    names: Vec<String>,
    unique: String,
    conn: Connection,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    /// Se conecta al bus de sesión y toma [`PORTAL_BUS_NAME`] y [`FILE_MANAGER_BUS_NAME`].
    /// Falla solo si no consigue ninguno de los dos.
    pub fn start(on_request: impl Fn(Request) + Send + Sync + 'static) -> Result<Server, String> {
        Self::start_with(None, Arc::new(on_request))
    }

    /// Como [`start`](Self::start), en el bus de `address` (formato D-Bus: `unix:path=…`).
    /// Los tests lo usan con un `dbus-daemon` privado.
    pub fn start_on(address: &str, on_request: impl Fn(Request) + Send + Sync + 'static) -> Result<Server, String> {
        Self::start_with(Some(address.to_string()), Arc::new(on_request))
    }

    fn start_with(address: Option<String>, on_request: OnRequest) -> Result<Server, String> {
        let only_frontend = address.is_none();
        let shared =
            Arc::new(Shared { pending: Mutex::new(HashMap::new()), stopping: AtomicBool::new(false), only_frontend });
        let (tx, rx) = channel::<Result<(Connection, Vec<String>), String>>();
        let sh = shared.clone();
        let thread = std::thread::Builder::new()
            .name("nido-portal".into())
            .spawn(move || zbus::block_on(run(address, on_request, sh, tx)))
            .map_err(|e| fill(tr("nido-portal: could not create the thread: {e}"), &[("e", &e.to_string())]))?;
        match rx.recv() {
            Ok(Ok((conn, names))) => {
                let unique = conn.unique_name().map(|n| n.to_string()).unwrap_or_default();
                Ok(Server { shared, names, unique, conn, thread: Some(thread) })
            }
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => Err(tr("nido-portal: the portal thread ended without connecting").into()),
        }
    }

    /// Los nombres de bus que se consiguieron.
    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// El nombre único de la conexión (`:1.42`).
    pub fn unique_name(&self) -> String {
        self.unique.clone()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shared.stopping.store(true, Ordering::Relaxed);
        let Some(t) = self.thread.take() else { return };
        // Si el último dueño se suelta desde un callback (hilo del portal) no se puede cerrar
        // ni esperar desde aquí: el hilo termina cuando se caiga el bus.
        if t.thread().id() == std::thread::current().id() {
            return;
        }
        let _ = zbus::block_on(self.conn.clone().close());
        let _ = t.join();
    }
}

type Ready = Result<(Connection, Vec<String>), String>;

/// Todo el trabajo del hilo del portal: conectar, publicar los objetos, tomar los nombres y
/// vigilar las desconexiones hasta que se cierre la conexión.
async fn run(
    address: Option<String>,
    on_request: OnRequest,
    shared: Arc<Shared>,
    ready: std::sync::mpsc::Sender<Ready>,
) {
    let setup = async {
        let b = match &address {
            Some(a) => Builder::address(a.as_str()),
            None => Builder::session(),
        };
        let conn = b
            .serve_at(PORTAL_PATH, FileChooser { shared: shared.clone(), on_request: on_request.clone() })
            .serve_at(FILE_MANAGER_PATH, FileManager { on_request: on_request.clone(), limite: Mutex::default() })
            .build()
            .await
            .map_err(|e| fill(tr("nido-portal: could not connect to D-Bus: {e}"), &[("e", &e.to_string())]))?;
        let mut names = vec![];
        for name in [PORTAL_BUS_NAME, FILE_MANAGER_BUS_NAME] {
            match conn.request_name_with_flags(name, RequestNameFlags::DO_NOT_QUEUE).await {
                Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => names.push(name.to_string()),
                Ok(_) => log::warn!("nido-portal: {name} ya tiene dueño; no se atiende"),
                Err(e) => log::warn!("nido-portal: no se pudo pedir {name}: {e}"),
            }
        }
        if names.is_empty() {
            let _ = conn.close().await;
            return Err(tr("nido-portal: the portal and FileManager1 names already have an owner").to_string());
        }
        // Avisos de conexiones que se van (`new_owner` vacío), para cerrar los diálogos de quien
        // pidió y ya no está (p. ej. xdg-desktop-portal reiniciado). Solo llegan al desconectarse
        // alguien, así que el hilo sigue quieto en reposo.
        let rule = MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .sender("org.freedesktop.DBus")
            .interface("org.freedesktop.DBus")
            .member("NameOwnerChanged")
            .arg(2, "")
            .build();
        let stream = match rule {
            Ok(r) => MessageStream::for_match_rule(r, &conn, None).await.ok(),
            Err(_) => None,
        };
        if stream.is_none() {
            log::warn!("nido-portal: no se pudo vigilar las desconexiones");
        }
        Ok((conn, names, stream))
    };
    let (conn, names, stream) = match setup.await {
        Ok(x) => x,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    let _ = ready.send(Ok((conn.clone(), names)));
    drop(ready);
    match stream {
        Some(mut stream) => {
            while let Some(m) = next(&mut stream).await {
                if let Ok(m) = m {
                    vanished(&shared, &m);
                }
            }
        }
        None => conn.closed().await,
    }
    if !shared.stopping.load(Ordering::Relaxed) {
        log::warn!("nido-portal: se cortó la conexión con D-Bus");
    }
    // Sin bus no hay a quién responder: los diálogos abiertos se cierran.
    shared.close_all();
}

async fn next(s: &mut MessageStream) -> Option<zbus::Result<zbus::Message>> {
    use zbus::export::futures_core::Stream;
    std::future::poll_fn(|cx| Pin::new(&mut *s).poll_next(cx)).await
}

/// `NameOwnerChanged(name, old, "")` del bus: si `name` tenía pedidos abiertos, se cierran (sin
/// respuesta posible: ya no hay a quién).
fn vanished(sh: &Arc<Shared>, m: &zbus::Message) {
    let Ok((name, _old, new)) = m.body().deserialize::<(String, String, String)>() else { return };
    if !new.is_empty() {
        return;
    }
    let gone: Vec<Arc<Pending>> =
        sh.pending().values().filter(|p| p.caller.as_deref() == Some(name.as_str())).cloned().collect();
    for p in gone {
        log::info!("nido-portal: {name} se desconectó; se cierra {}", p.handle);
        p.close();
    }
}

#[cfg(test)]
mod tests;
