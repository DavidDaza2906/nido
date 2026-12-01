//! Leer las papeleras y convertirlas en `Entry`.

use crate::dirs::TrashDir;
use crate::info::parse_info;
use nido_core::entry::TrashInfo;
use nido_core::{Entry, EntryId, EntryKind};
use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

/// Una `Entry` normal (sin datos de papelera) para una ruta, con `lstat`.
pub fn entry_for_path(path: &Path) -> Option<Entry> {
    let m = fs::symlink_metadata(path).ok()?;
    let ft = m.file_type();
    let kind = if ft.is_symlink() {
        let target = fs::read_link(path).unwrap_or_default();
        let tm = fs::metadata(path).ok();
        EntryKind::Symlink {
            broken: tm.is_none(),
            target_kind: tm.map(|t| Box::new(if t.is_dir() { EntryKind::Dir } else { EntryKind::File })),
            target,
        }
    } else if ft.is_dir() {
        EntryKind::Dir
    } else if ft.is_file() {
        EntryKind::File
    } else {
        EntryKind::Other
    };
    let name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    Some(Entry {
        id: EntryId::fresh(),
        hidden: name.as_bytes().first() == Some(&b'.'),
        name,
        path: path.to_path_buf(),
        size: if m.is_dir() { None } else { Some(m.len()) },
        mtime: m.modified().ok(),
        mode: m.mode(),
        kind,
        mime: None,
        trash: None,
    })
}

/// La entrada de la papelera que corresponde a `info/<stem>.trashinfo`. `None` si el
/// `.trashinfo` no sirve o si el archivo en `files/` ya no existe (p. ej. a mitad de enviarlo).
pub fn trash_entry(td: &TrashDir, stem: &std::ffi::OsStr) -> Option<Entry> {
    let text = fs::read(td.info_of(stem)).ok()?;
    let info = parse_info(&text)?;
    let mut e = entry_for_path(&td.files().join(stem))?;
    // Si no es creíble se muestra igual (para poder vaciarlo), pero restaurar lo rechaza.
    let original = td.resolve_original(&info.path).unwrap_or_else(|| info.path.clone());
    e.name = original.file_name().map(|n| n.to_os_string()).unwrap_or_else(|| stem.to_os_string());
    e.hidden = e.name.as_bytes().first() == Some(&b'.');
    e.trash = Some(TrashInfo { original, deleted: info.deleted });
    Some(e)
}

/// Entradas de una papelera. Una papelera inexistente es una lista vacía.
pub fn scan_dir(td: &TrashDir) -> Vec<Entry> {
    let rd = match fs::read_dir(td.info()) {
        Ok(r) => r,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                log::warn!("trash: no se puede leer {}: {e}", td.info().display());
            }
            return Vec::new();
        }
    };
    let mut out = Vec::new();
    for ent in rd.flatten() {
        let fname = ent.file_name();
        let Some(stem) = fname.as_bytes().strip_suffix(b".trashinfo") else { continue };
        let stem = OsString::from_vec(stem.to_vec());
        if let Some(e) = trash_entry(td, &stem) {
            out.push(e);
        }
    }
    out
}

pub fn scan_all(dirs: &[TrashDir]) -> Vec<Entry> {
    dirs.iter().flat_map(scan_dir).collect()
}
