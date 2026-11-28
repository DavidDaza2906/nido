//! # nido-fs
//!
//! Listado progresivo, orden natural, búsqueda, tamaño de carpetas y watcher con inotify.
//!
//! Implementa [`Service`] para el [`Router`](nido_core::Router). `handle` nunca bloquea: el
//! trabajo va a hilos propios y responde con eventos.
//!
//! - `List`: lee la carpeta en un hilo y manda `ListChunk` de ~512 entradas; la primera
//!   tanda sale en menos de 10 ms aunque la carpeta tenga 100k. Un `List` nuevo del mismo panel
//!   cancela el anterior. `mime` queda en `None` (lo completa `nido-open`).
//! - `Watch`/`Unwatch`: inotify con debounce de ~100 ms; muchos cambios seguidos → `rescan`.
//! - `.hidden` de la carpeta marca entradas como ocultas, igual que Dolphin y Nautilus.
//! - Nunca sigue enlaces simbólicos al recorrer (`DirSize`, `Search`).
//!
//! **Ola 0:** solo el esqueleto. W1-1 lo implementa sin tocar `nido-core`.

use nido_core::event::{Event, NoticeLevel};
use nido_core::{Command, EventSink, Service};

#[derive(Default)]
pub struct FsService {
    _private: (),
}

impl FsService {
    pub fn new() -> Self {
        Self::default()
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
        // Esqueleto: avisa en vez de entrar en pánico, para que el binario se pueda probar
        // entero mientras las olas avanzan.
        out.send(Event::Notice {
            level: NoticeLevel::Warning,
            text: format!("fs: todavía no implementado (W1-1): {cmd:?}"),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn esqueleto_no_entra_en_panico() {
        let mut s = FsService::new();
        let (sink, got) = EventSink::collecting();
        s.handle(Command::RefreshDevices, &sink);
        assert_eq!(got.lock().unwrap().len(), 1);
    }
}
