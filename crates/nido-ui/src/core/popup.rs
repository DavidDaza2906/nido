//! Popups (`xdg_popup`): menús, autocompletado. Cada uno es su propia superficie, con su árbol
//! y su `Canvas`, y se identifica con la `key` que eligió la UI (`SurfaceId::Popup`).
//!
//! Ciclo: [`Ui::open_popup`](crate::Ui::open_popup) arma el árbol, mide el contenido y pide
//! `PlatformRequest::OpenPopup`; la plataforma avisa con `Ui::popup_opened` y desde ahí se
//! pinta. Si el compositor lo cierra (clic afuera), `Ui::popup_closed` lo suelta y despacha su
//! acción de cierre (`win.escape` para un menú contextual).

use super::layout;
use super::surface::Surface;
use super::tree::{Align, Fill, Kind, NodeId, Props, Tree};
use crate::{Constraints, Cx, Widget};
use nido_core::action::{ActionArgs, ActionId};
use nido_core::geom::{Rect, Size};

/// Tamaño máximo de un popup (lógico).
pub const POPUP_MAX: Size = Size::new(640.0, 800.0);

pub(crate) struct Popup {
    pub surface: Surface,
    pub anchor: Rect,
    /// La plataforma ya lo mostró: desde ahí se pinta.
    pub opened: bool,
    /// Acción a despachar si el compositor lo cierra por su cuenta.
    pub on_close: Option<(ActionId, ActionArgs)>,
    pub content: NodeId,
}

impl Popup {
    pub fn new(
        widget: Box<dyn Widget>,
        anchor: Rect,
        on_close: Option<(ActionId, ActionArgs)>,
        scale: f32,
        cx: &mut Cx,
    ) -> Self {
        let mut tree = Tree::new(Kind::Stack, Props::named("popup").fill(Fill::Surface));
        let root = tree.root();
        let content = tree.leaf(root, widget, Props::named("contenido").align(Align::Start).focusable());
        let size = layout::measure(&mut tree, root, Constraints::loose(POPUP_MAX), cx);
        let size = Size::new(size.w.max(1.0).ceil(), size.h.max(1.0).ceil());
        let mut surface = Surface::new(tree, size, scale);
        surface.focus = Some(content);
        Popup { surface, anchor, opened: false, on_close, content }
    }
}
