//! Conflictos: reemplazar, saltar, renombrar, quedarse con los dos, fusionar, cancelar y
//! "aplicar a todos".

mod comun;

use comun::*;
use nido_core::command::{ConflictAnswer, JobSpec};
use nido_core::event::{Event, JobResult};
use std::fs;

/// `src/{a,b,c}.txt` con "nuevo-X" y `dest/{a,b,c}.txt` con "viejo-X".
fn setup(tag: &str) -> Tmp {
    let d = Tmp::disk(tag);
    for n in ["a", "b", "c"] {
        write(&d.join(format!("src/{n}.txt")), format!("nuevo-{n}").as_bytes());
        write(&d.join(format!("dest/{n}.txt")), format!("viejo-{n}").as_bytes());
    }
    d
}

fn sources(d: &Tmp) -> Vec<std::path::PathBuf> {
    ["a", "b", "c"].iter().map(|n| d.join(format!("src/{n}.txt"))).collect()
}

fn read(d: &Tmp, rel: &str) -> String {
    fs::read_to_string(d.join(rel)).unwrap()
}

fn conflicts(h: &H) -> usize {
    h.count(|e| matches!(e, Event::JobConflict { .. }))
}

#[test]
fn reemplazar_saltar_renombrar_y_los_dos() {
    let d = setup("conflictos-uno-a-uno");
    let mut h = H::new();
    let job = h.send(JobSpec::Copy { sources: sources(&d), dest: d.join("dest") });
    let mut seen = Vec::new();
    let r = h.wait_with(job, &mut |c| {
        assert!(!c.both_dirs);
        assert_eq!(c.dst_entry.as_ref().unwrap().size, Some(7));
        assert_eq!(c.src_entry.as_ref().unwrap().size, Some(7));
        let name = c.dst.file_name().unwrap().to_string_lossy().into_owned();
        seen.push(name.clone());
        let a = match name.as_str() {
            "a.txt" => ConflictAnswer::Replace,
            "b.txt" => ConflictAnswer::Skip,
            "c.txt" => ConflictAnswer::RenameTo("c-copia.txt".into()),
            other => panic!("{other}"),
        };
        (a, false)
    });
    assert_eq!(seen, ["a.txt", "b.txt", "c.txt"]);
    assert_eq!(r, JobResult::Done { created: vec![d.join("dest/a.txt"), d.join("dest/c-copia.txt")] });
    assert_eq!(read(&d, "dest/a.txt"), "nuevo-a");
    assert_eq!(read(&d, "dest/b.txt"), "viejo-b");
    assert_eq!(read(&d, "dest/c.txt"), "viejo-c");
    assert_eq!(read(&d, "dest/c-copia.txt"), "nuevo-c");
    assert!(leftovers(d.path()).is_empty());

    // Quedarse con los dos.
    let job = h.send(JobSpec::Copy { sources: vec![d.join("src/b.txt")], dest: d.join("dest") });
    let r = h.wait_with(job, &mut |_| (ConflictAnswer::KeepBoth, false));
    assert_eq!(r, JobResult::Done { created: vec![d.join("dest/b (2).txt")] });
    assert_eq!(read(&d, "dest/b (2).txt"), "nuevo-b");
}

#[test]
fn renombrar_a_un_nombre_que_tambien_existe_vuelve_a_preguntar() {
    let d = setup("conflictos-renombrar");
    let mut h = H::new();
    let job = h.send(JobSpec::Copy { sources: vec![d.join("src/a.txt")], dest: d.join("dest") });
    let mut n = 0;
    let r = h.wait_with(job, &mut |c| {
        n += 1;
        match n {
            1 => (ConflictAnswer::RenameTo("b.txt".into()), false),
            2 => {
                assert_eq!(c.dst, d.join("dest/b.txt"));
                (ConflictAnswer::RenameTo("nuevo.txt".into()), false)
            }
            _ => panic!("demasiadas preguntas"),
        }
    });
    assert_eq!(r, JobResult::Done { created: vec![d.join("dest/nuevo.txt")] });
    assert_eq!(read(&d, "dest/b.txt"), "viejo-b");
}

