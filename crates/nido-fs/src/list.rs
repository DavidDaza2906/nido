//! Trabajo que corre en hilos propios: listado progresivo, búsqueda recursiva y tamaño de
//! carpetas. Cada función recibe un [`Cancel`] y lo consulta seguido; cuando se cancela vuelve
//! sin mandar nada más.

use crate::entry::{from_metadata, hidden_names, is_hidden, without_metadata};
use nido_core::event::{Event, NoticeLevel};
use nido_core::i18n::{fill, tr};
use nido_core::ids::{PaneId, ReplyId};
use nido_core::sort::fold_str;
use nido_core::{Entry, EventSink, FsError, Location};
use std::collections::{HashSet, VecDeque};
use std::fs::{self, DirEntry};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Entradas por tanda de `ListChunk`.
pub const CHUNK: usize = 512;

/// Cada cuánto se manda lo que haya (búsqueda y tamaño de carpetas) aunque la tanda no esté llena.
const PROGRESS_EVERY: Duration = Duration::from_millis(100);

/// Bandera de cancelación: la del comando (un `List` nuevo del mismo panel) y la global (cierre).
#[derive(Clone)]
pub struct Cancel {
    own: Arc<AtomicBool>,
    global: Arc<AtomicBool>,
}

impl Cancel {
    pub fn new(global: Arc<AtomicBool>) -> Self {
        Cancel { own: Arc::new(AtomicBool::new(false)), global }
    }

    pub fn cancel(&self) {
        self.own.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.own.load(Ordering::Relaxed) || self.global.load(Ordering::Relaxed)
    }
}

/// Arma la entrada a partir de un `DirEntry` (el `lstat` se hace relativo a la carpeta abierta,
/// que es más barato que con la ruta entera). `None` si desapareció entre `readdir` y `lstat`.
fn entry_of(de: &DirEntry, name: std::ffi::OsString, hidden: bool) -> Option<Entry> {
    let path = de.path();
    match de.metadata() {
        Ok(md) => Some(from_metadata(path, name, &md, hidden)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(_) => Some(without_metadata(path, name, de.file_type().ok(), hidden)),
    }
}

/// Lista `dir` y manda tandas de [`CHUNK`] entradas. La última lleva `done: true` (aunque vaya
/// vacía). Si la carpeta no se puede abrir manda `ListError`.
pub fn list_dir(
    dir: PathBuf,
    loc: Location,
    pane: PaneId,
    generation: u64,
    show_hidden: bool,
    cancel: Cancel,
    out: EventSink,
) {
    let rd = match fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(e) => {
            if !cancel.is_cancelled() {
                out.send(Event::ListError { pane, loc, err: FsError::from_io(&e, &dir) });
            }
            return;
        }
    };
    let listed = hidden_names(&dir);
    let mut chunk = Vec::with_capacity(CHUNK);
    for de in rd {
        if cancel.is_cancelled() {
            return;
        }
        let de = match de {
            Ok(de) => de,
            Err(e) => {
                // La carpeta se rompió a mitad (desapareció, E/S): se entrega lo que hay y se avisa.
                out.send(Event::Notice {
                    level: NoticeLevel::Warning,
                    text: fill(
                        tr("could not read all of {path}: {e}"),
                        &[("path", &dir.display().to_string()), ("e", &e.to_string())],
                    ),
                });
                break;
            }
        };
        let name = de.file_name();
        let hidden = is_hidden(&name, &listed);
        if hidden && !show_hidden {
            continue;
        }
        if let Some(e) = entry_of(&de, name, hidden) {
            chunk.push(e);
        }
        if chunk.len() == CHUNK {
            let entries = std::mem::replace(&mut chunk, Vec::with_capacity(CHUNK));
            out.send(Event::ListChunk { pane, loc: loc.clone(), generation, entries, done: false });
        }
    }
    if !cancel.is_cancelled() {
        out.send(Event::ListChunk { pane, loc, generation, entries: chunk, done: true });
    }
}

