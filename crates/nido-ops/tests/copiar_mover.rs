//! Copiar y mover entre sistemas de archivos distintos (disco ↔ tmpfs), cancelar a mitad de un
//! archivo grande y deshacer.

mod comun;

use comun::*;
use nido_core::command::JobSpec;
use nido_core::event::{Event, JobResult};
use nido_core::{Command, FsError};
use nido_ops::OpsConfig;
use std::fs::{self, File, FileTimes};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

const MIB: usize = 1 << 20;

/// Un árbol de prueba con archivos de varios tamaños, permisos, fechas viejas y un enlace.
fn sample(root: &Path) -> SystemTime {
    let old = SystemTime::UNIX_EPOCH + Duration::new(1_000_000_000, 123_456_789);
    write(&root.join("vacio"), b"");
    write(&root.join("chico.txt"), b"hola nido");
    write(&root.join("sub/grande.bin"), &data(3 * MIB + 12_345, 1));
    write(&root.join("sub/hondo/x.sh"), b"#!/bin/sh\necho hi\n");
    fs::set_permissions(root.join("sub/hondo/x.sh"), fs::Permissions::from_mode(0o750)).unwrap();
    fs::set_permissions(root.join("chico.txt"), fs::Permissions::from_mode(0o640)).unwrap();
    std::os::unix::fs::symlink("../chico.txt", root.join("sub/enlace")).unwrap();
    for f in ["chico.txt", "sub/grande.bin", "sub/hondo/x.sh"] {
        File::options()
            .write(true)
            .open(root.join(f))
            .unwrap()
            .set_times(FileTimes::new().set_modified(old).set_accessed(old))
            .unwrap();
    }
    File::open(root.join("sub/hondo")).unwrap().set_times(FileTimes::new().set_modified(old)).unwrap();
    old
}

/// Compara contenido, permisos y fecha de modificación de dos árboles.
fn same_tree(a: &Path, b: &Path) {
    assert_eq!(tree(a), tree(b));
    for rel in tree(a) {
        let (pa, pb) = (a.join(&rel), b.join(&rel));
        let (ma, mb) = (fs::symlink_metadata(&pa).unwrap(), fs::symlink_metadata(&pb).unwrap());
        assert_eq!(ma.file_type(), mb.file_type(), "{rel}");
        if ma.file_type().is_symlink() {
            assert_eq!(fs::read_link(&pa).unwrap(), fs::read_link(&pb).unwrap(), "{rel}");
            continue;
        }
        assert_eq!(ma.mode() & 0o7777, mb.mode() & 0o7777, "permisos de {rel}");
        assert_eq!(ma.modified().unwrap(), mb.modified().unwrap(), "mtime de {rel}");
        if ma.is_file() {
            assert_eq!(fs::read(&pa).unwrap(), fs::read(&pb).unwrap(), "contenido de {rel}");
        }
    }
}

/// Todo lo que debe conservarse de un árbol: ruta, tipo, permisos, mtime y contenido.
type Snap = Vec<(String, u32, Option<SystemTime>, Vec<u8>)>;

fn snapshot(p: &Path) -> Snap {
    tree(p)
        .into_iter()
        .map(|rel| {
            let path = p.join(&rel);
            let m = fs::symlink_metadata(&path).unwrap();
            let (mtime, body) = if m.file_type().is_symlink() {
                (None, fs::read_link(&path).unwrap().into_os_string().into_encoded_bytes())
            } else if m.is_file() {
                (Some(m.modified().unwrap()), fs::read(&path).unwrap())
            } else {
                (Some(m.modified().unwrap()), Vec::new())
            };
            (rel, m.mode(), mtime, body)
        })
        .collect()
}

