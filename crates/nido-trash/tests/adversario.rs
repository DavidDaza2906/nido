//! W4-1: la papelera frente a nombres imposibles, enlaces cíclicos, FIFOs, permisos y árboles más
//! hondos que `PATH_MAX`. Papelera propia en una carpeta temporal (`$XDG_DATA_HOME` temporal en
//! la práctica: nunca se toca la real).

#[path = "../../nido-fs/tests/comun/adversario.rs"]
mod fx;

use fx::*;
use nido_core::command::JobSpec;
use nido_core::event::{Event, EventSink, JobResult};
use nido_core::{Command, Entry, JobId, Location, PaneId, Service};
use nido_trash::{TrashConfig, TrashService};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type Got = Arc<Mutex<Vec<Event>>>;

struct T {
    _fx: Fx,
    home: PathBuf,
    work: PathBuf,
    svc: TrashService,
    sink: EventSink,
    got: Got,
}

impl T {
    fn new(tag: &str) -> T {
        let fx = Fx::new(tag);
        let home = fx.join("datos/Trash");
        let work = fx.dir("work");
        let svc = TrashService::with_config(TrashConfig::with_roots(&home, vec![]));
        let (sink, got) = EventSink::collecting();
        T { _fx: fx, home, work, svc, sink, got }
    }

    fn job(&mut self, spec: JobSpec) -> JobId {
        let id = JobId::fresh();
        self.svc.handle(Command::Job { id, spec, origin: None }, &self.sink);
        id
    }

