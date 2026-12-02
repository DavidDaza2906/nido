//! Watcher con inotify: un solo hilo para todas las carpetas vigiladas.
//!
//! El hilo duerme en `poll` sobre el descriptor de inotify y un `eventfd` para despertarlo al
//! cerrar. Sin cambios no hay timeout: **cero despertares en reposo**. Cuando llega un cambio
//! abre una ventana de debounce ([`DEBOUNCE`] desde el último evento, como mucho [`MAX_WAIT`]
//! desde el primero) y al cerrarla manda un `Event::Changed` por carpeta.
//!
//! Los renombres se emparejan por la `cookie` de `IN_MOVED_FROM`/`IN_MOVED_TO`. Un movimiento
//! entre dos carpetas vigiladas se ve como `removed` en una y `added` en la otra. Si hay
//! demasiados cambios, se desborda la cola del kernel, cambia el `.hidden` o los renombres se
//! cruzan (`a→b` y `b→a`), se manda `rescan`.

use crate::entry::{hidden_names, stat_entry, without_metadata};
use inotify::{EventMask, Inotify, WatchDescriptor, WatchMask, Watches};
use nido_core::event::{Diff, Event, NoticeLevel};
use nido_core::i18n::{fill, tr};
use nido_core::{EventSink, Location};
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Silencio que cierra una tanda de cambios.
pub const DEBOUNCE: Duration = Duration::from_millis(50);
/// Lo más que se retiene una tanda aunque los cambios no paren (una copia larga, un `make`).
pub const MAX_WAIT: Duration = Duration::from_millis(250);
/// Más nombres distintos que esto en una tanda → `rescan`.
pub const RESCAN_LIMIT: usize = 2048;

const MASK: WatchMask = WatchMask::CREATE
    .union(WatchMask::DELETE)
    .union(WatchMask::MODIFY)
    .union(WatchMask::ATTRIB)
    .union(WatchMask::CLOSE_WRITE)
    .union(WatchMask::MOVED_FROM)
    .union(WatchMask::MOVED_TO)
    .union(WatchMask::DELETE_SELF)
    .union(WatchMask::MOVE_SELF)
    .union(WatchMask::ONLYDIR)
    .union(WatchMask::EXCL_UNLINK);

// ---------------------------------------------------------------------------------------------
// Acumulador de cambios (puro: no sabe de inotify, se prueba solo).
// ---------------------------------------------------------------------------------------------

/// Los cambios de una carpeta durante una ventana de debounce.
#[derive(Debug, Clone)]
pub struct Batch {
    /// Nombres tocados; `true` si aparecieron durante la tanda (creados o movidos hacia aquí).
    touched: HashMap<OsString, bool>,
    /// Renombres dentro de la carpeta, ya encadenados (`a→b→c` queda `a→c`).
    renames: Vec<(OsString, OsString)>,
    rescan: bool,
    first: Instant,
    last: Instant,
}

impl Batch {
    fn new(now: Instant) -> Self {
        Batch { touched: HashMap::new(), renames: Vec::new(), rescan: false, first: now, last: now }
    }

    fn deadline(&self) -> Instant {
        (self.last + DEBOUNCE).min(self.first + MAX_WAIT)
    }

    fn touch(&mut self, name: &OsStr, appeared: bool) {
        if self.rescan {
            return;
        }
        let v = self.touched.entry(name.to_os_string()).or_insert(false);
        *v |= appeared;
        self.check_limit();
    }

    fn rename(&mut self, from: &OsStr, to: &OsStr) {
        if self.rescan {
            return;
        }
        if self.touched.get(from) == Some(&true) {
            // Nació en esta tanda: para el listado es "no estaba" y "apareció `to`".
            self.touched.remove(from);
            self.touched.insert(from.to_os_string(), false);
            self.touched.insert(to.to_os_string(), true);
            return;
        }
        // El nombre de origen ya no existe: su "modificado" pendiente lo reemplaza el renombre
        // (si se quedara, `State::apply` lo quitaría antes de renombrar y perdería el id).
        self.touched.remove(from);
        if let Some(i) = self.renames.iter().position(|(_, t)| t == from) {
            if self.renames[i].0 == to {
                // Volvió a su nombre: solo cuenta como modificado.
                self.renames.remove(i);
                self.touched.entry(to.to_os_string()).or_insert(false);
            } else {
                self.renames[i].1 = to.to_os_string();
            }
        } else {
            self.renames.push((from.to_os_string(), to.to_os_string()));
        }
        self.check_limit();
    }