#[test]
fn saltar_todos() {
    let d = setup("conflictos-saltar-todos");
    let mut h = H::new();
    let job = h.send(JobSpec::Copy { sources: sources(&d), dest: d.join("dest") });
    let r = h.wait_with(job, &mut |_| (ConflictAnswer::Skip, true));
    assert_eq!(r, JobResult::Done { created: vec![] });
    assert_eq!(conflicts(&h), 1, "aplicar a todos: una sola pregunta");
    for n in ["a", "b", "c"] {
        assert_eq!(read(&d, &format!("dest/{n}.txt")), format!("viejo-{n}"));
    }
}

#[test]
fn reemplazar_todos_al_mover() {
    let d = setup("conflictos-reemplazar-todos");
    let mut h = H::new();
    let job = h.send(JobSpec::Move { sources: sources(&d), dest: d.join("dest") });
    let r = h.wait_with(job, &mut |_| (ConflictAnswer::Replace, true));
    assert!(matches!(r, JobResult::Done { ref created } if created.len() == 3), "{r:?}");
    assert_eq!(conflicts(&h), 1);
    for n in ["a", "b", "c"] {
        assert_eq!(read(&d, &format!("dest/{n}.txt")), format!("nuevo-{n}"));
    }
    assert!(tree(&d.join("src")).is_empty());
}

#[test]
fn renombrar_con_aplicar_a_todos_se_queda_con_los_dos() {
    let d = setup("conflictos-renombrar-todos");
    let mut h = H::new();
    let job = h.send(JobSpec::Copy { sources: sources(&d), dest: d.join("dest") });
    let r = h.wait_with(job, &mut |_| (ConflictAnswer::RenameTo("primero.txt".into()), true));
    let JobResult::Done { created } = r else { panic!("{r:?}") };
    assert_eq!(created, [d.join("dest/primero.txt"), d.join("dest/b (2).txt"), d.join("dest/c (2).txt")]);
    assert_eq!(conflicts(&h), 1);
}

#[test]
fn fusionar_carpetas_y_conflictos_de_adentro() {
    let d = Tmp::disk("conflictos-fusionar");
    write(&d.join("src/fotos/1.jpg"), b"nuevo-1");
    write(&d.join("src/fotos/2.jpg"), b"nuevo-2");
    write(&d.join("src/fotos/sub/3.jpg"), b"nuevo-3");
    write(&d.join("dest/fotos/1.jpg"), b"viejo-1");
    write(&d.join("dest/fotos/mio.jpg"), b"mio");
    let mut h = H::new();
    let job = h.send(JobSpec::Copy { sources: vec![d.join("src/fotos")], dest: d.join("dest") });
    let mut asked = Vec::new();
    let r = h.wait_with(job, &mut |c| {
        asked.push((c.dst.strip_prefix(d.path()).unwrap().to_path_buf(), c.both_dirs));
        if c.both_dirs { (ConflictAnswer::Merge, false) } else { (ConflictAnswer::Replace, false) }
    });
    assert_eq!(asked, [("dest/fotos".into(), true), ("dest/fotos/1.jpg".into(), false)]);
    assert!(matches!(r, JobResult::Done { .. }));
    assert_eq!(tree(&d.join("dest/fotos")), ["1.jpg", "2.jpg", "mio.jpg", "sub", "sub/3.jpg"]);
    assert_eq!(read(&d, "dest/fotos/1.jpg"), "nuevo-1");
    assert_eq!(read(&d, "dest/fotos/mio.jpg"), "mio");

    // Deshacer la fusión borra lo que se agregó, pero no lo que ya estaba ni lo reemplazado.
    h.undo(job);
    assert_eq!(tree(&d.join("dest/fotos")), ["1.jpg", "mio.jpg"]);
}

