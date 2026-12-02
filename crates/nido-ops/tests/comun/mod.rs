//! Ayudas para los tests: carpetas temporales propias y un arnés que manda comandos y espera
//! eventos. Los tests solo escriben en carpetas que ellos mismos crean (bajo `target/` o
//! `/dev/shm`) y las borran al terminar.

#![allow(dead_code)]

use nido_core::command::{ConflictAnswer, JobSpec};
use nido_core::event::{Conflict, Event, JobResult};
use nido_core::{Command, EventSink, JobId, Service};
use nido_ops::{OpsConfig, OpsService};
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

static N: AtomicU64 = AtomicU64::new(0);

/// Carpeta temporal que se borra sola.
pub struct Tmp(pub PathBuf);

impl Tmp {
    /// En disco, bajo `target/tmp`.
    pub fn disk(tag: &str) -> Tmp {
        Self::under(Path::new(env!("CARGO_TARGET_TMPDIR")), tag)
    }

    /// En `/dev/shm` (tmpfs), si existe.
    pub fn shm(tag: &str) -> Option<Tmp> {
        let base = Path::new("/dev/shm");
        base.is_dir().then(|| Self::under(base, tag))
    }

    fn under(base: &Path, tag: &str) -> Tmp {
        let n = N.fetch_add(1, Ordering::Relaxed);
        let p = base.join(format!("nido-ops-test-{tag}-{}-{n}", std::process::id()));
        if p.exists() {
            let _ = fs::remove_dir_all(&p);
        }
        fs::create_dir_all(&p).expect("crear carpeta temporal");
        Tmp(p)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn join(&self, p: impl AsRef<Path>) -> PathBuf {
        self.0.join(p)
    }

    pub fn dev(&self) -> u64 {
        fs::metadata(&self.0).unwrap().dev()
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        writable(&self.0);
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Devuelve permisos de escritura a todo (los tests de chmod pueden quitarlos).
fn writable(p: &Path) {
    if let Ok(m) = fs::symlink_metadata(p)
        && m.is_dir()
    {
        let _ = fs::set_permissions(p, fs::Permissions::from_mode(0o755));
        if let Ok(rd) = fs::read_dir(p) {
            for e in rd.flatten() {
                writable(&e.path());
            }
        }
    }
}

/// Dos carpetas en sistemas de archivos distintos: disco (`target/`) y tmpfs (`/dev/shm`).
pub fn two_fs(tag: &str) -> Option<(Tmp, Tmp)> {
    let disk = Tmp::disk(tag);
    let shm = Tmp::shm(tag)?;
    if disk.dev() == shm.dev() {
        eprintln!("aviso: target/ y /dev/shm están en el mismo sistema de archivos; se salta");
        return None;
    }
    Some((disk, shm))
}

/// Bytes deterministas, distintos por posición (para pillar errores de desplazamiento).
pub fn data(n: usize, seed: u8) -> Vec<u8> {
    let mut v = Vec::with_capacity(n);
    let mut x: u32 = 0x9e37_79b9 ^ seed as u32;
    for _ in 0..n {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        v.push(x as u8);
    }
    v
}

pub fn write(p: &Path, bytes: &[u8]) {
    if let Some(d) = p.parent() {
        fs::create_dir_all(d).unwrap();
    }
    fs::write(p, bytes).unwrap();
}

/// Busca restos `.nido-part` (temporales) y `.nido-aside` (apartados) en un árbol.
pub fn leftovers(p: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(rd) = fs::read_dir(p) {
        for e in rd.flatten() {
            let path = e.path();
            if e.file_name().to_string_lossy().contains("nido-part")
                || e.file_name().to_string_lossy().contains("nido-aside")
            {
                out.push(path.clone());
            }
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                out.extend(leftovers(&path));
            }
        }
    }
    out
}

/// Lista ordenada de rutas relativas de un árbol (para comparar árboles).
pub fn tree(p: &Path) -> Vec<String> {
    fn walk(base: &Path, p: &Path, out: &mut Vec<String>) {
        let Ok(rd) = fs::read_dir(p) else { return };
        for e in rd.flatten() {
            let path = e.path();
            out.push(path.strip_prefix(base).unwrap().to_string_lossy().into_owned());
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                walk(base, &path, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(p, p, &mut out);
    out.sort();
    out
}

pub type OnConflict<'a> = &'a mut dyn FnMut(&Conflict) -> (ConflictAnswer, bool);

/// Arnés: el servicio, un sumidero con canal y todo lo recibido.
pub struct H {
    pub svc: OpsService,
    rx: mpsc::Receiver<Event>,
    pub sink: EventSink,
    pub log: Vec<Event>,
    /// `JobDone` de otros trabajos que llegaron mientras se esperaba uno.
    pending: Vec<(JobId, JobResult)>,
}

impl H {
    pub fn new() -> H {
        Self::with(OpsConfig::default())
    }

    pub fn with(cfg: OpsConfig) -> H {
        let (tx, rx) = mpsc::channel();
        let sink = EventSink::new(move |e| {
            let _ = tx.send(e);
        });
        H { svc: OpsService::with_config(cfg), rx, sink, log: Vec::new(), pending: Vec::new() }
    }

    pub fn send(&mut self, spec: JobSpec) -> JobId {
        let id = JobId::fresh();
        self.svc.handle(Command::Job { id, spec, origin: None }, &self.sink);
        id
    }

    pub fn cmd(&mut self, c: Command) {
        self.svc.handle(c, &self.sink);
    }

    /// El siguiente evento (falla a los 60 s).
    pub fn next(&mut self) -> Event {
        let e = self.rx.recv_timeout(Duration::from_secs(60)).expect("no llegó ningún evento en 60 s");
        self.log.push(e.clone());
        e
    }

    /// Espera el `JobDone` de `job`, respondiendo conflictos con `on`.
    pub fn wait_with(&mut self, job: JobId, on: OnConflict<'_>) -> JobResult {
        // Puede haber llegado mientras se esperaba otro trabajo.
        if let Some(i) = self.pending.iter().position(|(j, _)| *j == job) {
            return self.pending.remove(i).1;
        }
        loop {
            match self.next() {
                Event::JobConflict { job: j, conflict } if j == job => {
                    let (answer, apply_to_all) = on(&conflict);
                    self.cmd(Command::JobAnswer { job, answer, apply_to_all });
                }
                Event::JobDone { job: j, result, .. } if j == job => return result,
                Event::JobDone { job: j, result, .. } => self.pending.push((j, result)),
                _ => {}
            }
        }
    }

    pub fn wait(&mut self, job: JobId) -> JobResult {
        self.wait_with(job, &mut |c| panic!("conflicto inesperado: {c:?}"))
    }

    /// Manda un trabajo y espera que termine bien; devuelve `created`.
    pub fn ok(&mut self, spec: JobSpec) -> (JobId, Vec<PathBuf>) {
        let id = self.send(spec);
        match self.wait(id) {
            JobResult::Done { created } => (id, created),
            r => panic!("se esperaba Done: {r:?}"),
        }
    }

    pub fn undo(&mut self, job: JobId) -> JobResult {
        assert!(self.svc.undoable().contains(&job), "el trabajo no está en el diario");
        self.cmd(Command::Undo(job));
        self.wait(job)
    }

    /// Espera hasta que un evento cumpla `pred` (lo devuelve).
    pub fn until(&mut self, mut pred: impl FnMut(&Event) -> bool) -> Event {
        let limit = Instant::now() + Duration::from_secs(60);
        loop {
            assert!(Instant::now() < limit, "tiempo de espera agotado");
            let e = self.next();
            if pred(&e) {
                return e;
            }
        }
    }

    pub fn count(&self, pred: impl Fn(&Event) -> bool) -> usize {
        self.log.iter().filter(|e| pred(e)).count()
    }
}

impl Drop for H {
    fn drop(&mut self) {
        self.svc.shutdown();
    }
}
