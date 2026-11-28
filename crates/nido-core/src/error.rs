//! Errores que viajan como datos dentro de eventos (por eso son `Clone` y serializables).

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error, Serialize, Deserialize)]
pub enum FsError {
    #[error("no existe: {0}")]
    NotFound(PathBuf),
    #[error("permiso denegado: {0}")]
    PermissionDenied(PathBuf),
    #[error("ya existe: {0}")]
    AlreadyExists(PathBuf),
    #[error("no hay espacio en el destino")]
    NoSpace,
    #[error("sistema de archivos de solo lectura")]
    ReadOnly,
    #[error("no es una carpeta: {0}")]
    NotADirectory(PathBuf),
    #[error("no se puede mover una carpeta dentro de sí misma")]
    IntoItself,
    #[error("nombre no válido: {0}")]
    InvalidName(String),
    #[error("cancelado")]
    Cancelled,
    #[error("el dispositivo no responde")]
    Timeout,
    #[error("{0}")]
    Other(String),
}

impl FsError {
    /// Traduce un `io::Error` sobre una ruta concreta.
    pub fn from_io(e: &std::io::Error, path: &std::path::Path) -> Self {
        use std::io::ErrorKind as K;
        match e.kind() {
            K::NotFound => FsError::NotFound(path.into()),
            K::PermissionDenied => FsError::PermissionDenied(path.into()),
            K::AlreadyExists => FsError::AlreadyExists(path.into()),
            K::StorageFull => FsError::NoSpace,
            K::ReadOnlyFilesystem => FsError::ReadOnly,
            K::NotADirectory => FsError::NotADirectory(path.into()),
            K::TimedOut => FsError::Timeout,
            _ => FsError::Other(format!("{}: {e}", path.display())),
        }
    }
}
