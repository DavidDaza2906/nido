//! Recursos compartidos de pintado y consulta: tema, menús, keymap, texto, iconos y las
//! fuentes que la UI lee (miniaturas, previews, plugins). [`cx`] arma un `nido_ui::Cx` con
//! ellos.

use crate::preview::Previews;
use crate::sources::{Plugins, Thumbs};
use nido_core::State;
use nido_core::action::ActionQuery;
use nido_core::config::{Keymap, Menus};
use nido_core::ids::WindowId;
use nido_px::{Icons, TextEngine};
use nido_theme::Theme;
use nido_ui::Cx;

pub struct Res {
    pub theme: Theme,
    pub menus: Menus,
    /// El keymap efectivo (usuario, plugins y defaults ya combinados).
    pub keymap: Keymap,
    pub text: TextEngine,
    pub icons: Icons,
    pub thumbs: Thumbs,
    pub previews: Previews,
    pub plugins: Plugins,
}

impl Res {
    pub fn new(theme: Theme, menus: Menus, keymap: Keymap, thumbs: Thumbs, previews: Previews) -> Self {
        Res {
            text: TextEngine::new(&theme.font),
            icons: Icons::new(""),
            theme,
            menus,
            keymap,
            thumbs,
            previews,
            plugins: Plugins::default(),
        }
    }
}

/// El `Cx` de la UI para una ventana.
pub fn cx<'a>(
    state: &'a State,
    actions: &'a dyn ActionQuery,
    res: &'a mut Res,
    window: WindowId,
    now_ms: u32,
) -> Cx<'a> {
    let Res { theme, menus, keymap, text, icons, thumbs, previews, plugins } = res;
    Cx {
        state,
        window,
        theme,
        layout: &state.layout,
        menus,
        keymap,
        text,
        icons,
        actions,
        thumbs,
        previews,
        plugins,
        now_ms,
    }
}
