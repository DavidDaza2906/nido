//! Extraer, comprimir y descargar con programas externos (sin shell), y qué pasa si no están.

mod comun;

use comun::*;
use nido_core::command::JobSpec;
use nido_core::event::{Event, JobResult};
use nido_core::{Command, FsError};
use nido_ops::OpsConfig;
use std::ffi::OsString;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn which(prog: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(prog)).find(|p| p.is_file())
}

/// Una carpeta con enlaces solo a los programas pedidos, para usarla como `search_path`.
fn only(tools: &[&str]) -> Option<(Tmp, OpsConfig)> {
    let dir = Tmp::disk("herramientas");
    for t in tools {
        std::os::unix::fs::symlink(which(t)?, dir.join(t)).unwrap();
    }
    let cfg = OpsConfig { search_path: Some(OsString::from(dir.path())), ..Default::default() };
    Some((dir, cfg))
}

fn project(root: &Path) {
    write(&root.join("proyecto/leeme.md"), b"# hola");
    write(&root.join("proyecto/src/main.rs"), b"fn main() {}");
    write(&root.join("proyecto/datos.bin"), &data(300_000, 2));
}

/// Comprime `proyecto` a `name`, lo extrae en otra carpeta y compara.
fn roundtrip(h: &mut H, name: &str) {
    let d = Tmp::disk("ida-y-vuelta");
    project(d.path());
    let archive = d.join(name);
    let (_, created) = h.ok(JobSpec::Compress { sources: vec![d.join("proyecto")], dest: archive.clone() });
    assert_eq!(created, std::slice::from_ref(&archive));
    assert!(fs::metadata(&archive).unwrap().len() > 0);
    assert!(leftovers(d.path()).is_empty(), "{name}: {:?}", leftovers(d.path()));
    fs::create_dir(d.join("salida")).unwrap();
    let (job, created) = h.ok(JobSpec::Extract { archive: archive.clone(), dest: d.join("salida") });
    assert_eq!(created, [d.join("salida/proyecto")], "{name}");
    assert_eq!(tree(&d.join("salida/proyecto")), tree(&d.join("proyecto")), "{name}");
    assert_eq!(fs::read(d.join("salida/proyecto/datos.bin")).unwrap(), fs::read(d.join("proyecto/datos.bin")).unwrap());
    assert!(leftovers(d.path()).is_empty(), "{name}: {:?}", leftovers(d.path()));
    // Deshacer la extracción la borra entera.
    h.undo(job);
    assert!(tree(&d.join("salida")).is_empty(), "{name}");
}

#[test]
fn con_bsdtar_todos_los_formatos() {
    if which("bsdtar").is_none() {
        eprintln!("aviso: no hay bsdtar; se salta");
        return;
    }
    let Some((_t, cfg)) = only(&["bsdtar"]) else { return };
    let mut h = H::with(cfg);
    for name in ["p.tar", "p.tar.gz", "p.tgz", "p.tar.xz", "p.tar.bz2", "p.tar.zst", "p.zip", "p.7z"] {
        roundtrip(&mut h, name);
    }
}

#[test]
fn sin_bsdtar_usa_tar_zip_unzip_o_7z() {
    if let Some((_t, cfg)) = only(&["tar"]) {
        let mut h = H::with(cfg);
        roundtrip(&mut h, "p.tar.xz");
    }
    if let Some((_t, cfg)) = only(&["zip", "unzip"]) {
        let mut h = H::with(cfg);
        roundtrip(&mut h, "p.zip");
    }
    if let Some((_t, cfg)) = only(&["7z"]) {
        let mut h = H::with(cfg);
        roundtrip(&mut h, "p.7z");
        roundtrip(&mut h, "p.zip");
    }
}

