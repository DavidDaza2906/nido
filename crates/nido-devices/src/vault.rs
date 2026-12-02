//! Bóvedas cifradas con `gocryptfs`: una carpeta cuyo contenido (nombres incluidos) queda
//! cifrado en disco; abierta con la contraseña se ve descifrada en otra carpeta, privada del
//! usuario, hasta que se cierra.
//!
//! - La contraseña va por la entrada estándar (`-passfile /dev/stdin`), nunca en la línea de
//!   comandos (la vería cualquiera con `ps`).
//! - Se abren en `$XDG_RUNTIME_DIR/nido-bovedas/<nombre>` (0700, del usuario; se borra al cerrar
//!   la sesión), no junto a la bóveda.
//! - Sin shell y con `--` antes de las rutas.

use nido_core::event::{Event, EventSink};
use nido_core::i18n::{fill, tr};
use std::io::Write;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// `gocryptfs` sale con 12 cuando la contraseña no es la correcta.
const WRONG_PASSWORD: i32 = 12;
const TIMEOUT: Duration = Duration::from_secs(60);

pub fn create(cipher: PathBuf, pass: String, out: &EventSink) {
    let r = (|| {
        let prog = program()?;
        if cipher.exists() {
            return Err(fill(tr("“{name}” already exists"), &[("name", &name_of(&cipher).to_string())]));
        }
        std::fs::DirBuilder::new().mode(0o700).create(&cipher).map_err(|e| e.to_string())?;
        let init = run(Command::new(&prog).args(["-init", "-q", "-passfile", "/dev/stdin", "--"]).arg(&cipher), &pass);
        if let Err(e) = init {
            // Que no quede una carpeta a medias que parezca bóveda.
            let _ = std::fs::remove_dir_all(&cipher);
            return Err(e.1);
        }
        Ok(())
    })();
    match r {
        Ok(()) => open(cipher, pass, out),
        Err(err) => out.send(Event::VaultFailed { cipher, err, wrong_password: false }),
    }
}

pub fn open(cipher: PathBuf, pass: String, out: &EventSink) {
    abrir_con(program(), cipher, pass, out)
}

fn abrir_con(prog: Result<PathBuf, String>, cipher: PathBuf, pass: String, out: &EventSink) {
    if let Some(mount) = mounted_at(&cipher) {
        out.send(Event::VaultOpened { cipher, mount });
        return;
    }
    let r = (|| {
        let prog = prog.map_err(|e| (false, e))?;
        let mount = mountpoint(&cipher).map_err(|e| (false, e))?;
        match run(Command::new(&prog).args(["-q", "-passfile", "/dev/stdin", "--"]).arg(&cipher).arg(&mount), &pass) {
            // Salir con 0 no basta: solo cuenta como abierta si el montaje aparece de verdad
            // donde se pidió.
            Ok(()) if mounted_at(&cipher).as_deref() == Some(mount.as_path()) => Ok(mount),
            Ok(()) => {
                let _ = std::fs::remove_dir(&mount);
                Err((false, tr("the vault did not appear mounted").into()))
            }
            Err((code, e)) => {
                let _ = std::fs::remove_dir(&mount);
                Err((code == Some(WRONG_PASSWORD), e))
            }
        }
    })();
    match r {
        Ok(mount) => out.send(Event::VaultOpened { cipher, mount }),
        Err((wrong_password, err)) => out.send(Event::VaultFailed { cipher, err, wrong_password }),
    }
}

pub fn close(mount: PathBuf, out: &EventSink) {
    let prog = ["fusermount3", "fusermount"].into_iter().find_map(nido_open_path);
    let r = match prog {
        Some(p) => run(Command::new(p).args(["-u", "--"]).arg(&mount), "").map_err(|e| e.1),
        None => Err(tr("fusermount3 is missing (package fuse3)").into()),
    };
    match r {
        Ok(()) => {
            let _ = std::fs::remove_dir(&mount);
            out.send(Event::VaultClosed { mount });
        }
        Err(e) => out.send(Event::MountFailed {
            device: None,
            url: None,
            err: fill(tr("Could not close the vault: {e} (are files open inside it?)"), &[("e", &e.to_string())]),
            needs_password: false,
        }),
    }
}

