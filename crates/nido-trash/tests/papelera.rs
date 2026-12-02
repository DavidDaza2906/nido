//! Pruebas de aceptación de W1-3. Todo ocurre en carpetas temporales propias: nunca se
//! toca la papelera real (la única lectura de la real es un `List`).

use nido_core::command::{ConflictAnswer, JobSpec};
use nido_core::event::{Event, EventSink, JobResult};
use nido_core::state::JobKind;
use nido_core::{Command, Entry, JobId, Location, PaneId, Service};
use nido_trash::{TrashConfig, TrashService};
use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Carpeta temporal propia; se borra al soltarla (solo ella).
struct Tmp(PathBuf);
impl Tmp {
    fn new(base: &Path, tag: &str) -> Tmp {
        static N: AtomicU32 = AtomicU32::new(0);
        let p =
            base.join(format!("nido-trash-test-{}-{}-{tag}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir_all(&p).unwrap();
        Tmp(p)
    }
    fn sys(tag: &str) -> Tmp {
        Tmp::new(&std::env::temp_dir(), tag)
    }
    fn path(&self, n: &str) -> PathBuf {
        self.0.join(n)
    }
}
impl Drop for Tmp {
    fn drop(&mut self) {
        // Si algún test dejó carpetas sin permisos, se arreglan para poder borrarlas.
        fn fix(p: &Path) {
            if let Ok(m) = fs::symlink_metadata(p)
                && m.is_dir()
            {
                let _ = fs::set_permissions(p, fs::Permissions::from_mode(0o755));
                if let Ok(rd) = fs::read_dir(p) {
                    rd.flatten().for_each(|e| fix(&e.path()));
                }
            }
        }
        fix(&self.0);
        let _ = fs::remove_dir_all(&self.0);
    }
}

type Got = Arc<Mutex<Vec<Event>>>;

struct Fixture {
    _tmp: Tmp,
    home: PathBuf,
    work: PathBuf,
    svc: TrashService,
    sink: EventSink,
    got: Got,
}

impl Fixture {
    fn new() -> Fixture {
        let tmp = Tmp::sys("fx");
        let home = tmp.path("Trash");
        let work = tmp.path("work");
        fs::create_dir_all(&work).unwrap();
        let svc = TrashService::with_config(TrashConfig::with_roots(&home, vec![]));
        let (sink, got) = EventSink::collecting();
        Fixture { _tmp: tmp, home, work, svc, sink, got }
    }

    fn send(&mut self, c: Command) {
        assert!(self.svc.handles(&c));
        self.svc.handle(c, &self.sink);
    }

    fn job(&mut self, spec: JobSpec) -> JobId {
        let id = JobId::fresh();
        self.send(Command::Job { id, spec, origin: None });
        id
    }

    fn wait_done(&self, id: JobId) -> JobResult {
        let ev = wait_for(&self.got, |e| matches!(e, Event::JobDone { job, .. } if *job == id));
        match ev {
            Event::JobDone { result, .. } => result,
            _ => unreachable!(),
        }
    }

    fn run(&mut self, spec: JobSpec) -> JobResult {
        let id = self.job(spec);
        self.wait_done(id)
    }

    fn list(&mut self) -> Vec<Entry> {
        let g = 7;
        self.got.lock().unwrap().clear();
        self.send(Command::List { pane: PaneId(1), loc: Location::Trash, show_hidden: true, generation: g });
        let mut all = Vec::new();
        loop {
            let ev = wait_for(&self.got, |e| matches!(e, Event::ListChunk { .. }));
            self.got.lock().unwrap().clear();
            let Event::ListChunk { entries, done, generation, .. } = ev else { unreachable!() };
            assert_eq!(generation, g);
            all.extend(entries);
            if done {
                return all;
            }
        }
    }
}

/// Espera (con sueño corto, solo en tests) al primer evento que cumpla `f`, sin quitarlo.
fn wait_for(got: &Got, f: impl Fn(&Event) -> bool) -> Event {
    let t = Instant::now();
    loop {
        if let Some(e) = got.lock().unwrap().iter().find(|e| f(e)) {
            return e.clone();
        }
        assert!(
            t.elapsed() < Duration::from_secs(10),
            "tiempo agotado esperando un evento; hay: {:?}",
            got.lock().unwrap()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn os(b: &[u8]) -> OsString {
    OsString::from_vec(b.to_vec())
}

fn names(es: &[Entry]) -> Vec<OsString> {
    let mut v: Vec<_> = es.iter().map(|e| e.name.clone()).collect();
    v.sort();
    v
}

#[test]
fn ida_y_vuelta_con_nombres_raros() {
    let mut f = Fixture::new();
    let raros: Vec<OsString> = vec![
        os(b"con espacios y  dobles.txt"),
        os(b"50%.txt"),
        os(b"a%20b%zz.txt"),
        os(b"inv\xff\xfe\x80lido.bin"),
        os("ñandú ✓ 日本.txt".as_bytes()),
        os(b"-guion"),
        os(b".oculto"),
    ];
    let mut paths = Vec::new();
    for n in &raros {
        let p = f.work.join(n);
        fs::write(&p, n.as_bytes()).unwrap();
        paths.push(p);
    }
    let dir = f.work.join("carpeta % con cosas");
    fs::create_dir_all(dir.join("sub")).unwrap();
    fs::write(dir.join("sub/x.txt"), "hola").unwrap();
    paths.push(dir.clone());

    let id = f.job(JobSpec::Trash { paths: paths.clone() });
    assert!(matches!(f.wait_done(id), JobResult::Done { created } if created.len() == paths.len()));
    // `UndoPushed` llega antes que `JobDone`.
    assert!(f.got.lock().unwrap().iter().any(|e| matches!(e, Event::UndoPushed { job, .. } if *job == id)));
    assert!(paths.iter().all(|p| fs::symlink_metadata(p).is_err()), "los originales ya no deben estar");

    // El .trashinfo lleva el Path percent-encoded y la fecha.
    let info = fs::read(f.home.join("info").join("50%.txt.trashinfo")).unwrap();
    let info = String::from_utf8(info).unwrap();
    assert!(info.starts_with("[Trash Info]\nPath="), "{info}");
    assert!(info.contains(&format!("Path={}/50%25.txt\n", f.work.display()).replace(' ', "%20")), "{info}");
    assert!(info.contains("DeletionDate="), "{info}");
    let raw = fs::read(f.home.join("info").join(os(b"inv\xff\xfe\x80lido.bin.trashinfo"))).unwrap();
    assert!(String::from_utf8(raw).unwrap().contains("inv%FF%FE%80lido.bin"));
    // La carpeta quedó en directorysizes.
    let ds = fs::read_to_string(f.home.join("directorysizes")).unwrap();
    assert!(ds.starts_with("4 "), "{ds}");
    assert!(ds.trim_end().ends_with("carpeta%20%25%20con%20cosas"), "{ds}");

    // Listar.
    let es = f.list();
    assert_eq!(es.len(), paths.len());
    let mut esperados: Vec<OsString> = raros.clone();
    esperados.push(os(b"carpeta % con cosas"));
    esperados.sort();
    assert_eq!(names(&es), esperados);
    for e in &es {
        let t = e.trash.as_ref().expect("trash: Some");
        assert_eq!(t.original, f.work.join(&e.name));
        assert!(t.deleted.is_some());
        assert_eq!(e.path.parent().unwrap(), f.home.join("files"));
        assert!(fs::symlink_metadata(&e.path).is_ok());
    }
    assert!(es.iter().find(|e| e.name == ".oculto").unwrap().hidden);
    assert!(es.iter().find(|e| e.name == "carpeta % con cosas").unwrap().is_dir_like());

    // Restaurar todo.
    let items: Vec<PathBuf> = es.iter().map(|e| e.path.clone()).collect();
    let r = f.run(JobSpec::Restore { items });
    assert!(matches!(&r, JobResult::Done { created } if created.len() == paths.len()), "{r:?}");
    for (n, p) in raros.iter().zip(&paths) {
        assert_eq!(fs::read(p).unwrap(), n.as_bytes());
    }
    assert_eq!(fs::read_to_string(dir.join("sub/x.txt")).unwrap(), "hola");
    assert!(f.list().is_empty());
    assert_eq!(fs::read_dir(f.home.join("info")).unwrap().count(), 0);
    assert_eq!(fs::read_dir(f.home.join("files")).unwrap().count(), 0);
    assert!(!f.home.join("directorysizes").exists());
}

#[test]
fn nombres_repetidos_no_se_pisan() {
    let mut f = Fixture::new();
    let p = f.work.join("a.txt");
    for i in 0..3 {
        fs::write(&p, format!("v{i}")).unwrap();
        assert!(matches!(f.run(JobSpec::Trash { paths: vec![p.clone()] }), JobResult::Done { .. }));
    }
    let es = f.list();
    assert_eq!(es.len(), 3);
    assert!(es.iter().all(|e| e.name == "a.txt"));
    let mut cont: Vec<String> = es.iter().map(|e| fs::read_to_string(&e.path).unwrap()).collect();
    cont.sort();
    assert_eq!(cont, ["v0", "v1", "v2"]);
}

#[test]
fn undo_de_trash_restaura() {
    let mut f = Fixture::new();
    let a = f.work.join("a b.txt");
    fs::write(&a, "x").unwrap();
    let id = f.job(JobSpec::Trash { paths: vec![a.clone()] });
    f.wait_done(id);
    let label = f.got.lock().unwrap().iter().find_map(|e| match e {
        Event::UndoPushed { label, .. } => Some(label.clone()),
        _ => None,
    });
    assert_eq!(label.as_deref(), Some("Undo move 1 item to Trash"));
    assert!(!a.exists());
    f.got.lock().unwrap().clear();
    f.send_raw(Command::Undo(id));
    let ev = wait_for(&f.got, |e| matches!(e, Event::JobDone { .. }));
    assert!(matches!(ev, Event::JobDone { kind: JobKind::Undo, result: JobResult::Done { .. }, .. }), "{ev:?}");
    assert_eq!(fs::read_to_string(&a).unwrap(), "x");
    wait_for(&f.got, |e| matches!(e, Event::UndoDropped { job } if *job == id));
    // Un segundo undo ya no hace nada.
    f.got.lock().unwrap().clear();
    f.send_raw(Command::Undo(id));
    wait_for(&f.got, |e| matches!(e, Event::Notice { .. }));
}

fn trash_and_recreate(f: &mut Fixture, name: &str) -> (PathBuf, PathBuf) {
    let p = f.work.join(name);
    fs::write(&p, "viejo").unwrap();
    f.run(JobSpec::Trash { paths: vec![p.clone()] });
    fs::write(&p, "nuevo").unwrap();
    let item = f.list().remove(0).path;
    (p, item)
}

fn restore_with(f: &mut Fixture, item: &Path, ans: ConflictAnswer, all: bool) -> JobResult {
    f.got.lock().unwrap().clear();
    let id = f.job(JobSpec::Restore { items: vec![item.to_path_buf()] });
    let ev = wait_for(&f.got, |e| matches!(e, Event::JobConflict { .. }));
    let Event::JobConflict { job, conflict } = ev else { unreachable!() };
    assert_eq!(job, id);
    assert_eq!(conflict.src, item);
    assert!(!conflict.both_dirs);
    assert!(conflict.dst_entry.is_some() && conflict.src_entry.is_some());
    f.send_raw(Command::JobAnswer { job: id, answer: ans, apply_to_all: all });
    f.wait_done(id)
}

impl Fixture {
    /// `JobAnswer` no pasa por `handles` (lo enruta el `Router` al dueño).
    fn send_raw(&mut self, c: Command) {
        self.svc.handle(c, &self.sink);
    }
}

#[test]
fn conflicto_saltar_conservar_ambos_reemplazar_renombrar() {
    // Saltar: queda en la papelera y el original no cambia.
    let mut f = Fixture::new();
    let (p, item) = trash_and_recreate(&mut f, "c.txt");
    assert!(matches!(restore_with(&mut f, &item, ConflictAnswer::Skip, false), JobResult::Done { .. }));
    assert_eq!(fs::read_to_string(&p).unwrap(), "nuevo");
    assert_eq!(f.list().len(), 1);

    // Conservar ambos.
    let r = restore_with(&mut f, &item, ConflictAnswer::KeepBoth, false);
    assert!(matches!(r, JobResult::Done { .. }), "{r:?}");
    assert_eq!(fs::read_to_string(&p).unwrap(), "nuevo");
    assert_eq!(fs::read_to_string(f.work.join("c (2).txt")).unwrap(), "viejo");
    assert!(f.list().is_empty());

    // Reemplazar.
    let (p, item) = trash_and_recreate(&mut f, "d.txt");
    restore_with(&mut f, &item, ConflictAnswer::Replace, false);
    assert_eq!(fs::read_to_string(&p).unwrap(), "viejo");

    // Renombrar.
    let (p, item) = trash_and_recreate(&mut f, "e.txt");
    restore_with(&mut f, &item, ConflictAnswer::RenameTo("otro nombre.txt".into()), false);
    assert_eq!(fs::read_to_string(&p).unwrap(), "nuevo");
    assert_eq!(fs::read_to_string(f.work.join("otro nombre.txt")).unwrap(), "viejo");

    // Cancelar: el trabajo queda cancelado y la entrada sigue en la papelera.
    let (_, item) = trash_and_recreate(&mut f, "g.txt");
    assert!(matches!(restore_with(&mut f, &item, ConflictAnswer::Cancel, false), JobResult::Cancelled));
    assert_eq!(f.list().len(), 1);
}

#[test]
fn conflicto_con_aplicar_a_todos() {
    let mut f = Fixture::new();
    let mut items = Vec::new();
    for n in ["1.txt", "2.txt", "3.txt"] {
        let p = f.work.join(n);
        fs::write(&p, "viejo").unwrap();
        f.run(JobSpec::Trash { paths: vec![p.clone()] });
        fs::write(&p, "nuevo").unwrap();
    }
    items.extend(f.list().into_iter().map(|e| e.path));
    f.got.lock().unwrap().clear();
    let id = f.job(JobSpec::Restore { items });
    wait_for(&f.got, |e| matches!(e, Event::JobConflict { .. }));
    f.send_raw(Command::JobAnswer { job: id, answer: ConflictAnswer::KeepBoth, apply_to_all: true });
    assert!(matches!(f.wait_done(id), JobResult::Done { created } if created.len() == 3));
    let n_conf = f.got.lock().unwrap().iter().filter(|e| matches!(e, Event::JobConflict { .. })).count();
    assert_eq!(n_conf, 1, "solo debe preguntar una vez");
    for n in ["1 (2).txt", "2 (2).txt", "3 (2).txt"] {
        assert_eq!(fs::read_to_string(f.work.join(n)).unwrap(), "viejo");
    }
}

#[test]
fn restaurar_crea_la_carpeta_original_si_falta() {
    let mut f = Fixture::new();
    let d = f.work.join("x/y");
    fs::create_dir_all(&d).unwrap();
    fs::write(d.join("f.txt"), "1").unwrap();
    f.run(JobSpec::Trash { paths: vec![d.join("f.txt")] });
    fs::remove_dir_all(f.work.join("x")).unwrap();
    let item = f.list().remove(0).path;
    assert!(matches!(f.run(JobSpec::Restore { items: vec![item] }), JobResult::Done { .. }));
    assert_eq!(fs::read_to_string(d.join("f.txt")).unwrap(), "1");
}

#[test]
fn borrar_uno_y_vaciar() {
    let mut f = Fixture::new();
    for n in ["a", "b", "c"] {
        fs::write(f.work.join(n), n).unwrap();
    }
    let d = f.work.join("dir");
    fs::create_dir_all(d.join("ro")).unwrap();
    fs::write(d.join("ro/z"), "z").unwrap();
    fs::set_permissions(d.join("ro"), fs::Permissions::from_mode(0o500)).unwrap();
    let all: Vec<PathBuf> = ["a", "b", "c", "dir"].iter().map(|n| f.work.join(n)).collect();
    assert!(matches!(f.run(JobSpec::Trash { paths: all }), JobResult::Done { .. }));
    let es = f.list();
    assert_eq!(es.len(), 4);

    // Borrar solo "b".
    let b = es.iter().find(|e| e.name == "b").unwrap().path.clone();
    assert!(matches!(f.run(JobSpec::DeleteFromTrash { items: vec![b.clone()] }), JobResult::Done { .. }));
    assert!(!b.exists());
    let es = f.list();
    assert_eq!(names(&es), [os(b"a"), os(b"c"), os(b"dir")]);
    assert!(!f.home.join("info/b.trashinfo").exists());

    // Borrar la carpeta con subcarpeta de solo lectura.
    let dp = es.iter().find(|e| e.name == "dir").unwrap().path.clone();
    assert!(matches!(f.run(JobSpec::DeleteFromTrash { items: vec![dp] }), JobResult::Done { .. }));
    assert!(!f.home.join("directorysizes").exists());

    // Vaciar.
    assert!(matches!(f.run(JobSpec::EmptyTrash), JobResult::Done { .. }));
    assert!(f.list().is_empty());
    assert_eq!(fs::read_dir(f.home.join("files")).unwrap().count(), 0);
    assert_eq!(fs::read_dir(f.home.join("info")).unwrap().count(), 0);
    // Vaciar una papelera vacía no es error.
    assert!(matches!(f.run(JobSpec::EmptyTrash), JobResult::Done { .. }));
}

#[test]
fn rechaza_rutas_fuera_de_la_papelera_y_cosas_raras() {
    let mut f = Fixture::new();
    let fuera = f.work.join("fuera.txt");
    fs::write(&fuera, "no me borres").unwrap();
    // Borrar/restaurar algo que no está en una papelera conocida debe fallar sin tocarlo.
    let r = f.run(JobSpec::DeleteFromTrash { items: vec![fuera.clone()] });
    assert!(matches!(r, JobResult::Failed(_)), "{r:?}");
    let r = f.run(JobSpec::Restore { items: vec![fuera.clone()] });
    assert!(matches!(r, JobResult::Failed(_)), "{r:?}");
    assert!(fuera.exists());
    // Enviar algo que no existe, o la raíz.
    let r = f.run(JobSpec::Trash { paths: vec![f.work.join("nada")] });
    assert!(matches!(r, JobResult::Failed(nido_core::FsError::NotFound(_))), "{r:?}");
    let r = f.run(JobSpec::Trash { paths: vec![PathBuf::from("/")] });
    assert!(matches!(r, JobResult::Failed(_)), "{r:?}");
    // Un envío parcial: uno existe y otro no.
    let r = f.run(JobSpec::Trash { paths: vec![fuera.clone(), f.work.join("nada")] });
    assert!(matches!(&r, JobResult::Partial { created, failed } if created.len() == 1 && failed.len() == 1), "{r:?}");
}

#[test]
fn enlaces_se_envian_como_enlaces() {
    let mut f = Fixture::new();
    let t = f.work.join("destino.txt");
    fs::write(&t, "d").unwrap();
    let l = f.work.join("enlace");
    std::os::unix::fs::symlink(&t, &l).unwrap();
    assert!(matches!(f.run(JobSpec::Trash { paths: vec![l.clone()] }), JobResult::Done { .. }));
    assert!(t.exists(), "el destino del enlace no se toca");
    let es = f.list();
    assert!(matches!(es[0].kind, nido_core::EntryKind::Symlink { .. }));
    f.run(JobSpec::Restore { items: vec![es[0].path.clone()] });
    assert_eq!(fs::read_link(&l).unwrap(), t);
}

#[test]
fn watch_detecta_cambios_de_otra_app() {
    let mut f = Fixture::new();
    f.send(Command::Watch { loc: Location::Trash });
    // Reposo: el hilo vigilante no debe gastar CPU.
    std::thread::sleep(Duration::from_millis(400));
    let ticks = thread_cpu_ticks("trash-watch").expect("hilo trash-watch");
    assert!(ticks <= 1, "el vigilante gastó {ticks} ticks en reposo");

    // "Otra app" manda un archivo a la papelera a mano: primero el .trashinfo, luego el archivo.
    let info = f.home.join("info/de otra app.txt.trashinfo");
    fs::write(&info, "[Trash Info]\nPath=/tmp/orig/de%20otra%20app.txt\nDeletionDate=2024-01-02T03:04:05\n").unwrap();
    fs::write(f.home.join("files/de otra app.txt"), "x").unwrap();
    let ev = wait_for(&f.got, |e| matches!(e, Event::Changed { diff, .. } if !diff.added.is_empty()));
    let Event::Changed { loc, diff } = ev else { unreachable!() };
    assert_eq!(loc, Location::Trash);
    assert_eq!(diff.added.len(), 1);
    assert_eq!(diff.added[0].name, "de otra app.txt");
    assert_eq!(diff.added[0].trash.as_ref().unwrap().original, PathBuf::from("/tmp/orig/de otra app.txt"));
    assert!(diff.removed.is_empty());

    // Y la vacía a mano.
    f.got.lock().unwrap().clear();
    fs::remove_file(&info).unwrap();
    fs::remove_file(f.home.join("files/de otra app.txt")).unwrap();
    let ev = wait_for(&f.got, |e| matches!(e, Event::Changed { diff, .. } if !diff.removed.is_empty()));
    let Event::Changed { diff, .. } = ev else { unreachable!() };
    assert_eq!(diff.removed, [f.home.join("files/de otra app.txt")]);

    // Un trabajo propio también se ve por el watcher.
    f.got.lock().unwrap().clear();
    fs::write(f.work.join("propio"), "1").unwrap();
    f.run(JobSpec::Trash { paths: vec![f.work.join("propio")] });
    wait_for(&f.got, |e| matches!(e, Event::Changed { diff, .. } if diff.added.len() == 1));

    // Tras Unwatch ya no llega nada y el hilo termina.
    f.send(Command::Unwatch { loc: Location::Trash });
    let t = Instant::now();
    while thread_cpu_ticks("trash-watch").is_some() {
        assert!(t.elapsed() < Duration::from_secs(5), "el hilo vigilante no terminó");
        std::thread::sleep(Duration::from_millis(10));
    }
    f.got.lock().unwrap().clear();
    fs::write(f.home.join("info/x.trashinfo"), "[Trash Info]\nPath=/x\n").unwrap();
    fs::write(f.home.join("files/x"), "").unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!(!f.got.lock().unwrap().iter().any(|e| matches!(e, Event::Changed { .. })));
}

/// utime+stime (en ticks) del hilo con ese nombre dentro de este proceso.
fn thread_cpu_ticks(name: &str) -> Option<u64> {
    for t in fs::read_dir("/proc/self/task").ok()?.flatten() {
        let Ok(comm) = fs::read_to_string(t.path().join("comm")) else { continue };
        if comm.trim() == name {
            let stat = fs::read_to_string(t.path().join("stat")).ok()?;
            let rest = &stat[stat.rfind(')')? + 2..];
            let f: Vec<&str> = rest.split(' ').collect();
            return Some(f[11].parse::<u64>().ok()? + f[12].parse::<u64>().ok()?);
        }
    }
    None
}

/// Una carpeta en `/dev/shm` (otro dispositivo que `temp_dir`), o `None` si no sirve aquí.
fn other_device_dir(tag: &str, same_as: &Path) -> Option<Tmp> {
    let shm = Path::new("/dev/shm");
    if !shm.is_dir() {
        return None;
    }
    let t = Tmp::new(shm, tag);
    let ok = fs::metadata(&t.0).ok()?.dev() != fs::metadata(same_as).ok()?.dev();
    ok.then_some(t)
}

#[test]
fn otra_particion_usa_topdir_trash_uid() {
    let home_tmp = Tmp::sys("home");
    let Some(vol) = other_device_dir("vol", &home_tmp.0) else {
        eprintln!("OMITIDA: /dev/shm no es otro dispositivo en este sistema");
        return;
    };
    let uid = unsafe_uid();
    let home = home_tmp.path("Trash");
    let (sink, got) = EventSink::collecting();
    let mut svc = TrashService::with_config(TrashConfig::with_roots(&home, vec![vol.0.clone()]));
    let run = |svc: &mut TrashService, spec: JobSpec| {
        let id = JobId::fresh();
        got.lock().unwrap().clear();
        svc.handle(Command::Job { id, spec, origin: None }, &sink);
        match wait_for(&got, |e| matches!(e, Event::JobDone { job, .. } if *job == id)) {
            Event::JobDone { result, .. } => result,
            _ => unreachable!(),
        }
    };
    let a = vol.path("un archivo con espacio.txt");
    fs::write(&a, "v").unwrap();
    let r = run(&mut svc, JobSpec::Trash { paths: vec![a.clone()] });
    assert!(matches!(r, JobResult::Done { .. }), "{r:?}");
    let tdir = vol.path(&format!(".Trash-{uid}"));
    assert!(tdir.join("files/un archivo con espacio.txt").exists());
    // En una partición el Path es relativo al topdir.
    let info = fs::read_to_string(tdir.join("info/un archivo con espacio.txt.trashinfo")).unwrap();
    assert!(info.contains("\nPath=un%20archivo%20con%20espacio.txt\n"), "{info}");
    assert!(!home.join("files/un archivo con espacio.txt").exists());

    // Aparece en el listado unificado con la ruta original absoluta.
    got.lock().unwrap().clear();
    svc.handle(Command::List { pane: PaneId(1), loc: Location::Trash, show_hidden: true, generation: 1 }, &sink);
    let Event::ListChunk { entries, .. } = wait_for(&got, |e| matches!(e, Event::ListChunk { .. })) else {
        unreachable!()
    };
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].trash.as_ref().unwrap().original, a);
    assert_eq!(entries[0].path, tdir.join("files/un archivo con espacio.txt"));

    // Restaurar.
    let r = run(&mut svc, JobSpec::Restore { items: vec![entries[0].path.clone()] });
    assert!(matches!(r, JobResult::Done { .. }), "{r:?}");
    assert_eq!(fs::read_to_string(&a).unwrap(), "v");

    // Con `.Trash` sin sticky bit no se usa: sigue siendo `.Trash-$uid`.
    fs::create_dir(vol.path(".Trash")).unwrap();
    fs::set_permissions(vol.path(".Trash"), fs::Permissions::from_mode(0o777)).unwrap();
    fs::write(vol.path("b"), "b").unwrap();
    run(&mut svc, JobSpec::Trash { paths: vec![vol.path("b")] });
    assert!(tdir.join("files/b").exists());
    assert!(!vol.path(&format!(".Trash/{uid}")).exists());

    // Con sticky bit sí se usa `.Trash/$uid`.
    fs::set_permissions(vol.path(".Trash"), fs::Permissions::from_mode(0o1777)).unwrap();
    fs::write(vol.path("c"), "c").unwrap();
    run(&mut svc, JobSpec::Trash { paths: vec![vol.path("c")] });
    let shared = vol.path(&format!(".Trash/{uid}"));
    assert!(shared.join("files/c").exists());
    assert_eq!(fs::metadata(&shared).unwrap().permissions().mode() & 0o777, 0o700);
    // Y el listado junta las dos.
    got.lock().unwrap().clear();
    svc.handle(Command::List { pane: PaneId(1), loc: Location::Trash, show_hidden: true, generation: 2 }, &sink);
    let Event::ListChunk { entries, .. } = wait_for(&got, |e| matches!(e, Event::ListChunk { .. })) else {
        unreachable!()
    };
    assert_eq!(names(&entries), [os(b"b"), os(b"c")]);

    // `.Trash` como enlace simbólico se ignora.
    let vol2 = other_device_dir("vol2", &home_tmp.0).unwrap();
    let real = vol2.path("real");
    fs::create_dir(&real).unwrap();
    fs::set_permissions(&real, fs::Permissions::from_mode(0o1777)).unwrap();
    std::os::unix::fs::symlink(&real, vol2.path(".Trash")).unwrap();
    let mut svc2 = TrashService::with_config(TrashConfig::with_roots(&home, vec![vol2.0.clone()]));
    fs::write(vol2.path("d"), "d").unwrap();
    let r = run(&mut svc2, JobSpec::Trash { paths: vec![vol2.path("d")] });
    assert!(matches!(r, JobResult::Done { .. }), "{r:?}");
    assert!(vol2.path(&format!(".Trash-{uid}/files/d")).exists());
    assert_eq!(fs::read_dir(&real).unwrap().count(), 0);
}

fn unsafe_uid() -> u32 {
    fs::metadata("/proc/self").map(|m| m.uid()).unwrap_or(0)
}

#[test]
fn volumen_sin_papelera_configurada_da_error_claro() {
    let home_tmp = Tmp::sys("home2");
    let Some(vol) = other_device_dir("vol3", &home_tmp.0) else {
        eprintln!("OMITIDA: /dev/shm no es otro dispositivo en este sistema");
        return;
    };
    let (sink, got) = EventSink::collecting();
    let mut svc = TrashService::with_config(TrashConfig::with_roots(home_tmp.path("Trash"), vec![]));
    let p = vol.path("x");
    fs::write(&p, "x").unwrap();
    let id = JobId::fresh();
    svc.handle(Command::Job { id, spec: JobSpec::Trash { paths: vec![p.clone()] }, origin: None }, &sink);
    let ev = wait_for(&got, |e| matches!(e, Event::JobDone { .. }));
    assert!(matches!(ev, Event::JobDone { result: JobResult::Failed(_), .. }), "{ev:?}");
    assert!(p.exists(), "no se debe perder el archivo");
}

#[test]
fn cancelar_un_trabajo() {
    let mut f = Fixture::new();
    let (p, item) = trash_and_recreate(&mut f, "q.txt");
    let _ = p;
    f.got.lock().unwrap().clear();
    let id = f.job(JobSpec::Restore { items: vec![item] });
    wait_for(&f.got, |e| matches!(e, Event::JobConflict { .. }));
    f.send_raw(Command::CancelJob(id));
    assert!(matches!(f.wait_done(id), JobResult::Cancelled));
}

#[test]
fn lee_la_papelera_real_sin_modificarla() {
    // Solo `List` (lectura). Comprueba que los .trashinfo de otras apps se entienden.
    let (sink, got) = EventSink::collecting();
    let mut svc = TrashService::new();
    svc.handle(Command::List { pane: PaneId(1), loc: Location::Trash, show_hidden: true, generation: 1 }, &sink);
    let Event::ListChunk { entries, done, .. } = wait_for(&got, |e| matches!(e, Event::ListChunk { .. })) else {
        unreachable!()
    };
    assert!(done || !entries.is_empty());
    for e in &entries {
        assert!(e.trash.is_some());
        assert!(e.path.as_os_str().as_bytes().windows(7).any(|w| w == b"/files/"));
    }
    eprintln!("papelera real: {} entradas", entries.len());
}

#[test]
fn trash_uid_como_enlace_no_se_usa() {
    // Otro usuario (o una app) dejó `.Trash-$uid` como enlace a una carpeta suya: no se debe
    // mandar nada ahí ni listarlo.
    let home_tmp = Tmp::sys("home3");
    let Some(vol) = other_device_dir("vol4", &home_tmp.0) else {
        eprintln!("OMITIDA: /dev/shm no es otro dispositivo en este sistema");
        return;
    };
    let uid = unsafe_uid();
    let ajena = vol.path("ajena");
    fs::create_dir_all(ajena.join("files")).unwrap();
    fs::create_dir_all(ajena.join("info")).unwrap();
    std::os::unix::fs::symlink(&ajena, vol.path(&format!(".Trash-{uid}"))).unwrap();
    let (sink, got) = EventSink::collecting();
    let mut svc = TrashService::with_config(TrashConfig::with_roots(home_tmp.path("Trash"), vec![vol.0.clone()]));
    let p = vol.path("x");
    fs::write(&p, "x").unwrap();
    let id = JobId::fresh();
    svc.handle(Command::Job { id, spec: JobSpec::Trash { paths: vec![p.clone()] }, origin: None }, &sink);
    let ev = wait_for(&got, |e| matches!(e, Event::JobDone { .. }));
    assert!(matches!(ev, Event::JobDone { result: JobResult::Failed(_), .. }), "{ev:?}");
    assert!(p.exists(), "no se debe perder el archivo");
    assert_eq!(fs::read_dir(ajena.join("files")).unwrap().count(), 0);
    assert_eq!(fs::read_dir(ajena.join("info")).unwrap().count(), 0);
}

/// «Reemplazar» al restaurar nunca borra una carpeta: si en el lugar original ahora hay una
/// carpeta (con cosas ajenas a la entrada), lo restaurado va al lado y la carpeta queda entera.
#[test]
fn reemplazar_no_borra_una_carpeta() {
    let mut f = Fixture::new();
    let p = f.work.join("h");
    fs::write(&p, "viejo").unwrap();
    f.run(JobSpec::Trash { paths: vec![p.clone()] });
    fs::create_dir(&p).unwrap();
    fs::write(p.join("ajeno.txt"), "no tocar").unwrap();
    let item = f.list().remove(0).path;
    let r = restore_with(&mut f, &item, ConflictAnswer::Replace, false);
    assert!(matches!(r, JobResult::Done { .. }), "{r:?}");
    assert_eq!(fs::read_to_string(p.join("ajeno.txt")).unwrap(), "no tocar");
    assert_eq!(fs::read_to_string(f.work.join("h (2)")).unwrap(), "viejo");
}

/// Una papelera cuyo `files/` o `info/` es un enlace (p. ej. a la carpeta personal) se ignora:
/// ni se lista ni se vacía, y lo apuntado queda intacto.
#[test]
fn files_o_info_como_enlace_no_se_vacian() {
    for sub in ["files", "info"] {
        let mut f = Fixture::new();
        let victima = f.work.join("casa");
        fs::create_dir_all(victima.join("Documentos")).unwrap();
        fs::write(victima.join("notas.txt"), "no tocar").unwrap();
        fs::write(victima.join("notas.txt.trashinfo"), "[Trash Info]\nPath=/home/usuario/notas.txt\n").unwrap();
        let otro = if sub == "files" { "info" } else { "files" };
        fs::create_dir_all(f.home.join(otro)).unwrap();
        std::os::unix::fs::symlink(&victima, f.home.join(sub)).unwrap();
        assert!(f.list().is_empty(), "{sub}: no debe listarse");
        f.run(JobSpec::EmptyTrash);
        assert_eq!(fs::read_to_string(victima.join("notas.txt")).unwrap(), "no tocar", "{sub}");
        assert!(victima.join("Documentos").is_dir(), "{sub}");
        assert!(victima.join("notas.txt.trashinfo").exists(), "{sub}");
    }
}

/// Restaurar desde la papelera de un disco con un componente del camino que es un enlace
/// (`cfg -> fuera`) falla y no escribe nada fuera del disco.
#[test]
fn restaurar_por_un_enlace_falla_y_no_escribe_fuera() {
    let home_tmp = Tmp::sys("home5");
    let Some(vol) = other_device_dir("vol5", &home_tmp.0) else {
        eprintln!("OMITIDA: /dev/shm no es otro dispositivo en este sistema");
        return;
    };
    let uid = unsafe_uid();
    let fuera = home_tmp.path("autostart");
    fs::create_dir_all(&fuera).unwrap();
    std::os::unix::fs::symlink(&fuera, vol.path("cfg")).unwrap();
    let td = vol.path(&format!(".Trash-{uid}"));
    fs::create_dir_all(td.join("files")).unwrap();
    fs::create_dir_all(td.join("info")).unwrap();
    let item = td.join("files/x.desktop");
    fs::write(&item, "[Desktop Entry]\n").unwrap();
    fs::write(
        td.join("info/x.desktop.trashinfo"),
        "[Trash Info]\nPath=cfg/x.desktop\nDeletionDate=2024-01-01T00:00:00\n",
    )
    .unwrap();
    let (sink, got) = EventSink::collecting();
    let mut svc = TrashService::with_config(TrashConfig::with_roots(home_tmp.path("Trash"), vec![vol.0.clone()]));
    let id = JobId::fresh();
    svc.handle(Command::Job { id, spec: JobSpec::Restore { items: vec![item.clone()] }, origin: None }, &sink);
    let ev = wait_for(&got, |e| matches!(e, Event::JobDone { .. }));
    assert!(matches!(ev, Event::JobDone { result: JobResult::Failed(_), .. }), "{ev:?}");
    assert!(!fuera.join("x.desktop").exists(), "no debe escribir fuera del disco");
    assert!(item.exists(), "la entrada sigue en la papelera");
}

#[test]
fn reemplazar_no_borra_una_fifo() {
    // Hallazgo 5.11: «Reemplazar» sobre una FIFO la borraba como si fuera un archivo. Ahora lo
    // restaurado queda al lado y la FIFO sigue ahí.
    use std::os::unix::fs::FileTypeExt;
    let mut f = Fixture::new();
    let p = f.work.join("tubo");
    fs::write(&p, "viejo").unwrap();
    f.run(JobSpec::Trash { paths: vec![p.clone()] });
    let st = std::process::Command::new("mkfifo").arg(&p).status().unwrap();
    assert!(st.success());
    let item = f.list().remove(0).path;
    let r = restore_with(&mut f, &item, ConflictAnswer::Replace, false);
    assert!(matches!(r, JobResult::Done { .. }), "{r:?}");
    assert!(fs::symlink_metadata(&p).unwrap().file_type().is_fifo(), "la FIFO no se toca");
    assert_eq!(fs::read_to_string(f.work.join("tubo (2)")).unwrap(), "viejo");
}
