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
//! **Ola 0:** solo el esqueleto. W1-4 lo implementa sin tocar `nido-core`.

use nido_core::event::{Event, NoticeLevel};
use nido_core::{Command, EventSink, Service};

#[derive(Default)]
pub struct OpenService {
    _private: (),
}

impl OpenService {
    pub fn new() -> Self {
        Self::default()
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
        // Esqueleto: avisa en vez de entrar en pánico, para que el binario se pueda probar
        // entero mientras las olas avanzan.
        out.send(Event::Notice {
            level: NoticeLevel::Warning,
            text: format!("open: todavía no implementado (W1-4): {cmd:?}"),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn esqueleto_no_entra_en_panico() {
        let mut s = OpenService::new();
        let (sink, got) = EventSink::collecting();
        s.handle(Command::RefreshDevices, &sink);
        assert_eq!(got.lock().unwrap().len(), 1);
    }
}
