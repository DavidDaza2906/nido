//! Red team (operaciones): deshacer con identidad, rescate que solo quita lo propio, temporales
//! que no se pueden adivinar ni cambiar, atributos extendidos y ACL, archivos dispersos,
//! reemplazar algo especial, restos `.nido-part` huérfanos, `.hidden` y la raíz de extracción.

mod comun;

use comun::*;
use nido_core::command::{ConflictAnswer, JobSpec};
use nido_core::event::JobResult;
use nido_ops::OpsConfig;
use std::fs;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime};

fn which(prog: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(prog)).find(|p| p.is_file())
}

fn falló(r: &JobResult) -> bool {
    !matches!(r, JobResult::Done { .. })
}

// ------------------------------------------------------------------ 5.1 deshacer con identidad

#[test]
fn deshacer_crear_no_borra_lo_que_otro_puso_con_ese_nombre() {
    let d = Tmp::disk("deshacer-identidad");
    let p = d.join("nota.txt");
    let mut h = H::new();
    let (job, _) = h.ok(JobSpec::Touch { path: p.clone(), template: None });
    // Otro programa cambia el archivo vacío por otro con el mismo nombre.
    fs::remove_file(&p).unwrap();
    fs::write(&p, "DOCUMENTO VALIOSO sin otra copia").unwrap();
    let r = h.undo(job);
    assert!(falló(&r), "{r:?}");
    assert_eq!(fs::read_to_string(&p).unwrap(), "DOCUMENTO VALIOSO sin otra copia");
}

#[test]
fn deshacer_crear_no_borra_lo_editado_despues() {
    let d = Tmp::disk("deshacer-editado");
    let p = d.join("nota.txt");
    let mut h = H::new();
    let (job, _) = h.ok(JobSpec::Touch { path: p.clone(), template: None });
    fs::write(&p, "lo que escribió el usuario").unwrap();
    let r = h.undo(job);
    assert!(falló(&r), "{r:?}");
    assert_eq!(fs::read_to_string(&p).unwrap(), "lo que escribió el usuario");
}

#[test]
fn deshacer_mover_no_mueve_otra_cosa_con_el_nombre() {
    let d = Tmp::disk("deshacer-mover");
    write(&d.join("a/mio.txt"), b"mio");
    let mut h = H::new();
    let (job, _) = h.ok(JobSpec::Rename { from: d.join("a"), to: d.join("b") });
    // La carpeta movida se va a otro lado y en su nombre aparece otra, ajena.
    fs::rename(d.join("b"), d.join("guardada")).unwrap();
    write(&d.join("b/ajeno.txt"), b"ajeno");
    let r = h.undo(job);
    assert!(falló(&r), "{r:?}");
    assert!(d.join("b/ajeno.txt").exists() && !d.join("a").exists(), "{:?}", tree(d.path()));
}

#[test]
fn deshacer_sin_cambios_sigue_funcionando() {
    let d = Tmp::disk("deshacer-normal");
    write(&d.join("src/x.txt"), b"x");
    fs::create_dir(d.join("dst")).unwrap();
    let mut h = H::new();
    let (job, _) = h.ok(JobSpec::Copy { sources: vec![d.join("src")], dest: d.join("dst") });
    assert!(matches!(h.undo(job), JobResult::Done { .. }));
    assert!(!d.join("dst/src").exists());
}

// ------------------------------------------------------------------ 5.2 rescate

