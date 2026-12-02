//! Dónde están las papeleras: la del home, las de cada partición y su estructura interna.

use crate::fsops::{DirFd, is_link_in_path};
use crate::info::{decode_bytes, encode_bytes};
use nido_core::FsError;
use nido_core::i18n::{fill, tr};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// De dónde sale cada papelera. Para tests se construye con raíces propias.
#[derive(Clone, Debug)]
pub struct TrashConfig {
    /// La papelera del home (`$XDG_DATA_HOME/Trash`).
    pub home_trash: PathBuf,
    pub uid: u32,
    /// Puntos de montaje (`$topdir`) donde buscar `.Trash-$uid`. `None` = leer los montajes
    /// del sistema (`/proc/self/mounts`) cada vez.
    pub volumes: Option<Vec<PathBuf>>,
}

impl TrashConfig {
    /// La configuración real del usuario. **Los tests no deben usarla.**
    pub fn from_env() -> Self {
        let data = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
            .unwrap_or_else(|| PathBuf::from("/nonexistent/.local/share"));
        TrashConfig { home_trash: data.join("Trash"), uid: current_uid(), volumes: None }
    }

    /// Raíces explícitas (tests): papelera del home y lista fija de `$topdir`.
    pub fn with_roots(home_trash: impl Into<PathBuf>, volumes: Vec<PathBuf>) -> Self {
        TrashConfig { home_trash: home_trash.into(), uid: current_uid(), volumes: Some(volumes) }
    }

    pub fn volumes(&self) -> Vec<PathBuf> {
        match &self.volumes {
            Some(v) => v.clone(),
            None => system_mounts(),
        }
    }

    pub fn home_dir(&self) -> TrashDir {
        TrashDir { root: self.home_trash.clone(), topdir: None }
    }

    /// Todas las papeleras que existen ahora: la del home (siempre) y las de las particiones.
    pub fn known_dirs(&self) -> Vec<TrashDir> {
        // Una papelera con `files/` o `info/` que no sean carpetas reales propias se ignora:
        // vaciarla o listarla seguiría el enlace hasta donde apunte.
        let mut v: Vec<TrashDir> = Some(self.home_dir()).into_iter().filter(|td| td.is_sound(self.uid)).collect();
        let home_dev = fs::metadata(&self.home_trash).map(|m| m.dev()).ok();
        for top in self.volumes() {
            let Ok(m) = fs::metadata(&top) else { continue };
            if Some(m.dev()) == home_dev {
                continue; // en ese dispositivo se usa la del home
            }
            for td in existing_topdir_trashes(&top, self.uid) {
                if td.is_sound(self.uid) && !v.iter().any(|x| x.root == td.root) {
                    v.push(td);
                }
            }
        }
        v
    }

    /// Papelera donde debe ir `abs` (ruta absoluta con padre canónico), creándola si hace
    /// falta. Spec: si está en el mismo dispositivo que el home, la del home; si no, la del
    /// `$topdir` de su partición.
    pub fn dir_for_trashing(&self, abs: &Path) -> Result<TrashDir, FsError> {
        let home = self.home_dir();
        home.ensure().map_err(|e| FsError::from_io(&e, &self.home_trash))?;
        let home_dev = fs::metadata(&self.home_trash).map_err(|e| FsError::from_io(&e, &self.home_trash))?.dev();
        let meta = fs::symlink_metadata(abs).map_err(|e| FsError::from_io(&e, abs))?;
        if meta.dev() == home_dev {
            return Ok(home);
        }
        let canon = canonical_target(abs).map_err(|e| FsError::from_io(&e, abs))?;
        let mut best: Option<PathBuf> = None;
        for top in self.volumes() {
            let Ok(tm) = fs::metadata(&top) else { continue };
            if tm.dev() == meta.dev()
                && canon.starts_with(&top)
                && best.as_ref().is_none_or(|b| top.as_os_str().len() > b.as_os_str().len())
            {
                best = Some(top);
            }
        }
        let top = best.ok_or_else(|| {
            FsError::Other(fill(
                tr("{path}: there is no trash for this file system"),
                &[("path", &abs.display().to_string())],
            ))
        })?;
        topdir_trash(&top, self.uid).map_err(|e| FsError::from_io(&e, &top))
    }
}

