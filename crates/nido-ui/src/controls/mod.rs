//! Controles: campo de texto, barra de ruta y menús (W2-5).
//!
//! - [`textfield::TextField`]: edición de una línea con cursor, selección (mouse y teclado),
//!   saltos por palabra, deshacer local, portapapeles e IME con preedición subrayada.
//! - [`pathbar::PathBar`]: migas de pan clicables con elipsis en el medio, y modo de edición
//!   con autocompletado de carpetas que lee el disco en un hilo aparte.
//! - [`menu::Menu`]: menú contextual con submenús, cada nivel en su propio `xdg_popup`
//!   (`PlatformRequest::OpenPopup`), armado desde `menus.toml` y los plugins.
//!
//! Ninguno escribe el `State`: devuelven acciones de `nido_core::action::BUILTIN` con la
//! convención de argumentos de destino.

pub mod menu;
pub mod pathbar;
pub mod search;
pub mod textfield;

#[cfg(test)]
pub(crate) mod testkit;

use crate::Cx;
use nido_core::i18n::tr;
use nido_core::input::KeyChord;
use nido_px::{Align, Overflow, TextStyle, Weight};
use std::sync::Arc;

/// Estilo de texto de una línea con la familia del tema.
pub(crate) fn line_style(size: f32, weight: Weight, overflow: Overflow) -> TextStyle {
    TextStyle { family: Arc::from(""), size, weight, italic: false, align: Align::Start, overflow, max_lines: 1 }
}

/// La escala de la ventana (para dar forma al texto en `event` igual que en `paint`).
pub(crate) fn window_scale(cx: &Cx) -> f32 {
    cx.state.window(cx.window).map(|w| w.scale).filter(|s| s.is_finite() && *s > 0.0).unwrap_or(1.0)
}

/// Un atajo como se muestra en un menú: `Ctrl+Mayús+N`, `F2`, `Supr`.
pub fn chord_label(c: &KeyChord) -> String {
    let mut s = String::new();
    for (m, n) in [
        (nido_core::input::Mods::CTRL, "Ctrl+"),
        (nido_core::input::Mods::SHIFT, tr("Shift+")),
        (nido_core::input::Mods::ALT, "Alt+"),
        (nido_core::input::Mods::SUPER, "Super+"),
    ] {
        if c.mods.contains(m) {
            s.push_str(n);
        }
    }
    let k = c.key.0.as_str();
    let named = match k {
        "return" => tr("Enter"),
        "kp_enter" => tr("Enter (num)"),
        "escape" => "Esc",
        "tab" => "Tab",
        "backspace" => tr("Backspace"),
        "delete" => tr("Del"),
        "insert" => "Insert",
        // "Home" ya es la carpeta personal en el catálogo: la tecla va aparte.
        "home" if nido_core::i18n::lang() == nido_core::i18n::Lang::Es => "Inicio",
        "home" => "Home",
        "end" => tr("End"),
        "page_up" => tr("PgUp"),
        "page_down" => tr("PgDn"),
        "left" => "←",
        "right" => "→",
        "up" => "↑",
        "down" => "↓",
        "space" => tr("Space"),
        "minus" => "-",
        "equal" => "+",
        "comma" => ",",
        "period" => ".",
        "slash" => "/",
        "backslash" => "\\",
        "semicolon" => ";",
        "apostrophe" => "'",
        "grave" => "`",
        "bracketleft" => "[",
        "bracketright" => "]",
        "menu" => tr("Menu"),
        "print" => tr("PrtSc"),
        _ => "",
    };
    if !named.is_empty() {
        s.push_str(named);
    } else if let Some(n) = k.strip_prefix("kp_") {
        s.push_str("Num ");
        s.push_str(&n.to_uppercase());
    } else {
        s.push_str(&k.to_uppercase());
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn etiquetas_de_atajos() {
        let l = |s: &str| chord_label(&KeyChord::parse(s).unwrap());
        assert_eq!(l("ctrl+c"), "Ctrl+C");
        assert_eq!(l("ctrl+shift+n"), "Ctrl+Shift+N");
        assert_eq!(l("f2"), "F2");
        assert_eq!(l("delete"), "Del");
        assert_eq!(l("alt+up"), "Alt+↑");
        assert_eq!(l("ctrl++"), "Ctrl++");
        assert_eq!(l("kp_7"), "Num 7");
    }
}
