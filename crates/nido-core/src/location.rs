//! Dónde está un panel.

use crate::ids::DeviceId;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Location {
    /// Una carpeta del sistema de archivos local, o de algo ya montado (USB, gvfs-fuse).
    Local(PathBuf),
    /// La papelera unificada: la de `$HOME` y las de cada partición montada.
    Trash,
    /// La raíz de un dispositivo que todavía no está montado. Al entrar se monta y el panel
    /// pasa a `Local(punto_de_montaje)`.
    Device(DeviceId),
    /// Una dirección de red (`smb://`, `sftp://`, `ftp://`, `dav://`, `nfs://`) antes de montarse
    /// por gvfs. Igual que `Device`, al montarse pasa a `Local`.
    Remote(String),
    /// Resultados de búsqueda dentro de una carpeta.
    Search { root: PathBuf, query: String },
}

impl Location {
    pub fn local(p: impl Into<PathBuf>) -> Self {
        Location::Local(p.into())
    }

    /// La ruta local, si la hay.
    pub fn path(&self) -> Option<&Path> {
        match self {
            Location::Local(p) => Some(p),
            Location::Search { root, .. } => Some(root),
            _ => None,
        }
    }

    /// La carpeta de arriba, para `nav.up`. `None` en `/` y en ubicaciones virtuales.
    pub fn parent(&self) -> Option<Location> {
        match self {
            Location::Local(p) => p.parent().map(|p| Location::Local(p.to_path_buf())),
            Location::Search { root, .. } => Some(Location::Local(root.clone())),
            _ => None,
        }
    }

    /// Si se puede escribir aquí (pegar, crear carpeta). La papelera y la búsqueda no.
    pub fn is_writable_kind(&self) -> bool {
        matches!(self, Location::Local(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn padres() {
        assert_eq!(Location::local("/home/a").parent(), Some(Location::local("/home")));
        assert_eq!(Location::local("/").parent(), None);
        assert_eq!(Location::Trash.parent(), None);
    }
}
