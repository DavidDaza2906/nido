//! El hilo de un trabajo: progreso, conflictos, copiar, mover, borrar y el diario de deshacer.
//!
//! Todo lo de aquí corre en el hilo propio del trabajo, nunca en el de la UI. Los errores de un
//! elemento no paran el trabajo: se juntan en `failed` y se sigue con el resto
//! (`JobResult::Partial`). Cancelar sí lo para, y antes de volver deshace lo que se había hecho
//! del elemento de primer nivel en curso, para no dejar nada a medias.

use crate::names;
use crate::{Ctl, OpsConfig, Work};
use nido_core::command::{ConflictAnswer, JobSpec};
use nido_core::event::{Conflict, Event, JobResult};
use nido_core::i18n::{fill, tr};
use nido_core::state::JobView;
use nido_core::{Entry, EntryId, EntryKind, EventSink, FsError};
use std::collections::HashSet;
use std::ffi::{CString, OsStr};
use std::fs::{self, DirBuilder, File, FileTimes, Metadata, OpenOptions, Permissions};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Tamaño de bloque al copiar: cada bloque es un punto de cancelación y de progreso.
pub(crate) const CHUNK: usize = 1 << 20;

/// Cuántos nombres de temporal se prueban si los anteriores ya están ocupados.
const TEMP_TRIES: usize = 16;

/// Un temporal `.nido-part` sin tocar desde hace esto ya no es de una copia en curso.
const STALE: Duration = Duration::from_secs(3600);

/// Una operación del diario de deshacer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum UndoOp {
    /// Lo creó el trabajo: deshacer = borrarlo (una carpeta, solo si quedó vacía). Con la
    /// identidad que tenía al crearlo: si hoy ese nombre es otra cosa, no se toca.
    Created(PathBuf, Option<Ident>),
    /// Se movió o renombró: deshacer = devolverlo a `from` (solo si en `to` sigue lo mismo).
    Moved { from: PathBuf, to: PathBuf, id: Option<Ident> },
    /// Al fusionar se borró la carpeta de origen, ya vacía: deshacer = volver a crearla.
    RemovedDir { path: PathBuf, mode: u32 },
    /// Se cambiaron los permisos: deshacer = poner `mode` (los de antes).
    Chmod { path: PathBuf, mode: u32 },
}

/// Qué era algo cuando el trabajo lo dejó: dispositivo e inodo y, para lo que no es carpeta,
/// tamaño y fecha de modificación. Deshacer lo compara antes de borrar o mover, para no llevarse
/// lo que otro puso después con el mismo nombre.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Ident {
    dev: u64,
    ino: u64,
    dir: bool,
    size: u64,
    mtime: (i64, i64),
}

impl Ident {
    pub(crate) fn of(m: &Metadata) -> Ident {
        Ident { dev: m.dev(), ino: m.ino(), dir: m.is_dir(), size: m.size(), mtime: (m.mtime(), m.mtime_nsec()) }
    }

    pub(crate) fn at(p: &Path) -> Option<Ident> {
        fs::symlink_metadata(p).ok().map(|m| Ident::of(&m))
    }

    /// Lo mismo que se anotó. `full`: además tamaño y fecha (lo creado que no es carpeta).
    fn matches(&self, m: &Metadata, full: bool) -> bool {
        let now = Ident::of(m);
        if now.dev != self.dev || now.ino != self.ino || now.dir != self.dir {
            return false;
        }
        !full || self.dir || (now.size == self.size && now.mtime == self.mtime)
    }
}

impl UndoOp {
    /// La ruta donde está hoy lo que hay que deshacer.
    pub(crate) fn path(&self) -> &Path {
        match self {
            UndoOp::Created(p, _) => p,
            UndoOp::Moved { to, .. } => to,
            UndoOp::RemovedDir { path, .. } | UndoOp::Chmod { path, .. } => path,
        }
    }
}

/// Los elementos de primer nivel de un diario (para la etiqueta "Deshacer: …").
pub(crate) fn top_level(ops: &[UndoOp]) -> Vec<&Path> {
    let paths: Vec<&Path> = ops.iter().filter(|o| !matches!(o, UndoOp::RemovedDir { .. })).map(UndoOp::path).collect();
    let set: HashSet<&Path> = paths.iter().copied().collect();
    let mut seen = HashSet::new();
    paths.into_iter().filter(|p| !p.ancestors().skip(1).any(|a| set.contains(a)) && seen.insert(*p)).collect()
}

/// Por qué se corta una operación.
#[derive(Debug)]
pub(crate) enum Fail {
    /// Lo cancelaron (o respondieron `ConflictAnswer::Cancel`).
    Cancel,
    /// Falló este elemento; el trabajo sigue con los demás.
    Err(PathBuf, FsError),
}

pub(crate) type R<T = ()> = Result<T, Fail>;

pub(crate) fn io_fail(e: &io::Error, p: &Path) -> Fail {
    Fail::Err(p.into(), FsError::from_io(e, p))
}

pub(crate) fn other(p: &Path, msg: impl Into<String>) -> Fail {
    Fail::Err(p.into(), FsError::Other(msg.into()))
}

/// El temporal de una copia dejó de ser el archivo que se estaba escribiendo.
fn swapped(p: &Path) -> Fail {
    let msg = tr("{path}: the temporary file was replaced while copying; nothing was put in place");
    other(p, fill(msg, &[("path", &p.display().to_string())]))
}

/// Deshacer encontró otra cosa en el nombre que dejó el trabajo.
fn changed(p: &Path) -> Fail {
    other(p, fill(tr("{path}: it changed after the operation, left in place"), &[("path", &p.display().to_string())]))
}

/// Cómo se coloca algo en su destino, ya resuelto el conflicto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    /// El destino no existe.
    New,
    /// El destino existe y se reemplaza.
    Replace,
    /// Los dos son carpetas: se fusionan.
    Merge,
    /// Es el mismo archivo con otro nombre (cambiar mayúsculas en un FS que no las distingue).
    SameFile,
}

/// Para qué se resuelve un conflicto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Copy,
    Move,
    Link,
    /// Algo nuevo que sale de un temporal (extraer, comprimir, descargar, datos soltados).
    Create,
}

/// Borra un temporal al salir de su ámbito, salvo que se desarme.
pub(crate) struct TmpFile(pub(crate) Option<PathBuf>);