fn program() -> Result<PathBuf, String> {
    nido_open_path("gocryptfs").ok_or_else(|| tr("Encrypted vaults need gocryptfs to be installed").into())
}

/// Carpetas de sistema donde se buscan `gocryptfs`, `fusermount3` y `gio`. No se usa `PATH`:
/// un `~/bin/gocryptfs` puesto ahí por otro programa recibiría la contraseña por stdin.
const CONFIABLES: &[&str] = &["/usr/bin", "/bin", "/usr/local/bin", "/usr/sbin", "/sbin"];

fn nido_open_path(name: &str) -> Option<PathBuf> {
    herramienta(name, CONFIABLES)
}

/// La ruta absoluta de `name` en la primera de `dirs` donde es un ejecutable de root que nadie
/// más puede cambiar (ni él ni su carpeta escribibles por grupo u otros).
pub(crate) fn herramienta(name: &str, dirs: &[&str]) -> Option<PathBuf> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let de_root = |m: &std::fs::Metadata| m.uid() == 0 && m.permissions().mode() & 0o022 == 0;
    dirs.iter().map(Path::new).filter(|d| d.is_absolute()).find_map(|d| {
        let p = d.join(name);
        let dm = std::fs::metadata(d).ok()?;
        let m = std::fs::metadata(&p).ok()?;
        (de_root(&dm) && de_root(&m) && m.is_file() && m.permissions().mode() & 0o111 != 0).then_some(p)
    })
}

