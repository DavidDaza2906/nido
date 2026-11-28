//! # nido-trash
//!
//! Papelera según la especificación freedesktop.org.
//!
//! Implementa [`Service`] para el [`Router`](nido_core::Router). `handle` nunca bloquea: el
//! trabajo va a hilos propios y responde con eventos.
//!
//! - `$XDG_DATA_HOME/Trash` y `$topdir/.Trash-$uid` (o `$topdir/.Trash/$uid`) por partición.
//! - `.trashinfo` con la ruta original codificada en URL y la fecha, como Dolphin y Nautilus,
//!   para que las tres apps vean la misma papelera.
//! - También lista `Location::Trash` (entradas de todas las papeleras juntas): por eso
//!   **debe registrarse en el `Router` antes que `nido-fs`**. También vigila la papelera
//!   (`Watch { loc: Trash }`) y manda `Changed { loc: Trash }`.
//! - Cada `Entry` de la papelera trae `trash: Some(TrashInfo { original, deleted })`; `name` es
//!   el nombre original y `path` la ruta dentro de `…/Trash/files/`.
//! - Deshacer "mandar a la papelera" = restaurar: lo hace este servicio con su propio diario
//!   (`UndoPushed` al terminar un `Trash`).
//!
//! **Ola 0:** solo el esqueleto. W1-3 lo implementa sin tocar `nido-core`.

use nido_core::event::{Event, NoticeLevel};
use nido_core::{Command, EventSink, Location, Service};

#[derive(Default)]
pub struct TrashService {
    _private: (),
}

impl TrashService {
    pub fn new() -> Self {
        Self::default()
    }
}

impl Service for TrashService {
    fn name(&self) -> &'static str {
        "trash"
    }

    fn handles(&self, cmd: &Command) -> bool {
        // JobAnswer, CancelJob y Undo de sus trabajos le llegan por el Router (dueño del JobId).
        matches!(cmd, Command::Job { spec, .. } if spec.is_trash_job())
            || matches!(
                cmd,
                Command::List { loc: Location::Trash, .. }
                    | Command::Watch { loc: Location::Trash }
                    | Command::Unwatch { loc: Location::Trash }
            )
    }

    fn handle(&mut self, cmd: Command, out: &EventSink) {
        // Esqueleto: avisa en vez de entrar en pánico, para que el binario se pueda probar
        // entero mientras las olas avanzan.
        out.send(Event::Notice {
            level: NoticeLevel::Warning,
            text: format!("trash: todavía no implementado (W1-3): {cmd:?}"),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn esqueleto_no_entra_en_panico() {
        let mut s = TrashService::new();
        let (sink, got) = EventSink::collecting();
        s.handle(Command::RefreshDevices, &sink);
        assert_eq!(got.lock().unwrap().len(), 1);
    }
}
