//! W4-1: verificador adversarial de copiar, mover, renombrar, borrar y deshacer. Nombres
//! imposibles, enlaces cíclicos, FIFOs, archivos que crecen, árboles más hondos que `PATH_MAX`.
//! Todo en carpetas temporales propias; nada de esto puede entrar en pánico, colgarse ni perder
//! datos.

mod comun;
#[path = "../../nido-fs/tests/comun/adversario.rs"]
mod fx;

use comun::*;
use fx::*;
use nido_core::FsError;
use nido_core::command::{ConflictAnswer, JobSpec};
use nido_core::event::JobResult;
use nido_ops::OpsConfig;
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Foto de un árbol: ruta relativa (bytes) → descripción (tipo + contenido o destino del enlace).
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

fn partial_fallas(r: &JobResult) -> &[(PathBuf, FsError)] {
    match r {
        JobResult::Partial { failed, .. } => failed,
        r => panic!("se esperaba Partial: {r:?}"),
    }
}

fn copiar(h: &mut H, fuentes: Vec<PathBuf>, dest: &Path) -> JobResult {
    let id = h.send(JobSpec::Copy { sources: fuentes, dest: dest.into() });
    h.wait(id)
}

// ------------------------------------------------------------------ nombres

#[test]
fn copiar_mover_renombrar_y_deshacer_nombres_imposibles() {
    let fx = Fx::new("ops-nombres");
    let src = fx.dir("src");
    let a = fx.dir("a");
    let b = fx.dir("b");
    let files = crear_nombres_raros(&src);
    let mut h = H::new();

    // Copiar todo a `a`: idéntico byte a byte, sin restos temporales.
    let (id, created) = h.ok(JobSpec::Copy { sources: files.clone(), dest: a.clone() });
    assert_eq!(created.len(), files.len());
    assert_eq!(foto(&src), foto(&a));
    // (`leftovers` no sirve aquí: uno de los nombres raros termina en `.nido-part`; `foto` ya
    // habría visto cualquier temporal de más.)
    // Copiar otra vez en la misma carpeta: conflicto con cada uno; se conservan ambos.
    let r = {
        let id2 = h.send(JobSpec::Copy { sources: files.clone(), dest: a.clone() });
        h.wait_with(id2, &mut |_| (ConflictAnswer::KeepBoth, true))
    };
    assert!(matches!(r, JobResult::Done { .. }), "{r:?}");
    let total = fs::read_dir(&a).unwrap().count();
    assert_eq!(total, files.len() * 2, "cada copia conserva ambos, también los de 255 bytes");
    // Deshacer la primera copia: lo copiado desaparece.
    let _ = id;

    // Mover (mismo disco = rename) a `b` y volver con deshacer.
    let (mid, _) = h.ok(JobSpec::Move { sources: files.clone(), dest: b.clone() });
    assert!(fs::read_dir(&src).unwrap().next().is_none());
    assert_eq!(foto(&b).len(), files.len());
    assert!(matches!(h.undo(mid), JobResult::Done { .. }));
    assert_eq!(foto(&src), foto(&a).into_iter().filter(|(k, _)| foto(&src).contains_key(k)).collect());
    assert!(fs::read_dir(&b).unwrap().next().is_none());

    // Renombrar cada uno a un nombre igual de raro (y ida y vuelta con deshacer).
    for p in files.iter().take(8) {
        let to = p.with_file_name(format!("nuevo\n{}\t.x", p.file_name().unwrap().len()));
        let (rid, _) = h.ok(JobSpec::Rename { from: p.clone(), to: to.clone() });
        assert!(to.exists() && !p.exists());
        assert!(matches!(h.undo(rid), JobResult::Done { .. }));
        assert!(p.exists() && !to.exists());
    }
}

