//! # nido-ops
//!
//! Cola de trabajos: copiar, mover, enlazar, borrar, renombrar, crear, comprimir, extraer, permisos,
//! descargar, deshacer.
//!
//! Implementa [`Service`] para el [`Router`](nido_core::Router). `handle` nunca bloquea: el
//! trabajo va a hilos propios y responde con eventos.
//!
//! - Un hilo por trabajo, máximo 2 a la vez por disco de destino ([`OpsConfig::max_per_device`]);
//!   el resto espera en cola (por orden de `JobId`) sin gastar CPU.
//! - Copiar entre discos: por bloques de 1 MiB, con progreso por bytes (como mucho ~10 eventos por
//!   segundo), `copy_file_range` cuando se puede; conserva permisos y fechas. Mover en el mismo
//!   disco = `rename(2)` (con `RENAME_NOREPLACE` para no pisar nada por carrera); entre discos =
//!   copiar y después borrar el origen.
//! - Conflictos: manda `JobConflict` y espera `JobAnswer` sin bloquear a los demás trabajos.
//!   "Aplicar a todos" deja la respuesta fija para el resto del trabajo.
//! - Cancelar no deja archivos a medias: cada archivo se copia a `.nombre.<id>.nido-part` y se
//!   renombra al final; además se deshace lo que ya se había hecho del elemento en curso.
//! - Diario de deshacer: copiar → borrar lo copiado; mover/renombrar → al revés; crear → borrar;
//!   permisos → los de antes. Borrar para siempre no se deshace. El deshacer corre como un trabajo
//!   con **el mismo `JobId`** (así el `Router` le sigue mandando `CancelJob`) y al terminar avisa
//!   `UndoDropped`.
//! - `Extract`/`Compress` llaman a `bsdtar` (o `tar`, `unzip`, `zip`, `7z` si no está) y
//!   `Download` a `curl`, siempre sin shell. Si no hay ninguno, el trabajo falla con un mensaje
//!   que dice qué instalar.

mod names;
mod run;
mod tools;

use nido_core::event::{Event, JobResult, NoticeLevel};
use nido_core::i18n::{fill, tr};
use nido_core::state::{JobKind, JobView};
use nido_core::{Command, EventSink, FsError, JobId, Service, WindowId};
use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use nido_core::command::{ConflictAnswer, JobSpec};
use run::{Run, UndoOp};

/// Ajustes del servicio. `Default` es lo que usa la app; los tests cambian rutas y tiempos.
#[derive(Clone, Debug)]
pub struct OpsConfig {
    /// Trabajos a la vez por disco de destino.
    pub max_per_device: usize,
    /// Cuántos trabajos se pueden deshacer; al pasarse se descarta el más viejo (`UndoDropped`).
    pub undo_limit: usize,
    /// Dónde buscar `bsdtar`, `curl`… (formato de `$PATH`). `None` = el `$PATH` del proceso.
    pub search_path: Option<OsString>,
    /// Intervalo mínimo entre dos `JobProgress` del mismo trabajo.
    pub progress_interval: Duration,
    /// Solo para pruebas: pausa después de cada bloque copiado, para poder cancelar a mitad de
    /// un archivo de forma determinista. `None` en la app.
    pub chunk_pause: Option<Duration>,
}

impl Default for OpsConfig {
    fn default() -> Self {
        OpsConfig {
            max_per_device: 2,
            undo_limit: 50,
            search_path: None,
            progress_interval: Duration::from_millis(100),
            chunk_pause: None,
        }
    }
}

pub struct OpsService {
    shared: Arc<Shared>,
}

impl Default for OpsService {
    fn default() -> Self {
        Self::with_config(OpsConfig::default())
    }
}

impl OpsService {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_config(cfg: OpsConfig) -> Self {
        OpsService {
            shared: Arc::new(Shared {
                cfg,
                jobs: Mutex::new(HashMap::new()),
                jobs_cv: Condvar::new(),
                journal: Mutex::new(VecDeque::new()),
                sched: Mutex::new(HashMap::new()),
                sched_cv: Condvar::new(),
            }),
        }
    }

    /// Trabajos en curso o en cola (para tests y para el binario al cerrar).
    pub fn active_jobs(&self) -> usize {
        lock(&self.shared.jobs).len()
    }

    /// Trabajos que se pueden deshacer ahora, del más viejo al más nuevo.
    pub fn undoable(&self) -> Vec<JobId> {
        lock(&self.shared.journal).iter().map(|(id, _)| *id).collect()
    }

