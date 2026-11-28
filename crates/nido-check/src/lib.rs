//! # nido-check
//!
//! No tiene código: sus tests verifican la **arquitectura** del workspace (PLAN.md §3 y §5):
//!
//! - quién puede depender de quién entre los crates `nido-*`;
//! - qué crates externos pesados puede usar cada uno (Wayland solo en `nido-wl`, dibujo solo
//!   en `nido-px`, D-Bus solo en `nido-devices` y `nido-portal`, Lua solo en `nido-lua`);
//! - que todas las dependencias se declaren con `workspace = true` (las versiones viven en el
//!   `Cargo.toml` raíz).
//!
//! Correr con `cargo test -p nido-check`. Romper una regla = el test falla con el motivo.
