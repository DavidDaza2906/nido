//! Entrada independiente de Wayland, y la sintaxis de atajos de `keymap.toml`.
//!
//! `nido-wl` traduce eventos de Wayland a [`UiEvent`]; `nido-ui` los consume; `nido-config`
//! parsea atajos con [`KeyChord::parse`] y [`MouseChord::parse`]. Así los tres coinciden sin
//! depender entre sí.
//!
//! **Atajos por posición física.** [`KeyName`] es el nombre xkb que tendría la tecla en una
//! distribución US, sin importar la distribución activa: `ctrl+c` funciona igual en `us`, `es`
//! o `ru`. El texto escrito de verdad viaja aparte en [`UiEvent::Key::text`].

use crate::geom::{Point, Size};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::PathBuf;

/// Modificadores. Se combinan con `|`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Mods(u8);

impl Mods {
    pub const NONE: Mods = Mods(0);
    pub const CTRL: Mods = Mods(1);
    pub const SHIFT: Mods = Mods(2);
    pub const ALT: Mods = Mods(4);
    pub const SUPER: Mods = Mods(8);

    pub fn contains(self, o: Mods) -> bool {
        self.0 & o.0 == o.0
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl std::ops::BitOr for Mods {
    type Output = Mods;
    fn bitor(self, o: Mods) -> Mods {
        Mods(self.0 | o.0)
    }
}

impl std::ops::BitOrAssign for Mods {
    fn bitor_assign(&mut self, o: Mods) {
        self.0 |= o.0;
    }
}

impl fmt::Display for Mods {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (m, n) in [(Mods::CTRL, "ctrl+"), (Mods::SHIFT, "shift+"), (Mods::ALT, "alt+"), (Mods::SUPER, "super+")] {
            if self.contains(m) {
                f.write_str(n)?;
            }
        }
        Ok(())
    }
}

/// Nombre de tecla en minúsculas, como los keysym de xkb en distribución US:
/// `a`…`z`, `0`…`9`, `f1`…`f24`, `return`, `escape`, `tab`, `backspace`, `delete`, `insert`,
/// `home`, `end`, `page_up`, `page_down`, `left`, `right`, `up`, `down`, `space`, `minus`,
/// `equal`, `comma`, `period`, `slash`, `backslash`, `semicolon`, `apostrophe`, `grave`,
/// `bracketleft`, `bracketright`, `menu`, `print`, y el teclado numérico: `kp_0`…`kp_9`,
/// `kp_enter`, `kp_add`, `kp_subtract`, `kp_multiply`, `kp_divide`, `kp_decimal`.
/// `nido-wl` es dueño de la tabla de traducción.
///
/// No existe `plus`: por posición física, `+` es la tecla `equal` (con shift en US). En
/// `keymap.toml`, `ctrl++` y `ctrl+plus` se aceptan como alias de `ctrl+equal`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct KeyName(pub String);

/// Alias aceptados en `keymap.toml`, normalizados al nombre canónico.
const KEY_ALIASES: &[(&str, &str)] = &[
    ("enter", "return"),
    ("esc", "escape"),
    ("del", "delete"),
    ("ins", "insert"),
    ("pgup", "page_up"),
    ("pageup", "page_up"),
    ("pgdn", "page_down"),
    ("pagedown", "page_down"),
    ("-", "minus"),
    ("=", "equal"),
    ("+", "equal"),
    ("plus", "equal"),
    (",", "comma"),
    (".", "period"),
    ("/", "slash"),
    ("\\", "backslash"),
    (";", "semicolon"),
    ("'", "apostrophe"),
    ("`", "grave"),
    ("[", "bracketleft"),
    ("]", "bracketright"),
];

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ChordError {
    #[error("{}", crate::i18n::tr("empty shortcut"))]
    Empty,
    #[error("{}", crate::i18n::fill(crate::i18n::tr("unknown modifier: {name}"), &[("name", &.0)]))]
    UnknownMod(String),
    #[error("{}", crate::i18n::fill(crate::i18n::tr("unknown key: {name}"), &[("name", &.0)]))]
    UnknownKey(String),
    #[error("{}", crate::i18n::fill(crate::i18n::tr("unknown mouse button: {name}"), &[("name", &.0)]))]
    UnknownButton(String),
    #[error("{}", crate::i18n::fill(crate::i18n::tr("unknown target: {name}"), &[("name", &.0)]))]
    UnknownTarget(String),
}

fn parse_mod(s: &str) -> Option<Mods> {
    Some(match s {
        "ctrl" | "control" => Mods::CTRL,
        "shift" => Mods::SHIFT,
        "alt" => Mods::ALT,
        "super" | "logo" | "meta" => Mods::SUPER,
        _ => return None,
    })
}

fn is_known_key(k: &str) -> bool {
    const NAMED: &[&str] = &[
        "return",
        "escape",
        "tab",
        "backspace",
        "delete",
        "insert",
        "home",
        "end",
        "page_up",
        "page_down",
        "left",
        "right",
        "up",
        "down",
        "space",
        "minus",
        "equal",
        "comma",
        "period",
        "slash",
        "backslash",
        "semicolon",
        "apostrophe",
        "grave",
        "bracketleft",
        "bracketright",
        "menu",
        "print",
        "kp_enter",
        "kp_add",
        "kp_subtract",
        "kp_multiply",
        "kp_divide",
        "kp_decimal",
    ];
    if NAMED.contains(&k) {
        return true;
    }
    if k.len() == 1 && k.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()) {
        return true;
    }
    if let Some(n) = k.strip_prefix("kp_") {
        return n.len() == 1 && n.as_bytes()[0].is_ascii_digit();
    }
    if let Some(n) = k.strip_prefix('f') {
        return n.parse::<u8>().is_ok_and(|n| (1..=24).contains(&n));
    }
    false
}

