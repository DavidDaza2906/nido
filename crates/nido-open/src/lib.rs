//! # nido-open
//!
//! MIME (shared-mime-info), entradas .desktop, mimeapps.list, abrir y abrir con.
//!
//! Implementa [`Service`] para el [`Router`](nido_core::Router). `handle` nunca bloquea: el
//! trabajo va a hilos propios y responde con eventos.
//!
//! - MIME por glob (rápido, sin leer el archivo) para todo el listado, y por magic solo
//!   cuando se pide (`ResolveMime`).
//! - `mimeapps.list` según la especificación (usuario > escritorio > sistema).
//! - Lanzar apps sin shell, expandiendo `%f %F %u %U`, con `XDG_ACTIVATION_TOKEN`.
//! - `OpenTerminal` usa `config.general.terminal` reemplazando `{dir}`.
//!
//! Hilos: uno para MIME (`ResolveMime`, que puede tocar discos lentos) y otro para el resto;
//! ambos duermen en un canal (cero CPU en reposo). Cada proceso lanzado tiene su hilo que lo
//! espera (`waitpid`), así que no quedan zombis.

pub mod apps;
pub mod exec;
pub mod ini;
pub mod mime;
pub mod paths;

pub use apps::{AppDb, DesktopEntry};
pub use mime::MimeDb;
pub use paths::OpenPaths;

use nido_core::entry::Mime;
use nido_core::event::{AppInfo, Event, NoticeLevel};
use nido_core::i18n::{fill, tr};
use nido_core::ids::{AppId, ReplyId};
use nido_core::{Command, EventSink, Service};
use std::ffi::OsString;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, OnceLock};

/// Cuántos pares (ruta, tipo) van en cada `MimeResolved`.
const MIME_CHUNK: usize = 512;

/// Lo que comparten los hilos de trabajo.
struct Ctx {
    paths: OpenPaths,
    /// `config.general.terminal`, con `{dir}`.
    terminal: Vec<String>,
    mime: OnceLock<MimeDb>,
}

impl Ctx {
    /// La base MIME, leída la primera vez que hace falta.
    fn mime(&self) -> &MimeDb {
        self.mime.get_or_init(|| MimeDb::load(&self.paths))
    }
}

/// Un hilo que procesa comandos de uno en uno y duerme mientras no hay nada.
struct Worker {
    tx: Sender<(Command, EventSink)>,
}

impl Worker {
    fn start(name: &str, ctx: Arc<Ctx>) -> Option<Worker> {
        let (tx, rx) = channel::<(Command, EventSink)>();
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                // Termina solo cuando se suelta el `Sender` (en `shutdown` o al destruir el servicio).
                while let Ok((cmd, out)) = rx.recv() {
                    let r = catch_unwind(AssertUnwindSafe(|| process(&ctx, cmd, &out)));
                    if r.is_err() {
                        notice(&out, NoticeLevel::Error, tr("open: internal error while handling a command").into());
                    }
                }
            })
            .ok()?;
        Some(Worker { tx })
    }
}

pub struct OpenService {
    ctx: Arc<Ctx>,
    mime_worker: Option<Worker>,
    main_worker: Option<Worker>,
}

impl Default for OpenService {
    fn default() -> Self {
        Self::new()
    }
}

impl OpenService {
    /// Con el entorno XDG real y la terminal por defecto de la configuración.
    pub fn new() -> Self {
        Self::with_paths(OpenPaths::from_env())
    }

    /// Con rutas explícitas (las pruebas apuntan a directorios temporales).
    pub fn with_paths(paths: OpenPaths) -> Self {
        let terminal = vec!["kitty".into(), "--directory".into(), "{dir}".into()];
        OpenService {
            ctx: Arc::new(Ctx { paths, terminal, mime: OnceLock::new() }),
            mime_worker: None,
            main_worker: None,
        }
    }

    /// La terminal de `config.general.terminal` (`{dir}` se reemplaza por la carpeta). Hay que
    /// llamarla antes del primer comando.
    pub fn with_terminal(mut self, terminal: Vec<String>) -> Self {
        if let Some(c) = Arc::get_mut(&mut self.ctx) {
            c.terminal = terminal;
        }
        self
    }

