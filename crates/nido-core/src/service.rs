//! El trait de los servicios y el enrutador que les reparte comandos.
//!
//! Un servicio recibe comandos en el hilo de la UI y **no puede bloquearlo**: lo que tarde
//! (E/S, D-Bus, procesos) lo hace en sus propios hilos y responde con eventos por el
//! [`EventSink`]. `handle` debe volver en microsegundos.

use crate::command::Command;
use crate::event::EventSink;
use crate::ids::JobId;
use std::collections::HashMap;

pub trait Service {
    /// Nombre para logs (`fs`, `ops`, `trash`…).
    fn name(&self) -> &'static str;

    /// Si este servicio procesa ese comando. El enrutador elige al primero que diga que sí.
    /// `JobAnswer`, `CancelJob` y `Undo` **no** pasan por aquí: van al dueño del trabajo.
    fn handles(&self, cmd: &Command) -> bool;

    /// Procesa el comando. Nunca bloquea.
    fn handle(&mut self, cmd: Command, out: &EventSink);

    /// Se llama al cerrar la app: cancelar trabajos, esperar a los hilos un momento como
    /// máximo, soltar recursos.
    fn shutdown(&mut self) {}
}

/// Reparte cada comando al primer servicio que lo procesa, en orden de registro.
///
/// Recuerda qué servicio recibió cada `Command::Job`, y le manda a ese mismo los `JobAnswer`,
/// `CancelJob` y `Undo` de ese trabajo. Así un trabajo de papelera se cancela y se deshace en
/// `nido-trash` aunque `nido-ops` también procese trabajos.
#[derive(Default)]
pub struct Router {
    services: Vec<Box<dyn Service>>,
    owners: HashMap<JobId, usize>,
}

impl Router {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, s: impl Service + 'static) -> &mut Self {
        self.services.push(Box::new(s));
        self
    }

    /// Devuelve el comando si nadie lo procesó, para que el binario decida (log o aviso).
    pub fn route(&mut self, cmd: Command, out: &EventSink) -> Option<Command> {
        let owned = match &cmd {
            Command::JobAnswer { job, .. } | Command::CancelJob(job) | Command::Undo(job) => {
                Some(self.owners.get(job).copied())
            }
            _ => None,
        };
        let idx = match owned {
            Some(Some(i)) => Some(i),
            Some(None) => None,
            None => self.services.iter().position(|s| s.handles(&cmd)),
        };
        match idx {
            Some(i) => {
                if let Command::Job { id, .. } = &cmd {
                    self.owners.insert(*id, i);
                }
                self.services[i].handle(cmd, out);
                None
            }
            None => {
                log::warn!("ningún servicio procesa {cmd:?}");
                Some(cmd)
            }
        }
    }

    /// Olvida a quién pertenecía un trabajo. El binario lo llama cuando llega `UndoDropped`, o
    /// cuando llega `JobDone` de un trabajo que no avisó `UndoPushed`.
    pub fn forget(&mut self, job: JobId) {
        self.owners.remove(&job);
    }

    pub fn shutdown(&mut self) {
        for s in &mut self.services {
            s.shutdown();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::JobSpec;
    use crate::event::{Event, NoticeLevel};

    struct Svc {
        name: &'static str,
        trash: bool,
    }
    impl Service for Svc {
        fn name(&self) -> &'static str {
            self.name
        }
        fn handles(&self, c: &Command) -> bool {
            matches!(c, Command::Job { spec, .. } if spec.is_trash_job() == self.trash)
        }
        fn handle(&mut self, _: Command, out: &EventSink) {
            out.send(Event::Notice { level: NoticeLevel::Info, text: self.name.into() });
        }
    }

    #[test]
    fn respuestas_van_al_dueno_del_trabajo() {
        let mut r = Router::new();
        r.add(Svc { name: "trash", trash: true });
        r.add(Svc { name: "ops", trash: false });
        let (sink, got) = EventSink::collecting();
        let job = JobId::fresh();
        r.route(Command::Job { id: job, spec: JobSpec::EmptyTrash, origin: None }, &sink);
        r.route(Command::CancelJob(job), &sink);
        r.route(Command::Undo(job), &sink);
        let names: Vec<String> = got
            .lock()
            .unwrap()
            .iter()
            .map(|e| match e {
                Event::Notice { text, .. } => text.clone(),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(names, ["trash", "trash", "trash"]);
        assert!(r.route(Command::CancelJob(JobId::fresh()), &sink).is_some(), "trabajo desconocido");
        assert!(r.route(Command::RefreshDevices, &sink).is_some());
    }
}