#[test]
fn varios_elementos_van_en_una_carpeta() {
    let Some((_t, cfg)) = only(&["bsdtar"]) else { return };
    let d = Tmp::disk("varios");
    write(&d.join("a.txt"), b"a");
    write(&d.join("b.txt"), b"b");
    let mut h = H::with(cfg);
    h.ok(JobSpec::Compress { sources: vec![d.join("a.txt"), d.join("b.txt")], dest: d.join("dos.zip") });
    fs::create_dir(d.join("x")).unwrap();
    let (_, created) = h.ok(JobSpec::Extract { archive: d.join("dos.zip"), dest: d.join("x") });
    assert_eq!(created, [d.join("x/dos")]);
    assert_eq!(tree(&d.join("x")), ["dos", "dos/a.txt", "dos/b.txt"]);
    // Extraer otra vez: conflicto con la carpeta; "los dos" crea "dos (2)".
    let id = h.send(JobSpec::Extract { archive: d.join("dos.zip"), dest: d.join("x") });
    let r = h.wait_with(id, &mut |c| {
        assert!(c.both_dirs);
        (nido_core::command::ConflictAnswer::KeepBoth, false)
    });
    assert_eq!(r, JobResult::Done { created: vec![d.join("x/dos (2)")] });
    assert!(leftovers(d.path()).is_empty());
}

#[test]
fn sin_herramientas_falla_con_mensaje_claro() {
    let Some((_t, cfg)) = only(&[]) else { return };
    let d = Tmp::disk("sin-herramientas");
    write(&d.join("a.zip"), b"PK");
    write(&d.join("a.txt"), b"a");
    let mut h = H::with(cfg);
    let msg = |r: JobResult| match r {
        JobResult::Failed(FsError::Other(m)) => m,
        r => panic!("{r:?}"),
    };
    let id = h.send(JobSpec::Extract { archive: d.join("a.zip"), dest: d.path().into() });
    assert!(msg(h.wait(id)).contains("bsdtar"));
    let id = h.send(JobSpec::Compress { sources: vec![d.join("a.txt")], dest: d.join("a.tar.gz") });
    assert!(msg(h.wait(id)).contains("bsdtar"));
    let id = h.send(JobSpec::Download { url: "https://ejemplo.invalid/x".into(), dest: d.path().into() });
    assert!(msg(h.wait(id)).contains("curl"));
    assert_eq!(tree(d.path()), ["a.txt", "a.zip"], "no dejó temporales");
}

#[test]
fn formato_desconocido_y_archivo_roto() {
    let d = Tmp::disk("roto");
    write(&d.join("a.txt"), b"a");
    write(&d.join("roto.tar.gz"), b"esto no es un tar");
    let mut h = H::new();
    let id = h.send(JobSpec::Compress { sources: vec![d.join("a.txt")], dest: d.join("a.rar") });
    assert!(matches!(h.wait(id), JobResult::Failed(FsError::Other(m)) if m.contains("format")));
    if which("bsdtar").is_some() || which("tar").is_some() {
        let id = h.send(JobSpec::Extract { archive: d.join("roto.tar.gz"), dest: d.path().into() });
        let r = h.wait(id);
        assert!(matches!(&r, JobResult::Failed(FsError::Other(m)) if m.contains("failed")), "{r:?}");
    }
    assert_eq!(tree(d.path()), ["a.txt", "roto.tar.gz"]);
}

// ---------------------------------------------------------------- descargas

fn proxy_set() -> bool {
    ["http_proxy", "https_proxy", "all_proxy", "HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"]
        .iter()
        .any(|v| std::env::var_os(v).is_some_and(|x| !x.is_empty()))
}