/// Ruta con el padre canónico y el último componente intacto (no se sigue si es un enlace).
pub fn canonical_target(abs: &Path) -> io::Result<PathBuf> {
    match (abs.parent(), abs.file_name()) {
        (Some(p), Some(n)) => Ok(fs::canonicalize(p)?.join(n)),
        _ => Ok(abs.to_path_buf()),
    }
}

pub fn current_uid() -> u32 {
    // SAFETY: `geteuid` no tiene precondiciones ni efectos.
    unsafe { libc::geteuid() }
}

/// Una papelera concreta: su raíz y, si es de una partición, su `$topdir`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrashDir {
    pub root: PathBuf,
    /// `Some` en las papeleras de partición: las rutas del `.trashinfo` son relativas a él.
    pub topdir: Option<PathBuf>,
}

impl TrashDir {
    pub fn files(&self) -> PathBuf {
        self.root.join("files")
    }
    pub fn info(&self) -> PathBuf {
        self.root.join("info")
    }
    pub fn dirsizes(&self) -> PathBuf {
        self.root.join("directorysizes")
    }

    /// Crea `files/` e `info/` con permisos 0700. Falla si la raíz, `files/` o `info/` no
    /// quedan como carpetas reales (no enlaces) del usuario.
    pub fn ensure(&self) -> io::Result<()> {
        let uid = current_uid();
        for d in [self.root.clone(), self.files(), self.info()] {
            mkdir_private(&d)?;
            if !owned_real_dir(&d, uid) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    fill(
                        tr("{path}: not a folder of your own (a link or another user's)"),
                        &[("path", &d.display().to_string())],
                    ),
                ));
            }
        }
        Ok(())
    }

    /// Abre `files/` o `info/` (`sub`) sin seguir enlaces en la raíz ni en `sub`, y exige que
    /// ambas sean del usuario. Lo que se borre por [`DirFd::path`] queda dentro de verdad.
    pub fn open_sub(&self, sub: &str, uid: u32) -> io::Result<DirFd> {
        let not_own = |p: &Path| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                fill(
                    tr("{path}: not a folder of your own (a link or another user's)"),
                    &[("path", &p.display().to_string())],
                ),
            )
        };
        let (Some(parent), Some(name)) = (self.root.parent(), self.root.file_name()) else {
            return Err(not_own(&self.root));
        };
        let root = DirFd::open(parent)?
            .child(name, false)
            .map_err(|e| if is_link_in_path(&e) { not_own(&self.root) } else { e })?;
        if root.uid()? != uid {
            return Err(not_own(&self.root));
        }
        let path = self.root.join(sub);
        let d = root
            .child(std::ffi::OsStr::new(sub), false)
            .map_err(|e| if is_link_in_path(&e) { not_own(&path) } else { e })?;
        if d.uid()? != uid {
            return Err(not_own(&path));
        }
        Ok(d)
    }

    /// La papelera es utilizable: la raíz, `files/` e `info/` son carpetas reales (lstat, no
    /// enlaces) del usuario, o todavía no existen.
    pub fn is_sound(&self, uid: u32) -> bool {
        [self.root.clone(), self.files(), self.info()].iter().all(|d| match fs::symlink_metadata(d) {
            Ok(m) => m.file_type().is_dir() && m.uid() == uid,
            Err(e) => e.kind() == io::ErrorKind::NotFound,
        })
    }

    /// Ruta del `.trashinfo` de una entrada de `files/`.
    pub fn info_of(&self, name: &std::ffi::OsStr) -> PathBuf {
        let mut n = name.as_bytes().to_vec();
        n.extend_from_slice(b".trashinfo");
        self.info().join(OsString::from_vec(n))
    }

    /// Ruta absoluta del original a partir de lo que dice el `.trashinfo`. `None` si no es
    /// creíble: en la papelera de un disco (que puede venir de otra máquina, en un pendrive)
    /// el original tiene que quedar dentro de ese disco y sin `..`; en la de casa, absoluto.
    pub fn resolve_original(&self, stored: &Path) -> Option<PathBuf> {
        use std::path::Component;
        if stored.components().any(|c| matches!(c, Component::ParentDir | Component::CurDir)) {
            return None;
        }
        let p = match &self.topdir {
            Some(top) if stored.is_absolute() => stored.starts_with(top).then(|| stored.to_path_buf())?,
            Some(top) => top.join(stored),
            None => stored.is_absolute().then(|| stored.to_path_buf())?,
        };
        // Nunca la raíz, el disco entero ni la carpeta personal: nada de eso fue a la papelera.
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let forbidden = p.file_name().is_none()
            || self.topdir.as_deref() == Some(p.as_path())
            || home.as_deref() == Some(p.as_path())
            || self.root.starts_with(&p)
            // Ni dentro de la propia papelera: pisaría `info/` o `files/` de otra entrada.
            || p.starts_with(&self.root);
        (!forbidden).then_some(p)
    }

    /// Valor para el campo `Path` del `.trashinfo` de un original absoluto (canónico).
    pub fn stored_path(&self, canon: &Path, abs: &Path) -> PathBuf {
        match &self.topdir {
            Some(top) => canon.strip_prefix(top).map(Path::to_path_buf).unwrap_or_else(|_| abs.to_path_buf()),
            None => abs.to_path_buf(),
        }
    }

    /// Si `path` es una entrada directa de `files/` de esta papelera, su nombre.
    pub fn name_of<'a>(&self, path: &'a Path) -> Option<&'a std::ffi::OsStr> {
        if path.parent()? == self.files() { path.file_name() } else { None }
    }
}