impl TmpFile {
    pub(crate) fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for TmpFile {
    fn drop(&mut self) {
        if let Some(p) = self.0.take() {
            let _ = fs::remove_file(p);
        }
    }
}

/// Borra una carpeta temporal entera al salir de su ámbito (no sigue enlaces).
pub(crate) struct TmpDir(pub(crate) PathBuf);

impl Drop for TmpDir {
    fn drop(&mut self) {
        if fs::symlink_metadata(&self.0).is_ok() {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

pub(crate) struct Run<'a> {
    pub(crate) cfg: &'a OpsConfig,
    pub(crate) ctl: &'a Ctl,
    out: &'a EventSink,
    pub(crate) view: JobView,
    last_emit: Option<Instant>,
    speed_at: Instant,
    speed_bytes: u64,
    /// Respuesta de "aplicar a todos".
    sticky: Option<ConflictAnswer>,
    pub(crate) journal: Vec<UndoOp>,
    pub(crate) created: Vec<PathBuf>,
    failed: Vec<(PathBuf, FsError)>,
    /// Mayor que 0: no se puede cancelar (deshaciendo lo del elemento en curso, borrando el
    /// origen de un movimiento ya copiado).
    shield: u32,
    tmp_counter: u64,
    buf: Vec<u8>,
    /// Carpetas que creó este trabajo (o el que se deshace): al deshacer se les puede devolver
    /// el permiso de escritura un momento para borrar lo de adentro (copias de solo lectura).
    ours: HashSet<PathBuf>,
}

impl<'a> Run<'a> {
    pub(crate) fn new(cfg: &'a OpsConfig, ctl: &'a Ctl, out: &'a EventSink, view: JobView) -> Self {
        Run {
            cfg,
            ctl,
            out,
            view,
            last_emit: None,
            speed_at: Instant::now(),
            speed_bytes: 0,
            sticky: None,
            journal: Vec::new(),
            created: Vec::new(),
            failed: Vec::new(),
            shield: 0,
            tmp_counter: 0,
            buf: Vec::new(),
            ours: HashSet::new(),
        }
    }

    pub(crate) fn into_journal(self) -> Vec<UndoOp> {
        self.journal
    }

    pub(crate) fn exec(&mut self, work: Work) -> JobResult {
        let r = match work {
            Work::Spec(spec) => self.spec(spec),
            Work::Undo(ops) => self.undo_all(ops),
        };
        self.view.current = None;
        self.emit(true);
        let failed = std::mem::take(&mut self.failed);
        let created = std::mem::take(&mut self.created);
        match r {
            Err(Fail::Cancel) => JobResult::Cancelled,
            Err(Fail::Err(_, e)) if created.is_empty() && failed.is_empty() => JobResult::Failed(e),
            Err(Fail::Err(p, e)) => {
                let mut failed = failed;
                failed.push((p, e));
                JobResult::Partial { created, failed }
            }
            Ok(()) if failed.is_empty() => JobResult::Done { created },
            Ok(()) if created.is_empty() && failed.len() == 1 => {
                JobResult::Failed(failed.into_iter().next().map(|(_, e)| e).unwrap_or(FsError::Cancelled))
            }
            Ok(()) => JobResult::Partial { created, failed },
        }
    }

    fn spec(&mut self, spec: JobSpec) -> R {
        match spec {
            JobSpec::Copy { sources, dest } => self.transfer(sources, &dest, Mode::Copy),
            JobSpec::Move { sources, dest } => self.transfer(sources, &dest, Mode::Move),
            JobSpec::Link { sources, dest } => self.link(sources, &dest),
            JobSpec::Delete { paths } => self.delete(paths),
            JobSpec::Rename { from, to } => self.rename_many(vec![(from, to)]),
            JobSpec::RenameMany { pairs } => self.rename_many(pairs),
            JobSpec::Mkdir { path } => self.mkdir(&path),
            JobSpec::Touch { path, template } => self.touch(&path, template.as_deref()),
            JobSpec::Extract { archive, dest } => self.extract(&archive, &dest),
            JobSpec::Compress { sources, dest } => self.compress(sources, &dest),
            JobSpec::Chmod { paths, mode, recursive } => self.chmod(paths, mode, recursive),
            JobSpec::SetHidden { paths, hide } => self.set_hidden(paths, hide),
            JobSpec::Download { url, dest } => self.download(&url, &dest),
            JobSpec::WriteData { bytes, name, dest } => self.write_data(&bytes, &name, &dest),
            JobSpec::Trash { .. } | JobSpec::Restore { .. } | JobSpec::DeleteFromTrash { .. } | JobSpec::EmptyTrash => {
                Err(other(Path::new(""), tr("the trash is handled by nido-trash")))
            }
        }
    }

    // ---------------------------------------------------------------- progreso y control

    pub(crate) fn check(&self) -> R {
        if self.shield == 0 && self.ctl.is_cancelled() { Err(Fail::Cancel) } else { Ok(()) }
    }

    /// Manda `JobProgress`, como mucho una vez por `progress_interval` salvo que `force`.
    pub(crate) fn emit(&mut self, force: bool) {
        let now = Instant::now();
        if !force && self.last_emit.is_some_and(|t| now.duration_since(t) < self.cfg.progress_interval) {
            return;
        }
        let dt = now.duration_since(self.speed_at);
        if dt >= Duration::from_millis(50) && self.view.done_bytes >= self.speed_bytes {
            let inst = ((self.view.done_bytes - self.speed_bytes) as f64 / dt.as_secs_f64()) as u64;
            self.view.speed = Some(match self.view.speed {
                // Promedio móvil: 70 % lo anterior, 30 % lo último.
                Some(s) if s > 0 => ((s as f64) * 0.7 + (inst as f64) * 0.3) as u64,
                _ => inst,
            });
            self.speed_at = now;
            self.speed_bytes = self.view.done_bytes;
        }
        self.last_emit = Some(now);
        self.out.send(Event::JobProgress(self.view.clone()));
    }

    pub(crate) fn set_totals(&mut self, items: u64, bytes: Option<u64>) {
        self.view.total_items = Some(items);
        self.view.total_bytes = bytes;
        self.emit(true);
    }

    pub(crate) fn add_bytes(&mut self, n: u64) {
        self.view.done_bytes += n;
        if let Some(t) = self.view.total_bytes
            && self.view.done_bytes > t
        {
            self.view.total_bytes = Some(self.view.done_bytes);
        }
        self.emit(false);
    }

    pub(crate) fn add_item(&mut self) {
        self.view.done_items += 1;
        if let Some(t) = self.view.total_items
            && self.view.done_items > t
        {
            self.view.total_items = Some(self.view.done_items);
        }
        self.emit(false);
    }

    /// Un error de un elemento se anota y se sigue; cancelar se propaga.
    fn soft(&mut self, r: R) -> R {
        match r {
            Err(Fail::Err(p, e)) => {
                self.failed.push((p, e));
                Ok(())
            }
            other => other,
        }
    }

    pub(crate) fn temp(&mut self, dst: &Path) -> PathBuf {
        self.tmp_counter += 1;
        names::temp_for(dst, self.view.id, self.tmp_counter)
    }

    /// Nombre para apartar algo del usuario un momento (ver [`names::aside_for`]).
    pub(crate) fn aside(&mut self, dst: &Path) -> PathBuf {
        self.tmp_counter += 1;
        names::aside_for(dst, self.view.id, self.tmp_counter)
    }

    /// Crea un temporal nuevo junto a `dst`, sin seguir enlaces y sin abrir uno que ya exista
    /// (`O_EXCL | O_NOFOLLOW`). Si el nombre ya está ocupado (alguien lo preparó), se prueba otro.
    pub(crate) fn create_temp(&mut self, dst: &Path, mode: u32) -> R<(PathBuf, File)> {
        let mut last = io::Error::from(io::ErrorKind::AlreadyExists);
        for _ in 0..TEMP_TRIES {
            let tmp = self.temp(dst);
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(mode)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(&tmp)
            {
                Ok(f) => return Ok((tmp, f)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => last = e,
                Err(e) => return Err(io_fail(&e, dst)),
            }
        }
        Err(io_fail(&last, dst))
    }

    /// Un enlace simbólico temporal junto a `dst`; si el nombre está ocupado, otro.
    pub(crate) fn symlink_temp(&mut self, target: &Path, dst: &Path) -> R<PathBuf> {
        let mut last = io::Error::from(io::ErrorKind::AlreadyExists);
        for _ in 0..TEMP_TRIES {
            let tmp = self.temp(dst);
            match std::os::unix::fs::symlink(target, &tmp) {
                Ok(()) => return Ok(tmp),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => last = e,
                Err(e) => return Err(io_fail(&e, dst)),
            }
        }
        Err(io_fail(&last, dst))
    }

    /// Pone en su lugar un temporal escrito por `f`. Antes y después del renombre se comprueba
    /// que el nombre sigue siendo el archivo del descriptor: si alguien lo cambió por un enlace
    /// u otro archivo mientras se copiaba, no se deja eso en el destino.
    pub(crate) fn finalize_file(&mut self, tmp: &Path, f: &File, dst: &Path, place: Place) -> R {
        let mine = f.metadata().map_err(|e| io_fail(&e, dst))?;
        let same = |p: &Path| {
            fs::symlink_metadata(p).is_ok_and(|m| m.is_file() && m.dev() == mine.dev() && m.ino() == mine.ino())
        };
        if !same(tmp) {
            return Err(swapped(dst));
        }
        self.finalize(tmp, dst, place)?;
        if !same(dst) {
            // Lo que se acaba de poner con ese nombre no es lo copiado: se quita.
            let _ = fs::remove_file(dst);
            return Err(swapped(dst));
        }
        Ok(())
    }

    /// Corre `f` sobre cada elemento de primer nivel. Si cancelan a mitad de uno, se deshace
    /// lo que ya se había hecho de ese elemento y se devuelve `Fail::Cancel`.
    pub(crate) fn top<T>(&mut self, items: Vec<T>, mut f: impl FnMut(&mut Self, T) -> R<Option<PathBuf>>) -> R {
        for it in items {
            self.check()?;
            let mark = self.journal.len();
            match f(self, it) {
                Ok(Some(p)) => self.created.push(p),
                Ok(None) => {}
                Err(Fail::Err(p, e)) => self.failed.push((p, e)),
                Err(Fail::Cancel) => {
                    self.rollback(mark);
                    return Err(Fail::Cancel);
                }
            }
        }
        Ok(())
    }

    /// Cuenta elementos y bytes de un árbol (sin seguir enlaces).
    fn measure(&mut self, p: &Path, m: &Metadata, acc: &mut (u64, u64)) -> R {
        self.check()?;
        acc.0 += 1;
        if m.is_dir() {
            if let Ok(rd) = fs::read_dir(p) {
                for e in rd.flatten() {
                    // `DirEntry::metadata` no sigue enlaces.
                    if let Ok(cm) = e.metadata() {
                        self.measure(&e.path(), &cm, acc)?;
                    }
                }
            }
        } else if m.is_file() {
            acc.1 += m.len();
        }
        Ok(())
    }

    /// Lo que se salta cuenta como hecho, para que la barra llegue al final.
    fn skip(&mut self, src: &Path, sm: &Metadata, deep: bool) {
        if deep && sm.is_dir() {
            let mut acc = (0, 0);
            let _ = self.measure(src, sm, &mut acc);
            self.view.done_items += acc.0.saturating_sub(1);
            self.add_bytes(acc.1);
        } else if sm.is_file() {
            self.add_bytes(sm.len());
        }
        self.add_item();
    }

    // ---------------------------------------------------------------- conflictos

    /// Decide dónde va `src` si se pone en `dst`. `None` = saltarlo.
    pub(crate) fn resolve(
        &mut self,
        src: &Path,
        smeta: Option<&Metadata>,
        mut dst: PathBuf,
        mode: Mode,
    ) -> R<Option<(PathBuf, Place)>> {
        let src_is_dir = smeta.is_some_and(Metadata::is_dir);
        loop {
            let dmeta = match fs::symlink_metadata(&dst) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Some((dst, Place::New))),
                Err(e) => return Err(io_fail(&e, &dst)),
                Ok(m) => m,
            };
            if let Some(sm) = smeta
                && sm.dev() == dmeta.dev()
                && sm.ino() == dmeta.ino()
            {
                return match mode {
                    // Copiar algo sobre sí mismo (pegar en la misma carpeta) = duplicar.
                    Mode::Copy | Mode::Link => {
                        let d = names::free_name(&dst, src_is_dir).map_err(|e| Fail::Err(dst.clone(), e))?;
                        Ok(Some((d, Place::New)))
                    }
                    _ if dst.as_path() != src => Ok(Some((dst, Place::SameFile))),
                    _ => Ok(None),
                };
            }
            let both_dirs = src_is_dir && dmeta.is_dir() && mode != Mode::Link;
            let sticky = self.sticky.clone().filter(|a| both_dirs || *a != ConflictAnswer::Merge);
            let answer = match sticky {
                Some(a) => a,
                None => {
                    let (a, all) = self.ask(src, smeta, &dst, &dmeta, both_dirs)?;
                    if all {
                        self.sticky = Some(match &a {
                            // Un nombre concreto no sirve para todos: el resto se queda con los dos.
                            ConflictAnswer::RenameTo(_) => ConflictAnswer::KeepBoth,
                            a => a.clone(),
                        });
                    }
                    a
                }
            };
            match answer {
                ConflictAnswer::Replace if both_dirs => return Ok(Some((dst, Place::Merge))),
                // Una FIFO, un socket o un dispositivo no es un archivo que se pueda pisar: se
                // dejan los dos (lo nuevo con otro nombre), como «Conservar ambos».
                ConflictAnswer::Replace if is_special(&dmeta) => {
                    let d = names::free_name(&dst, src_is_dir).map_err(|e| Fail::Err(dst.clone(), e))?;
                    return Ok(Some((d, Place::New)));
                }
                ConflictAnswer::Replace => {
                    if src.starts_with(&dst) {
                        return Err(Fail::Err(src.into(), FsError::IntoItself));
                    }
                    return Ok(Some((dst, Place::Replace)));
                }
                ConflictAnswer::Merge if both_dirs => return Ok(Some((dst, Place::Merge))),
                // Fusionar no aplica si no son dos carpetas: se vuelve a preguntar.
                ConflictAnswer::Merge => continue,
                ConflictAnswer::Skip => return Ok(None),
                ConflictAnswer::KeepBoth => {
                    let d = names::free_name(&dst, src_is_dir).map_err(|e| Fail::Err(dst.clone(), e))?;
                    return Ok(Some((d, Place::New)));
                }
                ConflictAnswer::RenameTo(n) => {
                    names::valid_name(OsStr::new(&n)).map_err(|e| Fail::Err(dst.clone(), e))?;
                    dst = dst.with_file_name(n);
                }
                ConflictAnswer::Cancel => return Err(Fail::Cancel),
            }
        }
    }

    fn ask(
        &mut self,
        src: &Path,
        smeta: Option<&Metadata>,
        dst: &Path,
        dmeta: &Metadata,
        both_dirs: bool,
    ) -> R<(ConflictAnswer, bool)> {
        let conflict = Conflict {
            src: src.into(),
            dst: dst.into(),
            src_entry: smeta.map(|m| entry_of(src, m)),
            dst_entry: Some(entry_of(dst, dmeta)),
            both_dirs,
        };
        self.view.waiting = true;
        let out = self.out;
        let job = self.view.id;
        let r = self.ctl.wait_answer(|| out.send(Event::JobConflict { job, conflict }));
        self.view.waiting = false;
        match r {
            Some(a) => {
                self.emit(true);
                Ok(a)
            }
            None => Err(Fail::Cancel),
        }
    }

    // ---------------------------------------------------------------- copiar

    pub(crate) fn copy_entry(&mut self, src: &Path, sm: &Metadata, dst: &Path, place: Place) -> R {
        self.copy_at(src, src, sm, dst, place)
    }

    /// `real` es por dónde se lee (anclado a la carpeta ya abierta, ver [`pin_dir`]); `src`, el
    /// nombre que se muestra y se anota.
    fn copy_at(&mut self, src: &Path, real: &Path, sm: &Metadata, dst: &Path, place: Place) -> R {
        self.check()?;
        self.view.current = Some(src.into());
        let ft = sm.file_type();
        if ft.is_dir() {
            let made = place != Place::Merge;
            if made {
                if place == Place::Replace {
                    self.clear_dst(dst)?;
                }
                // 0700 mientras se llena; los permisos de verdad se ponen al final.
                DirBuilder::new().mode(0o700).create(dst).map_err(|e| io_fail(&e, dst))?;
                self.note_created(dst);
            }
            self.add_item();
            let pin = pin_dir(real).map_err(|e| io_fail(&e, src))?;
            let rd = fs::read_dir(&pin.root).map_err(|e| io_fail(&e, src))?;
            for ent in rd {
                let ent = match ent {
                    Ok(e) => e,
                    Err(e) => {
                        self.failed.push((src.into(), FsError::from_io(&e, src)));
                        continue;
                    }
                };
                let cs = src.join(ent.file_name());
                let cr = pin.root.join(ent.file_name());
                let cm = match fs::symlink_metadata(&cr) {
                    Ok(m) => m,
                    Err(e) => {
                        self.failed.push((cs.clone(), FsError::from_io(&e, &cs)));
                        continue;
                    }
                };
                let cd = dst.join(ent.file_name());
                let r = if made { Ok(Some((cd, Place::New))) } else { self.resolve(&cs, Some(&cm), cd, Mode::Copy) };
                let r = match r {
                    Ok(Some((d, p))) => self.copy_at(&cs, &cr, &cm, &d, p),
                    Ok(None) => {
                        self.skip(&cs, &cm, true);
                        Ok(())
                    }
                    Err(e) => Err(e),
                };
                self.soft(r)?;
            }
            if made && let Err(e) = apply_meta(real, dst, sm) {
                log::warn!("ops: no se pudieron poner permisos/fechas a {}: {e}", dst.display());
            }
            Ok(())
        } else if ft.is_symlink() {
            let target = fs::read_link(real).map_err(|e| io_fail(&e, src))?;
            let tmp = self.symlink_temp(&target, dst)?;
            let _ = set_symlink_times(&tmp, sm);
            self.finalize(&tmp, dst, place)?;
            if place == Place::New {
                self.note_created(dst);
            }
            self.add_item();
            Ok(())
        } else if ft.is_file() {
            self.copy_file_from(src, real, sm, dst, place, true)?;
            self.add_item();
            Ok(())
        } else {
            Err(other(
                src,
                fill(tr("{path}: sockets, FIFOs and devices are not copied"), &[("path", &src.display().to_string())]),
            ))
        }
    }

    /// Copia un archivo regular a un temporal junto al destino y lo renombra al final.
    pub(crate) fn copy_file(&mut self, src: &Path, sm: &Metadata, dst: &Path, place: Place, keep_times: bool) -> R {
        self.copy_file_from(src, src, sm, dst, place, keep_times)
    }

    fn copy_file_from(
        &mut self,
        src: &Path,
        real: &Path,
        sm: &Metadata,
        dst: &Path,
        place: Place,
        keep_times: bool,
    ) -> R {
        let mut input = open_regular(real).map_err(|e| io_fail(&e, src))?;
        // Tope: lo que medía al abrir. Un archivo que sigue creciendo (un log) no se persigue
        // hasta que el escritor pare; la copia es una foto consistente de lo que había. Con
        // tamaño 0 (procfs, sysfs) no hay tope: se lee hasta el final.
        let im = input.metadata().ok();
        let limit = im.as_ref().map(|m| m.len()).filter(|&n| n > 0);
        // Disperso: ocupa menos bloques que su tamaño. Se copia saltando los huecos.
        let sparse = im.as_ref().is_some_and(|m| m.blocks().saturating_mul(512) < m.len());
        let (tmp, mut output) = self.create_temp(dst, 0o600)?;
        let mut guard = TmpFile(Some(tmp.clone()));
        self.pump(&mut input, &mut output, src, dst, limit, sparse)?;
        let mode = keep_mode(sm, &output);
        output.set_permissions(Permissions::from_mode(mode)).map_err(|e| io_fail(&e, dst))?;
        // Atributos extendidos y ACL. Si la ACL no se pudo poner, la copia no puede quedar más
        // abierta que el original: solo el dueño.
        if copy_xattrs(&input, &output) {
            log::warn!("ops: no se pudo copiar la ACL de {}; la copia queda solo para el dueño", src.display());
            output.set_permissions(Permissions::from_mode(mode & !0o077)).map_err(|e| io_fail(&e, dst))?;
        }
        if keep_times {
            output.set_times(times_of(sm)).map_err(|e| io_fail(&e, dst))?;
        }
        self.finalize_file(&tmp, &output, dst, place)?;
        drop(output);
        guard.disarm();
        if place == Place::New {
            self.note_created(dst);
        }
        Ok(())
    }

    /// Pasa los bytes en bloques de `CHUNK`: `copy_file_range` si se puede, si no read/write.
    /// Con `sparse` (y tope conocido) los huecos del original no se leen ni se escriben: se salta
    /// a la siguiente zona con datos (`SEEK_DATA`) y los bloques de ceros quedan como huecos.
    fn pump(
        &mut self,
        input: &mut File,
        output: &mut File,
        src: &Path,
        dst: &Path,
        limit: Option<u64>,
        sparse: bool,
    ) -> R {
        let sparse = sparse && limit.is_some();
        let mut copied = 0u64;
        let r = self.pump_inner(input, output, src, dst, limit, sparse, &mut copied);
        if r.is_ok() && sparse {
            // Un hueco al final no se escribió: el tamaño se pone aparte.
            output.set_len(copied).map_err(|e| io_fail(&e, dst))?;
        }
        r
    }

    #[allow(clippy::too_many_arguments)]
    fn pump_inner(
        &mut self,
        input: &mut File,
        output: &mut File,
        src: &Path,
        dst: &Path,
        limit: Option<u64>,
        sparse: bool,
        copied: &mut u64,
    ) -> R {
        use std::io::{Seek, SeekFrom};
        let mut cfr = !sparse;
        loop {
            self.check()?;
            if sparse && let Some(l) = limit {
                // SAFETY: descriptor propio abierto; lseek no toca memoria.
                let d = unsafe { libc::lseek(input.as_raw_fd(), *copied as libc::off_t, libc::SEEK_DATA) };
                let next = if d < 0 { l } else { (d as u64).min(l) };
                if next > *copied {
                    self.add_bytes(next - *copied);
                    *copied = next;
                }
                input.seek(SeekFrom::Start(*copied)).map_err(|e| io_fail(&e, src))?;
                output.seek(SeekFrom::Start(*copied)).map_err(|e| io_fail(&e, dst))?;
            }
            let copied_now = *copied;
            // Cuánto falta hasta el tope (si lo hay) y de a cuánto leer.
            let want = match limit {
                Some(l) if copied_now >= l => return Ok(()),
                Some(l) => CHUNK.min((l - copied_now).min(CHUNK as u64) as usize),
                None => CHUNK,
            };
            let n = if cfr {
                match copy_range(input, output, want) {
                    // Algunos FS (procfs, sysfs) dicen tamaño 0 pero sí tienen datos.
                    Ok(0) if copied_now == 0 => {
                        cfr = false;
                        continue;
                    }
                    Ok(n) => n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e)
                        if matches!(
                            e.raw_os_error(),
                            Some(libc::EXDEV | libc::ENOSYS | libc::EINVAL | libc::EOPNOTSUPP | libc::EPERM)
                        ) =>
                    {
                        cfr = false;
                        continue;
                    }
                    Err(e) => return Err(io_fail(&e, src)),
                }
            } else {
                if self.buf.is_empty() {
                    self.buf = vec![0; CHUNK];
                }
                let n = match input.read(&mut self.buf[..want]) {
                    Ok(n) => n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(io_fail(&e, src)),
                };
                if sparse {
                    write_sparse(output, &self.buf[..n]).map_err(|e| io_fail(&e, dst))?;
                } else {
                    output.write_all(&self.buf[..n]).map_err(|e| io_fail(&e, dst))?;
                }
                n
            };
            if n == 0 {
                return Ok(());
            }
            *copied += n as u64;
            self.add_bytes(n as u64);
            if let Some(p) = self.cfg.chunk_pause {
                std::thread::sleep(p);
            }
        }
    }