fn read_request(s: &mut std::net::TcpStream) -> String {
    let mut buf = Vec::new();
    let mut b = [0u8; 1024];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        match s.read(&mut b) {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&b[..n]),
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

/// Un servidor HTTP de una sola respuesta por conexión, en 127.0.0.1.
fn serve(responses: Vec<Vec<u8>>) -> (u16, std::thread::JoinHandle<Vec<String>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let t = std::thread::spawn(move || {
        let mut reqs = Vec::new();
        for r in responses {
            let (mut s, _) = l.accept().unwrap();
            reqs.push(read_request(&mut s));
            let _ = s.write_all(&r);
        }
        reqs
    });
    (port, t)
}

fn response(headers: &str, body: &[u8]) -> Vec<u8> {
    let mut v =
        format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n", body.len()).into_bytes();
    v.extend_from_slice(body);
    v
}

#[test]
fn descargar_con_curl() {
    if which("curl").is_none() || proxy_set() {
        eprintln!("aviso: sin curl o con proxy configurado; se salta");
        return;
    }
    let d = Tmp::disk("descargar");
    let body = data(200_000, 8);
    let (port, server) = serve(vec![
        response("Content-Disposition: attachment; filename=\"desde-cabecera.bin\"\r\n", &body),
        response("", b"hola"),
        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
    ]);
    let mut h = H::new();
    let url = |p: &str| format!("http://127.0.0.1:{port}{p}");
    let (job, created) = h.ok(JobSpec::Download { url: url("/x/feo.bin?token=1"), dest: d.path().into() });
    assert_eq!(created, [d.join("desde-cabecera.bin")]);
    assert_eq!(fs::read(d.join("desde-cabecera.bin")).unwrap(), body);
    let (_, created) = h.ok(JobSpec::Download { url: url("/carpeta/mi%20foto.txt"), dest: d.path().into() });
    assert_eq!(created, [d.join("mi foto.txt")]);
    let id = h.send(JobSpec::Download { url: url("/no-esta.txt"), dest: d.path().into() });
    assert!(matches!(h.wait(id), JobResult::Failed(FsError::Other(m)) if m.contains("curl failed")));
    let reqs = server.join().unwrap();
    assert!(reqs[0].starts_with("GET /x/feo.bin?token=1 "), "{}", reqs[0]);
    assert!(leftovers(d.path()).is_empty());
    h.undo(job);
    assert_eq!(tree(d.path()), ["mi foto.txt"]);
    let id = h.send(JobSpec::Download { url: "file:///etc/passwd".into(), dest: d.path().into() });
    assert!(matches!(h.wait(id), JobResult::Failed(_)));
}

#[test]
fn cancelar_una_descarga_mata_a_curl() {
    if which("curl").is_none() || proxy_set() {
        eprintln!("aviso: sin curl o con proxy configurado; se salta");
        return;
    }
    let d = Tmp::disk("descargar-cancelar");
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    // Manda la cabecera y un poco, y se queda esperando: la descarga nunca termina sola.
    let (tx, rx) = std::sync::mpsc::channel();
    let server = std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        read_request(&mut s);
        let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100000000\r\n\r\n");
        let _ = s.write_all(&[0u8; 50_000]);
        let _ = tx.send(());
        let _ = s.set_read_timeout(Some(Duration::from_secs(20)));
        let mut b = [0u8; 16];
        // Vuelve cuando curl cierra la conexión (porque murió).
        let t = Instant::now();
        let closed = matches!(s.read(&mut b), Ok(0) | Err(_));
        (closed, t.elapsed())
    });
    let mut h = H::new();
    let job = h.send(JobSpec::Download { url: format!("http://127.0.0.1:{port}/grande.iso"), dest: d.path().into() });
    let connected = rx.recv_timeout(Duration::from_secs(30)).is_ok();
    h.cmd(Command::CancelJob(job));
    assert_eq!(h.wait(job), JobResult::Cancelled);
    if !connected {
        // curl no llegó a conectarse: se destraba el servidor para que el test termine.
        let _ = std::net::TcpStream::connect(("127.0.0.1", port));
    }
    let (closed, waited) = server.join().unwrap();
    assert!(connected, "curl no se conectó en 30 s");
    assert!(closed && waited < Duration::from_secs(10), "curl siguió vivo");
    assert!(tree(d.path()).is_empty(), "quedó: {:?}", tree(d.path()));
    assert!(h.log.iter().all(|e| !matches!(e, Event::UndoPushed { job: j, .. } if *j == job)));
}