fn name_of(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Una carpeta nueva, vacía y privada donde abrir la bóveda.
fn mountpoint(cipher: &Path) -> Result<PathBuf, String> {
    let run = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && p.is_dir())
        .ok_or(tr("XDG_RUNTIME_DIR is not set"))?;
    let base = run.join("nido-bovedas");
    match std::fs::DirBuilder::new().mode(0o700).create(&base) {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e.to_string()),
        _ => {}
    }
    let md = std::fs::symlink_metadata(&base).map_err(|e| e.to_string())?;
    if !md.is_dir() {
        return Err(fill(tr("{path} is not a folder"), &[("path", &base.display().to_string())]));
    }
    let name = name_of(cipher);
    let name = if name.is_empty() { "boveda".to_string() } else { name };
    for n in 1u32..1000 {
        let cand = if n == 1 { base.join(&name) } else { base.join(format!("{name} ({n})")) };
        match std::fs::DirBuilder::new().mode(0o700).create(&cand) {
            Ok(()) => return Ok(cand),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    Err(tr("no free name to open the vault").into())
}

/// Si ya está abierta (de esta sesión o de antes de abrir nido), dónde.
fn mounted_at(cipher: &Path) -> Option<PathBuf> {
    let canon = std::fs::canonicalize(cipher).ok()?;
    let text = std::fs::read_to_string("/proc/self/mountinfo").ok()?;
    text.lines().find_map(|l| {
        let (left, right) = l.split_once(" - ")?;
        let mut r = right.split(' ');
        let (fstype, source) = (r.next()?, r.next()?);
        let at = left.split(' ').nth(4)?;
        (fstype == "fuse.gocryptfs" && Path::new(&unescape(source)) == canon).then(|| PathBuf::from(unescape(at)))
    })
}

/// `/proc/self/mountinfo` escapa espacio, tab, salto y `\` como `\ooo`.
fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 3 < b.len() && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c)) {
            out.push((b[i + 1] - b'0') * 64 + (b[i + 2] - b'0') * 8 + (b[i + 3] - b'0'));
            i += 4;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Corre el programa con `input` (y un salto) por la entrada. `Err((código, mensaje))`.
fn run(cmd: &mut Command, input: &str) -> Result<(), (Option<i32>, String)> {
    let mut ch = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| (None, e.to_string()))?;
    if let Some(mut si) = ch.stdin.take() {
        let _ = si.write_all(input.as_bytes());
        let _ = si.write_all(b"\n");
    }
    let start = Instant::now();
    loop {
        match ch.try_wait() {
            Ok(Some(st)) => {
                if st.success() {
                    return Ok(());
                }
                let mut err = String::new();
                if let Some(mut e) = ch.stderr.take() {
                    let _ = std::io::Read::read_to_string(&mut std::io::Read::take(&mut e, 4096), &mut err);
                }
                let err = err.lines().find(|l| !l.trim().is_empty()).unwrap_or(tr("failed")).trim().to_string();
                return Err((st.code(), err));
            }
            Ok(None) if start.elapsed() > TIMEOUT => {
                let _ = ch.kill();
                let _ = ch.wait();
                return Err((None, tr("took too long").into()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(30)),
            Err(e) => return Err((None, e.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mountinfo_con_escapes() {
        assert_eq!(unescape(r"/home/u/mi\040boveda"), "/home/u/mi boveda");
        assert_eq!(unescape("/a/b"), "/a/b");
    }

    #[test]
    fn herramientas_solo_de_carpetas_de_root() {
        // Un `gocryptfs` falso en una carpeta del usuario (la de `PATH` de un atacante) no sirve.
        let d = std::env::temp_dir().join(format!("nido-herr-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let falso = d.join("gocryptfs");
        std::fs::write(&falso, "#!/bin/sh\nexit 0\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&falso, std::fs::Permissions::from_mode(0o755)).unwrap();
        let ds = d.to_str().unwrap();
        assert_eq!(herramienta("gocryptfs", &[ds]), None);
        assert_eq!(herramienta("sh", &["relativa", "/bin"]), Some(PathBuf::from("/bin/sh")));

        // Y si aun así se colara uno que sale con 0 sin montar nada, la bóveda no se da por
        // abierta ni queda el punto de montaje.
        if std::env::var_os("XDG_RUNTIME_DIR").is_some() {
            let cipher = d.join("Boveda-falsa");
            std::fs::create_dir_all(&cipher).unwrap();
            let got = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let g = got.clone();
            let out = EventSink::new(move |e| g.lock().unwrap().push(e));
            abrir_con(Ok(falso.clone()), cipher, "x".into(), &out);
            let ev = got.lock().unwrap().pop().expect("un evento");
            assert!(matches!(ev, Event::VaultFailed { wrong_password: false, .. }), "{ev:?}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod real {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// Con `gocryptfs` y FUSE de verdad (se salta si no están): crear, escribir adentro,
    /// cerrar, ver que en disco no se lee nada, contraseña mala, y volver a abrir.
    #[test]
    fn crear_cerrar_y_abrir_de_verdad() {
        if program().is_err() || !Path::new("/dev/fuse").exists() || std::env::var_os("XDG_RUNTIME_DIR").is_none() {
            eprintln!("sin gocryptfs/FUSE: se salta");
            return;
        }
        let base = std::env::temp_dir().join(format!("nido-boveda-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let cipher = base.join("Secreta");
        let got = Arc::new(Mutex::new(Vec::new()));
        let g = got.clone();
        let out = EventSink::new(move |e| g.lock().unwrap().push(e));
        let last = || got.lock().unwrap().pop().expect("un evento");

        create(cipher.clone(), "clave-de-prueba".into(), &out);
        let Event::VaultOpened { mount, .. } = last() else { panic!("no se abrió") };
        std::fs::write(mount.join("diario.txt"), b"contenido privado").unwrap();
        close(mount.clone(), &out);
        assert!(matches!(last(), Event::VaultClosed { .. }));
        assert!(!mount.exists(), "se borra el punto de montaje");
        // En disco: ni el nombre ni el contenido se leen.
        for e in std::fs::read_dir(&cipher).unwrap() {
            let e = e.unwrap();
            assert!(!e.file_name().to_string_lossy().contains("diario"));
            if e.path().is_file() {
                assert!(!std::fs::read(e.path()).unwrap().windows(9).any(|w| w == b"contenido"));
            }
        }
        open(cipher.clone(), "otra".into(), &out);
        assert!(matches!(last(), Event::VaultFailed { wrong_password: true, .. }));
        open(cipher.clone(), "clave-de-prueba".into(), &out);
        let Event::VaultOpened { mount, .. } = last() else { panic!("no se volvió a abrir") };
        assert_eq!(std::fs::read(mount.join("diario.txt")).unwrap(), b"contenido privado");
        close(mount, &out);
        let _ = std::fs::remove_dir_all(&base);
    }
}
