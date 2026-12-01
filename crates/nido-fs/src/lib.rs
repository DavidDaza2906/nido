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
//!   referencias: `Watch` de algo ya vigilado no hace nada y un `Unwatch` lo suelta. El
//!   `inotify_add_watch` corre en un hilo corto aparte (un montaje de red colgado no congela la
//!   UI): `Watch` espera como mucho 15 ms y el `List` siguiente espera en su propio hilo.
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
use nido_core::i18n::{fill, tr};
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

/// Lo más que un listado espera a que se agregue la vigilancia de su carpeta.
const GATE_MAX: Duration = Duration::from_secs(2);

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
            Err(e) => failed(fill(tr("could not create a thread: {e}"), &[("e", &e.to_string())])),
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
            out.send(Event::ListError {
                pane,
                loc,
                err: FsError::Other(tr("nido-fs only lists local folders").into()),
            });
            return;
        };
        let cancel = self.take_pane(pane);
        let (o, l) = (out.clone(), loc.clone());
        // Si la vigilancia de esta carpeta todavía se está agregando, el hilo del listado espera
        // (con tope) antes de leer: así un cambio durante el listado nunca se pierde.
        let gate = self.watcher.as_ref().and_then(|w| w.pending(&dir));
        let c2 = cancel.clone();
        self.spawn(
            "list",
            move || {
                if let Some(g) = gate {
                    let fin = Instant::now() + GATE_MAX;
                    while !g.gate().wait(Duration::from_millis(20)) && !c2.is_cancelled() && Instant::now() < fin {}
                }
                list::list_dir(dir, l, pane, generation, show_hidden, cancel, o)
            },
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
                        text: fill(tr("cannot watch for changes (inotify): {e}"), &[("e", &e.to_string())]),
                    });
                    return;
                }
            }
        }
        if let Some(w) = &mut self.watcher {
            // El `inotify_add_watch` corre en otro hilo (ver `watch::Watcher::watch`).
            w.watch(dir);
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

#[cfg(test)]
mod tests_watch_lento {
    use super::*;

    /// Un `inotify_add_watch` lento (simula un montaje de red colgado) no frena a `handle`, y el
    /// `List` siguiente espera la vigilancia en su hilo: un cambio posterior al listado llega.
    #[test]
    fn add_watch_lento_no_bloquea_handle_y_el_list_espera() {
        let base = std::env::temp_dir().join(format!("nido-fs-lento-w41-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        *watch::TEST_SLOW_ADD.lock().unwrap() = Some(("nido-fs-lento-w41".into(), Duration::from_millis(400)));
        let mut s = FsService::new();
        let (sink, got) = EventSink::collecting();
        let t = Instant::now();
        s.handle(Command::Watch { loc: Location::local(&base) }, &sink);
        s.handle(
            Command::List { pane: PaneId(1), loc: Location::local(&base), show_hidden: true, generation: 1 },
            &sink,
        );
        let ms = t.elapsed();
        assert!(ms < Duration::from_millis(100), "handle bloqueó {ms:?}");
        // El listado no termina antes de que la vigilancia esté puesta.
        let fin = Instant::now() + Duration::from_secs(5);
        while !got.lock().unwrap().iter().any(|e| matches!(e, Event::ListChunk { done: true, .. })) {
            assert!(Instant::now() < fin, "el listado nunca terminó");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(t.elapsed() >= Duration::from_millis(350), "el List no esperó a la vigilancia");
        std::fs::write(base.join("despues"), b"x").unwrap();
        let fin = Instant::now() + Duration::from_secs(5);
        while !got.lock().unwrap().iter().any(|e| matches!(e, Event::Changed { .. })) {
            assert!(Instant::now() < fin, "no llegó el cambio");
            std::thread::sleep(Duration::from_millis(5));
        }
        // Unwatch mientras se agrega: no queda vigilancia colgando.
        let sub = base.join("sub-nido-fs-lento-w41");
        std::fs::create_dir(&sub).unwrap();
        s.handle(Command::Watch { loc: Location::local(&sub) }, &sink);
        s.handle(Command::Unwatch { loc: Location::local(&sub) }, &sink);
        std::thread::sleep(Duration::from_millis(600));
        assert_eq!(s.watched_count(), 1, "solo queda la de la carpeta base");
        // Ir y volver muchas veces a una carpeta que no contesta no apila hilos: el `Watch`
        // siguiente reaprovecha el `inotify_add_watch` en curso, y al final queda vigilada.
        let ida = base.join("ida-nido-fs-lento-w41");
        std::fs::create_dir(&ida).unwrap();
        let hilos = || {
            std::fs::read_dir("/proc/self/task")
                .map(|d| {
                    d.flatten()
                        .filter(|t| {
                            std::fs::read_to_string(t.path().join("comm"))
                                .is_ok_and(|c| c.starts_with("nido-fs-addwat"))
                        })
                        .count()
                })
                .unwrap_or(0)
        };
        for _ in 0..20 {
            s.handle(Command::Watch { loc: Location::local(&ida) }, &sink);
            s.handle(Command::Unwatch { loc: Location::local(&ida) }, &sink);
        }
        s.handle(Command::Watch { loc: Location::local(&ida) }, &sink);
        assert!(hilos() <= 1, "se apilaron {} hilos de inotify_add_watch", hilos());
        std::thread::sleep(Duration::from_millis(600));
        assert_eq!(s.watched_count(), 2, "la base y la de ida");
        *watch::TEST_SLOW_ADD.lock().unwrap() = None;
        s.shutdown();
        let _ = std::fs::remove_dir_all(&base);
    }
}
