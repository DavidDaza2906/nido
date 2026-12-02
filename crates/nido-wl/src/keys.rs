//! Teclado: tabla keycode (evdev) → [`KeyName`] por **posición física** en una distribución US,
//! y la conversión de modificadores y texto.
//!
//! El keycode que entrega `wl_keyboard.key` ya es el código evdev (el de xkb es ese + 8). Como la
//! tabla mira la posición y no el keysym, `ctrl+c` es la misma tecla en `us`, `es` o `ru`; el
//! texto real (`ñ`, `é`, `с`) viaja aparte en `UiEvent::Key::text`, calculado por xkbcommon.

use nido_core::input::{KeyName, Mods};

/// Nombre US de la tecla con código evdev `code`. `None` para los modificadores (llegan como
/// `Mods`, no como teclas) y para teclas que no tienen nombre en `nido_core::input`.
pub fn key_name(code: u32) -> Option<&'static str> {
    Some(match code {
        1 => "escape",
        2 => "1",
        3 => "2",
        4 => "3",
        5 => "4",
        6 => "5",
        7 => "6",
        8 => "7",
        9 => "8",
        10 => "9",
        11 => "0",
        12 => "minus",
        13 => "equal",
        14 => "backspace",
        15 => "tab",
        16 => "q",
        17 => "w",
        18 => "e",
        19 => "r",
        20 => "t",
        21 => "y",
        22 => "u",
        23 => "i",
        24 => "o",
        25 => "p",
        26 => "bracketleft",
        27 => "bracketright",
        28 => "return",
        30 => "a",
        31 => "s",
        32 => "d",
        33 => "f",
        34 => "g",
        35 => "h",
        36 => "j",
        37 => "k",
        38 => "l",
        39 => "semicolon",
        40 => "apostrophe",
        41 => "grave",
        43 => "backslash",
        44 => "z",
        45 => "x",
        46 => "c",
        47 => "v",
        48 => "b",
        49 => "n",
        50 => "m",
        51 => "comma",
        52 => "period",
        53 => "slash",
        55 => "kp_multiply",
        57 => "space",
        59 => "f1",
        60 => "f2",
        61 => "f3",
        62 => "f4",
        63 => "f5",
        64 => "f6",
        65 => "f7",
        66 => "f8",
        67 => "f9",
        68 => "f10",
        71 => "kp_7",
        72 => "kp_8",
        73 => "kp_9",
        74 => "kp_subtract",
        75 => "kp_4",
        76 => "kp_5",
        77 => "kp_6",
        78 => "kp_add",
        79 => "kp_1",
        80 => "kp_2",
        81 => "kp_3",
        82 => "kp_0",
        83 => "kp_decimal",
        87 => "f11",
        88 => "f12",
        96 => "kp_enter",
        98 => "kp_divide",
        99 => "print",
        102 => "home",
        103 => "up",
        104 => "page_up",
        105 => "left",
        106 => "right",
        107 => "end",
        108 => "down",
        109 => "page_down",
        110 => "insert",
        111 => "delete",
        // KEY_COMPOSE (la tecla de menú del teclado de PC) y KEY_MENU.
        127 | 139 => "menu",
        183 => "f13",
        184 => "f14",
        185 => "f15",
        186 => "f16",
        187 => "f17",
        188 => "f18",
        189 => "f19",
        190 => "f20",
        191 => "f21",
        192 => "f22",
        193 => "f23",
        194 => "f24",
        _ => return None,
    })
}

/// ¿Es un modificador o un bloqueo? Esas teclas no producen `UiEvent::Key` ni se repiten.
pub fn is_modifier(code: u32) -> bool {
    // ctrl, shift izq., shift der., alt, bloq. mayús., bloq. num., bloq. despl., ctrl der.,
    // alt der. (AltGr), super izq. y der.
    matches!(code, 29 | 42 | 54 | 56 | 58 | 69 | 70 | 97 | 100 | 125 | 126)
}

/// Nombre para una tecla: el de la tabla, o `evdev_<código>` si no tiene nombre US (por ejemplo
/// la tecla `<>` de los teclados ISO). Ese nombre nunca coincide con un atajo de `keymap.toml`,
/// pero el texto de la tecla igual llega. `None` para los modificadores.
pub fn key_for(code: u32) -> Option<KeyName> {
    key_for_sym(code, 0)
}

/// Nombre por el keysym de xkb, solo para letras latinas, dígitos y teclas especiales (la
/// puntuación cambia de lugar entre distribuciones y sus atajos siguen la posición).
fn sym_name(sym: u32) -> Option<String> {
    Some(match sym {
        0x61..=0x7a => char::from_u32(sym)?.to_string(),
        0x41..=0x5a => char::from_u32(sym + 0x20)?.to_string(),
        0x30..=0x39 => char::from_u32(sym)?.to_string(),
        0x20 => "space".into(),
        0xff1b => "escape".into(),
        0xff0d => "return".into(),
        0xff8d => "kp_enter".into(),
        0xff09 | 0xfe20 => "tab".into(),
        0xff08 => "backspace".into(),
        0xffff => "delete".into(),
        0xff63 => "insert".into(),
        0xff50 => "home".into(),
        0xff57 => "end".into(),
        0xff51 => "left".into(),
        0xff52 => "up".into(),
        0xff53 => "right".into(),
        0xff54 => "down".into(),
        0xff55 => "page_up".into(),
        0xff56 => "page_down".into(),
        0xff67 => "menu".into(),
        0xff61 => "print".into(),
        0xffbe..=0xffd5 => format!("f{}", sym - 0xffbe + 1),
        _ => return None,
    })
}

