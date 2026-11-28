//! Construir [`Entry`] a partir de lo que dice el sistema de archivos.
//!
//! Nunca sigue enlaces para decidir el tipo de la entrada (`lstat`); para los enlaces mira
//! aparte a dónde apuntan, y si no se puede llegar los marca como rotos.

use nido_core::{Entry, EntryId, EntryKind};
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, FileType, Metadata};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// Nombres listados en el `.hidden` de una carpeta (uno por línea, como Dolphin y Nautilus).
/// Si no hay `.hidden` o no se puede leer, el conjunto queda vacío.
pub fn hidden_names(dir: &Path) -> HashSet<OsString> {
    match fs::read(dir.join(".hidden")) {
        Ok(bytes) => bytes
            .split(|&b| b == b'\n')
            .map(|l| l.strip_suffix(b"\r").unwrap_or(l))
            .filter(|l| !l.is_empty())
            .map(|l| OsStr::from_bytes(l).to_os_string())
            .collect(),
        Err(_) => HashSet::new(),
    }
}

/// Oculto: empieza con `.` o aparece en el `.hidden` de la carpeta.
pub fn is_hidden(name: &OsStr, listed: &HashSet<OsString>) -> bool {
    name.as_bytes().first() == Some(&b'.') || listed.contains(name)
}

fn kind_of(ft: FileType) -> EntryKind {
    if ft.is_dir() {
        EntryKind::Dir
    } else if ft.is_file() {
        EntryKind::File
    } else if ft.is_symlink() {
        // Lo completa `from_metadata`; aquí solo se usa como respaldo sin `stat`.
        EntryKind::Symlink { target: PathBuf::new(), target_kind: None, broken: true }
    } else {
        EntryKind::Other
    }
}

/// Arma la entrada a partir del `lstat` ya hecho. Para enlaces hace un `stat` más (el destino)
/// y un `readlink`.
pub fn from_metadata(path: PathBuf, name: OsString, md: &Metadata, hidden: bool) -> Entry {
    let ft = md.file_type();
    let (kind, size) = if ft.is_symlink() {
        let target = fs::read_link(&path).unwrap_or_default();
        match fs::metadata(&path) {
            Ok(t) => {
                let tk = kind_of(t.file_type());
                let size = if t.is_file() { Some(t.len()) } else { None };
                (EntryKind::Symlink { target, target_kind: Some(Box::new(tk)), broken: false }, size)
            }
            Err(_) => (EntryKind::Symlink { target, target_kind: None, broken: true }, None),
        }
    } else {
        let size = if ft.is_dir() { None } else { Some(md.len()) };
        (kind_of(ft), size)
    };
    Entry {
        id: EntryId::fresh(),
        name,
        path,
        kind,
        size,
        mtime: md.modified().ok(),
        mode: md.mode(),
        hidden,
        mime: None,
        trash: None,
    }
}

/// Entrada mínima cuando el `lstat` falló por algo que no es "no existe" (permisos raros,
/// E/S): se muestra con lo que se sabe en vez de esconderla.
pub fn without_metadata(path: PathBuf, name: OsString, ft: Option<FileType>, hidden: bool) -> Entry {
    Entry {
        id: EntryId::fresh(),
        name,
        path,
        kind: ft.map(kind_of).unwrap_or(EntryKind::Other),
        size: None,
        mtime: None,
        mode: 0,
        hidden,
        mime: None,
        trash: None,
    }
}

/// `lstat` de una ruta y su entrada. Lo usa el watcher para lo que cambió.
pub fn stat_entry(path: &Path, hidden_listed: &HashSet<OsString>) -> io::Result<Entry> {
    let md = fs::symlink_metadata(path)?;
    let name = path.file_name().map(OsStr::to_os_string).unwrap_or_default();
    let hidden = is_hidden(&name, hidden_listed);
    Ok(from_metadata(path.to_path_buf(), name, &md, hidden))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ocultos_por_punto_y_por_archivo() {
        let listed: HashSet<OsString> = ["foto.jpg".into()].into_iter().collect();
        assert!(is_hidden(OsStr::new(".bashrc"), &listed));
        assert!(is_hidden(OsStr::new("foto.jpg"), &listed));
        assert!(!is_hidden(OsStr::new("otra.jpg"), &listed));
    }
}
