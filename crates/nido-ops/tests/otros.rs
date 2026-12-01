//! Borrar, renombrar, crear, permisos, enlaces y datos soltados.

mod comun;

use comun::*;
use nido_core::command::{ConflictAnswer, JobSpec};
use nido_core::event::{Event, JobResult};
use nido_core::{Command, FsError};
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::sync::Arc;

#[test]
fn borrar_para_siempre_no_se_deshace() {
    let d = Tmp::disk("borrar");
    write(&d.join("a/b/c.txt"), b"c");
    write(&d.join("a/d.txt"), b"d");
    write(&d.join("suelto.txt"), b"s");
    std::os::unix::fs::symlink(d.join("suelto.txt"), d.join("a/enlace")).unwrap();
    let mut h = H::new();
    let job = h.send(JobSpec::Delete { paths: vec![d.join("a"), d.join("suelto.txt")] });
    assert_eq!(h.wait(job), JobResult::Done { created: vec![] });
    assert!(tree(d.path()).is_empty());
    assert!(!h.svc.undoable().contains(&job));
    assert_eq!(h.count(|e| matches!(e, Event::UndoPushed { .. })), 0);
}

#[test]
fn borrar_no_sigue_enlaces() {
    let d = Tmp::disk("borrar-enlace");
    write(&d.join("importante/x.txt"), b"x");
    fs::create_dir(d.join("basura")).unwrap();
    std::os::unix::fs::symlink(d.join("importante"), d.join("basura/enlace")).unwrap();
    let mut h = H::new();
    h.ok(JobSpec::Delete { paths: vec![d.join("basura")] });
    assert_eq!(tree(d.path()), ["importante", "importante/x.txt"]);
}