// ---------------------------------------------------------------- W4-4: nombres y archivos hostiles

/// Arma con bsdtar (`-P -s`) un archivo con miembros que intentan salirse: `../../escapado`,
/// una ruta absoluta dentro de `d` y un enlace a `d/fuera` seguido de un archivo a través de él.
/// Todo apunta dentro de `d` (el test no puede escribir fuera de su carpeta).
fn hostiles(d: &Tmp, fmt: &str, out: &str) -> PathBuf {
    let src = d.join("src");
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(d.join("fuera")).unwrap();
    write(&src.join("x.txt"), b"malo");
    let _ = std::os::unix::fs::symlink(d.join("fuera"), src.join("enlace"));
    let abs = d.join("abs.txt");
    let archive = d.join(out);
    let st = std::process::Command::new(which("bsdtar").unwrap())
        .current_dir(&src)
        .args(["-c", "-f"])
        .arg(&archive)
        .args(["--format", fmt, "-P"])
        .args(["-s", ",^x.txt$,../../escapado.txt,"])
        .args(["-s", &format!(",^x.txt$,{},", abs.display())])
        .args(["-s", ",^x.txt$,enlace/porenlace.txt,"])
        .args(["enlace", "x.txt", "x.txt", "x.txt"])
        .status()
        .unwrap();
    assert!(st.success());
    archive
}

#[test]
fn extraer_archivos_hostiles_no_escribe_fuera_del_destino() {
    if which("bsdtar").is_none() {
        eprintln!("aviso: no hay bsdtar para armar los archivos; se salta");
        return;
    }
    for (tool, fmt, ext) in [
        ("bsdtar", "pax", "tar"),
        ("tar", "pax", "tar"),
        ("bsdtar", "zip", "zip"),
        ("unzip", "zip", "zip"),
        ("7z", "zip", "zip"),
        ("7z", "7zip", "7z"),
    ] {
        let Some((_t, cfg)) = only(&[tool]) else { continue };
        let d = Tmp::disk("hostil");
        let archive = hostiles(&d, fmt, &format!("malo.{ext}"));
        let dest = d.join("a/b/destino");
        fs::create_dir_all(&dest).unwrap();
        let mut h = H::with(cfg);
        let id = h.send(JobSpec::Extract { archive: archive.clone(), dest: dest.clone() });
        let r = h.wait(id);
        let ctx = format!("{tool} {ext}: {r:?}");
        for fuera in ["escapado.txt", "a/escapado.txt", "abs.txt", "fuera/porenlace.txt", "porenlace.txt"] {
            assert!(!d.join(fuera).exists(), "{ctx}: escribió {fuera}");
        }
        // Lo que haya quedado, quedó dentro del destino (y nada quedó a medias en d/a/b).
        assert_eq!(tree(&d.join("a/b")).iter().filter(|p| !p.starts_with("destino")).count(), 0, "{ctx}");
        assert!(leftovers(&dest).is_empty(), "{ctx}: {:?}", leftovers(&dest));
    }
}