    fn start(&mut self, id: JobId, work: Work, kind: JobKind, origin: Option<WindowId>, out: &EventSink) {
        let ctl = Arc::new(Ctl::default());
        {
            let mut jobs = lock(&self.shared.jobs);
            if jobs.contains_key(&id) {
                drop(jobs);
                out.send(Event::JobDone {
                    job: id,
                    kind,
                    result: JobResult::Failed(FsError::Other(tr("a job with that id already exists").into())),
                });
                return;
            }
            jobs.insert(id, ctl.clone());
        }
        let view = JobView {
            id,
            kind,
            origin,
            done_bytes: 0,
            total_bytes: None,
            done_items: 0,
            total_items: None,
            current: None,
            speed: None,
            waiting: false,
        };
        out.send(Event::JobStarted(view.clone()));
        let shared = self.shared.clone();
        let out2 = out.clone();
        let spawned = std::thread::Builder::new()
            .name(format!("nido-ops-{}", id.0))
            // Copiar, medir y borrar recorren por recursión: un árbol de ~2000 niveles (lo más
            // que cabe en `PATH_MAX` con nombres de una letra) desbordaba 8 MiB en compilación de
            // depuración y abortaba el proceso entero. Es memoria virtual: no se toca si no se usa.
            .stack_size(64 << 20)
            .spawn(move || job_thread(shared, ctl, view, work, out2));
        if let Err(e) = spawned {
            lock(&self.shared.jobs).remove(&id);
            out.send(Event::JobDone {
                job: id,
                kind,
                result: JobResult::Failed(FsError::Other(fill(
                    tr("could not create the job thread: {e}"),
                    &[("e", &e.to_string())],
                ))),
            });
        }
    }

    fn ctl(&self, job: JobId) -> Option<Arc<Ctl>> {
        lock(&self.shared.jobs).get(&job).cloned()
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
        match cmd {
            Command::Job { id, spec, origin } => {
                let kind = spec.kind();
                if spec.is_trash_job() {
                    out.send(Event::JobDone {
                        job: id,
                        kind,
                        result: JobResult::Failed(FsError::Other(tr("the trash is handled by nido-trash").into())),
                    });
                    return;
                }
                self.start(id, Work::Spec(spec), kind, origin, out);
            }
            Command::JobAnswer { job, answer, apply_to_all } => match self.ctl(job) {
                Some(c) => c.answer(answer, apply_to_all),
                None => log::debug!("ops: respuesta para un trabajo que ya no existe: {job:?}"),
            },
            Command::CancelJob(job) => {
                if let Some(c) = self.ctl(job) {
                    c.cancel();
                    self.shared.wake_sched();
                }
            }
            Command::Undo(job) => {
                // `UndoPushed` sale antes del `JobDone` del original: si el hilo todavía no
                // terminó, el diario se queda (si se sacara, `start` lo rechazaría y se perdería).
                if self.ctl(job).is_some() {
                    out.send(Event::Notice {
                        level: NoticeLevel::Info,
                        text: tr("That job is still finishing; try undoing in a moment.").into(),
                    });
                    return;
                }
                let entry = {
                    let mut j = lock(&self.shared.journal);
                    j.iter().position(|(id, _)| *id == job).and_then(|i| j.remove(i))
                };
                match entry {
                    Some((_, ops)) => self.start(job, Work::Undo(ops), JobKind::Undo, None, out),
                    None => {
                        out.send(Event::Notice {
                            level: NoticeLevel::Warning,
                            text: tr("That can no longer be undone.").into(),
                        });
                        out.send(Event::UndoDropped { job });
                    }
                }
            }
            other => out.send(Event::Notice {
                level: NoticeLevel::Warning,
                text: fill(tr("ops: command not handled here: {cmd}"), &[("cmd", &format!("{other:?}"))]),
            }),
        }
    }

    fn shutdown(&mut self) {
        let ctls: Vec<Arc<Ctl>> = lock(&self.shared.jobs).values().cloned().collect();
        for c in &ctls {
            c.cancel();
        }
        self.shared.wake_sched();
        // Esperar como máximo 2 s a que los hilos terminen (deshacen lo que tenían a medias).
        let limit = Instant::now() + Duration::from_secs(2);
        let mut jobs = lock(&self.shared.jobs);
        while !jobs.is_empty() {
            let now = Instant::now();
            if now >= limit {
                log::warn!("ops: {} trabajos no terminaron a tiempo al cerrar", jobs.len());
                break;
            }
            jobs = match self.shared.jobs_cv.wait_timeout(jobs, limit - now) {
                Ok((g, _)) => g,
                Err(e) => e.into_inner().0,
            };
        }
    }
}

/// Lo que corre un hilo de trabajo.
pub(crate) enum Work {
    Spec(JobSpec),
    /// Deshacer: las operaciones del diario, en el orden en que se hicieron.
    Undo(Vec<UndoOp>),
}

