//! # nido-actions
//!
//! Implementa cada id de [`BUILTIN`](nido_core::action::BUILTIN) como una acción del
//! [`Registry`]. Solo usa `nido-core`: muta el `State` y manda `Command`s por el `Ctx`.
//!
//! Reglas para W2-9:
//! - Cada acción usa `ctx.target_pane(args)` (no el panel con foco) y respeta la convención de
//!   argumentos de destino de `nido_core::action`.
//! - Las que navegan mandan `pane.list_command()` después de `pane.navigate(..)`, y si la
//!   ubicación es `Device`/`Remote`, mandan `Mount`/`Connect` en su lugar.
//! - `enabled()` refleja si tiene sentido ahora (pegar sin portapapeles, deshacer sin
//!   `State::undo`, operaciones de escritura en la papelera).
//! - Cada acción tiene un test de estado antes/después con `CommandSink::collecting()`.
//!
//! **Ola 0:** solo la firma. W2-9 implementa.

use nido_core::action::Registry;

/// Registra todas las acciones integradas. Falla (en tests) si falta alguna de `BUILTIN` o si
/// registra un id que no está ahí.
pub fn register_builtin(_r: &mut Registry) {
    todo!("W2-9")
}