    fn worker_for(&mut self, cmd: &Command) -> Option<&Worker> {
        let is_mime = matches!(cmd, Command::ResolveMime { .. });
        let (slot, name) =
            if is_mime { (&mut self.mime_worker, "nido-open-mime") } else { (&mut self.main_worker, "nido-open") };
        if slot.is_none() {
            *slot = Worker::start(name, self.ctx.clone());
        }
        slot.as_ref()
    }
}

impl Service for OpenService {
    fn name(&self) -> &'static str {
        "open"
    }

    fn handles(&self, cmd: &Command) -> bool {
        matches!(
            cmd,
            Command::Open { .. }
                | Command::QueryApps { .. }
                | Command::SetDefaultApp { .. }
                | Command::ResolveMime { .. }
                | Command::OpenTerminal { .. }
                | Command::Spawn { .. }
        )
    }

    fn handle(&mut self, cmd: Command, out: &EventSink) {
        let sent = match self.worker_for(&cmd) {
            Some(w) => w.tx.send((cmd, out.clone())).is_ok(),
            None => false,
        };
        if !sent {
            notice(out, NoticeLevel::Error, tr("open: could not handle the command (thread down)").into());
        }
    }

    fn shutdown(&mut self) {
        // Soltar los canales detiene a los hilos cuando terminan lo que tienen entre manos.
        self.mime_worker = None;
        self.main_worker = None;
    }
}

fn notice(out: &EventSink, level: NoticeLevel, text: String) {
    out.send(Event::Notice { level, text });
}

fn process(ctx: &Ctx, cmd: Command, out: &EventSink) {
    match cmd {
        Command::ResolveMime { paths, deep } => resolve_mime(ctx, &paths, deep, out),
        Command::QueryApps { reply, mime } => query_apps(ctx, reply, &mime, out),
        Command::SetDefaultApp { mime, app } => set_default_app(ctx, &mime, &app, out),
        Command::Open { paths, with, activation_token } => open(ctx, &paths, with, activation_token.as_deref(), out),
        Command::OpenTerminal { dir, activation_token } => open_terminal(ctx, &dir, activation_token.as_deref(), out),
        Command::Spawn { argv, cwd, reply, activation_token } => {
            spawn(&argv, cwd.as_deref(), reply, activation_token.as_deref(), out)
        }
        _ => {}
    }
}

fn resolve_mime(ctx: &Ctx, paths: &[PathBuf], deep: bool, out: &EventSink) {
    let db = ctx.mime();
    let mut items: Vec<(PathBuf, Mime)> = Vec::new();
    for p in paths {
        if let Some(m) = db.mime_for_path(p, deep) {
            items.push((p.clone(), Mime(m.to_lowercase())));
        }
        if items.len() >= MIME_CHUNK {
            out.send(Event::MimeResolved { items: std::mem::take(&mut items) });
        }
    }
    if !items.is_empty() {
        out.send(Event::MimeResolved { items });
    }
}

fn app_info(a: &DesktopEntry) -> AppInfo {
    AppInfo { id: AppId(a.id.clone()), name: a.name.clone(), icon: a.icon.clone(), exec: a.exec.clone() }
}

fn query_apps(ctx: &Ctx, reply: ReplyId, mime: &str, out: &EventSink) {
    let mdb = ctx.mime();
    let adb = AppDb::load(&ctx.paths, mdb);
    let (apps, default): (Vec<&DesktopEntry>, Option<&DesktopEntry>) = if mime == "*" {
        (adb.all_visible(), None)
    } else {
        let mime = mime.to_lowercase();
        let mut apps = adb.apps_for(&mime, mdb);
        let default = adb.explicit_default(&mime, mdb);
        // La predeterminada primero, aunque no declare el tipo.
        if let Some(d) = default {
            apps.retain(|a| a.id != d.id);
            apps.insert(0, d);
        }
        (apps, default)
    };
    out.send(Event::Apps {
        reply,
        apps: apps.into_iter().map(app_info).collect(),
        default: default.map(|d| AppId(d.id.clone())),
    });
}

