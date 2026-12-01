//! Errores que viajan como datos dentro de eventos (por eso son `Clone` y serializables).

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error, Serialize, Deserialize)]
pub enum FsError {
    #[error("{}", crate::i18n::fill(crate::i18n::tr("does not exist: {path}"), &[("path", &.0.display().to_string())]))]
    NotFound(PathBuf),
    #[error("{}", crate::i18n::fill(crate::i18n::tr("permission denied: {path}"), &[("path", &.0.display().to_string())]))]
    PermissionDenied(PathBuf),
    #[error("{}", crate::i18n::fill(crate::i18n::tr("already exists: {path}"), &[("path", &.0.display().to_string())]))]
    AlreadyExists(PathBuf),
    #[error("{}", crate::i18n::tr("no space left at the destination"))]
    NoSpace,
    #[error("{}", crate::i18n::tr("read-only file system"))]
    ReadOnly,
    #[error("{}", crate::i18n::fill(crate::i18n::tr("not a folder: {path}"), &[("path", &.0.display().to_string())]))]
    NotADirectory(PathBuf),
    #[error("{}", crate::i18n::tr("cannot move a folder into itself"))]
    IntoItself,
    #[error("{}", crate::i18n::fill(crate::i18n::tr("invalid name: {name}"), &[("name", &.0)]))]
    InvalidName(String),
    #[error("{}", crate::i18n::tr("cancelled"))]
    Cancelled,
    #[error("{}", crate::i18n::tr("the device is not responding"))]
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