    /// Pone el temporal en su lugar. Si falla, borra el temporal.
    pub(crate) fn finalize(&mut self, tmp: &Path, dst: &Path, place: Place) -> R {
        let r = match place {
            Place::Replace => {
                if fs::symlink_metadata(dst).is_ok_and(|m| m.is_dir()) {
                    self.shield += 1;
                    let r = self.remove_tree(dst, false);
                    self.shield -= 1;
                    if let Err(e) = r {
                        let _ = fs::remove_file(tmp);
                        return Err(e);
                    }
                }
                fs::rename(tmp, dst)
            }
            _ => rename_noreplace(tmp, dst),
        };
        if let Err(e) = r {
            let _ = fs::remove_file(tmp);
            return Err(io_fail(&e, dst));
        }
        Ok(())
    }

    /// Antes de reemplazar algo de otro tipo (carpeta por archivo o al revés), se quita.
    fn clear_dst(&mut self, dst: &Path) -> R {
        match fs::symlink_metadata(dst) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(io_fail(&e, dst)),
            Ok(m) if m.is_dir() => {
                self.shield += 1;
                let r = self.remove_tree(dst, false);
                self.shield -= 1;
                r
            }
            Ok(_) => fs::remove_file(dst).map_err(|e| io_fail(&e, dst)),
        }
    }

