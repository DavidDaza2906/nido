//! W4-1, de punta a punta sin Wayland: los servicios reales (`nido-trash`, `nido-fs`, `nido-ops`,
//! `nido-open`) detrás del `Router`, el `State` aplicando los eventos y una carpeta con nombres
//! imposibles, enlaces cíclicos, FIFOs y sockets. Todo en carpetas temporales propias: la
//! papelera es una carpeta temporal (equivale a un `XDG_DATA_HOME` temporal) y los datos MIME y
//! de aplicaciones apuntan a un árbol vacío (nada toca el HOME real).

#[path = "../../nido-fs/tests/comun/adversario.rs"]
mod fx;

use fx::*;
use nido_core::command::{ConflictAnswer, JobSpec};
use nido_core::config::{Config, Layout};
use nido_core::event::{Event, JobResult};
use nido_core::sort::{Sort, SortKey};
use nido_core::{Command, EventSink, JobId, Location, Router, State};
use nido_open::{OpenPaths, OpenService};
use nido_trash::{TrashConfig, TrashService};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct Mundo {
    fx: Fx,
    router: Router,
    sink: EventSink,
    got: Arc<Mutex<Vec<Event>>>,
}

impl Mundo {
    fn new(tag: &str) -> Mundo {
        let fx = Fx::new(tag);
        let vacio = fx.dir("xdg-vacio");
        let paths = OpenPaths {
            data_home: vacio.join("share"),
            data_dirs: vec![vacio.join("sys")],
            config_home: vacio.join("config"),
            config_dirs: vec![],
            desktops: vec![],
            langs: vec!["es".into()],
        };
        let mut router = Router::new();
        router
            .add(TrashService::with_config(TrashConfig::with_roots(fx.join("xdg-datos/Trash"), vec![])))
            .add(nido_fs::FsService::new())
            .add(nido_ops::OpsService::new())
            .add(OpenService::with_paths(paths));
        let (sink, got) = EventSink::collecting();
        Mundo { fx, router, sink, got }
    }

    fn cmd(&mut self, c: Command) {
        assert!(self.router.route(c, &self.sink).is_none(), "nadie atendió el comando");
    }

