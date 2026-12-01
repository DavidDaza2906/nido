//! Vigilar las papeleras con inotify: un hilo bloqueado en `poll` (cero CPU en reposo) que,
//! cuando algo cambia (esta app u otra), vuelve a leer y manda el `Diff`.

use crate::dirs::{TrashConfig, TrashDir};
use crate::scan::scan_all;
use inotify::{Inotify, WatchMask};
use nido_core::event::{Diff, Event, EventSink, NoticeLevel, keep_id};
use nido_core::i18n::{fill, tr};
use nido_core::{Entry, Location};
use std::collections::HashMap;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// Cambios sueltos que se juntan antes de recalcular (una operación grande hace ráfagas).
const DEBOUNCE_MS: i32 = 80;
/// Con más cambios que esto se pide un `rescan` completo en vez de un diff.
const MAX_DIFF: usize = 500;

pub struct Watcher {
    stop: Arc<AtomicBool>,
    wake: Arc<OwnedFd>,
    /// Se abre cuando los watches están puestos y la foto inicial tomada (o falló el arranque).
    pub ready: Arc<Ready>,
}

/// Una compuerta de un solo uso: `List` espera a que el vigilante esté listo antes de leer,
/// así un cambio durante el listado puede llegar duplicado pero nunca se pierde.
#[derive(Default)]
pub struct Ready {
    open: Mutex<bool>,
    cv: Condvar,
}

impl Ready {
    fn open(&self) {
        *self.open.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.cv.notify_all();
    }

    /// Espera como mucho `max` (en un hilo de trabajo, nunca en `handle`).
    pub fn wait(&self, max: Duration) {
        let g = self.open.lock().unwrap_or_else(|e| e.into_inner());
        let _ = self.cv.wait_timeout_while(g, max, |open| !*open);
    }
}

impl Watcher {
    /// Arranca el hilo vigilante. Aquí solo se crea el `eventfd` (no bloquea): leer los
    /// montajes, crear la papelera del home y poner los watches de inotify (todo E/S que puede
    /// colgarse en un montaje de red) se hace ya dentro del hilo, para no bloquear `handle`.
    pub fn start(cfg: &TrashConfig, out: &EventSink) -> std::io::Result<Watcher> {
        // SAFETY: `eventfd` devuelve un descriptor nuevo del que somos dueños (o -1, que se descarta).
        let raw = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC) };
        if raw < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: `raw` es un descriptor válido y nadie más lo cierra.
        let wake = Arc::new(unsafe { OwnedFd::from_raw_fd(raw) });
        let stop = Arc::new(AtomicBool::new(false));
        let ready = Arc::new(Ready::default());
        let (s2, w2, r2, o, cfg) = (stop.clone(), wake.clone(), ready.clone(), out.clone(), cfg.clone());
        std::thread::Builder::new().name("trash-watch".into()).spawn(move || match setup(&cfg) {
            Ok((ino, dirs)) => watch_loop(ino, dirs, s2, w2, r2, o),
            Err(e) => {
                r2.open();
                o.send(Event::Notice {
                    level: NoticeLevel::Warning,
                    text: fill(tr("trash: cannot watch the trash: {e}"), &[("e", &e.to_string())]),
                });
            }
        })?;
        Ok(Watcher { stop, wake, ready })
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        let one = 1u64.to_ne_bytes();
        // SAFETY: escribe 8 bytes de un buffer válido en un eventfd abierto.
        unsafe { libc::write(self.wake.as_raw_fd(), one.as_ptr().cast(), 8) };
    }
}