    // ---------------------------------------------------------------- mover y borrar

    pub(crate) fn move_entry(&mut self, src: &Path, sm: &Metadata, dst: &Path, place: Place) -> R {
        self.check()?;
        self.view.current = Some(src.into());
        match place {
            Place::Merge => {
                let rd = fs::read_dir(src).map_err(|e| io_fail(&e, src))?;
                for ent in rd {
                    let ent = match ent {
                        Ok(e) => e,
                        Err(e) => {
                            self.failed.push((src.into(), FsError::from_io(&e, src)));
                            continue;
                        }
                    };
                    let cs = ent.path();
                    let cm = match fs::symlink_metadata(&cs) {
                        Ok(m) => m,
                        Err(e) => {
                            self.failed.push((cs.clone(), FsError::from_io(&e, &cs)));
                            continue;
                        }
                    };
                    let r = match self.resolve(&cs, Some(&cm), dst.join(ent.file_name()), Mode::Move) {
                        Ok(Some((d, p))) => self.move_entry(&cs, &cm, &d, p),
                        Ok(None) => {
                            self.skip(&cs, &cm, false);
                            Ok(())
                        }
                        Err(e) => Err(e),
                    };
                    self.soft(r)?;
                }
                // Si quedó vacía (no se saltó nada), la carpeta de origen sobra.
                if fs::remove_dir(src).is_ok() {
                    self.journal.push(UndoOp::RemovedDir { path: src.into(), mode: sm.mode() & 0o7777 });
                }
                self.add_item();
                Ok(())
            }
            Place::SameFile => {
                fs::rename(src, dst).map_err(|e| io_fail(&e, src))?;
                self.note_moved(src, dst);
                self.add_item();
                Ok(())
            }
            Place::New | Place::Replace => {
                if sm.is_dir() && dst.starts_with(src) {
                    return Err(Fail::Err(src.into(), FsError::IntoItself));
                }
                // Reemplazar algo de otro tipo: lo de antes se aparta a un temporal y se borra
                // recién cuando el movimiento salió bien; si falla, vuelve a su lugar.
                if place == Place::Replace && fs::symlink_metadata(dst).is_ok_and(|m| m.is_dir() != sm.is_dir()) {
                    let aside = self.aside(dst);
                    rename_noreplace(dst, &aside).map_err(|e| io_fail(&e, dst))?;
                    let (fails, mark) = (self.failed.len(), self.journal.len());
                    // `dst` quedó libre: se ocupa sin pisar (si otro lo tomó entre medias, falla).
                    let (r, src_touched) = self.move_into(src, sm, dst, Place::New);
                    if r.is_ok() && self.failed.len() == fails {
                        return self.clear_dst(&aside);
                    }
                    if src_touched {
                        // Ya se empezó a borrar el origen: en `dst` está el único ejemplar de lo
                        // ya borrado, así que no se toca. Lo apartado no puede volver a su nombre
                        // (lo ocupa `dst`) y se deja a la vista con un nombre libre.
                        self.unhide_aside(&aside, dst);
                        return r;
                    }
                    // Falló antes de tocar el origen (sigue entero): se deshace la copia incompleta
                    // (solo lo que creó este trabajo, comprobando que sea lo mismo: lo que otro
                    // proceso haya puesto en `dst` se queda) y lo apartado vuelve a su nombre. Si
                    // no se puede, queda a la vista con otro nombre y se avisa dónde.
                    self.rollback(mark);
                    if rename_noreplace(&aside, dst).is_err() {
                        self.unhide_aside(&aside, dst);
                    }
                    return r;
                }
                self.move_into(src, sm, dst, place).0
            }
        }
    }