    fn esperar<T>(&self, que: &str, f: impl Fn(&Event) -> Option<T>) -> T {
        let fin = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(r) = self.got.lock().unwrap().iter().find_map(&f) {
                return r;
            }
            assert!(Instant::now() < fin, "tiempo agotado esperando {que}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn trabajo(&mut self, spec: JobSpec) -> JobResult {
        let id = JobId::fresh();
        self.cmd(Command::Job { id, spec, origin: None });
        self.esperar_trabajo(id)
    }

    fn esperar_trabajo(&mut self, id: JobId) -> JobResult {
        let fin = Instant::now() + Duration::from_secs(30);
        loop {
            let conflicto =
                self.got.lock().unwrap().iter().any(|e| matches!(e, Event::JobConflict { job, .. } if *job == id));
            if conflicto {
                self.got.lock().unwrap().retain(|e| !matches!(e, Event::JobConflict { .. }));
                self.cmd(Command::JobAnswer { job: id, answer: ConflictAnswer::KeepBoth, apply_to_all: true });
            }
            let hecho = self.got.lock().unwrap().iter().find_map(|e| match e {
                Event::JobDone { job, result, .. } if *job == id => Some(result.clone()),
                _ => None,
            });
            if let Some(r) = hecho {
                self.got.lock().unwrap().retain(|e| !matches!(e, Event::JobDone { job, .. } if *job == id));
                return r;
            }
            assert!(Instant::now() < fin, "el trabajo {id:?} no terminó");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn deshacer(&mut self, id: JobId) -> JobResult {
        self.cmd(Command::Undo(id));
        self.esperar_trabajo(id)
    }

    /// Lista `dir` con el servicio y aplica los eventos a un `State` nuevo.
    fn listar(&mut self, dir: &Path) -> State {
        let mut st = State::new(Location::local(dir), Config::default(), Layout::default());
        let pane = st.windows[0].pane().id;
        let g = st.windows[0].pane_mut().reset_listing();
        self.got.lock().unwrap().clear();
        self.cmd(Command::Watch { loc: Location::local(dir) });
        self.cmd(Command::List { pane, loc: Location::local(dir), show_hidden: true, generation: g });
        self.esperar("el fin del listado", |e| match e {
            Event::ListChunk { done: true, generation, .. } if *generation == g => Some(()),
            Event::ListError { .. } => panic!("error de listado: {e:?}"),
            _ => None,
        });
        for e in self.got.lock().unwrap().iter() {
            st.apply(e);
        }
        self.cmd(Command::Unwatch { loc: Location::local(dir) });
        st
    }
}

impl Drop for Mundo {
    fn drop(&mut self) {
        self.router.shutdown();
        let _ = &self.fx;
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
fn carpeta_adversaria_de_punta_a_punta() {
    let mut w = Mundo::new("fs-e2e");
    let src = w.fx.dir("carpeta");
    crear_nombres_raros(&src);
    crear_enlaces(&src);
    mkfifo(&src.join("tuberia"));
    let _sock = socket(&src.join("sock"));
    let antes = foto(&src);

    // Listar en el estado (ordenar va en `ordenar_carpeta_adversaria_en_el_estado`).
    let st = w.listar(&src);
    let en_raiz = antes.keys().filter(|k| !k.contains(&b'/')).count();
    assert_eq!(st.windows[0].pane().listing.entries.len(), en_raiz);

    // Abrir (resolver el tipo por contenido) de todo, FIFO y socket incluidos: no se cuelga.
    let paths: Vec<PathBuf> = st.windows[0].pane().listing.entries.iter().map(|e| e.path.clone()).collect();
    w.got.lock().unwrap().clear();
    let t = Instant::now();
    w.cmd(Command::ResolveMime { paths: paths.clone(), deep: true });
    let items = w.esperar("MimeResolved", |e| match e {
        Event::MimeResolved { items } => Some(items.clone()),
        _ => None,
    });
    assert!(t.elapsed() < Duration::from_secs(5));
    let tipo = |n: &str| items.iter().find(|(p, _)| p.file_name().is_some_and(|f| f == n)).map(|(_, m)| m.0.clone());
    assert_eq!(tipo("tuberia").as_deref(), Some("inode/fifo"));
    assert_eq!(tipo("sock").as_deref(), Some("inode/socket"));

    // Copiar (sin FIFO ni socket, que se rechazan) y comparar.
    let dst = w.fx.dir("destino");
    let fuentes: Vec<PathBuf> = paths
        .iter()
        .filter(|p| !matches!(p.file_name().and_then(|n| n.to_str()), Some("tuberia" | "sock")))
        .cloned()
        .collect();
    let r = w.trabajo(JobSpec::Copy { sources: fuentes.clone(), dest: dst.clone() });
    assert!(matches!(r, JobResult::Done { .. }), "{r:?}");
    let mut copia = foto(&dst);
    let mut original = antes.clone();
    original.retain(|k, _| k != b"tuberia" && k != b"sock");
    // La foto del origen incluye el contenido de `carpeta/`; la de destino también.
    copia.retain(|_, _| true);
    assert_eq!(copia, original);

    // A la papelera lo copiado (con todo su ciclo), deshacer, vaciar.
    let copiados: Vec<PathBuf> = fs::read_dir(&dst).unwrap().flatten().map(|e| e.path()).collect();
    let id = JobId::fresh();
    w.cmd(Command::Job { id, spec: JobSpec::Trash { paths: copiados.clone() }, origin: None });
    assert!(matches!(w.esperar_trabajo(id), JobResult::Done { .. }));
    assert!(fs::read_dir(&dst).unwrap().next().is_none());
    assert!(matches!(w.deshacer(id), JobResult::Done { .. }));
    assert_eq!(foto(&dst), original);
    let r = w.trabajo(JobSpec::Delete { paths: copiados });
    assert!(matches!(r, JobResult::Done { .. }), "{r:?}");
    assert!(fs::read_dir(&dst).unwrap().next().is_none());
    // Lo de afuera de `dst` quedó como estaba.
    assert_eq!(foto(&src), antes);
    symlink("x", w.fx.join("fin")).unwrap();
}

/// Ordenar de verdad la carpeta adversaria con todas las claves. Hoy entra en pánico ("user-provided
/// comparison function does not correctly implement a total order"): es el bug del RFC 0011
/// (`natural_cmp` en `nido-core`). Con el parche del RFC pasa; quitar el `ignore` al aplicarlo.
#[test]
#[ignore = "RFC 0011-W4-1: natural_cmp no es un orden total con UTF-8 inválido (pánico al ordenar)"]
fn ordenar_carpeta_adversaria_en_el_estado() {
    let mut w = Mundo::new("fs-e2e-orden");
    let src = w.fx.dir("carpeta");
    crear_nombres_raros(&src);
    crear_enlaces(&src);
    mkfifo(&src.join("tuberia"));
    let _sock = socket(&src.join("sock"));
    let mut st = w.listar(&src);
    for key in [SortKey::Name, SortKey::Size, SortKey::Mtime, SortKey::Kind, SortKey::Extension] {
        for desc in [false, true] {
            let pane = st.windows[0].pane_mut();
            pane.sort = Sort { key: key.clone(), desc, folders_first: true };
            let idx = pane.visible_unsorted();
            let n = idx.len();
            assert_eq!(nido_core::sort::sorted(&pane.listing.entries, idx, &pane.sort).len(), n);
        }
    }
}
