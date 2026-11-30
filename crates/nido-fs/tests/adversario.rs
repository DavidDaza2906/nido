//! W4-1: verificador adversarial del listado, la búsqueda, el tamaño y el watcher. Todo en
//! carpetas temporales propias. Ninguno de estos casos puede entrar en pánico, colgarse ni seguir
//! enlaces al infinito.

mod comun;

use comun::adversario::*;
use comun::*;
use nido_core::event::Diff;
use nido_core::sort::{Sort, SortKey, compare, natural_cmp};
use nido_core::{Command, Entry, EntryKind, Event, EventSink, FsError, Location, PaneId, ReplyId, Service};
use nido_fs::FsService;
use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

const T: Duration = Duration::from_secs(15);

type Rx = Receiver<(Instant, Event)>;

/// Lista `dir` entera. `Err` si hubo `ListError`.
fn listar(s: &mut FsService, dir: &Path, hidden: bool) -> Result<Vec<Entry>, FsError> {
    let (sink, rx) = canal();
    listar_con(s, dir, hidden, &sink, &rx, PaneId(1), 1)
}

fn listar_con(
    s: &mut FsService,
    dir: &Path,
    hidden: bool,
    sink: &EventSink,
    rx: &Rx,
    pane: PaneId,
    g: u64,
) -> Result<Vec<Entry>, FsError> {
    s.handle(Command::List { pane, loc: Location::local(dir), show_hidden: hidden, generation: g }, sink);
    let mut all = Vec::new();
    for (_, e) in recoger(rx, T, es_fin(pane, g)) {
        match e {
            Event::ListChunk { entries, .. } => all.extend(entries),
            Event::ListError { err, .. } => return Err(err),
            _ => {}
        }
    }
    Ok(all)
}

fn buscar(s: &mut FsService, root: &Path, q: &str) -> Vec<Entry> {
    let (sink, rx) = canal();
    let loc = Location::Search { root: root.to_path_buf(), query: q.into() };
    s.handle(Command::List { pane: PaneId(2), loc, show_hidden: true, generation: 1 }, &sink);
    let mut all = Vec::new();
    for (_, e) in recoger(&rx, T, es_fin(PaneId(2), 1)) {
        if let Event::ListChunk { entries, .. } = e {
            all.extend(entries);
        }
    }
    all
}

fn tam(s: &mut FsService, paths: Vec<PathBuf>) -> (u64, u64, u64) {
    let (sink, rx) = canal();
    s.handle(Command::DirSize { reply: ReplyId(9), paths }, &sink);
    match esperar(&rx, T, |e| matches!(e, Event::DirSize { done: true, .. })) {
        Event::DirSize { bytes, files, dirs, .. } => (bytes, files, dirs),
        _ => unreachable!(),
    }
}

// ------------------------------------------------------------------ nombres

#[test]
fn nombres_raros_se_listan_exactos_y_se_ordenan_sin_panico() {
    let fx = Fx::new("nombres");
    let esperados = crear_nombres_raros(fx.path());
    let mut s = FsService::new();
    let es = listar(&mut s, fx.path(), true).expect("listar");
    assert_eq!(es.len(), esperados.len());
    let got: HashSet<OsString> = es.iter().map(|e| e.name.clone()).collect();
    for p in &esperados {
        let n = p.file_name().unwrap().to_os_string();
        assert!(got.contains(&n), "falta {n:?}");
    }
    for e in &es {
        assert!(matches!(e.kind, EntryKind::File));
        assert_eq!(e.path, fx.path().join(&e.name), "la ruta debe ser byte a byte la real");
        assert!(e.size.is_some());
    }
    // Sin ocultos: faltan los que empiezan con punto.
    let vis = listar(&mut s, fx.path(), false).unwrap();
    let ocultos = esperados.iter().filter(|p| p.file_name().unwrap().as_encoded_bytes().starts_with(b".")).count();
    assert_eq!(vis.len(), esperados.len() - ocultos);
    // Ordenar con todas las claves, ascendente y descendente.
    let idx: Vec<usize> = (0..es.len()).collect();
    for key in [SortKey::Name, SortKey::Size, SortKey::Mtime, SortKey::Kind, SortKey::Extension] {
        for desc in [false, true] {
            let sort = Sort { key: key.clone(), desc, folders_first: true };
            let out = nido_core::sort::sorted(&es, idx.clone(), &sort);
            assert_eq!(out.len(), es.len());
        }
    }
    s.shutdown();
}