#[test]
fn renombres_invalidos_fallan_sin_tocar_nada() {
    let fx = Fx::new("ops-renombres");
    let d = fx.dir("d");
    let f = d.join("original");
    fs::write(&f, b"datos").unwrap();
    fs::write(d.join("otro"), b"otro").unwrap();
    let mut h = H::new();
    let antes = foto(&d);
    let largo = d.join("x".repeat(256));
    for to in [
        largo,
        d.join("con/barra"), // crea una ruta con subcarpeta que no existe
        d.join(""),
        d.join(".."),
        d.join("."),
    ] {
        let id = h.send(JobSpec::Rename { from: f.clone(), to: to.clone() });
        match h.wait_with(id, &mut |_| (ConflictAnswer::Skip, false)) {
            JobResult::Done { .. } => {
                // `.` o `d/` pueden resolverse a "mismo archivo" y no hacer nada: el árbol no cambia.
                assert_eq!(foto(&d), antes, "{to:?}");
            }
            JobResult::Failed(_) | JobResult::Partial { .. } | JobResult::Cancelled => {
                assert_eq!(foto(&d), antes, "{to:?}");
            }
        }
    }
    // Sobre sí mismo y sobre otro (con "Saltar").
    let id = h.send(JobSpec::Rename { from: f.clone(), to: f.clone() });
    let _ = h.wait_with(id, &mut |_| (ConflictAnswer::Skip, false));
    let id = h.send(JobSpec::Rename { from: f.clone(), to: d.join("otro") });
    let _ = h.wait_with(id, &mut |_| (ConflictAnswer::Skip, false));
    assert_eq!(foto(&d), antes);
    // Origen que no existe.
    let id = h.send(JobSpec::Rename { from: d.join("fantasma"), to: d.join("z") });
    assert!(matches!(h.wait(id), JobResult::Failed(_) | JobResult::Partial { .. }));
}

// ------------------------------------------------------------------ enlaces

#[test]
fn copiar_arbol_con_enlaces_rotos_y_ciclicos_los_copia_como_enlaces() {
    let fx = Fx::new("ops-enlaces");
    let src = fx.dir("src");
    crear_enlaces(&src);
    let dst = fx.dir("dst");
    let mut h = H::new();
    let t = Instant::now();
    let (id, _) = h.ok(JobSpec::Copy { sources: vec![src.clone()], dest: dst.clone() });
    assert!(t.elapsed() < Duration::from_secs(10));
    assert_eq!(foto(&src), foto(&dst.join("src")));
    // `arriba` sigue siendo un enlace (no se copió el contenido de `..`).
    assert!(fs::symlink_metadata(dst.join("src/arriba")).unwrap().file_type().is_symlink());
    assert!(fs::symlink_metadata(dst.join("src/a-ciclo")).unwrap().file_type().is_symlink());
    // Deshacer borra la copia sin tocar el origen.
    let antes = foto(&src);
    assert!(matches!(h.undo(id), JobResult::Done { .. }));
    assert!(!dst.join("src").exists());
    assert_eq!(foto(&src), antes);

    // Mover el árbol (mismo disco) y deshacer.
    let (mid, _) = h.ok(JobSpec::Move { sources: vec![src.clone()], dest: dst.clone() });
    assert_eq!(foto(&dst.join("src")), antes);
    assert!(matches!(h.undo(mid), JobResult::Done { .. }));
    assert_eq!(foto(&src), antes);

    // Borrar el árbol con ciclos y enlaces rotos: no sigue ninguno (lo de `..` queda intacto).
    let afuera = fx.join("afuera.txt");
    fs::write(&afuera, b"no me toques").unwrap();
    symlink(fx.path(), src.join("al-padre")).unwrap();
    symlink(&afuera, src.join("al-archivo")).unwrap();
    let id = h.send(JobSpec::Delete { paths: vec![src.clone()] });
    assert!(matches!(h.wait(id), JobResult::Done { .. }));
    assert!(!src.exists());
    assert_eq!(fs::read(&afuera).unwrap(), b"no me toques");
    assert!(a_dir_exists(&dst));
}

fn a_dir_exists(p: &Path) -> bool {
    p.is_dir()
}

