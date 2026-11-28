//! Entradas de un listado.

use crate::ids::EntryId;
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::path::PathBuf;
use std::time::SystemTime;

/// Un tipo MIME (`image/png`, `inode/directory`). Se guarda como texto en minúsculas.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Mime(pub String);

impl Mime {
    pub const DIRECTORY: &'static str = "inode/directory";

    /// `image/png` → `image`.
    pub fn top(&self) -> &str {
        self.0.split('/').next().unwrap_or("")
    }

    /// Compara con un patrón como `image/*`, `text/plain` o `*`.
    pub fn matches(&self, pattern: &str) -> bool {
        if pattern == "*" || pattern == "*/*" {
            return true;
        }
        match pattern.strip_suffix("/*") {
            Some(top) => self.top() == top,
            None => self.0 == pattern,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EntryKind {
    File,
    Dir,
    /// Enlace simbólico. `target_kind` es lo que hay al final del enlace, si existe.
    Symlink {
        target: PathBuf,
        target_kind: Option<Box<EntryKind>>,
        broken: bool,
    },
    /// Sockets, FIFOs, dispositivos de bloque o de carácter.
    Other,
}

impl EntryKind {
    /// Si se entra en ella como carpeta (las carpetas y los enlaces a carpetas).
    pub fn is_dir_like(&self) -> bool {
        match self {
            EntryKind::Dir => true,
            EntryKind::Symlink { target_kind: Some(k), .. } => k.is_dir_like(),
            _ => false,
        }
    }
}

/// Una entrada de un listado. `name` es el nombre en bytes tal cual (puede no ser UTF-8 válido);
/// la UI lo muestra con `to_string_lossy`, pero las operaciones usan siempre `path`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub id: EntryId,
    pub name: OsString,
    pub path: PathBuf,
    pub kind: EntryKind,
    /// En bytes. `None` para carpetas (se calcula aparte, si se pide) o si `stat` falló.
    pub size: Option<u64>,
    pub mtime: Option<SystemTime>,
    /// `st_mode` completo.
    pub mode: u32,
    /// Empieza con `.` o está en un `.hidden` de la carpeta.
    pub hidden: bool,
    /// Se rellena perezoso: `nido-fs` lo deja en `None` y `nido-open` lo completa por glob
    /// (rápido) o por contenido (cuando se necesita).
    pub mime: Option<Mime>,
    /// Solo en `Location::Trash`: de dónde vino y cuándo se borró (del `.trashinfo`). En ese
    /// caso `path` es la ruta dentro de `…/Trash/files/` y `name` el nombre original.
    pub trash: Option<TrashInfo>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrashInfo {
    pub original: PathBuf,
    pub deleted: Option<SystemTime>,
}

impl Entry {
    pub fn name_lossy(&self) -> std::borrow::Cow<'_, str> {
        self.name.to_string_lossy()
    }

    pub fn is_dir_like(&self) -> bool {
        self.kind.is_dir_like()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mime_patrones() {
        let m = Mime("image/png".into());
        assert!(m.matches("image/*"));
        assert!(m.matches("image/png"));
        assert!(m.matches("*"));
        assert!(!m.matches("text/*"));
        assert!(!m.matches("image/jpeg"));
    }

    #[test]
    fn enlace_a_carpeta_es_carpeta() {
        let k =
            EntryKind::Symlink { target: "/tmp".into(), target_kind: Some(Box::new(EntryKind::Dir)), broken: false };
        assert!(k.is_dir_like());
        let roto = EntryKind::Symlink { target: "/no".into(), target_kind: None, broken: true };
        assert!(!roto.is_dir_like());
    }
}
