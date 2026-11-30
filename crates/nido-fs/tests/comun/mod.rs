//! Ayudas compartidas por los tests de integración: carpeta temporal propia (sin `tempfile`) y
//! un sumidero de eventos con canal.

#![allow(dead_code)]

pub mod adversario;

use nido_core::config::{Config, Layout};
use nido_core::{Event, EventSink, Location, PaneId, State};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

/// Carpeta bajo `std::env::temp_dir()` que se borra al soltarla. Solo borra lo que creó.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(tag: &str) -> TempDir {
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!("nido-fs-test-{}-{n}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).expect("crear carpeta temporal");
        TempDir(p)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let p = self.0.join(name);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).expect("crear subcarpeta");
        }
        std::fs::write(&p, bytes).expect("escribir archivo");
        p
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        // Solo dentro del temporal del sistema, por si acaso.
        if self.0.starts_with(std::env::temp_dir()) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

/// Un sumidero que manda cada evento (con la hora de llegada) por un canal.
pub fn canal() -> (EventSink, Receiver<(Instant, Event)>) {
    let (tx, rx) = channel();
    (EventSink::new(move |e| drop(tx.send((Instant::now(), e)))), rx)
}

/// Espera el primer evento que cumpla `f`, descartando los demás. Falla tras `t`.
pub fn esperar(rx: &Receiver<(Instant, Event)>, t: Duration, mut f: impl FnMut(&Event) -> bool) -> Event {
    let fin = Instant::now() + t;
    loop {
        let left = fin.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok((_, e)) if f(&e) => return e,
            Ok(_) => {}
            Err(RecvTimeoutError::Timeout) => panic!("no llegó el evento esperado en {t:?}"),
            Err(RecvTimeoutError::Disconnected) => panic!("canal cerrado"),
        }
    }
}

/// Recoge eventos hasta que `f` diga que basta. Devuelve todos (con hora).
pub fn recoger(
    rx: &Receiver<(Instant, Event)>,
    t: Duration,
    mut basta: impl FnMut(&Event) -> bool,
) -> Vec<(Instant, Event)> {
    let fin = Instant::now() + t;
    let mut v = Vec::new();
    loop {
        let left = fin.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok((at, e)) => {
                let stop = basta(&e);
                v.push((at, e));
                if stop {
                    return v;
                }
            }
            Err(_) => panic!("no terminó en {t:?}; llegaron {} eventos", v.len()),
        }
    }
}

/// Estado con un panel en `dir` y su generación nueva.
pub fn estado(dir: &Path) -> (State, PaneId, u64) {
    let mut s = State::new(Location::local(dir), Config::default(), Layout::default());
    let pane = s.windows[0].pane().id;
    let g = s.windows[0].pane_mut().reset_listing();
    (s, pane, g)
}

pub fn es_fin(pane: PaneId, generation: u64) -> impl FnMut(&Event) -> bool {
    move |e| {
        matches!(e, Event::ListChunk { pane: p, generation: g, done: true, .. } if *p == pane && *g == generation)
            || matches!(e, Event::ListError { pane: p, .. } if *p == pane)
    }
}