    /// Lo apartado (`.….nido-part`) que no pudo volver a `dst` se renombra a un nombre libre y
    /// visible («nombre (anterior)», «nombre (anterior) (2)», …) y se avisa en `failed`.
    fn unhide_aside(&mut self, aside: &Path, dst: &Path) {
        let is_dir = fs::symlink_metadata(aside).is_ok_and(|m| m.is_dir());
        let name = dst.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let cand = dst.with_file_name(fill(tr("{name} (previous)"), &[("name", &name)]));
        let target = match fs::symlink_metadata(&cand) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(cand),
            _ => names::free_name(&cand, is_dir),
        };
        let (path, err) = match target {
            Ok(t) => match rename_noreplace(aside, &t) {
                Ok(()) => {
                    let msg = fill(tr("the replaced item was kept as {path}"), &[("path", &t.display().to_string())]);
                    (t, FsError::Other(msg))
                }
                Err(e) => (aside.into(), FsError::from_io(&e, aside)),
            },
            Err(e) => (aside.into(), e),
        };
        self.failed.push((path, err));
    }

    /// Mueve `src` a `dst` (libre, o del mismo tipo si es `Replace`): `rename`, o copiar y
    /// borrar si es otro sistema de archivos. El `bool` dice si se empezó a borrar el origen:
    /// desde ese momento `dst` puede tener el único ejemplar de algo y no se debe borrar.
    fn move_into(&mut self, src: &Path, sm: &fs::Metadata, dst: &Path, place: Place) -> (R, bool) {
        let r = if place == Place::New { rename_noreplace(src, dst) } else { fs::rename(src, dst) };
        match r {
            Ok(()) => {
                self.note_moved(src, dst);
                self.add_item();
                (Ok(()), false)
            }
            Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {
                // Otro sistema de archivos: copiar entero y después borrar el origen.
                let mark = self.journal.len();
                let fails = self.failed.len();
                if let Err(f) = self.copy_entry(src, sm, dst, place) {
                    return (Err(f), false);
                }
                if self.failed.len() != fails {
                    // Algo no se pudo copiar: el origen queda entero y lo copiado, en el diario.
                    return (Ok(()), false);
                }
                // Antes de borrar el único otro ejemplar, lo copiado tiene que estar en el disco
                // (un corte de luz no puede dejar la copia vacía y el origen ya borrado).
                if let Err(e) = sync_fs_of(dst) {
                    return (Err(io_fail(&e, dst)), false);
                }
                let fails = self.failed.len();
                self.shield += 1;
                let r = self.remove_tree(src, false);
                self.shield -= 1;
                // El diario se reescribe recién ahora, con el estado final a la vista.
                self.journal.truncate(mark);
                if r.is_ok() && self.failed.len() == fails {
                    self.note_moved(src, dst);
                } else {
                    // El origen quedó a medias: lo que falta en él solo está en `dst`. Ni
                    // `Created` (deshacer borraría esos únicos ejemplares) ni `Moved` (el origen
                    // no está libre): este elemento no se deshace y se avisa.
                    let msg = fill(
                        tr("could not remove all of the original; the full copy stays at {dst}"),
                        &[("dst", &dst.display().to_string())],
                    );
                    self.failed.push((src.into(), FsError::Other(msg)));
                }
                (r, true)
            }
            Err(e) => (Err(io_fail(&e, src)), false),
        }
    }

    /// Borra un árbol sin seguir enlaces. Los errores de lo de adentro se anotan y se sigue.
    pub(crate) fn remove_tree(&mut self, p: &Path, count: bool) -> R {
        self.remove_at(p, p, count)
    }

    /// Lo de adentro se recorre por la carpeta ya abierta ([`pin_dir`]): si mientras tanto
    /// alguien cambia una carpeta por un enlace (un servidor de red, una carpeta compartida),
    /// no se borra lo que hay del otro lado del enlace.
    fn remove_at(&mut self, p: &Path, real: &Path, count: bool) -> R {
        self.check()?;
        let m = fs::symlink_metadata(real).map_err(|e| io_fail(&e, p))?;
        if m.is_dir() {
            self.view.current = Some(p.into());
            let fails = self.failed.len();
            let pin = pin_dir(real).map_err(|e| io_fail(&e, p))?;
            let rd = fs::read_dir(&pin.root).map_err(|e| io_fail(&e, p))?;
            for ent in rd {
                let r = match ent {
                    Ok(ent) => self.remove_at(&p.join(ent.file_name()), &pin.root.join(ent.file_name()), count),
                    Err(e) => Err(io_fail(&e, p)),
                };
                self.soft(r)?;
            }
            drop(pin);
            if self.failed.len() != fails {
                // Ya se avisó lo que no se pudo borrar; la carpeta no va a estar vacía.
                return Ok(());
            }
            fs::remove_dir(real).map_err(|e| io_fail(&e, p))?;
        } else {
            fs::remove_file(real).map_err(|e| io_fail(&e, p))?;
        }
        if count {
            self.add_item();
        }
        Ok(())
    }

    // ---------------------------------------------------------------- deshacer

    fn undo_all(&mut self, mut ops: Vec<UndoOp>) -> R {
        self.set_totals(ops.len() as u64, None);
        self.note_ours(&ops);
        // Ciclos de renombrado (a→b, b→a): lo que tiene que volver a un nombre que hoy ocupa
        // otro del mismo diario se aparta antes a un temporal.
        let tos: HashSet<PathBuf> = ops
            .iter()
            .filter_map(|o| match o {
                UndoOp::Moved { to, .. } => Some(to.clone()),
                _ => None,
            })
            .collect();
        for op in &mut ops {
            if let UndoOp::Moved { from, to, .. } = op
                && from != to
                && tos.contains(from)
            {
                let tmp = self.aside(to);
                if rename_noreplace(to, &tmp).is_ok() {
                    *to = tmp;
                }
            }
        }
        for op in ops.into_iter().rev() {
            self.check()?;
            let r = self.undo_op(op, false);
            self.soft(r)?;
        }
        Ok(())
    }

    fn undo_op(&mut self, op: UndoOp, quiet: bool) -> R {
        match op {
            UndoOp::Created(p, id) => {
                let m = match fs::symlink_metadata(&p) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
                    Err(e) => return Err(io_fail(&e, &p)),
                    Ok(m) => m,
                };
                if id.is_some_and(|i| !i.matches(&m, true)) {
                    return Err(changed(&p));
                }
                match self.remove_created(&p, m.is_dir()) {
                    Ok(()) => {}
                    Err(e) if m.is_dir() && e.raw_os_error() == Some(libc::ENOTEMPTY) => {
                        return Err(other(
                            &p,
                            fill(tr("{path}: it has new files, left in place"), &[("path", &p.display().to_string())]),
                        ));
                    }
                    Err(e) => return Err(io_fail(&e, &p)),
                }
                self.add_item();
                Ok(())
            }
            UndoOp::Moved { from, to, id } => {
                let m = fs::symlink_metadata(&to).map_err(|e| io_fail(&e, &to))?;
                if id.is_some_and(|i| !i.matches(&m, false)) {
                    return Err(changed(&to));
                }
                if fs::symlink_metadata(&from).is_ok() {
                    return Err(Fail::Err(from.clone(), FsError::AlreadyExists(from)));
                }
                let mark = self.journal.len();
                let r = self.move_entry(&to, &m, &from, Place::New);
                if matches!(r, Err(Fail::Cancel)) {
                    self.rollback(mark);
                }
                self.journal.truncate(mark);
                if r.is_ok() && !quiet {
                    self.created.push(from);
                }
                r
            }
            UndoOp::RemovedDir { path, mode } => match DirBuilder::new().mode(mode).create(&path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
                Err(e) => Err(io_fail(&e, &path)),
            },
            UndoOp::Chmod { path, mode } => {
                fs::set_permissions(&path, Permissions::from_mode(mode)).map_err(|e| io_fail(&e, &path))?;
                self.add_item();
                Ok(())
            }
        }
    }

    /// Anota en el diario algo que acaba de crear el trabajo, con su identidad de ahora.
    pub(crate) fn note_created(&mut self, p: &Path) {
        self.journal.push(UndoOp::Created(p.into(), Ident::at(p)));
    }

    fn note_moved(&mut self, from: &Path, to: &Path) {
        self.journal.push(UndoOp::Moved { from: from.into(), to: to.into(), id: Ident::at(to) });
    }

    fn note_ours(&mut self, ops: &[UndoOp]) {
        for op in ops {
            if let UndoOp::Created(p, _) = op {
                self.ours.insert(p.clone());
            }
        }
    }

    /// Borra algo que creó el trabajo. Si su carpeta también es nuestra y quedó sin permiso de
    /// escritura (se copió una carpeta de solo lectura), se lo devuelve un momento.
    fn remove_created(&self, p: &Path, is_dir: bool) -> io::Result<()> {
        let rm = || if is_dir { fs::remove_dir(p) } else { fs::remove_file(p) };
        match rm() {
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                let Some(parent) = p.parent().filter(|d| self.ours.contains(*d)) else { return Err(e) };
                let old = fs::symlink_metadata(parent)?.mode() & 0o7777;
                if old & 0o300 == 0o300 {
                    return Err(e);
                }
                fs::set_permissions(parent, Permissions::from_mode(old | 0o700))?;
                let r = rm();
                let _ = fs::set_permissions(parent, Permissions::from_mode(old));
                r
            }
            r => r,
        }
    }

    /// Deshace (sin poder cancelar) lo anotado en el diario desde `mark`.
    fn rollback(&mut self, mark: usize) {
        let ops = self.journal.split_off(mark);
        self.note_ours(&ops);
        let fails = self.failed.len();
        self.shield += 1;
        for op in ops.into_iter().rev() {
            if let Err(Fail::Err(p, e)) = self.undo_op(op, true) {
                log::warn!("ops: al cancelar no se pudo deshacer {}: {e}", p.display());
            }
        }
        self.shield -= 1;
        self.failed.truncate(fails);
        self.journal.truncate(mark);
    }

    /// Lo que salió de un temporal y se movió a su lugar cuenta como creado (no como movido:
    /// deshacer debe borrarlo, no devolverlo al temporal).
    pub(crate) fn adopt(&mut self, mark: usize) {
        let ops = self.journal.split_off(mark);
        for op in ops {
            match op {
                UndoOp::Moved { to, .. } => self.record_tree(&to),
                c @ UndoOp::Created(..) => self.journal.push(c),
                UndoOp::RemovedDir { .. } | UndoOp::Chmod { .. } => {}
            }
        }
    }

    fn record_tree(&mut self, p: &Path) {
        self.note_created(p);
        if fs::symlink_metadata(p).is_ok_and(|m| m.is_dir())
            && let Ok(rd) = fs::read_dir(p)
        {
            for e in rd.flatten() {
                self.record_tree(&e.path());
            }
        }
    }

    // ---------------------------------------------------------------- trabajos

    fn dest_dir(dest: &Path) -> R<Metadata> {
        let dm = fs::metadata(dest).map_err(|e| io_fail(&e, dest))?;
        if !dm.is_dir() {
            return Err(Fail::Err(dest.into(), FsError::NotADirectory(dest.into())));
        }
        Ok(dm)
    }

    fn transfer(&mut self, sources: Vec<PathBuf>, dest: &Path, mode: Mode) -> R {
        let dm = Self::dest_dir(dest)?;
        clean_stale(dest);
        let cdest = fs::canonicalize(dest).unwrap_or_else(|_| dest.into());
        let mut acc = (0, 0);
        for s in &sources {
            if let Ok(m) = fs::symlink_metadata(s) {
                if mode == Mode::Move && m.dev() == dm.dev() {
                    acc.0 += 1;
                } else {
                    self.measure(s, &m, &mut acc)?;
                }
            }
        }
        self.set_totals(acc.0, Some(acc.1));
        self.top(sources, |run, src| {
            let sm = fs::symlink_metadata(&src).map_err(|e| io_fail(&e, &src))?;
            let name = src
                .file_name()
                .ok_or_else(|| Fail::Err(src.clone(), FsError::InvalidName(src.display().to_string())))?;
            if sm.is_dir() {
                let cs = fs::canonicalize(&src).unwrap_or_else(|_| src.clone());
                if cdest.starts_with(&cs) {
                    return Err(Fail::Err(src.clone(), FsError::IntoItself));
                }
            }
            let deep = !(mode == Mode::Move && sm.dev() == dm.dev());
            let Some((dst, place)) = run.resolve(&src, Some(&sm), dest.join(name), mode)? else {
                run.skip(&src, &sm, deep);
                return Ok(None);
            };
            match mode {
                Mode::Copy => run.copy_entry(&src, &sm, &dst, place)?,
                _ => run.move_entry(&src, &sm, &dst, place)?,
            }
            Ok(Some(dst))
        })
    }

    fn link(&mut self, sources: Vec<PathBuf>, dest: &Path) -> R {
        Self::dest_dir(dest)?;
        self.set_totals(sources.len() as u64, None);
        self.top(sources, |run, src| {
            let abs = std::path::absolute(&src).map_err(|e| io_fail(&e, &src))?;
            let name = abs
                .file_name()
                .ok_or_else(|| Fail::Err(src.clone(), FsError::InvalidName(src.display().to_string())))?;
            let sm = fs::symlink_metadata(&abs).ok();
            let Some((dst, place)) = run.resolve(&abs, sm.as_ref(), dest.join(name), Mode::Link)? else {
                run.add_item();
                return Ok(None);
            };
            let tmp = run.symlink_temp(&abs, &dst)?;
            run.finalize(&tmp, &dst, place)?;
            if place == Place::New {
                run.note_created(&dst);
            }
            run.add_item();
            Ok(Some(dst))
        })
    }

    fn delete(&mut self, paths: Vec<PathBuf>) -> R {
        let mut acc = (0, 0);
        for p in &paths {
            if let Ok(m) = fs::symlink_metadata(p) {
                self.measure(p, &m, &mut acc)?;
            }
        }
        self.set_totals(acc.0, None);
        // Borrar para siempre no va al diario: no se puede deshacer.
        self.top(paths, |run, p| run.remove_tree(&p, true).map(|()| None))
    }

    fn rename_many(&mut self, pairs: Vec<(PathBuf, PathBuf)>) -> R {
        self.set_totals(pairs.len() as u64, None);
        let froms: HashSet<PathBuf> = pairs.iter().map(|(f, _)| f.clone()).collect();
        // Fase 1: lo que va a parar sobre el nombre de otro del lote (a→b, b→a) se aparta antes
        // a un temporal, para que los ciclos funcionen.
        let mut staged = Vec::with_capacity(pairs.len());
        for (from, to) in pairs {
            if to != from && froms.contains(&to) {
                let tmp = self.aside(&from);
                match rename_noreplace(&from, &tmp) {
                    Ok(()) => staged.push((tmp, from, to)),
                    Err(e) => self.failed.push((from.clone(), FsError::from_io(&e, &from))),
                }
            } else {
                staged.push((from.clone(), from, to));
            }
        }
        let parked: Vec<(PathBuf, PathBuf)> =
            staged.iter().filter(|(c, o, _)| c != o).map(|(c, o, _)| (c.clone(), o.clone())).collect();
        let r = self.top(staged, |run, (cur, orig, to)| {
            let r = run.rename_one(&cur, &orig, &to);
            if r.is_err() && cur != orig && fs::symlink_metadata(&cur).is_ok() {
                let _ = rename_noreplace(&cur, &orig);
            }
            r
        });
        // Lo que quedó apartado (se saltó, falló, o se canceló antes de llegarle) no puede
        // quedarse escondido en su temporal: vuelve a su nombre, o a uno libre si ya se ocupó.
        for (tmp, orig) in parked {
            if fs::symlink_metadata(&tmp).is_err() {
                continue;
            }
            match rename_noreplace(&tmp, &orig) {
                Ok(()) => {}
                Err(_) => {
                    let is_dir = fs::symlink_metadata(&tmp).is_ok_and(|m| m.is_dir());
                    let moved = names::free_name(&orig, is_dir)
                        .map_err(|e| io::Error::other(e.to_string()))
                        .and_then(|free| rename_noreplace(&tmp, &free).map(|()| free));
                    match moved {
                        Ok(free) => self.failed.push((
                            orig.clone(),
                            FsError::Other(fill(
                                tr("{path}: its name was already taken, it was kept as {new}"),
                                &[("path", &orig.display().to_string()), ("new", &free.display().to_string())],
                            )),
                        )),
                        Err(e) => {
                            log::warn!("ops: {} quedó en {}: {e}", orig.display(), tmp.display());
                            self.failed.push((tmp.clone(), FsError::from_io(&e, &tmp)));
                        }
                    }
                }
            }
        }
        r
    }

    fn rename_one(&mut self, cur: &Path, orig: &Path, to: &Path) -> R<Option<PathBuf>> {
        if to == orig {
            self.add_item();
            return Ok(None);
        }
        let name =
            to.file_name().ok_or_else(|| Fail::Err(to.into(), FsError::InvalidName(to.display().to_string())))?;
        names::valid_name(name).map_err(|e| Fail::Err(to.into(), e))?;
        let sm = fs::symlink_metadata(cur).map_err(|e| io_fail(&e, orig))?;
        if sm.is_dir() && to.starts_with(orig) {
            return Err(Fail::Err(orig.into(), FsError::IntoItself));
        }
        let Some((dst, place)) = self.resolve(cur, Some(&sm), to.into(), Mode::Move)? else {
            self.add_item();
            return Ok(None);
        };
        let mark = self.journal.len();
        self.move_entry(cur, &sm, &dst, place)?;
        // El diario debe hablar del nombre original, no del temporal de la fase 1.
        for op in &mut self.journal[mark..] {
            if let UndoOp::Moved { from, .. } = op
                && from == cur
            {
                *from = orig.into();
            }
        }
        Ok(Some(dst))
    }

    fn mkdir(&mut self, path: &Path) -> R {
        let name = path.file_name().unwrap_or_default();
        names::valid_name(name).map_err(|e| Fail::Err(path.into(), e))?;
        self.set_totals(1, None);
        DirBuilder::new().create(path).map_err(|e| io_fail(&e, path))?;
        self.note_created(path);
        self.created.push(path.into());
        self.add_item();
        Ok(())
    }

    fn touch(&mut self, path: &Path, template: Option<&Path>) -> R {
        let name = path.file_name().unwrap_or_default();
        names::valid_name(name).map_err(|e| Fail::Err(path.into(), e))?;
        self.set_totals(1, None);
        match template {
            None => {
                OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o666)
                    .open(path)
                    .map_err(|e| io_fail(&e, path))?;
                self.note_created(path);
            }
            Some(t) => {
                let tm = fs::metadata(t).map_err(|e| io_fail(&e, t))?;
                if !tm.is_file() {
                    return Err(other(
                        t,
                        fill(tr("{path}: the template is not a file"), &[("path", &t.display().to_string())]),
                    ));
                }
                if fs::symlink_metadata(path).is_ok() {
                    return Err(Fail::Err(path.into(), FsError::AlreadyExists(path.into())));
                }
                // Con el contenido y los permisos de la plantilla, pero con fecha de ahora. Las
                // plantillas suelen ser enlaces (a /usr/share): se resuelven antes, porque
                // `copy_file` abre con `O_NOFOLLOW`.
                let real = fs::canonicalize(t).map_err(|e| io_fail(&e, t))?;
                self.copy_file(&real, &tm, path, Place::New, false)?;
            }
        }
        self.created.push(path.into());
        self.add_item();
        Ok(())
    }

    /// Anota o quita los nombres en el `.hidden` de cada carpeta. El archivo se reescribe entero
    /// (temporal + renombre), conservando las líneas que ya tenía; si queda vacío, se borra.
    fn set_hidden(&mut self, paths: Vec<PathBuf>, hide: bool) -> R {
        let mut by_dir: std::collections::BTreeMap<PathBuf, Vec<std::ffi::OsString>> = Default::default();
        for p in &paths {
            let (Some(dir), Some(name)) = (p.parent(), p.file_name()) else { continue };
            // Los que empiezan con punto ya están ocultos y no se pueden mostrar sin renombrar.
            if name.as_bytes().contains(&b'\n') {
                // `.hidden` es una lista por líneas: ese nombre no se puede anotar.
                self.failed.push((p.clone(), FsError::InvalidName(name.to_string_lossy().into_owned())));
                continue;
            }
            if name.as_bytes().first() == Some(&b'.') {
                continue;
            }
            by_dir.entry(dir.to_path_buf()).or_default().push(name.to_os_string());
        }
        self.set_totals(paths.len() as u64, None);
        for (dir, names) in by_dir {
            self.check()?;
            let file = dir.join(".hidden");
            let old = match fs::read(&file) {
                Ok(b) => b,
                Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
                Err(e) => return Err(io_fail(&e, &file)),
            };
            let mut lines: Vec<Vec<u8>> =
                old.split(|&c| c == b'\n').filter(|l| !l.is_empty()).map(<[u8]>::to_vec).collect();
            for n in &names {
                let n = n.as_bytes().to_vec();
                if hide {
                    if !lines.contains(&n) {
                        lines.push(n);
                    }
                } else {
                    lines.retain(|l| *l != n);
                }
            }
            if lines.is_empty() {
                match fs::remove_file(&file) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(io_fail(&e, &file)),
                    _ => {}
                }
            } else {
                let mut data = lines.join(&b'\n');
                data.push(b'\n');
                let (tmp, mut out) = self.create_temp(&file, 0o644)?;
                let mut guard = TmpFile(Some(tmp.clone()));
                out.write_all(&data).map_err(|e| io_fail(&e, &file))?;
                self.finalize_file(&tmp, &out, &file, Place::Replace)?;
                drop(out);
                guard.0 = None;
            }
            for _ in &names {
                self.add_item();
            }
        }
        Ok(())
    }

    fn chmod(&mut self, paths: Vec<PathBuf>, mode: u32, recursive: bool) -> R {
        let mut acc = (0, 0);
        for p in &paths {
            match fs::symlink_metadata(p) {
                Ok(m) if recursive => self.measure(p, &m, &mut acc)?,
                _ => acc.0 += 1,
            }
        }
        self.set_totals(acc.0, None);
        self.top(paths, |run, p| run.chmod_one(&p, mode, recursive, true).map(|()| None))
    }

    /// Lo de primer nivel recibe `mode` tal cual. Dentro, al ser recursivo: los archivos reciben
    /// `mode` y las carpetas además `x` donde haya `r`, para que se puedan seguir abriendo.
    /// Los enlaces simbólicos no se tocan (`chmod` seguiría el enlace).
    fn chmod_one(&mut self, p: &Path, mode: u32, recursive: bool, top: bool) -> R {
        self.chmod_at(p, p, mode, recursive, top)
    }

    /// Se cambia por un descriptor abierto sin seguir enlaces: si entre el `lstat` y el `chmod`
    /// alguien pone un enlace en su lugar, no se le cambian los permisos a lo que apunta.
    fn chmod_at(&mut self, p: &Path, real: &Path, mode: u32, recursive: bool, top: bool) -> R {
        self.check()?;
        let m = fs::symlink_metadata(real).map_err(|e| io_fail(&e, p))?;
        if m.file_type().is_symlink() {
            self.add_item();
            return Ok(());
        }
        if recursive && m.is_dir() {
            let pin = pin_dir(real).map_err(|e| io_fail(&e, p))?;
            let rd = fs::read_dir(&pin.root).map_err(|e| io_fail(&e, p))?;
            for e in rd {
                let r = match e {
                    Ok(e) => self.chmod_at(&p.join(e.file_name()), &pin.root.join(e.file_name()), mode, true, false),
                    Err(e) => Err(io_fail(&e, p)),
                };
                self.soft(r)?;
            }
        }
        let new = if top || !m.is_dir() { mode & 0o7777 } else { (mode | ((mode & 0o444) >> 2)) & 0o7777 };
        let old = m.mode() & 0o7777;
        if old != new {
            chmod_nofollow(real, &m, new).map_err(|e| io_fail(&e, p))?;
            self.journal.push(UndoOp::Chmod { path: p.into(), mode: old });
        }
        self.add_item();
        Ok(())
    }

    fn write_data(&mut self, bytes: &[u8], name: &str, dest: &Path) -> R {
        names::valid_name(OsStr::new(name)).map_err(|e| Fail::Err(dest.join(name), e))?;
        Self::dest_dir(dest)?;
        clean_stale(dest);
        self.set_totals(1, Some(bytes.len() as u64));
        let Some((dst, place)) = self.resolve(Path::new(name), None, dest.join(name), Mode::Create)? else {
            return Ok(());
        };
        let (tmp, mut f) = self.create_temp(&dst, 0o666)?;
        let mut guard = TmpFile(Some(tmp.clone()));
        for chunk in bytes.chunks(CHUNK) {
            self.check()?;
            f.write_all(chunk).map_err(|e| io_fail(&e, &dst))?;
            self.add_bytes(chunk.len() as u64);
        }
        // Lo pegado suele ser el único ejemplar (una imagen del portapapeles).
        f.sync_all().map_err(|e| io_fail(&e, &dst))?;
        self.finalize_file(&tmp, &f, &dst, place)?;
        drop(f);
        guard.disarm();
        if place == Place::New {
            self.note_created(&dst);
        }
        self.created.push(dst);
        self.add_item();
        Ok(())
    }
}

