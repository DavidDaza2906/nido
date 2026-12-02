//! Tests de integración del servicio contra el disco (carpetas temporales propias) y contra
//! `State::apply` de `nido-core`.

mod comun;

use comun::*;
use nido_core::event::Diff;
use nido_core::state::ListStatus;
use nido_core::{Command, EntryKind, Event, Location, PaneId, ReplyId, Service};
use nido_fs::{CHUNK, FsService};
use std::path::{Path, PathBuf};
use std::time::Duration;

const T: Duration = Duration::from_secs(10);

fn listar(
    s: &mut FsService,
    pane: PaneId,
    dir: &Path,
    show_hidden: bool,
    generation: u64,
    sink: &nido_core::EventSink,
) {
    s.handle(Command::List { pane, loc: Location::local(dir), show_hidden, generation }, sink);
}

fn nombres(st: &nido_core::State) -> Vec<String> {
    let mut v: Vec<String> =
        st.windows[0].pane().listing.entries.iter().map(|e| e.name.to_string_lossy().into_owned()).collect();
    v.sort();
    v
}

/// Lista y aplica todo al estado.
fn listar_y_aplicar(s: &mut FsService, st: &mut nido_core::State, pane: PaneId, g: u64, dir: &Path, hidden: bool) {
    let (sink, rx) = canal();
    listar(s, pane, dir, hidden, g, &sink);
    for (_, e) in recoger(&rx, T, es_fin(pane, g)) {
        st.apply(&e);
    }
}

#[test]
fn listado_en_tandas_con_ocultos_y_tipos() {
    let d = TempDir::new("tandas");
    for i in 0..1200 {
        d.file(&format!("f{i:04}"), b"x");
    }
    d.file(".oculto", b"");
    d.file("listado-en-hidden", b"");
    d.file(".hidden", b"listado-en-hidden\n");
    std::fs::create_dir(d.path().join("sub")).unwrap();
    std::os::unix::fs::symlink("f0000", d.path().join("enlace")).unwrap();
    std::os::unix::fs::symlink("no-existe", d.path().join("roto")).unwrap();

    let (mut st, pane, g) = estado(d.path());
    let mut s = FsService::new();
    let (sink, rx) = canal();
    listar(&mut s, pane, d.path(), false, g, &sink);
    let evs = recoger(&rx, T, es_fin(pane, g));
    let chunks: Vec<usize> = evs
        .iter()
        .map(|(_, e)| match e {
            Event::ListChunk { entries, generation, loc, .. } => {
                assert_eq!(*generation, g);
                assert_eq!(loc, &Location::local(d.path()));
                entries.len()
            }
            other => panic!("evento inesperado: {other:?}"),
        })
        .collect();
    // 1200 + sub + enlace + roto = 1203 visibles: 512, 512, 179.
    assert_eq!(chunks, vec![CHUNK, CHUNK, 1203 - 2 * CHUNK]);
    for (_, e) in &evs {
        st.apply(e);
    }
    let p = st.windows[0].pane();
    assert_eq!(p.listing.status, ListStatus::Ready);
    assert_eq!(p.listing.entries.len(), 1203);
    assert!(p.listing.entries.iter().all(|e| e.mime.is_none() && !e.hidden));
    let by = |n: &str| p.listing.by_path(&d.path().join(n)).unwrap().clone();
    assert_eq!(by("sub").kind, EntryKind::Dir);
    assert!(by("sub").size.is_none());
    assert_eq!(by("f0001").size, Some(1));
    assert!(matches!(by("enlace").kind, EntryKind::Symlink { broken: false, .. }));
    assert!(!by("enlace").is_dir_like());
    assert!(matches!(by("roto").kind, EntryKind::Symlink { broken: true, .. }));

    // Con ocultos: aparecen marcados.
    let g2 = st.windows[0].pane_mut().reset_listing();
    listar_y_aplicar(&mut s, &mut st, pane, g2, d.path(), true);
    let p = st.windows[0].pane();
    assert_eq!(p.listing.entries.len(), 1206);
    assert!(p.listing.by_path(&d.path().join(".oculto")).unwrap().hidden);
    assert!(p.listing.by_path(&d.path().join("listado-en-hidden")).unwrap().hidden);
    s.shutdown();
}

