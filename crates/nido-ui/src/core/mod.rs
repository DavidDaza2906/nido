//! El núcleo de `nido-ui` (W2-1): árbol retenido, layout, foco, hit-test, tooltips, keymap,
//! daño por región, popups y el esqueleto de la ventana.
//!
//! - [`tree`]: el arena de nodos ([`Tree`], [`Props`], [`Kind`]).
//! - [`layout`]: fila, columna, stack, scroll y separador.
//! - [`hit`]: qué hay bajo el puntero ([`Hit`]), para `keymap.toml` con `@zona`.
//! - [`focus`]: foco del teclado y su navegación.
//! - [`keys`]: del evento al keymap (atajos, doble clic, rueda, argumentos de destino).
//! - [`skeleton`]: la ventana según `layout.toml`, con [`Slot`]s para enchufar widgets.
//! - `tooltip`, `popup`, `surface`, `paint`, `ui`: internos.

pub(crate) mod effects;
pub mod focus;
pub mod hit;
pub mod keys;
pub mod layout;
pub(crate) mod paint;
pub(crate) mod popup;
pub mod skeleton;
pub(crate) mod surface;
pub(crate) mod tooltip;
pub mod tree;
pub(crate) mod ui;

#[cfg(test)]
pub(crate) mod testkit;
#[cfg(test)]
mod tests;

pub use hit::Hit;
pub use paint::text_style;
pub use popup::POPUP_MAX;
pub use skeleton::{Placeholder, PlaceholderKind, Slot, Slots, ToolButton};
pub use tooltip::TOOLTIP_DELAY_MS;
pub use tree::{
    Align, Axis, Fill, INF, Kind, Node, NodeId, PaneSlot, Props, ScrollState, SplitMode, SplitterState, Tree, Watch,
};
pub use ui::{MenuFactory, PaneFactory};
