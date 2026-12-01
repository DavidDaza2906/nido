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
//! ## Detalles
//!
//! - Elegir papelera: mismo dispositivo que el home → la del home; si no, `$topdir/.Trash/$uid`
//!   (solo si `.Trash` es carpeta real con sticky bit) o `$topdir/.Trash-$uid`.
//! - Al enviar, el `.trashinfo` se crea con `O_EXCL` para reservar el nombre, y el archivo se
//!   mueve con `renameat2(RENAME_NOREPLACE)`. Las carpetas se anotan en `directorysizes`.
//! - Restaurar con un original ya existente manda `JobConflict` y espera `JobAnswer`.
//! - `Watch` usa inotify en un hilo propio (bloqueado en `poll`, cero CPU en reposo) y manda
//!   `Changed` con un `Diff`. Solo vigila las papeleras que existen al empezar.
//! - Los tests usan [`TrashConfig::with_roots`]: nunca la papelera real.

mod dirs;
mod fsops;
mod info;
mod jobs;
mod scan;
mod watch;

pub use dirs::{TrashConfig, TrashDir};
pub use info::{decode_path, encode_path, format_date, parse_date};

use jobs::Shared;
use nido_core::event::{Event, NoticeLevel};
use nido_core::i18n::{fill, tr};
use nido_core::{Command, EventSink, FsError, Location, Service};
use std::sync::Arc;

/// Cuántas entradas lleva cada `ListChunk`.
const CHUNK: usize = 500;

pub struct TrashService {
    shared: Arc<Shared>,
    watcher: Option<watch::Watcher>,
}

impl TrashService {
    /// Con la papelera real del usuario (`$XDG_DATA_HOME/Trash` y las de sus particiones).
    pub fn new() -> Self {
        Self::with_config(TrashConfig::from_env())
    }

    /// Con raíces explícitas. Los tests usan esto para no tocar la papelera real.
    pub fn with_config(cfg: TrashConfig) -> Self {
        TrashService { shared: Shared::new(cfg), watcher: None }
    }
}

impl Default for TrashService {
    fn default() -> Self {
        Self::new()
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
        match cmd {
            Command::List { pane, loc: Location::Trash, generation, .. } => {
                let cfg = self.shared.cfg.clone();
                let o = out.clone();
                let ready = self.watcher.as_ref().map(|w| w.ready.clone());
                let r = std::thread::Builder::new().name("trash-list".into()).spawn(move || {
                    // Contrato de `List`: si hay `Watch`, vigilar antes de leer.
                    if let Some(r) = ready {
                        r.wait(std::time::Duration::from_secs(2));
                    }
                    let entries = scan::scan_all(&cfg.known_dirs());
                    let mut chunks = entries.chunks(CHUNK).peekable();
                    if chunks.peek().is_none() {
                        o.send(Event::ListChunk {
                            pane,
                            loc: Location::Trash,
                            generation,
                            entries: vec![],
                            done: true,
                        });
                    }
                    while let Some(c) = chunks.next() {
                        o.send(Event::ListChunk {
                            pane,
                            loc: Location::Trash,
                            generation,
                            entries: c.to_vec(),
                            done: chunks.peek().is_none(),
                        });
                    }
                });
                if let Err(e) = r {
                    out.send(Event::ListError {
                        pane,
                        loc: Location::Trash,
                        err: FsError::Other(fill(tr("could not create the thread: {e}"), &[("e", &e.to_string())])),
                    });
                }
            }
            Command::Watch { loc: Location::Trash } => {
                if self.watcher.is_none() {
                    match watch::Watcher::start(&self.shared.cfg, out) {
                        Ok(w) => self.watcher = Some(w),
                        Err(e) => out.send(Event::Notice {
                            level: NoticeLevel::Warning,
                            text: fill(tr("trash: cannot watch the trash: {e}"), &[("e", &e.to_string())]),
                        }),
                    }
                }
            }
            Command::Unwatch { loc: Location::Trash } => {
                self.watcher = None; // `Drop` avisa al hilo para que termine
            }
            Command::Job { id, spec, origin } if spec.is_trash_job() => self.shared.start_job(id, spec, origin, out),
            Command::JobAnswer { job, answer, apply_to_all } => self.shared.answer(job, answer, apply_to_all),
            Command::CancelJob(job) => self.shared.cancel(job),
            Command::Undo(job) => self.shared.undo(job, out),
            other => out.send(Event::Notice {
                level: NoticeLevel::Warning,
                text: fill(tr("trash: unexpected command: {cmd}"), &[("cmd", &format!("{other:?}"))]),
            }),
        }
    }

    fn shutdown(&mut self) {
        self.watcher = None;
        self.shared.shutdown();
    }
}