fn mkdir_private(p: &Path) -> io::Result<()> {
    match fs::DirBuilder::new().recursive(true).mode(0o700).create(p) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists && p.is_dir() => Ok(()),
        Err(e) => Err(e),
    }
}

/// `$topdir/.Trash` es utilizable si es carpeta real (no enlace) y tiene el sticky bit.
fn shared_trash_ok(top: &Path) -> bool {
    match fs::symlink_metadata(top.join(".Trash")) {
        Ok(m) => m.is_dir() && !m.file_type().is_symlink() && m.permissions().mode() & 0o1000 != 0,
        Err(_) => false,
    }
}

/// Una papelera de partición solo vale si es carpeta real (no enlace) y es nuestra: en un
/// `.Trash` con sticky bit (o en la raíz de un volumen ajeno) otro usuario podría haber
/// creado `$uid` o `.Trash-$uid` antes, o como enlace a una carpeta suya.
fn owned_real_dir(p: &Path, uid: u32) -> bool {
    fs::symlink_metadata(p).map(|m| m.file_type().is_dir() && m.uid() == uid).unwrap_or(false)
}

/// Las papeleras de partición que ya existen en `top`.
pub fn existing_topdir_trashes(top: &Path, uid: u32) -> Vec<TrashDir> {
    let mut v = Vec::new();
    if shared_trash_ok(top) {
        let root = top.join(".Trash").join(uid.to_string());
        if owned_real_dir(&root, uid) {
            v.push(TrashDir { root, topdir: Some(top.to_path_buf()) });
        }
    }
    let root = top.join(format!(".Trash-{uid}"));
    if owned_real_dir(&root, uid) {
        v.push(TrashDir { root, topdir: Some(top.to_path_buf()) });
    }
    v
}