#[test]
fn carpeta_vacia_manda_un_done_y_la_inexistente_un_error() {
    let d = TempDir::new("vacia");
    let mut s = FsService::new();
    let (sink, rx) = canal();
    let pane = PaneId(1);
    listar(&mut s, pane, d.path(), false, 3, &sink);
    match esperar(&rx, T, |_| true) {
        Event::ListChunk { entries, done: true, generation: 3, .. } => assert!(entries.is_empty()),
        e => panic!("{e:?}"),
    }
    let no = d.path().join("no-existe");
    listar(&mut s, pane, &no, false, 4, &sink);
    match esperar(&rx, T, |_| true) {
        Event::ListError { err, loc, .. } => {
            assert_eq!(err, nido_core::FsError::NotFound(no.clone()));
            assert_eq!(loc, Location::local(&no));
        }
        e => panic!("{e:?}"),
    }
}

#[test]
fn list_nuevo_cancela_el_anterior() {
    let d = TempDir::new("cancela");
    for i in 0..20_000 {
        d.file(&format!("f{i}"), b"");
    }
    let (mut st, pane, g1) = estado(d.path());
    let g2 = st.windows[0].pane_mut().reset_listing();
    let mut s = FsService::new();
    let (sink, rx) = canal();
    listar(&mut s, pane, d.path(), false, g1, &sink);
    listar(&mut s, pane, d.path(), false, g2, &sink);
    let evs = recoger(&rx, T, es_fin(pane, g2));
    let viejos_done =
        evs.iter().any(|(_, e)| matches!(e, Event::ListChunk { generation, done: true, .. } if *generation == g1));
    for (_, e) in &evs {
        st.apply(e);
    }
    assert_eq!(st.windows[0].pane().listing.entries.len(), 20_000);
    assert_eq!(st.windows[0].pane().listing.status, ListStatus::Ready);
    // El primero normalmente no llega a terminar; si alcanzó a terminar, el estado lo descartó.
    eprintln!("list viejo alcanzó a terminar: {viejos_done}");
    s.shutdown();
    assert_eq!(s.busy_threads(), 0);
}

/// Aceptación: renombrar desde fuera produce `renamed` y `State::apply` conserva id y selección.
#[test]
fn renombre_externo_conserva_id_y_seleccion() {
    let d = TempDir::new("renombre");
    d.file("a.txt", b"hola");
    d.file("b.txt", b"");
    let (mut st, pane, g) = estado(d.path());
    let mut s = FsService::new();
    let (sink, rx) = canal();
    // Como el binario: Watch antes de List.
    s.handle(Command::Watch { loc: Location::local(d.path()) }, &sink);
    listar(&mut s, pane, d.path(), false, g, &sink);
    for (_, e) in recoger(&rx, T, es_fin(pane, g)) {
        st.apply(&e);
    }
    let id = st.windows[0].pane().listing.by_path(&d.path().join("a.txt")).unwrap().id;
    {
        let p = st.windows[0].pane_mut();
        p.selection.ids.insert(id);
        p.cursor = Some(id);
    }

    std::fs::rename(d.path().join("a.txt"), d.path().join("renombrado.txt")).unwrap();
    let ev = esperar(&rx, T, |e| matches!(e, Event::Changed { .. }));
    let Event::Changed { loc, diff } = &ev else { unreachable!() };
    assert_eq!(loc, &Location::local(d.path()));
    assert!(!diff.rescan);
    assert!(diff.added.is_empty() && diff.modified.is_empty(), "{diff:?}");
    assert_eq!(diff.renamed.len(), 1);
    let (from, to) = &diff.renamed[0];
    assert_eq!(from, &d.path().join("a.txt"));
    assert_eq!(to.path, d.path().join("renombrado.txt"));
    assert_eq!(to.name, "renombrado.txt");
    assert_eq!(to.size, Some(4));

    st.apply(&ev);
    let p = st.windows[0].pane();
    assert_eq!(p.listing.entries.len(), 2);
    let e = p.listing.by_path(&d.path().join("renombrado.txt")).unwrap();
    assert_eq!(e.id, id, "conserva el EntryId");
    assert!(p.listing.by_path(&d.path().join("a.txt")).is_none());
    assert!(p.selection.ids.contains(&id), "conserva la selección");
    assert_eq!(p.cursor, Some(id));
    s.shutdown();
}