    fn check_limit(&mut self) {
        if self.touched.len() + self.renames.len() > RESCAN_LIMIT {
            self.set_rescan();
        }
    }

    fn set_rescan(&mut self) {
        self.rescan = true;
        self.touched = HashMap::new();
        self.renames = Vec::new();
    }

    /// Convierte la tanda en uno o dos `Diff` para la carpeta `dir`, mirando el disco ahora.
    ///
    /// Dos cuando un nombre que se renombró volvió a aparecer (`a→b` y luego se crea otro `a`):
    /// `State::apply` aplica `added` antes que `renamed`, así que van en eventos separados.
    pub fn into_diffs(mut self, dir: &Path) -> Vec<Diff> {
        let rescan = || vec![Diff { rescan: true, ..Default::default() }];
        if self.rescan || self.touched.contains_key(OsStr::new(".hidden")) {
            return rescan();
        }
        let froms: HashSet<&OsString> = self.renames.iter().map(|(f, _)| f).collect();
        if self.renames.iter().any(|(_, t)| froms.contains(t)) {
            return rescan();
        }
        for (_, to) in &self.renames {
            // Lo que se sabe de `to` lo da el `lstat` del renombre.
            self.touched.remove(to);
        }
        let split = self.touched.keys().any(|n| froms.contains(n));
        let listed = hidden_names(dir);
        let entry = |name: &OsStr| -> io::Result<nido_core::Entry> {
            let path = dir.join(name);
            match stat_entry(&path, &listed) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => {
                    let hidden = crate::entry::is_hidden(name, &listed);
                    Ok(without_metadata(path, name.to_os_string(), None, hidden))
                }
                r => r,
            }
        };

        let mut first = Diff::default();
        for (from, to) in &self.renames {
            match entry(to) {
                Ok(e) => {
                    // Si `to` pisó una entrada que ya existía, hay que quitarla antes de renombrar.
                    first.removed.push(dir.join(to));
                    first.renamed.push((dir.join(from), e));
                }
                Err(_) => {
                    first.removed.push(dir.join(from));
                    first.removed.push(dir.join(to));
                }
            }
        }
        let mut second = Diff::default();
        let mut names: Vec<(OsString, bool)> = self.touched.into_iter().collect();
        names.sort();
        for (name, appeared) in names {
            match entry(&name) {
                Ok(e) if appeared => second.added.push(e),
                Ok(e) => second.modified.push(e),
                Err(_) => second.removed.push(dir.join(&name)),
            }
        }
        if split {
            [first, second].into_iter().filter(|d| *d != Diff::default()).collect()
        } else {
            first.removed.extend(second.removed);
            first.added = second.added;
            first.modified = second.modified;
            if first == Diff::default() { vec![] } else { vec![first] }
        }
    }
}

/// Tandas abiertas por vigilancia (id del watch descriptor) y `MOVED_FROM` sin pareja.
#[derive(Default, Debug)]
pub struct Coalescer {
    batches: HashMap<i32, Batch>,
    /// cookie → (watch, nombre).
    moved_from: HashMap<u32, (i32, OsString)>,
}

impl Coalescer {
    fn batch(&mut self, wd: i32, now: Instant) -> &mut Batch {
        let b = self.batches.entry(wd).or_insert_with(|| Batch::new(now));
        b.last = now;
        b
    }

    /// Algo cambió en `name` (creado si `appeared`).
    pub fn touch(&mut self, wd: i32, name: &OsStr, appeared: bool, now: Instant) {
        self.batch(wd, now).touch(name, appeared);
    }

    pub fn moved_from(&mut self, wd: i32, name: &OsStr, cookie: u32, now: Instant) {
        self.batch(wd, now);
        self.moved_from.insert(cookie, (wd, name.to_os_string()));
    }

    pub fn moved_to(&mut self, wd: i32, name: &OsStr, cookie: u32, now: Instant) {
        match self.moved_from.remove(&cookie) {
            Some((src, from)) if src == wd => self.batch(wd, now).rename(&from, name),
            Some((src, from)) => {
                self.batch(src, now).touch(&from, false);
                self.batch(wd, now).touch(name, true);
            }
            None => self.batch(wd, now).touch(name, true),
        }
    }