/// La papelera donde enviar archivos de la partición `top`, creándola: primero
/// `$topdir/.Trash/$uid` si `.Trash` pasa los chequeos, y si no `$topdir/.Trash-$uid`.
pub fn topdir_trash(top: &Path, uid: u32) -> io::Result<TrashDir> {
    if shared_trash_ok(top) {
        let td = TrashDir { root: top.join(".Trash").join(uid.to_string()), topdir: Some(top.to_path_buf()) };
        if td.ensure().is_ok() && owned_real_dir(&td.root, uid) {
            return Ok(td);
        }
    }
    let td = TrashDir { root: top.join(format!(".Trash-{uid}")), topdir: Some(top.to_path_buf()) };
    td.ensure()?;
    if !owned_real_dir(&td.root, uid) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            fill(
                tr("{path}: not a folder of your own (a link or another user's)"),
                &[("path", &td.root.display().to_string())],
            ),
        ));
    }
    Ok(td)
}

/// Puntos de montaje candidatos, de `/proc/self/mounts`.
pub fn system_mounts() -> Vec<PathBuf> {
    let Ok(text) = fs::read("/proc/self/mounts") else { return Vec::new() };
    parse_mounts(&text)
}

pub fn parse_mounts(text: &[u8]) -> Vec<PathBuf> {
    const IGNORED_FS: &[&str] = &[
        "proc",
        "sysfs",
        "devtmpfs",
        "devpts",
        "cgroup",
        "cgroup2",
        "securityfs",
        "debugfs",
        "tracefs",
        "configfs",
        "fusectl",
        "pstore",
        "bpf",
        "mqueue",
        "hugetlbfs",
        "autofs",
        "binfmt_misc",
        "efivarfs",
        "squashfs",
        "ramfs",
        "fuse.portal",
        "fuse.gvfsd-fuse",
    ];
    let mut out: Vec<PathBuf> = Vec::new();
    for line in text.split(|&c| c == b'\n') {
        let mut f = line.split(|&c| c == b' ');
        let (Some(_src), Some(mp), Some(fstype)) = (f.next(), f.next(), f.next()) else { continue };
        let fstype = String::from_utf8_lossy(fstype);
        if IGNORED_FS.contains(&fstype.as_ref()) {
            continue;
        }
        let mp = PathBuf::from(OsString::from_vec(unescape_mount(mp)));
        let skip = ["/proc", "/sys", "/dev", "/run"].iter().any(|p| mp.starts_with(p))
            && !(mp.starts_with("/run/media") || mp.starts_with("/run/mount"));
        if skip || !mp.is_absolute() || out.contains(&mp) {
            continue;
        }
        out.push(mp);
    }
    out
}

/// `/proc/self/mounts` escribe espacio, tabulador, salto y `\` como `\040`, `\011`, `\012`, `\134`.
fn unescape_mount(s: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if s[i] == b'\\' && i + 3 < s.len() && s[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c)) {
            let v = (s[i + 1] - b'0') as u32 * 64 + (s[i + 2] - b'0') as u32 * 8 + (s[i + 3] - b'0') as u32;
            out.push(v as u8);
            i += 4;
        } else {
            out.push(s[i]);
            i += 1;
        }
    }
    out
}

// ---- directorysizes ----

/// Tamaño recursivo (suma de longitudes de archivos regulares; no se siguen enlaces). Sin
/// recursión: un árbol de ~2000 niveles (lo más que cabe en `PATH_MAX`) desbordaba la pila de
/// 2 MiB del hilo de trabajo y abortaba el proceso.
pub fn tree_size(p: &Path) -> u64 {
    let mut total = 0;
    let mut pending = vec![p.to_path_buf()];
    while let Some(q) = pending.pop() {
        let Ok(m) = fs::symlink_metadata(&q) else { continue };
        if !m.is_dir() {
            total += m.len();
        } else if let Ok(rd) = fs::read_dir(&q) {
            pending.extend(rd.flatten().map(|e| e.path()));
        }
    }
    total
}