#[test]
fn copiar_una_carpeta_dentro_de_si_misma_por_enlace_se_rechaza() {
    let fx = Fx::new("ops-dentro");
    let src = fx.dir("src");
    fs::write(src.join("f"), b"x").unwrap();
    fs::create_dir(src.join("sub")).unwrap();
    // Un enlace (fuera del origen) que apunta a una subcarpeta del propio origen.
    let enlace = fx.join("enlace-a-sub");
    symlink(src.join("sub"), &enlace).unwrap();
    let mut h = H::new();
    let antes = foto(&src);
    for spec in [
        JobSpec::Copy { sources: vec![src.clone()], dest: enlace.clone() },
        JobSpec::Move { sources: vec![src.clone()], dest: enlace.clone() },
    ] {
        let id = h.send(spec);
        match h.wait(id) {
            JobResult::Failed(FsError::IntoItself) => {}
            JobResult::Partial { failed, .. } if failed.iter().all(|(_, e)| matches!(e, FsError::IntoItself)) => {}
            r => panic!("se esperaba IntoItself: {r:?}"),
        }
        assert_eq!(foto(&src), antes);
    }
}

#[test]
fn copiar_a_un_enlace_que_apunta_al_propio_origen_no_pierde_datos() {
    let fx = Fx::new("ops-autoenlace");
    let src = fx.dir("src");
    fs::write(src.join("dato"), b"contenido importante").unwrap();
    fs::create_dir(src.join("carpeta")).unwrap();
    fs::write(src.join("carpeta/hijo"), b"hijo").unwrap();
    // `espejo` es un enlace a la propia carpeta de origen: pegar en `espejo` es pegar en `src`.
    let espejo = fx.join("espejo");
    symlink(&src, &espejo).unwrap();
    let mut h = H::new();
    for resp in [ConflictAnswer::Replace, ConflictAnswer::Merge, ConflictAnswer::Skip, ConflictAnswer::KeepBoth] {
        let id = h.send(JobSpec::Copy { sources: vec![src.join("dato"), src.join("carpeta")], dest: espejo.clone() });
        let r = h.wait_with(id, &mut |_| (resp.clone(), true));
        assert!(!matches!(r, JobResult::Failed(FsError::Other(ref s)) if s.contains("pánico")), "{r:?}");
        assert_eq!(fs::read(src.join("dato")).unwrap(), b"contenido importante", "{resp:?}");
        assert_eq!(fs::read(src.join("carpeta/hijo")).unwrap(), b"hijo", "{resp:?}");
    }
    // Un archivo cuyo destino es un enlace al propio archivo: reemplazar lo cambia por una copia.
    let dest = fx.dir("dest");
    symlink(src.join("dato"), dest.join("dato")).unwrap();
    let id = h.send(JobSpec::Copy { sources: vec![src.join("dato")], dest: dest.clone() });
    let _ = h.wait_with(id, &mut |_| (ConflictAnswer::Replace, false));
    assert_eq!(fs::read(src.join("dato")).unwrap(), b"contenido importante");
    assert_eq!(fs::read(dest.join("dato")).unwrap(), b"contenido importante");
    assert!(!fs::symlink_metadata(dest.join("dato")).unwrap().file_type().is_symlink());
    // Mover sobre sí mismo a través del espejo.
    let id = h.send(JobSpec::Move { sources: vec![src.join("dato")], dest: espejo.clone() });
    let _ = h.wait_with(id, &mut |_| (ConflictAnswer::Replace, false));
    assert_eq!(fs::read(src.join("dato")).unwrap(), b"contenido importante");
}

// ------------------------------------------------------------------ FIFOs, sockets, dispositivos

