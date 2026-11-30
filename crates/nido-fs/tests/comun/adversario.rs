//! Fixtures adversariales de W4-1: nombres imposibles, enlaces rotos y cíclicos, permisos
//! denegados, FIFOs, sockets y árboles más hondos que `PATH_MAX`. Sin dependencias del
//! workspace: otros crates lo incluyen con `#[path]`. Todo vive bajo `std::env::temp_dir()`.

#![allow(dead_code)]

use std::ffi::{CString, OsString};
use std::fs;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Carpeta temporal propia. Al soltarla devuelve permisos a todo y borra (solo bajo el temporal).
pub struct Fx(pub PathBuf);

impl Fx {
    pub fn new(tag: &str) -> Fx {
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!("nido-w41-{}-{n}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).expect("crear carpeta temporal");
        Fx(p)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn join(&self, p: impl AsRef<Path>) -> PathBuf {
        self.0.join(p)
    }

    /// Una subcarpeta nueva.
    pub fn dir(&self, name: &str) -> PathBuf {
        let p = self.0.join(name);
        fs::create_dir_all(&p).expect("crear subcarpeta");
        p
    }
}

impl Drop for Fx {
    fn drop(&mut self) {
        unlock(&self.0);
        if self.0.starts_with(std::env::temp_dir()) {
            let _ = fs::remove_dir_all(&self.0);
            // Árboles más hondos que PATH_MAX: `remove_dir_all` de std va por descriptores.
        }
    }
}

/// Devuelve permisos de acceso a todo el árbol para poder borrarlo.
pub fn unlock(p: &Path) {
    if let Ok(m) = fs::symlink_metadata(p)
        && m.is_dir()
    {
        let _ = fs::set_permissions(p, fs::Permissions::from_mode(0o755));
        if let Ok(rd) = fs::read_dir(p) {
            for e in rd.flatten() {
                unlock(&e.path());
            }
        }
    }
}

pub fn os(b: &[u8]) -> OsString {
    OsString::from_vec(b.to_vec())
}

/// Nombres que rompen suposiciones: (nombre en bytes, contenido). Ninguno es `.` ni `..`.
pub fn nombres_raros() -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut v: Vec<(Vec<u8>, Vec<u8>)> = vec![
        (b"con\nsalto".to_vec(), b"nl".to_vec()),
        (b"con\ttab".to_vec(), b"tab".to_vec()),
        (b"con\rretorno".to_vec(), b"cr".to_vec()),
        (b"termina con espacios   ".to_vec(), b"sp".to_vec()),
        (b"  empieza con espacios".to_vec(), b"sp2".to_vec()),
        (b"\n".to_vec(), b"solo nl".to_vec()),
        (b"bytes \xff\xfe sueltos".to_vec(), b"inv1".to_vec()),
        (b"\x80".to_vec(), b"inv2".to_vec()),
        (b"corto\xc3".to_vec(), b"utf8 truncado".to_vec()),
        (b"100% real %2F %00 ?#&=+".to_vec(), b"pct".to_vec()),
        (b"-rf".to_vec(), b"guion".to_vec()),
        (b"...".to_vec(), b"puntos".to_vec()),
        (b"*.txt".to_vec(), b"glob".to_vec()),
        (b"[a-z]?{1,2}".to_vec(), b"glob2".to_vec()),
        ("ñandú café ✓ 日本語 😀".as_bytes().to_vec(), b"uni".to_vec()),
        (b"foo.trashinfo".to_vec(), b"ti".to_vec()),
        (b"x.nido-part".to_vec(), b"np".to_vec()),
        (b".hidden".to_vec(), b"h".to_vec()),
    ];
    // 255 bytes exactos (el máximo de un componente): ASCII y multibyte.
    v.push((vec![b'n'; 255], b"255a".to_vec()));
    let mut mb = Vec::new();
    while mb.len() + 3 <= 255 {
        mb.extend_from_slice("日".as_bytes());
    }
    v.push((mb, b"255b".to_vec()));
    let mut inv = vec![b'a'; 254];
    inv.push(0xff);
    v.push((inv, b"255inv".to_vec()));
    let mut ext = vec![b'e'; 251];
    ext.extend_from_slice(b".txt");
    v.push((ext, b"255ext".to_vec()));
    v
}

/// Crea los archivos de [`nombres_raros`] dentro de `dir`. Devuelve sus rutas.
pub fn crear_nombres_raros(dir: &Path) -> Vec<PathBuf> {
    nombres_raros()
        .into_iter()
        .map(|(n, c)| {
            let p = dir.join(os(&n));
            fs::write(&p, c).unwrap_or_else(|e| panic!("crear {n:?}: {e}"));
            p
        })
        .collect()
}

/// Enlaces rotos y cíclicos dentro de `dir`:
/// `roto`, `a→b→a`, `yo→yo`, `arriba→..` (a su ancestro) y `carpeta/vuelve→..`.
pub fn crear_enlaces(dir: &Path) {
    symlink("no-existe-w41", dir.join("roto")).unwrap();
    symlink("b-ciclo", dir.join("a-ciclo")).unwrap();
    symlink("a-ciclo", dir.join("b-ciclo")).unwrap();
    symlink("yo", dir.join("yo")).unwrap();
    symlink("..", dir.join("arriba")).unwrap();
    fs::create_dir_all(dir.join("carpeta")).unwrap();
    symlink("..", dir.join("carpeta/vuelve")).unwrap();
    symlink(".", dir.join("carpeta/aqui")).unwrap();
    fs::write(dir.join("real.txt"), b"real").unwrap();
    symlink("real.txt", dir.join("bueno")).unwrap();
}

pub fn mkfifo(p: &Path) {
    let c = CString::new(p.as_os_str().as_bytes()).unwrap();
    // SAFETY: `c` es una cadena C válida y viva.
    let r = unsafe { libc::mkfifo(c.as_ptr(), 0o644) };
    assert_eq!(r, 0, "mkfifo {}: {}", p.display(), std::io::Error::last_os_error());
}

/// Crea un socket Unix en `p` (el `UnixListener` se queda abierto mientras viva el valor).
pub fn socket(p: &Path) -> std::os::unix::net::UnixListener {
    std::os::unix::net::UnixListener::bind(p).expect("bind del socket")
}

/// ¿Corremos como root? (los tests de permisos no tienen sentido).
pub fn es_root() -> bool {
    // SAFETY: `geteuid` no tiene precondiciones.
    unsafe { libc::geteuid() == 0 }
}

/// Un árbol de `niveles` carpetas de una letra anidadas bajo `base`, creado con `mkdirat` por
/// descriptores (la ruta completa pasa de `PATH_MAX`). En el fondo hay `hoja.txt`.
/// Devuelve la ruta más larga que sí cabe (para poder borrar por trozos si hiciera falta).
pub fn arbol_hondo(base: &Path, niveles: usize) {
    let cb = CString::new(base.as_os_str().as_bytes()).unwrap();
    // SAFETY: rutas C válidas; cada descriptor abierto se cierra antes de seguir.
    unsafe {
        let mut fd = libc::open(cb.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC);
        assert!(fd >= 0, "abrir base");
        let name = CString::new("d").unwrap();
        for _ in 0..niveles {
            assert_eq!(libc::mkdirat(fd, name.as_ptr(), 0o755), 0, "mkdirat: {}", std::io::Error::last_os_error());
            let next = libc::openat(fd, name.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC);
            libc::close(fd);
            assert!(next >= 0, "openat");
            fd = next;
        }
        let leaf = CString::new("hoja.txt").unwrap();
        let f = libc::openat(fd, leaf.as_ptr(), libc::O_WRONLY | libc::O_CREAT, 0o644);
        assert!(f >= 0, "crear hoja");
        libc::write(f, b"hoja".as_ptr().cast(), 4);
        libc::close(f);
        libc::close(fd);
    }
}

/// Cuántos bytes mide la ruta de la hoja de un [`arbol_hondo`] bajo `base`.
pub fn largo_hoja(base: &Path, niveles: usize) -> usize {
    base.as_os_str().len() + niveles * 2 + "/hoja.txt".len()
}

/// Cuenta rutas de un árbol hondo por descriptores (sin armar rutas largas). Devuelve la
/// profundidad alcanzada.
pub fn profundidad(base: &Path) -> usize {
    let cb = CString::new(base.as_os_str().as_bytes()).unwrap();
    let mut n = 0;
    // SAFETY: como en `arbol_hondo`.
    unsafe {
        let mut fd = libc::open(cb.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC);
        if fd < 0 {
            return 0;
        }
        let name = CString::new("d").unwrap();
        loop {
            let next = libc::openat(fd, name.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC);
            libc::close(fd);
            if next < 0 {
                return n;
            }
            fd = next;
            n += 1;
        }
    }
}

/// Existe `hoja.txt` con su contenido al fondo de un árbol hondo.
pub fn hoja_intacta(base: &Path) -> bool {
    let cb = CString::new(base.as_os_str().as_bytes()).unwrap();
    // SAFETY: como en `arbol_hondo`.
    unsafe {
        let mut fd = libc::open(cb.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC);
        if fd < 0 {
            return false;
        }
        let name = CString::new("d").unwrap();
        loop {
            let next = libc::openat(fd, name.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC);
            if next < 0 {
                break;
            }
            libc::close(fd);
            fd = next;
        }
        let leaf = CString::new("hoja.txt").unwrap();
        let f = libc::openat(fd, leaf.as_ptr(), libc::O_RDONLY);
        libc::close(fd);
        if f < 0 {
            return false;
        }
        let mut buf = [0u8; 8];
        let n = libc::read(f, buf.as_mut_ptr().cast(), 8);
        libc::close(f);
        n == 4 && &buf[..4] == b"hoja"
    }
}
