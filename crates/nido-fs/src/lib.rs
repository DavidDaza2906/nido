//! # nido-fs
//!
//! Listado progresivo, búsqueda, tamaño de carpetas y watcher con inotify.
//!
//! Implementa [`Service`] para el [`Router`](nido_core::Router). `handle` nunca bloquea: el
//! trabajo va a hilos propios y responde con eventos.
//!
//! - `List`: lee la carpeta en un hilo y manda `ListChunk` de [`CHUNK`] entradas con la
//!   `generation` del comando; la última lleva `done: true`. Un `List` o `Search` nuevo del
//!   mismo panel cancela el anterior. Sin `show_hidden` no se mandan las ocultas. `mime` queda
//!   en `None` (lo completa `nido-open`). El orden lo pone `State` (orden natural de
//!   `nido_core::sort`); aquí llegan en el orden de `readdir`.
//! - `Watch`/`Unwatch`: inotify con debounce de [`DEBOUNCE`] (como mucho [`MAX_WAIT`]);
//!   renombres emparejados por cookie; muchos cambios seguidos → `rescan`. Sin conteo de
//!   referencias: `Watch` de algo ya vigilado no hace nada y un `Unwatch` lo suelta.
//! - `Search`: recorrido a lo ancho bajo la carpeta, por nombre sin mayúsculas ni acentos.
//! - `DirSize`: total de lo que hay dentro, con progreso cada 100 ms.
//! - `.hidden` de la carpeta marca entradas como ocultas, igual que Dolphin y Nautilus.
//! - Nunca sigue enlaces simbólicos al recorrer (`DirSize`, `Search`).

mod entry;
mod list;
mod watch;

pub use list::CHUNK;
pub use watch::{DEBOUNCE, MAX_WAIT, RESCAN_LIMIT};

use list::Cancel;
use nido_core::event::{Event, NoticeLevel};
use nido_core::ids::PaneId;
use nido_core::{Command, EventSink, FsError, Location, Service};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Lo más que `shutdown` espera a los hilos de trabajo.
const SHUTDOWN_WAIT: Duration = Duration::from_millis(200);

#[derive(Default)]
pub struct FsService {
    /// Cancelación del listado o búsqueda en curso de cada panel.
    panes: HashMap<PaneId, Cancel>,
    /// Hilos de trabajo vivos (se limpian los terminados en cada `handle`).
    threads: Vec<JoinHandle<()>>,
    /// Se enciende al cerrar: corta todos los hilos.
    stop: Arc<AtomicBool>,
    /// Se crea con el primer `Watch`.
    watcher: Option<watch::Watcher>,
}

impl FsService {
    pub fn new() -> Self {
        Self::default()
    }

    /// Cuántos hilos de trabajo siguen vivos (sin contar el del watcher). Para tests.
    pub fn busy_threads(&mut self) -> usize {
        self.threads.retain(|t| !t.is_finished());
        self.threads.len()
    }

    /// Cuántas carpetas se vigilan ahora. Para tests.
    pub fn watched_count(&self) -> usize {
        self.watcher.as_ref().map_or(0, watch::Watcher::watched_count)
    }

    /// Arranca un hilo de trabajo. Si el sistema no deja crear hilos, llama a `failed`.
    fn spawn(&mut self, name: &str, f: impl FnOnce() + Send + 'static, failed: impl FnOnce(String)) {
        self.threads.retain(|t| !t.is_finished());
        match std::thread::Builder::new().name(format!("nido-fs-{name}")).spawn(f) {
            Ok(t) => self.threads.push(t),
            Err(e) => failed(format!("no se pudo crear un hilo: {e}")),
        }
    }

    /// Cancela lo que corría en `pane` y devuelve la cancelación del trabajo nuevo.
    fn take_pane(&mut self, pane: PaneId) -> Cancel {
        let c = Cancel::new(self.stop.clone());
        if let Some(old) = self.panes.insert(pane, c.clone()) {
            old.cancel();
        }
        c
    }

    fn list(&mut self, pane: PaneId, loc: Location, show_hidden: bool, generation: u64, out: &EventSink) {
        if let Location::Search { root, query } = loc {
            return self.search(pane, root, query, show_hidden, generation, out);
        }
        let Some(dir) = list::local_dir(&loc).map(|p| p.to_path_buf()) else {
            out.send(Event::ListError { pane, loc, err: FsError::Other("nido-fs solo lista carpetas locales".into()) });
            return;
        };
        let cancel = self.take_pane(pane);
        let (o, l) = (out.clone(), loc.clone());
        self.spawn(
            "list",
            move || list::list_dir(dir, l, pane, generation, show_hidden, cancel, o),
            |text| out.send(Event::ListError { pane, loc, err: FsError::Other(text) }),
        );
    }