#[test]
fn copiar_entre_fs_conserva_todo() {
    let Some((disk, shm)) = two_fs("copiar") else { return };
    for (from, to) in [(&disk, &shm), (&shm, &disk)] {
        let src = from.join("arbol");
        fs::create_dir(&src).unwrap();
        sample(&src);
        let mut h = H::new();
        let t = Instant::now();
        let (job, created) = h.ok(JobSpec::Copy { sources: vec![src.clone()], dest: to.path().into() });
        let dt = t.elapsed();
        assert_eq!(created, [to.join("arbol")]);
        same_tree(&src, &to.join("arbol"));
        assert!(leftovers(to.path()).is_empty());
        // Progreso por bytes: el último JobProgress cuenta todo.
        let last = h
            .log
            .iter()
            .rev()
            .find_map(|e| match e {
                Event::JobProgress(v) if v.id == job => Some(v.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(last.total_bytes, Some(last.done_bytes));
        assert_eq!(last.done_bytes, (3 * MIB + 12_345 + 9 + 18) as u64);
        assert!(h.log.iter().any(|e| matches!(e, Event::UndoPushed { job: j, .. } if *j == job)));
        eprintln!("copia {} → {}: {:?}", from.path().display(), to.path().display(), dt);
        fs::remove_dir_all(to.join("arbol")).unwrap();
        fs::remove_dir_all(&src).unwrap();
    }
}

#[test]
fn mover_entre_fs_y_deshacer() {
    let Some((disk, shm)) = two_fs("mover") else { return };
    let src = shm.join("viaje");
    fs::create_dir(&src).unwrap();
    sample(&src);
    let before = snapshot(&src);

    let mut h = H::new();
    let (job, created) = h.ok(JobSpec::Move { sources: vec![src.clone()], dest: disk.path().into() });
    assert_eq!(created, [disk.join("viaje")]);
    assert!(!src.exists(), "el origen se borra después de copiar");
    assert_eq!(snapshot(&disk.join("viaje")), before);
    assert!(leftovers(disk.path()).is_empty());

    // Deshacer: vuelve a tmpfs, con los mismos datos, permisos y fechas.
    let r = h.undo(job);
    assert_eq!(r, JobResult::Done { created: vec![src.clone()] });
    assert!(!disk.join("viaje").exists());
    assert_eq!(snapshot(&src), before);
    assert!(h.log.iter().any(|e| matches!(e, Event::UndoDropped { job: j } if *j == job)));
    assert!(!h.svc.undoable().contains(&job));
}

#[test]
fn mover_en_el_mismo_fs_es_rename() {
    let d = Tmp::disk("rename");
    write(&d.join("a/archivo.bin"), &data(2 * MIB, 3));
    fs::create_dir(d.join("b")).unwrap();
    let ino = fs::metadata(d.join("a/archivo.bin")).unwrap().ino();
    let mut h = H::with(OpsConfig { chunk_pause: Some(Duration::from_secs(10)), ..Default::default() });
    // Con una pausa de 10 s por bloque, si copiara tardaría; rename(2) es instantáneo.
    let t = Instant::now();
    let (job, _) = h.ok(JobSpec::Move { sources: vec![d.join("a/archivo.bin")], dest: d.join("b") });
    assert!(t.elapsed() < Duration::from_secs(5));
    assert_eq!(fs::metadata(d.join("b/archivo.bin")).unwrap().ino(), ino, "mismo inodo: fue un rename");
    h.undo(job);
    assert_eq!(fs::metadata(d.join("a/archivo.bin")).unwrap().ino(), ino);
    assert!(!d.join("b/archivo.bin").exists());
}

#[test]
fn cancelar_a_mitad_de_un_archivo_grande() {
    let Some((disk, shm)) = two_fs("cancelar") else { return };
    let big = disk.join("grande.bin");
    write(&big, &data(64 * MIB, 7));
    write(&disk.join("otro.txt"), b"x");
    let cfg = OpsConfig { chunk_pause: Some(Duration::from_millis(10)), ..Default::default() };
    for kind in ["copiar", "mover"] {
        let mut h = H::with(cfg.clone());
        let sources = vec![disk.join("otro.txt"), big.clone()];
        let spec = match kind {
            "copiar" => JobSpec::Copy { sources, dest: shm.path().into() },
            _ => JobSpec::Move { sources, dest: shm.path().into() },
        };
        let job = h.send(spec);
        // Esperar a que vaya por la mitad del archivo grande.
        h.until(|e| matches!(e, Event::JobProgress(v) if v.id == job && v.done_bytes > 4 * MIB as u64));
        let t = Instant::now();
        h.cmd(Command::CancelJob(job));
        let r = h.wait(job);
        let latency = t.elapsed();
        assert_eq!(r, JobResult::Cancelled);
        eprintln!("{kind}: cancelado en {latency:?}");
        assert!(latency < Duration::from_secs(2));
        // Nada a medias: ni el temporal ni el archivo grande; el chico, que sí terminó, queda.
        assert!(leftovers(shm.path()).is_empty(), "restos: {:?}", leftovers(shm.path()));
        assert!(!shm.join("grande.bin").exists());
        assert_eq!(fs::metadata(&big).unwrap().len(), 64 * MIB as u64, "el origen sigue entero");
        if kind == "mover" {
            assert!(shm.join("otro.txt").exists());
            // Lo que sí se movió se puede deshacer.
            h.undo(job);
            assert!(disk.join("otro.txt").exists());
        }
        let _ = fs::remove_file(shm.join("otro.txt"));
    }
}

#[test]
fn cancelar_una_carpeta_deshace_lo_copiado_de_ella() {
    let Some((disk, shm)) = two_fs("cancelar-dir") else { return };
    let src = disk.join("carpeta");
    for i in 0..5 {
        write(&src.join(format!("f{i}.bin")), &data(2 * MIB, i));
    }
    let mut h = H::with(OpsConfig { chunk_pause: Some(Duration::from_millis(20)), ..Default::default() });
    let job = h.send(JobSpec::Move { sources: vec![src.clone()], dest: shm.path().into() });
    h.until(|e| matches!(e, Event::JobProgress(v) if v.id == job && v.done_bytes > 5 * MIB as u64));
    h.cmd(Command::CancelJob(job));
    assert_eq!(h.wait(job), JobResult::Cancelled);
    assert!(tree(shm.path()).is_empty(), "quedó: {:?}", tree(shm.path()));
    assert_eq!(tree(&src).len(), 5, "el origen sigue entero");
}

#[test]
fn deshacer_una_copia_borra_solo_lo_copiado() {
    let d = Tmp::disk("deshacer-copia");
    write(&d.join("o/a.txt"), b"a");
    write(&d.join("o/dir/b.txt"), b"b");
    write(&d.join("dest/ya-estaba.txt"), b"mio");
    let mut h = H::new();
    let (job, _) = h.ok(JobSpec::Copy { sources: vec![d.join("o/a.txt"), d.join("o/dir")], dest: d.join("dest") });
    assert_eq!(tree(&d.join("dest")), ["a.txt", "dir", "dir/b.txt", "ya-estaba.txt"]);
    // Algo nuevo dentro de lo copiado no se borra al deshacer.
    write(&d.join("dest/dir/nuevo.txt"), b"nuevo");
    let r = h.undo(job);
    assert!(matches!(r, JobResult::Failed(FsError::Other(ref m)) if m.contains("new files")), "{r:?}");
    assert_eq!(tree(&d.join("dest")), ["dir", "dir/nuevo.txt", "ya-estaba.txt"]);
    assert_eq!(tree(&d.join("o")), ["a.txt", "dir", "dir/b.txt"]);
}

#[test]
fn copiar_en_la_misma_carpeta_duplica() {
    let d = Tmp::disk("duplicar");
    write(&d.join("foto.jpg"), b"jpg");
    let mut h = H::new();
    let (_, created) = h.ok(JobSpec::Copy { sources: vec![d.join("foto.jpg")], dest: d.path().into() });
    assert_eq!(created, [d.join("foto (2).jpg")]);
    // Mover a donde ya está no hace nada.
    let (_, created) = h.ok(JobSpec::Move { sources: vec![d.join("foto.jpg")], dest: d.path().into() });
    assert!(created.is_empty());
    assert_eq!(tree(d.path()), ["foto (2).jpg", "foto.jpg"]);
}

#[test]
fn no_se_mete_una_carpeta_en_si_misma() {
    let d = Tmp::disk("en-si-misma");
    write(&d.join("a/b/c.txt"), b"c");
    let mut h = H::new();
    for spec in [
        JobSpec::Copy { sources: vec![d.join("a")], dest: d.join("a/b") },
        JobSpec::Move { sources: vec![d.join("a")], dest: d.join("a/b") },
        JobSpec::Rename { from: d.join("a"), to: d.join("a/b/a") },
    ] {
        let id = h.send(spec);
        assert_eq!(h.wait(id), JobResult::Failed(FsError::IntoItself));
    }
    assert_eq!(tree(d.path()), ["a", "a/b", "a/b/c.txt"]);
}

#[test]
fn errores_parciales_no_paran_el_trabajo() {
    let d = Tmp::disk("parcial");
    write(&d.join("bien.txt"), b"ok");
    fs::create_dir(d.join("dest")).unwrap();
    let mut h = H::new();
    let id = h.send(JobSpec::Copy { sources: vec![d.join("no-existe"), d.join("bien.txt")], dest: d.join("dest") });
    match h.wait(id) {
        JobResult::Partial { created, failed } => {
            assert_eq!(created, [d.join("dest/bien.txt")]);
            assert!(matches!(failed[0].1, FsError::NotFound(_)));
        }
        r => panic!("{r:?}"),
    }
    let id = h.send(JobSpec::Copy { sources: vec![d.join("bien.txt")], dest: d.join("no-hay") });
    assert!(matches!(h.wait(id), JobResult::Failed(FsError::NotFound(_))));
}

#[test]
fn progreso_limitado_a_unas_diez_veces_por_segundo() {
    let d = Tmp::disk("progreso");
    write(&d.join("x.bin"), &data(48 * MIB, 9));
    fs::create_dir(d.join("dest")).unwrap();
    let mut h = H::with(OpsConfig { chunk_pause: Some(Duration::from_millis(15)), ..Default::default() });
    let t = Instant::now();
    let (job, _) = h.ok(JobSpec::Copy { sources: vec![d.join("x.bin")], dest: d.join("dest") });
    let secs = t.elapsed().as_secs_f64();
    let n = h.count(|e| matches!(e, Event::JobProgress(v) if v.id == job));
    let rate = n as f64 / secs;
    eprintln!("{n} JobProgress en {secs:.2} s = {rate:.1}/s");
    // 48 bloques de 1 MiB, uno por cada 15 ms: sin límite serían ~48 eventos en 0,7 s. Con el
    // límite: uno cada 100 ms más los forzados (totales al empezar y el final).
    assert!(n as f64 <= secs * 10.0 + 3.0, "{n} eventos en {secs} s");
    assert!(n >= 3);
    let speeds: Vec<u64> = h
        .log
        .iter()
        .filter_map(|e| match e {
            Event::JobProgress(v) if v.id == job => v.speed,
            _ => None,
        })
        .collect();
    assert!(speeds.iter().any(|s| *s > 0), "calcula la velocidad");
}

#[test]
fn cola_por_disco() {
    let d = Tmp::disk("cola");
    write(&d.join("a.bin"), &data(4 * MIB, 1));
    write(&d.join("b.bin"), &data(4 * MIB, 2));
    fs::create_dir(d.join("dest")).unwrap();
    let mut h =
        H::with(OpsConfig { max_per_device: 1, chunk_pause: Some(Duration::from_millis(20)), ..Default::default() });
    let a = h.send(JobSpec::Copy { sources: vec![d.join("a.bin")], dest: d.join("dest") });
    let b = h.send(JobSpec::Copy { sources: vec![d.join("b.bin")], dest: d.join("dest") });
    h.wait(a);
    h.wait(b);
    // Con uno por disco, los dos no se pisan: el segundo empieza a copiar después de que
    // termina el primero.
    let pos = |pred: &dyn Fn(&Event) -> bool| h.log.iter().position(pred).unwrap();
    let start = |j| pos(&move |e: &Event| matches!(e, Event::JobProgress(v) if v.id == j && v.done_bytes > 0));
    let done = |j| pos(&move |e: &Event| matches!(e, Event::JobDone { job, .. } if *job == j));
    let (first, second) = if start(a) < start(b) { (a, b) } else { (b, a) };
    assert!(start(second) > done(first), "el segundo esperó su turno");
    assert_eq!(h.svc.active_jobs(), 0);
}

#[test]
fn cancelar_en_cola_no_empieza() {
    let d = Tmp::disk("cola-cancelar");
    write(&d.join("a.bin"), &data(4 * MIB, 1));
    fs::create_dir(d.join("dest")).unwrap();
    let mut h =
        H::with(OpsConfig { max_per_device: 1, chunk_pause: Some(Duration::from_millis(20)), ..Default::default() });
    let a = h.send(JobSpec::Copy { sources: vec![d.join("a.bin")], dest: d.join("dest") });
    let b = h.send(JobSpec::Mkdir { path: d.join("dest/nueva") });
    h.cmd(Command::CancelJob(b));
    assert_eq!(h.wait(b), JobResult::Cancelled);
    assert!(!d.join("dest/nueva").exists());
    assert!(matches!(h.wait(a), JobResult::Done { .. }));
}

/// Medición (no corre por defecto): `cargo test -p nido-ops --release --test copiar_mover -- --ignored --nocapture`.
#[test]
#[ignore]
fn medir_rendimiento() {
    let Some((disk, shm)) = two_fs("medir") else { return };
    let size = 512 * MIB;
    write(&disk.join("grande.bin"), &data(size, 11));
    let mut h = H::new();
    let back = disk.join("vuelta");
    fs::create_dir(&back).unwrap();
    for (name, from, to) in [("disco → tmpfs", disk.path(), shm.path()), ("tmpfs → disco", shm.path(), back.as_path())]
    {
        // Que la escritura diferida de lo anterior no frene esta medición.
        let _ = std::process::Command::new("sync").status();
        let t = Instant::now();
        let (job, _) = h.ok(JobSpec::Copy { sources: vec![from.join("grande.bin")], dest: to.into() });
        let secs = t.elapsed().as_secs_f64();
        let n = h.count(|e| matches!(e, Event::JobProgress(v) if v.id == job));
        eprintln!(
            "{name}: {} MiB en {secs:.3} s = {:.0} MiB/s, {n} JobProgress",
            size / MIB,
            (size / MIB) as f64 / secs
        );
    }
    let _ = fs::remove_file(shm.join("grande.bin"));
    // Mover en el mismo FS (rename) un árbol de 2000 archivos.
    for i in 0..2000 {
        write(&disk.join(format!("arbol/{}/{i}.txt", i % 20)), b"x");
    }
    fs::create_dir(disk.join("otro")).unwrap();
    let t = Instant::now();
    h.ok(JobSpec::Move { sources: vec![disk.join("arbol")], dest: disk.join("otro") });
    eprintln!("mover 2000 archivos en el mismo FS: {:?}", t.elapsed());
    let t = Instant::now();
    h.ok(JobSpec::Copy { sources: vec![disk.join("otro/arbol")], dest: shm.path().into() });
    eprintln!("copiar 2000 archivos chicos disco → tmpfs: {:?}", t.elapsed());
}

/// Mover entre discos reemplazando algo de otro tipo cuando el origen no se puede borrar
/// entero (una subcarpeta 0500): la copia en el destino no se borra, nada queda sin ejemplar y
/// lo reemplazado queda a la vista, no escondido en un `.nido-part`.
#[test]
fn mover_entre_fs_con_origen_que_no_se_borra_entero() {
    let Some((disk, shm)) = two_fs("mover-medias") else { return };
    let src = shm.join("carpeta");
    write(&src.join("a.txt"), b"a");
    write(&src.join("b.txt"), b"b");
    write(&src.join("bloqueada/secreto"), b"s");
    fs::set_permissions(src.join("bloqueada"), fs::Permissions::from_mode(0o500)).unwrap();
    if fs::File::create(src.join("bloqueada/prueba")).is_ok() {
        // Con permisos de administrador el 0500 no impide nada: no hay escenario.
        eprintln!("aviso: la carpeta 0500 se puede escribir (¿root?); se salta");
        fs::set_permissions(src.join("bloqueada"), fs::Permissions::from_mode(0o700)).unwrap();
        return;
    }
    // En el destino, con el mismo nombre, un archivo (otro tipo): Reemplazar lo aparta.
    write(&disk.join("carpeta"), b"viejo");

    let mut h = H::new();
    let job = h.send(JobSpec::Move { sources: vec![src.clone()], dest: disk.path().into() });
    let r = h.wait_with(job, &mut |_| (nido_core::command::ConflictAnswer::Replace, false));
    fs::set_permissions(src.join("bloqueada"), fs::Permissions::from_mode(0o700)).unwrap();
    assert!(!matches!(r, JobResult::Done { .. }), "no salió entero: {r:?}");

    // Cada archivo del origen sigue en algún lado con su contenido.
    for (rel, bytes) in [("a.txt", b"a"), ("b.txt", b"b"), ("bloqueada/secreto", b"s")] {
        let en_origen = fs::read(src.join(rel)).ok();
        let en_destino = fs::read(disk.join("carpeta").join(rel)).ok();
        assert!(
            en_origen.as_deref() == Some(bytes) || en_destino.as_deref() == Some(bytes),
            "{rel} se perdió (origen {en_origen:?}, destino {en_destino:?})"
        );
    }
    // Lo reemplazado no se pierde ni queda escondido.
    assert!(leftovers(disk.path()).is_empty(), "restos: {:?}", leftovers(disk.path()));
    let viejo = fs::read_dir(disk.path())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name() != "carpeta")
        .find_map(|e| fs::read(e.path()).ok());
    assert_eq!(viejo.as_deref(), Some(&b"viejo"[..]), "el archivo reemplazado sigue a la vista");
}
