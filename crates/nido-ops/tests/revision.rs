//! Regresiones encontradas en la revisión de W1-2.

mod comun;

use comun::*;
use nido_core::command::{ConflictAnswer, JobSpec};
use nido_core::event::JobResult;
use std::fs;
use std::os::unix::fs::PermissionsExt;

/// Un elemento de un lote con ciclo que se salta en un conflicto no puede quedar escondido en
/// su temporal `.nido-part`.
#[test]
fn lote_con_ciclo_y_saltar_no_esconde_archivos() {
    let d = Tmp::disk("lote-saltar");
    write(&d.join("a"), b"A");
    write(&d.join("b"), b"B");
    write(&d.join("c"), b"C");
    let mut h = H::new();
    // a→b y b→a forman un ciclo; c→a choca con lo que llega a «a» y se salta.
    let job = h.send(JobSpec::RenameMany {
        pairs: vec![(d.join("a"), d.join("b")), (d.join("b"), d.join("a")), (d.join("c"), d.join("a"))],
    });
    let _ = h.wait_with(job, &mut |_| (ConflictAnswer::Skip, false));
    assert!(leftovers(d.path()).is_empty(), "restos: {:?}", leftovers(d.path()));
    assert_eq!(fs::read(d.join("c")).unwrap(), b"C", "lo saltado vuelve a su nombre");
    assert_eq!(fs::read(d.join("a")).unwrap(), b"B");
    assert_eq!(fs::read(d.join("b")).unwrap(), b"A");
}

/// Deshacer la copia de una carpeta de solo lectura debe poder borrar lo copiado.
#[test]
fn deshacer_copia_de_carpeta_de_solo_lectura() {
    let d = Tmp::disk("deshacer-ro");
    write(&d.join("o/ro/x.txt"), b"x");
    fs::set_permissions(d.join("o/ro"), fs::Permissions::from_mode(0o555)).unwrap();
    fs::create_dir(d.join("dest")).unwrap();
    let mut h = H::new();
    let (job, _) = h.ok(JobSpec::Copy { sources: vec![d.join("o/ro")], dest: d.join("dest") });
    let r = h.undo(job);
    assert_eq!(r, JobResult::Done { created: vec![] });
    assert!(tree(&d.join("dest")).is_empty(), "quedó: {:?}", tree(&d.join("dest")));
}