/// Separa `ctrl+shift+n` en partes. Un `+` al final se toma como la tecla `+`
/// (`ctrl++` → ctrl + equal, ver [`KeyName`]).
fn split_chord(s: &str) -> Vec<String> {
    let s = s.trim().to_ascii_lowercase();
    if s.is_empty() {
        return vec![];
    }
    if s == "+" {
        return vec!["+".into()];
    }
    let (body, plus) = match s.strip_suffix("++") {
        Some(b) => (b.to_string(), true),
        None => (s.clone(), false),
    };
    let mut v: Vec<String> = body.split('+').map(|p| p.trim().to_string()).collect();
    if plus {
        v.push("+".into());
    }
    v
}

/// Un atajo de teclado: `ctrl+shift+n`, `f2`, `alt+left`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct KeyChord {
    pub mods: Mods,
    pub key: KeyName,
}

impl KeyChord {
    pub fn parse(s: &str) -> Result<Self, ChordError> {
        let parts = split_chord(s);
        let (key, mods) = parts.split_last().ok_or(ChordError::Empty)?;
        let mut m = Mods::NONE;
        for p in mods {
            m |= parse_mod(p).ok_or_else(|| ChordError::UnknownMod(p.clone()))?;
        }
        let key = KEY_ALIASES.iter().find(|(a, _)| a == key).map(|(_, c)| c.to_string()).unwrap_or(key.clone());
        if !is_known_key(&key) {
            return Err(ChordError::UnknownKey(key));
        }
        Ok(KeyChord { mods: m, key: KeyName(key) })
    }
}

impl fmt::Display for KeyChord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.mods, self.key.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Button {
    Left,
    Right,
    Middle,
    /// Botón lateral "atrás" (BTN_SIDE).
    Back,
    /// Botón lateral "adelante" (BTN_EXTRA).
    Forward,
    /// Cualquier otro, con el código evdev.
    Other(u32),
}

/// Qué hay bajo el puntero. La UI lo calcula con su hit-test; `keymap.toml` lo usa en
/// `mouse:middle@entry`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HitTarget {
    /// Un archivo o carpeta del listado.
    Entry,
    /// Espacio vacío del listado.
    Empty,
    /// Encabezado de columnas de la vista de lista (RFC 0002).
    Header,
    Sidebar,
    Tab,
    PathBar,
    /// Cualquier lugar (comodín de `keymap.toml`; nunca lo devuelve un hit-test).
    Any,
}