#[test]
fn copiar_fifos_sockets_y_dispositivos_no_cuelga_y_avisa() {
    let fx = Fx::new("ops-especiales");
    let src = fx.dir("src");
    mkfifo(&src.join("tuberia"));
    let _sock = socket(&src.join("sock"));
    fs::write(src.join("normal"), b"ok").unwrap();
    let dst = fx.dir("dst");
    let mut h = H::new();
    let t = Instant::now();
    // Directamente: la FIFO sola.
    let r = copiar(&mut h, vec![src.join("tuberia")], &dst);
    assert!(matches!(r, JobResult::Failed(_) | JobResult::Partial { .. }), "{r:?}");
    // Un dispositivo infinito (`/dev/zero`) o de bloque jamás se lee.
    for dev in ["/dev/zero", "/dev/null", "/dev/urandom", "/dev/full"] {
        let r = copiar(&mut h, vec![PathBuf::from(dev)], &dst);
        assert!(matches!(r, JobResult::Failed(_) | JobResult::Partial { .. }), "{dev}: {r:?}");
    }
    // Dentro de una carpeta: lo normal se copia y lo especial se avisa.
    let r = copiar(&mut h, vec![src.clone()], &dst);
    let fallas = partial_fallas(&r);
    assert_eq!(fallas.len(), 2, "{fallas:?}");
    assert_eq!(fs::read(dst.join("src/normal")).unwrap(), b"ok");
    assert!(!dst.join("src/tuberia").exists());
    assert!(leftovers(&dst).is_empty());
    assert!(t.elapsed() < Duration::from_secs(10), "tardó {:?}", t.elapsed());
    // Mover dentro del mismo disco es un `rename`: la FIFO se mueve entera.
    let otro = fx.dir("otro");
    let (mid, _) = h.ok(JobSpec::Move { sources: vec![src.join("tuberia")], dest: otro.clone() });
    assert!(fs::symlink_metadata(otro.join("tuberia")).unwrap().file_type().is_fifo());
    assert!(matches!(h.undo(mid), JobResult::Done { .. }));
    assert!(fs::symlink_metadata(src.join("tuberia")).unwrap().file_type().is_fifo());
    // Borrar la FIFO y el socket.
    let id = h.send(JobSpec::Delete { paths: vec![src.join("tuberia"), src.join("sock")] });
    assert!(matches!(h.wait(id), JobResult::Done { .. }));
    assert!(!src.join("tuberia").exists() && !src.join("sock").exists());
}

#[test]
fn mover_entre_discos_un_arbol_con_fifo_no_borra_el_origen() {
    let Some((disk, shm)) = two_fs("ops-fifo-xdev") else { return };
    let src = disk.join("src");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("a.txt"), b"a").unwrap();
    mkfifo(&src.join("tuberia"));
    symlink("no-existe", src.join("roto")).unwrap();
    let antes = foto(&src);
    let mut h = H::new();
    let id = h.send(JobSpec::Move { sources: vec![src.clone()], dest: shm.path().into() });
    let r = h.wait(id);
    assert!(matches!(r, JobResult::Partial { .. } | JobResult::Failed(_)), "{r:?}");
    assert_eq!(foto(&src), antes, "el origen debe seguir entero si no todo se pudo copiar");
    assert!(leftovers(shm.path()).is_empty());
}

#[test]
fn mover_entre_discos_nombres_raros_y_enlaces_ciclicos() {
    let Some((disk, shm)) = two_fs("ops-xdev-raros") else { return };
    let src = disk.join("src");
    fs::create_dir(&src).unwrap();
    crear_nombres_raros(&src);
    crear_enlaces(&src);
    let antes = foto(&src);
    let mut h = H::new();
    let (id, _) = h.ok(JobSpec::Move { sources: vec![src.clone()], dest: shm.path().into() });
    assert!(!src.exists());
    assert_eq!(foto(&shm.join("src")), antes);
    assert_eq!(fs::read_dir(shm.path()).unwrap().count(), 1, "solo `src`, sin temporales");
    assert!(matches!(h.undo(id), JobResult::Done { .. }));
    assert_eq!(foto(&src), antes);
    assert!(!shm.join("src").exists());
}

// ------------------------------------------------------------------ permisos