    fn search(
        &mut self,
        pane: PaneId,
        root: PathBuf,
        query: String,
        show_hidden: bool,
        generation: u64,
        out: &EventSink,
    ) {
        let cancel = self.take_pane(pane);
        let loc = Location::Search { root: root.clone(), query: query.clone() };
        let o = out.clone();
        self.spawn(
            "search",
            move || list::search(root, query, pane, generation, show_hidden, cancel, o),
            |text| out.send(Event::ListError { pane, loc, err: FsError::Other(text) }),
        );
    }

    fn watch(&mut self, loc: &Location, out: &EventSink) {
        let Location::Local(dir) = loc else {
            // `State::watched` traduce las búsquedas a su carpeta; aquí no hay nada que hacer.
            log::debug!("fs: Watch ignorado para {loc:?}");
            return;
        };
        if self.watcher.is_none() {
            match watch::Watcher::start(out.clone(), self.stop.clone()) {
                Ok(w) => self.watcher = Some(w),
                Err(e) => {
                    out.send(Event::Notice {
                        level: NoticeLevel::Warning,
                        text: format!("no se pueden vigilar cambios (inotify): {e}"),
                    });
                    return;
                }
            }
        }
        if let Some(w) = &mut self.watcher
            && let Err(e) = w.watch(dir)
        {
            // Lo normal: se acabó `max_user_watches` (se avisa) o la carpeta no existe (de eso
            // ya avisa el listado).
            let level = if e.raw_os_error() == Some(libc::ENOSPC) { NoticeLevel::Warning } else { NoticeLevel::Info };
            out.send(Event::Notice { level, text: format!("no se vigilan cambios en {}: {e}", dir.display()) });
        }
    }

    fn unwatch(&mut self, loc: &Location) {
        if let (Location::Local(dir), Some(w)) = (loc, &mut self.watcher) {
            w.unwatch(dir);
        }
    }
}

impl Service for FsService {
    fn name(&self) -> &'static str {
        "fs"
    }

    fn handles(&self, cmd: &Command) -> bool {
        // La papelera la atiende nido-trash (que va antes en el Router); igual se excluye aquí.
        match cmd {
            Command::List { loc, .. } | Command::Watch { loc } | Command::Unwatch { loc } => !matches!(
                loc,
                nido_core::Location::Trash | nido_core::Location::Device(_) | nido_core::Location::Remote(_)
            ),
            Command::Search { .. } | Command::DirSize { .. } => true,
            _ => false,
        }
    }

    fn handle(&mut self, cmd: Command, out: &EventSink) {
        match cmd {
            Command::List { pane, loc, show_hidden, generation } => self.list(pane, loc, show_hidden, generation, out),
            Command::Search { pane, root, query, show_hidden, generation } => {
                self.search(pane, root, query, show_hidden, generation, out)
            }
            Command::Watch { loc } => self.watch(&loc, out),
            Command::Unwatch { loc } => self.unwatch(&loc),
            Command::DirSize { reply, paths } => {
                let cancel = Cancel::new(self.stop.clone());
                let o = out.clone();
                self.spawn(
                    "dirsize",
                    move || list::dir_size(reply, paths, cancel, o),
                    |text| out.send(Event::Notice { level: NoticeLevel::Error, text }),
                );
            }
            other => log::warn!("fs: comando que no es mío: {other:?}"),
        }
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(mut w) = self.watcher.take() {
            w.stop();
        }
        let until = Instant::now() + SHUTDOWN_WAIT;
        let mut stuck = Vec::new();
        for t in std::mem::take(&mut self.threads) {
            // Los hilos miran la bandera seguido; uno trabado en E/S (NFS caído) se abandona,
            // pero se queda en la lista para que `busy_threads` lo cuente.
            while !t.is_finished() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(2));
            }
            if t.is_finished() {
                let _ = t.join();
            } else {
                stuck.push(t);
            }
        }
        self.threads = stuck;
        self.panes.clear();
    }
}

impl Drop for FsService {
    fn drop(&mut self) {
        // Sin esperar a los hilos de trabajo: solo se les avisa que paren. El watcher se detiene
        // (y se espera, es instantáneo) en su propio `Drop`.
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comando_ajeno_no_entra_en_panico() {
        let mut s = FsService::new();
        let (sink, got) = EventSink::collecting();
        s.handle(Command::RefreshDevices, &sink);
        assert!(got.lock().unwrap().is_empty());
    }

    #[test]
    fn no_atiende_papelera_ni_dispositivos() {
        let s = FsService::new();
        assert!(!s.handles(&Command::Watch { loc: Location::Trash }));
        assert!(s.handles(&Command::Watch { loc: Location::local("/tmp") }));
    }
}