/// El orden por nombre debe ser un orden total aunque se mezclen nombres UTF-8 válidos e
/// inválidos; si no, `sort_by` de la biblioteca estándar puede entrar en pánico.
/// Bug hallado (RFC 0011-W4-1): `natural_cmp` compara por caracteres si ambos nombres son UTF-8
/// y por bytes si alguno no; mezclados, el orden no es transitivo y `sort_by` puede entrar en
/// pánico. El arreglo está en `nido-core` (fuera de los paths de W4-1); por eso el test queda
/// `ignore` hasta que se aplique el parche del RFC. Se corre con `--ignored`.
#[test]
#[ignore = "RFC 0011-W4-1: pendiente del parche en nido-core/src/sort.rs"]
fn orden_por_nombre_es_total_con_utf8_invalido() {
    let mut nombres: Vec<OsString> = nombres_raros().into_iter().map(|(n, _)| os(&n)).collect();
    for extra in [&b"f"[..], "é".as_bytes(), b"g\xff", b"e1", b"E10", b"e2\xfe", "é2".as_bytes(), b"\xc3", b"a\xc3\xa9"]
    {
        nombres.push(os(extra));
    }
    for a in &nombres {
        for b in &nombres {
            let ab = natural_cmp(a, b);
            assert_eq!(ab, natural_cmp(b, a).reverse(), "antisimetría {a:?} {b:?}");
            for c in &nombres {
                let (bc, ac) = (natural_cmp(b, c), natural_cmp(a, c));
                if ab.is_le() && bc.is_le() {
                    assert!(ac.is_le(), "transitividad rota: {a:?} <= {b:?} <= {c:?} pero {ac:?}");
                }
            }
        }
    }
    // Y con muchos nombres revueltos, la biblioteca no entra en pánico.
    let mut v: Vec<OsString> = Vec::new();
    for i in 0..3000u32 {
        let mut n = format!("n{}", i * 7919 % 1000).into_bytes();
        match i % 5 {
            0 => n.push(0xff),
            1 => n.extend_from_slice("é".as_bytes()),
            2 => n.insert(0, 0xc3),
            _ => {}
        }
        v.push(os(&n));
    }
    v.sort_by(|a, b| natural_cmp(a, b));
}

#[test]
fn entradas_ordenadas_por_columna_tamano_y_tipo_con_enlaces_rotos() {
    let fx = Fx::new("orden-enlaces");
    crear_enlaces(fx.path());
    let mut s = FsService::new();
    let es = listar(&mut s, fx.path(), true).unwrap();
    let sort = Sort { key: SortKey::Size, desc: false, folders_first: true };
    for a in &es {
        for b in &es {
            let _ = compare(a, b, &sort, None);
        }
    }
    s.shutdown();
}

// ------------------------------------------------------------------ enlaces

#[test]
fn enlaces_rotos_y_ciclicos_no_cuelgan_listado_busqueda_ni_tamano() {
    let fx = Fx::new("enlaces");
    crear_enlaces(fx.path());
    let mut s = FsService::new();
    let es = listar(&mut s, fx.path(), true).unwrap();
    let kind = |n: &str| es.iter().find(|e| e.name == n).unwrap_or_else(|| panic!("falta {n}")).kind.clone();
    for n in ["roto", "a-ciclo", "b-ciclo", "yo"] {
        assert!(matches!(kind(n), EntryKind::Symlink { broken: true, .. }), "{n} debe verse roto");
    }
    // Un enlace a un ancestro apunta a una carpeta que existe: no está roto y no se recorre.
    assert!(matches!(kind("arriba"), EntryKind::Symlink { broken: false, .. }));
    assert!(matches!(kind("bueno"), EntryKind::Symlink { broken: false, .. }));

    // La búsqueda no sigue `arriba`/`vuelve`/`aqui`: `real.txt` sale una sola vez.
    let r = buscar(&mut s, fx.path(), "real");
    assert_eq!(r.len(), 1, "{:?}", r.iter().map(|e| &e.path).collect::<Vec<_>>());
    // Buscar los propios enlaces cíclicos los encuentra, una vez cada uno.
    assert_eq!(buscar(&mut s, fx.path(), "vuelve").len(), 1);
    assert_eq!(buscar(&mut s, fx.path(), "aqui").len(), 1);

    // DirSize termina y no cuenta lo de fuera ni se repite.
    let (bytes, files, dirs) = tam(&mut s, vec![fx.path().to_path_buf()]);
    assert_eq!(dirs, 1, "solo `carpeta`");
    // real.txt (4 bytes) + 8 enlaces (cada uno cuenta como archivo con su propio tamaño de enlace).
    assert!(files >= 9, "files={files}");
    assert!(bytes >= 4);
    // Un enlace cíclico pedido directamente tampoco cuelga.
    let (_, f, d) = tam(&mut s, vec![fx.join("yo"), fx.join("arriba")]);
    assert_eq!((f, d), (2, 0));
    s.shutdown();
}