/// Papeleras a vigilar e inotify con sus watches puestos. Corre en el hilo vigilante.
fn setup(cfg: &TrashConfig) -> std::io::Result<(Inotify, Vec<TrashDir>)> {
    let dirs = cfg.known_dirs();
    for td in &dirs {
        // La del home se crea para poder vigilarla aunque todavía no se haya usado.
        if td.topdir.is_none() {
            td.ensure()?;
        }
    }
    let ino = Inotify::init()?;
    let mask = WatchMask::CREATE
        | WatchMask::DELETE
        | WatchMask::MOVED_FROM
        | WatchMask::MOVED_TO
        | WatchMask::CLOSE_WRITE
        | WatchMask::ATTRIB;
    let mut added = 0;
    for td in &dirs {
        for d in [td.files(), td.info()] {
            match ino.watches().add(&d, mask) {
                Ok(_) => added += 1,
                Err(e) => log::warn!("trash: no se puede vigilar {}: {e}", d.display()),
            }
        }
    }
    if added == 0 {
        return Err(std::io::Error::other(tr("could not watch any trash folder")));
    }
    Ok((ino, dirs))
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Espera a que haya datos en alguno de los descriptores. `timeout < 0` = sin límite.
/// Devuelve `(inotify listo, hay que parar)`; ambos falsos significa tiempo agotado.
fn wait(ino_fd: i32, wake_fd: i32, timeout: i32) -> (bool, bool) {
    let mut fds = [
        libc::pollfd { fd: ino_fd, events: libc::POLLIN, revents: 0 },
        libc::pollfd { fd: wake_fd, events: libc::POLLIN, revents: 0 },
    ];
    loop {
        // SAFETY: `fds` es un arreglo válido de 2 `pollfd`.
        let r = unsafe { libc::poll(fds.as_mut_ptr(), 2, timeout) };
        if r < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        if r < 0 {
            return (false, true);
        }
        return (fds[0].revents != 0, fds[1].revents != 0);
    }
}

fn watch_loop(
    mut ino: Inotify,
    dirs: Vec<TrashDir>,
    stop: Arc<AtomicBool>,
    wake: Arc<OwnedFd>,
    ready: Arc<Ready>,
    out: EventSink,
) {
    let (ifd, wfd) = (ino.as_raw_fd(), wake.as_raw_fd());
    // Los watches ya están puestos: lo que cambie desde aquí genera un evento y un diff.
    let mut snapshot = index(scan_all(&dirs));
    ready.open();
    let mut buf = [0u8; 8192];
    loop {
        let (ready, quit) = wait(ifd, wfd, -1);
        if quit || stop.load(Ordering::SeqCst) {
            return;
        }
        if ready {
            drain(&mut ino, &mut buf);
        }
        // Junta la ráfaga: espera a que pasen DEBOUNCE_MS sin eventos nuevos.
        loop {
            let (ready, quit) = wait(ifd, wfd, DEBOUNCE_MS);
            if quit || stop.load(Ordering::SeqCst) {
                return;
            }
            if !ready {
                break;
            }
            drain(&mut ino, &mut buf);
        }
        let now = index(scan_all(&dirs));
        let diff = diff(&snapshot, &now);
        snapshot = now;
        if let Some(d) = diff {
            out.send(Event::Changed { loc: Location::Trash, diff: d });
        }
    }
}

/// Vacía la cola de inotify (el contenido no importa: se vuelve a leer todo).
fn drain(ino: &mut Inotify, buf: &mut [u8]) {
    loop {
        match ino.read_events(buf) {
            Ok(mut ev) => {
                if ev.next().is_none() {
                    return;
                }
            }
            Err(_) => return, // WouldBlock: ya no hay más
        }
    }
}

fn index(v: Vec<Entry>) -> HashMap<PathBuf, Entry> {
    v.into_iter().map(|e| (e.path.clone(), e)).collect()
}

fn same(a: &Entry, b: &Entry) -> bool {
    a.name == b.name
        && a.kind == b.kind
        && a.size == b.size
        && a.mtime == b.mtime
        && a.mode == b.mode
        && a.trash == b.trash
}

/// Orden por ruta (un solo comparador para `added` y `modified`, ver [`diff`]).
fn por_ruta(a: &Entry, b: &Entry) -> std::cmp::Ordering {
    a.path.cmp(&b.path)
}

/// Diferencias entre dos fotos. `None` si no cambió nada.
fn diff(old: &HashMap<PathBuf, Entry>, new: &HashMap<PathBuf, Entry>) -> Option<Diff> {
    let mut d = Diff::default();
    for (p, e) in new {
        match old.get(p) {
            None => d.added.push(e.clone()),
            Some(o) if !same(o, e) => d.modified.push(keep_id(Some(o.id), e.clone())),
            _ => {}
        }
    }
    d.removed = old.keys().filter(|p| !new.contains_key(*p)).cloned().collect();
    let total = d.added.len() + d.removed.len() + d.modified.len();
    if total == 0 {
        return None;
    }
    if total > MAX_DIFF {
        return Some(Diff { rescan: true, ..Diff::default() });
    }
    // Orden estable para quien lo consuma (y para los tests).
    // Un solo comparador con nombre: así `added` y `modified` comparten una sola ordenación
    // compilada (cada cierre generaba la suya, ~5 KB de binario).
    d.added.sort_by(por_ruta);
    d.removed.sort();
    d.modified.sort_by(por_ruta);
    Some(d)
}