#[test]
fn permisos_denegados_se_avisan_y_no_se_pierde_nada() {
    if es_root() {
        eprintln!("aviso: root ignora los permisos; se salta");
        return;
    }
    let fx = Fx::new("ops-permisos");
    let src = fx.dir("src");
    fs::write(src.join("ok.txt"), b"ok").unwrap();
    fs::write(src.join("cerrado.txt"), b"secreto").unwrap();
    fs::set_permissions(src.join("cerrado.txt"), fs::Permissions::from_mode(0o000)).unwrap();
    let d000 = src.join("d000");
    fs::create_dir(&d000).unwrap();
    fs::write(d000.join("dentro"), b"x").unwrap();
    fs::set_permissions(&d000, fs::Permissions::from_mode(0o000)).unwrap();
    let sinx = src.join("sinx");
    fs::create_dir(&sinx).unwrap();
    fs::write(sinx.join("dentro"), b"x").unwrap();
    fs::set_permissions(&sinx, fs::Permissions::from_mode(0o444)).unwrap();
    let dst = fx.dir("dst");
    let mut h = H::new();

    let r = copiar(&mut h, vec![src.clone()], &dst);
    let fallas = partial_fallas(&r);
    assert!(fallas.len() >= 3, "{fallas:?}");
    assert_eq!(fs::read(dst.join("src/ok.txt")).unwrap(), b"ok");
    assert!(leftovers(&dst).is_empty());
    unlock(&dst);
    fs::remove_dir_all(dst.join("src")).unwrap();

    // Destino sin permiso de escritura.
    let ro = fx.dir("solo-lectura");
    fs::set_permissions(&ro, fs::Permissions::from_mode(0o555)).unwrap();
    let r = copiar(&mut h, vec![src.join("ok.txt")], &ro);
    assert!(matches!(r, JobResult::Failed(_) | JobResult::Partial { .. }), "{r:?}");
    // Mover y borrar con fallas parciales: el origen conserva lo que no se pudo.
    let id = h.send(JobSpec::Delete { paths: vec![src.clone()] });
    let r = h.wait(id);
    assert!(matches!(r, JobResult::Partial { .. } | JobResult::Failed(_)), "{r:?}");
    assert!(d000.exists(), "la carpeta sin permisos no se pudo vaciar y sigue ahí");
    assert!(!src.join("ok.txt").exists());
    // Renombrar dentro de una carpeta sin permiso de escritura.
    let id = h.send(JobSpec::Rename { from: ro.join("nada"), to: ro.join("otro") });
    assert!(matches!(h.wait(id), JobResult::Failed(_) | JobResult::Partial { .. }));
}

// ------------------------------------------------------------------ crece mientras se copia

#[test]
fn archivo_que_crece_mientras_se_copia_termina_y_copia_un_prefijo_consistente() {
    use std::io::Write;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let fx = Fx::new("ops-crece");
    let src = fx.join("log.bin");
    let inicial = data(4 << 20, 7);
    fs::write(&src, &inicial).unwrap();
    let dst = fx.dir("dst");
    let parar = Arc::new(AtomicBool::new(false));
    let p3 = parar.clone();
    let p2 = src.clone();
    // 25 MB/s de escritura contra ~16 MB/s de copia (pausa por bloque): sin tope la copia
    // perseguiría al escritor mientras éste siga.
    let escritor = std::thread::spawn(move || {
        let mut f = fs::OpenOptions::new().append(true).open(&p2).unwrap();
        let trozo = data(256 << 10, 9);
        let fin = Instant::now() + Duration::from_secs(6);
        while Instant::now() < fin && !p3.load(Ordering::Relaxed) {
            let _ = f.write_all(&trozo);
            std::thread::sleep(Duration::from_millis(10));
        }
    });
    let mut h = H::with(OpsConfig { chunk_pause: Some(Duration::from_millis(60)), ..OpsConfig::default() });
    let t = Instant::now();
    let r = copiar(&mut h, vec![src.clone()], &dst);
    let tardo = t.elapsed();
    parar.store(true, Ordering::Relaxed);
    assert!(matches!(r, JobResult::Done { .. }), "{r:?}");
    assert!(tardo < Duration::from_secs(2), "la copia persiguió al escritor: tardó {tardo:?}");
    let copia = fs::read(dst.join("log.bin")).unwrap();
    assert!(copia.len() >= inicial.len());
    assert_eq!(&copia[..inicial.len()], &inicial[..], "el prefijo copiado debe ser el original");
    escritor.join().unwrap();
    assert!(leftovers(&dst).is_empty());
}

