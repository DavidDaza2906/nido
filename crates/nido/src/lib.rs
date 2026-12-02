//! # nido (el binario)
//!
//! Cablea todo: el bucle de calloop, `nido-wl`, los servicios (`Router`), el estado, el
//! registro de acciones, `nido-ui`, la configuración y los plugins. Ver `src/README.md` para el
//! contrato con las tareas W3-2…W3-8 (los módulos de [`hooks`]).
//!
//! Es una biblioteca además de un binario para que los tests de integración (`tests/`) armen
//! la app sin Wayland ([`plat::NullPlat`]).

pub mod app;
pub mod chrome;
pub mod clip;
pub mod colores;
pub mod corners;
pub mod dialogs;
pub mod dnd;
pub mod hooks;
pub mod menus;
pub mod orden;
pub mod places;
pub mod plat;
pub mod preview;
pub mod res;
pub mod run;
pub mod shot;
pub mod sources;
pub mod tabs;
pub mod views;
pub mod watch;
pub mod widgets;