/// La tecla de `code` con keysym `sym` (0: sin keysym). Si el keysym es una letra latina, un
/// dígito o una tecla especial, manda el keysym: así funcionan los teclados virtuales (`wtype`,
/// teclados en pantalla, escritorio remoto), que suben su propio mapa con códigos cualquiera, y
/// las distribuciones como AZERTY o Dvorak. Si no (cirílico, griego, puntuación), manda la
/// posición física en US: `ctrl+c` sigue siendo la misma tecla en `ru`.
pub fn key_for_sym(code: u32, sym: u32) -> Option<KeyName> {
    if is_modifier(code) {
        return None;
    }
    if let Some(n) = sym_name(sym) {
        return Some(KeyName(n));
    }
    Some(KeyName(match key_name(code) {
        Some(n) => n.to_string(),
        None => format!("evdev_{code}"),
    }))
}

/// Modificadores de xkb → los de nido.
pub fn mods(ctrl: bool, shift: bool, alt: bool, logo: bool) -> Mods {
    let mut m = Mods::NONE;
    if ctrl {
        m |= Mods::CTRL;
    }
    if shift {
        m |= Mods::SHIFT;
    }
    if alt {
        m |= Mods::ALT;
    }
    if logo {
        m |= Mods::SUPER;
    }
    m
}

/// El texto que entrega xkb, sin caracteres de control (`ctrl+c` da `"\u{3}"`, `return` da
/// `"\r"`): esas teclas se manejan por nombre, no como texto.
pub fn clean_text(utf8: Option<String>) -> Option<String> {
    let t = utf8?;
    if t.is_empty() || t.chars().any(|c| c.is_control()) {
        return None;
    }
    Some(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn el_keysym_manda_en_letras_y_especiales_y_la_posicion_en_lo_demas() {
        // wtype: su mapa pone «n» en el código 1 (Escape en US).
        assert_eq!(key_for_sym(1, 0x6e).unwrap().0, "n");
        assert_eq!(key_for_sym(1, 0x4e).unwrap().0, "n");
        assert_eq!(key_for_sym(9, 0xffbf).unwrap().0, "f2");
        assert_eq!(key_for_sym(1, 0xff1b).unwrap().0, "escape");
        // ruso: «с» (cirílico) en la posición de la c → sigue siendo «c».
        assert_eq!(key_for_sym(46, 0x6d3).unwrap().0, "c");
        // español: la tecla de la posición «minus» da «'»: sigue siendo «minus».
        assert_eq!(key_for_sym(12, 0x27).unwrap().0, "minus");
        // sin keysym, como antes.
        assert_eq!(key_for(46).unwrap().0, "c");
    }
    use nido_core::input::KeyChord;

    #[test]
    fn todos_los_nombres_son_atajos_validos() {
        for code in 0..256 {
            if let Some(n) = key_name(code) {
                let c = KeyChord::parse(n).unwrap_or_else(|e| panic!("{code} → {n}: {e}"));
                assert_eq!(c.key.0, n);
            }
        }
    }

    #[test]
    fn posiciones_fisicas() {
        // La fila de arriba de un teclado US: q w e r t y.
        assert_eq!(key_name(16), Some("q"));
        assert_eq!(key_name(21), Some("y"));
        // La tecla que en `es` es `ñ` es `semicolon` por posición.
        assert_eq!(key_name(39), Some("semicolon"));
        assert_eq!(key_name(13), Some("equal"));
        assert_eq!(key_name(28), Some("return"));
        assert_eq!(key_name(1), Some("escape"));
    }

    #[test]
    fn teclado_numerico_completo() {
        let mut kp: Vec<&str> = (0..256).filter_map(key_name).filter(|n| n.starts_with("kp_")).collect();
        kp.sort();
        let mut want: Vec<String> = (0..10).map(|i| format!("kp_{i}")).collect();
        want.extend(["kp_add", "kp_decimal", "kp_divide", "kp_enter", "kp_multiply", "kp_subtract"].map(String::from));
        want.sort();
        assert_eq!(kp, want);
    }

    #[test]
    fn letras_digitos_y_funciones_completos() {
        let names: Vec<&str> = (0..256).filter_map(key_name).collect();
        for c in 'a'..='z' {
            assert!(names.contains(&c.to_string().as_str()), "falta {c}");
        }
        for d in 0..10 {
            assert!(names.contains(&d.to_string().as_str()), "falta {d}");
        }
        for f in 1..=24 {
            assert!(names.contains(&format!("f{f}").as_str()), "falta f{f}");
        }
    }

    #[test]
    fn modificadores_no_son_teclas() {
        for code in [29, 42, 54, 56, 97, 100, 125, 126] {
            assert!(key_for(code).is_none());
        }
        assert_eq!(key_for(86), Some(KeyName("evdev_86".into())));
        assert_eq!(key_for(30), Some(KeyName("a".into())));
    }

    #[test]
    fn texto_limpio() {
        assert_eq!(clean_text(Some("ñ".into())), Some("ñ".into()));
        assert_eq!(clean_text(Some("\u{3}".into())), None);
        assert_eq!(clean_text(Some("\r".into())), None);
        assert_eq!(clean_text(Some(String::new())), None);
        assert_eq!(clean_text(None), None);
        assert_eq!(mods(true, true, false, false), Mods::CTRL | Mods::SHIFT);
    }
}