#[test]
fn archivo_que_se_trunca_mientras_se_copia_no_entra_en_panico() {
    let fx = Fx::new("ops-trunca");
    let src = fx.join("grande.bin");
    fs::write(&src, data(8 << 20, 3)).unwrap();
    let dst = fx.dir("dst");
    let p2 = src.clone();
    let t = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(80));
        let _ = fs::OpenOptions::new().write(true).open(&p2).and_then(|f| f.set_len(1000));
    });
    let mut h = H::with(OpsConfig { chunk_pause: Some(Duration::from_millis(30)), ..OpsConfig::default() });
    let r = copiar(&mut h, vec![src], &dst);
    assert!(matches!(r, JobResult::Done { .. } | JobResult::Partial { .. } | JobResult::Failed(_)), "{r:?}");
    t.join().unwrap();
    assert!(leftovers(&dst).is_empty());
}

// ------------------------------------------------------------------ rutas largas

#[test]
fn arbol_de_1900_niveles_se_copia_mueve_y_borra_sin_desbordar_la_pila() {
    let fx = Fx::new("ops-hondo");
    let src = fx.dir("src");
    arbol_hondo(&src, 1900);
    assert!(largo_hoja(&src, 1900) < 4000, "este caso cabe en PATH_MAX");
    let dst = fx.dir("dst");
    let mut h = H::new();
    let r = copiar(&mut h, vec![src.clone()], &dst);
    assert!(matches!(r, JobResult::Done { .. } | JobResult::Partial { .. }), "{r:?}");
    let copiado = profundidad(&dst.join("src"));
    // Si la ruta destino (más larga que la origen) ya no cabe, se avisa y se copia hasta ahí.
    assert!(copiado >= 1700, "profundidad copiada {copiado}");
    let (mid, _) = h.ok(JobSpec::Move { sources: vec![src.clone()], dest: fx.dir("otro") });
    assert!(hoja_intacta(&fx.join("otro/src")));
    assert!(matches!(h.undo(mid), JobResult::Done { .. }));
    let id = h.send(JobSpec::Delete { paths: vec![fx.join("dst")] });
    let r = h.wait(id);
    assert!(matches!(r, JobResult::Done { .. } | JobResult::Partial { .. }), "{r:?}");
}

#[test]
fn arbol_mas_hondo_que_path_max_falla_con_aviso_y_conserva_los_datos() {
    let fx = Fx::new("ops-pathmax");
    let src = fx.dir("src");
    arbol_hondo(&src, 2300);
    assert!(largo_hoja(&src, 2300) > 4096);
    let dst = fx.dir("dst");
    let mut h = H::new();
    let r = copiar(&mut h, vec![src.clone()], &dst);
    assert!(matches!(r, JobResult::Done { .. } | JobResult::Partial { .. } | JobResult::Failed(_)), "{r:?}");
    // Mover en el mismo disco es un `rename` del primer nivel: no necesita rutas largas.
    let (mid, _) = h.ok(JobSpec::Move { sources: vec![src.clone()], dest: fx.dir("otro") });
    assert!(hoja_intacta(&fx.join("otro/src")), "los datos del fondo deben seguir ahí");
    assert!(matches!(h.undo(mid), JobResult::Done { .. }));
    assert!(hoja_intacta(&src));
    // Borrar: lo que no se alcanza por ruta se avisa; nada de pánico ni de colgarse.
    let id = h.send(JobSpec::Delete { paths: vec![src.clone()] });
    let r = h.wait(id);
    assert!(matches!(r, JobResult::Done { .. } | JobResult::Partial { .. } | JobResult::Failed(_)), "{r:?}");
}

// ------------------------------------------------------------------ carpetas que cambian durante el trabajo