/// Estado compartido entre el servicio y sus hilos.
pub(crate) struct Shared {
    pub(crate) cfg: OpsConfig,
    jobs: Mutex<HashMap<JobId, Arc<Ctl>>>,
    jobs_cv: Condvar,
    journal: Mutex<VecDeque<(JobId, Vec<UndoOp>)>>,
    /// Cola por disco de destino (`st_dev`).
    sched: Mutex<HashMap<u64, DevQueue>>,
    sched_cv: Condvar,
}

#[derive(Default)]
struct DevQueue {
    running: usize,
    waiting: VecDeque<JobId>,
}

impl Shared {
    fn wake_sched(&self) {
        let _g = lock(&self.sched);
        self.sched_cv.notify_all();
    }

    /// Espera turno en la cola del disco. `false` si lo cancelaron mientras esperaba.
    fn acquire(&self, dev: u64, id: JobId, ctl: &Ctl) -> bool {
        let max = self.cfg.max_per_device.max(1);
        let mut s = lock(&self.sched);
        // En orden de id (≈ orden de llegada): un hilo que se creó antes pero llegó tarde a la
        // cola no queda detrás de uno más nuevo que ya espera.
        let w = &mut s.entry(dev).or_default().waiting;
        let at = w.iter().position(|j| *j > id).unwrap_or(w.len());
        w.insert(at, id);
        loop {
            let q = s.entry(dev).or_default();
            if ctl.is_cancelled() {
                q.waiting.retain(|j| *j != id);
                self.sched_cv.notify_all();
                return false;
            }
            if q.running < max && q.waiting.front() == Some(&id) {
                q.waiting.pop_front();
                q.running += 1;
                // El siguiente de la cola puede tener lugar también.
                self.sched_cv.notify_all();
                return true;
            }
            s = match self.sched_cv.wait(s) {
                Ok(g) => g,
                Err(e) => e.into_inner(),
            };
        }
    }

    fn release(&self, dev: u64) {
        let mut s = lock(&self.sched);
        if let Some(q) = s.get_mut(&dev) {
            q.running = q.running.saturating_sub(1);
            if q.running == 0 && q.waiting.is_empty() {
                s.remove(&dev);
            }
        }
        self.sched_cv.notify_all();
    }

    fn push_journal(&self, job: JobId, ops: Vec<UndoOp>, out: &EventSink) {
        let mut dropped = Vec::new();
        {
            let mut j = lock(&self.journal);
            j.push_back((job, ops));
            while j.len() > self.cfg.undo_limit {
                if let Some((old, _)) = j.pop_front() {
                    dropped.push(old);
                }
            }
        }
        for old in dropped {
            out.send(Event::UndoDropped { job: old });
        }
    }
}

/// Control de un trabajo: cancelar, responder conflictos, matar su proceso externo.
#[derive(Default)]
pub(crate) struct Ctl {
    cancelled: AtomicBool,
    st: Mutex<CtlState>,
    cv: Condvar,
}

#[derive(Default)]
struct CtlState {
    waiting: bool,
    answer: Option<(ConflictAnswer, bool)>,
    /// Grupo de procesos del programa externo en curso (`bsdtar`, `curl`).
    child: Option<i32>,
}

impl Ctl {
    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        let st = lock(&self.st);
        if let Some(pgid) = st.child {
            kill_group(pgid);
        }
        self.cv.notify_all();
    }

    fn answer(&self, a: ConflictAnswer, all: bool) {
        let mut st = lock(&self.st);
        if st.waiting {
            st.answer = Some((a, all));
            self.cv.notify_all();
        } else {
            log::debug!("ops: respuesta a un conflicto que nadie preguntó");
        }
    }

    /// Bloquea el hilo del trabajo hasta que llegue una respuesta o lo cancelen. `before_wait`
    /// corre cuando ya se aceptan respuestas (ahí se manda el `JobConflict`).
    pub(crate) fn wait_answer(&self, before_wait: impl FnOnce()) -> Option<(ConflictAnswer, bool)> {
        {
            let mut st = lock(&self.st);
            st.answer = None;
            st.waiting = true;
        }
        before_wait();
        let mut st = lock(&self.st);
        let r = loop {
            if self.is_cancelled() {
                break None;
            }
            if let Some(a) = st.answer.take() {
                break Some(a);
            }
            st = match self.cv.wait(st) {
                Ok(g) => g,
                Err(e) => e.into_inner(),
            };
        };
        st.waiting = false;
        r
    }

    /// Registra el proceso externo. Si ya estaba cancelado lo mata enseguida.
    pub(crate) fn set_child(&self, pgid: Option<i32>) {
        let mut st = lock(&self.st);
        st.child = pgid;
        if let Some(p) = pgid
            && self.is_cancelled()
        {
            kill_group(p);
        }
    }
}

