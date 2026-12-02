//! Los trabajos de papelera: enviar, restaurar, borrar y vaciar, cada uno en su hilo.

use crate::dirs::{TrashConfig, TrashDir, canonical_target, current_uid, dirsizes_add, dirsizes_remove, tree_size};
use crate::fsops::{
    DirFd, is_cross_device, is_exists, is_link_in_path, merge_dirs, remove_tree, rename_noreplace, unique_sibling,
};
use crate::info::{parse_info, render_info};
use crate::scan::{entry_for_path, trash_entry};
use nido_core::command::{ConflictAnswer, JobSpec};
use nido_core::event::{Conflict, Event, EventSink, JobResult, NoticeLevel};
use nido_core::i18n::{fill, tr};
use nido_core::state::{JobKind, JobView};
use nido_core::{FsError, JobId, WindowId};
use std::collections::{HashMap, VecDeque};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::Write;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// Cuántos trabajos "enviar a la papelera" se pueden deshacer a la vez.
const MAX_JOURNAL: usize = 50;
/// Un nombre más largo se recorta para que `nombre.trashinfo` quepa en 255 bytes.
const MAX_NAME: usize = 200;

type Answer = (ConflictAnswer, bool);

struct Ctl {
    cancel: Arc<AtomicBool>,
    answers: Sender<Answer>,
}

struct Journal {
    job: JobId,
    /// `(original, ruta dentro de files/)`.
    items: Vec<(PathBuf, PathBuf)>,
}

#[derive(Default)]
struct Inner {
    ctl: HashMap<JobId, Ctl>,
    journal: VecDeque<Journal>,
    running: usize,
}

/// Estado compartido entre `handle` y los hilos de trabajo.
pub struct Shared {
    pub cfg: TrashConfig,
    inner: Mutex<Inner>,
    idle: Condvar,
}

enum Work {
    Spec(JobSpec),
    /// Deshacer un `Trash`: restaurar estas rutas de `files/`.
    Undo(Vec<PathBuf>),
}

impl Shared {
    pub fn new(cfg: TrashConfig) -> Arc<Self> {
        Arc::new(Shared { cfg, inner: Mutex::new(Inner::default()), idle: Condvar::new() })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn start_job(self: &Arc<Self>, id: JobId, spec: JobSpec, origin: Option<WindowId>, out: &EventSink) {
        let kind = spec.kind();
        self.spawn(id, kind, origin, Work::Spec(spec), out);
    }

    fn spawn(self: &Arc<Self>, id: JobId, kind: JobKind, origin: Option<WindowId>, work: Work, out: &EventSink) {
        let (tx, rx) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut g = self.lock();
            g.ctl.insert(id, Ctl { cancel: cancel.clone(), answers: tx });
            g.running += 1;
        }
        let sh = self.clone();
        let o = out.clone();
        let mine = cancel.clone();
        let r = std::thread::Builder::new().name("trash-job".into()).stack_size(32 << 20).spawn(move || {
            let mut w = Worker::new(sh.clone(), o, id, kind, origin, cancel, rx);
            w.run(work);
            let mut g = sh.lock();
            // Un `Undo` reutiliza el `JobId` y puede haber registrado ya su propio `Ctl` (llega
            // tras `UndoPushed`, antes de que este hilo termine): solo se quita el nuestro.
            if g.ctl.get(&id).is_some_and(|c| Arc::ptr_eq(&c.cancel, &mine)) {
                g.ctl.remove(&id);
            }
            g.running -= 1;
            sh.idle.notify_all();
        });
        if let Err(e) = r {
            let mut g = self.lock();
            g.ctl.remove(&id);
            g.running -= 1;
            drop(g);
            out.send(Event::JobDone {
                job: id,
                kind,
                result: JobResult::Failed(FsError::Other(fill(
                    tr("could not create the thread: {e}"),
                    &[("e", &e.to_string())],
                ))),
            });
        }
    }

    pub fn answer(&self, job: JobId, a: ConflictAnswer, all: bool) {
        if let Some(c) = self.lock().ctl.get(&job) {
            let _ = c.answers.send((a, all));
        }
    }