impl HitTarget {
    pub fn matches(self, actual: HitTarget) -> bool {
        self == HitTarget::Any || self == actual
    }
}

/// Lo que dispara un [`MouseChord`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MouseTrigger {
    Click { button: Button, count: u8 },
    WheelUp,
    WheelDown,
    WheelLeft,
    WheelRight,
}

/// Un atajo de mouse. Sintaxis: `[mods+]mouse:<botón>[x2][@zona]`.
///
/// - botones: `left`, `right`, `middle`, `back`, `forward`, `wheelup`, `wheeldown`,
///   `wheelleft`, `wheelright`.
/// - `x2` = doble clic (solo botones).
/// - zonas: `entry`, `empty`, `header`, `sidebar`, `tab`, `pathbar`, `any` (por defecto `any`).
///
/// Ejemplos: `mouse:middle@entry`, `ctrl+mouse:wheelup`, `mouse:leftx2@empty`, `mouse:back`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MouseChord {
    pub mods: Mods,
    pub trigger: MouseTrigger,
    pub target: HitTarget,
}

impl MouseChord {
    pub fn parse(s: &str) -> Result<Self, ChordError> {
        let parts = split_chord(s);
        let (last, mods) = parts.split_last().ok_or(ChordError::Empty)?;
        let mut m = Mods::NONE;
        for p in mods {
            m |= parse_mod(p).ok_or_else(|| ChordError::UnknownMod(p.clone()))?;
        }
        let rest = last.strip_prefix("mouse:").ok_or_else(|| ChordError::UnknownButton(last.clone()))?;
        let (btn, target) = match rest.split_once('@') {
            Some((b, t)) => (b, t),
            None => (rest, "any"),
        };
        let target = match target {
            "entry" => HitTarget::Entry,
            "empty" => HitTarget::Empty,
            "header" => HitTarget::Header,
            "sidebar" => HitTarget::Sidebar,
            "tab" => HitTarget::Tab,
            "pathbar" => HitTarget::PathBar,
            "any" => HitTarget::Any,
            t => return Err(ChordError::UnknownTarget(t.into())),
        };
        let (btn, count) = match btn.strip_suffix("x2") {
            Some(b) => (b, 2),
            None => (btn, 1),
        };
        let button = |b| MouseTrigger::Click { button: b, count };
        let trigger = match btn {
            "left" => button(Button::Left),
            "right" => button(Button::Right),
            "middle" => button(Button::Middle),
            "back" => button(Button::Back),
            "forward" => button(Button::Forward),
            "wheelup" if count == 1 => MouseTrigger::WheelUp,
            "wheeldown" if count == 1 => MouseTrigger::WheelDown,
            "wheelleft" if count == 1 => MouseTrigger::WheelLeft,
            "wheelright" if count == 1 => MouseTrigger::WheelRight,
            b => return Err(ChordError::UnknownButton(b.into())),
        };
        Ok(MouseChord { mods: m, trigger, target })
    }
}

/// Acción de arrastrar y soltar que se propone o se eligió.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DndAction {
    Copy,
    Move,
    Link,
    /// Preguntar con un menú al soltar.
    Ask,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum PointerKind {
    Enter,
    Leave,
    Move,
    Down(Button),
    Up(Button),
    /// `dx`/`dy` en unidades lógicas. `discrete` son los pasos de rueda (120 = un paso, como
    /// `wl_pointer.axis_value120`), 0 si es scroll continuo de touchpad.
    Scroll {
        dx: f32,
        dy: f32,
        discrete_x: i32,
        discrete_y: i32,
    },
}