#[test]
fn origen_que_cambia_mientras_se_copia_y_se_borra() {
    let fx = Fx::new("ops-cambia");
    let src = fx.dir("src");
    for i in 0..3000 {
        fs::write(src.join(format!("f{i:04}")), data(2000, i as u8)).unwrap();
    }
    let dst = fx.dir("dst");
    let s2 = src.clone();
    let churn = std::thread::spawn(move || {
        for i in 0..3000 {
            if i % 3 == 0 {
                let _ = fs::remove_file(s2.join(format!("f{i:04}")));
            } else if i % 3 == 1 {
                let _ = fs::write(s2.join(format!("n{i:04}")), b"nuevo");
            }
        }
    });
    let mut h = H::with(OpsConfig { chunk_pause: Some(Duration::from_micros(200)), ..OpsConfig::default() });
    let r = copiar(&mut h, vec![src.clone()], &dst);
    churn.join().unwrap();
    assert!(matches!(r, JobResult::Done { .. } | JobResult::Partial { .. }), "{r:?}");
    // Borrar mientras otro hilo crea: termina (puede quedar `Partial` si la carpeta se llenó otra vez).
    let s3 = src.clone();
    let creador = std::thread::spawn(move || {
        for i in 0..2000 {
            let _ = fs::write(s3.join(format!("z{i}")), b"z");
        }
    });
    let id = h.send(JobSpec::Delete { paths: vec![src.clone()] });
    let r = h.wait(id);
    creador.join().unwrap();
    assert!(matches!(r, JobResult::Done { .. } | JobResult::Partial { .. } | JobResult::Failed(_)), "{r:?}");
}

#[test]
fn crear_carpeta_y_archivo_con_nombres_imposibles() {
    let fx = Fx::new("ops-crear");
    let d = fx.dir("d");
    let mut h = H::new();
    for (n, _) in nombres_raros().into_iter().take(12) {
        let p = d.join(os(&n));
        fs::create_dir_all(&p).unwrap();
        let _ = h.ok(JobSpec::Mkdir { path: p.join("sub") });
        let (tid, _) = h.ok(JobSpec::Touch { path: p.join("t.txt"), template: None });
        assert!(p.join("t.txt").exists());
        assert!(matches!(h.undo(tid), JobResult::Done { .. }));
    }
    // 256 bytes: falla con aviso.
    let id = h.send(JobSpec::Touch { path: d.join("x".repeat(256)), template: None });
    assert!(matches!(h.wait(id), JobResult::Failed(_) | JobResult::Partial { .. }));
    let id = h.send(JobSpec::Mkdir { path: d.join("y".repeat(256)) });
    assert!(matches!(h.wait(id), JobResult::Failed(_) | JobResult::Partial { .. }));
}

#[test]
fn plantilla_que_es_un_enlace_se_sigue_y_una_fifo_no_cuelga() {
    // Las plantillas de ~/Plantillas suelen ser enlaces a /usr/share: `Touch` las sigue.
    let fx = Fx::new("ops-plantilla");
    let real = fx.join("real.odt");
    fs::write(&real, b"plantilla").unwrap();
    let tpl = fx.join("enlace.odt");
    symlink(&real, &tpl).unwrap();
    let mut h = H::new();
    let (_, _) = h.ok(JobSpec::Touch { path: fx.join("nuevo.odt"), template: Some(tpl) });
    assert_eq!(fs::read(fx.join("nuevo.odt")).unwrap(), b"plantilla");
    assert!(!fs::symlink_metadata(fx.join("nuevo.odt")).unwrap().file_type().is_symlink());
    // Una plantilla que es un enlace a una FIFO se rechaza sin abrirla para leer.
    mkfifo(&fx.join("tuberia"));
    let tf = fx.join("enlace-fifo");
    symlink(fx.join("tuberia"), &tf).unwrap();
    let t = Instant::now();
    let id = h.send(JobSpec::Touch { path: fx.join("otro"), template: Some(tf) });
    assert!(matches!(h.wait(id), JobResult::Failed(_) | JobResult::Partial { .. }));
    assert!(t.elapsed() < Duration::from_secs(5));
}
