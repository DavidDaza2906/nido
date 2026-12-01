//! # nido-core
//!
//! Núcleo de nido. Define **los contratos** que comparten todos los crates:
//!
//! - [`entry`], [`location`]: qué es un archivo y dónde está.
//! - [`state`]: el estado completo de la app. Es puro, se puede clonar y serializar.
//! - [`action`]: todo lo que el usuario puede hacer. Teclado, mouse, menús y plugins
//!   **solo** disparan acciones.
//! - [`command`], [`event`]: lo que el núcleo pide a los servicios y lo que ellos responden.
//! - [`service`]: el trait que implementan `nido-fs`, `nido-ops`, `nido-trash`, etc.
//! - [`input`]: eventos de entrada independientes de Wayland, y la sintaxis de atajos.
//! - [`config`]: tipos de datos de `config.toml`, `keymap.toml`, `menus.toml` y `layout.toml`.
//! - [`geom`], [`image`]: geometría lógica y una imagen RGBA compartible.
//!
//! Regla de dependencias: este crate no depende de ningún otro crate `nido-*`, ni de Wayland,
//! D-Bus o Lua (lo comprueba `nido-check`).
//!
//! **Contrato congelado desde la ola 0.** Para cambiarlo hay que escribir un RFC en
//! `rfcs/` (ver `rfcs/README.md`).

pub mod action;
pub mod command;
pub mod config;
pub mod entry;
pub mod error;
pub mod event;
pub mod geom;
pub mod i18n;
pub mod ids;
pub mod image;
pub mod input;
pub mod location;
pub mod service;
pub mod sort;
pub mod state;

pub use action::{Action, ActionArgs, ActionError, ActionId, ActionInfo, ActionQuery, Ctx, Query, Registry};
pub use command::{Command, CommandSink};
pub use entry::{Entry, EntryKind, Mime};
pub use error::FsError;
pub use event::{Event, EventSink};
pub use ids::*;
pub use location::Location;
pub use service::{Router, Service};
pub use state::State;

/// Dónde guardan sus capturas los tests de dibujo: en `docs/shots/<grupo>` del repo solo con
/// `NIDO_SHOTS=1` (para actualizar las del README y la documentación); si no, en una carpeta
/// temporal, para que correr los tests no cambie archivos del repo.
#[doc(hidden)]
pub fn test_shots_dir(grupo: &str) -> std::path::PathBuf {
    let base = if std::env::var_os("NIDO_SHOTS").is_some_and(|v| v == "1") {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/shots")
    } else {
        std::env::temp_dir().join("nido-shots")
    };
    let d = base.join(grupo);
    let _ = std::fs::create_dir_all(&d);
    d
}