#[test]
fn watch_en_carpeta_con_enlaces_ciclicos_y_nombres_raros() {
    let fx = Fx::new("watch-raros");
    crear_enlaces(fx.path());
    let mut s = FsService::new();
    let (sink, rx) = canal();
    s.handle(Command::Watch { loc: Location::local(fx.path()) }, &sink);
    // Un enlace a la propia carpeta vigilada: otro `Watch` por la ruta del enlace comparte inodo.
    s.handle(Command::Watch { loc: Location::local(fx.join("carpeta/vuelve")) }, &sink);
    for (n, c) in nombres_raros() {
        std::fs::write(fx.path().join(os(&n)), c).unwrap();
    }
    // Entre los nombres está `.hidden`: eso pide un `rescan` por diseño. Basta con que llegue
    // algo para la carpeta.
    let mut vistos = 0;
    let mut rescan = false;
    let fin = Instant::now() + T;
    while !rescan && vistos < nombres_raros().len() && Instant::now() < fin {
        if let Event::Changed { loc, diff } = esperar(&rx, T, |e| matches!(e, Event::Changed { .. }))
            && loc == Location::local(fx.path())
        {
            vistos += diff.added.len() + diff.modified.len();
            rescan |= diff.rescan;
        }
    }
    assert!(rescan || vistos > 0);
    s.shutdown();
}

// ------------------------------------------------------------------ permisos