    fn esperar(&self, f: impl Fn(&Event) -> bool) -> Event {
        let t = Instant::now();
        loop {
            if let Some(e) = self.got.lock().unwrap().iter().find(|e| f(e)) {
                return e.clone();
            }
            assert!(t.elapsed() < Duration::from_secs(30), "tiempo agotado; hay {:?}", self.got.lock().unwrap());
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn run(&mut self, spec: JobSpec) -> JobResult {
        let id = self.job(spec);
        self.hecho(id)
    }

    fn hecho(&self, id: JobId) -> JobResult {
        match self.esperar(|e| matches!(e, Event::JobDone { job, .. } if *job == id)) {
            Event::JobDone { result, .. } => result,
            _ => unreachable!(),
        }
    }

    fn undo(&mut self, id: JobId) -> JobResult {
        self.got.lock().unwrap().clear();
        self.svc.handle(Command::Undo(id), &self.sink);
        match self.esperar(|e| matches!(e, Event::JobDone { .. })) {
            Event::JobDone { result, .. } => result,
            _ => unreachable!(),
        }
    }

    fn listar(&mut self) -> Vec<Entry> {
        self.got.lock().unwrap().clear();
        self.svc.handle(
            Command::List { pane: PaneId(1), loc: Location::Trash, show_hidden: true, generation: 3 },
            &self.sink,
        );
        let mut all = Vec::new();
        loop {
            let ev = self.esperar(|e| matches!(e, Event::ListChunk { .. }));
            self.got.lock().unwrap().clear();
            let Event::ListChunk { entries, done, .. } = ev else { unreachable!() };
            all.extend(entries);
            if done {
                return all;
            }
        }
    }
}

fn foto(root: &Path) -> BTreeMap<Vec<u8>, String> {
    fn walk(base: &Path, p: &Path, out: &mut BTreeMap<Vec<u8>, String>) {
        let Ok(rd) = fs::read_dir(p) else { return };
        for e in rd.flatten() {
            let path = e.path();
            let rel = path.strip_prefix(base).unwrap().as_os_str().as_bytes().to_vec();
            let m = fs::symlink_metadata(&path).unwrap();
            let d = if m.is_dir() {
                walk(base, &path, out);
                "dir".to_string()
            } else if m.file_type().is_symlink() {
                format!("link:{:?}", fs::read_link(&path).unwrap())
            } else if m.is_file() {
                format!("file:{:?}", fs::read(&path).unwrap_or_default())
            } else {
                format!("otro:{:?}", m.file_type().is_fifo())
            };
            out.insert(rel, d);
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

#[test]
fn nombres_imposibles_a_la_papelera_y_deshacer() {
    let mut t = T::new("trash-raros");
    let paths = crear_nombres_raros(&t.work);
    let antes = foto(&t.work);
    let id = t.job(JobSpec::Trash { paths: paths.clone() });
    match t.hecho(id) {
        JobResult::Done { created } => assert_eq!(created.len(), paths.len()),
        r => panic!("{r:?}"),
    }
    assert!(fs::read_dir(&t.work).unwrap().next().is_none(), "la carpeta debe quedar vacía");
    let es = t.listar();
    assert_eq!(es.len(), paths.len());
    let nombres: Vec<OsString> = nombres_raros().into_iter().map(|(n, _)| os(&n)).collect();
    for n in &nombres {
        let e = es.iter().find(|e| &e.name == n).unwrap_or_else(|| panic!("falta {n:?} en la papelera"));
        let original = &e.trash.as_ref().unwrap().original;
        assert_eq!(*original, t.work.join(n), "el original se guarda byte a byte");
    }
    // Deshacer: todo vuelve con su contenido.
    assert!(matches!(t.undo(id), JobResult::Done { .. }));
    assert_eq!(foto(&t.work), antes);
    assert_eq!(fs::read_dir(t.home.join("info")).unwrap().count(), 0);
    assert_eq!(fs::read_dir(t.home.join("files")).unwrap().count(), 0);

    // Otra vez, pero restaurando desde la lista (`Restore`) y luego vaciando.
    assert!(matches!(t.run(JobSpec::Trash { paths: paths.clone() }), JobResult::Done { .. }));
    let items: Vec<PathBuf> = t.listar().iter().map(|e| e.path.clone()).collect();
    let r = t.run(JobSpec::Restore { items });
    assert!(matches!(r, JobResult::Done { .. }), "{r:?}");
    assert_eq!(foto(&t.work), antes);
    assert!(matches!(t.run(JobSpec::Trash { paths }), JobResult::Done { .. }));
    assert!(matches!(t.run(JobSpec::EmptyTrash), JobResult::Done { .. }));
    assert!(t.listar().is_empty());
}

#[test]
fn nombres_de_255_bytes_repetidos_no_chocan() {
    let mut t = T::new("trash-255");
    let largo = t.work.join("n".repeat(255));
    for i in 0..3 {
        fs::write(&largo, format!("v{i}")).unwrap();
        let r = t.run(JobSpec::Trash { paths: vec![largo.clone()] });
        assert!(matches!(r, JobResult::Done { .. }), "{r:?}");
    }
    let es = t.listar();
    assert_eq!(es.len(), 3);
    assert!(es.iter().all(|e| e.name.len() == 255 && e.trash.as_ref().unwrap().original == largo));
    // Restaurar uno encima de otro pide conflicto: se responde "Saltar" y no hay pánico.
    let items: Vec<PathBuf> = es.iter().map(|e| e.path.clone()).collect();
    fs::write(&largo, b"ya estaba").unwrap();
    let id = t.job(JobSpec::Restore { items });
    let t0 = Instant::now();
    let r = loop {
        assert!(t0.elapsed() < Duration::from_secs(10), "restaurar se colgó; eventos: {:?}", t.got.lock().unwrap());
        let conflicto = t.got.lock().unwrap().iter().find_map(|e| match e {
            Event::JobConflict { job, .. } => Some(*job),
            _ => None,
        });
        if let Some(job) = conflicto {
            t.got.lock().unwrap().retain(|e| !matches!(e, Event::JobConflict { .. }));
            t.svc.handle(
                Command::JobAnswer { job, answer: nido_core::command::ConflictAnswer::Skip, apply_to_all: true },
                &t.sink,
            );
        }
        let done = t.got.lock().unwrap().iter().find_map(|e| match e {
            Event::JobDone { job, result, .. } if *job == id => Some(result.clone()),
            _ => None,
        });
        if let Some(r) = done {
            break r;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    assert!(matches!(r, JobResult::Done { .. } | JobResult::Partial { .. }), "{r:?}");
    assert_eq!(fs::read(&largo).unwrap(), b"ya estaba");
}

#[test]
fn enlaces_ciclicos_fifos_y_sockets_a_la_papelera_sin_seguir_nada() {
    let mut t = T::new("trash-enlaces");
    let d = t.work.join("arbol");
    fs::create_dir(&d).unwrap();
    crear_enlaces(&d);
    mkfifo(&d.join("tuberia"));
    let _s = socket(&d.join("sock"));
    let afuera = t._fx.join("afuera.txt");
    fs::write(&afuera, b"intacto").unwrap();
    symlink(&afuera, d.join("al-archivo")).unwrap();
    symlink(&t.work, d.join("al-trabajo")).unwrap();
    let antes = foto(&d);
    let id = t.job(JobSpec::Trash { paths: vec![d.clone(), d.parent().unwrap().join("no-existe")] });
    let r = t.hecho(id);
    assert!(matches!(r, JobResult::Done { .. } | JobResult::Partial { .. }), "{r:?}");
    assert!(!d.exists());
    assert_eq!(fs::read(&afuera).unwrap(), b"intacto");
    // Cada enlace suelto también: a la papelera como enlace, no su destino.
    let es = t.listar();
    assert_eq!(es.len(), 1);
    assert!(matches!(t.undo(id), JobResult::Done { .. }));
    assert_eq!(foto(&d), antes);
    // Enlaces sueltos (rotos y cíclicos) uno por uno.
    let sueltos: Vec<PathBuf> =
        ["roto", "a-ciclo", "b-ciclo", "yo", "arriba", "tuberia", "sock"].iter().map(|n| d.join(n)).collect();
    let id2 = t.job(JobSpec::Trash { paths: sueltos.clone() });
    assert!(matches!(t.hecho(id2), JobResult::Done { .. }));
    assert!(sueltos.iter().all(|p| fs::symlink_metadata(p).is_err()));
    assert_eq!(fs::read(&afuera).unwrap(), b"intacto");
    assert!(matches!(t.undo(id2), JobResult::Done { .. }));
    assert_eq!(foto(&d), antes);
    assert!(fs::symlink_metadata(d.join("tuberia")).unwrap().file_type().is_fifo());
    // Vaciar la papelera con cosas raras dentro no sigue enlaces.
    assert!(matches!(t.run(JobSpec::Trash { paths: vec![d.clone()] }), JobResult::Done { .. }));
    assert!(matches!(t.run(JobSpec::EmptyTrash), JobResult::Done { .. }));
    assert_eq!(fs::read(&afuera).unwrap(), b"intacto");
    assert!(t.work.exists());
}

#[test]
fn permisos_denegados_a_la_papelera_no_pierden_nada() {
    if es_root() {
        return;
    }
    let mut t = T::new("trash-permisos");
    // Carpeta sin permiso de escritura: no se puede sacar nada de ella.
    let ro = t.work.join("solo-lectura");
    fs::create_dir(&ro).unwrap();
    fs::write(ro.join("f.txt"), b"x").unwrap();
    fs::set_permissions(&ro, fs::Permissions::from_mode(0o555)).unwrap();
    let r = t.run(JobSpec::Trash { paths: vec![ro.join("f.txt")] });
    assert!(matches!(r, JobResult::Failed(_) | JobResult::Partial { .. }), "{r:?}");
    assert_eq!(fs::read(ro.join("f.txt")).unwrap(), b"x");
    assert_eq!(fs::read_dir(t.home.join("info")).map(|r| r.count()).unwrap_or(0), 0, "no queda .trashinfo huérfano");
    // Carpeta 000 y archivo 000: se mueven enteros (rename no necesita leerlos).
    let c = t.work.join("c000");
    fs::create_dir(&c).unwrap();
    fs::write(c.join("dentro"), b"d").unwrap();
    fs::set_permissions(&c, fs::Permissions::from_mode(0o000)).unwrap();
    let f = t.work.join("f000");
    fs::write(&f, b"s").unwrap();
    fs::set_permissions(&f, fs::Permissions::from_mode(0o000)).unwrap();
    let id = t.job(JobSpec::Trash { paths: vec![c.clone(), f.clone()] });
    let r = t.hecho(id);
    assert!(matches!(r, JobResult::Done { .. } | JobResult::Partial { .. }), "{r:?}");
    // Lo que se pudo mandar se puede deshacer y lo demás sigue en su sitio.
    let _ = t.undo(id);
    assert!(fs::symlink_metadata(&c).is_ok() && fs::symlink_metadata(&f).is_ok());
    // Papelera en una carpeta sin permisos: error con aviso, sin pánico.
    fs::set_permissions(&c, fs::Permissions::from_mode(0o755)).unwrap();
    let datos = t.home.parent().unwrap().to_path_buf();
    fs::set_permissions(&t.home, fs::Permissions::from_mode(0o500)).unwrap();
    let r = t.run(JobSpec::Trash { paths: vec![t.work.join("f000")] });
    assert!(matches!(r, JobResult::Failed(_) | JobResult::Partial { .. } | JobResult::Done { .. }), "{r:?}");
    fs::set_permissions(&t.home, fs::Permissions::from_mode(0o700)).unwrap();
    let _ = datos;
}

#[test]
fn arbol_hondo_a_la_papelera_deshacer_y_vaciar_sin_desbordar_la_pila() {
    let mut t = T::new("trash-hondo");
    let d = t.work.join("hondo");
    fs::create_dir(&d).unwrap();
    arbol_hondo(&d, 1900);
    let id = t.job(JobSpec::Trash { paths: vec![d.clone()] });
    let r = t.hecho(id);
    assert!(matches!(r, JobResult::Done { .. } | JobResult::Partial { .. }), "{r:?}");
    assert!(matches!(t.undo(id), JobResult::Done { .. } | JobResult::Partial { .. }));
    assert!(hoja_intacta(&d), "los datos del fondo vuelven");
    // Y más hondo que PATH_MAX.
    let d2 = t.work.join("mas-hondo");
    fs::create_dir(&d2).unwrap();
    arbol_hondo(&d2, 2300);
    let id2 = t.job(JobSpec::Trash { paths: vec![d2.clone()] });
    assert!(matches!(t.hecho(id2), JobResult::Done { .. } | JobResult::Partial { .. } | JobResult::Failed(_)));
    let r = t.run(JobSpec::EmptyTrash);
    assert!(matches!(r, JobResult::Done { .. } | JobResult::Partial { .. } | JobResult::Failed(_)), "{r:?}");
}

#[test]
fn papelera_vigilada_con_nombres_raros_no_entra_en_panico() {
    let mut t = T::new("trash-watch");
    t.svc.handle(Command::Watch { loc: Location::Trash }, &t.sink);
    let paths = crear_nombres_raros(&t.work);
    let _ = t.run(JobSpec::Trash { paths });
    std::thread::sleep(Duration::from_millis(200));
    let es = t.listar();
    assert!(es.len() >= 20);
    t.svc.handle(Command::Unwatch { loc: Location::Trash }, &t.sink);
    t.svc.shutdown();
}