fn kill_group(pgid: i32) {
    if pgid > 0 {
        // SAFETY: kill(2) a un grupo que creamos nosotros (process_group(0)); no toca memoria.
        unsafe {
            libc::kill(-pgid, libc::SIGKILL);
        }
    }
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// El disco donde escribe un trabajo, para la cola por disco.
fn device_of(work: &Work) -> u64 {
    let p: Option<&Path> = match work {
        Work::Spec(s) => match s {
            JobSpec::Copy { dest, .. }
            | JobSpec::Move { dest, .. }
            | JobSpec::Link { dest, .. }
            | JobSpec::Extract { dest, .. }
            | JobSpec::Download { dest, .. }
            | JobSpec::WriteData { dest, .. } => Some(dest),
            JobSpec::Compress { dest, .. } => dest.parent(),
            JobSpec::Rename { to, .. } => to.parent(),
            JobSpec::RenameMany { pairs } => pairs.first().and_then(|(_, t)| t.parent()),
            JobSpec::Mkdir { path } | JobSpec::Touch { path, .. } => path.parent(),
            JobSpec::Delete { paths } | JobSpec::Chmod { paths, .. } | JobSpec::SetHidden { paths, .. } => {
                paths.first().map(PathBuf::as_path)
            }
            _ => None,
        },
        Work::Undo(ops) => ops.last().map(UndoOp::path),
    };
    p.and_then(|p| std::fs::metadata(p).ok()).map(|m| m.dev()).unwrap_or(0)
}

fn job_thread(shared: Arc<Shared>, ctl: Arc<Ctl>, view: JobView, work: Work, out: EventSink) {
    let id = view.id;
    let kind = view.kind;
    let is_undo = matches!(work, Work::Undo(_));
    let dev = device_of(&work);
    let result = if shared.acquire(dev, id, &ctl) {
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut run = Run::new(&shared.cfg, &ctl, &out, view);
            let result = run.exec(work);
            (result, run.into_journal())
        }));
        shared.release(dev);
        match r {
            Ok((result, journal)) => {
                if !is_undo && !journal.is_empty() {
                    out.send(Event::UndoPushed { job: id, label: undo_label(kind, &journal) });
                    shared.push_journal(id, journal, &out);
                }
                result
            }
            Err(_) => JobResult::Failed(FsError::Other(tr("internal error in the job (see the log)").into())),
        }
    } else {
        JobResult::Cancelled
    };
    {
        let mut jobs = lock(&shared.jobs);
        jobs.remove(&id);
        shared.jobs_cv.notify_all();
    }
    if is_undo {
        // El diario de este trabajo ya se consumió: el binario olvida al dueño del JobId.
        out.send(Event::UndoDropped { job: id });
    }
    out.send(Event::JobDone { job: id, kind, result });
}

/// Lo que muestra el menú: "Deshacer: mover «foto.jpg»", "Deshacer: copiar 3 elementos".
fn undo_label(kind: JobKind, ops: &[UndoOp]) -> String {
    let verb = match kind {
        JobKind::Copy => "copy",
        JobKind::Move => "move",
        JobKind::Link => "link",
        JobKind::Rename => "rename",
        JobKind::Mkdir => "create folder",
        JobKind::Touch => "create",
        JobKind::Extract => "extract",
        JobKind::Compress => "compress",
        JobKind::Chmod => "change permissions",
        JobKind::Hide => "hide",
        JobKind::Download => "download",
        JobKind::WriteData => "save",
        _ => "operation",
    };
    let tops = run::top_level(ops);
    match tops.as_slice() {
        [one] => {
            let name = one.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            fill(tr("Undo {verb} “{name}”"), &[("verb", tr(verb)), ("name", &name)])
        }
        many => fill(tr("Undo {verb} {n} items"), &[("verb", tr(verb)), ("n", &many.len().to_string())]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comando_ajeno_no_entra_en_panico() {
        let mut s = OpsService::new();
        let (sink, got) = EventSink::collecting();
        s.handle(Command::RefreshDevices, &sink);
        assert_eq!(got.lock().unwrap().len(), 1);
    }

    #[test]
    fn deshacer_desconocido_avisa() {
        let mut s = OpsService::new();
        let (sink, got) = EventSink::collecting();
        let job = JobId::fresh();
        s.handle(Command::Undo(job), &sink);
        let got = got.lock().unwrap();
        assert!(got.iter().any(|e| matches!(e, Event::UndoDropped { job: j } if *j == job)));
    }

    #[test]
    fn solo_trabajos_que_no_son_de_papelera() {
        let s = OpsService::new();
        let job = |spec| Command::Job { id: JobId::fresh(), spec, origin: None };
        assert!(s.handles(&job(JobSpec::Mkdir { path: "/x".into() })));
        assert!(!s.handles(&job(JobSpec::EmptyTrash)));
        assert!(!s.handles(&Command::RefreshDevices));
    }
}