#[test]
fn permisos_denegados_son_errores_no_panicos() {
    if es_root() {
        eprintln!("aviso: root ignora los permisos; se salta");
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    let fx = Fx::new("permisos");
    let d000 = fx.dir("carpeta000");
    std::fs::write(d000.join("dentro"), b"x").unwrap();
    std::fs::set_permissions(&d000, std::fs::Permissions::from_mode(0o000)).unwrap();
    // r-- sin x: se pueden leer los nombres pero no hacer `lstat` de nada.
    let dr = fx.dir("sin-x");
    std::fs::write(dr.join("uno"), b"x").unwrap();
    std::fs::create_dir(dr.join("sub")).unwrap();
    std::fs::set_permissions(&dr, std::fs::Permissions::from_mode(0o444)).unwrap();
    // --x sin r: se puede entrar a un nombre conocido pero no listar.
    let dx = fx.dir("solo-x");
    std::fs::write(dx.join("uno"), b"x").unwrap();
    std::fs::set_permissions(&dx, std::fs::Permissions::from_mode(0o111)).unwrap();
    let f000 = fx.join("archivo000");
    std::fs::write(&f000, b"secreto").unwrap();
    std::fs::set_permissions(&f000, std::fs::Permissions::from_mode(0o000)).unwrap();

    let mut s = FsService::new();
    let es = listar(&mut s, fx.path(), true).unwrap();
    assert_eq!(es.len(), 4);
    let f = es.iter().find(|e| e.name == "archivo000").unwrap();
    assert_eq!(f.mode & 0o777, 0);
    assert_eq!(f.size, Some(7));

    for d in [&d000, &dx] {
        match listar(&mut s, d, true) {
            Err(FsError::PermissionDenied(_)) => {}
            r => panic!("{}: se esperaba PermissionDenied, salió {r:?}", d.display()),
        }
    }
    // Sin x: los nombres salen (con lo que diga `d_type`), sin tamaño.
    let es = listar(&mut s, &dr, true).unwrap();
    assert_eq!(es.len(), 2);
    let sub = es.iter().find(|e| e.name == "sub").unwrap();
    assert!(matches!(sub.kind, EntryKind::Dir), "kind={:?}", sub.kind);
    assert!(es.iter().all(|e| e.size.is_none()));

    // La búsqueda y el tamaño se saltan lo que no pueden abrir, en silencio.
    assert_eq!(buscar(&mut s, fx.path(), "dentro").len(), 0);
    let (_, files, _) = tam(&mut s, vec![fx.path().to_path_buf()]);
    assert!(files >= 1);
    // Watch de una carpeta sin permiso de lectura: aviso, no pánico.
    let (sink, rx) = canal();
    s.handle(Command::Watch { loc: Location::local(&d000) }, &sink);
    let _ = rx.try_iter().count();
    s.shutdown();
}

// ------------------------------------------------------------------ cambios mientras se lista

#[test]
fn otro_hilo_crea_y_borra_mientras_se_listan_10k_entradas() {
    let fx = Fx::new("concurrente");
    let estables = fx.dir("estables");
    for i in 0..10_000 {
        std::fs::write(estables.join(format!("e{i:05}")), b"").unwrap();
    }
    let parar = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let p2 = parar.clone();
    let dir = estables.clone();
    let churn = std::thread::spawn(move || {
        let mut i = 0u64;
        while !p2.load(std::sync::atomic::Ordering::Relaxed) {
            let a = dir.join(format!("c{}", i % 700));
            let _ = std::fs::write(&a, b"x");
            let _ = std::fs::remove_file(dir.join(format!("c{}", (i + 350) % 700)));
            i += 1;
        }
    });
    let mut s = FsService::new();
    let (sink, rx) = canal();
    for g in 1..=5u64 {
        let es = listar_con(&mut s, &estables, true, &sink, &rx, PaneId(1), g).expect("listar");
        let nombres: Vec<&OsString> = es.iter().map(|e| &e.name).collect();
        let uniq: HashSet<&&OsString> = nombres.iter().collect();
        assert_eq!(uniq.len(), nombres.len(), "entradas repetidas");
        let estables_vistos = es.iter().filter(|e| e.name.to_string_lossy().starts_with('e')).count();
        assert_eq!(estables_vistos, 10_000, "los archivos que no cambian salen todos, una vez");
    }
    parar.store(true, std::sync::atomic::Ordering::Relaxed);
    churn.join().unwrap();
    s.shutdown();
}

#[test]
fn carpeta_borrada_a_mitad_del_listado_termina() {
    let fx = Fx::new("borrada-listando");
    let d = fx.dir("grande");
    for i in 0..10_000 {
        std::fs::write(d.join(format!("f{i:05}")), b"").unwrap();
    }
    let mut s = FsService::new();
    // El sumidero es lento (simula un montaje lento) para que el borrado caiga a mitad.
    let (tx, rx) = std::sync::mpsc::channel();
    let sink = EventSink::new(move |e| {
        std::thread::sleep(Duration::from_millis(3));
        let _ = tx.send((Instant::now(), e));
    });
    s.handle(Command::List { pane: PaneId(1), loc: Location::local(&d), show_hidden: true, generation: 1 }, &sink);
    let _ = esperar(&rx, T, |e| matches!(e, Event::ListChunk { .. }));
    std::fs::remove_dir_all(&d).unwrap();
    // Termina de una de las dos formas: el último trozo o un aviso; nunca queda colgado.
    let _ = recoger(&rx, T, |e| matches!(e, Event::ListChunk { done: true, .. } | Event::ListError { .. }));
    s.shutdown();
    assert_eq!(s.busy_threads(), 0);
}

#[test]
fn montaje_lento_no_bloquea_handle_ni_el_cierre() {
    // FUSE no está disponible: el listado "lento" se simula con un sumidero que tarda en
    // cada trozo (el hilo de listado se queda dormido igual que en un `readdir` lento).
    // Lo que se comprueba es lo que le importa a la UI: `handle` vuelve al instante, un `List`
    // nuevo cancela el viejo y `shutdown` no espera más de su tope.
    let fx = Fx::new("lento");
    for i in 0..3000 {
        std::fs::write(fx.join(format!("f{i}")), b"").unwrap();
    }
    let mut s = FsService::new();
    let (tx, rx) = std::sync::mpsc::channel();
    let sink = EventSink::new(move |e| {
        std::thread::sleep(Duration::from_millis(150));
        let _ = tx.send((Instant::now(), e));
    });
    let t = Instant::now();
    s.handle(
        Command::List { pane: PaneId(1), loc: Location::local(fx.path()), show_hidden: true, generation: 1 },
        &sink,
    );
    s.handle(
        Command::List { pane: PaneId(1), loc: Location::local(fx.path()), show_hidden: true, generation: 2 },
        &sink,
    );
    s.handle(Command::DirSize { reply: ReplyId(1), paths: vec![fx.path().to_path_buf()] }, &sink);
    s.handle(Command::Watch { loc: Location::local(fx.path()) }, &sink);
    assert!(t.elapsed() < Duration::from_millis(100), "handle tardó {:?}", t.elapsed());
    let t = Instant::now();
    s.shutdown();
    assert!(t.elapsed() < Duration::from_millis(900), "shutdown tardó {:?}", t.elapsed());
    drop(rx);
}

// ------------------------------------------------------------------ FIFOs, sockets, dispositivos

#[test]
fn fifos_sockets_y_dispositivos_se_listan_sin_abrirse() {
    let fx = Fx::new("especiales");
    mkfifo(&fx.join("tuberia"));
    let _sock = socket(&fx.join("sock"));
    let mut s = FsService::new();
    let es = listar(&mut s, fx.path(), true).unwrap();
    for n in ["tuberia", "sock"] {
        let e = es.iter().find(|e| e.name == n).unwrap();
        assert!(matches!(e.kind, EntryKind::Other), "{n}: {:?}", e.kind);
    }
    // /dev: dispositivos de bloque y de caracteres, enlaces a /proc…
    let dev = listar(&mut s, Path::new("/dev"), true).unwrap();
    assert!(dev.iter().any(|e| e.name == "null" && matches!(e.kind, EntryKind::Other)));
    // Búsqueda y tamaño sin abrir nada (un `open` de la FIFO se colgaría).
    assert_eq!(buscar(&mut s, fx.path(), "tuberia").len(), 1);
    let _ = tam(&mut s, vec![fx.path().to_path_buf(), fx.join("tuberia")]);
    s.shutdown();
}

// ------------------------------------------------------------------ rutas largas

#[test]
fn arbol_mas_hondo_que_path_max_no_cuelga_ni_entra_en_panico() {
    let fx = Fx::new("hondo");
    let base = fx.dir("raiz");
    arbol_hondo(&base, 2300);
    assert!(largo_hoja(&base, 2300) > 4096);
    let mut s = FsService::new();
    let es = listar(&mut s, &base, true).unwrap();
    assert_eq!(es.len(), 1);
    // Buscar y medir recorren hasta donde la ruta cabe y se detienen sin error.
    let _ = buscar(&mut s, &base, "hoja");
    let _ = tam(&mut s, vec![base.clone()]);
    // Listar una ruta de más de PATH_MAX da un error normal.
    let mut larga = base.clone();
    for _ in 0..2300 {
        larga.push("d");
    }
    match listar(&mut s, &larga, true) {
        Err(_) => {}
        Ok(v) => panic!("no debería poder listar una ruta > PATH_MAX: {} entradas", v.len()),
    }
    s.shutdown();
}

// ------------------------------------------------------------------ vigilancia que desaparece

#[test]
fn watch_de_carpeta_que_no_existe_o_es_archivo_avisa_sin_panico() {
    let fx = Fx::new("watch-malo");
    let f = fx.join("archivo");
    std::fs::write(&f, b"x").unwrap();
    let mut s = FsService::new();
    let (sink, rx) = canal();
    s.handle(Command::Watch { loc: Location::local(fx.join("no-existe")) }, &sink);
    s.handle(Command::Watch { loc: Location::local(&f) }, &sink);
    s.handle(Command::Watch { loc: Location::local(fx.join("yo")) }, &sink);
    let _ = esperar(&rx, T, |e| matches!(e, Event::Notice { .. }));
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(s.watched_count(), 0);
    s.handle(Command::Unwatch { loc: Location::local(fx.join("no-existe")) }, &sink);
    s.shutdown();
}

#[test]
fn diff_con_nombre_invalido_llega_con_la_ruta_exacta() {
    let fx = Fx::new("watch-invalido");
    let mut s = FsService::new();
    let (sink, rx) = canal();
    s.handle(Command::Watch { loc: Location::local(fx.path()) }, &sink);
    let p = fx.join(os(b"malo\xff\nnombre"));
    std::fs::write(&p, b"x").unwrap();
    let ev = esperar(&rx, T, |e| matches!(e, Event::Changed { .. }));
    let Event::Changed { diff: Diff { added, .. }, .. } = ev else { unreachable!() };
    assert_eq!(added.len(), 1);
    assert_eq!(added[0].path, p);
    s.shutdown();
}