/// Añade la línea `tamaño mtime nombre` del caché `directorysizes`.
pub fn dirsizes_add(td: &TrashDir, name: &std::ffi::OsStr, size: u64) -> io::Result<()> {
    use std::io::Write;
    let mtime = fs::metadata(td.info_of(name)).map(|m| m.mtime()).unwrap_or(0);
    let mut f = fs::OpenOptions::new().create(true).append(true).mode(0o600).open(td.dirsizes())?;
    writeln!(f, "{size} {mtime} {}", encode_bytes(name.as_bytes()))
}

/// Quita del caché la línea de `name`, reescribiendo el archivo de forma atómica.
pub fn dirsizes_remove(td: &TrashDir, name: &std::ffi::OsStr) -> io::Result<()> {
    let path = td.dirsizes();
    let data = match fs::read(&path) {
        Ok(d) => d,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let mut keep = Vec::with_capacity(data.len());
    let mut changed = false;
    for line in data.split_inclusive(|&c| c == b'\n') {
        let body = line.strip_suffix(b"\n").unwrap_or(line);
        let nm = body.splitn(3, |&c| c == b' ').nth(2).map(decode_bytes);
        if nm.as_deref() == Some(name.as_bytes()) {
            changed = true;
        } else {
            keep.extend_from_slice(line);
        }
    }
    if !changed {
        return Ok(());
    }
    if keep.is_empty() {
        return match fs::remove_file(&path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let tmp = td.root.join("directorysizes.tmp");
    fs::write(&tmp, keep)?;
    fs::rename(&tmp, &path)
}

#[cfg(test)]
mod tests {

    #[test]
    fn restaurar_no_sale_del_disco_ni_acepta_rutas_raras() {
        let disco = TrashDir { root: "/media/usb/.Trash-1000".into(), topdir: Some("/media/usb".into()) };
        assert_eq!(disco.resolve_original(Path::new("fotos/a.jpg")), Some("/media/usb/fotos/a.jpg".into()));
        assert_eq!(disco.resolve_original(Path::new("/media/usb/b")), Some("/media/usb/b".into()));
        assert_eq!(disco.resolve_original(Path::new("/home/u/.config/autostart/x")), None);
        assert_eq!(disco.resolve_original(Path::new("../../home/u/x")), None);
        assert_eq!(disco.resolve_original(Path::new("/media/usb/../../etc/x")), None);
        let casa = TrashDir { root: "/home/u/.local/share/Trash".into(), topdir: None };
        assert_eq!(casa.resolve_original(Path::new("/home/u/doc.txt")), Some("/home/u/doc.txt".into()));
        assert_eq!(casa.resolve_original(Path::new("relativo.txt")), None);
        // Ni la raíz, ni el disco entero, ni la carpeta que contiene la papelera.
        assert_eq!(casa.resolve_original(Path::new("/")), None);
        assert_eq!(casa.resolve_original(Path::new("/home/u/.local")), None);
        assert_eq!(disco.resolve_original(Path::new("/media/usb")), None);
        assert_eq!(disco.resolve_original(Path::new("")), None);
        // Nada dentro de la propia papelera.
        assert_eq!(disco.resolve_original(Path::new(".Trash-1000/info/a.trashinfo")), None);
        assert_eq!(casa.resolve_original(Path::new("/home/u/.local/share/Trash/files/x")), None);
    }

    use super::*;

    #[test]
    fn montajes_con_escapes_y_filtro() {
        let t = b"/dev/sda1 / ext4 rw 0 0\nproc /proc proc rw 0 0\n/dev/sdb1 /run/media/u/Mi\\040disco vfat rw 0 0\ntmpfs /run/user/1000 tmpfs rw 0 0\n/dev/sdc /mnt/a ext4 rw 0 0\n";
        let m = parse_mounts(t);
        assert_eq!(m, [PathBuf::from("/"), PathBuf::from("/run/media/u/Mi disco"), PathBuf::from("/mnt/a")]);
    }
}