    pub fn cancel(&self, job: JobId) {
        if let Some(c) = self.lock().ctl.get(&job) {
            c.cancel.store(true, Ordering::SeqCst);
            // Despierta al hilo si está esperando la respuesta a un conflicto.
            let _ = c.answers.send((ConflictAnswer::Cancel, false));
        }
    }

    /// `Undo` de un `Trash`: restaura lo que ese trabajo envió.
    pub fn undo(self: &Arc<Self>, job: JobId, out: &EventSink) {
        let entry = {
            let mut g = self.lock();
            let i = g.journal.iter().position(|j| j.job == job);
            i.and_then(|i| g.journal.remove(i))
        };
        match entry {
            Some(j) => {
                let paths = j.items.into_iter().map(|(_, t)| t).collect();
                self.spawn(job, JobKind::Undo, None, Work::Undo(paths), out);
            }
            None => out.send(Event::Notice { level: NoticeLevel::Warning, text: tr("trash: nothing to undo").into() }),
        }
    }

    /// Cancela todo y espera un momento a que los hilos terminen.
    pub fn shutdown(&self) {
        let mut g = self.lock();
        for c in g.ctl.values() {
            c.cancel.store(true, Ordering::SeqCst);
            let _ = c.answers.send((ConflictAnswer::Cancel, false));
        }
        let deadline = Instant::now() + Duration::from_millis(1500);
        while g.running > 0 {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            g = self.idle.wait_timeout(g, left).unwrap_or_else(|e| e.into_inner()).0;
        }
    }
}

struct Worker {
    sh: Arc<Shared>,
    out: EventSink,
    id: JobId,
    kind: JobKind,
    view: JobView,
    cancel: Arc<AtomicBool>,
    rx: Receiver<Answer>,
    remembered: Option<ConflictAnswer>,
    dirs: Vec<TrashDir>,
    created: Vec<PathBuf>,
    failed: Vec<(PathBuf, FsError)>,
    ok: u64,
    journal: Vec<(PathBuf, PathBuf)>,
    last_progress: Instant,
}

