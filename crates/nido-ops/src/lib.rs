//! # nido-ops
//!
//! Cola de trabajos: copiar, mover, enlazar, borrar, renombrar, crear, comprimir, extraer, permisos, deshacer.
//!
//! Implementa [`Service`] para el [`Router`](nido_core::Router). `handle` nunca bloquea: el
//! trabajo va a hilos propios y responde con eventos.
//!
//! - Un hilo por trabajo, máximo 2 a la vez por disco de destino; el resto espera en cola.
//! - Copiar entre discos: por bloques, con progreso por bytes, `copy_file_range` cuando se
//!   puede; conserva permisos y fechas. Mover en el mismo disco = `rename(2)`.
//! - Conflictos: manda `JobConflict` y espera `JobAnswer` sin bloquear a los demás trabajos.
//! - Cancelar no deja archivos a medias: se copia a `.nombre.nido-part` y se renombra al final.
//! - Diario de deshacer: copiar → borrar lo copiado; mover/renombrar → al revés;
//!   crear → borrar; papelera → restaurar (con `nido-trash`). Borrar para siempre no se deshace.
//! - `Extract`/`Compress` llaman a `bsdtar` (sin shell).
//!
//! **Ola 0:** solo el esqueleto. W1-2 lo implementa sin tocar `nido-core`.

use nido_core::event::{Event, NoticeLevel};
use nido_core::{Command, EventSink, Service};

#[derive(Default)]
pub struct OpsService {
    _private: (),
}

impl OpsService {
    pub fn new() -> Self {
        Self::default()
    }
}

impl Service for OpsService {
    fn name(&self) -> &'static str {
        "ops"
    }

    fn handles(&self, cmd: &Command) -> bool {
        // JobAnswer, CancelJob y Undo de sus trabajos le llegan por el Router (dueño del JobId).
        matches!(cmd, Command::Job { spec, .. } if !spec.is_trash_job())
    }

    fn handle(&mut self, cmd: Command, out: &EventSink) {
        // Esqueleto: avisa en vez de entrar en pánico, para que el binario se pueda probar
        // entero mientras las olas avanzan.
        out.send(Event::Notice {
            level: NoticeLevel::Warning,
            text: format!("ops: todavía no implementado (W1-2): {cmd:?}"),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn esqueleto_no_entra_en_panico() {
        let mut s = OpsService::new();
        let (sink, got) = EventSink::collecting();
        s.handle(Command::RefreshDevices, &sink);
        assert_eq!(got.lock().unwrap().len(), 1);
    }
}