    pub fn rescan(&mut self, wd: i32, now: Instant) {
        self.batch(wd, now).set_rescan();
    }

    /// El momento más cercano en que hay que cerrar una tanda. `None` si no hay nada pendiente.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.batches.values().map(Batch::deadline).min()
    }

    /// Saca las tandas vencidas. Los `MOVED_FROM` de esas carpetas que no encontraron pareja
    /// cuentan como borrados (el archivo se fue a una carpeta no vigilada).
    pub fn take_due(&mut self, now: Instant) -> Vec<(i32, Batch)> {
        let due: Vec<i32> = self.batches.iter().filter(|(_, b)| b.deadline() <= now).map(|(&wd, _)| wd).collect();
        let mut out = Vec::with_capacity(due.len());
        for wd in due {
            let orphans: Vec<u32> = self.moved_from.iter().filter(|(_, (w, _))| *w == wd).map(|(&c, _)| c).collect();
            if let Some(mut b) = self.batches.remove(&wd) {
                for c in orphans {
                    if let Some((_, name)) = self.moved_from.remove(&c) {
                        b.touch(&name, false);
                    }
                }
                out.push((wd, b));
            }
        }
        out
    }
}

// ---------------------------------------------------------------------------------------------
// El hilo y su registro.
// ---------------------------------------------------------------------------------------------

/// Qué rutas vigila cada watch descriptor. Dos rutas pueden compartir uno (un enlace a la
/// misma carpeta): inotify vigila inodos.
#[derive(Default)]
struct Registry {
    by_path: HashMap<PathBuf, WatchDescriptor>,
    paths: HashMap<i32, Vec<PathBuf>>,
    /// `inotify_add_watch` en curso (en un hilo aparte, ver [`Watcher::watch`]).
    pending: Vec<(PathBuf, Arc<Pending>)>,
}

/// Una vigilancia que se está agregando. Queda en el registro hasta que su hilo termina, aun si
/// llega un `Unwatch` (que solo la marca como cancelada): así un `Watch` nuevo de la misma ruta
/// la reaprovecha en vez de lanzar otro hilo, y en un montaje colgado no se apilan hilos.
pub struct Pending {
    gate: Gate,
    cancelled: AtomicBool,
}

/// Compuerta de un solo uso: se abre cuando termina el `inotify_add_watch`.
#[derive(Default)]
pub struct Gate {
    open: Mutex<bool>,
    cv: Condvar,
}

impl Gate {
    fn open(&self) {
        *self.open.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.cv.notify_all();
    }

    /// Espera hasta `max` a que se abra, dormido (sin sondear). Devuelve si está abierta.
    #[inline(never)]
    pub fn wait(&self, max: Duration) -> bool {
        let g = self.open.lock().unwrap_or_else(|e| e.into_inner());
        let (g, _) = self.cv.wait_timeout_while(g, max, |abierta| !*abierta).unwrap_or_else(|e| e.into_inner());
        *g
    }
}

/// Cuántos `inotify_add_watch` pueden estar en curso a la vez. Solo se llega cerca en un montaje
/// de red colgado (cada uno se queda en el kernel); pasado el tope, la carpeta se lista sin
/// vigilar y se avisa, en vez de seguir creando hilos que no terminan.
const MAX_EN_CURSO: usize = 16;

impl Pending {
    pub fn gate(&self) -> &Gate {
        &self.gate
    }
}

/// Cuánto espera `handle(Watch)` a que el kernel conteste. En discos locales son microsegundos
/// y la vigilancia queda activa al volver (el contrato de `List`); en un montaje de red colgado
/// se suelta y el `List` espera en su propio hilo.
pub const ADD_WAIT: Duration = Duration::from_millis(15);

/// Solo para pruebas: retrasa el `inotify_add_watch` de las rutas que contengan este texto.
#[cfg(test)]
pub static TEST_SLOW_ADD: Mutex<Option<(String, Duration)>> = Mutex::new(None);