fn set_default_app(ctx: &Ctx, mime: &str, app: &AppId, out: &EventSink) {
    let mdb = ctx.mime();
    let adb = AppDb::load(&ctx.paths, mdb);
    let Some(entry) = adb.get(&app.0) else {
        return notice(
            out,
            NoticeLevel::Error,
            fill(tr("Application “{app}” not found"), &[("app", &app.0.to_string())]),
        );
    };
    let mime = mdb.canonical(&mime.to_lowercase()).to_string();
    let declares = entry
        .mime_types
        .iter()
        .any(|m| mdb.canonical(m) == mime || m.strip_suffix('*').is_some_and(|p| mime.starts_with(p)));
    match apps::set_default_in(&ctx.paths.user_mimeapps(), &mime, entry, declares) {
        Ok(()) => notice(
            out,
            NoticeLevel::Info,
            fill(
                tr("{app} is now the default application for {mime}"),
                &[("app", &entry.name.to_string()), ("mime", &mime.to_string())],
            ),
        ),
        Err(e) => notice(
            out,
            NoticeLevel::Error,
            fill(tr("Could not save the default application: {e}"), &[("e", &e.to_string())]),
        ),
    }
}

fn open(ctx: &Ctx, paths: &[PathBuf], with: Option<AppId>, token: Option<&str>, out: &EventSink) {
    if paths.is_empty() {
        return;
    }
    let mdb = ctx.mime();
    let adb = AppDb::load(&ctx.paths, mdb);
    if let Some(id) = with {
        match adb.get(&id.0) {
            Some(app) => launch_app(ctx, app, paths, token, out),
            None => notice(
                out,
                NoticeLevel::Error,
                fill(tr("Application “{app}” not found"), &[("app", &id.0.to_string())]),
            ),
        }
        return;
    }
    // Agrupa por app conservando el orden, para lanzar cada app una vez con todos sus archivos.
    let mut groups: Vec<(&DesktopEntry, Vec<PathBuf>)> = Vec::new();
    for p in paths {
        // Se mira el contenido: abrir es el caso en que hay que estar seguro.
        let Some(m) = mdb.mime_for_path(p, true) else {
            notice(
                out,
                NoticeLevel::Error,
                fill(
                    tr("Cannot open {path}: it does not exist or cannot be read"),
                    &[("path", &p.display().to_string())],
                ),
            );
            continue;
        };
        match adb.default_for(&m, mdb) {
            Some(app) => match groups.iter_mut().find(|(a, _)| a.id == app.id) {
                Some((_, v)) => v.push(p.clone()),
                None => groups.push((app, vec![p.clone()])),
            },
            None => notice(
                out,
                NoticeLevel::Warning,
                fill(
                    tr("No application can open {path} ({mime})"),
                    &[("path", &p.display().to_string()), ("mime", &m.to_string())],
                ),
            ),
        }
    }
    for (app, files) in groups {
        launch_app(ctx, app, &files, token, out);
    }
}

/// Prefijo para ejecutar un comando dentro de la terminal configurada.
fn terminal_argv(terminal: &[String], dir: &Path) -> Vec<OsString> {
    let d = dir.as_os_str();
    terminal
        .iter()
        .map(|a| {
            if a.contains("{dir}") {
                let mut s = OsString::new();
                for (i, part) in a.split("{dir}").enumerate() {
                    if i > 0 {
                        s.push(d);
                    }
                    s.push(part);
                }
                s
            } else {
                OsString::from(a)
            }
        })
        .collect()
}

/// Lo que hay que poner entre la terminal y el comando (`-e`), según la terminal.
fn exec_flag(terminal: &[String]) -> &'static [&'static str] {
    let prog = terminal.first().and_then(|p| Path::new(p).file_name()).and_then(|p| p.to_str()).unwrap_or("");
    match prog {
        // Estas toman el comando directamente.
        "kitty" | "foot" | "footclient" => &[],
        "wezterm" => &["--"],
        _ => &["-e"],
    }
}

fn launch_app(ctx: &Ctx, app: &DesktopEntry, files: &[PathBuf], token: Option<&str>, out: &EventSink) {
    let cwd = app.work_dir.clone().or_else(|| files.first().and_then(|f| f.parent()).map(Path::to_path_buf));
    for argv in exec::expand(app, files) {
        let argv = if app.terminal {
            let mut v = terminal_argv(&ctx.terminal, cwd.as_deref().unwrap_or(Path::new(".")));
            v.extend(exec_flag(&ctx.terminal).iter().map(OsString::from));
            v.extend(argv);
            v
        } else {
            argv
        };
        let l = exec::Launch { argv: &argv, cwd: cwd.as_deref(), token, capture: false };
        match exec::launch(&l) {
            Ok(child) => exec::reap(child),
            Err(e) => notice(
                out,
                NoticeLevel::Error,
                fill(tr("Could not launch {app}: {e}"), &[("app", &app.name.to_string()), ("e", &e.to_string())]),
            ),
        }
    }
}

