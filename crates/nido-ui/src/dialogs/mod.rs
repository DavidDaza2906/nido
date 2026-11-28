//! Diálogos y panel de trabajos (W3-6).
//!
//! - [`Dialog`]: el diálogo genérico (título, contenido, botones). Es un `Widget`, no escribe el
//!   estado: cada botón devuelve las acciones que corresponden con lo que hay escrito.
//! - [`build`]: de un [`Modal`](nido_core::state::Modal) al `Dialog` que lo muestra. Cubre las
//!   diecisiete variantes: renombrar (con el nombre preseleccionado **sin** la extensión),
//!   renombrar varios (patrón con vista previa), carpeta y archivo nuevos, conflicto,
//!   confirmaciones, propiedades, abrir con, conectar a un servidor, contraseña, error,
//!   comprimir, soltar y ayuda de atajos.
//! - [`JobsPanel`]: los trabajos en curso con su progreso, visible solo si hay alguno.
//!
//! El binario (`crates/nido/src/dialogs.rs`) decide dónde se muestran (un popup centrado en la
//! ventana) y guarda lo que llega por eventos y no está en el estado ([`Extras`]).

pub mod build;
pub mod dialog;
pub mod fmt;
pub mod jobs;
pub mod names;

#[cfg(test)]
mod tests;

pub use build::{DirSizeInfo, Extras, FORMATS, build};
pub use dialog::{Act, Block, BtnStyle, Dialog, DialogButton, ListItem, Live, Role, Section, Tone, Values};
pub use jobs::JobsPanel;