#[test]
fn renombre_que_pisa_otro_archivo_no_duplica() {
    let d = TempDir::new("pisa");
    d.file("a", b"nuevo");
    d.file("b", b"viejo");
    let (mut st, pane, g) = estado(d.path());
    let mut s = FsService::new();
    let (sink, rx) = canal();
    s.handle(Command::Watch { loc: Location::local(d.path()) }, &sink);
    listar_y_aplicar(&mut s, &mut st, pane, g, d.path(), false);
    let ida = st.windows[0].pane().listing.by_path(&d.path().join("a")).unwrap().id;
    std::fs::rename(d.path().join("a"), d.path().join("b")).unwrap();
    let ev = esperar(&rx, T, |e| matches!(e, Event::Changed { .. }));
    st.apply(&ev);
    let p = st.windows[0].pane();
    assert_eq!(nombres(&st), vec!["b"]);
    assert_eq!(p.listing.by_path(&d.path().join("b")).unwrap().id, ida);
    assert_eq!(p.listing.by_path(&d.path().join("b")).unwrap().size, Some(5));
    s.shutdown();
}

#[test]
fn crear_modificar_borrar_y_mover_entre_carpetas() {
    let d = TempDir::new("cambios");
    let a = d.path().join("a");
    let b = d.path().join("b");
    std::fs::create_dir(&a).unwrap();
    std::fs::create_dir(&b).unwrap();
    d.file("a/viejo", b"");
    d.file("a/se-mueve", b"123");
    d.file("a/crece", b"");
    let mut s = FsService::new();
    let (sink, rx) = canal();
    s.handle(Command::Watch { loc: Location::local(&a) }, &sink);
    s.handle(Command::Watch { loc: Location::local(&b) }, &sink);
    s.handle(Command::Watch { loc: Location::local(&b) }, &sink); // repetido: no hace nada
    assert_eq!(s.watched_count(), 2);

    d.file("a/nuevo", b"x");
    std::fs::write(a.join("crece"), b"mas datos").unwrap();
    std::fs::remove_file(a.join("viejo")).unwrap();
    std::fs::rename(a.join("se-mueve"), b.join("llego")).unwrap();

    let mut da: Option<Diff> = None;
    let mut db: Option<Diff> = None;
    while da.is_none() || db.is_none() {
        match esperar(&rx, T, |e| matches!(e, Event::Changed { .. })) {
            Event::Changed { loc, diff } if loc == Location::local(&a) => da = Some(diff),
            Event::Changed { loc, diff } if loc == Location::local(&b) => db = Some(diff),
            e => panic!("{e:?}"),
        }
    }
    let (da, db) = (da.unwrap(), db.unwrap());
    let paths = |v: &[nido_core::Entry]| v.iter().map(|e| e.path.clone()).collect::<Vec<PathBuf>>();
    assert_eq!(paths(&da.added), vec![a.join("nuevo")]);
    assert_eq!(paths(&da.modified), vec![a.join("crece")]);
    assert_eq!(da.modified[0].size, Some(9));
    let mut removed = da.removed.clone();
    removed.sort();
    assert_eq!(removed, vec![a.join("se-mueve"), a.join("viejo")]);
    assert!(da.renamed.is_empty());
    assert_eq!(paths(&db.added), vec![b.join("llego")]);

    // Unwatch: ya no llegan cambios de `a`.
    s.handle(Command::Unwatch { loc: Location::local(&a) }, &sink);
    s.handle(Command::Unwatch { loc: Location::local(&a) }, &sink); // repetido: no hace nada
    assert_eq!(s.watched_count(), 1);
    d.file("a/tarde", b"");
    d.file("b/señal", b"");
    match esperar(&rx, T, |e| matches!(e, Event::Changed { .. })) {
        Event::Changed { loc, .. } => assert_eq!(loc, Location::local(&b)),
        _ => unreachable!(),
    }
    s.shutdown();
}

#[test]
fn muchos_cambios_terminan_en_el_estado_correcto() {
    let d = TempDir::new("rescan");
    let (mut st, pane, g) = estado(d.path());
    let mut s = FsService::new();
    let (sink, rx) = canal();
    s.handle(Command::Watch { loc: Location::local(d.path()) }, &sink);
    listar_y_aplicar(&mut s, &mut st, pane, g, d.path(), false);
    let n = nido_fs::RESCAN_LIMIT + 500;
    for i in 0..n {
        d.file(&format!("n{i}"), b"");
    }
    // Si los archivos se crean rápido caen en una sola ventana y llega `rescan`; con la máquina
    // cargada pueden repartirse en varias tandas normales. En los dos casos el estado tiene que
    // terminar con todo y sin duplicados.
    let mut rescans = 0;
    while st.windows[0].pane().listing.entries.len() < n {
        let ev = esperar(&rx, T, |e| matches!(e, Event::Changed { .. }));
        let r = st.apply(&ev);
        if !r.relist.is_empty() {
            rescans += 1;
            assert_eq!(r.relist, vec![pane]);
            let Some(Command::List { generation, .. }) = st.windows[0].pane().list_command() else { panic!() };
            listar_y_aplicar(&mut s, &mut st, pane, generation, d.path(), false);
        }
    }
    println!("tandas con rescan: {rescans}");
    let p = &st.windows[0].pane().listing;
    let unicos: std::collections::HashSet<_> = p.entries.iter().map(|e| &e.path).collect();
    assert_eq!(p.entries.len(), n);
    assert_eq!(unicos.len(), n);
    s.shutdown();
}