fn lock(r: &Mutex<Registry>) -> MutexGuard<'_, Registry> {
    r.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct Watcher {
    watches: Watches,
    out: EventSink,
    registry: Arc<Mutex<Registry>>,
    wake: Arc<OwnedFd>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Watcher {
    /// Abre inotify y arranca el hilo. Los cambios salen por `out`.
    pub fn start(out: EventSink, stop: Arc<AtomicBool>) -> io::Result<Watcher> {
        let inotify = Inotify::init()?;
        // SAFETY: `eventfd` devuelve un descriptor nuevo o -1; si es válido, pasa a ser nuestro.
        let raw = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `raw` es un descriptor recién abierto que nadie más tiene.
        let wake = Arc::new(unsafe { OwnedFd::from_raw_fd(raw) });
        let watches = inotify.watches();
        let registry = Arc::new(Mutex::new(Registry::default()));
        let out2 = out.clone();
        let (r, w, s) = (registry.clone(), wake.clone(), stop.clone());
        let thread =
            std::thread::Builder::new().name("nido-fs-watch".into()).spawn(move || run(inotify, r, w, s, out))?;
        Ok(Watcher { watches, out: out2, registry, wake, stop, thread: Some(thread) })
    }

    /// Empieza a vigilar `dir`. Si ya se vigila (o se está agregando), no hace nada.
    ///
    /// El `inotify_add_watch` corre en un hilo corto aparte: en un montaje de red colgado puede
    /// quedarse esperando y el hilo de la UI no debe enterarse. Aquí se espera como mucho
    /// [`ADD_WAIT`]; si el kernel contesta antes (lo normal) la vigilancia ya está activa al
    /// volver, y si no, el `List` que viene detrás espera la compuerta en su hilo (contrato de
    /// `Command::List`: vigilar antes de leer). Los errores salen como `Notice`.
    pub fn watch(&mut self, dir: &Path) {
        let pend = {
            let mut reg = lock(&self.registry);
            if reg.by_path.contains_key(dir) {
                return;
            }
            if let Some((_, p)) = reg.pending.iter().find(|(d, _)| d == dir) {
                // Se está agregando (quizá cancelada por un `Unwatch`): vuelve a valer.
                p.cancelled.store(false, Ordering::Relaxed);
                return;
            }
            if reg.pending.len() >= MAX_EN_CURSO {
                drop(reg);
                demasiadas(&self.out, dir);
                return;
            }
            let p = Arc::new(Pending { gate: Gate::default(), cancelled: AtomicBool::new(false) });
            reg.pending.push((dir.to_path_buf(), p.clone()));
            p
        };
        let (watches, registry, out, path, p2) =
            (self.watches.clone(), self.registry.clone(), self.out.clone(), dir.to_path_buf(), pend.clone());
        let spawned = std::thread::Builder::new()
            .name("nido-fs-addwatch".into())
            .spawn(move || add_watch(watches, registry, out, path, p2));
        if spawned.is_err() {
            // Sin hilo no hay vigilancia: se suelta la compuerta para que nadie espere en balde.
            lock(&self.registry).pending.retain(|(d, _)| d != dir);
            pend.gate.open();
            return;
        }
        pend.gate.wait(ADD_WAIT);
    }

    /// La vigilancia en curso de `dir`, si la hay (para esperar su compuerta).
    pub fn pending(&self, dir: &Path) -> Option<Arc<Pending>> {
        lock(&self.registry)
            .pending
            .iter()
            .find(|(d, p)| d == dir && !p.cancelled.load(Ordering::Relaxed))
            .map(|(_, p)| p.clone())
    }

    /// Deja de vigilar `dir`. Si no se vigilaba, no hace nada.
    pub fn unwatch(&mut self, dir: &Path) {
        let mut reg = lock(&self.registry);
        // Si todavía se está agregando, se marca: el hilo que la agrega la suelta al terminar
        // (salvo que antes llegue otro `Watch` de la misma ruta).
        if let Some((_, p)) = reg.pending.iter().find(|(d, _)| d == dir) {
            p.cancelled.store(true, Ordering::Relaxed);
        }
        let Some(wd) = reg.by_path.remove(dir) else { return };
        let id = wd.get_watch_descriptor_id();
        let empty = match reg.paths.get_mut(&id) {
            Some(ps) => {
                ps.retain(|p| p != dir);
                ps.is_empty()
            }
            None => true,
        };
        if empty {
            reg.paths.remove(&id);
            // Puede fallar si el kernel ya lo quitó (carpeta borrada): da igual.
            let _ = self.watches.remove(wd);
        }
    }

    /// Cuántas rutas se vigilan (para tests).
    pub fn watched_count(&self) -> usize {
        let reg = lock(&self.registry);
        reg.by_path.len() + reg.pending.iter().filter(|(_, p)| !p.cancelled.load(Ordering::Relaxed)).count()
    }

    /// Detiene el hilo y espera a que termine.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        wake_up(self.wake.as_raw_fd());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Cuerpo del hilo que agrega una vigilancia (ver [`Watcher::watch`]).
#[inline(never)]
fn add_watch(mut watches: Watches, registry: Arc<Mutex<Registry>>, out: EventSink, dir: PathBuf, pend: Arc<Pending>) {
    #[cfg(test)]
    {
        let slow = TEST_SLOW_ADD.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some((marca, d)) = slow
            && dir.to_string_lossy().contains(&marca)
        {
            std::thread::sleep(d);
        }
    }
    let r = watches.add(&dir, MASK);
    let mut reg = lock(&registry);
    reg.pending.retain(|(_, p)| !Arc::ptr_eq(p, &pend));
    let ours = !pend.cancelled.load(Ordering::Relaxed);
    match r {
        Ok(wd) if ours => {
            reg.paths.entry(wd.get_watch_descriptor_id()).or_default().push(dir.clone());
            reg.by_path.insert(dir, wd);
        }
        Ok(wd) => {
            // Cancelada con `Unwatch` mientras se agregaba: se suelta, salvo que el mismo inodo
            // lo vigile otra ruta (inotify devuelve el mismo descriptor) o que haya en curso otra
            // vigilancia de un enlace al mismo inodo.
            if !reg.paths.contains_key(&wd.get_watch_descriptor_id()) && reg.pending.is_empty() {
                let _ = watches.remove(wd);
            }
        }
        Err(e) if ours => no_vigila(&out, &dir, &e),
        Err(_) => {}
    }
    drop(reg);
    pend.gate.open();
}

/// Avisa de que no se pudo vigilar una carpeta. Lo normal: se acabó `max_user_watches` (se avisa)
/// o la carpeta no existe (de eso ya avisa el listado).
#[cold]
#[inline(never)]
fn no_vigila(out: &EventSink, dir: &Path, e: &io::Error) {
    let level = if e.raw_os_error() == Some(libc::ENOSPC) { NoticeLevel::Warning } else { NoticeLevel::Info };
    out.send(Event::Notice {
        level,
        text: fill(
            tr("not watching for changes in {path}: {e}"),
            &[("path", &dir.display().to_string()), ("e", &e.to_string())],
        ),
    });
}

/// Avisa de que se llegó a [`MAX_EN_CURSO`]: casi seguro, un montaje de red que no contesta.
#[cold]
#[inline(never)]
fn demasiadas(out: &EventSink, dir: &Path) {
    out.send(Event::Notice {
        level: NoticeLevel::Warning,
        text: fill(
            tr("not watching for changes in {path}: {n} watches are awaiting a reply from the system (a hung network mount?)"),
            &[("path", &dir.display().to_string()), ("n", &MAX_EN_CURSO.to_string())],
        ),
    });
}

fn wake_up(fd: RawFd) {
    let one: u64 = 1;
    // SAFETY: escribe 8 bytes de un `u64` vivo en un eventfd nuestro.
    unsafe { libc::write(fd, (&one as *const u64).cast(), 8) };
}

fn drain_eventfd(fd: RawFd) {
    let mut v: u64 = 0;
    // SAFETY: lee 8 bytes en un `u64` vivo; el descriptor es no bloqueante.
    unsafe { libc::read(fd, (&mut v as *mut u64).cast(), 8) };
}

/// Espera hasta que haya algo que leer o venza `deadline`. Devuelve si inotify tiene datos.
fn wait(ino: RawFd, wake: RawFd, deadline: Option<Instant>) -> bool {
    let timeout = match deadline {
        None => -1,
        Some(d) => {
            let left = d.saturating_duration_since(Instant::now());
            // Redondea hacia arriba para no despertar un milisegundo antes y girar en vacío.
            left.as_micros().div_ceil(1000).min(i32::MAX as u128) as i32
        }
    };
    let mut fds = [
        libc::pollfd { fd: ino, events: libc::POLLIN, revents: 0 },
        libc::pollfd { fd: wake, events: libc::POLLIN, revents: 0 },
    ];
    // SAFETY: `fds` es un arreglo vivo de dos `pollfd`.
    let n = unsafe { libc::poll(fds.as_mut_ptr(), 2, timeout) };
    if n <= 0 {
        return false;
    }
    if fds[1].revents != 0 {
        drain_eventfd(wake);
    }
    fds[0].revents != 0
}

fn run(
    mut inotify: Inotify,
    registry: Arc<Mutex<Registry>>,
    wake: Arc<OwnedFd>,
    stop: Arc<AtomicBool>,
    out: EventSink,
) {
    let mut watches = inotify.watches();
    let mut buf = vec![0u8; 64 * 1024];
    let mut co = Coalescer::default();
    let ino_fd = inotify.as_raw_fd();
    let wake_fd = wake.as_raw_fd();
    // Vigilancias que el kernel quitó por su cuenta, hasta que salga su última tanda.
    let mut lost: HashMap<i32, Vec<PathBuf>> = HashMap::new();
    while !stop.load(Ordering::Relaxed) {
        if wait(ino_fd, wake_fd, co.next_deadline()) {
            loop {
                let events = match inotify.read_events(&mut buf) {
                    Ok(ev) => ev,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        log::error!("fs: inotify dejó de funcionar: {e}");
                        return;
                    }
                };
                let now = Instant::now();
                for ev in events {
                    let wd = ev.wd.get_watch_descriptor_id();
                    let m = ev.mask;
                    if m.contains(EventMask::Q_OVERFLOW) {
                        let all: Vec<i32> = lock(&registry).paths.keys().copied().collect();
                        for wd in all {
                            co.rescan(wd, now);
                        }
                        continue;
                    }
                    if m.contains(EventMask::IGNORED) {
                        // El kernel soltó la vigilancia. Si fue por `unwatch`, el registro ya no
                        // la tiene; si sigue ahí, la carpeta se borró o se desmontó: se olvida
                        // (un `Watch` nuevo la vuelve a agregar) pero sus rutas se guardan para
                        // poder mandar el `rescan` pendiente.
                        let mut reg = lock(&registry);
                        if let Some(ps) = reg.paths.remove(&wd) {
                            for p in &ps {
                                reg.by_path.remove(p);
                            }
                            lost.insert(wd, ps);
                        }
                        continue;
                    }
                    if m.contains(EventMask::MOVE_SELF) {
                        // La carpeta se movió: el inodo sigue vigilado pero la ruta registrada ya
                        // no es él. Se suelta (y se olvida, como al borrarla) para que los cambios
                        // de la carpeta movida no lleguen con la ruta vieja y un `Watch` posterior
                        // de esa ruta vigile lo que haya ahí entonces.
                        co.rescan(wd, now);
                        let mut reg = lock(&registry);
                        if let Some(ps) = reg.paths.remove(&wd) {
                            for p in &ps {
                                reg.by_path.remove(p);
                            }
                            lost.insert(wd, ps);
                        }
                        drop(reg);
                        let _ = watches.remove(ev.wd.clone());
                        continue;
                    }
                    if m.intersects(EventMask::DELETE_SELF | EventMask::UNMOUNT) {
                        co.rescan(wd, now);
                        continue;
                    }
                    let Some(name) = ev.name else { continue };
                    if m.contains(EventMask::MOVED_FROM) {
                        co.moved_from(wd, name, ev.cookie, now);
                    } else if m.contains(EventMask::MOVED_TO) {
                        co.moved_to(wd, name, ev.cookie, now);
                    } else if m.contains(EventMask::CREATE) {
                        co.touch(wd, name, true, now);
                    } else {
                        co.touch(wd, name, false, now);
                    }
                }
            }
        }
        if stop.load(Ordering::Relaxed) {
            break;
        }
        for (wd, batch) in co.take_due(Instant::now()) {
            // Si se dejó de vigilar con `Unwatch` mientras tanto, no se manda nada.
            let paths = match lock(&registry).paths.get(&wd) {
                Some(ps) => ps.clone(),
                None => {
                    // El kernel la soltó (renombrada, borrada, desmontada): no basta un rescan de
                    // una ruta que ya nadie vigila. Se avisa con la carpeta existente más cercana
                    // para que el panel la liste y se vuelva a vigilar.
                    for dir in lost.remove(&wd).unwrap_or_default() {
                        let fallback = existente_mas_cercana(&dir);
                        out.send(Event::WatchLost { loc: Location::Local(dir), fallback });
                    }
                    continue;
                }
            };
            for dir in paths {
                for diff in batch.clone().into_diffs(&dir) {
                    out.send(Event::Changed { loc: Location::Local(dir.clone()), diff });
                }
            }
        }
    }
}

/// `dir` si es una carpeta; si no, su ancestro más cercano que lo sea (como mucho `/`).
pub fn existente_mas_cercana(dir: &Path) -> PathBuf {
    let mut d = dir;
    loop {
        if d.is_dir() {
            return d.to_path_buf();
        }
        match d.parent() {
            Some(p) => d = p,
            None => return PathBuf::from("/"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(s: &str) -> &OsStr {
        OsStr::new(s)
    }

    #[test]
    fn renombre_en_cadena_queda_uno() {
        let t = Instant::now();
        let mut b = Batch::new(t);
        b.rename(n("a"), n("b"));
        b.rename(n("b"), n("c"));
        assert_eq!(b.renames, vec![(OsString::from("a"), OsString::from("c"))]);
        b.rename(n("c"), n("a"));
        assert!(b.renames.is_empty());
        assert_eq!(b.touched.get(n("a")), Some(&false));
    }

    #[test]
    fn creado_y_renombrado_es_agregado() {
        let mut b = Batch::new(Instant::now());
        b.touch(n("nuevo"), true);
        b.rename(n("nuevo"), n("final"));
        assert!(b.renames.is_empty());
        assert_eq!(b.touched.get(n("final")), Some(&true));
        assert_eq!(b.touched.get(n("nuevo")), Some(&false));
    }

    #[test]
    fn intercambio_pide_rescan() {
        let mut b = Batch::new(Instant::now());
        b.rename(n("a"), n("tmp"));
        b.rename(n("b"), n("a"));
        b.rename(n("tmp"), n("b"));
        let d = b.into_diffs(Path::new("/no/existe/nido"));
        assert_eq!(d.len(), 1);
        assert!(d[0].rescan);
    }

    #[test]
    fn demasiados_cambios_piden_rescan() {
        let mut b = Batch::new(Instant::now());
        for i in 0..=RESCAN_LIMIT {
            b.touch(OsStr::new(&format!("f{i}")), true);
        }
        assert!(b.rescan);
        assert!(b.touched.is_empty());
    }

    #[test]
    fn moved_from_sin_pareja_es_borrado() {
        let t = Instant::now();
        let mut c = Coalescer::default();
        c.moved_from(1, n("se_fue"), 42, t);
        assert!(c.take_due(t).is_empty(), "todavía no vence");
        let due = c.take_due(t + MAX_WAIT);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].1.touched.get(n("se_fue")), Some(&false));
        assert!(c.next_deadline().is_none());
    }

    #[test]
    fn movido_entre_carpetas() {
        let t = Instant::now();
        let mut c = Coalescer::default();
        c.moved_from(1, n("x"), 7, t);
        c.moved_to(2, n("x"), 7, t);
        let mut due = c.take_due(t + MAX_WAIT);
        due.sort_by_key(|(wd, _)| *wd);
        assert_eq!(due[0].1.touched.get(n("x")), Some(&false));
        assert_eq!(due[1].1.touched.get(n("x")), Some(&true));
    }

    #[test]
    fn debounce_se_extiende_pero_no_mas_que_max_wait() {
        let t = Instant::now();
        let mut c = Coalescer::default();
        c.touch(1, n("a"), false, t);
        assert_eq!(c.next_deadline(), Some(t + DEBOUNCE));
        c.touch(1, n("a"), false, t + Duration::from_millis(40));
        assert_eq!(c.next_deadline(), Some(t + Duration::from_millis(90)));
        c.touch(1, n("a"), false, t + Duration::from_millis(240));
        assert_eq!(c.next_deadline(), Some(t + MAX_WAIT));
    }
}