// -------------------------------------------------------------------- ayudas de sistema

/// Baja al disco todo lo pendiente del sistema de archivos donde está `p` (`syncfs`): datos,
/// nombres y carpetas de una copia entera, con una sola llamada.
fn sync_fs_of(p: &Path) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    // La carpeta que lo contiene está en el mismo sistema de archivos (y no es un enlace).
    let dir = p.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let d = File::open(dir)?;
    // SAFETY: syncfs sobre un descriptor propio y abierto.
    if unsafe { libc::syncfs(d.as_raw_fd()) } == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

fn times_of(m: &Metadata) -> FileTimes {
    let mut t = FileTimes::new();
    if let Ok(a) = m.accessed() {
        t = t.set_accessed(a);
    }
    if let Ok(mt) = m.modified() {
        t = t.set_modified(mt);
    }
    t
}

/// Permisos, atributos extendidos (con la ACL) y fechas de `sm` a una carpeta ya llena.
fn apply_meta(src: &Path, dst: &Path, sm: &Metadata) -> io::Result<()> {
    let flags = libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    let d = OpenOptions::new().read(true).custom_flags(flags).open(dst)?;
    let mode = keep_mode(sm, &d);
    d.set_permissions(Permissions::from_mode(mode))?;
    if let Ok(s) = OpenOptions::new().read(true).custom_flags(flags | libc::O_NONBLOCK).open(src)
        && copy_xattrs(&s, &d)
    {
        log::warn!("ops: no se pudo copiar la ACL de {}; la copia queda solo para el dueño", src.display());
        d.set_permissions(Permissions::from_mode(mode & !0o077))?;
    }
    d.set_times(times_of(sm))
}