/// Un evento de entrada ya traducido. Las posiciones son lógicas y relativas a la superficie.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum UiEvent {
    Pointer {
        kind: PointerKind,
        pos: Point,
        mods: Mods,
        time_ms: u32,
    },
    Key {
        /// Nombre independiente de la distribución, para atajos.
        key: KeyName,
        mods: Mods,
        /// El texto que produce la tecla en la distribución activa (`ñ`, `é`), si produce.
        text: Option<String>,
        pressed: bool,
        repeat: bool,
    },
    /// Texto que el método de entrada (IME) todavía está componiendo; se muestra subrayado en el
    /// campo. `cursor` es el índice de byte dentro de `text`. Un `text` vacío borra la preedición.
    ImePreedit {
        text: String,
        cursor: Option<usize>,
    },
    /// Texto confirmado por un método de entrada (IME).
    ImeCommit(String),
    /// Texto del portapapeles que llegó tras `PlatformRequest::RequestPaste` (RFC 0003).
    Paste {
        text: String,
        primary: bool,
    },
    DndEnter {
        pos: Point,
        mimes: Vec<String>,
    },
    DndMotion {
        pos: Point,
        mods: Mods,
    },
    DndLeave,
    /// Se soltó algo.
    /// - `paths`: las URIs `file://` de `text/uri-list`, ya decodificadas a rutas locales.
    /// - `uris`: las demás URIs (`http://…` desde un navegador): se descargan con
    ///   `JobSpec::Download`.
    /// - `data`: si no hubo URIs pero sí datos (`image/png` desde otra app): `(mime, bytes)`;
    ///   se guardan con `JobSpec::WriteData`.
    DndDrop {
        pos: Point,
        paths: Vec<PathBuf>,
        uris: Vec<String>,
        data: Option<(String, std::sync::Arc<[u8]>)>,
        action: DndAction,
    },
    /// Terminó un arrastre que **empezó en nido**. `action` es lo que hizo el destino (`None`
    /// si se canceló). Con `Move` hacia otra app, la app ya movió los archivos.
    DragFinished {
        action: Option<DndAction>,
    },
    Focus(bool),
    /// Esta hoja ganó (`true`) o perdió (`false`) el foco del teclado dentro de la ventana.
    LeafFocus(bool),
    /// Escala fraccional nueva (1.0, 1.25, 2.0…).
    Scale(f32),
    /// Tamaño lógico nuevo de la ventana.
    Resize(Size),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atajos_de_teclado() {
        let c = KeyChord::parse("Ctrl+Shift+N").unwrap();
        assert_eq!(c.mods, Mods::CTRL | Mods::SHIFT);
        assert_eq!(c.key, KeyName("n".into()));
        assert_eq!(KeyChord::parse("f2").unwrap().key.0, "f2");
        assert_eq!(KeyChord::parse("esc").unwrap().key.0, "escape");
        assert_eq!(KeyChord::parse("ctrl++").unwrap().key.0, "equal");
        assert_eq!(KeyChord::parse("ctrl+plus").unwrap().key.0, "equal");
        assert_eq!(KeyChord::parse("kp_enter").unwrap().key.0, "kp_enter");
        assert_eq!(KeyChord::parse("ctrl+kp_7").unwrap().key.0, "kp_7");
        assert!(KeyChord::parse("kp_77").is_err());
        assert_eq!(KeyChord::parse("ctrl+-").unwrap().key.0, "minus");
        assert!(matches!(KeyChord::parse("hyper+a"), Err(ChordError::UnknownMod(_))));
        assert!(matches!(KeyChord::parse("ctrl+zz"), Err(ChordError::UnknownKey(_))));
        assert!(matches!(KeyChord::parse(""), Err(ChordError::Empty)));
        assert_eq!(KeyChord::parse("shift+ctrl+n").unwrap().to_string(), "ctrl+shift+n");
    }

    #[test]
    fn atajos_de_mouse() {
        let c = MouseChord::parse("mouse:middle@entry").unwrap();
        assert_eq!(c.trigger, MouseTrigger::Click { button: Button::Middle, count: 1 });
        assert_eq!(c.target, HitTarget::Entry);
        let c = MouseChord::parse("ctrl+mouse:wheelup").unwrap();
        assert_eq!((c.mods, c.trigger, c.target), (Mods::CTRL, MouseTrigger::WheelUp, HitTarget::Any));
        let c = MouseChord::parse("mouse:leftx2@empty").unwrap();
        assert_eq!(c.trigger, MouseTrigger::Click { button: Button::Left, count: 2 });
        assert!(MouseChord::parse("mouse:wheelupx2").is_err());
        assert!(MouseChord::parse("mouse:left@techo").is_err());
        assert!(MouseChord::parse("left").is_err());
    }
}