#[test]
fn carpeta_vigilada_borrada_avisa_con_el_ancestro() {
    let d = TempDir::new("borrada");
    let sub = d.path().join("sub");
    std::fs::create_dir(&sub).unwrap();
    let mut s = FsService::new();
    let (sink, rx) = canal();
    s.handle(Command::Watch { loc: Location::local(&sub) }, &sink);
    std::fs::remove_dir(&sub).unwrap();
    let ev = esperar(&rx, T, |e| matches!(e, Event::WatchLost { .. }));
    assert!(
        matches!(&ev, Event::WatchLost { loc, fallback } if *loc == Location::local(&sub) && fallback == d.path()),
        "{ev:?}"
    );
    // El kernel soltó la vigilancia: un Watch nuevo (si la carpeta vuelve) la agrega otra vez.
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(s.watched_count(), 0);
    std::fs::create_dir(&sub).unwrap();
    s.handle(Command::Watch { loc: Location::local(&sub) }, &sink);
    assert_eq!(s.watched_count(), 1);
    s.shutdown();
}

#[test]
fn carpeta_vigilada_movida_avisa_y_se_vuelve_a_vigilar() {
    let d = TempDir::new("movida");
    let sub = d.path().join("sub");
    let otra = d.path().join("otra");
    std::fs::create_dir(&sub).unwrap();
    let mut s = FsService::new();
    let (sink, rx) = canal();
    s.handle(Command::Watch { loc: Location::local(&sub) }, &sink);
    std::fs::rename(&sub, &otra).unwrap();
    let ev = esperar(&rx, T, |e| matches!(e, Event::WatchLost { .. }));
    assert!(
        matches!(&ev, Event::WatchLost { loc, fallback } if *loc == Location::local(&sub) && fallback == d.path()),
        "{ev:?}"
    );
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(s.watched_count(), 0, "la ruta vieja ya no apunta a la carpeta vigilada");
    // Lo que pase en la carpeta movida no llega con la ruta vieja.
    d.file("otra/nuevo", b"");
    std::thread::sleep(nido_fs::MAX_WAIT * 2);
    assert!(rx.try_iter().all(|(_, e)| !matches!(e, Event::Changed { .. })));
    // Una carpeta nueva en la ruta vieja se vuelve a vigilar.
    std::fs::create_dir(&sub).unwrap();
    s.handle(Command::Watch { loc: Location::local(&sub) }, &sink);
    assert_eq!(s.watched_count(), 1);
    d.file("sub/x", b"");
    let ev = esperar(&rx, T, |e| matches!(e, Event::Changed { .. }));
    assert!(matches!(&ev, Event::Changed { loc, .. } if *loc == Location::local(&sub)), "{ev:?}");
    s.shutdown();
}

/// Aceptación: renombrar la carpeta que muestra un panel lo lleva al padre, que se vigila y
/// sigue recibiendo cambios (antes el watcher quedaba sordo).
#[test]
fn panel_en_carpeta_renombrada_sigue_oyendo() {
    let d = TempDir::new("sordo");
    let sub = d.path().join("sub");
    std::fs::create_dir(&sub).unwrap();
    let mut st = nido_core::State::new(
        Location::local(&sub),
        nido_core::config::Config::default(),
        nido_core::config::Layout::default(),
    );
    let mut s = FsService::new();
    let (sink, rx) = canal();
    s.handle(Command::Watch { loc: Location::local(&sub) }, &sink);
    std::fs::rename(&sub, d.path().join("otro_nombre")).unwrap();
    let ev = esperar(&rx, T, |e| matches!(e, Event::WatchLost { .. }));
    let r = st.apply(&ev);
    assert!(r.locations && !r.relist.is_empty());
    assert_eq!(st.windows[0].pane().location, Location::local(d.path()));
    for k in st.watched() {
        s.handle(Command::Watch { loc: k.location() }, &sink);
    }
    d.file("despues.txt", b"");
    let ev = esperar(&rx, T, |e| matches!(e, Event::Changed { .. }));
    assert!(matches!(&ev, Event::Changed { loc, .. } if *loc == Location::local(d.path())), "{ev:?}");
    s.shutdown();
}