#[test]
fn renombrar_y_deshacer() {
    let d = Tmp::disk("renombrar");
    write(&d.join("viejo.txt"), b"x");
    let mut h = H::new();
    let (job, created) = h.ok(JobSpec::Rename { from: d.join("viejo.txt"), to: d.join("nuevo.txt") });
    assert_eq!(created, [d.join("nuevo.txt")]);
    let label = h
        .log
        .iter()
        .find_map(|e| match e {
            Event::UndoPushed { job: j, label } if *j == job => Some(label.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(label, "Deshacer: renombrar «nuevo.txt»");
    h.undo(job);
    assert_eq!(tree(d.path()), ["viejo.txt"]);
}

#[test]
fn renombrar_a_un_nombre_ocupado_pregunta() {
    let d = Tmp::disk("renombrar-ocupado");
    write(&d.join("a.txt"), b"a");
    write(&d.join("b.txt"), b"b");
    let mut h = H::new();
    let job = h.send(JobSpec::Rename { from: d.join("a.txt"), to: d.join("b.txt") });
    assert_eq!(h.wait_with(job, &mut |_| (ConflictAnswer::Skip, false)), JobResult::Done { created: vec![] });
    let job = h.send(JobSpec::Rename { from: d.join("a.txt"), to: d.join("b.txt") });
    let r = h.wait_with(job, &mut |_| (ConflictAnswer::Replace, false));
    assert_eq!(r, JobResult::Done { created: vec![d.join("b.txt")] });
    assert_eq!(fs::read(d.join("b.txt")).unwrap(), b"a");
    let job = h.send(JobSpec::Rename { from: d.join("b.txt"), to: d.join("mal/nombre") });
    assert!(matches!(h.wait(job), JobResult::Failed(FsError::NotFound(_))));
}

#[test]
fn renombrar_en_lote_con_ciclo() {
    let d = Tmp::disk("renombrar-lote");
    write(&d.join("a"), b"A");
    write(&d.join("b"), b"B");
    write(&d.join("c"), b"C");
    let mut h = H::new();
    let (job, _) = h.ok(JobSpec::RenameMany {
        pairs: vec![(d.join("a"), d.join("b")), (d.join("b"), d.join("a")), (d.join("c"), d.join("c2"))],
    });
    assert_eq!(fs::read(d.join("a")).unwrap(), b"B");
    assert_eq!(fs::read(d.join("b")).unwrap(), b"A");
    assert_eq!(fs::read(d.join("c2")).unwrap(), b"C");
    assert!(leftovers(d.path()).is_empty());
    // Deshacer un ciclo: cada uno vuelve a su nombre original.
    assert_eq!(h.undo(job), JobResult::Done { created: vec![d.join("c"), d.join("b"), d.join("a")] });
    assert_eq!(fs::read(d.join("a")).unwrap(), b"A");
    assert_eq!(fs::read(d.join("b")).unwrap(), b"B");
    assert_eq!(tree(d.path()), ["a", "b", "c"]);
}

#[test]
fn crear_carpeta_y_archivo_y_deshacer() {
    let d = Tmp::disk("crear");
    let tpl = d.join("plantilla.odt");
    write(&tpl, b"plantilla");
    fs::set_permissions(&tpl, fs::Permissions::from_mode(0o600)).unwrap();
    let mut h = H::new();
    let (mk, created) = h.ok(JobSpec::Mkdir { path: d.join("nueva") });
    assert_eq!(created, [d.join("nueva")]);
    let (t1, _) = h.ok(JobSpec::Touch { path: d.join("nueva/vacio.txt"), template: None });
    let (t2, _) = h.ok(JobSpec::Touch { path: d.join("nueva/doc.odt"), template: Some(tpl.clone()) });
    assert_eq!(fs::read(d.join("nueva/doc.odt")).unwrap(), b"plantilla");
    assert_eq!(fs::metadata(d.join("nueva/doc.odt")).unwrap().mode() & 0o777, 0o600);
    assert_eq!(fs::metadata(d.join("nueva/vacio.txt")).unwrap().len(), 0);
    // Crear algo que ya existe falla sin tocarlo.
    let id = h.send(JobSpec::Mkdir { path: d.join("nueva") });
    assert!(matches!(h.wait(id), JobResult::Failed(FsError::AlreadyExists(_))));
    let id = h.send(JobSpec::Touch { path: d.join("nueva/vacio.txt"), template: None });
    assert!(matches!(h.wait(id), JobResult::Failed(FsError::AlreadyExists(_))));
    let id = h.send(JobSpec::Mkdir { path: d.join("..") });
    assert!(matches!(h.wait(id), JobResult::Failed(FsError::InvalidName(_))));
    h.undo(t2);
    h.undo(t1);
    h.undo(mk);
    assert_eq!(tree(d.path()), ["plantilla.odt"]);
}

#[test]
fn permisos_recursivos_y_deshacer() {
    let d = Tmp::disk("chmod");
    write(&d.join("c/a.txt"), b"a");
    write(&d.join("c/sub/b.txt"), b"b");
    fs::set_permissions(d.join("c/a.txt"), fs::Permissions::from_mode(0o644)).unwrap();
    fs::set_permissions(d.join("c/sub/b.txt"), fs::Permissions::from_mode(0o600)).unwrap();
    let mode = |p: &str| fs::metadata(d.join(p)).unwrap().mode() & 0o7777;
    let before = (mode("c"), mode("c/sub"), mode("c/a.txt"), mode("c/sub/b.txt"));
    let mut h = H::new();
    let (job, _) = h.ok(JobSpec::Chmod { paths: vec![d.join("c")], mode: 0o750, recursive: true });
    assert_eq!(mode("c"), 0o750);
    assert_eq!(mode("c/sub"), 0o750);
    assert_eq!(mode("c/a.txt"), 0o750);
    let (job2, _) = h.ok(JobSpec::Chmod { paths: vec![d.join("c/a.txt")], mode: 0o604, recursive: false });
    assert_eq!(mode("c/a.txt"), 0o604);
    h.undo(job2);
    h.undo(job);
    assert_eq!((mode("c"), mode("c/sub"), mode("c/a.txt"), mode("c/sub/b.txt")), before);
}

#[test]
fn enlaces_simbolicos() {
    let d = Tmp::disk("enlazar");
    write(&d.join("datos/a.txt"), b"a");
    fs::create_dir(d.join("aqui")).unwrap();
    let mut h = H::new();
    let (job, created) = h.ok(JobSpec::Link { sources: vec![d.join("datos/a.txt")], dest: d.join("aqui") });
    assert_eq!(created, [d.join("aqui/a.txt")]);
    assert_eq!(fs::read_link(d.join("aqui/a.txt")).unwrap(), d.join("datos/a.txt"));
    // Enlazar en la misma carpeta crea "a (2).txt".
    let (_, created) = h.ok(JobSpec::Link { sources: vec![d.join("datos/a.txt")], dest: d.join("datos") });
    assert_eq!(created, [d.join("datos/a (2).txt")]);
    h.undo(job);
    assert!(tree(&d.join("aqui")).is_empty());
}

#[test]
fn datos_soltados() {
    let d = Tmp::disk("datos");
    let mut h = H::new();
    let bytes: Arc<[u8]> = data(3_000_000, 5).into();
    let (job, created) =
        h.ok(JobSpec::WriteData { bytes: bytes.clone(), name: "imagen.png".into(), dest: d.path().into() });
    assert_eq!(created, [d.join("imagen.png")]);
    assert_eq!(fs::read(d.join("imagen.png")).unwrap(), &bytes[..]);
    let id = h.send(JobSpec::WriteData { bytes: bytes.clone(), name: "imagen.png".into(), dest: d.path().into() });
    let r = h.wait_with(id, &mut |c| {
        assert!(c.src_entry.is_none());
        (ConflictAnswer::KeepBoth, false)
    });
    assert_eq!(r, JobResult::Done { created: vec![d.join("imagen (2).png")] });
    let id = h.send(JobSpec::WriteData { bytes, name: "../fuera.png".into(), dest: d.path().into() });
    assert!(matches!(h.wait(id), JobResult::Failed(FsError::InvalidName(_))));
    h.undo(job);
    assert_eq!(tree(d.path()), ["imagen (2).png"]);
}

#[test]
fn trabajos_de_papelera_no_son_suyos() {
    let mut h = H::new();
    let id = h.send(JobSpec::EmptyTrash);
    assert!(matches!(h.wait(id), JobResult::Failed(_)));
}

#[test]
fn cerrar_cancela_lo_que_quede() {
    let Some((disk, shm)) = two_fs("cerrar") else { return };
    write(&disk.join("x.bin"), &data(16 << 20, 4));
    let mut h =
        H::with(nido_ops::OpsConfig { chunk_pause: Some(std::time::Duration::from_millis(20)), ..Default::default() });
    let job = h.send(JobSpec::Copy { sources: vec![disk.join("x.bin")], dest: shm.path().into() });
    h.until(|e| matches!(e, Event::JobProgress(v) if v.id == job && v.done_bytes > 0));
    let t = std::time::Instant::now();
    nido_core::Service::shutdown(&mut h.svc);
    assert!(t.elapsed() < std::time::Duration::from_secs(2));
    assert_eq!(h.svc.active_jobs(), 0);
    assert_eq!(h.wait(job), JobResult::Cancelled);
    assert!(tree(shm.path()).is_empty());
    let _ = Command::CancelJob(job);
}

#[test]
fn ocultar_y_mostrar_con_punto_hidden() {
    let d = Tmp::disk("ocultar");
    write(&d.join("a.txt"), b"a");
    write(&d.join("fotos/x.jpg"), b"x");
    write(&d.join(".hidden"), b"ya-estaba\n");
    let mut h = H::new();
    h.ok(JobSpec::SetHidden { paths: vec![d.join("a.txt"), d.join("fotos"), d.join("a.txt")], hide: true });
    assert_eq!(fs::read_to_string(d.join(".hidden")).unwrap(), "ya-estaba\na.txt\nfotos\n");
    // Los que empiezan con punto no se anotan; volver a mostrar quita solo lo pedido.
    h.ok(JobSpec::SetHidden { paths: vec![d.join("fotos"), d.join(".hidden")], hide: false });
    assert_eq!(fs::read_to_string(d.join(".hidden")).unwrap(), "ya-estaba\na.txt\n");
    h.ok(JobSpec::SetHidden { paths: vec![d.join("a.txt")], hide: false });
    h.ok(JobSpec::SetHidden { paths: vec![d.join("ya-estaba")], hide: false });
    assert!(!d.join(".hidden").exists(), "vacío: se borra");
    assert!(d.join("a.txt").exists() && d.join("fotos/x.jpg").exists(), "no renombra ni borra nada");
}