#[test]
fn mover_fusionando_y_deshacer() {
    let d = Tmp::disk("conflictos-mover-fusionar");
    write(&d.join("src/musica/a.mp3"), b"a");
    write(&d.join("src/musica/b.mp3"), b"b");
    write(&d.join("dest/musica/c.mp3"), b"c");
    let mut h = H::new();
    let job = h.send(JobSpec::Move { sources: vec![d.join("src/musica")], dest: d.join("dest") });
    // "Reemplazar" entre dos carpetas = fusionar (nunca se borra la carpeta de destino).
    let r = h.wait_with(job, &mut |_| (ConflictAnswer::Replace, false));
    assert!(matches!(r, JobResult::Done { .. }));
    assert_eq!(tree(&d.join("dest/musica")), ["a.mp3", "b.mp3", "c.mp3"]);
    assert!(!d.join("src/musica").exists());
    h.undo(job);
    assert_eq!(tree(&d.join("src/musica")), ["a.mp3", "b.mp3"]);
    assert_eq!(tree(&d.join("dest/musica")), ["c.mp3"]);
}

#[test]
fn cancelar_desde_el_dialogo() {
    let d = setup("conflictos-cancelar");
    let mut h = H::new();
    let job = h.send(JobSpec::Copy { sources: sources(&d), dest: d.join("dest") });
    let r = h.wait_with(job, &mut |_| (ConflictAnswer::Cancel, false));
    assert_eq!(r, JobResult::Cancelled);
    for n in ["a", "b", "c"] {
        assert_eq!(read(&d, &format!("dest/{n}.txt")), format!("viejo-{n}"));
    }
}

#[test]
fn cancelar_mientras_espera_respuesta() {
    let d = setup("conflictos-cancelar-esperando");
    let mut h = H::new();
    let job = h.send(JobSpec::Copy { sources: sources(&d), dest: d.join("dest") });
    h.until(|e| matches!(e, Event::JobConflict { .. }));
    h.cmd(nido_core::Command::CancelJob(job));
    assert_eq!(h.wait(job), JobResult::Cancelled);
}

#[test]
fn reemplazar_un_archivo_por_una_carpeta() {
    let d = Tmp::disk("conflictos-tipos");
    write(&d.join("src/cosa/dentro.txt"), b"x");
    write(&d.join("dest/cosa"), b"era un archivo");
    let mut h = H::new();
    let job = h.send(JobSpec::Copy { sources: vec![d.join("src/cosa")], dest: d.join("dest") });
    let mut n = 0;
    let r = h.wait_with(job, &mut |c| {
        assert!(!c.both_dirs);
        n += 1;
        if n == 1 { (ConflictAnswer::Merge, false) } else { (ConflictAnswer::Replace, false) }
    });
    assert_eq!(n, 2, "Merge sin dos carpetas vuelve a preguntar");
    assert!(matches!(r, JobResult::Done { .. }));
    assert_eq!(tree(&d.join("dest")), ["cosa", "cosa/dentro.txt"]);
}

/// Mover un archivo sobre una carpeta del mismo nombre con «Reemplazar»: la carpeta se aparta y
/// recién se borra cuando el archivo ya está en su lugar; no queda ningún temporal escondido.
#[test]
fn reemplazar_carpeta_por_archivo_al_mover() {
    let d = Tmp::disk("conflictos-otro-tipo");
    write(&d.join("src/x"), b"archivo");
    write(&d.join("dest/x/dentro.txt"), b"viejo");
    let mut h = H::new();
    let job = h.send(JobSpec::Move { sources: vec![d.join("src/x")], dest: d.join("dest") });
    let r = h.wait_with(job, &mut |_| (ConflictAnswer::Replace, false));
    assert!(matches!(r, JobResult::Done { .. }), "{r:?}");
    assert_eq!(read(&d, "dest/x"), "archivo");
    assert!(leftovers(&d.join("dest")).is_empty(), "{:?}", leftovers(&d.join("dest")));
    assert!(tree(&d.join("src")).is_empty());
}