/// Busca por nombre (sin distinguir mayúsculas ni acentos, [`fold_str`]) bajo `root`, a lo
/// ancho: primero lo más cercano. No sigue enlaces ni entra en ocultas si `!show_hidden`.
/// Manda tandas de hasta [`CHUNK`] resultados o lo que haya cada 100 ms.
pub fn search(
    root: PathBuf,
    query: String,
    pane: PaneId,
    generation: u64,
    show_hidden: bool,
    cancel: Cancel,
    out: EventSink,
) {
    let loc = Location::Search { root: root.clone(), query: query.clone() };
    let needle = fold_str(query.trim());
    if let Err(e) = fs::symlink_metadata(&root) {
        if !cancel.is_cancelled() {
            out.send(Event::ListError { pane, loc, err: FsError::from_io(&e, &root) });
        }
        return;
    }
    let mut found = Vec::new();
    let mut last_send = Instant::now();
    let mut queue = VecDeque::from([root]);
    let mut seen = 0usize;
    while !needle.is_empty()
        && let Some(dir) = queue.pop_front()
    {
        // Las carpetas que no se pueden abrir (permisos) se saltan en silencio, como `find`.
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        let listed = hidden_names(&dir);
        for de in rd.flatten() {
            seen += 1;
            if seen.is_multiple_of(64) && cancel.is_cancelled() {
                return;
            }
            let name = de.file_name();
            let hidden = is_hidden(&name, &listed);
            if hidden && !show_hidden {
                continue;
            }
            // `file_type` sale de `readdir` (sin `stat`) y no sigue enlaces.
            if de.file_type().is_ok_and(|t| t.is_dir()) {
                queue.push_back(de.path());
            }
            if fold_str(&name.to_string_lossy()).contains(&needle)
                && let Some(e) = entry_of(&de, name, hidden)
            {
                found.push(e);
            }
            if found.len() >= CHUNK || (!found.is_empty() && last_send.elapsed() >= PROGRESS_EVERY) {
                if cancel.is_cancelled() {
                    return;
                }
                let entries = std::mem::take(&mut found);
                out.send(Event::ListChunk { pane, loc: loc.clone(), generation, entries, done: false });
                last_send = Instant::now();
            }
        }
    }
    if !cancel.is_cancelled() {
        out.send(Event::ListChunk { pane, loc, generation, entries: found, done: true });
    }
}

/// Acumulado de [`dir_size`].
#[derive(Default)]
struct Totals {
    bytes: u64,
    files: u64,
    dirs: u64,
    /// `(dev, ino)` de archivos con más de un enlace duro: se cuentan una sola vez, como `du`.
    hard: HashSet<(u64, u64)>,
}

impl Totals {
    fn add(&mut self, md: &fs::Metadata) {
        if md.is_dir() {
            self.dirs += 1;
            return;
        }
        if md.nlink() > 1 && !self.hard.insert((md.dev(), md.ino())) {
            return;
        }
        self.files += 1;
        self.bytes += md.len();
    }
}

/// Tamaño total de `paths`, recorriendo sin seguir enlaces. Cuenta lo que hay **dentro** de
/// cada carpeta pedida (la carpeta pedida en sí no suma a `dirs`); un archivo pedido suma como
/// archivo. Manda progreso cada 100 ms y el total con `done: true`.
pub fn dir_size(reply: ReplyId, paths: Vec<PathBuf>, cancel: Cancel, out: EventSink) {
    let mut t = Totals::default();
    let mut stack: Vec<PathBuf> = Vec::new();
    for p in paths {
        match fs::symlink_metadata(&p) {
            Ok(md) if md.is_dir() => stack.push(p),
            Ok(md) => t.add(&md),
            Err(_) => {}
        }
    }
    let mut last_send = Instant::now();
    let mut seen = 0usize;
    while let Some(dir) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for de in rd.flatten() {
            seen += 1;
            if seen.is_multiple_of(256) {
                if cancel.is_cancelled() {
                    return;
                }
                if last_send.elapsed() >= PROGRESS_EVERY {
                    out.send(Event::DirSize { reply, bytes: t.bytes, files: t.files, dirs: t.dirs, done: false });
                    last_send = Instant::now();
                }
            }
            let Ok(md) = de.metadata() else { continue };
            if md.is_dir() {
                stack.push(de.path());
            }
            t.add(&md);
        }
    }
    if !cancel.is_cancelled() {
        out.send(Event::DirSize { reply, bytes: t.bytes, files: t.files, dirs: t.dirs, done: true });
    }
}

/// La carpeta local de una ubicación que lista `nido-fs`.
pub fn local_dir(loc: &Location) -> Option<&Path> {
    match loc {
        Location::Local(p) => Some(p),
        _ => None,
    }
}