impl Worker {
    fn new(
        sh: Arc<Shared>,
        out: EventSink,
        id: JobId,
        kind: JobKind,
        origin: Option<WindowId>,
        cancel: Arc<AtomicBool>,
        rx: Receiver<Answer>,
    ) -> Self {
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
        Worker {
            sh,
            out,
            id,
            kind,
            view,
            cancel,
            rx,
            remembered: None,
            dirs: Vec::new(),
            created: Vec::new(),
            failed: Vec::new(),
            ok: 0,
            journal: Vec::new(),
            last_progress: Instant::now(),
        }
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    fn progress(&mut self, force: bool) {
        if force || self.last_progress.elapsed() >= Duration::from_millis(60) {
            self.last_progress = Instant::now();
            self.out.send(Event::JobProgress(self.view.clone()));
        }
    }

    fn run(&mut self, work: Work) {
        self.dirs = self.sh.cfg.known_dirs();
        self.out.send(Event::JobStarted(self.view.clone()));
        match work {
            Work::Spec(JobSpec::Trash { paths }) => self.each(paths, |w, p| w.trash_one(&p)),
            Work::Spec(JobSpec::Restore { items }) | Work::Undo(items) => self.each(items, |w, p| w.restore_one(&p)),
            Work::Spec(JobSpec::DeleteFromTrash { items }) => self.each(items, |w, p| w.delete_one(&p)),
            Work::Spec(JobSpec::EmptyTrash) => self.empty(),
            Work::Spec(other) => {
                // `handles` solo acepta trabajos de papelera; esto no debería pasar.
                self.failed.push((
                    PathBuf::new(),
                    FsError::Other(fill(tr("unsupported job: {job}"), &[("job", &format!("{other:?}"))])),
                ));
            }
        }
        self.finish();
    }

    /// Recorre los elementos con progreso y cancelación. Cada closure devuelve la ruta nueva
    /// (si hay), `None` si se omitió, o el error de ese elemento.
    fn each(&mut self, items: Vec<PathBuf>, mut f: impl FnMut(&mut Self, PathBuf) -> Result<Option<PathBuf>, FsError>) {
        self.view.total_items = Some(items.len() as u64);
        for item in items {
            if self.cancelled() {
                break;
            }
            self.view.current = Some(item.clone());
            self.progress(false);
            match f(self, item.clone()) {
                Ok(Some(new)) => {
                    self.ok += 1;
                    self.created.push(new);
                }
                Ok(None) => self.ok += 1,
                Err(FsError::Cancelled) => {
                    self.cancel.store(true, Ordering::SeqCst);
                    break;
                }
                Err(e) => self.failed.push((item, e)),
            }
            self.view.done_items += 1;
        }
    }

    fn finish(&mut self) {
        let journal = std::mem::take(&mut self.journal);
        if self.kind == JobKind::Trash && !journal.is_empty() {
            let n = journal.len();
            let label = if n == 1 {
                tr("Undo move 1 item to Trash").to_string()
            } else {
                fill(tr("Undo move {n} items to Trash"), &[("n", &n.to_string())])
            };
            let mut dropped = Vec::new();
            {
                let mut g = self.sh.lock();
                g.journal.push_back(Journal { job: self.id, items: journal });
                while g.journal.len() > MAX_JOURNAL {
                    if let Some(j) = g.journal.pop_front() {
                        dropped.push(j.job);
                    }
                }
            }
            self.out.send(Event::UndoPushed { job: self.id, label });
            for job in dropped {
                self.out.send(Event::UndoDropped { job });
            }
        }
        let result = if self.cancelled() {
            JobResult::Cancelled
        } else if self.failed.is_empty() {
            JobResult::Done { created: std::mem::take(&mut self.created) }
        } else if self.ok == 0 {
            JobResult::Failed(self.failed[0].1.clone())
        } else {
            JobResult::Partial { created: std::mem::take(&mut self.created), failed: std::mem::take(&mut self.failed) }
        };
        self.out.send(Event::JobDone { job: self.id, kind: self.kind, result });
        if self.kind == JobKind::Undo {
            // El diario de este trabajo ya se consumió.
            self.out.send(Event::UndoDropped { job: self.id });
        }
    }

    // ---- enviar a la papelera ----

    fn trash_one(&mut self, path: &Path) -> Result<Option<PathBuf>, FsError> {
        let abs = std::path::absolute(path).map_err(|e| FsError::from_io(&e, path))?;
        if abs.parent().is_none() {
            return Err(FsError::InvalidName(tr("the root cannot be moved to the trash").into()));
        }
        let name = abs.file_name().ok_or_else(|| FsError::InvalidName(abs.display().to_string()))?.to_os_string();
        fs::symlink_metadata(&abs).map_err(|e| FsError::from_io(&e, &abs))?;
        let canon = canonical_target(&abs).map_err(|e| FsError::from_io(&e, &abs))?;
        if self.sh.cfg.volumes().contains(&canon) {
            return Err(FsError::Other(fill(
                tr("{path}: it is a mount point"),
                &[("path", &abs.display().to_string())],
            )));
        }
        let td = self.sh.cfg.dir_for_trashing(&abs)?;
        if canon.starts_with(&td.root) || abs.starts_with(&self.sh.cfg.home_trash) {
            return Err(FsError::Other(fill(
                tr("{path}: it is already in the trash"),
                &[("path", &abs.display().to_string())],
            )));
        }
        let stored = td.stored_path(&canon, &abs);
        let (stored_name, files_path) = reserve_name(&td, &name, &stored)?;
        if let Err(e) = rename_noreplace(&abs, &files_path) {
            let _ = fs::remove_file(td.info_of(&stored_name));
            return Err(if is_cross_device(&e) {
                FsError::Other(fill(
                    tr("{path}: it is on a different file system than its trash"),
                    &[("path", &abs.display().to_string())],
                ))
            } else {
                FsError::from_io(&e, &abs)
            });
        }
        if fs::symlink_metadata(&files_path).map(|m| m.is_dir()).unwrap_or(false)
            && let Err(e) = dirsizes_add(&td, &stored_name, tree_size(&files_path))
        {
            log::warn!("trash: directorysizes: {e}");
        }
        self.journal.push((abs, files_path.clone()));
        Ok(Some(files_path))
    }

    // ---- restaurar ----

    fn locate(&self, item: &Path) -> Result<(TrashDir, OsString), FsError> {
        self.dirs.iter().find_map(|td| td.name_of(item).map(|n| (td.clone(), n.to_os_string()))).ok_or_else(|| {
            FsError::Other(fill(tr("{path}: it is not in a known trash"), &[("path", &item.display().to_string())]))
        })
    }

    fn restore_one(&mut self, item: &Path) -> Result<Option<PathBuf>, FsError> {
        let (td, name) = self.locate(item)?;
        fs::symlink_metadata(item).map_err(|e| FsError::from_io(&e, item))?;
        let info_path = td.info_of(&name);
        let text = fs::read(&info_path).map_err(|e| FsError::from_io(&e, &info_path))?;
        let info = parse_info(&text).ok_or_else(|| {
            FsError::Other(fill(tr("{path}: invalid .trashinfo"), &[("path", &info_path.display().to_string())]))
        })?;
        let mut dest = td.resolve_original(&info.path).ok_or_else(|| {
            FsError::Other(fill(
                tr("{path}: the original location is not valid ({orig})"),
                &[("path", &info_path.display().to_string()), ("orig", &info.path.display().to_string())],
            ))
        })?;
        // `dest` es la ruta para mostrar; las operaciones van por `real`, dentro de la carpeta
        // padre abierta sin seguir enlaces (`parent` vive hasta el final).
        let parent = open_dest_parent(&td, &dest)?;
        let dest_name = dest.file_name().map(OsStr::to_os_string).unwrap_or_default();
        let mut real = parent.path().join(&dest_name);
        loop {
            if self.cancelled() {
                return Err(FsError::Cancelled);
            }
            match rename_noreplace(item, &real) {
                Ok(()) => break,
                Err(e) if is_exists(&e) => match self.ask(item, &dest, &td, &name)? {
                    Resolution::Skip => return Ok(None),
                    // Solo llega aquí con un destino que no es carpeta (ver `ask`): se borra ese
                    // archivo o enlace, nunca un árbol.
                    Resolution::Replace => fs::remove_file(&real).map_err(|e| FsError::from_io(&e, &dest))?,
                    // Siempre un hermano de `dest`: misma carpeta padre ya abierta.
                    Resolution::NewDest(d) => {
                        real = parent.path().join(d.file_name().unwrap_or_default());
                        dest = d;
                    }
                    Resolution::Merge => {
                        let mut left = Vec::new();
                        merge_dirs(item, &real, &mut left).map_err(|e| FsError::from_io(&e, &dest))?;
                        if let Some(first) = left.first() {
                            return Err(FsError::AlreadyExists(first.clone()));
                        }
                        break;
                    }
                },
                Err(e) if is_cross_device(&e) => {
                    return Err(FsError::Other(fill(
                        tr("{path}: the original is on a different file system"),
                        &[("path", &dest.display().to_string())],
                    )));
                }
                Err(e) => return Err(FsError::from_io(&e, &dest)),
            }
        }
        forget_item(&td, &name);
        Ok(Some(dest))
    }

    /// Pregunta qué hacer con un conflicto y espera la respuesta (sin consultar nada mientras).
    fn ask(&mut self, src: &Path, dst: &Path, td: &TrashDir, name: &OsStr) -> Result<Resolution, FsError> {
        let both_dirs = fs::symlink_metadata(src).map(|m| m.is_dir()).unwrap_or(false)
            && fs::symlink_metadata(dst).map(|m| m.is_dir()).unwrap_or(false);
        let answer = match self.remembered.clone() {
            Some(a) => a,
            None => {
                self.view.waiting = true;
                self.progress(true);
                self.out.send(Event::JobConflict {
                    job: self.id,
                    conflict: Conflict {
                        src: src.to_path_buf(),
                        dst: dst.to_path_buf(),
                        src_entry: trash_entry(td, name),
                        dst_entry: entry_for_path(dst),
                        both_dirs,
                    },
                });
                // Bloqueante pero sin consumir CPU. Si se cae el emisor (cierre), se cancela.
                let (a, all) = self.rx.recv().unwrap_or((ConflictAnswer::Cancel, false));
                self.view.waiting = false;
                self.progress(true);
                if all && !matches!(a, ConflictAnswer::RenameTo(_) | ConflictAnswer::Cancel) {
                    self.remembered = Some(a.clone());
                }
                a
            }
        };
        Ok(match answer {
            // Reemplazar nunca borra una carpeta: el `.trashinfo` puede venir de otro programa o
            // de un disco ajeno y apuntar a cualquier lado (hasta `/` o la carpeta personal).
            // Carpeta sobre carpeta se fusiona; otra cosa sobre una carpeta, al lado.
            ConflictAnswer::Replace if both_dirs => Resolution::Merge,
            ConflictAnswer::Replace if fs::symlink_metadata(dst).is_ok_and(|m| m.is_dir()) => {
                Resolution::NewDest(unique_sibling(dst))
            }
            // Una FIFO, un socket o un dispositivo no se borra como si fuera un archivo: lo
            // restaurado queda al lado.
            ConflictAnswer::Replace
                if fs::symlink_metadata(dst).is_ok_and(|m| {
                    let t = m.file_type();
                    !(t.is_file() || t.is_symlink() || t.is_dir())
                }) =>
            {
                Resolution::NewDest(unique_sibling(dst))
            }
            ConflictAnswer::Replace => Resolution::Replace,
            ConflictAnswer::Skip => Resolution::Skip,
            ConflictAnswer::Cancel => return Err(FsError::Cancelled),
            ConflictAnswer::KeepBoth => Resolution::NewDest(unique_sibling(dst)),
            ConflictAnswer::Merge if both_dirs => Resolution::Merge,
            ConflictAnswer::Merge => Resolution::NewDest(unique_sibling(dst)),
            ConflictAnswer::RenameTo(n) => {
                if n.is_empty() || n.contains('/') || n == "." || n == ".." {
                    return Err(FsError::InvalidName(n));
                }
                Resolution::NewDest(dst.with_file_name(n))
            }
        })
    }

    // ---- borrar ----

    fn delete_one(&mut self, item: &Path) -> Result<Option<PathBuf>, FsError> {
        let (td, name) = self.locate(item)?;
        // Por el descriptor de `files/` (abierto sin seguir enlaces), nunca por la ruta.
        let files = td.open_sub("files", current_uid()).map_err(|e| FsError::from_io(&e, &td.files()))?;
        remove_tree(&files.path().join(&name)).map_err(|e| FsError::from_io(&e, item))?;
        forget_item(&td, &name);
        Ok(None)
    }

    fn empty(&mut self) {
        let dirs = self.dirs.clone();
        let uid = current_uid();
        // (ruta para mostrar, carpeta abierta sin seguir enlaces, nombre dentro de ella)
        let mut all: Vec<(PathBuf, Arc<DirFd>, OsString)> = Vec::new();
        for td in &dirs {
            for sub in ["files", "info"] {
                let shown = td.root.join(sub);
                let fd = match td.open_sub(sub, uid) {
                    Ok(fd) => Arc::new(fd),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    // `files/` o `info/` como enlace o ajenos: esa papelera no se toca.
                    Err(e) => {
                        self.failed.push((shown.clone(), FsError::from_io(&e, &shown)));
                        continue;
                    }
                };
                if let Ok(rd) = fs::read_dir(fd.path()) {
                    all.extend(rd.flatten().map(|e| (shown.join(e.file_name()), fd.clone(), e.file_name())));
                }
            }
        }
        self.view.total_items = Some(all.len() as u64);
        for (p, fd, name) in &all {
            if self.cancelled() {
                break;
            }
            self.view.current = Some(p.clone());
            self.progress(false);
            match remove_tree(&fd.path().join(name)) {
                Ok(()) => self.ok += 1,
                Err(e) => self.failed.push((p.clone(), FsError::from_io(&e, p))),
            }
            self.view.done_items += 1;
        }
        if !self.cancelled() {
            for td in &dirs {
                let _ = fs::remove_file(td.dirsizes());
            }
        }
        // Una papelera ya vacía también cuenta como éxito.
        if all.is_empty() && self.failed.is_empty() {
            self.ok = 1;
        }
    }
}

enum Resolution {
    Skip,
    Replace,
    NewDest(PathBuf),
    Merge,
}

/// Abre (creándola si falta) la carpeta padre de `dest`. En la papelera de un disco se recorre
/// componente a componente desde `$topdir` sin seguir enlaces: el disco puede ser ajeno y un
/// `cfg -> ~/.config/autostart` llevaría lo restaurado fuera. En la de casa se crea como antes.
/// En ambos casos se rechaza un destino que acabe dentro de la propia papelera.
fn open_dest_parent(td: &TrashDir, dest: &Path) -> Result<DirFd, FsError> {
    let parent =
        dest.parent().ok_or_else(|| FsError::from_io(&std::io::Error::from(std::io::ErrorKind::InvalidInput), dest))?;
    let link_err = || {
        FsError::Other(fill(
            tr("{path}: a folder on the way is a link; nothing is restored there"),
            &[("path", &dest.display().to_string())],
        ))
    };
    let fd = match &td.topdir {
        Some(top) => {
            let rel = parent.strip_prefix(top).map_err(|_| link_err())?;
            let mut fd = DirFd::open(top).map_err(|e| FsError::from_io(&e, top))?;
            for c in rel.components() {
                let std::path::Component::Normal(c) = c else { return Err(link_err()) };
                fd = fd
                    .child(c, true)
                    .map_err(|e| if is_link_in_path(&e) { link_err() } else { FsError::from_io(&e, parent) })?;
            }
            fd
        }
        None => {
            fs::create_dir_all(parent).map_err(|e| FsError::from_io(&e, parent))?;
            DirFd::open(parent).map_err(|e| FsError::from_io(&e, parent))?
        }
    };
    // Dentro de la propia papelera (también por enlaces) pisaría `info/` o `files/` de otra entrada.
    if let (Ok(real), Ok(root)) = (fs::canonicalize(fd.path()), fs::canonicalize(&td.root))
        && real.starts_with(&root)
    {
        return Err(FsError::Other(fill(
            tr("{path}: the original location is not valid ({orig})"),
            &[("path", &dest.display().to_string()), ("orig", &dest.display().to_string())],
        )));
    }
    Ok(fd)
}

/// Quita el `.trashinfo` y la línea de `directorysizes` de una entrada que ya salió de `files/`.
fn forget_item(td: &TrashDir, name: &OsStr) {
    if let Err(e) = fs::remove_file(td.info_of(name))
        && e.kind() != std::io::ErrorKind::NotFound
    {
        log::warn!("trash: no se pudo quitar el .trashinfo de {name:?}: {e}");
    }
    if let Err(e) = dirsizes_remove(td, name) {
        log::warn!("trash: directorysizes: {e}");
    }
}

/// Elige un nombre libre en `files/` creando su `.trashinfo` con `O_EXCL` (así dos apps que
/// borren a la vez nunca eligen el mismo). Devuelve el nombre elegido y la ruta en `files/`.
fn reserve_name(td: &TrashDir, name: &OsStr, stored: &Path) -> Result<(OsString, PathBuf), FsError> {
    let mut base = name.as_bytes().to_vec();
    base.truncate(MAX_NAME);
    let text = render_info(stored, SystemTime::now());
    for n in 1u32..100_000 {
        let mut cand = base.clone();
        if n > 1 {
            cand.extend_from_slice(format!(".{n}").as_bytes());
        }
        let cand = OsString::from_vec(cand);
        let target = td.files().join(&cand);
        if fs::symlink_metadata(&target).is_ok() {
            continue;
        }
        let info = td.info_of(&cand);
        match fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&info) {
            Ok(mut f) => {
                if let Err(e) = f.write_all(text.as_bytes()) {
                    let _ = fs::remove_file(&info);
                    return Err(FsError::from_io(&e, &info));
                }
                return Ok((cand, target));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(FsError::from_io(&e, &info)),
        }
    }
    Err(FsError::Other(fill(tr("{name}: no free name found in the trash"), &[("name", &name.to_string_lossy())])))
}