/// Los permisos de `sm` para la copia. setgid solo si la copia quedó con el mismo grupo (y setuid
/// con el mismo dueño): con otro, ese bit daría los privilegios de alguien distinto.
fn keep_mode(sm: &Metadata, out: &File) -> u32 {
    let mut mode = sm.mode() & 0o1777;
    if let Ok(om) = out.metadata() {
        if sm.mode() & 0o2000 != 0 && om.gid() == sm.gid() {
            mode |= 0o2000;
        }
        if sm.mode() & 0o4000 != 0 && om.uid() == sm.uid() {
            mode |= 0o4000;
        }
    }
    mode
}

/// Copia los atributos extendidos de `from` a `to` por descriptor, ACL incluida
/// (`system.posix_acl_access`, `system.posix_acl_default`). Los que no se pueden poner
/// (`security.*` sin privilegios, un destino que no los admite) se saltan. Devuelve `true` si el
/// original tenía ACL de acceso y no se pudo copiar: entonces hay que cerrar la copia.
fn copy_xattrs(from: &File, to: &File) -> bool {
    let (fd, td) = (from.as_raw_fd(), to.as_raw_fd());
    let Some(list) = xattr_buf(|b, n| {
        // SAFETY: `b` apunta a un búfer propio de `n` bytes (o es nulo con n = 0).
        unsafe { libc::flistxattr(fd, b.cast(), n) }
    }) else {
        return false;
    };
    let mut acl_lost = false;
    for name in list.split(|&c| c == 0).filter(|n| !n.is_empty()) {
        let Ok(cname) = CString::new(name) else { continue };
        let acl = name == b"system.posix_acl_access";
        let Some(val) = xattr_buf(|b, n| {
            // SAFETY: nombre C válido y búfer propio de `n` bytes.
            unsafe { libc::fgetxattr(fd, cname.as_ptr(), b.cast(), n) }
        }) else {
            acl_lost |= acl;
            continue;
        };
        // SAFETY: nombre C válido y `val` un búfer propio de `val.len()` bytes.
        let r = unsafe { libc::fsetxattr(td, cname.as_ptr(), val.as_ptr().cast(), val.len(), 0) };
        if r != 0 {
            acl_lost |= acl;
        }
    }
    acl_lost
}

/// Llama a `f` primero para saber el tamaño y después con un búfer de ese tamaño (reintenta si
/// creció entre medias). `None` si falla o no hay nada.
fn xattr_buf(f: impl Fn(*mut u8, usize) -> isize) -> Option<Vec<u8>> {
    for _ in 0..4 {
        let n = f(std::ptr::null_mut(), 0);
        if n <= 0 {
            return None;
        }
        let mut b = vec![0u8; n as usize];
        let m = f(b.as_mut_ptr(), b.len());
        if m >= 0 {
            b.truncate(m as usize);
            return Some(b);
        }
        if io::Error::last_os_error().raw_os_error() != Some(libc::ERANGE) {
            return None;
        }
    }
    None
}