#[test]
fn busqueda_recursiva_con_generacion_y_cancelacion() {
    let d = TempDir::new("busqueda");
    d.file("Informe.txt", b"");
    d.file("uno/dos/informe-final.pdf", b"");
    d.file("uno/otro.txt", b"");
    d.file("uno/INFÓRME viejo", b"");
    d.file(".oculta/informe", b"");
    let root = d.path().to_path_buf();
    let (mut st, _, _) = estado(d.path());
    let pane = st.windows[0].pane().id;
    let loc = Location::Search { root: root.clone(), query: "informe".into() };
    let g = st.windows[0].pane_mut().navigate(loc.clone());
    let mut s = FsService::new();
    let (sink, rx) = canal();
    // Una búsqueda vieja del mismo panel, que la nueva cancela.
    s.handle(
        Command::Search { pane, root: root.clone(), query: "txt".into(), show_hidden: false, generation: g - 1 },
        &sink,
    );
    let Some(cmd) = st.windows[0].pane().list_command() else { panic!() };
    assert!(matches!(cmd, Command::Search { .. }));
    s.handle(cmd, &sink);
    for (_, e) in recoger(&rx, T, es_fin(pane, g)) {
        if let Event::ListChunk { loc: l, generation, .. } = &e
            && *generation == g
        {
            assert_eq!(l, &loc);
        }
        st.apply(&e);
    }
    let mut got = nombres(&st);
    got.sort();
    assert_eq!(got, vec!["INFÓRME viejo", "Informe.txt", "informe-final.pdf"]);

    // Con ocultos entra en `.oculta`.
    let g2 = st.windows[0].pane_mut().reset_listing();
    s.handle(Command::Search { pane, root, query: "informe".into(), show_hidden: true, generation: g2 }, &sink);
    for (_, e) in recoger(&rx, T, es_fin(pane, g2)) {
        st.apply(&e);
    }
    assert_eq!(st.windows[0].pane().listing.entries.len(), 4);
    s.shutdown();
}

#[test]
fn tamano_de_carpetas_con_progreso_y_enlaces_duros() {
    let d = TempDir::new("tamano");
    d.file("x/a", &[0u8; 1000]);
    d.file("x/y/b", &[0u8; 24]);
    d.file("x/y/z/c", &[0u8; 10]);
    std::fs::hard_link(d.path().join("x/a"), d.path().join("x/y/a-duro")).unwrap();
    std::os::unix::fs::symlink("/", d.path().join("x/raiz")).unwrap(); // no se sigue
    let suelto = d.file("suelto", &[0u8; 5]);
    let mut s = FsService::new();
    let (sink, rx) = canal();
    let reply = ReplyId(9);
    s.handle(Command::DirSize { reply, paths: vec![d.path().join("x"), suelto] }, &sink);
    let ev = esperar(&rx, T, |e| matches!(e, Event::DirSize { done: true, .. }));
    let Event::DirSize { reply: r, bytes, files, dirs, .. } = ev else { unreachable!() };
    assert_eq!(r, reply);
    let link_len = std::fs::symlink_metadata(d.path().join("x/raiz")).unwrap().len();
    // a (una vez), b, c, el enlace y el suelto; carpetas y, z.
    assert_eq!(files, 5);
    assert_eq!(dirs, 2);
    assert_eq!(bytes, 1000 + 24 + 10 + 5 + link_len);
    s.shutdown();
}

#[test]
fn shutdown_no_deja_hilos() {
    let d = TempDir::new("cierre");
    for i in 0..5000 {
        d.file(&format!("f{i}"), b"");
    }
    let mut s = FsService::new();
    let (sink, _rx) = canal();
    s.handle(Command::Watch { loc: Location::local(d.path()) }, &sink);
    for p in 0..4 {
        listar(&mut s, PaneId(p), d.path(), false, 1, &sink);
    }
    s.handle(Command::DirSize { reply: ReplyId(1), paths: vec![d.path().to_path_buf()] }, &sink);
    s.shutdown();
    assert_eq!(s.busy_threads(), 0);
    assert_eq!(s.watched_count(), 0);
}