/// Mover entre discos reemplazando un archivo por una carpeta que no se puede copiar entera:
/// mientras se copia, otro proceso deja `legit.txt` en el destino. El rescate deshace solo lo
/// que creó el trabajo; lo del otro proceso se queda.
#[test]
fn rescate_no_borra_lo_que_otro_proceso_creo_en_el_destino() {
    let Some((disk, shm)) = two_fs("rescate") else { return };
    let src = shm.join("carpeta");
    write(&src.join("grande.bin"), &data(8 << 20, 3));
    write(&src.join("cerrado.txt"), b"no se lee");
    fs::set_permissions(src.join("cerrado.txt"), fs::Permissions::from_mode(0o000)).unwrap();
    if fs::File::open(src.join("cerrado.txt")).is_ok() {
        eprintln!("aviso: se puede leer un 000 (¿root?); se salta");
        return;
    }
    write(&disk.join("carpeta"), b"viejo");
    let dst = disk.join("carpeta");
    let otro = {
        let dst = dst.clone();
        std::thread::spawn(move || {
            let limit = Instant::now() + Duration::from_secs(30);
            while Instant::now() < limit {
                if fs::symlink_metadata(&dst).is_ok_and(|m| m.is_dir()) {
                    let _ = fs::write(dst.join("legit.txt"), "de otro proceso");
                    return;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        })
    };
    let mut h = H::with(OpsConfig { chunk_pause: Some(Duration::from_millis(100)), ..Default::default() });
    let job = h.send(JobSpec::Move { sources: vec![src.clone()], dest: disk.path().into() });
    let r = h.wait_with(job, &mut |_| (ConflictAnswer::Replace, false));
    otro.join().unwrap();
    fs::set_permissions(src.join("cerrado.txt"), fs::Permissions::from_mode(0o600)).unwrap();
    assert!(falló(&r), "{r:?}");
    assert_eq!(fs::read_to_string(dst.join("legit.txt")).unwrap(), "de otro proceso");
    assert!(!dst.join("grande.bin").exists(), "lo copiado por el trabajo se quitó");
    assert_eq!(fs::read(src.join("grande.bin")).unwrap().len(), 8 << 20, "el origen sigue entero");
    // Lo reemplazado no se pierde: está a la vista con otro nombre.
    let viejo = fs::read_dir(disk.path())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name() != "carpeta")
        .find_map(|e| fs::read(e.path()).ok());
    assert_eq!(viejo.as_deref(), Some(&b"viejo"[..]));
}

// ------------------------------------------------------------------ 5.3 temporales

/// Mientras se copia, otro cambia el temporal por un enlace a una víctima: no queda un enlace en
/// el destino ni se informa `Done`.
#[test]
fn cambiar_el_temporal_por_un_enlace_no_deja_el_enlace_en_el_destino() {
    let d = Tmp::disk("temporal-enlace");
    write(&d.join("src/foto.iso"), &data(6 << 20, 4));
    write(&d.join("victima"), b"secreto de la victima");
    fs::create_dir(d.join("dst")).unwrap();
    let dst = d.join("dst");
    let victima = d.join("victima");
    let atacante = std::thread::spawn(move || {
        let limit = Instant::now() + Duration::from_secs(30);
        while Instant::now() < limit {
            for e in fs::read_dir(&dst).into_iter().flatten().flatten() {
                if e.file_name().to_string_lossy().ends_with(".nido-part") {
                    let p = e.path();
                    if fs::remove_file(&p).is_ok() && symlink(&victima, &p).is_ok() {
                        return true;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        false
    });
    let mut h = H::with(OpsConfig { chunk_pause: Some(Duration::from_millis(50)), ..Default::default() });
    let job = h.send(JobSpec::Copy { sources: vec![d.join("src/foto.iso")], dest: d.join("dst") });
    let r = h.wait(job);
    assert!(atacante.join().unwrap(), "el atacante no llegó a cambiar el temporal");
    assert!(falló(&r), "{r:?}");
    let out = d.join("dst/foto.iso");
    assert!(fs::symlink_metadata(&out).map(|m| !m.file_type().is_symlink()).unwrap_or(true), "quedó un enlace");
    assert_eq!(fs::read_to_string(d.join("victima")).unwrap(), "secreto de la victima");
}

/// Un temporal ya ocupado con el nombre de siempre (el formato viejo, predecible) no bloquea.
#[test]
fn temporales_preparados_no_bloquean_la_copia() {
    let d = Tmp::disk("temporal-ocupado");
    write(&d.join("src/a.txt"), b"hola");
    fs::create_dir(d.join("dst")).unwrap();
    for id in 0..64u64 {
        for n in 1..4 {
            let _ = fs::write(d.join(format!("dst/.a.txt.{id:x}-{n}.nido-part")), "trampa");
        }
    }
    let mut h = H::new();
    h.ok(JobSpec::Copy { sources: vec![d.join("src/a.txt")], dest: d.join("dst") });
    assert_eq!(fs::read(d.join("dst/a.txt")).unwrap(), b"hola");
}

// ------------------------------------------------------------------ 5.9 xattrs, ACL y setgid

#[test]
fn copiar_conserva_acl_y_atributos() {
    let d = Tmp::disk("acl");
    let f = d.join("src/privado.txt");
    write(&f, b"solo para algunos");
    fs::set_permissions(&f, fs::Permissions::from_mode(0o644)).unwrap();
    let acl = which("setfacl").is_some()
        && Command::new("setfacl").args(["-m", "u:nobody:---"]).arg(&f).status().is_ok_and(|s| s.success());
    let attr = which("setfattr").is_some()
        && Command::new("setfattr").args(["-n", "user.nido", "-v", "dato"]).arg(&f).status().is_ok_and(|s| s.success());
    if !acl && !attr {
        eprintln!("aviso: sin setfacl/setfattr o el FS no los admite; se salta");
        return;
    }
    fs::create_dir(d.join("dst")).unwrap();
    let mut h = H::new();
    h.ok(JobSpec::Copy { sources: vec![d.join("src")], dest: d.join("dst") });
    let out = d.join("dst/src/privado.txt");
    if acl {
        let o = Command::new("getfacl").arg("-c").arg(&out).output().unwrap();
        let txt = String::from_utf8_lossy(&o.stdout);
        assert!(txt.contains("user:nobody:---"), "la ACL se perdió:\n{txt}");
    }
    if attr {
        let o = Command::new("getfattr").args(["-n", "user.nido", "--only-values"]).arg(&out).output().unwrap();
        assert_eq!(o.stdout, b"dato");
    }
}

#[test]
fn copiar_conserva_setgid_con_el_mismo_grupo() {
    let d = Tmp::disk("setgid");
    let f = d.join("src/prog");
    write(&f, b"#!/bin/sh\n");
    fs::set_permissions(&f, fs::Permissions::from_mode(0o2755)).unwrap();
    let sm = fs::metadata(&f).unwrap();
    if sm.mode() & 0o2000 == 0 {
        eprintln!("aviso: no se pudo poner setgid; se salta");
        return;
    }
    fs::create_dir(d.join("dst")).unwrap();
    let mut h = H::new();
    h.ok(JobSpec::Copy { sources: vec![f.clone()], dest: d.join("dst") });
    let om = fs::metadata(d.join("dst/prog")).unwrap();
    if om.gid() == sm.gid() {
        assert_eq!(om.mode() & 0o7777, 0o2755);
    } else {
        assert_eq!(om.mode() & 0o2000, 0, "con otro grupo, setgid no");
    }
}

// ------------------------------------------------------------------ 5.10 dispersos

fn disperso(p: &Path) {
    use std::io::{Seek, SeekFrom, Write};
    let mut f = fs::File::create(p).unwrap();
    f.set_len(64 << 20).unwrap();
    f.seek(SeekFrom::Start(32 << 20)).unwrap();
    f.write_all(b"en medio del hueco").unwrap();
}

fn comprobar_disperso(src: &Path, out: &Path) {
    let om = fs::metadata(out).unwrap();
    assert_eq!(om.len(), 64 << 20);
    assert!(om.blocks() * 512 < 4 << 20, "se llenaron los huecos: {} bloques", om.blocks());
    assert!(fs::read(src).unwrap() == fs::read(out).unwrap(), "el contenido cambió");
}

#[test]
fn copiar_un_disperso_conserva_los_huecos() {
    let d = Tmp::disk("disperso");
    disperso(&d.join("hueco.img"));
    if fs::metadata(d.join("hueco.img")).unwrap().blocks() * 512 >= 4 << 20 {
        eprintln!("aviso: el FS no hace archivos dispersos; se salta");
        return;
    }
    fs::create_dir(d.join("dst")).unwrap();
    let mut h = H::new();
    h.ok(JobSpec::Copy { sources: vec![d.join("hueco.img")], dest: d.join("dst") });
    comprobar_disperso(&d.join("hueco.img"), &d.join("dst/hueco.img"));

    if let Some((disk, shm)) = two_fs("disperso-entre") {
        disperso(&disk.join("hueco.img"));
        h.ok(JobSpec::Copy { sources: vec![disk.join("hueco.img")], dest: shm.path().into() });
        comprobar_disperso(&disk.join("hueco.img"), &shm.join("hueco.img"));
    }
}

// ------------------------------------------------------------------ 5.11 reemplazar algo especial

#[test]
fn reemplazar_una_fifo_no_la_borra() {
    let d = Tmp::disk("fifo");
    write(&d.join("src/tubo"), b"datos");
    fs::create_dir(d.join("dst")).unwrap();
    let st = Command::new("mkfifo").arg(d.join("dst/tubo")).status().unwrap();
    assert!(st.success());
    let mut h = H::new();
    let job = h.send(JobSpec::Copy { sources: vec![d.join("src/tubo")], dest: d.join("dst") });
    let r = h.wait_with(job, &mut |_| (ConflictAnswer::Replace, false));
    assert!(matches!(r, JobResult::Done { .. }), "{r:?}");
    assert!(fs::symlink_metadata(d.join("dst/tubo")).unwrap().file_type().is_fifo(), "la FIFO sigue");
    assert_eq!(fs::read(d.join("dst/tubo (2)")).unwrap(), b"datos");
}

// ------------------------------------------------------------------ restos `.nido-part`

#[test]
fn restos_huerfanos_se_limpian_y_lo_demas_no() {
    let d = Tmp::disk("restos");
    let dst = d.join("dst");
    fs::create_dir(&dst).unwrap();
    let hace_dos_horas = SystemTime::now() - Duration::from_secs(7200);
    let viejo = |name: &str| {
        let p = dst.join(name);
        let f = fs::File::create(&p).unwrap();
        f.set_modified(hace_dos_horas).unwrap();
        p
    };
    let huerfano = viejo(".foto.jpg.1f-3-0a1b2c3d.nido-part");
    let abierto = viejo(".otro.bin.2-1-deadbeef.nido-part");
    let _sujeto = fs::File::open(&abierto).unwrap();
    let aparte = viejo(".doc.txt.4-2-01020304.nido-aside");
    let usuario = viejo("mio.nido-part");
    let reciente = dst.join(".nuevo.5-1-11111111.nido-part");
    fs::write(&reciente, "").unwrap();
    let carpeta = dst.join(".carpeta.6-1-22222222.nido-part");
    fs::create_dir(&carpeta).unwrap();

    write(&d.join("src/a.txt"), b"a");
    let mut h = H::new();
    h.ok(JobSpec::Copy { sources: vec![d.join("src/a.txt")], dest: dst.clone() });
    assert!(!huerfano.exists(), "el huérfano viejo se borra");
    for p in [&abierto, &aparte, &usuario, &reciente, &carpeta] {
        assert!(p.exists(), "{} no se toca", p.display());
    }
}

// ------------------------------------------------------------------ `.hidden` y extracción

#[test]
fn ocultar_un_nombre_con_salto_de_linea_avisa() {
    let d = Tmp::disk("oculto-salto");
    write(&d.join("a\nb"), b"x");
    let mut h = H::new();
    let job = h.send(JobSpec::SetHidden { paths: vec![d.join("a\nb")], hide: true });
    let r = h.wait(job);
    assert!(falló(&r), "{r:?}");
    assert!(!d.join(".hidden").exists());
}

#[test]
fn extraer_puntos_zip_no_sale_de_la_carpeta() {
    let Some(bsdtar) = which("bsdtar") else {
        eprintln!("aviso: no hay bsdtar; se salta");
        return;
    };
    let d = Tmp::disk("puntos-zip");
    write(&d.join("contenido/uno.txt"), b"1");
    write(&d.join("contenido/dos.txt"), b"2");
    fs::create_dir(d.join("dest")).unwrap();
    let archive = d.join("dest/...zip");
    let st = Command::new(bsdtar)
        .current_dir(d.join("contenido"))
        .args(["-c", "--format", "zip", "-f"])
        .arg(&archive)
        .args(["uno.txt", "dos.txt"])
        .status()
        .unwrap();
    assert!(st.success());
    let mut h = H::new();
    let job = h.send(JobSpec::Extract { archive: archive.clone(), dest: d.join("dest") });
    let r = h.wait_with(job, &mut |c| panic!("conflicto inesperado (¿la carpeta padre?): {c:?}"));
    assert!(matches!(r, JobResult::Done { .. }), "{r:?}");
    assert_eq!(fs::read(d.join("dest/...zip.d/uno.txt")).unwrap(), b"1");
    assert!(!d.join("uno.txt").exists(), "nada en la carpeta padre");
}