fn open_terminal(ctx: &Ctx, dir: &Path, token: Option<&str>, out: &EventSink) {
    if !dir.is_dir() {
        return notice(
            out,
            NoticeLevel::Error,
            fill(tr("Cannot open a terminal: {path} is not a folder"), &[("path", &dir.display().to_string())]),
        );
    }
    let argv = terminal_argv(&ctx.terminal, dir);
    let l = exec::Launch { argv: &argv, cwd: Some(dir), token, capture: false };
    match exec::launch(&l) {
        Ok(child) => exec::reap(child),
        Err(e) => notice(
            out,
            NoticeLevel::Error,
            fill(
                tr("Could not open the terminal ({prog}): {e}"),
                &[("prog", &exec::display_prog(&argv).to_string()), ("e", &e.to_string())],
            ),
        ),
    }
}

fn spawn(argv: &[String], cwd: Option<&Path>, reply: Option<ReplyId>, token: Option<&str>, out: &EventSink) {
    let done_err = |msg: String| match reply {
        Some(reply) => out.send(Event::SpawnDone { reply, status: None, stdout: String::new(), stderr: msg }),
        None => notice(out, NoticeLevel::Error, msg),
    };
    if argv.is_empty() {
        return done_err(tr("spawn: empty command").into());
    }
    let argv: Vec<OsString> = argv.iter().map(OsString::from).collect();
    let l = exec::Launch { argv: &argv, cwd, token, capture: reply.is_some() };
    let child = match exec::launch(&l) {
        Ok(c) => c,
        Err(e) => {
            return done_err(fill(
                tr("Could not run {prog}: {e}"),
                &[("prog", &exec::display_prog(&argv).to_string()), ("e", &e.to_string())],
            ));
        }
    };
    let Some(reply) = reply else { return exec::reap(child) };
    // La salida se espera en un hilo aparte para no frenar al resto de los comandos.
    let out = out.clone();
    let prog = exec::display_prog(&argv);
    // Si no hay hilo, el hijo se descarta (queda su zombi hasta cerrar nido); es un caso
    // extremo (sin recursos) y no hay a quién avisar más que a la respuesta.
    let _ = std::thread::Builder::new().name("nido-open-spawn".into()).spawn(move || {
        let mut child = child;
        // stderr en otro hilo, para que un hijo que llena uno de los dos tubos no se trabe.
        let err = child.stderr.take().and_then(|e| {
            std::thread::Builder::new().name("nido-open-spawn".into()).spawn(move || read_capped(e)).ok()
        });
        let stdout = child.stdout.take().map(read_capped).unwrap_or_default();
        let stderr = err.and_then(|h| h.join().ok()).unwrap_or_default();
        match child.wait() {
            Ok(st) => out.send(Event::SpawnDone {
                reply,
                status: st.code(),
                stdout: String::from_utf8_lossy(&stdout).into_owned(),
                stderr: String::from_utf8_lossy(&stderr).into_owned(),
            }),
            Err(e) => out.send(Event::SpawnDone {
                reply,
                status: None,
                stdout: String::new(),
                stderr: format!("{prog}: {e}"),
            }),
        }
    });
}

/// Lo que se guarda de la salida de un `Spawn` con respuesta, por tubo. Lo demás se descarta.
const MAX_OUTPUT: u64 = 4 * 1024 * 1024;

/// Lee hasta [`MAX_OUTPUT`] bytes y suelta el tubo: un hijo que escribe sin parar (`yes`,
/// `cat /dev/zero`) recibe SIGPIPE en vez de llenar la memoria de nido.
fn read_capped(r: impl std::io::Read) -> Vec<u8> {
    use std::io::Read;
    let mut buf = Vec::new();
    let _ = r.take(MAX_OUTPUT).read_to_end(&mut buf);
    buf
}