/// Borra en `dir` los temporales de copia de nido que quedaron huérfanos (nido murió a mitad de
/// una copia): solo nombres con forma de temporal ([`names::is_temp_name`]), archivos regulares
/// del usuario con un solo enlace, sin tocar desde hace [`STALE`] y que ningún proceso tenga
/// abiertos. Lo apartado (`.nido-aside`) y las carpetas nunca se tocan.
pub(crate) fn clean_stale(dir: &Path) {
    let Ok(pin) = pin_dir(dir) else { return };
    let Ok(rd) = fs::read_dir(&pin.root) else { return };
    // SAFETY: geteuid no tiene precondiciones.
    let uid = unsafe { libc::geteuid() };
    let now = std::time::SystemTime::now();
    let mut open: Option<HashSet<(u64, u64)>> = None;
    for e in rd.flatten() {
        if !names::is_temp_name(&e.file_name()) {
            continue;
        }
        let p = pin.root.join(e.file_name());
        let Ok(m) = fs::symlink_metadata(&p) else { continue };
        let old = m.modified().ok().and_then(|t| now.duration_since(t).ok()).is_some_and(|d| d >= STALE);
        if !m.is_file() || m.uid() != uid || m.nlink() != 1 || !old {
            continue;
        }
        if open.get_or_insert_with(open_files).contains(&(m.dev(), m.ino())) {
            continue;
        }
        if fs::remove_file(&p).is_ok() {
            log::info!("ops: borrado un temporal huérfano: {}", dir.join(e.file_name()).display());
        }
    }
}

/// Los archivos (dispositivo, inodo) que tiene abiertos algún proceso que se puede mirar.
fn open_files() -> HashSet<(u64, u64)> {
    let mut out = HashSet::new();
    let Ok(procs) = fs::read_dir("/proc") else { return out };
    for p in procs.flatten() {
        if !p.file_name().as_bytes().iter().all(u8::is_ascii_digit) {
            continue;
        }
        let Ok(fds) = fs::read_dir(p.path().join("fd")) else { continue };
        for fd in fds.flatten() {
            if let Ok(m) = fs::metadata(fd.path()) {
                out.insert((m.dev(), m.ino()));
            }
        }
    }
    out
}

fn cpath(p: &Path) -> io::Result<CString> {
    Ok(CString::new(p.as_os_str().as_bytes())?)
}

/// Fechas de un enlace simbólico (no de lo que apunta).
fn set_symlink_times(p: &Path, sm: &Metadata) -> io::Result<()> {
    let c = cpath(p)?;
    let ts = [
        libc::timespec { tv_sec: sm.atime() as libc::time_t, tv_nsec: sm.atime_nsec() as _ },
        libc::timespec { tv_sec: sm.mtime() as libc::time_t, tv_nsec: sm.mtime_nsec() as _ },
    ];
    // SAFETY: `c` es una cadena C válida y `ts` un arreglo de dos timespec, como pide utimensat.
    let r = unsafe { libc::utimensat(libc::AT_FDCWD, c.as_ptr(), ts.as_ptr(), libc::AT_SYMLINK_NOFOLLOW) };
    if r == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// Una carpeta abierta sin seguir enlaces y la ruta que lleva a ella por su descriptor
/// (`/proc/self/fd/N`): lo que se haga con `root.join(nombre)` queda dentro de esa carpeta
/// aunque después cambien su nombre o lo reemplacen por un enlace.
pub(crate) struct Pinned {
    _dir: File,
    pub root: PathBuf,
}

pub(crate) fn pin_dir(p: &Path) -> io::Result<Pinned> {
    let dir = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(p)?;
    let root = PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()));
    if !root.exists() {
        return Err(io::Error::other(tr("no /proc: the folder cannot be walked safely")));
    }
    Ok(Pinned { _dir: dir, root })
}

/// `chmod` sin seguir enlaces: abre con `O_PATH | O_NOFOLLOW`, comprueba que sea lo mismo que se
/// miró (`lstat`) y cambia los permisos por el descriptor.
fn chmod_nofollow(p: &Path, seen: &Metadata, mode: u32) -> io::Result<()> {
    let f = OpenOptions::new().read(true).custom_flags(libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC).open(p)?;
    let now = f.metadata()?;
    if now.file_type().is_symlink() || now.ino() != seen.ino() || now.dev() != seen.dev() {
        return Err(io::Error::other(tr("it changed while being worked on: its permissions are left alone")));
    }
    fs::set_permissions(format!("/proc/self/fd/{}", f.as_raw_fd()), Permissions::from_mode(mode))
}

/// Abre para leer un archivo regular sin riesgo de colgarse: `O_NONBLOCK` (abrir una FIFO sin
/// escritor se quedaría esperando), `O_NOFOLLOW` (la ruta ya se miró con `lstat`: si entre
/// medias la cambiaron por un enlace, no se sigue) y comprobación con `fstat` de que lo abierto
/// es un archivo regular (si la cambiaron por una FIFO, un socket o un dispositivo, se rechaza).
#[inline(never)]
pub(crate) fn open_regular(p: &Path) -> io::Result<File> {
    let f =
        OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC).open(p)?;
    if !f.metadata()?.is_file() {
        return Err(io::Error::other(tr("not a regular file (FIFO, socket or device)")));
    }
    Ok(f)
}

/// Escribe `data` dejando como hueco (avanzando sin escribir) cada bloque de 4 KiB que sea todo
/// ceros.
fn write_sparse(out: &mut File, data: &[u8]) -> io::Result<()> {
    use std::io::{Seek, SeekFrom};
    for block in data.chunks(4096) {
        if block.iter().all(|&b| b == 0) {
            out.seek(SeekFrom::Current(block.len() as i64))?;
        } else {
            out.write_all(block)?;
        }
    }
    Ok(())
}

fn copy_range(input: &File, output: &File, len: usize) -> io::Result<usize> {
    // SAFETY: los dos descriptores están abiertos mientras dure la llamada; offsets nulos =
    // usar y avanzar la posición de cada archivo.
    let r = unsafe {
        libc::copy_file_range(input.as_raw_fd(), std::ptr::null_mut(), output.as_raw_fd(), std::ptr::null_mut(), len, 0)
    };
    if r < 0 { Err(io::Error::last_os_error()) } else { Ok(r as usize) }
}

/// `rename(2)` que nunca pisa: falla con `AlreadyExists` si el destino existe. Si el sistema de
/// archivos no soporta `RENAME_NOREPLACE`, comprueba y renombra (con una ventana mínima).
pub(crate) fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    let f = cpath(from)?;
    let t = cpath(to)?;
    // SAFETY: dos cadenas C válidas; AT_FDCWD = rutas relativas al directorio actual.
    let r = unsafe { libc::renameat2(libc::AT_FDCWD, f.as_ptr(), libc::AT_FDCWD, t.as_ptr(), libc::RENAME_NOREPLACE) };
    if r == 0 {
        return Ok(());
    }
    let e = io::Error::last_os_error();
    match e.raw_os_error() {
        Some(libc::EINVAL | libc::ENOSYS) => {
            if fs::symlink_metadata(to).is_ok() {
                return Err(io::Error::from(io::ErrorKind::AlreadyExists));
            }
            fs::rename(from, to)
        }
        _ => Err(e),
    }
}

/// Ni carpeta, ni archivo regular, ni enlace: FIFO, socket o dispositivo.
fn is_special(m: &Metadata) -> bool {
    let t = m.file_type();
    !(t.is_dir() || t.is_file() || t.is_symlink())
}

/// Una `Entry` para el diálogo de conflicto.
fn entry_of(path: &Path, m: &Metadata) -> Entry {
    let ft = m.file_type();
    let kind = if ft.is_dir() {
        EntryKind::Dir
    } else if ft.is_file() {
        EntryKind::File
    } else if ft.is_symlink() {
        let target = fs::read_link(path).unwrap_or_default();
        let tk = fs::metadata(path).ok().map(|t| {
            Box::new(if t.is_dir() {
                EntryKind::Dir
            } else if t.is_file() {
                EntryKind::File
            } else {
                EntryKind::Other
            })
        });
        let broken = tk.is_none();
        EntryKind::Symlink { target, target_kind: tk, broken }
    } else {
        EntryKind::Other
    };
    let name = path.file_name().map(OsStr::to_owned).unwrap_or_default();
    Entry {
        id: EntryId::fresh(),
        hidden: name.as_bytes().first() == Some(&b'.'),
        name,
        path: path.into(),
        size: (!ft.is_dir()).then_some(m.len()),
        mtime: m.modified().ok(),
        mode: m.mode(),
        kind,
        mime: None,
        trash: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primer_nivel_del_diario() {
        let ops = vec![
            UndoOp::Created("/d/a".into(), None),
            UndoOp::Created("/d/a/x".into(), None),
            UndoOp::Created("/d/a/y".into(), None),
            UndoOp::Moved { from: "/o/b".into(), to: "/d/b".into(), id: None },
            UndoOp::RemovedDir { path: "/o".into(), mode: 0o755 },
        ];
        assert_eq!(top_level(&ops), [Path::new("/d/a"), Path::new("/d/b")]);
    }
}