#[test]
fn comprimir_nombres_con_arroba_y_comodines_mete_justo_esos() {
    for (tool, ext) in
        [("bsdtar", "tar"), ("bsdtar", "zip"), ("tar", "tar"), ("zip", "zip"), ("7z", "7z"), ("7z", "zip")]
    {
        let Some((_t, cfg)) = only(&[tool]) else { continue };
        let Some((_t2, cfg_x)) = only(&["bsdtar"]) else { return };
        let d = Tmp::disk("arroba");
        let dir = d.join("datos");
        // `@otro.tar` es un archivo cualquiera; `otro.tar` existe y bsdtar lo metería entero.
        write(&dir.join("otro.tar"), b"no deberia entrar");
        write(&dir.join("@otro.tar"), b"arroba");
        write(&dir.join("x*"), b"estrella");
        write(&dir.join("xa"), b"tampoco");
        write(&dir.join("-rf"), b"guion");
        let sources = vec![dir.join("@otro.tar"), dir.join("x*"), dir.join("-rf")];
        let archive = d.join(format!("salida.{ext}"));
        let mut h = H::with(cfg);
        h.ok(JobSpec::Compress { sources, dest: archive.clone() });
        fs::create_dir(d.join("x")).unwrap();
        let mut hx = H::with(cfg_x);
        hx.ok(JobSpec::Extract { archive: archive.clone(), dest: d.join("x") });
        assert_eq!(tree(&d.join("x")), ["salida", "salida/-rf", "salida/@otro.tar", "salida/x*"], "{tool} {ext}");
        assert_eq!(fs::read(d.join("x/salida/@otro.tar")).unwrap(), b"arroba", "{tool} {ext}");
    }
}

#[test]
fn extraer_con_7z_un_nombre_con_comodin_no_abre_otros() {
    let Some((_t, cfg)) = only(&["7z"]) else { return };
    let Some((_t2, cfg_c)) = only(&["bsdtar"]) else { return };
    let d = Tmp::disk("comodin");
    write(&d.join("uno.txt"), b"1");
    write(&d.join("dos.txt"), b"2");
    let mut hc = H::with(cfg_c);
    hc.ok(JobSpec::Compress { sources: vec![d.join("uno.txt")], dest: d.join("a*.7z") });
    hc.ok(JobSpec::Compress { sources: vec![d.join("dos.txt")], dest: d.join("ab.7z") });
    fs::create_dir(d.join("x")).unwrap();
    let mut h = H::with(cfg);
    let (_, created) = h.ok(JobSpec::Extract { archive: d.join("a*.7z"), dest: d.join("x") });
    assert_eq!(created, [d.join("x/uno.txt")]);
    assert_eq!(tree(&d.join("x")), ["uno.txt"]);
}

#[test]
fn descargar_nombres_hostiles_quedan_dentro_del_destino() {
    if which("curl").is_none() || proxy_set() {
        eprintln!("aviso: sin curl o con proxy configurado; se salta");
        return;
    }
    let base = Tmp::disk("descarga-hostil");
    let d = base.join("a/b/destino");
    fs::create_dir_all(&d).unwrap();
    let cd = |n: &str| response(&format!("Content-Disposition: attachment; filename=\"{n}\"\r\n"), b"x");
    let paths = ["/x", "/x", "/x", "/..%2F..%2Fescapado.txt", "/%2e%2e", "/a%00b", "/-rf", "/%2Fetc%2Fpasswd"];
    let (port, server) = serve(vec![
        cd("../../escapado.txt"),
        cd("/etc/passwd"),
        cd(".."),
        response("", b"x"),
        response("", b"x"),
        response("", b"x"),
        response("", b"x"),
        response("", b"x"),
    ]);
    let mut h = H::new();
    let mut got = Vec::new();
    for p in paths {
        let id = h.send(JobSpec::Download { url: format!("http://127.0.0.1:{port}{p}"), dest: d.clone() });
        match h.wait(id) {
            JobResult::Done { created } => got.extend(created),
            r => eprintln!("{p}: {r:?}"),
        }
    }
    let _ = server.join();
    eprintln!("descargados: {got:?}");
    for c in &got {
        assert_eq!(c.parent(), Some(d.as_path()), "{c:?} quedó fuera del destino");
        let n = c.file_name().unwrap().as_encoded_bytes();
        assert!(n != b".." && n != b"." && !n.contains(&b'/') && !n.contains(&0), "{c:?}");
    }
    assert!(!base.join("escapado.txt").exists() && !base.join("a/escapado.txt").exists());
    assert_eq!(tree(&base.join("a/b")).iter().filter(|p| !p.starts_with("destino")).count(), 0);
    assert!(leftovers(&d).is_empty(), "{:?}", leftovers(&d));
}
