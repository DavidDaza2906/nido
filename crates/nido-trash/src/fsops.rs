//! Operaciones de archivo de bajo nivel.

use std::ffi::CString;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// Renombra sin pisar un destino que ya exista (`renameat2` con `RENAME_NOREPLACE`). Si el
/// sistema de archivos no lo soporta, comprueba antes y renombra (con una carrera mínima).
pub fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    let c = |p: &Path| CString::new(p.as_os_str().as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput));
    let (a, b) = (c(from)?, c(to)?);
    // SAFETY: `a` y `b` son cadenas C válidas y terminadas en cero que viven durante la llamada.
    let r = unsafe { libc::renameat2(libc::AT_FDCWD, a.as_ptr(), libc::AT_FDCWD, b.as_ptr(), libc::RENAME_NOREPLACE) };
    if r == 0 {
        return Ok(());
    }
    let e = io::Error::last_os_error();
    if matches!(e.raw_os_error(), Some(libc::ENOSYS) | Some(libc::EINVAL) | Some(libc::EOPNOTSUPP)) {
        if fs::symlink_metadata(to).is_ok() {
            return Err(io::Error::from(io::ErrorKind::AlreadyExists));
        }
        return fs::rename(from, to);
    }
    Err(e)
}

/// El destino ya está ocupado (un directorio no vacío da `ENOTEMPTY` en vez de `EEXIST`).
pub fn is_exists(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::AlreadyExists || e.raw_os_error() == Some(libc::ENOTEMPTY)
}

pub fn is_cross_device(e: &io::Error) -> bool {
    e.raw_os_error() == Some(libc::EXDEV)
}

/// Borra un archivo o un árbol entero (sin seguir enlaces). Si hay carpetas sin permiso de
/// escritura, las arregla y reintenta. Que no exista no es error.
pub fn remove_tree(p: &Path) -> io::Result<()> {
    let m = match fs::symlink_metadata(p) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if !m.is_dir() {
        return fs::remove_file(p);
    }
    match fs::remove_dir_all(p) {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            make_tree_writable(p);
            fs::remove_dir_all(p)
        }
        r => r,
    }
}

/// Da `u+rwx` a las carpetas del árbol, sin seguir enlaces: cada carpeta se abre con
/// `O_NOFOLLOW` y se cambia y recorre por su descriptor, así que si alguien pone un enlace en
/// lugar de una carpeta mientras tanto, lo de afuera no se toca.
fn make_tree_writable(p: &Path) {
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::io::AsRawFd;
    let Ok(dir) = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(p)
    else {
        return;
    };
    let Ok(m) = dir.metadata() else { return };
    let root = std::path::PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()));
    let _ = fs::set_permissions(&root, fs::Permissions::from_mode(m.permissions().mode() | 0o700));
    if let Ok(rd) = fs::read_dir(&root) {
        for e in rd.flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                make_tree_writable(&root.join(e.file_name()));
            }
        }
    }
}

/// `nombre (2).ext`, `nombre (3).ext`… el primero que no exista junto a `p`.
pub fn unique_sibling(p: &Path) -> PathBuf {
    let name = p.file_name().map(|n| n.as_bytes().to_vec()).unwrap_or_default();
    // La extensión empieza en el último punto que no sea el primer byte.
    let dot = name.iter().rposition(|&c| c == b'.').filter(|&i| i > 0).unwrap_or(name.len());
    let (stem, ext) = name.split_at(dot);
    for n in 2u32.. {
        let mut cand = stem.to_vec();
        cand.extend_from_slice(format!(" ({n})").as_bytes());
        cand.extend_from_slice(ext);
        let q = p.with_file_name(std::ffi::OsStr::from_bytes(&cand));
        if fs::symlink_metadata(&q).is_err() {
            return q;
        }
    }
    p.to_path_buf()
}

/// Mezcla `src` dentro de `dst` (ambas carpetas). Lo que ya existe en `dst` no se pisa: se
/// devuelve en la lista de conflictos que quedaron sin resolver. Borra lo que sí pasó.
pub fn merge_dirs(src: &Path, dst: &Path, left: &mut Vec<PathBuf>) -> io::Result<()> {
    for ent in fs::read_dir(src)? {
        let ent = ent?;
        let (s, d) = (ent.path(), dst.join(ent.file_name()));
        match rename_noreplace(&s, &d) {
            Ok(()) => {}
            Err(e) if is_exists(&e) => {
                let both_dirs = fs::symlink_metadata(&s).map(|m| m.is_dir()).unwrap_or(false)
                    && fs::symlink_metadata(&d).map(|m| m.is_dir()).unwrap_or(false);
                if both_dirs {
                    merge_dirs(&s, &d, left)?;
                } else {
                    left.push(s);
                }
            }
            Err(e) => return Err(e),
        }
    }
    // Si quedó vacía se quita; si no, es que quedaron conflictos y se conserva.
    let _ = fs::remove_dir(src);
    Ok(())
}

/// Una carpeta abierta por descriptor (`O_PATH`). Las operaciones con [`DirFd::path`] pasan por
/// `/proc/self/fd/N`, que apunta a la carpeta abierta: aunque después cambien los componentes
/// de su ruta por enlaces, lo que se toca queda dentro de ella.
pub struct DirFd(fs::File);

impl DirFd {
    /// Ruta estable a la carpeta abierta.
    pub fn path(&self) -> PathBuf {
        use std::os::unix::io::AsRawFd;
        PathBuf::from(format!("/proc/self/fd/{}", self.0.as_raw_fd()))
    }

    /// Abre `p` siguiendo los enlaces de su ruta (para la base, que es de confianza).
    pub fn open(p: &Path) -> io::Result<DirFd> {
        use std::os::unix::fs::OpenOptionsExt;
        let f = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_DIRECTORY | libc::O_CLOEXEC)
            .open(p)?;
        Ok(DirFd(f))
    }

    /// Abre la subcarpeta `name` sin seguir enlaces (un enlace da `ENOTDIR`/`ELOOP`). Con
    /// `create`, la crea antes si falta.
    pub fn child(&self, name: &std::ffi::OsStr, create: bool) -> io::Result<DirFd> {
        use std::os::unix::io::{AsRawFd, FromRawFd};
        let c = CString::new(name.as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        if create {
            // SAFETY: descriptor válido y cadena C terminada en cero que vive durante la llamada.
            let r = unsafe { libc::mkdirat(self.0.as_raw_fd(), c.as_ptr(), 0o777) };
            if r != 0 {
                let e = io::Error::last_os_error();
                if e.raw_os_error() != Some(libc::EEXIST) {
                    return Err(e);
                }
            }
        }
        // SAFETY: ídem; el descriptor devuelto pasa a ser de un `File` que lo cierra.
        let fd = unsafe {
            libc::openat(
                self.0.as_raw_fd(),
                c.as_ptr(),
                libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `fd` es un descriptor recién abierto y de nadie más.
        Ok(DirFd(unsafe { fs::File::from_raw_fd(fd) }))
    }

    pub fn uid(&self) -> io::Result<u32> {
        use std::os::unix::fs::MetadataExt;
        Ok(self.0.metadata()?.uid())
    }
}

/// El enlace (o lo que no es carpeta) en el camino: `ELOOP` o `ENOTDIR` al abrir sin seguir.
pub fn is_link_in_path(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(libc::ELOOP) | Some(libc::ENOTDIR))
}
